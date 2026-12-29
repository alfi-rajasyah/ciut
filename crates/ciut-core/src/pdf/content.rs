//! Reads content streams to learn how large each image is drawn and which characters each font
//! shows.

use std::collections::{HashMap, HashSet};

use qpdf::{QPdf, QPdfDictionary, QPdfObject, QPdfObjectLike, QPdfStream, StreamDecodeLevel};

use super::object::{array, as_dict, as_number, as_stream, dict, inherited, name, numbers, stream};
use crate::{Context, Result};

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
/// For content whose size on the page is unknown. It makes every image look too large to shrink.
const UNKNOWN: Matrix = [1e9, 0.0, 0.0, 1e9, 0.0, 0.0];
const MAX_DEPTH: usize = 16;

/// Largest drawn width and height in points, by object ID of the image.
type Sizes = HashMap<u32, (f64, f64)>;

/// The character codes that a font shows.
pub(super) struct Codes(Box<[u64; 1024]>);

impl Codes {
    fn new() -> Self {
        Self(Box::new([0; 1024]))
    }

    fn insert(&mut self, code: u16) {
        self.0[usize::from(code >> 6)] |= 1 << (code & 63);
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        (0..=u16::MAX).filter(|code| self.0[usize::from(code >> 6)] >> (code & 63) & 1 == 1)
    }
}

#[derive(Default)]
pub(super) struct Usage {
    pub(super) images: Sizes,
    /// By object ID of the font. Codes have two bytes in Type 0 fonts and one in others.
    pub(super) fonts: HashMap<u32, Codes>,
    /// Fonts that may show more than the content streams tell, such as fonts of form fields.
    pub(super) open_fonts: HashSet<u32>,
    /// False if some content was not understood, so `fonts` may lack characters.
    pub(super) complete: bool,
}

pub(super) fn analyze(cx: &Context<'_>, pdf: &QPdf) -> Result<Usage> {
    let mut walker = Walker {
        usage: Usage {
            complete: true,
            ..Usage::default()
        },
        forms: HashMap::new(),
        active: Vec::new(),
        side: HashSet::new(),
    };
    for index in 0..pdf.get_num_pages().unwrap_or(0) {
        cx.check_cancelled()?;
        match pdf.get_page(index) {
            Some(page) => walker.page(&page),
            None => walker.usage.complete = false,
        }
    }
    let form = pdf.get_root().and_then(|root| dict(&root, "/AcroForm"));
    if let Some(resources) = form.and_then(|form| dict(&form, "/DR")) {
        for font in entries(&resources, "/Font") {
            walker.usage.open_fonts.insert(font.get_id());
        }
        walker.resources(&resources);
    }
    Ok(walker.usage)
}

/// All names in a content stream, or `None` if the end of the stream is damaged.
pub(super) fn names(data: &[u8]) -> Option<HashSet<String>> {
    let mut tokens = Tokens::new(data);
    let names = tokens
        .by_ref()
        .filter_map(|token| match token {
            Token::Name(name) => Some(name),
            _ => None,
        })
        .collect();
    (!tokens.broken).then_some(names)
}

struct Walker {
    usage: Usage,
    /// Images in a form XObject, at the scale of the form, by form and inherited resources.
    forms: HashMap<(u32, u32), Sizes>,
    /// Forms being read now, to stop at a loop.
    active: Vec<u32>,
    /// Patterns, masks, and Type 3 fonts that were already read.
    side: HashSet<u32>,
}

#[derive(Clone, Copy)]
struct Font {
    id: u32,
    wide: bool,
}

impl Walker {
    fn page(&mut self, page: &QPdfDictionary) {
        let resources = inherited(page, "/Resources").and_then(as_dict);
        let unit = page.get("/UserUnit").and_then(as_number).unwrap_or(1.0);
        let mut sizes = Sizes::new();
        match page.get_page_content_data() {
            Ok(data) => {
                let start = [unit, 0.0, 0.0, unit, 0.0, 0.0];
                self.walk(&data, resources.as_ref(), start, &mut sizes);
            }
            Err(_) if page.has("/Contents") => self.usage.complete = false,
            Err(_) => {}
        }
        merge(&mut self.usage.images, &sizes, 1.0);

        let annotations = array(page, "/Annots");
        for annotation in annotations.iter().flat_map(|list| list.iter()) {
            let Some(appearances) = as_dict(annotation).and_then(|a| dict(&a, "/AP")) else {
                continue;
            };
            for key in appearances.keys() {
                let Some(appearance) = appearances.get(&key) else {
                    continue;
                };
                if let Some(states) = as_dict(appearance.clone()) {
                    for state in states.keys() {
                        if let Some(form) = states.get(&state).and_then(as_stream) {
                            self.side_form(&form, resources.as_ref());
                        }
                    }
                } else if let Some(form) = as_stream(appearance) {
                    self.side_form(&form, resources.as_ref());
                }
            }
        }
    }

