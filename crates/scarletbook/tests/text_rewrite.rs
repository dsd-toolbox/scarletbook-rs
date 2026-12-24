// SPDX-License-Identifier: MIT OR Apache-2.0

//! Planning a text rewrite (specification 9): one test per refusal of 9.10, and plans that
//! read back. Small plain images with Latin-1 text only, so every test runs under Miri as
//! it is (the charset tables of sets 3 to 6 are left to the conformance tests).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use common::{AREA_TOC_LSN, S, Spec};
use scarletbook::rewrite::{
    LayoutProblem, TargetProblem, TextContainer, TextEdit, TextRewritePlan, TextRewriteRefusal, TextTarget,
    TocCopy,
};
use scarletbook::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
use scarletbook::{Disc, Error, ErrorClass, Slot};

const TWO: Slot = Slot::TwoChannel;
const TTXT: usize = (AREA_TOC_LSN + 1) * S;

fn disc_item(item: DiscTextItem) -> TextTarget {
    TextTarget::Disc(item)
}

fn track(n: u32, item: TrackTextItem) -> TextTarget {
    TextTarget::Track { slot: TWO, track: n, item }
}

fn area(item: AreaTextItem) -> TextTarget {
    TextTarget::Area(TWO, item)
}

/// Writes `bytes` at `at` within the master TOC in all three copies.
fn put_master(img: &mut [u8], at: usize, bytes: &[u8]) {
    for copy in [510, 520, 530] {
        let o = copy * S + at;
        img[o..o + bytes.len()].copy_from_slice(bytes);
    }
}

fn plan(img: &[u8], edits: &[TextEdit]) -> Result<TextRewritePlan, Error> {
    Disc::open(Cursor::new(img.to_vec())).unwrap().plan_text_rewrite(edits)
}

fn refusal(img: &[u8], edits: &[TextEdit]) -> TextRewriteRefusal {
    match plan(img, edits) {
        Err(Error::TextRewriteRefused(r)) => {
            assert_eq!(Error::TextRewriteRefused(r.clone()).class(), ErrorClass::Usage);
            *r
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The image with the plan's sector writes applied.
fn applied(img: &[u8], plan: &TextRewritePlan) -> Vec<u8> {
    let mut out = img.to_vec();
    for w in plan.sector_writes() {
        let at = w.offset as usize;
        out[at..at + S].copy_from_slice(w.data);
    }
    out
}

#[test]
fn plan_reads_back() {
    let img = Spec::simple().build();
    let edits = [
        TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "Caf\u{e9} Album"),
        TextEdit::new(disc_item(DiscTextItem::DiscTitle), "Caf\u{e9} Album"),
        TextEdit::new(area(AreaTextItem::Description), "Stereo"),
        TextEdit::new(track(2, TrackTextItem::Composer), "C"),
        TextEdit::new(track(1, TrackTextItem::Title), "First"),
    ];
    let p = plan(&img, &edits).unwrap();
    assert_eq!(p.changed_lsns(), [511, 521, 531, 540, 541]);
    assert_eq!(p.master_text_channel_count(), 1);
    assert_eq!(p.area_channels().len(), 1);
    assert_eq!((p.area_channels()[0].text_channel_count, p.area_channels()[0].track_text_sectors), (1, 1));
    // The album and disc titles share one string (9.5.2 item 2): 11 bytes take 12.
    let disc = p.container(TextContainer::Disc).unwrap();
    assert_eq!((disc.needed_bytes(), disc.limit_bytes()), (12, 2000));
    assert_eq!(disc.lsns(), [511, 521, 531]);
    assert_eq!(&disc.packed()[16..20], &[0, 48, 0, 0]);
    assert_eq!(&disc.packed()[32..34], &[0, 48]);
    assert_eq!(&disc.packed()[48..60], b"Caf\xe9 Album\0\0");
    // Track 1: header and "First" (4 + 8); track 2: header, "T2" and "C" (4 + 8 + 4).
    let tracks = p.container(TextContainer::Tracks(TWO)).unwrap();
    assert_eq!((tracks.needed_bytes(), tracks.limit_bytes()), (12 + 16, 1528));
    assert_eq!(&tracks.packed()[8..12], &[2, 8, 2, 20]);
    assert_eq!(&tracks.packed()[520..532], b"\x01\0\0\0\x01\x20First\0");
    assert_eq!(&tracks.packed()[532..548], b"\x02\0\0\0\x01\x20T2\0\0\0\0\x04\x20C\0");
    assert!(tracks.packed()[548..].iter().all(|&b| b == 0));
    assert_eq!(p.fields()[3].stored_before(), None);
    assert_eq!(p.fields()[4].stored_before(), Some(&b"T1"[..]));
    assert!(!p.fields()[4].is_unchanged());
    // Nothing was written: the plan's sectors, applied to a copy, read back.
    let out = applied(&img, &p);
    assert_ne!(out, img);
    let d = Disc::open(Cursor::new(out)).unwrap();
    assert_eq!(d.toc().master.text.album_title.as_deref(), Some("Caf\u{e9} Album"));
    assert_eq!(d.toc().master.text.disc_title.as_deref(), Some("Caf\u{e9} Album"));
    let a = d.toc().area(TWO).unwrap();
    assert_eq!(a.text.description.as_deref(), Some("Stereo"));
    assert_eq!(a.tracks[0].text.title.as_deref(), Some("First"));
    assert_eq!(a.tracks[1].text.title.as_deref(), Some("T2"));
    assert_eq!(a.tracks[1].text.composer.as_deref(), Some("C"));
    assert!(d.warnings().is_empty(), "{:?}", d.warnings());
}

#[test]
fn removing_and_exact_limit() {
    let img = Spec::simple().build();
    // 1999 bytes take exactly 2000 (9.6 item 2).
    let long = "A".repeat(1999);
    let p = plan(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), long.clone())]).unwrap();
    assert_eq!(p.containers()[0].needed_bytes(), 2000);
    let d = Disc::open(Cursor::new(applied(&img, &p))).unwrap();
    assert_eq!(d.toc().master.text.album_title.as_deref(), Some(long.as_str()));
    // Removing every item of track 1 leaves it without a list (offset 0).
    let p = plan(&img, &[TextEdit::remove(track(1, TrackTextItem::Title))]).unwrap();
    assert_eq!(&p.containers()[0].packed()[8..12], &[0, 0, 2, 8]);
    let d = Disc::open(Cursor::new(applied(&img, &p))).unwrap();
    assert!(d.toc().area(TWO).unwrap().tracks[0].text.is_empty());
    // An empty request plans nothing; an edit that changes nothing is still planned.
    assert!(plan(&img, &[]).unwrap().containers().is_empty());
    let p = plan(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "Synthetic")]).unwrap();
    assert!(p.fields()[0].is_unchanged() && p.containers()[0].is_unchanged());
}

