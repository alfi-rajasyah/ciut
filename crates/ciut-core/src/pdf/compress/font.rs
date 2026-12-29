//! Shrinks embedded TrueType fonts.
//!
//! Glyphs keep their numbers, so no text in the document has to change. If it is not certain
//! which glyphs a document needs, all of them stay.

use std::collections::{BTreeMap, HashMap, HashSet};

use qpdf::{QPdf, QPdfDictionary, QPdfObjectLike, QPdfStream, StreamDecodeLevel};

use crate::pdf::{
    content::Usage,
    document::objects,
    object::{array, as_dict, as_name, as_number, dict, integer, name, stream},
};

/// An embedded font file with everything that decides which of its glyphs are needed.
pub(super) struct FontFile {
    pub(super) id: u32,
    data: Vec<u8>,
    uses: Vec<Use>,
    font_name: String,
}

/// How one font dictionary uses the font file.
enum Use {
    /// Unknown, so every glyph is needed.
    All,
    /// A composite font: two-byte codes select glyphs directly or through a map.
    Composite {
        codes: Vec<u16>,
        map: Option<Vec<u8>>,
    },
    /// A simple font: one-byte codes select glyphs through the tables in the font.
    Simple {
        codes: Vec<u8>,
        names: HashMap<u8, String>,
        /// Codes that are not in `names` follow the StandardEncoding of PDF.
        standard: bool,
    },
}

pub(super) fn collect(pdf: &QPdf, usage: &Usage) -> Vec<FontFile> {
    let mut uses: BTreeMap<u32, (Vec<Use>, String)> = BTreeMap::new();
    let mut descriptors = HashSet::new();
    for (id, object) in objects(pdf) {
        let Some(font) = as_dict(object) else {
            continue;
        };
        if stream(&font, "/FontFile2").is_some() {
            descriptors.insert(id);
        }
        let descendant = array(&font, "/DescendantFonts")
            .and_then(|fonts| fonts.get(0))
            .and_then(as_dict);
        let Some(descriptor) = dict(descendant.as_ref().unwrap_or(&font), "/FontDescriptor") else {
            continue;
        };
        let Some(file) = stream(&descriptor, "/FontFile2") else {
            continue;
        };
        // The dictionary of a descendant font also gets here, through its own object. It says
        // nothing about the characters, so only its parent counts.
        if name(&font, "/Subtype").is_some_and(|subtype| subtype.starts_with("/CIDFont")) {
            continue;
        }
        let found = if !usage.complete || usage.open_fonts.contains(&id) {
            Use::All
        } else {
            find_use(&font, descendant.as_ref(), &descriptor, id, usage).unwrap_or(Use::All)
        };
        descriptors.remove(&descriptor.get_id());
        let entry = uses.entry(file.get_id()).or_default();
        entry.0.push(found);
        entry.1 = name(&descriptor, "/FontName").unwrap_or_default();
    }
    // A descriptor without a known font still needs its whole file.
    for id in descriptors {
        let descriptor = pdf.get_object_by_id(id, 0).and_then(as_dict);
        if let Some(file) = descriptor.and_then(|d| stream(&d, "/FontFile2")) {
            uses.entry(file.get_id()).or_default().0.push(Use::All);
        }
    }

    uses.into_iter()
        .filter(|(id, _)| *id != 0)
        .filter_map(|(id, (uses, font_name))| {
            let file: QPdfStream = pdf.get_object_by_id(id, 0)?.into();
            let data = file.get_data(StreamDecodeLevel::Generalized).ok()?.to_vec();
            Some(FontFile {
                id,
                data,
                uses,
                font_name,
            })
        })
        .collect()
}

