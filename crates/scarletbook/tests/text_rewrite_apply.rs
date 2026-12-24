// SPDX-License-Identifier: MIT OR Apache-2.0

//! Applying a text rewrite plan to a new copy (specification 9, 9.9): the copy, the
//! comparison with the plan before writing, the verify, and every refusal and failure.
//!
//! The tests through `write_copy` and `verify` use in-memory images and run under Miri as
//! they are. The tests through `apply_to_copy` need real files, which Miri's isolation
//! doesn't allow; each names the in-memory test that covers its logic under Miri.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use common::{AREA_TOC_LSN, S, Spec};
use scarletbook::rewrite::{
    CopyOptions, TextEdit, TextRewriteFailure, TextRewritePlan, TextTarget, TocCopy, VerifyProblem,
};
use scarletbook::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
use scarletbook::{Disc, Error, ErrorClass, Slot};

const TWO: Slot = Slot::TwoChannel;

fn edits() -> Vec<TextEdit> {
    vec![
        TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Caf\u{e9} Album"),
        TextEdit::new(TextTarget::Area(TWO, AreaTextItem::Description), "Stereo"),
        TextEdit::new(TextTarget::Track { slot: TWO, track: 1, item: TrackTextItem::Title }, "First"),
        TextEdit::remove(TextTarget::Track { slot: TWO, track: 2, item: TrackTextItem::Title }),
    ]
}