/// A raw image of the plain image `img`: `pre` bytes before each sector's data, `post`
/// after, each sector's prefix set to `fill`.
fn raw(img: &[u8], pre: usize, post: usize, fill: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(img.len() / S * (S + pre + post));
    for sector in img.chunks(S) {
        out.extend(std::iter::repeat_n(fill, pre));
        out.extend_from_slice(sector);
        out.extend(std::iter::repeat_n(0, post));
    }
    out
}

#[test]
fn sector_format_unsupported() {
    let img = raw(&Spec::simple().build(), 12, 4, 0);
    let r = refusal(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X")]);
    assert_eq!(r.code(), "sector-format-unsupported");
    // Raw 2054-byte sectors can be rewritten, around their 6-byte prefix (9.2 item 3).
    let img = raw(&Spec::simple().build(), 6, 0, 0xA5);
    let p = plan(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X")]).unwrap();
    let offsets: Vec<u64> = p.sector_writes().map(|w| w.offset).collect();
    assert_eq!(offsets, [511 * 2054 + 6, 521 * 2054 + 6, 531 * 2054 + 6]);
    let out = applied(&img, &p);
    assert!(out.chunks(2054).all(|s| s[..6] == [0xA5; 6]));
    let d = Disc::open(Cursor::new(out)).unwrap();
    assert_eq!(d.toc().master.text.album_title.as_deref(), Some("X"));
}

#[test]
fn master_copies_differ() {
    let mut img = Spec::simple().build();
    img[530 * S + 9 * S + 100] ^= 1;
    // Checked for every rewrite, whatever it edits (9.4 item 4).
    let r = refusal(&img, &[TextEdit::new(area(AreaTextItem::Copyright), "X")]);
    assert_eq!(r.code(), "toc-copies-differ");
    let TextRewriteRefusal::TocCopiesDiffer { copies, .. } = r else { panic!() };
    assert_eq!(
        copies.iter().map(|c| (c.copy, c.unreadable)).collect::<Vec<_>>(),
        [(TocCopy::Master(3), false)]
    );
}

/// A master TOC that only recovery reads (specification 1, 1.5.3, the reader's default) is
/// refused with the error of a reader that does not recover: specification 9, 9.4 item 1
/// reads the image without recovery (1.5.3 item 7).
#[test]
fn master_copy_recovered_is_refused() {
    let edit = [TextEdit::new(area(AreaTextItem::Copyright), "X")];
    // A zeroed signature, and a version major number of 99 (not under Miri: the same path),
    // at LSN 510.
    let cases: &[(usize, u8, &str)] = if cfg!(miri) {
        &[(0, 0, "not-scarletbook")]
    } else {
        &[(0, 0, "not-scarletbook"), (8, 99, "master-toc-version-unsupported")]
    };
    for &(at, byte, code) in cases {
        let mut img = Spec::simple().build();
        if at == 0 {
            img[510 * S..510 * S + 8].fill(byte);
        } else {
            img[510 * S + at] = byte;
        }
        let mut disc = Disc::open(Cursor::new(img)).unwrap();
        assert_eq!(disc.toc().master_toc_lsn, 520);
        let e = disc.plan_text_rewrite(&edit).unwrap_err();
        assert_eq!((e.code(), e.class()), (Some(code), ErrorClass::Rejected), "{e:?}");
    }
}

/// A reader whose bytes `[bad.0, bad.1)` can't be read.
struct Unreadable {
    inner: Cursor<Vec<u8>>,
    bad: (u64, u64),
}

impl Read for Unreadable {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.inner.position();
        if pos < self.bad.1 && pos + buf.len() as u64 > self.bad.0 {
            return Err(scarletbook::read_at::unreadable_error());
        }
        self.inner.read(buf)
    }
}

impl Seek for Unreadable {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn master_copy_unreadable() {
    let img = Spec::simple().build();
    let bad = ((525 * S) as u64, (525 * S + 1) as u64);
    let mut d = Disc::open(Unreadable { inner: Cursor::new(img), bad }).unwrap();
    let r = match d.plan_text_rewrite(&[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X")]) {
        Err(Error::TextRewriteRefused(r)) => *r,
        other => panic!("{other:?}"),
    };
    let TextRewriteRefusal::TocCopiesDiffer { copies, .. } = r else { panic!() };
    assert_eq!(
        copies.iter().map(|c| (c.copy, c.unreadable)).collect::<Vec<_>>(),
        [(TocCopy::Master(2), true)]
    );
}

/// The simple image with a TOC-2 of the 2-channel area after the audio.
fn with_toc2() -> Vec<u8> {
    let mut img = Spec::simple().build();
    let toc2 = img.len() / S;
    let copy = img[AREA_TOC_LSN * S..(AREA_TOC_LSN + 6) * S].to_vec();
    img.extend_from_slice(&copy);
    put_master(&mut img, 68, &(toc2 as u32).to_be_bytes());
    img
}

#[test]
fn area_copies_differ() {
    let mut img = with_toc2();
    let toc2 = img.len() / S - 6;
    let edit = [TextEdit::new(track(1, TrackTextItem::Title), "X")];
    // Identical copies: both are written.
    assert_eq!(plan(&img, &edit).unwrap().changed_lsns(), [541, toc2 as u64 + 1]);
    img[(toc2 + 4) * S + 2000] ^= 0x80;
    let TextRewriteRefusal::TocCopiesDiffer { copies, .. } = refusal(&img, &edit) else { panic!() };
    let names: Vec<String> = copies.iter().map(|c| c.copy.to_string()).collect();
    assert_eq!(names, ["2ch:toc1", "2ch:toc2"]);
    // Only the areas edited are compared (9.4 item 5).
    plan(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X")]).unwrap();
}

/// An area only a recovering reader yields, from its TOC-2 because TOC-1 has no valid
/// signature (specification 3, 3.2.1, the reader's default): a rewrite reads without
/// recovery (9.4 item 1), so the slot is a skipped area and an edit that names it is
/// refused with `text-target-invalid`; an edit of the other area is planned.
#[test]
fn area_toc2_recovered_is_refused() {
    let mut img = with_toc2();
    let toc2 = img.len() / S - 6;
    img[AREA_TOC_LSN * S..AREA_TOC_LSN * S + 8].fill(0);
    // A second area, in the multichannel slot (a 2-channel TOC of its own), so that the
    // image stays readable without recovery.
    let other = img.len() / S;
    let toc = img[toc2 * S..(toc2 + 6) * S].to_vec();
    img.extend_from_slice(&toc);
    put_master(&mut img, 72, &(other as u32).to_be_bytes());
    put_master(&mut img, 86, &6u16.to_be_bytes());
    let disc = Disc::open(Cursor::new(img.clone())).unwrap();
    assert_eq!(disc.toc().area(TWO).unwrap().toc_lsn, toc2 as u32);
    let r = refusal(&img, &[TextEdit::new(area(AreaTextItem::Copyright), "X")]);
    assert_eq!(r.code(), "text-target-invalid", "{r:?}");
    let mch = TextEdit::new(TextTarget::Area(Slot::Multichannel, AreaTextItem::Copyright), "X");
    plan(&img, &[mch]).unwrap();
}

#[test]
fn target_invalid() {
    let img = Spec::simple().build();
    let edits = [
        TextEdit::new(track(1, TrackTextItem::Title), "a"),
        TextEdit::new(track(0, TrackTextItem::Title), "b"),
        TextEdit::new(track(3, TrackTextItem::Title), "c"),
        TextEdit::new(TextTarget::Area(Slot::Multichannel, AreaTextItem::Description), "d"),
        TextEdit::new(track(1, TrackTextItem::Title), "e"),
        TextEdit::new(track(1, TrackTextItem::TitlePhonetic), "f"),
    ];
    let r = refusal(&img, &edits);
    assert_eq!(r.code(), "text-target-invalid");
    let TextRewriteRefusal::TargetInvalid { targets, .. } = r else { panic!() };
    let got: Vec<_> = targets.iter().map(|t| (t.target, t.problem)).collect();
    assert_eq!(
        got,
        [
            (track(0, TrackTextItem::Title), TargetProblem::NoTrack { track_count: 2 }),
            (track(3, TrackTextItem::Title), TargetProblem::NoTrack { track_count: 2 }),
            (TextTarget::Area(Slot::Multichannel, AreaTextItem::Description), TargetProblem::NoArea),
            (track(1, TrackTextItem::Title), TargetProblem::Duplicate),
        ]
    );
}

#[test]
fn container_missing() {
    let mut img = Spec::simple().build();
    put_master(&mut img, S, b"SACDXXXX");
    let r = refusal(&img, &[TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X")]);
    let TextRewriteRefusal::ContainerMissing { containers, .. } = r else { panic!() };
    assert_eq!(containers, [TextContainer::Disc]);
    // An area TOC without SACDTTxt: SACD_IGL moved to sector 1, SACDTRL1 also at sector 3.
    let mut img = Spec::simple().build();
    let a = AREA_TOC_LSN * S;
    img.copy_within(a + 2 * S..a + 4 * S, a + S);
    img.copy_within(a + 4 * S..a + 5 * S, a + 3 * S);
    let r = refusal(&img, &[TextEdit::new(track(1, TrackTextItem::Title), "X")]);
    let TextRewriteRefusal::ContainerMissing { containers, .. } = r else { panic!() };
    assert_eq!(containers, [TextContainer::Tracks(TWO)]);
    // The area text can still be planned, and the count of SACDTTxt sectors is 0.
    let p = plan(&img, &[TextEdit::new(area(AreaTextItem::Description), "X")]).unwrap();
    assert_eq!(p.area_channels()[0].track_text_sectors, 0);
}

fn layout_problems(img: &[u8], edit: TextEdit) -> Vec<(TextContainer, LayoutProblem)> {
    let r = refusal(img, &[edit]);
    assert_eq!(r.code(), "text-layout-unsupported");
    let TextRewriteRefusal::LayoutUnsupported { issues, .. } = r else { panic!() };
    issues.iter().map(|i| (i.container, i.problem)).collect()
}

#[test]
fn layout_unsupported() {
    let disc = TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X");
    let title = TextEdit::new(track(1, TrackTextItem::Title), "X");
    let desc = TextEdit::new(area(AreaTextItem::Description), "X");
    let d = TextContainer::Disc;
    let t = TextContainer::Tracks(TWO);

    let mut img = Spec::simple().build();
    put_master(&mut img, S + 18, &[0, 16]);
    put_master(&mut img, S + 60, &[7]);
    assert_eq!(
        layout_problems(&img, disc.clone()),
        [
            (d, LayoutProblem::OffsetOutOfRange { entry: 1, offset: 16 }),
            (d, LayoutProblem::UnusedByteNotZero { at: 60 })
        ]
    );
    // A string that runs to the end of the sector.
    let mut img = Spec::simple().build();
    put_master(&mut img, S + 20, &[0x07, 0xFF]);
    put_master(&mut img, S + 2047, b"x");
    assert_eq!(layout_problems(&img, disc), [(d, LayoutProblem::Unterminated { entry: 2 })]);

    // Area text in a later sector of the area TOC, which readers accept.
    let mut img = Spec::simple().build();
    img[AREA_TOC_LSN * S + 144..AREA_TOC_LSN * S + 146].copy_from_slice(&[0x08, 0x10]);
    assert_eq!(
        layout_problems(&img, desc),
        [(TextContainer::Area(TWO), LayoutProblem::OffsetOutOfRange { entry: 0, offset: 0x810 })]
    );

    let mut img = Spec::simple().build();
    img[TTXT + 100] = 1;
    assert_eq!(layout_problems(&img, title.clone()), [(t, LayoutProblem::ReservedByteNotZero { at: 100 })]);
    // Track 2's list says it has 5 items; it has 1.
    let mut img = Spec::simple().build();
    img[TTXT + 616] = 5;
    assert_eq!(layout_problems(&img, title.clone()), [(t, LayoutProblem::ItemListPastSector { track: 2 })]);
    // A track text offset below 520.
    let mut img = Spec::simple().build();
    img[TTXT + 10..TTXT + 12].copy_from_slice(&[0x01, 0x00]);
    assert_eq!(
        layout_problems(&img, title.clone()),
        [(t, LayoutProblem::OffsetOutOfRange { entry: 1, offset: 256 })]
    );

    // The SACDTTxt sector inside the area's audio range (9.4 item 6).
    let mut img = Spec::simple().build();
    img[AREA_TOC_LSN * S + 72..AREA_TOC_LSN * S + 76].copy_from_slice(&541u32.to_be_bytes());
    assert_eq!(layout_problems(&img, title), [(t, LayoutProblem::SectorOverlap { lsn: 541 })]);
}

/// 9.4 item 6 (a) to (c), as sacd-spec#59 was answered: the TOC copies of a skipped slot
/// count, a disc text edit's sectors are checked even when `SACDText` is missing, and an
/// edited slot whose TOC-1 and TOC-2 share a sector is refused even when no written sector
/// lies in the shared part.
#[test]
fn overlap_ranges() {
    let t = TextContainer::Tracks(TWO);
    let title = TextEdit::new(track(1, TrackTextItem::Title), "X");

    // (c): TOC-2 at TOC-1's LSN. The copies share every sector from 540, which a track
    // text edit does not write; its sector 541 lies in the other copy's range too (a),
    // for each copy.
    let mut img = Spec::simple().build();
    put_master(&mut img, 68, &(AREA_TOC_LSN as u32).to_be_bytes());
    let overlap = |lsn| (t, LayoutProblem::SectorOverlap { lsn });
    assert_eq!(layout_problems(&img, title), [overlap(540), overlap(541), overlap(541)]);

    // (a): a used slot, skipped (its TOC-1 at 511 has no area signature), and no
    // `SACDText`: the disc text sectors lie in that slot's range, so item 6 refuses before
    // item 7 would.
    let mut img = Spec::simple().build();
    put_master(&mut img, 72, &511u32.to_be_bytes());
    put_master(&mut img, 86, &1u16.to_be_bytes());
    put_master(&mut img, S, b"NOTATEXT");
    let disc = TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "X");
    assert_eq!(
        layout_problems(&img, disc),
        [(TextContainer::Disc, LayoutProblem::SectorOverlap { lsn: 511 })]
    );
}

/// 9.4 item 9 before item 10, and the order of the report list (9.10): by item index, then
/// character index, whatever the request's order.
#[test]
fn unrepresentable_before_does_not_fit_in_report_order() {
    let img = Spec::simple().build();
    let edits = [
        TextEdit::new(track(2, TrackTextItem::Title), "a\u{1}"),
        TextEdit::new(track(1, TrackTextItem::Composer), "\u{1}"),
        TextEdit::new(track(1, TrackTextItem::Title), "x".repeat(1600)),
        TextEdit::new(disc_item(DiscTextItem::DiscTitle), "\u{2}\u{3}"),
        TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "x".repeat(2100)),
        TextEdit::new(disc_item(DiscTextItem::AlbumArtist), "b\u{4}"),
    ];
    let r = refusal(&img, &edits);
    let TextRewriteRefusal::UnrepresentableCharacter { characters, .. } = &r else { panic!("{r:?}") };
    let got: Vec<(TextTarget, usize)> = characters.iter().map(|u| (u.target, u.index)).collect();
    let mut want: Vec<(TextTarget, usize)> = vec![
        (disc_item(DiscTextItem::AlbumArtist), 1),
        (disc_item(DiscTextItem::DiscTitle), 0),
        (disc_item(DiscTextItem::DiscTitle), 1),
        (track(1, TrackTextItem::Composer), 0),
        (track(2, TrackTextItem::Title), 1),
    ];
    // Disc items by their index in `DiscTextItem::ALL`.
    want[..3].sort_by_key(|&(t, i)| {
        let TextTarget::Disc(item) = t else { unreachable!() };
        (DiscTextItem::ALL.iter().position(|&x| x == item), i)
    });
    assert_eq!(got, want);
}

#[test]
fn unrepresentable_character() {
    let mut img = Spec::simple().build();
    // Area text in ISO 646 IRV (character set 1).
    img[AREA_TOC_LSN * S + 90] = 1;
    let edits = [
        TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "Line1\nLine2 \u{e9}"),
        TextEdit::new(area(AreaTextItem::Description), "Caf\u{e9} \u{2014}"),
    ];
    let r = refusal(&img, &edits);
    assert_eq!(r.code(), "text-unrepresentable-character");
    let TextRewriteRefusal::UnrepresentableCharacter { characters, .. } = r else { panic!() };
    let got: Vec<_> = characters.iter().map(|u| (u.target, u.index, u.character)).collect();
    assert_eq!(
        got,
        [
            (disc_item(DiscTextItem::AlbumTitle), 5, '\n'),
            (area(AreaTextItem::Description), 3, '\u{e9}'),
            (area(AreaTextItem::Description), 5, '\u{2014}'),
        ]
    );
}

#[test]
fn does_not_fit() {
    let img = Spec::simple().build();
    // 1997 bytes take 2000, and the disc title keeps "Synthetic" (12): 2012.
    let edits = [
        TextEdit::new(disc_item(DiscTextItem::AlbumTitle), "A".repeat(1997)),
        TextEdit::new(disc_item(DiscTextItem::DiscTitle), "Synthetic"),
        TextEdit::new(area(AreaTextItem::Copyright), "B".repeat(1896)),
    ];
    let r = refusal(&img, &edits);
    assert_eq!(r.code(), "text-does-not-fit");
    let TextRewriteRefusal::DoesNotFit { overflows, item_counts, .. } = r else { panic!() };
    let got: Vec<_> = overflows.iter().map(|o| (o.container, o.needed_bytes, o.limit_bytes)).collect();
    assert_eq!(got, [(TextContainer::Disc, 2012, 2000), (TextContainer::Area(TWO), 1900, 1896)]);
    assert!(item_counts.is_empty());

    // Track 1 with 254 empty items of an unknown type: two more make 256 (9.5.3 item 2).
    let mut img = Spec::simple().build();
    img[TTXT + 8..TTXT + 12].copy_from_slice(&[0x02, 0x08, 0, 0]);
    img[TTXT + 520..TTXT + 524].copy_from_slice(&[254, 0, 0, 0]);
    for i in 0..254 {
        let q = TTXT + 524 + 4 * i;
        img[q..q + 4].copy_from_slice(&[0x41, 0x20, 0, 0]);
    }
    let one = [TextEdit::new(track(1, TrackTextItem::Title), "t")];
    assert_eq!(plan(&img, &one).unwrap().containers()[0].packed()[520], 255);
    let two = [one[0].clone(), TextEdit::new(track(1, TrackTextItem::Performer), "p")];
    let TextRewriteRefusal::DoesNotFit { overflows, item_counts, .. } = refusal(&img, &two) else { panic!() };
    assert!(overflows.is_empty());
    assert_eq!(item_counts.iter().map(|c| (c.slot, c.track, c.items)).collect::<Vec<_>>(), [(TWO, 1, 256)]);
}