/// Returns `None` if the use is not understood.
fn find_use(
    font: &QPdfDictionary,
    descendant: Option<&QPdfDictionary>,
    descriptor: &QPdfDictionary,
    id: u32,
    usage: &Usage,
) -> Option<Use> {
    // A font that no page seems to use may be used in a way that Ciut does not know.
    let codes = usage.fonts.get(&id)?;
    if let Some(descendant) = descendant {
        if !matches!(
            name(font, "/Encoding").as_deref(),
            Some("/Identity-H" | "/Identity-V")
        ) {
            return None;
        }
        let map = match stream(descendant, "/CIDToGIDMap") {
            Some(map) => Some(map.get_data(StreamDecodeLevel::Generalized).ok()?.to_vec()),
            None => None,
        };
        return Some(Use::Composite {
            codes: codes.iter().collect(),
            map,
        });
    }
    if name(font, "/Subtype").as_deref() != Some("/TrueType") {
        return None;
    }
    let mut names = HashMap::new();
    let mut standard = false;
    if let Some(encoding) = dict(font, "/Encoding") {
        let symbolic = integer(descriptor, "/Flags").is_some_and(|flags| flags & 4 != 0);
        standard = !symbolic && !encoding.has("/BaseEncoding");
        let mut code = 0;
        for item in array(&encoding, "/Differences")
            .iter()
            .flat_map(|a| a.iter())
        {
            if let Some(glyph) = as_name(&item) {
                names.insert(
                    u8::try_from(code).ok()?,
                    glyph.trim_start_matches('/').into(),
                );
                code += 1;
            } else {
                code = as_number(item)? as u32;
            }
        }
    }
    Some(Use::Simple {
        codes: codes.iter().map(|code| code as u8).collect(),
        names,
        standard,
    })
}

/// Rebuilds the font. Returns `None` if the file is not a plain TrueType font.
///
/// Without hints, characters have the same outlines but look slightly different on screens with a
/// low resolution, because the reader cannot align them to pixels.
pub(super) fn shrink(file: &FontFile, keep_hints: bool) -> Option<Vec<u8>> {
    let font = Tables::parse(&file.data)?;
    let keep_hints = keep_hints || needs_hints(&file.font_name, &font);
    let used = used_glyphs(&font, &file.uses);
    let simple = file
        .uses
        .iter()
        .any(|u| !matches!(u, Use::Composite { .. }));

    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    for tag in [b"hhea", b"maxp"] {
        tables.insert(*tag, font.get(tag)?.to_vec());
    }
    // Simple fonts find glyphs through these tables. Composite fonts use the number.
    let lookup: &[&[u8; 4]] = if simple {
        &[b"cmap", b"post", b"OS/2"]
    } else {
        &[]
    };
    let hints: &[&[u8; 4]] = if keep_hints {
        &[b"cvt ", b"fpgm", b"prep"]
    } else {
        &[]
    };
    for tag in lookup.iter().chain(hints) {
        if let Some(table) = font.get(tag) {
            tables.insert(**tag, table.to_vec());
        }
    }

    let mut glyf = Vec::new();
    let mut offsets = vec![0u32];
    for glyph in 0..font.glyphs {
        if used.as_ref().is_none_or(|used| used.contains(&glyph)) {
            let outline = font.outline(glyph)?;
            if keep_hints {
                glyf.extend_from_slice(outline);
            } else {
                write_without_hints(outline, &mut glyf)?;
            }
            glyf.resize(glyf.len().next_multiple_of(4), 0);
        }
        offsets.push(glyf.len().try_into().ok()?);
    }
    let short = glyf.len() <= 0x1_FFFE;
    let loca = offsets
        .iter()
        .flat_map(|offset| {
            let bytes = offset.to_be_bytes();
            let half = ((offset / 2) as u16).to_be_bytes();
            if short { half.to_vec() } else { bytes.to_vec() }
        })
        .collect();
    let mut head = font.get(b"head")?.to_vec();
    if head.len() < 54 {
        return None;
    }
    head[8..12].fill(0);
    head[50..52].copy_from_slice(&u16::from(!short).to_be_bytes());

    let mut hmtx = font.get(b"hmtx")?.to_vec();
    if let Some(used) = &used {
        let metrics = usize::from(u16_at(font.get(b"hhea")?, 34)?);
        // The last full entry also counts for all glyphs after it.
        for glyph in 0..metrics.saturating_sub(1) {
            if !used.contains(&(glyph as u16)) {
                hmtx.get_mut(glyph * 4..glyph * 4 + 4)?.fill(0);
            }
        }
    }
    tables.insert(*b"glyf", glyf);
    tables.insert(*b"loca", loca);
    tables.insert(*b"head", head);
    tables.insert(*b"hmtx", hmtx);
    Some(write_font(&tables))
}

