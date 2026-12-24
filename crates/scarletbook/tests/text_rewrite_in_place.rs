// SPDX-License-Identifier: MIT OR Apache-2.0

//! Applying a text rewrite plan in place, with an undo record, and restoring from it
//! (specification 9, 9.9 item 4), through files: the opt-in function, the record kept
//! after success, every refusal, the rollback after a failed verify, and stale, foreign
//! and invalid records.
//!
//! Every test here needs real files, which Miri's isolation doesn't allow; each names the
//! in-memory unit test of `rewrite::in_place` that covers its logic under Miri. The
//! interrupted write is simulated there, through a seam that is not public.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::{AREA_TOC_LSN, S, Spec};
use scarletbook::rewrite::{
    self, InPlaceCause, InPlaceOptions, TextEdit, TextRewriteFailure, TextRewritePlan, TextTarget, TocCopy,
    UndoRecordProblem, VerifyProblem,
};
use scarletbook::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
use scarletbook::{Disc, Error, ErrorClass, Slot};

const TWO: Slot = Slot::TwoChannel;

fn edits() -> Vec<TextEdit> {
    vec![
        TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Caf\u{e9} Album"),
        TextEdit::new(TextTarget::Area(TWO, AreaTextItem::Description), "Stereo"),
        TextEdit::new(TextTarget::Track { slot: TWO, track: 1, item: TrackTextItem::Title }, "First"),
    ]
}

/// The image with the plan's sector writes applied in memory.
fn applied(img: &[u8], plan: &TextRewritePlan) -> Vec<u8> {
    let mut out = img.to_vec();
    for w in plan.sector_writes() {
        let at = w.offset as usize;
        out[at..at + S].copy_from_slice(w.data);
    }
    out
}

fn failure(r: Result<impl std::fmt::Debug, Error>) -> TextRewriteFailure {
    match r {
        Err(Error::TextRewriteFailed(f)) => *f,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// A directory of its own, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("scarletbook-in-place-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The names in the directory, sorted.
    fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn plan_file(path: &Path, edits: &[TextEdit]) -> TextRewritePlan {
    let file = io::BufReader::new(fs::File::open(path).unwrap());
    Disc::open(file).unwrap().plan_text_rewrite(edits).unwrap()
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::in_place_writes_the_plan_and_keeps_the_record covers it"
)]
fn apply_in_place_writes_and_keeps_the_undo_record() {
    let dir = TempDir::new("ok");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &edits());
    let undo = p.apply_in_place(&path, InPlaceOptions::new()).unwrap();
    assert_eq!(undo, dir.path("disc.iso.sbundo"));
    assert_eq!(undo, InPlaceOptions::default_undo_path(&path));
    assert!(fs::read(&path).unwrap() == applied(&img, &p));
    assert_eq!(
        dir.names(),
        ["disc.iso", "disc.iso.sbundo"],
        "the record is kept, and no temporary file is left"
    );
    let d = Disc::open(io::BufReader::new(fs::File::open(&path).unwrap())).unwrap();
    assert_eq!(d.toc().master.text.album_title.as_deref(), Some("Caf\u{e9} Album"));

    // Undoing the completed rewrite gives the original back, byte for byte; restoring
    // again changes nothing, and the record is kept.
    rewrite::restore_from_undo(&path, &undo).unwrap();
    assert!(fs::read(&path).unwrap() == img);
    rewrite::restore_from_undo(&path, &undo).unwrap();
    assert!(fs::read(&path).unwrap() == img);
    assert!(undo.exists());
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::source_changed_writes_nothing covers the logic"
)]
fn apply_in_place_refusals_write_nothing() {
    let dir = TempDir::new("refused");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &edits());

    // A file at the record's path, which may be a record still needed.
    let undo = InPlaceOptions::default_undo_path(&path);
    fs::write(&undo, b"keep").unwrap();
    let f = failure(p.apply_in_place(&path, InPlaceOptions::new()));
    assert!(matches!(&f, TextRewriteFailure::UndoRecordExists { path, .. } if *path == undo), "{f:?}");
    assert_eq!(Error::from(f).class(), ErrorClass::Usage);
    assert!(fs::read(&path).unwrap() == img);
    assert_eq!(fs::read(&undo).unwrap(), b"keep");
    fs::remove_file(&undo).unwrap();

    // The image changed since it was planned: no record either.
    let mut changed = img.clone();
    changed[541 * S + 600] ^= 1;
    fs::write(&path, &changed).unwrap();
    let f = failure(p.apply_in_place(&path, InPlaceOptions::new()));
    assert!(
        matches!(&f, TextRewriteFailure::SourceChanged { len: None, lsns, .. } if lsns == &[541]),
        "{f:?}"
    );
    assert!(fs::read(&path).unwrap() == changed);
    assert_eq!(dir.names(), ["disc.iso"]);

    // An image that isn't there, and an undo path without a file name.
    let r = p.apply_in_place(dir.path("none.iso"), InPlaceOptions::new());
    assert!(matches!(r, Err(Error::Io(_))), "{r:?}");
    fs::write(&path, &img).unwrap();
    // Refused on every system, whether the path resolves to an existing directory or not.
    for undo in [dir.0.join(".."), dir.path("x").join("..")] {
        let r = p.apply_in_place(&path, InPlaceOptions::new().with_undo_path(&undo));
        assert!(matches!(r, Err(Error::InvalidArgument(_))), "{undo:?}: {r:?}");
    }
    assert!(fs::read(&path).unwrap() == img);
    assert_eq!(dir.names(), ["disc.iso"]);
}

