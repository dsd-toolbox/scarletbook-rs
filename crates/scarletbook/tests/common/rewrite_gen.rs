// SPDX-License-Identifier: MIT OR Apache-2.0

//! Random text rewrite requests (specification 9) on synthetic images, with the outcome
//! each one must have: shared by the property tests of `tests/text_rewrite_props.rs` and
//! the interruption property of `rewrite::in_place`'s unit tests.
//!
//! The images are the `Spec` image of `tests/common` with what real discs vary: the track
//! count, the character set codes of the master and area text (with high bits set, of
//! which only the low 3 count, 9.7), a TOC-2, raw 2054-byte sectors, disc items sharing a
//! string, a legacy byte in an untouched item, existing area text, and at most one fault
//! that makes one refusal of 9.10 apply. The requests name every editable item (9.3) with
//! values from a small pool of characters whose encodings in each character set are
//! taken from the tables of sacd-spec `spec/charsets` (9.7.2, 9.7.3): empty values, short
//! ones, ones near and over the limits of 9.6, characters a set can't represent, invalid
//! and duplicate targets. [`expected`] gives the outcome from a model of 9.1 to 9.7
//! written for these images alone, independently of the library's planner.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::sample::select;
use scarletbook::Slot;
use scarletbook::rewrite::{TextContainer, TextEdit, TextTarget};
use scarletbook::toc::{AreaTextItem, DiscTextItem, Toc, TrackTextItem};

use super::common::{AREA_TOC_LSN, S, Spec, TrackSpec};

/// The refusal codes of specification 9, 9.10, in the order of the table.
pub const CODES: [&str; 7] = [
    "sector-format-unsupported",
    "toc-copies-differ",
    "text-target-invalid",
    "text-container-missing",
    "text-layout-unsupported",
    "text-unrepresentable-character",
    "text-does-not-fit",
];

/// A pool element: one character, or the one two-code-point sequence of set 3 (9.7.3
/// item 1), with its bytes in character sets 0 to 7, `None` if the set can't represent
/// it. Taken from `spec/charsets` (sets 3 to 6, with the canonical Big5 choice of 9.7.3
/// item 2) and from 9.7.1 and 9.7.2 (sets 0, 1, 2 and 7). No element is the second code
/// point of a set 3 pair, so no two elements side by side make one by accident.
type Element = (&'static str, [Option<&'static [u8]>; 8]);

const fn all(b: &'static [u8]) -> [Option<&'static [u8]>; 8] {
    [Some(b); 8]
}