/// Some Asian fonts build their characters with instructions and break without them. FreeType
/// keeps a list of these fonts, and this is the same list.
fn needs_hints(font_name: &str, font: &Tables<'_>) -> bool {
    const FAMILIES: [&str; 21] = [
        "cpop",
        "DFGirl-W6-WIN-BF",
        "DFGothic-EB",
        "DFGyoSho-Lt",
        "DFHei",
        "DFHSGothic-W5",
        "DFHSMincho-W3",
        "DFHSMincho-W7",
        "DFKaiSho-SB",
        "DFKaiShu",
        "DFKai-SB",
        "DFMing",
        "DLC",
        "HuaTianKaiTi",
        "HuaTianSongTi",
        "Ming(for ISO10646)",
        "MingLiU",
        "MingMedium",
        "PMingLiU",
        "MingLi43",
        "DFSong",
    ];
    // Names in the font are ASCII or UTF-16. Without the zeros, both read as ASCII.
    let inner: Vec<u8> = font
        .get(b"name")
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|b| *b != 0)
        .collect();
    FAMILIES.iter().any(|family| {
        font_name.contains(family) || inner.windows(family.len()).any(|w| w == family.as_bytes())
    })
}

/// Returns `None` if all glyphs must stay.
fn used_glyphs(font: &Tables<'_>, uses: &[Use]) -> Option<HashSet<u16>> {
    let mut used = HashSet::from([0]);
    let mut lookup = None;
    for one in uses {
        match one {
            Use::All => return None,
            Use::Composite { codes, map: None } => used.extend(codes),
            Use::Composite {
                codes,
                map: Some(map),
            } => {
                used.extend(
                    codes
                        .iter()
                        .filter_map(|code| u16_at(map, usize::from(*code) * 2)),
                );
            }
            Use::Simple {
                codes,
                names,
                standard,
            } => {
                if lookup.is_none() {
                    lookup = Some(Lookup::new(font)?);
                }
                let lookup = lookup.as_ref()?;
                for code in codes {
                    match names.get(code) {
                        Some(name) => lookup.by_name(name, &mut used)?,
                        // StandardEncoding differs from the other encodings here.
                        None if *standard && *code >= 0x80 => return None,
                        None => {}
                    }
                    lookup.by_code(*code, &mut used);
                }
            }
        }
    }
    // Composite glyphs need their parts.
    let mut open: Vec<u16> = used.iter().copied().collect();
    while let Some(glyph) = open.pop() {
        if glyph >= font.glyphs {
            used.remove(&glyph);
            continue;
        }
        for part in parts(font.outline(glyph)?)? {
            if used.insert(part.glyph) {
                open.push(part.glyph);
            }
        }
    }
    Some(used)
}

/// Finds glyphs by character. Readers disagree on the order in which they try the tables, so this
/// returns the glyphs of all of them.
struct Lookup {
    maps: Vec<HashMap<u32, u16>>,
    names: HashMap<String, u16>,
}

impl Lookup {
    /// Returns `None` if a table is not understood.
    fn new(font: &Tables<'_>) -> Option<Self> {
        let cmap = font.get(b"cmap")?;
        let count = usize::from(u16_at(cmap, 2)?);
        let mut maps = Vec::new();
        for index in 0..count {
            let offset = u32_at(cmap, 4 + index * 8 + 4)? as usize;
            maps.push(read_cmap(cmap.get(offset..)?)?);
        }
        Some(Self {
            maps,
            names: font.get(b"post").map(read_post).unwrap_or_default(),
        })
        .filter(|lookup| !lookup.maps.is_empty())
    }

    fn insert(&self, character: u32, used: &mut HashSet<u16>) -> bool {
        let glyphs: Vec<u16> = self
            .maps
            .iter()
            .filter_map(|map| map.get(&character).copied())
            .collect();
        used.extend(&glyphs);
        !glyphs.is_empty()
    }

    fn by_code(&self, code: u8, used: &mut HashSet<u16>) {
        let direct = u32::from(code);
        for base in [0, 0xF000, 0xF100, 0xF200] {
            self.insert(base + direct, used);
        }
        let quotes = match code {
            0x27 => Some('\u{2019}'),
            0x60 => Some('\u{2018}'),
            _ => None,
        };
        for character in [Some(win_ansi(code)), Some(mac_roman(code)), quotes]
            .into_iter()
            .flatten()
        {
            self.by_character(character, used);
        }
    }