#[test]
#[cfg_attr(miri, ignore = "file I/O; rewrite::in_place::tests::verify_failure_rolls_back covers the logic")]
fn apply_in_place_verify_failure_rolls_back() {
    let dir = TempDir::new("verify");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &edits());
    // A change the plan does not cover: master TOC copy 2's second text channel sector.
    // The image is written, its verify fails, and it is restored.
    let mut changed = img.clone();
    changed[525 * S + 9] ^= 1;
    fs::write(&path, &changed).unwrap();
    let f = failure(p.apply_in_place(&path, InPlaceOptions::new()));
    let TextRewriteFailure::RolledBack { cause: InPlaceCause::VerifyFailed(problems), .. } = &f else {
        panic!("{f:?}")
    };
    assert!(
        matches!(&problems[..], [VerifyProblem::CopyDiffers(i), VerifyProblem::OtherSectorsChanged]
            if i.copy == TocCopy::Master(2)),
        "{problems:?}"
    );
    assert_eq!(Error::from(f).class(), ErrorClass::Io);
    assert!(fs::read(&path).unwrap() == changed, "restored byte for byte");
    assert_eq!(dir.names(), ["disc.iso"], "the record is removed after the rollback");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::stale_or_foreign_record_writes_nothing covers the logic"
)]
fn restore_refuses_a_stale_or_foreign_record() {
    let dir = TempDir::new("stale");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &edits());
    let undo = p.apply_in_place(&path, InPlaceOptions::new()).unwrap();
    let first = fs::read(&path).unwrap();

    // Another rewrite since, of the same text: the record no longer matches.
    let again = [TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Another")];
    let p2 = plan_file(&path, &again);
    let undo2 =
        p2.apply_in_place(&path, InPlaceOptions::new().with_undo_path(dir.path("second.sbundo"))).unwrap();
    let second = fs::read(&path).unwrap();
    let f = failure(rewrite::restore_from_undo(&path, &undo));
    assert!(
        matches!(&f, TextRewriteFailure::UndoRecordMismatch { len: None, lsns, .. } if lsns == &[511, 521, 531]),
        "{f:?}"
    );
    assert_eq!(Error::from(f).class(), ErrorClass::Usage);
    assert!(fs::read(&path).unwrap() == second, "nothing is written");
    // Undone in order, both apply.
    rewrite::restore_from_undo(&path, &undo2).unwrap();
    assert!(fs::read(&path).unwrap() == first);
    rewrite::restore_from_undo(&path, &undo).unwrap();
    assert!(fs::read(&path).unwrap() == img);

    // Another image: of another length, and of the same length with another master TOC
    // copy 2.
    let other = dir.path("other.iso");
    let mut longer = img.clone();
    longer.extend_from_slice(&[0; S]);
    fs::write(&other, &longer).unwrap();
    let f = failure(rewrite::restore_from_undo(&other, &undo));
    assert!(matches!(f, TextRewriteFailure::UndoRecordMismatch { len: Some(_), .. }), "{f:?}");
    let mut foreign = img.clone();
    foreign[525 * S + 2047] ^= 0x55;
    fs::write(&other, &foreign).unwrap();
    let f = failure(rewrite::restore_from_undo(&other, &undo));
    assert!(matches!(f, TextRewriteFailure::UndoRecordMismatch { other_sectors_changed: true, .. }), "{f:?}");
    assert!(fs::read(&other).unwrap() == foreign, "nothing is written");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::record_round_trip_and_damage covers the logic"
)]
fn restore_refuses_an_invalid_record() {
    let dir = TempDir::new("invalid");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &edits());
    let undo = p.apply_in_place(&path, InPlaceOptions::new()).unwrap();
    let done = fs::read(&path).unwrap();
    let record = fs::read(&undo).unwrap();
    assert_eq!(&record[..12], b"SBTXUNDO\x01\x00\x00\x00");

    let bad = dir.path("bad.sbundo");
    let mut version = record.clone();
    version[8] = 9;
    let mut damaged = record.clone();
    damaged[record.len() / 2] ^= 1;
    type Expected = fn(UndoRecordProblem) -> bool;
    let cases: [(&[u8], Expected); 4] = [
        (b"something else entirely", |p| p == UndoRecordProblem::NotAnUndoRecord),
        (&version, |p| matches!(p, UndoRecordProblem::VersionUnsupported { version: 9, .. })),
        (&damaged, |p| p == UndoRecordProblem::Damaged),
        (&record[..record.len() - 100], |p| p == UndoRecordProblem::Damaged),
    ];
    for (bytes, want) in cases {
        fs::write(&bad, bytes).unwrap();
        let f = failure(rewrite::restore_from_undo(&path, &bad));
        assert!(matches!(f, TextRewriteFailure::UndoRecordInvalid { problem, .. } if want(problem)), "{f:?}");
        assert!(fs::read(&path).unwrap() == done, "nothing is written");
    }
    // A record that isn't there.
    let r = rewrite::restore_from_undo(&path, dir.path("none.sbundo"));
    assert!(matches!(r, Err(Error::Io(_))), "{r:?}");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::unedited_area_with_differing_copies_is_rewritten covers it"
)]
fn apply_in_place_rewrites_despite_differing_copies_of_an_unedited_area() {
    let dir = TempDir::new("copies");
    // A TOC-2 of the 2-channel area after the audio, differing from its TOC-1 in one byte.
    let mut img = Spec::simple().build();
    let toc2 = img.len() / S;
    let copy = img[AREA_TOC_LSN * S..(AREA_TOC_LSN + 6) * S].to_vec();
    img.extend_from_slice(&copy);
    for m in [510, 520, 530] {
        img[m * S + 68..m * S + 72].copy_from_slice(&(toc2 as u32).to_be_bytes());
    }
    img[(toc2 + 4) * S + 2000] ^= 0x80;
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    // Only the disc text is edited, so neither the plan (9.4 item 5) nor the verify (9.9
    // item 5) compares the area's copies: the rewrite is made, and they still differ.
    let p = plan_file(&path, &edits()[..1]);
    let undo = p.apply_in_place(&path, InPlaceOptions::new()).unwrap();
    let mut want = img.clone();
    for w in p.sector_writes() {
        want[w.offset as usize..w.offset as usize + S].copy_from_slice(w.data);
    }
    assert!(fs::read(&path).unwrap() == want, "the plan is written, and nothing else");
    assert_eq!(dir.names(), ["disc.iso", "disc.iso.sbundo"]);
    rewrite::restore_from_undo(&path, &undo).unwrap();
    assert!(fs::read(&path).unwrap() == img, "restored");
}