    /// Reads content that is drawn at an unknown size.
    fn side_form(&mut self, form: &QPdfStream, parent: Option<&QPdfDictionary>) {
        let id = form.get_id();
        if id != 0 && !self.side.insert(id) {
            return;
        }
        let mut sizes = Sizes::new();
        self.form(form, parent, UNKNOWN, &mut sizes);
        merge(&mut self.usage.images, &sizes, 1.0);
    }

    /// Reads the content that resources refer to without a `Do`.
    fn resources(&mut self, resources: &QPdfDictionary) {
        let id = resources.get_id();
        if id != 0 && !self.side.insert(id) {
            return;
        }
        for pattern in entries(resources, "/Pattern")
            .into_iter()
            .filter_map(as_stream)
        {
            self.side_form(&pattern, Some(resources));
        }
        for state in entries(resources, "/ExtGState")
            .into_iter()
            .filter_map(as_dict)
        {
            if let Some(font) = array(&state, "/Font").and_then(|font| font.get(0)) {
                self.usage.open_fonts.insert(font.get_id());
            }
            if let Some(group) = dict(&state, "/SMask").and_then(|mask| stream(&mask, "/G")) {
                self.side_form(&group, Some(resources));
            }
        }
        for font in entries(resources, "/Font").into_iter().filter_map(as_dict) {
            if name(&font, "/Subtype").as_deref() != Some("/Type3") {
                continue;
            }
            let own = dict(&font, "/Resources");
            for glyph in entries(&font, "/CharProcs")
                .into_iter()
                .filter_map(as_stream)
            {
                self.side_form(&glyph, own.as_ref().or(Some(resources)));
            }
        }
    }

    fn form(
        &mut self,
        form: &QPdfStream,
        parent: Option<&QPdfDictionary>,
        ctm: Matrix,
        sizes: &mut Sizes,
    ) {
        let id = form.get_id();
        let dictionary = form.get_dictionary();
        let own = dict(&dictionary, "/Resources");
        let resources = own.as_ref().or(parent);
        let key = (
            id,
            if own.is_some() {
                0
            } else {
                parent.map_or(0, |p| p.get_id())
            },
        );
        // A form without its own resources can only be remembered if its parent has an ID.
        let remember = id != 0 && (own.is_some() || key.1 != 0);

        if !remember || !self.forms.contains_key(&key) {
            if self.active.len() >= MAX_DEPTH || (id != 0 && self.active.contains(&id)) {
                self.usage.complete = false;
                return;
            }
            let Ok(data) = form.get_data(StreamDecodeLevel::Generalized) else {
                self.usage.complete = false;
                return;
            };
            let mut inner = Sizes::new();
            self.active.push(id);
            let matrix = numbers(&dictionary, "/Matrix").unwrap_or(IDENTITY);
            self.walk(&data, resources, matrix, &mut inner);
            self.active.pop();
            if !remember {
                merge(sizes, &inner, stretch(ctm));
                return;
            }
            self.forms.insert(key, inner);
        }
        merge(sizes, &self.forms[&key], stretch(ctm));
    }

    fn walk(
        &mut self,
        data: &[u8],
        resources: Option<&QPdfDictionary>,
        start: Matrix,
        sizes: &mut Sizes,
    ) {
        if let Some(resources) = resources {
            self.resources(resources);
        }
        let xobjects = resources.and_then(|r| dict(r, "/XObject"));
        let font_resources = resources.and_then(|r| dict(r, "/Font"));
        let mut fonts: HashMap<String, Option<Font>> = HashMap::new();

        let mut ctm = start;
        let mut font: Option<Font> = None;
        let mut saved = Vec::new();
        let mut numbers: Vec<f64> = Vec::new();
        let mut strings: Vec<Vec<u8>> = Vec::new();
        let mut last_name = String::new();

        let mut tokens = Tokens::new(data);
        for token in tokens.by_ref() {
            match token {
                Token::Number(number) => numbers.push(number),
                Token::Text(text) => strings.push(text),
                Token::Name(name) => last_name = name,
                Token::Other => {}
                Token::Operator(operator) => {
                    match operator {
                        b"q" => saved.push((ctm, font)),
                        b"Q" => (ctm, font) = saved.pop().unwrap_or((ctm, font)),
                        b"cm" => {
                            if let Some(matrix) = numbers.last_chunk::<6>() {
                                ctm = multiply(*matrix, ctm);
                            }
                        }
                        b"Do" => {
                            let object = xobjects.as_ref().and_then(|x| x.get(&last_name));
                            if let Some(object) = object.and_then(as_stream) {
                                self.draw(&object, resources, ctm, sizes);
                            }
                        }
                        b"Tf" => {
                            font = *fonts.entry(last_name.clone()).or_insert_with(|| {
                                let font = as_dict(font_resources.as_ref()?.get(&last_name)?)?;
                                Some(Font {
                                    id: font.get_id(),
                                    wide: name(&font, "/Subtype")? == "/Type0",
                                })
                            });
                        }
                        b"Tj" | b"TJ" | b"'" | b"\"" => {
                            // The font may also come from a graphics state, which `open_fonts`
                            // covers.
                            if let Some(font) = font {
                                self.show(font, &strings);
                            }
                        }
                        operator if OPERATORS.contains(&operator) => {}
                        _ => self.usage.complete = false,
                    }
                    numbers.clear();
                    strings.clear();
                }
            }
        }
        if tokens.broken {
            self.usage.complete = false;
        }
    }