    fn by_character(&self, character: char, used: &mut HashSet<u16>) -> bool {
        let unicode = self.insert(character.into(), used);
        let mac = (0x80..=0xFF).find(|code| mac_roman(*code) == character);
        let mac = mac.is_some_and(|code| self.insert(code.into(), used));
        unicode || mac
    }

    /// Returns `None` if the name is unknown.
    fn by_name(&self, name: &str, used: &mut HashSet<u16>) -> Option<()> {
        if name == ".notdef" {
            return Some(());
        }
        let post = self.names.get(name);
        used.extend(post);
        let character = character_of(name);
        let found = character.is_some_and(|character| self.by_character(character, used));
        (found || post.is_some()).then_some(())
    }
}

fn read_cmap(table: &[u8]) -> Option<HashMap<u32, u16>> {
    let mut map = HashMap::new();
    match u16_at(table, 0)? {
        0 => {
            for code in 0..256 {
                map.insert(code, u16::from(*table.get(6 + code as usize)?));
            }
        }
        4 => {
            let double = usize::from(u16_at(table, 6)?);
            for at in (0..double).step_by(2) {
                let end = u16_at(table, 14 + at)?;
                let start = u16_at(table, 16 + double + at)?;
                let delta = u16_at(table, 16 + 2 * double + at)?;
                let range_at = 16 + 3 * double + at;
                let range = usize::from(u16_at(table, range_at)?);
                for code in start..=end {
                    let glyph = if range == 0 {
                        code.wrapping_add(delta)
                    } else {
                        let at = range_at + range + 2 * usize::from(code - start);
                        match u16_at(table, at) {
                            Some(glyph) if glyph != 0 => glyph.wrapping_add(delta),
                            _ => 0,
                        }
                    };
                    map.insert(code.into(), glyph);
                }
            }
        }
        6 => {
            let first = u32::from(u16_at(table, 6)?);
            for index in 0..u16_at(table, 8)? {
                let glyph = u16_at(table, 10 + 2 * usize::from(index))?;
                map.insert(first + u32::from(index), glyph);
            }
        }
        12 => {
            for group in 0..u32_at(table, 12)? as usize {
                let at = 16 + group * 12;
                let (start, end) = (u32_at(table, at)?, u32_at(table, at + 4)?);
                let glyph = u32_at(table, at + 8)?;
                // A font has at most 65536 glyphs, so a longer range is damage.
                if end.checked_sub(start)? > 0xFFFF {
                    return None;
                }
                for code in start..=end {
                    map.insert(code, glyph.wrapping_add(code - start) as u16);
                }
            }
        }
        // Variation sequences do not matter for one-byte codes.
        14 => {}
        _ => return None,
    }
    map.retain(|_, glyph| *glyph != 0);
    Some(map)
}

/// Glyph names that the font defines itself. The 258 standard names do not matter, because the
/// character of the name leads to the same glyph.
fn read_post(table: &[u8]) -> HashMap<String, u16> {
    let mut names = HashMap::new();
    if u32_at(table, 0) != Some(0x0002_0000) {
        return names;
    }
    let count = usize::from(u16_at(table, 32).unwrap_or(0));
    let mut at = 34 + count * 2;
    let mut texts = Vec::new();
    while let Some(length) = table.get(at) {
        let end = at + 1 + usize::from(*length);
        let Some(text) = table.get(at + 1..end) else {
            break;
        };
        texts.push(String::from_utf8_lossy(text));
        at = end;
    }
    for glyph in 0..count {
        let index = u16_at(table, 34 + glyph * 2).unwrap_or(0);
        if let Some(text) = usize::from(index)
            .checked_sub(258)
            .and_then(|i| texts.get(i))
        {
            names.insert(text.to_string(), glyph as u16);
        }
    }
    names
}