fn plan(img: &[u8], edits: &[TextEdit]) -> TextRewritePlan {
    Disc::open(Cursor::new(img.to_vec())).unwrap().plan_text_rewrite(edits).unwrap()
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

fn write_copy(plan: &TextRewritePlan, img: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Cursor::new(Vec::new());
    plan.write_copy(Cursor::new(img), &mut out)?;
    Ok(out.into_inner())
}

fn failure(r: Result<impl std::fmt::Debug, Error>) -> TextRewriteFailure {
    match r {
        Err(Error::TextRewriteFailed(f)) => *f,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn problems(plan: &TextRewritePlan, img: &[u8]) -> Vec<VerifyProblem> {
    match failure(plan.verify(Cursor::new(img))) {
        TextRewriteFailure::VerifyFailed { problems, .. } => problems,
        f => panic!("{f:?}"),
    }
}

/// The simple image with a TOC-2 of the 2-channel area after the audio.
fn with_toc2() -> Vec<u8> {
    let mut img = Spec::simple().build();
    let toc2 = (img.len() / S) as u32;
    let copy = img[AREA_TOC_LSN * S..(AREA_TOC_LSN + 6) * S].to_vec();
    img.extend_from_slice(&copy);
    for m in [510, 520, 530] {
        img[m * S + 68..m * S + 72].copy_from_slice(&toc2.to_be_bytes());
    }
    img
}

#[test]
fn write_copy_writes_the_plan_and_verifies() {
    let img = Spec::simple().build();
    let p = plan(&img, &edits());
    let out = write_copy(&p, &img).unwrap();
    assert_eq!(out, applied(&img, &p));
    p.verify(Cursor::new(&out)).unwrap();
    let d = Disc::open(Cursor::new(out)).unwrap();
    assert_eq!(d.toc().master.text.album_title.as_deref(), Some("Caf\u{e9} Album"));
    assert_eq!(d.toc().area(TWO).unwrap().tracks[1].text.title, None);
    assert_eq!(p.fields()[0].value(), "Caf\u{e9} Album");
    assert_eq!(p.fields()[3].value(), "");

    // Both copies of an area with a TOC-2.
    let img = with_toc2();
    let p = plan(&img, &edits());
    assert_eq!(p.changed_lsns().len(), 7);
    let out = write_copy(&p, &img).unwrap();
    assert_eq!(out, applied(&img, &p));
    p.verify(Cursor::new(&out)).unwrap();
}

#[test]
fn write_copy_keeps_the_raw_2054_prefix() {
    // Whole sectors at a time: a byte-by-byte iterator is slow under Miri.
    let mut img = Vec::new();
    for sector in Spec::simple().build().chunks(S) {
        img.extend_from_slice(&[0xA5; 6]);
        img.extend_from_slice(sector);
    }
    let p = plan(&img, &edits()[..1]);
    let out = write_copy(&p, &img).unwrap();
    assert_eq!(out, applied(&img, &p));
    assert!(out.chunks(2054).all(|s| s[..6] == [0xA5; 6]));
    p.verify(Cursor::new(&out)).unwrap();
}

#[test]
fn source_changed_since_the_plan() {
    let img = Spec::simple().build();
    let p = plan(&img, &edits());
    // A sector the plan writes, in one copy.
    let mut changed = img.clone();
    changed[521 * S + 100] ^= 1;
    let mut out = Cursor::new(Vec::new());
    let f = failure(p.write_copy(Cursor::new(&changed), &mut out));
    assert!(
        matches!(&f, TextRewriteFailure::SourceChanged { len: None, lsns, .. } if lsns == &[521]),
        "{f:?}"
    );
    assert!(out.get_ref().is_empty(), "nothing is written");
    assert_eq!(Error::from(f).class(), ErrorClass::Usage);
    // The length.
    let mut longer = img.clone();
    longer.extend_from_slice(&[0; S]);
    let f = failure(write_copy(&p, &longer));
    let want = Some(longer.len() as u64);
    assert!(
        matches!(&f, TextRewriteFailure::SourceChanged { len, lsns, .. } if *len == want && lsns.is_empty()),
        "{f:?}"
    );
    let f = failure(write_copy(&p, &img[..img.len() - S]));
    assert!(matches!(f, TextRewriteFailure::SourceChanged { len: Some(_), .. }), "{f:?}");
    // The image as written: the plan was applied to it already.
    let done = applied(&img, &p);
    let TextRewriteFailure::SourceChanged { lsns, .. } = failure(write_copy(&p, &done)) else { panic!() };
    assert_eq!(lsns, p.changed_lsns());
}

#[test]
fn write_copy_needs_an_empty_destination() {
    let img = Spec::simple().build();
    let p = plan(&img, &edits());
    // Shorter than, as long as and longer than the image: refused, and left as they were.
    for len in [1, img.len(), img.len() + 1] {
        let before = vec![0xA5u8; len];
        let mut out = Cursor::new(before.clone());
        assert!(matches!(p.write_copy(Cursor::new(&img), &mut out), Err(Error::InvalidArgument(_))), "{len}");
        assert!(out.get_ref() == &before, "{len}: the destination was written to");
    }
}

/// A writer that fails once `limit` bytes were written.
struct FailingWriter {
    inner: Cursor<Vec<u8>>,
    limit: u64,
}

impl Read for FailingWriter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for FailingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.inner.position() + buf.len() as u64 > self.limit {
            return Err(io::Error::other("disk full"));
        }
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for FailingWriter {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

#[test]
fn write_copy_io_error() {
    let img = Spec::simple().build();
    let p = plan(&img, &edits());
    let out = FailingWriter { inner: Cursor::new(Vec::new()), limit: (300 * S) as u64 };
    assert!(matches!(p.write_copy(Cursor::new(&img), out), Err(Error::Io(_))));
}

#[test]
fn verify_failures() {
    let img = Spec::simple().build();
    let p = plan(&img, &edits());
    let out = applied(&img, &p);

    // The source itself: no edit and no planned sector reads back.
    let got = problems(&p, &img);
    let items = got.iter().filter(|g| matches!(g, VerifyProblem::ItemDiffers { .. })).count();
    let lsns: Vec<u64> = got
        .iter()
        .filter_map(|g| match g {
            VerifyProblem::SectorDiffers { lsn, .. } => Some(*lsn),
            _ => None,
        })
        .collect();
    assert_eq!((items, lsns), (4, p.changed_lsns()));

    // A master TOC copy that differs (in a text channel sector the plan doesn't write, so
    // it is no longer what it was either).
    let mut bad = out.clone();
    bad[535 * S + 7] ^= 1;
    let got = problems(&p, &bad);
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[1], VerifyProblem::OtherSectorsChanged);
    let VerifyProblem::CopyDiffers(issue) = got[0].clone() else { panic!("{got:?}") };
    assert_eq!((issue.copy, issue.unreadable), (TocCopy::Master(3), false));
    let e = p.verify(Cursor::new(&bad)).unwrap_err();
    assert_eq!(e.class(), ErrorClass::Io);
    assert!(e.to_string().contains("master-copy-3 differs"), "{e}");

    // A planned sector that differs.
    let mut bad = out.clone();
    bad[540 * S + 2000] ^= 1;
    assert!(matches!(problems(&p, &bad)[..], [VerifyProblem::SectorDiffers { lsn: 540, .. }]));

    // Another length, a lost track, an image that does not open.
    let mut bad = out.clone();
    bad.extend_from_slice(&[0; S]);
    assert!(matches!(problems(&p, &bad)[..], [VerifyProblem::LengthChanged { .. }]));
    let mut bad = out.clone();
    bad[AREA_TOC_LSN * S + 69] = 1;
    assert!(problems(&p, &bad).iter().any(|g| matches!(g, VerifyProblem::AreaDiffers { slot: TWO, .. })));
    let mut bad = out.clone();
    bad[510 * S] = b'X';
    assert!(matches!(problems(&p, &bad)[..], [VerifyProblem::DoesNotOpen { .. }]));
}

/// The verify compares TOC-1 with TOC-2 only for an edited area (specification 9, 9.9
/// item 5): the differing copies of an area without edits are no failure, and the sectors
/// the plan does not write are compared with the input instead.
#[test]
fn verify_compares_unedited_copies_with_the_input() {
    let mut img = with_toc2();
    let toc2 = img.len() / S - 6;
    img[(toc2 + 4) * S + 2000] ^= 0x80;
    // Planned: only the disc text is edited, so the area's copies are not compared (9.4
    // item 5), and they still differ after the rewrite.
    let p = plan(&img, &edits()[..1]);
    let out = write_copy(&p, &img).unwrap();
    assert!(out == applied(&img, &p));
    p.verify(Cursor::new(&out)).unwrap();

    // The unedited area's TOC-2 made equal to its TOC-1: no longer what it was.
    let mut bad = out.clone();
    bad[(toc2 + 4) * S + 2000] ^= 0x80;
    assert!(matches!(problems(&p, &bad)[..], [VerifyProblem::OtherSectorsChanged]));
    // A master TOC sector the plan does not write.
    let mut bad = out.clone();
    bad[539 * S + 5] ^= 1;
    let got = problems(&p, &bad);
    assert!(
        matches!(&got[..], [VerifyProblem::CopyDiffers(c), VerifyProblem::OtherSectorsChanged]
            if c.copy == TocCopy::Master(3) && !c.unreadable),
        "{got:?}"
    );
}

/// An edited area's copies are compared with each other after the rewrite, and with the
/// input.
#[test]
fn verify_compares_the_copies_of_an_edited_area() {
    let img = with_toc2();
    let toc2 = img.len() / S - 6;
    let p = plan(&img, &edits()[1..2]);
    let mut out = write_copy(&p, &img).unwrap();
    p.verify(Cursor::new(&out)).unwrap();
    out[(toc2 + 4) * S + 2000] ^= 0x80;
    let got = problems(&p, &out);
    assert!(
        matches!(&got[..], [VerifyProblem::CopyDiffers(c), VerifyProblem::OtherSectorsChanged]
            if c.copy == TocCopy::Toc2(TWO) && !c.unreadable),
        "{got:?}"
    );
    assert!(got[1].to_string().contains("not write"), "{}", got[1]);
}

// Through files.

/// A directory of its own, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("scarletbook-rewrite-{}-{name}", std::process::id()));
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
#[cfg_attr(miri, ignore = "file I/O; write_copy_writes_the_plan_and_verifies covers the copy under Miri")]
fn apply_to_copy_writes_a_verified_copy() {
    let dir = TempDir::new("copy");
    let img = with_toc2();
    let (src, dst) = (dir.path("in.iso"), dir.path("out.iso"));
    fs::write(&src, &img).unwrap();
    let p = plan_file(&src, &edits());
    p.apply_to_copy(&src, &dst, CopyOptions::new()).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), applied(&img, &p));
    assert_eq!(fs::read(&src).unwrap(), img, "the source is only read");
    assert_eq!(dir.names(), ["in.iso", "out.iso"], "no temporary file is left");
}

#[test]
#[cfg_attr(miri, ignore = "file I/O; write_copy_writes_the_plan_and_verifies covers the copy under Miri")]
fn apply_to_copy_existing_target() {
    let dir = TempDir::new("exists");
    let img = Spec::simple().build();
    let (src, dst) = (dir.path("in.iso"), dir.path("out.iso"));
    fs::write(&src, &img).unwrap();
    fs::write(&dst, b"keep").unwrap();
    let p = plan_file(&src, &edits());
    // Refused by default, and the target is left as it was.
    let f = failure(p.apply_to_copy(&src, &dst, CopyOptions::new()));
    assert_eq!(f, TextRewriteFailure::TargetExists);
    assert_eq!(fs::read(&dst).unwrap(), b"keep");
    // Replaced with the option.
    p.apply_to_copy(&src, &dst, CopyOptions::new().with_overwrite(true)).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), applied(&img, &p));
    // Never the source, by the same path or another path to it.
    for target in [src.clone(), dir.0.join(".").join("in.iso")] {
        let f = failure(p.apply_to_copy(&src, &target, CopyOptions::new().with_overwrite(true)));
        assert_eq!(f, TextRewriteFailure::TargetIsSource);
    }
    assert_eq!(fs::read(&src).unwrap(), img);
    assert_eq!(dir.names(), ["in.iso", "out.iso"]);
}

