// SPDX-License-Identifier: MIT OR Apache-2.0

//! Text decoding (specification 2, 2.6).
//!
//! The mapping tables of character sets 3 to 6 are the normative tables of
//! `sacd-spec/spec/charsets` (CC0-1.0), embedded verbatim and parsed on first use.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Upper bound of a text string in bytes (specification 2, 2.6.4).
pub const MAX_STRING_BYTES: usize = 4096;

/// A character set code's decoding (specification 2, 2.6.2), from its low 3 bits.
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Charset {
    /// Codes 0, 1, 2 and 7: every byte maps to U+0000 to U+00FF.
    Latin1,
    /// Code 3: Shift_JIS-X0213.
    ShiftJisX0213,
    /// Code 4: EUC-KR (KS X 1001).
    EucKr,
    /// Code 5: EUC-CN (GB 2312).
    EucCn,
    /// Code 6: Big5.
    Big5,
}

impl Charset {
    /// The decoding selected by a stored character set code; only the low 3 bits count.
    pub fn from_code(code: u8) -> Charset {
        match code & 7 {
            3 => Charset::ShiftJisX0213,
            4 => Charset::EucKr,
            5 => Charset::EucCn,
            6 => Charset::Big5,
            _ => Charset::Latin1,
        }
    }
}

const NONE: u32 = u32::MAX;
const PAIR_FLAG: u32 = 0x8000_0000;

/// A parsed mapping table: dense lookups for single bytes and byte pairs.
struct Table {
    single: Vec<u32>,
    pairs: Vec<u32>,
    /// Two-code-point entries; a `pairs` value with `PAIR_FLAG` set indexes this.
    double: Vec<(u32, u32)>,
}

impl Table {
    fn parse(src: &str) -> Table {
        let mut t = Table { single: vec![NONE; 256], pairs: vec![NONE; 65536], double: Vec::new() };
        for line in src.lines() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((seq, cps)) = line.split_once('\t') else { continue };
            let mut points = cps
                .split(' ')
                .filter_map(|c| c.strip_prefix("U+").and_then(|h| u32::from_str_radix(h, 16).ok()));
            let (Some(first), second) = (points.next(), points.next()) else { continue };
            let value = match second {
                None => first,
                Some(second) => {
                    let Ok(idx) = u32::try_from(t.double.len()) else { continue };
                    t.double.push((first, second));
                    PAIR_FLAG | idx
                }
            };
            let Ok(key) = u16::from_str_radix(seq, 16) else { continue };
            match seq.len() {
                2 => {
                    if let Some(slot) = t.single.get_mut(usize::from(key)) {
                        *slot = value;
                    }
                }
                4 => {
                    if let Some(slot) = t.pairs.get_mut(usize::from(key)) {
                        *slot = value;
                    }
                }
                _ => {}
            }
        }
        t
    }

    fn push(&self, value: u32, out: &mut String) {
        if value & PAIR_FLAG != 0 {
            let idx = (value & !PAIR_FLAG) as usize;
            if let Some(&(a, b)) = self.double.get(idx) {
                push_cp(a, out);
                push_cp(b, out);
            } else {
                out.push('\u{FFFD}');
            }
        } else {
            push_cp(value, out);
        }
    }
}

fn push_cp(cp: u32, out: &mut String) {
    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
}

fn table(cs: Charset) -> Option<&'static Table> {
    static SJIS: OnceLock<Table> = OnceLock::new();
    static EUCKR: OnceLock<Table> = OnceLock::new();
    static EUCCN: OnceLock<Table> = OnceLock::new();
    static BIG5: OnceLock<Table> = OnceLock::new();
    Some(match cs {
        Charset::Latin1 => return None,
        Charset::ShiftJisX0213 => {
            SJIS.get_or_init(|| Table::parse(include_str!("../data/charsets/set3-shift-jisx0213.txt")))
        }
        Charset::EucKr => {
            EUCKR.get_or_init(|| Table::parse(include_str!("../data/charsets/set4-euc-kr.txt")))
        }
        Charset::EucCn => {
            EUCCN.get_or_init(|| Table::parse(include_str!("../data/charsets/set5-euc-cn.txt")))
        }
        Charset::Big5 => BIG5.get_or_init(|| Table::parse(include_str!("../data/charsets/set6-big5.txt"))),
    })
}

/// A character's byte sequence in a set: 1 or 2 bytes.
#[derive(Clone, Copy, Debug)]
struct Encoded {
    len: u8,
    bytes: [u8; 2],
}