pub const POOL: &[Element] = &[
    ("A", all(&[0x41])),
    ("z", all(&[0x7A])),
    ("0", all(&[0x30])),
    (" ", all(&[0x20])),
    ("!", all(&[0x21])),
    ("\u{7F}", all(&[0x7F])),
    (
        "~",
        [
            Some(&[0x7E]),
            Some(&[0x7E]),
            Some(&[0x7E]),
            Some(&[0x81, 0xB0]),
            Some(&[0x7E]),
            Some(&[0x7E]),
            Some(&[0x7E]),
            Some(&[0x7E]),
        ],
    ),
    (
        "\\",
        [
            Some(&[0x5C]),
            Some(&[0x5C]),
            Some(&[0x5C]),
            Some(&[0x81, 0x5F]),
            Some(&[0x5C]),
            Some(&[0x5C]),
            Some(&[0x5C]),
            Some(&[0x5C]),
        ],
    ),
    ("\u{80}", [Some(&[0x80]), None, Some(&[0x80]), None, None, None, None, Some(&[0x80])]),
    (
        "\u{E9}",
        [
            Some(&[0xE9]),
            None,
            Some(&[0xE9]),
            Some(&[0x85, 0x7E]),
            None,
            Some(&[0xA8, 0xA6]),
            None,
            Some(&[0xE9]),
        ],
    ),
    ("\u{FF}", [Some(&[0xFF]), None, Some(&[0xFF]), Some(&[0x85, 0x94]), None, None, None, Some(&[0xFF])]),
    (
        "\u{A4}",
        [
            Some(&[0xA4]),
            None,
            Some(&[0xA4]),
            Some(&[0x85, 0x43]),
            Some(&[0xA2, 0xB4]),
            Some(&[0xA1, 0xE8]),
            None,
            Some(&[0xA4]),
        ],
    ),
    (
        "\u{A5}",
        [Some(&[0xA5]), None, Some(&[0xA5]), Some(&[0x5C]), None, None, Some(&[0xA2, 0x44]), Some(&[0xA5])],
    ),
    (
        "\u{65E5}",
        [
            None,
            None,
            None,
            Some(&[0x93, 0xFA]),
            Some(&[0xEC, 0xED]),
            Some(&[0xC8, 0xD5]),
            Some(&[0xA4, 0xE9]),
            None,
        ],
    ),
    (
        "\u{4E2D}",
        [
            None,
            None,
            None,
            Some(&[0x92, 0x86]),
            Some(&[0xF1, 0xE9]),
            Some(&[0xD6, 0xD0]),
            Some(&[0xA4, 0xA4]),
            None,
        ],
    ),
    ("\u{D55C}", [None, None, None, None, Some(&[0xC7, 0xD1]), None, None, None]),
    (
        "\u{30A2}",
        [
            None,
            None,
            None,
            Some(&[0x83, 0x41]),
            Some(&[0xAB, 0xA2]),
            Some(&[0xA5, 0xA2]),
            Some(&[0xC6, 0xF9]),
            None,
        ],
    ),
    (
        "\u{304B}",
        [
            None,
            None,
            None,
            Some(&[0x82, 0xA9]),
            Some(&[0xAA, 0xAB]),
            Some(&[0xA4, 0xAB]),
            Some(&[0xC6, 0xAF]),
            None,
        ],
    ),
    (
        "\u{8A9E}",
        [None, None, None, Some(&[0x8C, 0xEA]), Some(&[0xE5, 0xDE]), None, Some(&[0xBB, 0x79]), None],
    ),
    (
        "\u{FF0F}",
        [
            None,
            None,
            None,
            Some(&[0x81, 0x5E]),
            Some(&[0xA3, 0xAF]),
            Some(&[0xA3, 0xAF]),
            Some(&[0xA1, 0xFE]),
            None,
        ],
    ),
    (
        "\u{FF3C}",
        [None, None, None, None, Some(&[0xA1, 0xAC]), Some(&[0xA3, 0xDC]), Some(&[0xA2, 0x40]), None],
    ),
    (
        "\u{5341}",
        [
            None,
            None,
            None,
            Some(&[0x8F, 0x5C]),
            Some(&[0xE4, 0xA8]),
            Some(&[0xCA, 0xAE]),
            Some(&[0xA2, 0xCC]),
            None,
        ],
    ),
    ("\u{203E}", [None, None, None, Some(&[0x7E]), None, None, Some(&[0xA1, 0xC2]), None]),
    ("\u{301C}", [None, None, None, Some(&[0x81, 0x60]), None, None, None, None]),
    ("\u{304B}\u{309A}", [None, None, None, Some(&[0x82, 0xF5]), None, None, None, None]),
    ("\u{1F600}", [None; 8]),
    ("\u{1}", [None; 8]),
    ("\u{1F}", [None; 8]),
];

/// The bytes of `value`, made of pool elements, in character set `code` (low 3 bits), or
/// `None` if a character can't be represented (9.7).
pub fn encode(value: &str, code: u8) -> Option<Vec<u8>> {
    let cs = usize::from(code & 7);
    let mut out = Vec::new();
    let mut rest = value;
    while !rest.is_empty() {
        // The two-code-point sequence of set 3 first (9.7.3 item 1); one character otherwise.
        let pair = POOL.iter().find(|e| e.0.chars().count() == 2 && rest.starts_with(e.0));
        let e = match pair {
            Some(e) if cs == 3 => e,
            _ => {
                // U+309A, the pair's second code point, is in no table on its own.
                let c = rest.chars().next().unwrap();
                POOL.iter().find(|e| e.0.chars().eq([c]))?
            }
        };
        out.extend_from_slice(e.1[cs]?);
        rest = &rest[e.0.len()..];
    }
    Some(out)
}

/// What makes one refusal of 9.10 apply to the image (or, for the last three, to requests
/// that edit its container).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Raw 2064-byte sectors (9.2).
    Raw2064,
    /// Master TOC copy 2 or 3 differs from copy 1 in one byte (9.4 item 4).
    MasterCopyDiffers(u8),
    /// The area's TOC-2 differs from its TOC-1 in one byte (9.4 item 5).
    AreaCopiesDiffer,
    /// No `SACDText` signature (9.4 item 7).
    NoDiscText,
    /// No `SACDTTxt` in the area TOC (9.4 item 7).
    NoTrackText,
    /// A byte of `SACDText`'s `[48, 64)` that no string uses is not 0x00 (9.4 item 8).
    DiscGapByte,
    /// A reserved byte of `SACDTTxt` before 520 is not 0x00 (9.4 item 8).
    TrackReservedByte,
    /// The area's audio range starts at the `SACDTTxt` sector (9.4 item 6).
    TrackTextInAudio,
}