#[test]
#[cfg_attr(miri, ignore = "file I/O; source_changed_since_the_plan covers it under Miri")]
fn apply_to_copy_source_changed() {
    let dir = TempDir::new("changed");
    let img = Spec::simple().build();
    let (src, dst) = (dir.path("in.iso"), dir.path("out.iso"));
    fs::write(&src, &img).unwrap();
    let p = plan_file(&src, &edits());
    let mut changed = img.clone();
    changed[541 * S + 600] ^= 1;
    fs::write(&src, &changed).unwrap();
    let f = failure(p.apply_to_copy(&src, &dst, CopyOptions::new()));
    assert!(
        matches!(&f, TextRewriteFailure::SourceChanged { len: None, lsns, .. } if lsns == &[541]),
        "{f:?}"
    );
    assert_eq!(dir.names(), ["in.iso"], "nothing is written");
}

#[test]
#[cfg_attr(miri, ignore = "file I/O; verify_failures covers the verify under Miri")]
fn apply_to_copy_verify_failure_leaves_no_target() {
    let dir = TempDir::new("verify");
    let img = Spec::simple().build();
    let (src, dst) = (dir.path("in.iso"), dir.path("out.iso"));
    fs::write(&src, &img).unwrap();
    let p = plan_file(&src, &edits());
    // A change the plan does not cover: master TOC copy 2's second text channel sector.
    // The copy is written, and its verify fails.
    let mut changed = img.clone();
    changed[525 * S + 9] ^= 1;
    fs::write(&src, &changed).unwrap();
    let f = failure(p.apply_to_copy(&src, &dst, CopyOptions::new()));
    let TextRewriteFailure::VerifyFailed { problems, .. } = f else { panic!("{f:?}") };
    assert!(
        matches!(&problems[..], [VerifyProblem::CopyDiffers(i), VerifyProblem::OtherSectorsChanged]
            if i.copy == TocCopy::Master(2)),
        "{problems:?}"
    );
    assert_eq!(dir.names(), ["in.iso"], "no target and no temporary file");
    // With the overwrite option, an existing target stays as it was.
    fs::write(&dst, b"keep").unwrap();
    let f = failure(p.apply_to_copy(&src, &dst, CopyOptions::new().with_overwrite(true)));
    assert!(matches!(f, TextRewriteFailure::VerifyFailed { .. }));
    assert_eq!(fs::read(&dst).unwrap(), b"keep");
    assert_eq!(dir.names(), ["in.iso", "out.iso"]);
}