impl Encoded {
    fn as_slice(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len)).unwrap_or(&self.bytes)
    }
}

/// A mapping table read backwards (specification 9, 9.7.3): each code point, and each
/// two-code-point sequence of set 3, to its numerically smallest byte sequence.
struct Reverse {
    single: HashMap<u32, Encoded>,
    double: HashMap<(u32, u32), Encoded>,
}

impl Reverse {
    fn of(t: &Table) -> Reverse {
        let mut r = Reverse { single: HashMap::new(), double: HashMap::new() };
        // In increasing order of byte sequence, single bytes first, keeping the first: the
        // smallest sequence wins (the canonical encodings of set 6, 9.7.3 item 2).
        let singles = t.single.iter().enumerate().map(|(b, &v)| (Encoded { len: 1, bytes: [b as u8, 0] }, v));
        let pairs = t.pairs.iter().enumerate().map(|(k, &v)| {
            let [hi, lo] = (k as u16).to_be_bytes();
            (Encoded { len: 2, bytes: [hi, lo] }, v)
        });
        for (enc, v) in singles.chain(pairs) {
            if v == NONE {
                continue;
            }
            if v & PAIR_FLAG != 0 {
                if let Some(&pair) = t.double.get((v & !PAIR_FLAG) as usize) {
                    r.double.entry(pair).or_insert(enc);
                }
            } else {
                r.single.entry(v).or_insert(enc);
            }
        }
        r
    }
}

fn reverse(cs: Charset) -> Option<&'static Reverse> {
    static SJIS: OnceLock<Reverse> = OnceLock::new();
    static EUCKR: OnceLock<Reverse> = OnceLock::new();
    static EUCCN: OnceLock<Reverse> = OnceLock::new();
    static BIG5: OnceLock<Reverse> = OnceLock::new();
    let cell = match cs {
        Charset::Latin1 => return None,
        Charset::ShiftJisX0213 => &SJIS,
        Charset::EucKr => &EUCKR,
        Charset::EucCn => &EUCCN,
        Charset::Big5 => &BIG5,
    };
    let t = table(cs)?;
    Some(cell.get_or_init(|| Reverse::of(t)))
}

/// Encodes a text value in the character set of a stored character set code, of which only
/// the low 3 bits count (specification 9, 9.7). Every scalar value that can't be encoded
/// (9.7.1, 9.7.2 and 9.7.3 item 3) is pushed onto `bad` with its zero-based index in
/// `value`, and the bytes returned then leave it out. With nothing pushed, the bytes decode
/// back to `value` under specification 2, 2.6.3 and 2.6.4 (9.7.3 item 5).
pub(crate) fn encode(value: &str, code: u8, bad: &mut Vec<(usize, char)>) -> Vec<u8> {
    let chars: Vec<char> = value.chars().collect();
    let mut out = Vec::with_capacity(value.len());
    let code = code & 7;
    let rev = reverse(Charset::from_code(code));
    // Sets 0, 2 and 7 hold U+0020 to U+00FF, set 1 (ISO 646 IRV) U+0020 to U+007F.
    let latin_max = if code == 1 { 0x7F } else { 0xFF };
    let mut i = 0usize;
    while let Some(&c) = chars.get(i) {
        let cp = u32::from(c);
        // Control characters can't round-trip in any set (9.7.1).
        if cp < 0x20 {
            bad.push((i, c));
            i += 1;
            continue;
        }
        let Some(r) = rev else {
            match u8::try_from(cp) {
                Ok(b) if cp <= latin_max => out.push(b),
                _ => bad.push((i, c)),
            }
            i += 1;
            continue;
        };
        // A two-code-point entry of set 3 first (9.7.3 item 1); the other sets have none.
        if let Some(&next) = chars.get(i + 1) {
            if let Some(enc) = r.double.get(&(cp, u32::from(next))) {
                out.extend_from_slice(enc.as_slice());
                i += 2;
                continue;
            }
        }
        match r.single.get(&cp) {
            Some(enc) => out.extend_from_slice(enc.as_slice()),
            None => bad.push((i, c)),
        }
        i += 1;
    }
    out
}

/// The reserved pairs of set 3 that decode to a single U+FFFD (specification 2, 2.6.3).
const SJIS_RESERVED: [u16; 10] =
    [0x879F, 0x889E, 0x9873, 0x989E, 0xEAA5, 0xEFF8, 0xEFF9, 0xEFFA, 0xEFFB, 0xEFFC];