#[test]
#[cfg_attr(
    miri,
    ignore = "file I/O; rewrite::in_place::tests::empty_plan_record_restores_nothing_and_still_checks covers it"
)]
fn empty_plan_through_files() {
    // An empty request plans no container (specification 9, 9.1 item 3).
    let dir = TempDir::new("empty");
    let img = Spec::simple().build();
    let path = dir.path("disc.iso");
    fs::write(&path, &img).unwrap();
    let p = plan_file(&path, &[]);
    assert!(p.containers().is_empty());
    // A copy: byte for byte the image.
    let copy = dir.path("copy.iso");
    p.apply_to_copy(&path, &copy, rewrite::CopyOptions::new()).unwrap();
    assert!(fs::read(&copy).unwrap() == img);
    // In place: the image as it was, and the record written and kept.
    let undo = p.apply_in_place(&path, InPlaceOptions::new()).unwrap();
    assert!(fs::read(&path).unwrap() == img);
    assert_eq!(dir.names(), ["copy.iso", "disc.iso", "disc.iso.sbundo"]);
    let record = fs::read(&undo).unwrap();
    // Restoring from it writes nothing, and keeps it.
    rewrite::restore_from_undo(&path, &undo).unwrap();
    assert!(fs::read(&path).unwrap() == img);
    assert!(fs::read(&undo).unwrap() == record);
    // The same record refuses an image with a changed TOC sector, and one of another
    // length, writing nothing.
    let mut changed = img.clone();
    changed[525 * S + 5] ^= 1;
    fs::write(&path, &changed).unwrap();
    let f = failure(rewrite::restore_from_undo(&path, &undo));
    assert!(matches!(f, TextRewriteFailure::UndoRecordMismatch { other_sectors_changed: true, .. }), "{f:?}");
    assert!(fs::read(&path).unwrap() == changed);
    let mut longer = img.clone();
    longer.extend_from_slice(&[0; S]);
    fs::write(&path, &longer).unwrap();
    let f = failure(rewrite::restore_from_undo(&path, &undo));
    assert!(matches!(f, TextRewriteFailure::UndoRecordMismatch { len: Some(_), .. }), "{f:?}");
    assert!(fs::read(&path).unwrap() == longer);
}