/// The most common glyph names. The caller handles names that are not here.
fn character_of(name: &str) -> Option<char> {
    const NAMES: &str = "space exclam quotedbl numbersign dollar percent ampersand quotesingle \
        parenleft parenright asterisk plus comma hyphen period slash zero one two three four five \
        six seven eight nine colon semicolon less equal greater question at";
    const BRACKETS: &str = "bracketleft backslash bracketright asciicircum underscore grave";
    const BRACES: &str = "braceleft bar braceright asciitilde";
    const OTHER: [(&str, char); 20] = [
        ("quoteleft", '‘'),
        ("quoteright", '’'),
        ("quotedblleft", '“'),
        ("quotedblright", '”'),
        ("quotesinglbase", '‚'),
        ("quotedblbase", '„'),
        ("endash", '–'),
        ("emdash", '—'),
        ("bullet", '•'),
        ("ellipsis", '…'),
        ("fi", '\u{FB01}'),
        ("fl", '\u{FB02}'),
        ("degree", '°'),
        ("copyright", '©'),
        ("registered", '®'),
        ("trademark", '™'),
        ("section", '§'),
        ("periodcentered", '·'),
        ("multiply", '×'),
        ("minus", '−'),
    ];
    let mut letters = name.chars();
    if let (Some(letter), None) = (letters.next(), letters.next()) {
        return Some(letter);
    }
    if let Some(digits) = name.strip_prefix("uni").filter(|digits| digits.len() == 4) {
        return char::from_u32(u32::from_str_radix(digits, 16).ok()?);
    }
    for (first, list) in [(0x20, NAMES), (0x5B, BRACKETS), (0x7B, BRACES)] {
        if let Some(index) = list.split_whitespace().position(|item| item == name) {
            return char::from_u32(first + index as u32);
        }
    }
    OTHER
        .iter()
        .find(|(item, _)| *item == name)
        .map(|(_, c)| *c)
}

fn win_ansi(code: u8) -> char {
    const HIGH: &str = "€•‚ƒ„…†‡ˆ‰Š‹Œ•Ž••‘’“”•–—˜™š›œ•žŸ";
    match code {
        0x80..=0x9F => HIGH.chars().nth(usize::from(code - 0x80)).unwrap_or('•'),
        _ => code.into(),
    }
}

fn mac_roman(code: u8) -> char {
    const HIGH: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø\
        ¿¡¬√ƒ≈∆«»…\u{A0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{F8FF}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
    match code {
        0x80.. => HIGH.chars().nth(usize::from(code - 0x80)).unwrap_or('•'),
        _ => code.into(),
    }
}

struct Tables<'a> {
    tables: HashMap<[u8; 4], &'a [u8]>,
    glyphs: u16,
    long_offsets: bool,
}

impl<'a> Tables<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if !matches!(data.get(..4)?, [0, 1, 0, 0] | b"true") {
            return None;
        }
        let mut tables = HashMap::new();
        for index in 0..usize::from(u16_at(data, 4)?) {
            let entry = data.get(12 + index * 16..28 + index * 16)?;
            let start = u32_at(entry, 8)? as usize;
            let length = u32_at(entry, 12)? as usize;
            let tag = entry.first_chunk::<4>()?;
            // The last table is often cut short by a few bytes of padding.
            let table = data.get(start..start.checked_add(length)?.min(data.len()));
            tables.insert(*tag, table.unwrap_or_default());
        }
        let glyphs = u16_at(tables.get(b"maxp")?, 4)?;
        let long_offsets = u16_at(tables.get(b"head")?, 50)? != 0;
        Some(Self {
            tables,
            glyphs,
            long_offsets,
        })
    }

    fn get(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.tables.get(tag).copied()
    }

    /// The data of a glyph, which is empty for a space.
    fn outline(&self, glyph: u16) -> Option<&'a [u8]> {
        let loca = self.get(b"loca")?;
        let offset = |index: usize| {
            if self.long_offsets {
                Some(u32_at(loca, index * 4)? as usize)
            } else {
                Some(usize::from(u16_at(loca, index * 2)?) * 2)
            }
        };
        let index = usize::from(glyph);
        self.get(b"glyf")?.get(offset(index)?..offset(index + 1)?)
    }
}

const ARGS_ARE_WORDS: u16 = 0x1;
const HAS_SCALE: u16 = 0x8;
const MORE_PARTS: u16 = 0x20;
const HAS_TWO_SCALES: u16 = 0x40;
const HAS_MATRIX: u16 = 0x80;
const HAS_INSTRUCTIONS: u16 = 0x100;