/// Decodes bytes with a character set (specification 2, 2.6.2 and 2.6.3). Never fails.
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn decode(bytes: &[u8], cs: Charset) -> String {
    let Some(t) = table(cs) else { return latin1(bytes) };
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b0) = bytes.get(i) {
        if let Some(&b1) = bytes.get(i + 1) {
            let pair = u16::from_be_bytes([b0, b1]);
            let v = t.pairs.get(usize::from(pair)).copied().unwrap_or(NONE);
            if v != NONE {
                t.push(v, &mut out);
                i += 2;
                continue;
            }
            if cs == Charset::ShiftJisX0213 && SJIS_RESERVED.contains(&pair) {
                out.push('\u{FFFD}');
                i += 2;
                continue;
            }
        }
        let v = t.single.get(usize::from(b0)).copied().unwrap_or(NONE);
        if v == NONE {
            out.push('\u{FFFD}');
        } else {
            t.push(v, &mut out);
        }
        i += 1;
    }
    out
}

/// Latin-1 bytes as text, each byte the code point of its value: a plain copy when the bytes
/// are ASCII, which is UTF-8 as it stands (#132).
fn latin1(bytes: &[u8]) -> String {
    if bytes.is_ascii() {
        return String::from_utf8(bytes.to_vec()).unwrap_or_default();
    }
    // At most 2 UTF-8 bytes per character.
    let mut s = String::with_capacity(2 * bytes.len());
    s.extend(bytes.iter().map(|&b| char::from(b)));
    s
}

/// The bytes of a text string at `q` in `buf` (specification 2, 2.6.4 item 1): up to the
/// first 0x00, within at most 4096 bytes and the end of the buffer.
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn string_bytes(buf: &[u8], q: usize) -> &[u8] {
    let end = q.saturating_add(MAX_STRING_BYTES).min(buf.len());
    let Some(range) = buf.get(q..end) else { return &[] };
    let len = range.iter().position(|&b| b == 0).unwrap_or(range.len());
    range.get(..len).unwrap_or(range)
}

/// Decodes a text string's bytes and replaces control characters (2.6.4 items 2 to 4).
/// Returns `None` when the result is empty (the item is absent).
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn decode_string(bytes: &[u8], cs: Charset) -> Option<String> {
    let mut s = decode(bytes, cs);
    // Control characters are single bytes in UTF-8: the string is copied again only when it
    // holds some.
    if s.bytes().any(|b| b < 0x20) {
        s = s.replace(|c: char| c < '\u{20}', " ");
    }
    (!s.is_empty()).then_some(s)
}

/// The text string at `q` in `buf`, decoded (specification 2, 2.6.4).
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn text_string(buf: &[u8], q: usize, cs: Charset) -> Option<String> {
    decode_string(string_bytes(buf, q), cs)
}

/// The whitespace set W of specification 2, 2.6.5.
fn is_w(c: char) -> bool {
    matches!(
        c,
        '\u{09}'..='\u{0D}' | '\u{1C}'..='\u{20}' | '\u{85}' | '\u{A0}'
    )
}

/// A fixed text field (specification 2, 2.6.5).
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn fixed_text(field: &[u8]) -> String {
    // Each byte is one character, so trimming the bytes trims the text.
    let bytes = fixed_bytes(field);
    let start = bytes.iter().position(|&b| !is_w(char::from(b))).unwrap_or(bytes.len());
    let end = bytes.iter().rposition(|&b| !is_w(char::from(b))).map_or(start, |i| i + 1);
    latin1(bytes.get(start..end).unwrap_or_default())
}

/// A fixed text field's bytes up to the first 0x00, all of them if there is none
/// (specification 2, 2.6.5 step 1).
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn fixed_bytes(field: &[u8]) -> &[u8] {
    let len = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    field.get(..len).unwrap_or(field)
}