/// A synthetic image: the `Spec` image of `tests/common` with these changes.
#[derive(Clone, Debug)]
pub struct Image {
    /// Tracks of the 2-channel area, each with a title `T<n>`.
    pub tracks: usize,
    /// The stored character set bytes of the master and area text (9.7: low 3 bits).
    pub master_charset: u8,
    pub area_charset: u8,
    /// A TOC-2 after the audio.
    pub toc2: bool,
    /// Raw 2054-byte sectors, each prefix filled with this byte.
    pub raw2054: Option<u8>,
    /// The disc title shares the album title's string, and the album artist holds the
    /// byte 0xE9, a legacy byte in set 1 and not a whole character in sets 3 to 6.
    pub legacy: bool,
    /// An area description `Area`, shared with its phonetic form.
    pub area_text: bool,
    pub fault: Fault,
}

fn put(img: &mut [u8], at: usize, bytes: &[u8]) {
    img[at..at + bytes.len()].copy_from_slice(bytes);
}

impl Image {
    pub fn build(&self) -> Vec<u8> {
        let n = self.tracks;
        let mut spec = Spec::simple();
        spec.tracks = (0..n as u32).map(|i| TrackSpec { start: 2 * i, duration: 2 }).collect();
        spec.playtime = 2 * n as u32;
        let mut img = spec.build();
        let (m, a) = (510 * S, AREA_TOC_LSN * S);
        let ttxt = a + S;

        // The area TOC, before it is copied to its TOC-2.
        img[a + 90] = self.area_charset;
        if self.area_text {
            put(&mut img, a + 144, &[0, 152, 0, 0, 0, 152]);
            put(&mut img, a + 152, b"Area\0");
        }
        match self.fault {
            Fault::TrackReservedByte => img[ttxt + 100] = 1,
            Fault::TrackTextInAudio => put(&mut img, a + 72, &((AREA_TOC_LSN + 1) as u32).to_be_bytes()),
            Fault::NoTrackText => {
                // SACD_IGL moved to sector 1 and SACDTRL1 also at sector 3, as in
                // tests/text_rewrite.rs.
                img.copy_within(a + 2 * S..a + 4 * S, a + S);
                img.copy_within(a + 4 * S..a + 5 * S, a + 3 * S);
            }
            _ => {}
        }
        if self.toc2 || self.fault == Fault::AreaCopiesDiffer {
            let toc2 = img.len() / S;
            let copy = img[a..a + 6 * S].to_vec();
            img.extend_from_slice(&copy);
            put(&mut img, m + 68, &(toc2 as u32).to_be_bytes());
            if self.fault == Fault::AreaCopiesDiffer {
                img[(toc2 + 4) * S + 2000] ^= 0x80;
            }
        }

        // The master TOC, then its copies.
        let t = m + S;
        img[m + 138] = self.master_charset;
        if self.legacy {
            put(&mut img, t + 18, &[0, 60]);
            put(&mut img, t + 32, &[0, 48]);
            put(&mut img, t + 60, b"Caf\xE9\0");
        }
        match self.fault {
            Fault::NoDiscText => put(&mut img, t, b"SACDXXXX"),
            Fault::DiscGapByte => img[t + 58] = 7,
            _ => {}
        }
        let master = img[m..m + 10 * S].to_vec();
        for copy in [520, 530] {
            put(&mut img, copy * S, &master);
        }
        if let Fault::MasterCopyDiffers(k) = self.fault {
            img[(510 + 10 * usize::from(k - 1)) * S + 9 * S + 100] ^= 1;
        }

        let (pre, post, fill) = match (self.fault, self.raw2054) {
            (Fault::Raw2064, _) => (12, 4, 0),
            (_, Some(fill)) => (6, 0, fill),
            _ => return img,
        };
        let mut out = Vec::with_capacity(img.len() / S * (S + pre + post));
        for sector in img.chunks(S) {
            out.extend(std::iter::repeat_n(fill, pre));
            out.extend_from_slice(sector);
            out.extend(std::iter::repeat_n(0, post));
        }
        out
    }

    pub fn shape(&self) -> Shape {
        Shape {
            master_charset: self.master_charset,
            areas: vec![(Slot::TwoChannel, self.tracks, self.area_charset)],
        }
    }
}