struct Part {
    flags_at: usize,
    glyph: u16,
    end: usize,
}

/// The parts of a composite glyph. Empty for other glyphs.
fn parts(outline: &[u8]) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    if outline.is_empty() || u16_at(outline, 0)? < 0x8000 {
        return Some(parts);
    }
    let mut at = 10;
    loop {
        let flags = u16_at(outline, at)?;
        let glyph = u16_at(outline, at + 2)?;
        let mut end = at + if flags & ARGS_ARE_WORDS != 0 { 8 } else { 6 };
        end += match flags {
            f if f & HAS_SCALE != 0 => 2,
            f if f & HAS_TWO_SCALES != 0 => 4,
            f if f & HAS_MATRIX != 0 => 8,
            _ => 0,
        };
        parts.push(Part {
            flags_at: at,
            glyph,
            end,
        });
        if flags & MORE_PARTS == 0 {
            return Some(parts);
        }
        at = end;
    }
}

fn write_without_hints(outline: &[u8], out: &mut Vec<u8>) -> Option<()> {
    if outline.is_empty() {
        return Some(());
    }
    let parts = parts(outline)?;
    if let Some(last) = parts.last() {
        let start = out.len();
        out.extend_from_slice(outline.get(..last.end)?);
        for part in &parts {
            let flags = u16_at(outline, part.flags_at)? & !HAS_INSTRUCTIONS;
            let at = start + part.flags_at;
            out[at..at + 2].copy_from_slice(&flags.to_be_bytes());
        }
        return Some(());
    }
    let contours = usize::from(u16_at(outline, 0)?);
    let length_at = 10 + contours * 2;
    if contours == 0 {
        out.extend_from_slice(outline);
        return Some(());
    }
    let length = usize::from(u16_at(outline, length_at)?);
    out.extend_from_slice(outline.get(..length_at)?);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(outline.get(length_at + 2 + length..)?);
    Some(())
}

