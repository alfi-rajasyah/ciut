//! Finds how large each image is drawn, by following the CTM through content streams.

use std::collections::HashMap;

use qpdf::{
    QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfObjectType, QPdfScalar, QPdfStream,
    StreamDecodeLevel,
};

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
const MAX_FORM_DEPTH: usize = 12;

/// Largest drawn width and height in points, by image object ID.
pub type DrawnSizes = HashMap<u32, (f64, f64)>;

pub fn collect(page: &QPdfDictionary, sizes: &mut DrawnSizes) {
    let Ok(data) = page.get_page_content_data() else {
        return;
    };
    let resources = inherited(page, "/Resources");
    walk(&data, resources.as_ref(), IDENTITY, 0, sizes);
}

fn inherited(page: &QPdfDictionary, key: &str) -> Option<QPdfDictionary> {
    let mut node: QPdfDictionary = page.as_object().clone().into();
    for _ in 0..32 {
        if let Some(found) = node.get(key).filter(is_dict) {
            return Some(found.into());
        }
        node = node.get("/Parent").filter(is_dict)?.into();
    }
    None
}

fn is_dict(object: &QPdfObject) -> bool {
    object.get_type() == QPdfObjectType::Dictionary
}

/// `a` applied first, then `b`.
fn multiply(a: Matrix, b: Matrix) -> Matrix {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

fn walk(
    data: &[u8],
    resources: Option<&QPdfDictionary>,
    start: Matrix,
    depth: usize,
    sizes: &mut DrawnSizes,
) {
    let xobjects: Option<QPdfDictionary> = resources
        .and_then(|r| r.get("/XObject"))
        .filter(is_dict)
        .map(Into::into);
    let mut ctm = start;
    let mut saved = Vec::new();
    let mut numbers: Vec<f64> = Vec::new();
    let mut name = String::new();

    for token in Tokens::new(data) {
        match token {
            Token::Number(n) => numbers.push(n),
            Token::Name(n) => name = n,
            Token::Operator(op) => {
                match op {
                    b"q" => saved.push(ctm),
                    b"Q" => ctm = saved.pop().unwrap_or(ctm),
                    b"cm" => {
                        if let Some(m) = numbers.last_chunk::<6>() {
                            ctm = multiply(*m, ctm);
                        }
                    }
                    b"Do" => {
                        if let Some(object) = xobjects.as_ref().and_then(|x| x.get(&name)) {
                            draw(object, resources, ctm, depth, sizes);
                        }
                    }
                    _ => {}
                }
                numbers.clear();
            }
            Token::Other => {}
        }
    }
}

fn draw(
    object: QPdfObject,
    parent: Option<&QPdfDictionary>,
    ctm: Matrix,
    depth: usize,
    sizes: &mut DrawnSizes,
) {
    if object.get_type() != QPdfObjectType::Stream {
        return;
    }
    let id = object.get_id();
    let stream: QPdfStream = object.into();
    let dict = stream.get_dictionary();
    match dict.get("/Subtype").map(|s| s.as_name()).as_deref() {
        Some("/Image") => {
            let size = sizes.entry(id).or_default();
            size.0 = size.0.max(ctm[0].hypot(ctm[1]));
            size.1 = size.1.max(ctm[2].hypot(ctm[3]));
        }
        Some("/Form") if depth < MAX_FORM_DEPTH => {
            let Ok(data) = stream.get_data(StreamDecodeLevel::Generalized) else {
                return;
            };
            let own: Option<QPdfDictionary> =
                dict.get("/Resources").filter(is_dict).map(Into::into);
            let ctm = multiply(form_matrix(&dict), ctm);
            walk(&data, own.as_ref().or(parent), ctm, depth + 1, sizes);
        }
        _ => {}
    }
}

fn form_matrix(dict: &QPdfDictionary) -> Matrix {
    let Some(object) = dict
        .get("/Matrix")
        .filter(|m| m.get_type() == QPdfObjectType::Array)
    else {
        return IDENTITY;
    };
    let array: qpdf::QPdfArray = object.into();
    let values: Vec<f64> = array.iter().map(|v| QPdfScalar::from(v).as_f64()).collect();
    values.try_into().unwrap_or(IDENTITY)
}

enum Token<'a> {
    Number(f64),
    Name(String),
    Operator(&'a [u8]),
    Other,
}

struct Tokens<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Tokens<'a> {
    fn new(data: &'a [u8]) -> Self {
        Tokens { data, at: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }

    fn regular(&mut self) -> &'a [u8] {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|b| !is_space(b) && !b"()<>[]{}/%".contains(&b))
        {
            self.at += 1;
        }
        &self.data[from..self.at]
    }

    fn skip_string(&mut self) {
        let mut depth = 0;
        while let Some(byte) = self.peek() {
            self.at += 1;
            match byte {
                b'\\' => self.at += 1,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// Skips inline image data, up to an `EI` that stands alone.
    fn skip_inline_image(&mut self) {
        while self.at < self.data.len() {
            let rest = &self.data[self.at..];
            if rest.len() >= 3
                && is_space(rest[0])
                && &rest[1..3] == b"EI"
                && rest.get(3).is_none_or(|b| is_space(*b))
            {
                self.at += 3;
                return;
            }
            self.at += 1;
        }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
        Some(match self.peek()? {
            b'%' => {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
                Token::Other
            }
            b'(' => {
                self.skip_string();
                Token::Other
            }
            b'/' => {
                self.at += 1;
                Token::Name(format!("/{}", decode_name(self.regular())))
            }
            b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b')' => {
                self.at += 1;
                Token::Other
            }
            _ => {
                let word = self.regular();
                if word == b"ID" {
                    self.skip_inline_image();
                    return Some(Token::Other);
                }
                match std::str::from_utf8(word).ok().and_then(|w| w.parse().ok()) {
                    Some(number) => Token::Number(number),
                    None => Token::Operator(word),
                }
            }
        })
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

fn decode_name(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        let hex = (raw[at] == b'#')
            .then(|| raw.get(at + 1..at + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(raw[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}