/// What the requests are generated for: the character set codes, and each area's slot,
/// track count and character set code.
#[derive(Clone, Debug)]
pub struct Shape {
    pub master_charset: u8,
    pub areas: Vec<(Slot, usize, u8)>,
}

impl Shape {
    pub fn of(toc: &Toc) -> Shape {
        Shape {
            master_charset: toc.master.text_charset,
            areas: toc.areas.iter().map(|a| (a.slot, a.tracks.len(), a.text_charset)).collect(),
        }
    }

    fn charset(&self, c: TextContainer) -> u8 {
        match c {
            TextContainer::Disc => self.master_charset,
            TextContainer::Area(slot) | TextContainer::Tracks(slot) => {
                self.areas.iter().find(|a| a.0 == slot).map_or(0, |a| a.2)
            }
            // Unreachable inside the crate (the `rewrite_gen` of `rewrite::in_place`).
            #[allow(unreachable_patterns)]
            _ => 0,
        }
    }
}

/// The character set codes generated: the Latin-1 sets only (0, 1, 2 and 7: the tables of
/// sets 3 to 6 are slow to build under Miri), or all 8; with high bits, which don't count.
fn charset(latin_only: bool) -> impl Strategy<Value = u8> {
    let codes: Vec<u8> = if latin_only { vec![0, 1, 2, 7] } else { (0..8).collect() };
    (select(codes), select(vec![0u8, 0x08, 0xF0])).prop_map(|(c, hi)| c | hi)
}

/// Images without a fault, or (with `faults`) with one in about one of four.
pub fn image(latin_only: bool, faults: bool) -> impl Strategy<Value = Image> {
    let fault = if faults {
        prop_oneof![
            24 => Just(Fault::None),
            1 => Just(Fault::Raw2064),
            1 => (2u8..=3).prop_map(Fault::MasterCopyDiffers),
            1 => Just(Fault::AreaCopiesDiffer),
            1 => Just(Fault::NoDiscText),
            1 => Just(Fault::NoTrackText),
            1 => Just(Fault::DiscGapByte),
            1 => Just(Fault::TrackReservedByte),
            1 => Just(Fault::TrackTextInAudio),
        ]
        .boxed()
    } else {
        Just(Fault::None).boxed()
    };
    (
        1usize..=4,
        charset(latin_only),
        charset(latin_only),
        any::<bool>(),
        prop::option::weighted(0.3, 1u8..),
        any::<bool>(),
        any::<bool>(),
        fault,
    )
        .prop_map(|(tracks, master_charset, area_charset, toc2, raw2054, legacy, area_text, fault)| {
            Image { tracks, master_charset, area_charset, toc2, raw2054, legacy, area_text, fault }
        })
}

/// A value before its container's character set is known.
#[derive(Clone, Debug)]
enum Value {
    /// Removes the item.
    Remove,
    /// Up to 12 pool elements; `any` allows those the set can't represent.
    Short { picks: Vec<usize>, any: bool },
    /// One element repeated to `limit - 64 + delta` bytes, `limit` the container's: from
    /// well within the limit to over it, once the container's other text is counted.
    Long { pick: usize, delta: usize },
}

fn value() -> impl Strategy<Value = Value> {
    prop_oneof![
        2 => Just(Value::Remove),
        12 => (prop::collection::vec(any::<usize>(), 1..12), prop::bool::weighted(0.1))
            .prop_map(|(picks, any)| Value::Short { picks, any }),
        1 => (any::<usize>(), 0usize..80).prop_map(|(pick, delta)| Value::Long { pick, delta }),
    ]
}

impl Value {
    fn text(&self, code: u8, limit: usize) -> String {
        let cs = usize::from(code & 7);
        let safe: Vec<&Element> = POOL.iter().filter(|e| e.1[cs].is_some()).collect();
        match self {
            Value::Remove => String::new(),
            Value::Short { picks, any } => picks
                .iter()
                .map(|&i| if *any { POOL[i % POOL.len()].0 } else { safe[i % safe.len()].0 })
                .collect(),
            Value::Long { pick, delta } => {
                let e = safe[pick % safe.len()];
                let len = e.1[cs].unwrap().len();
                e.0.repeat((limit - 64 + delta) / len)
            }
        }
    }
}