fn write_font(tables: &BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let count = tables.len() as u16;
    let power = count.ilog2() as u16;
    let range = 16 << power;
    let mut out = vec![0, 1, 0, 0];
    for value in [count, range, power, count * 16 - range] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    let mut offset = 12 + tables.len() * 16;
    let mut head_at = 0;
    for (tag, table) in tables {
        if tag == b"head" {
            head_at = offset;
        }
        out.extend_from_slice(tag);
        for value in [checksum(table), offset as u32, table.len() as u32] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        offset += table.len().next_multiple_of(4);
    }
    for table in tables.values() {
        out.extend_from_slice(table);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&out));
    out[head_at + 8..head_at + 12].copy_from_slice(&adjustment.to_be_bytes());
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0, |sum: u32, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A font with four glyphs: empty, a triangle with a hint, a composite of it, and a second
    /// triangle. The characters A, B, and C lead to glyphs 1, 2, and 3.
    fn sample() -> Vec<u8> {
        let words = |words: &[u16]| -> Vec<u8> {
            words.iter().flat_map(|word| word.to_be_bytes()).collect()
        };
        let mut triangle = words(&[1, 0, 0, 100, 100, 2, 3]);
        triangle.extend([0xB0, 0x01, 0x21, 1, 1, 1]);
        triangle.extend(words(&[0, 100, 0, 0, 0, 100]));
        triangle.push(0);
        let composite = words(&[0xFFFF, 0, 0, 100, 100, 0x0102, 1, 0, 1, 0x2100]);
        let mut glyf = Vec::new();
        let mut loca = vec![0, 0];
        for outline in [&triangle, &composite, &triangle] {
            glyf.extend_from_slice(outline);
            glyf.resize(glyf.len().next_multiple_of(2), 0);
            loca.push((glyf.len() / 2) as u16);
        }
        let mut head = vec![0; 54];
        head[12..16].copy_from_slice(&0x5F0F_3CF5_u32.to_be_bytes());
        let mut hhea = vec![0; 36];
        hhea[35] = 4;
        let mut cmap = words(&[0, 1, 1, 0, 0, 12, 6, 16, 0, 65, 3]);
        cmap.extend(words(&[1, 2, 3]));
        let tables = [
            (*b"cmap", cmap),
            (*b"fpgm", vec![0x2D]),
            (*b"GPOS", vec![7; 100]),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", words(&[500, 0, 600, 0, 700, 0, 800, 0])),
            (*b"loca", words(&loca)),
            (*b"maxp", words(&[1, 0, 4])),
        ];
        write_font(&BTreeMap::from(tables))
    }

    fn file(one: Use) -> FontFile {
        FontFile {
            id: 1,
            data: sample(),
            uses: vec![one],
            font_name: "/ABCDEF+Sample".into(),
        }
    }

    fn simple(codes: &[u8]) -> Use {
        Use::Simple {
            codes: codes.to_vec(),
            names: HashMap::new(),
            standard: false,
        }
    }

    fn sizes(font: &[u8]) -> Vec<usize> {
        let font = Tables::parse(font).unwrap();
        (0..4)
            .map(|glyph| font.outline(glyph).unwrap().len())
            .collect()
    }

    #[test]
    fn keeps_only_used_glyphs_and_their_parts() {
        let result = shrink(&file(simple(b"B")), false).unwrap();
        // The triangle lost 3 bytes of instructions, the composite 4 bytes.
        assert_eq!(sizes(&result), [0, 32, 16, 0]);
        let font = Tables::parse(&result).unwrap();
        assert!(font.get(b"GPOS").is_none() && font.get(b"fpgm").is_none());
        assert_eq!(font.get(b"hmtx").unwrap()[8..10], 700u16.to_be_bytes());
        assert_eq!(checksum(&result), 0xB1B0_AFBA);
        assert_eq!(
            u16_at(font.outline(2).unwrap(), 10).unwrap() & HAS_INSTRUCTIONS,
            0
        );
    }

    #[test]
    fn composite_fonts_select_glyphs_by_number_or_map() {
        let used = |codes: &[u16], map: Option<Vec<u8>>| {
            let codes = codes.to_vec();
            sizes(&shrink(&file(Use::Composite { codes, map }), false).unwrap())
        };
        assert_eq!(used(&[3], None), [0, 0, 0, 32]);
        assert_eq!(used(&[1], Some(vec![0, 0, 0, 3])), [0, 0, 0, 32]);
    }

    #[test]
    fn keeps_all_glyphs_when_in_doubt() {
        let all = [0, 32, 16, 32];
        assert_eq!(sizes(&shrink(&file(Use::All), false).unwrap()), all);
        let unknown_name = Use::Simple {
            codes: vec![1],
            names: HashMap::from([(1, "mystery".into())]),
            standard: false,
        };
        assert_eq!(sizes(&shrink(&file(unknown_name), false).unwrap()), all);
    }

    #[test]
    fn can_keep_hints() {
        let result = shrink(&file(simple(b"C")), true).unwrap();
        assert!(Tables::parse(&result).unwrap().get(b"fpgm").is_some());
        assert!(sizes(&result)[3] > 32);
        let mut tricky = file(simple(b"C"));
        tricky.font_name = "/ABCDEF+MingLiU".into();
        assert_eq!(shrink(&tricky, false).unwrap(), result);
    }

    #[test]
    fn a_damaged_font_does_not_panic() {
        let good = sample();
        for at in 0..good.len() {
            for value in [0, 0xFF] {
                let mut font = file(simple(b"ABC"));
                font.data[at] = value;
                shrink(&font, false);
                font.data.truncate(at);
                shrink(&font, false);
            }
        }
    }

    #[test]
    fn encodings_have_all_codes() {
        assert_eq!(win_ansi(0x92), '’');
        assert_eq!(win_ansi(0x9F), 'Ÿ');
        assert_eq!(win_ansi(0xE9), 'é');
        assert_eq!(mac_roman(0x8E), 'é');
        assert_eq!(mac_roman(0xD5), '’');
        assert_eq!(mac_roman(0xFF), 'ˇ');
    }

    #[test]
    fn knows_glyph_names() {
        assert_eq!(character_of("A"), Some('A'));
        assert_eq!(character_of("at"), Some('@'));
        assert_eq!(character_of("grave"), Some('`'));
        assert_eq!(character_of("asciitilde"), Some('~'));
        assert_eq!(character_of("uni20AC"), Some('€'));
        assert_eq!(character_of("g123"), None);
    }
}