    fn show(&mut self, font: Font, strings: &[Vec<u8>]) {
        let codes = self.usage.fonts.entry(font.id).or_insert_with(Codes::new);
        for text in strings {
            if font.wide {
                for pair in text.chunks(2) {
                    let low = pair.get(1).copied().unwrap_or(0);
                    codes.insert(u16::from_be_bytes([pair[0], low]));
                }
            } else {
                text.iter().for_each(|byte| codes.insert((*byte).into()));
            }
        }
    }

    fn draw(
        &mut self,
        object: &QPdfStream,
        parent: Option<&QPdfDictionary>,
        ctm: Matrix,
        sizes: &mut Sizes,
    ) {
        let dictionary = object.get_dictionary();
        match name(&dictionary, "/Subtype").as_deref() {
            Some("/Image") => {
                let drawn = (ctm[0].hypot(ctm[1]), ctm[2].hypot(ctm[3]));
                let masks = ["/SMask", "/Mask"].map(|key| stream(&dictionary, key));
                let ids = masks.iter().flatten().map(|mask| mask.get_id());
                for id in ids.chain([object.get_id()]) {
                    grow(sizes, id, drawn);
                }
            }
            Some("/Form") => self.form(object, parent, ctm, sizes),
            _ => {}
        }
    }
}

fn entries(resources: &QPdfDictionary, key: &str) -> Vec<QPdfObject> {
    let Some(category) = dict(resources, key) else {
        return Vec::new();
    };
    category
        .keys()
        .iter()
        .filter_map(|key| category.get(key))
        .collect()
}

fn grow(sizes: &mut Sizes, id: u32, drawn: (f64, f64)) {
    let size = sizes.entry(id).or_default();
    *size = (size.0.max(drawn.0), size.1.max(drawn.1));
}

fn merge(sizes: &mut Sizes, inner: &Sizes, scale: f64) {
    for (id, (width, height)) in inner {
        grow(sizes, *id, (width * scale, height * scale));
    }
}