/// A target before it is checked: a few in a hundred name a slot without an area or a
/// track outside 1 to the track count.
fn target(shape: &Shape) -> impl Strategy<Value = TextTarget> + use<> {
    let slots: Vec<Slot> = shape.areas.iter().map(|a| a.0).collect();
    let absent: Vec<Slot> = Slot::ALL.into_iter().filter(|s| !slots.contains(s)).collect();
    let slot = if absent.is_empty() {
        select(slots.clone()).boxed()
    } else {
        prop_oneof![40 => select(slots.clone()), 1 => select(absent)].boxed()
    };
    let areas = shape.areas.clone();
    let track = (
        slot.clone(),
        any::<prop::sample::Index>(),
        prop::bool::weighted(0.03),
        select(TrackTextItem::ALL.to_vec()),
    )
        .prop_map(move |(slot, i, outside, item)| {
            let n = areas.iter().find(|a| a.0 == slot).map_or(1, |a| a.1) as u32;
            let track = if outside { [0, n + 1][i.index(2)] } else { 1 + i.index(n.max(1) as usize) as u32 };
            TextTarget::Track { slot, track, item }
        });
    prop_oneof![
        3 => select(DiscTextItem::ALL.to_vec()).prop_map(TextTarget::Disc),
        2 => (slot, select(AreaTextItem::ALL.to_vec())).prop_map(|(s, i)| TextTarget::Area(s, i)),
        4 => track,
    ]
}

/// Requests of 1 to 6 edits, now and then naming one target twice, and now and then empty.
pub fn edits(shape: Shape) -> impl Strategy<Value = Vec<TextEdit>> {
    let edit = (target(&shape), value());
    (
        prop::collection::vec(edit, 1..=6),
        prop::bool::weighted(0.06),
        prop::bool::weighted(0.03),
        any::<prop::sample::Index>(),
    )
        .prop_map(move |(mut v, empty, dup, i)| {
            // Targets drawn twice by chance are dropped: a duplicate is made on purpose.
            let mut seen = Vec::new();
            v.retain(|(t, _)| {
                !seen.contains(t) && {
                    seen.push(*t);
                    true
                }
            });
            if empty {
                v.clear();
            } else if dup {
                let t = v[i.index(v.len())].0;
                v.push((t, Value::Short { picks: vec![0], any: false }));
            }
            v.into_iter()
                .map(|(t, val)| {
                    let c = t.container();
                    TextEdit::new(t, val.text(shape.charset(c), c.limit_bytes()))
                })
                .collect()
        })
}

/// An image and a request for it.
pub fn case(latin_only: bool, faults: bool) -> impl Strategy<Value = (Image, Vec<TextEdit>)> {
    image(latin_only, faults).prop_flat_map(|img| {
        let e = edits(img.shape());
        (Just(img), e)
    })
}

fn aligned_str(b: usize) -> usize {
    4 * (b + 1).div_ceil(4)
}

fn aligned_item(b: usize) -> usize {
    4 * (b + 3).div_ceil(4)
}

fn item_index<T: PartialEq>(all: &[T], item: &T) -> usize {
    all.iter().position(|i| i == item).unwrap()
}

/// The outcome a request must have: the refusal code, if any, and, when the request gets
/// as far as packing (a plan, or `text-does-not-fit`), the `needed_bytes` of every edited
/// container (9.6 item 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub code: Option<&'static str>,
    pub needed: BTreeMap<TextContainer, usize>,
}

/// The outcome `edits` must have on `img`: a model of 9.1 item 4, 9.2, 9.4, 9.5, 9.6 and
/// 9.7 for these images, checked in the order of 9.4, then characters, then fit (as the
/// library reads the order that 9.6 and 9.7.4 leave open, sacd-spec#59).
pub fn expected(img: &Image, edits: &[TextEdit]) -> Expected {
    let refuse = |code| Expected { code: Some(code), needed: BTreeMap::new() };
    expected_inner(img, edits).unwrap_or_else(refuse)
}