#[test]
#[cfg_attr(miri, ignore = "file I/O; write_copy_io_error covers an I/O error under Miri")]
fn apply_to_copy_io_error_leaves_no_target() {
    let dir = TempDir::new("io");
    let img = Spec::simple().build();
    let src = dir.path("in.iso");
    fs::write(&src, &img).unwrap();
    let p = plan_file(&src, &edits());
    // A directory that doesn't exist: the temporary file can't be created.
    let r = p.apply_to_copy(&src, dir.path("none").join("out.iso"), CopyOptions::new());
    assert!(matches!(r, Err(Error::Io(_))), "{r:?}");
    // The rename fails, after the copy was written and verified: the target is a
    // directory that isn't empty.
    let dst = dir.path("out.iso");
    fs::create_dir(&dst).unwrap();
    fs::write(dst.join("x"), b"x").unwrap();
    let r = p.apply_to_copy(&src, &dst, CopyOptions::new().with_overwrite(true));
    assert!(matches!(r, Err(Error::Io(_))), "{r:?}");
    assert!(dst.is_dir());
    assert_eq!(dir.names(), ["in.iso", "out.iso"], "no temporary file is left");
    // No file name.
    let r = p.apply_to_copy(&src, dir.0.join(".."), CopyOptions::new().with_overwrite(true));
    assert!(matches!(r, Err(Error::InvalidArgument(_))), "{r:?}");
}