/// The largest factor by which a matrix makes something longer.
fn stretch([a, b, c, d, ..]: Matrix) -> f64 {
    let sum = a * a + b * b + c * c + d * d;
    let det = a * d - b * c;
    ((sum + (sum * sum - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt()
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

/// The operators that need no action here. Anything else means that the content was misread.
const OPERATORS: &[&[u8]] = &[
    b"b", b"B", b"b*", b"B*", b"BDC", b"BI", b"BMC", b"BT", b"BX", b"c", b"CS", b"cs", b"d", b"d0",
    b"d1", b"DP", b"EMC", b"ET", b"EX", b"f", b"F", b"f*", b"G", b"g", b"gs", b"h", b"i", b"j",
    b"J", b"K", b"k", b"l", b"m", b"M", b"MP", b"n", b"re", b"RG", b"rg", b"ri", b"s", b"S", b"SC",
    b"sc", b"SCN", b"scn", b"sh", b"T*", b"Tc", b"Td", b"TD", b"TL", b"Tm", b"Tr", b"Ts", b"Tw",
    b"Tz", b"v", b"w", b"W", b"W*", b"y", b"true", b"false", b"null",
];

#[derive(Debug, PartialEq)]
enum Token<'a> {
    Number(f64),
    Name(String),
    Text(Vec<u8>),
    Operator(&'a [u8]),
    Other,
}

struct Tokens<'a> {
    data: &'a [u8],
    at: usize,
    /// The data ended inside a string or an inline image.
    broken: bool,
}

impl<'a> Tokens<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            broken: false,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }

    fn next_byte(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.at += 1;
        Some(byte)
    }

    fn regular(&mut self) -> &'a [u8] {
        let from = self.at;
        while self
            .peek()
            .is_some_and(|b| !is_space(b) && !is_delimiter(b))
        {
            self.at += 1;
        }
        &self.data[from..self.at]
    }

    /// Reads a string after its opening parenthesis.
    fn literal(&mut self) -> Vec<u8> {
        let mut text = Vec::new();
        let mut depth = 1;
        while let Some(byte) = self.next_byte() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return text;
                    }
                }
                b'\\' => {
                    let Some(escaped) = self.next_byte() else {
                        break;
                    };
                    match escaped {
                        b'n' => text.push(b'\n'),
                        b'r' => text.push(b'\r'),
                        b't' => text.push(b'\t'),
                        b'b' => text.push(8),
                        b'f' => text.push(12),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut code = u32::from(escaped - b'0');
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(digit @ b'0'..=b'7') => {
                                        code = code * 8 + u32::from(digit - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            text.push(code as u8);
                        }
                        other => text.push(other),
                    }
                    continue;
                }
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.at += 1;
                    }
                    text.push(b'\n');
                    continue;
                }
                _ => {}
            }
            text.push(byte);
        }
        self.broken = true;
        text
    }

    /// Reads a hexadecimal string after its opening bracket.
    fn hexadecimal(&mut self) -> Vec<u8> {
        let mut digits = Vec::new();
        while let Some(byte) = self.next_byte() {
            if byte == b'>' {
                return digits
                    .chunks(2)
                    .map(|pair| pair[0] << 4 | pair.get(1).copied().unwrap_or(0))
                    .collect();
            }
            match char::from(byte).to_digit(16) {
                Some(digit) => digits.push(digit as u8),
                None if is_space(byte) => {}
                None => self.broken = true,
            }
        }
        self.broken = true;
        Vec::new()
    }

    /// Skips the data of an inline image. The data may contain `EI` by chance, so the end only
    /// counts if text follows it.
    fn skip_inline_image(&mut self) {
        while let Some(rest) = self.data.get(self.at..).filter(|rest| rest.len() >= 3) {
            let ends = is_space(rest[0]) && &rest[1..3] == b"EI";
            let after = &rest[3..rest.len().min(24)];
            if ends
                && after.first().is_none_or(|b| is_space(*b))
                && after.iter().all(|b| is_space(*b) || (32..127).contains(b))
            {
                self.at += 3;
                return;
            }
            self.at += 1;
        }
        self.broken = true;
        self.at = self.data.len();
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        while self.peek().is_some_and(is_space) {
            self.at += 1;
        }
        let first = self.peek()?;
        if !is_delimiter(first) {
            let word = self.regular();
            if word == b"ID" {
                self.skip_inline_image();
                return Some(Token::Other);
            }
            if matches!(first, b'0'..=b'9' | b'+' | b'-' | b'.') {
                let number = std::str::from_utf8(word).ok().and_then(|w| w.parse().ok());
                return Some(Token::Number(number.unwrap_or(0.0)));
            }
            return Some(Token::Operator(word));
        }
        self.at += 1;
        Some(match first {
            b'%' => {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
                Token::Other
            }
            b'(' => Token::Text(self.literal()),
            b'/' => Token::Name(format!("/{}", decode_name(self.regular()))),
            b'<' if self.peek() == Some(b'<') => {
                self.at += 1;
                Token::Other
            }
            b'<' => Token::Text(self.hexadecimal()),
            _ => Token::Other,
        })
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delimiter(byte: u8) -> bool {
    b"()<>[]{}/%".contains(&byte)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_strings() {
        let tokens: Vec<_> = Tokens::new(br"(a\(b\051(c)\101\n) <4 14> Tj").collect();
        assert_eq!(
            tokens,
            [
                Token::Text(b"a(b)(c)A\n".to_vec()),
                Token::Text(vec![0x41, 0x40]),
                Token::Operator(b"Tj"),
            ]
        );
    }

    #[test]
    fn skips_inline_images() {
        let mut tokens = Tokens::new(b"BI /W 1 ID \x01 EI \xff( EI Q");
        assert_eq!(tokens.by_ref().last(), Some(Token::Operator(b"Q")));
        assert!(!tokens.broken);
    }

    #[test]
    fn notices_an_unclosed_string() {
        let mut tokens = Tokens::new(b"(abc Tj");
        tokens.by_ref().for_each(drop);
        assert!(tokens.broken);
    }

    #[test]
    fn measures_the_stretch_of_a_matrix() {
        assert_eq!(stretch([0.0, 3.0, -2.0, 0.0, 9.0, 9.0]), 3.0);
        assert_eq!(stretch(IDENTITY), 1.0);
    }
}