fn expected_inner(img: &Image, edits: &[TextEdit]) -> Result<Expected, &'static str> {
    let n = img.tracks as u32;
    let two = Slot::TwoChannel;
    if img.fault == Fault::Raw2064 {
        return Err("sector-format-unsupported");
    }
    let mut seen = Vec::new();
    for e in edits {
        let valid = match e.target {
            TextTarget::Disc(_) => true,
            TextTarget::Area(slot, _) => slot == two,
            TextTarget::Track { slot, track, .. } => slot == two && (1..=n).contains(&track),
            #[allow(unreachable_patterns)]
            _ => false,
        };
        if !valid || seen.contains(&e.target) {
            return Err("text-target-invalid");
        }
        seen.push(e.target);
    }
    if matches!(img.fault, Fault::MasterCopyDiffers(_)) {
        return Err("toc-copies-differ");
    }
    let edits_disc = edits.iter().any(|e| matches!(e.target, TextTarget::Disc(_)));
    let edits_tracks = edits.iter().any(|e| matches!(e.target, TextTarget::Track { .. }));
    let edits_area = edits.iter().any(|e| matches!(e.target, TextTarget::Area(..)));
    let checks = [
        (Fault::AreaCopiesDiffer, edits_area || edits_tracks, "toc-copies-differ"),
        (Fault::TrackTextInAudio, edits_tracks, "text-layout-unsupported"),
        (Fault::NoDiscText, edits_disc, "text-container-missing"),
        (Fault::NoTrackText, edits_tracks, "text-container-missing"),
        (Fault::DiscGapByte, edits_disc, "text-layout-unsupported"),
        (Fault::TrackReservedByte, edits_tracks, "text-layout-unsupported"),
    ];
    for (fault, applies, code) in checks {
        if img.fault == fault && applies {
            return Err(code);
        }
    }
    let shape = img.shape();
    let mut encoded = Vec::new();
    for e in edits {
        match encode(&e.value, shape.charset(e.target.container())) {
            Some(b) => encoded.push((e.target, b)),
            None => return Err("text-unrepresentable-character"),
        }
    }

    let mut needed = BTreeMap::new();
    // 9.5.2: the strings as stored, then edited; each distinct string once.
    let strings = |existing: Vec<Option<Vec<u8>>>, index: &dyn Fn(TextTarget) -> Option<usize>| {
        let mut values = existing;
        for (t, b) in &encoded {
            if let Some(i) = index(*t) {
                values[i] = (!b.is_empty()).then(|| b.clone());
            }
        }
        let mut distinct: Vec<&Vec<u8>> = values.iter().flatten().collect();
        distinct.sort();
        distinct.dedup();
        distinct.iter().map(|b| aligned_str(b.len())).sum::<usize>()
    };
    if edits_disc {
        let mut existing = vec![None; 16];
        existing[0] = Some(b"Synthetic".to_vec());
        if img.legacy {
            existing[1] = Some(b"Caf\xE9".to_vec());
            existing[8] = Some(b"Synthetic".to_vec());
        }
        let index = |t: TextTarget| match t {
            TextTarget::Disc(item) => Some(item_index(DiscTextItem::ALL, &item)),
            _ => None,
        };
        needed.insert(TextContainer::Disc, strings(existing, &index));
    }
    if edits_area {
        let mut existing = vec![None; 4];
        if img.area_text {
            existing[0] = Some(b"Area".to_vec());
            existing[2] = Some(b"Area".to_vec());
        }
        let index = |t: TextTarget| match t {
            TextTarget::Area(_, item) => Some(item_index(AreaTextItem::ALL, &item)),
            _ => None,
        };
        needed.insert(TextContainer::Area(two), strings(existing, &index));
    }
    if edits_tracks {
        // 9.5.3: each track's list, edited in ascending order of item type; each distinct
        // list once.
        let mut blocks: Vec<Vec<(u8, u8, Vec<u8>)>> = Vec::new();
        for i in 1..=n {
            let mut list = vec![(0x01, 0x20, format!("T{i}").into_bytes())];
            let mut mine: Vec<(u8, &Vec<u8>)> = encoded
                .iter()
                .filter_map(|(t, b)| match *t {
                    TextTarget::Track { track, item, .. } if track == i => Some((item.type_byte(), b)),
                    _ => None,
                })
                .collect();
            mine.sort();
            for (ty, b) in mine {
                match list.iter().position(|it| it.0 == ty) {
                    _ if b.is_empty() => list.retain(|it| it.0 != ty),
                    Some(p) => list[p].2 = b.clone(),
                    None => list.push((ty, 0x20, b.clone())),
                }
            }
            if !list.is_empty() && !blocks.contains(&list) {
                blocks.push(list);
            }
        }
        let size =
            blocks.iter().map(|l| 4 + l.iter().map(|it| aligned_item(it.2.len())).sum::<usize>()).sum();
        needed.insert(TextContainer::Tracks(two), size);
    }
    let fits = needed.iter().all(|(c, &b)| b <= c.limit_bytes());
    Ok(Expected { code: (!fits).then_some("text-does-not-fit"), needed })
}