/// A locale's language code (specification 2, 2.5.1 item 1).
///
/// Not part of the public API: a helper of the TOC parser, not covered by semantic
/// versioning. It may change or go in any release.
#[doc(hidden)]
pub fn language(code: [u8; 2]) -> String {
    let s: String = code.iter().map(|&b| char::from(b)).collect();
    s.trim_end_matches(['\u{0}', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_and_controls() {
        assert_eq!(decode_string(b"a\x01\x7f\xe9", Charset::Latin1).unwrap(), "a \u{7f}\u{e9}");
        assert_eq!(decode_string(b"", Charset::Latin1), None);
        assert_eq!(Charset::from_code(0xFF), Charset::Latin1);
        assert_eq!(Charset::from_code(0x0B), Charset::ShiftJisX0213);
    }

    /// The decoding before #132 (one pass to decode, one to replace controls, one to trim),
    /// against which the faster one is checked.
    fn decode_string_before(bytes: &[u8], cs: Charset) -> Option<String> {
        let s: String = decode(bytes, cs).chars().map(|c| if c < '\u{20}' { ' ' } else { c }).collect();
        (!s.is_empty()).then_some(s)
    }

    fn fixed_text_before(field: &[u8]) -> String {
        let s: String = fixed_bytes(field).iter().map(|&b| char::from(b)).collect();
        s.trim_matches(is_w).to_owned()
    }

    #[test]
    fn latin1_decoding_is_unchanged() {
        let every: Vec<u8> = (0..=255).collect();
        let mut cases: Vec<Vec<u8>> = vec![every.clone(), b"plain ASCII".to_vec(), Vec::new()];
        cases.extend(every.iter().map(|&b| vec![b' ', b, b'x', b, 0x85, 0xA0]));
        cases.extend(every.iter().map(|&b| vec![b]));
        for bytes in &cases {
            assert_eq!(decode_string(bytes, Charset::Latin1), decode_string_before(bytes, Charset::Latin1));
            assert_eq!(fixed_text(bytes), fixed_text_before(bytes), "{bytes:?}");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "parses large tables")]
    fn table_decoding_is_unchanged() {
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for cs in [Charset::ShiftJisX0213, Charset::EucKr, Charset::EucCn, Charset::Big5] {
            for chunk in bytes.chunks(97) {
                assert_eq!(decode_string(chunk, cs), decode_string_before(chunk, cs), "{cs:?}");
            }
        }
    }

    #[test]
    fn string_bytes_bounds() {
        let buf = [b'a'; 5000];
        assert_eq!(string_bytes(&buf, 0).len(), 4096);
        assert_eq!(string_bytes(&buf, 4990).len(), 10);
        assert_eq!(string_bytes(&buf, 5000).len(), 0);
        assert_eq!(string_bytes(&buf, usize::MAX).len(), 0);
        assert_eq!(string_bytes(b"ab\0cd", 0), b"ab");
    }

    #[test]
    fn fixed_text_and_language() {
        assert_eq!(fixed_text(b" \x85AB C\xa0\0junk"), "AB C");
        assert_eq!(fixed_text(b"\x01X\x01"), "\u{1}X\u{1}");
        assert_eq!(fixed_bytes(b" \x85AB C\xa0\0junk"), b" \x85AB C\xa0");
        assert_eq!(fixed_bytes(b"AB  "), b"AB  ");
        assert_eq!(fixed_bytes(b"\0AB"), b"");
        assert_eq!(language(*b"e\0"), "e");
        assert_eq!(language([0, b'e']), "\u{0}e");
        assert_eq!(language(*b"  "), "");
    }

    #[test]
    #[cfg_attr(miri, ignore = "parses large tables")]
    fn notable_table_positions() {
        let sj = Charset::ShiftJisX0213;
        assert_eq!(decode(b"\x5c\x7e", sj), "\u{a5}\u{203e}");
        assert_eq!(decode(b"\x81\x5f\x81\x60", sj), "\u{5c}\u{301c}");
        assert_eq!(decode(b"\x87\x9f", sj), "\u{fffd}");
        assert_eq!(decode(b"\x81", sj), "\u{fffd}");
        assert_eq!(decode(&[0xA1, 0xA4, 0xA1, 0xAA], Charset::EucCn), "\u{30fb}\u{2015}");
        assert_eq!(decode(&[0xA1, 0x45, 0xA2, 0x44], Charset::Big5), "\u{2022}\u{a5}");
        assert_eq!(decode(&[0xA2, 0xE6], Charset::EucKr), "\u{20ac}");
        // An unlisted pair: one U+FFFD for the lead byte, then decoding resumes.
        assert_eq!(decode(&[0xA4, 0xD4, b'a'], Charset::EucKr).chars().next(), Some('\u{fffd}'));
    }

    fn enc(value: &str, code: u8) -> (Vec<u8>, Vec<(usize, char)>) {
        let mut bad = Vec::new();
        let bytes = encode(value, code, &mut bad);
        (bytes, bad)
    }

    #[test]
    fn encode_latin_sets() {
        // Sets 0, 2 and 7: U+0020 to U+00FF; set 1: U+0020 to U+007F (9.7.2).
        for code in [0, 2, 7, 0xFA] {
            assert_eq!(enc("Caf\u{e9} \u{ff}", code), (b"Caf\xe9 \xff".to_vec(), vec![]), "{code}");
            assert_eq!(enc("a\u{100}b", code), (b"ab".to_vec(), vec![(1, '\u{100}')]), "{code}");
        }
        assert_eq!(
            enc("Caf\u{e9} \u{2014} \u{7f}", 1),
            (b"Caf  \x7f".to_vec(), vec![(3, '\u{e9}'), (5, '\u{2014}')])
        );
        // Control characters, in every set (9.7.1); the index counts scalar values.
        for code in 0..8 {
            if (3..=6).contains(&code) && cfg!(miri) {
                continue;
            }
            let (_, bad) = enc("\u{e9}\u{1f}x\n\u{0}", code);
            assert_eq!(bad.iter().filter(|b| b.1 < '\u{20}').count(), 3, "{code}");
            assert!(bad.contains(&(1, '\u{1f}')) && bad.contains(&(3, '\n')) && bad.contains(&(4, '\u{0}')));
        }
        assert_eq!(enc("", 2), (vec![], vec![]));
    }

    #[test]
    #[cfg_attr(miri, ignore = "parses large tables")]
    fn encode_table_sets() {
        let sj = 3;
        // The exact mappings of 9.7.3 item 2, and a two-code-point entry (item 1).
        assert_eq!(enc("\\\u{a5}~\u{203e}\u{301c}", sj).0, [0x81, 0x5F, 0x5C, 0x81, 0xB0, 0x7E, 0x81, 0x60]);
        assert_eq!(enc("\u{304b}\u{309a}", sj).0, [0x82, 0xF5]);
        assert_eq!(enc("\u{20ac} \u{1f3b5}", sj).1, vec![(2, '\u{1f3b5}')]);
        // Set 6's canonical encodings (9.7.3 item 2).
        assert_eq!(
            enc("\u{ff0f}\u{ff3c}\u{5341}\u{5345}", 6).0,
            [0xA1, 0xFE, 0xA2, 0x40, 0xA2, 0xCC, 0xA2, 0xCE]
        );
        assert_eq!(enc("\u{20ac}", 4).0, [0xA2, 0xE6]);
        assert_eq!(enc("\u{30fb}\u{2015}", 5).0, [0xA1, 0xA4, 0xA1, 0xAA]);
        // Encoding then decoding gives the text back (9.7.3 item 5), for every character
        // each table holds, in a string with ASCII around it.
        for (code, cs) in
            [(3, Charset::ShiftJisX0213), (4, Charset::EucKr), (5, Charset::EucCn), (6, Charset::Big5)]
        {
            let r = reverse(cs).unwrap();
            let mut chars: Vec<char> =
                r.single.keys().filter_map(|&cp| char::from_u32(cp)).filter(|&c| c >= ' ').collect();
            chars.sort_unstable();
            for chunk in chars.chunks(50) {
                let s: String =
                    std::iter::once('a').chain(chunk.iter().copied()).chain(std::iter::once('z')).collect();
                let (bytes, bad) = enc(&s, code);
                assert!(bad.is_empty(), "{code}: {bad:?}");
                assert_eq!(decode_string(&bytes, cs).as_deref(), Some(s.as_str()), "{code}");
            }
            for &(a, b) in r.double.keys() {
                let s: String = [a, b].iter().filter_map(|&cp| char::from_u32(cp)).collect();
                let (bytes, bad) = enc(&s, code);
                assert!(bad.is_empty() && bytes.len() == 2, "{code}: {s:?}");
                assert_eq!(decode_string(&bytes, cs).as_deref(), Some(s.as_str()), "{code}");
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "parses large tables")]
    fn tables_have_documented_sizes() {
        // Header comments state the entry counts; check the parse saw all of them.
        for (cs, src) in [
            (Charset::ShiftJisX0213, include_str!("../data/charsets/set3-shift-jisx0213.txt")),
            (Charset::EucKr, include_str!("../data/charsets/set4-euc-kr.txt")),
            (Charset::EucCn, include_str!("../data/charsets/set5-euc-cn.txt")),
            (Charset::Big5, include_str!("../data/charsets/set6-big5.txt")),
        ] {
            let t = table(cs).unwrap();
            let singles = t.single.iter().filter(|&&v| v != NONE).count();
            let pairs = t.pairs.iter().filter(|&&v| v != NONE).count();
            let header = src.lines().find(|l| l.contains("single-byte and")).unwrap();
            let expected = format!("# {singles} single-byte and {pairs} two-byte entries.");
            assert_eq!(header, expected, "{cs:?}");
        }
    }
}
