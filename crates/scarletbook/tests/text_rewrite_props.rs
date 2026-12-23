// SPDX-License-Identifier: MIT OR Apache-2.0

//! Property tests of the text rewrite (specification 9): random requests on synthetic
//! images and on corpus images. Each request is either refused with one of the refusal
//! codes of 9.10, the one a model of the specification expects for the synthetic images,
//! or planned and applied; then:
//!
//! - every byte outside the planned sectors is unchanged (9.9 item 3), and the planned
//!   sectors hold the plan's bytes in every copy (9.9 item 2);
//! - the image opens through `Disc::open` with the same areas and tracks, every edited item
//!   reads back as requested (or absent if removed), and every other item as before
//!   (9.9 item 5);
//! - applying to a new copy (`apply_to_copy`) and in place to another copy
//!   (`apply_in_place`) give the same bytes, and restoring the latter from its undo record
//!   (`restore_from_undo`) gives the input back.
//!
//! The requests and the model are in `tests/common/rewrite_gen.rs`. Interrupting an
//! in-place rewrite after any number of writes is a property of `rewrite::in_place`'s unit
//! tests, through a seam that is not public. Under Miri the synthetic property runs 2
//! cases with Latin-1 character sets, written in memory (Miri's isolation forbids files);
//! the corpus and the count of refusal codes are left to the normal run.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
#[path = "common/rewrite_gen.rs"]
mod rewrite_gen;

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};
use rewrite_gen::{CODES, Image, Shape};
use scarletbook::rewrite::{
    self, CopyOptions, InPlaceOptions, TextEdit, TextRewriteFailure, TextRewritePlan, TextRewriteRefusal,
    TextTarget, TocCopy, VerifyProblem,
};
use scarletbook::toc::{AreaTextItem, DiscTextItem, Toc, TrackTextItem};
use scarletbook::{Disc, Error, Slot};

fn config(cases: u32) -> ProptestConfig {
    if cfg!(miri) {
        // Miri's isolation forbids the file system access of failure persistence.
        ProptestConfig { cases: 2, failure_persistence: None, ..ProptestConfig::default() }
    } else {
        // PROPTEST_CASES, if set, overrides the default number of cases.
        let cases = std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(cases);
        ProptestConfig { cases, ..ProptestConfig::default() }
    }
}

/// The plan, or the refusal's code (and the refusal); any other error fails the case.
fn outcome(input: &[u8], edits: &[TextEdit]) -> Result<TextRewritePlan, TextRewriteRefusal> {
    match Disc::open(Cursor::new(input.to_vec())).unwrap().plan_text_rewrite(edits) {
        Ok(p) => Ok(p),
        Err(Error::TextRewriteRefused(r)) => Err(*r),
        Err(e) => panic!("neither a plan nor a refusal: {e}"),
    }
}

/// Every text item of the disc: disc items, then each area's items and each track's.
fn items(toc: &Toc) -> BTreeMap<String, Option<String>> {
    let mut m = BTreeMap::new();
    for &i in DiscTextItem::ALL {
        m.insert(TextTarget::Disc(i).to_string(), toc.master.text.get(i).map(str::to_owned));
    }
    for a in &toc.areas {
        for &i in AreaTextItem::ALL {
            m.insert(TextTarget::Area(a.slot, i).to_string(), a.text.get(i).map(str::to_owned));
        }
        for (n, t) in a.tracks.iter().enumerate() {
            for &i in TrackTextItem::ALL {
                let target = TextTarget::Track { slot: a.slot, track: n as u32 + 1, item: i };
                m.insert(target.to_string(), t.text.get(i).map(str::to_owned));
            }
        }
    }
    m
}

/// Whether the verify of `out` fails only because an area's TOC-2 differs from its TOC-1:
/// an area the request doesn't edit, whose copies the plan doesn't compare (9.4 item 5)
/// but the verify does (9.9 item 5; TODO(sacd-spec#60)). Fails the case on any other
/// verify problem.
fn unedited_copies_differ(out: &[u8], plan: &TextRewritePlan) -> Result<bool, TestCaseError> {
    match plan.verify(Cursor::new(out)) {
        Ok(()) => Ok(false),
        Err(Error::TextRewriteFailed(f)) => {
            let TextRewriteFailure::VerifyFailed { problems, .. } = &*f else { panic!("{f:?}") };
            let edited: Vec<Slot> = plan.area_channels().iter().map(|a| a.slot).collect();
            prop_assert!(
                problems.iter().all(|p| matches!(p, VerifyProblem::CopyDiffers(i)
                    if matches!(i.copy, TocCopy::Toc1(s) | TocCopy::Toc2(s) if !edited.contains(&s)))),
                "verify: {:?}",
                problems
            );
            Ok(true)
        }
        Err(e) => panic!("verify: {e}"),
    }
}

/// 9.9 items 2, 3 and 5 for `out`, the plan applied to `input` (but for the copies of an
/// unedited area, which [`unedited_copies_differ`] tells).
fn check_applied(
    input: &[u8],
    out: &[u8],
    plan: &TextRewritePlan,
    edits: &[TextEdit],
) -> Result<(), TestCaseError> {
    prop_assert_eq!(out.len(), input.len());
    let mut at = 0usize;
    for w in plan.sector_writes() {
        let start = w.offset as usize;
        prop_assert!(out[at..start] == input[at..start], "a byte before LSN {} changed", w.lsn);
        prop_assert!(&out[start..start + 2048] == w.data, "LSN {} does not hold the plan's bytes", w.lsn);
        at = start + 2048;
    }
    prop_assert!(out[at..] == input[at..], "a byte after the planned sectors changed");

    let before = Disc::open(Cursor::new(input.to_vec())).unwrap();
    let after = Disc::open(Cursor::new(out.to_vec())).unwrap();
    let shape = |toc: &Toc| toc.areas.iter().map(|a| (a.slot, a.tracks.len())).collect::<Vec<_>>();
    prop_assert_eq!(shape(before.toc()), shape(after.toc()));
    let mut want = items(before.toc());
    for e in edits {
        want.insert(e.target.to_string(), (!e.value.is_empty()).then(|| e.value.clone()));
    }
    prop_assert_eq!(items(after.toc()), want);
    Ok(())
}

/// The plan written to a new image in memory (`write_copy`).
fn written(input: &[u8], plan: &TextRewritePlan) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    plan.write_copy(Cursor::new(input), &mut out).unwrap();
    out.into_inner()
}

/// A directory of its own for the files, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("scarletbook-rewrite-props-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `apply_to_copy` and `apply_in_place` (on another copy) give `expected`, and restoring
/// the latter from its undo record gives `input` back. If an unedited area's copies differ
/// (`copies_differ`), both refuse instead, as documented, writing nothing.
fn check_files(
    input: &[u8],
    plan: &TextRewritePlan,
    expected: &[u8],
    copies_differ: bool,
) -> Result<(), TestCaseError> {
    let dir = TempDir::new();
    let (src, copy, in_place) = (dir.0.join("in.iso"), dir.0.join("copy.iso"), dir.0.join("in-place.iso"));
    fs::write(&src, input).unwrap();
    fs::write(&in_place, input).unwrap();
    if copies_differ {
        let r = plan.apply_to_copy(&src, &copy, CopyOptions::new());
        prop_assert!(
            matches!(&r, Err(Error::TextRewriteFailed(f)) if matches!(**f, TextRewriteFailure::VerifyFailed { .. })),
            "apply_to_copy: {:?}",
            r
        );
        prop_assert!(!copy.exists(), "no target is left");
        let r = plan.apply_in_place(&in_place, InPlaceOptions::new());
        prop_assert!(
            matches!(&r, Err(Error::TextRewriteFailed(f)) if matches!(**f, TextRewriteFailure::TocCopiesDiffer { .. })),
            "apply_in_place: {:?}",
            r
        );
        prop_assert!(fs::read(&in_place).unwrap() == input, "apply_in_place wrote to the image");
        prop_assert!(!InPlaceOptions::default_undo_path(&in_place).exists(), "no undo record");
        return Ok(());
    }
    plan.apply_to_copy(&src, &copy, CopyOptions::new()).unwrap();
    prop_assert!(fs::read(&copy).unwrap() == expected, "apply_to_copy differs from the plan");
    let undo = plan.apply_in_place(&in_place, InPlaceOptions::new()).unwrap();
    prop_assert!(fs::read(&in_place).unwrap() == expected, "apply_in_place differs from apply_to_copy");
    prop_assert!(fs::read(&src).unwrap() == input, "the source changed");
    rewrite::restore_from_undo(&in_place, &undo).unwrap();
    prop_assert!(fs::read(&in_place).unwrap() == input, "restore_from_undo did not give the input back");
    Ok(())
}

/// One synthetic case: the outcome the model expects, then the checks of an applied plan.
/// Returns the refusal code, if any.
fn synthetic(img: &Image, edits: &[TextEdit]) -> Result<Option<&'static str>, TestCaseError> {
    let input = img.build();
    let want = rewrite_gen::expected(img, edits);
    match outcome(&input, edits) {
        Err(r) => {
            prop_assert!(CODES.contains(&r.code()));
            prop_assert_eq!(Some(r.code()), want.code, "{}", r);
            if let TextRewriteRefusal::DoesNotFit { overflows, item_counts, .. } = &r {
                let got: BTreeMap<_, _> = overflows.iter().map(|o| (o.container, o.needed_bytes)).collect();
                let over: BTreeMap<_, _> = want
                    .needed
                    .iter()
                    .filter(|(c, b)| **b > c.limit_bytes())
                    .map(|(c, b)| (*c, *b))
                    .collect();
                prop_assert_eq!(got, over);
                prop_assert!(overflows.iter().all(|o| o.limit_bytes == o.container.limit_bytes()));
                prop_assert!(item_counts.is_empty());
            }
            Ok(Some(r.code()))
        }
        Ok(plan) => {
            prop_assert_eq!(None, want.code, "planned");
            let got: BTreeMap<_, _> =
                plan.containers().iter().map(|c| (c.container(), c.needed_bytes())).collect();
            prop_assert_eq!(got, want.needed);
            let out = written(&input, &plan);
            check_applied(&input, &out, &plan, edits)?;
            let differ = unedited_copies_differ(&out, &plan)?;
            prop_assert_eq!(differ, img.fault == rewrite_gen::Fault::AreaCopiesDiffer);
            if !cfg!(miri) {
                check_files(&input, &plan, &out, differ)?;
            }
            Ok(None)
        }
    }
}

proptest! {
    #![proptest_config(config(256))]

    /// Requests on synthetic images, with and without a fault: the model's outcome, and
    /// the checks of an applied plan.
    #[test]
    fn synthetic_requests((img, edits) in rewrite_gen::case(cfg!(miri), true)) {
        synthetic(&img, &edits)?;
    }
}

/// The outcomes of 512 cases of `synthetic_requests` from a fixed seed: every refusal code
/// of 9.10, a plan, and an empty request are among them.
#[test]
#[cfg_attr(miri, ignore = "512 cases; synthetic_requests runs 2 under Miri")]
fn every_refusal_code_is_reached() {
    let mut runner =
        TestRunner::new_with_rng(ProptestConfig::default(), TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let strategy = rewrite_gen::case(false, true);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for _ in 0..512 {
        let (img, edits) = strategy.new_tree(&mut runner).unwrap().current();
        let code = synthetic(&img, &edits).unwrap_or_else(|e| panic!("{e}: {img:?} {edits:?}"));
        *counts.entry(code.unwrap_or("planned")).or_default() += 1;
        if edits.is_empty() && code.is_none() {
            *counts.entry("planned, empty request").or_default() += 1;
        }
    }
    println!("outcomes of 512 synthetic cases: {counts:?}");
    for code in CODES.iter().chain(&["planned", "planned, empty request"]) {
        assert!(counts.get(code).copied().unwrap_or(0) > 0, "{code} not reached: {counts:?}");
    }
}

/// The corpus images the corpus property uses: every character set, a raw 2054-byte and
/// a raw 2064-byte layout, two areas, several text channels, unknown and duplicate track
/// text items, and the corpus's images for differing copies and missing text.
const CORPUS: &[&str] = &[
    "full-text.iso",
    "text-everywhere.iso",
    "text-unknown-types.iso",
    "rewrite-multichannel-text.iso",
    "layout-2054.iso",
    "layout-2064.iso",
    "dsd-stereo-mch-2048.iso",
    "dsd-stereo-mch-2054.iso",
    "charset-0.iso",
    "charset-1.iso",
    "charset-2.iso",
    "charset-3.iso",
    "charset-4.iso",
    "charset-5.iso",
    "charset-6.iso",
    "charset-7.iso",
    "no-text.iso",
    "rewrite-master-copies-differ.iso",
    "area-toc1-toc2-differ.iso",
    "master-areas-same-toc.iso",
];

/// Each corpus image's bytes and shape, read once.
fn corpus() -> &'static [(&'static str, Vec<u8>, Shape)] {
    static IMAGES: OnceLock<Vec<(&'static str, Vec<u8>, Shape)>> = OnceLock::new();
    IMAGES.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/images");
        CORPUS
            .iter()
            .map(|&name| {
                let bytes = fs::read(root.join(name)).unwrap();
                let disc = Disc::open(Cursor::new(bytes.clone())).unwrap_or_else(|e| panic!("{name}: {e}"));
                let shape = Shape::of(disc.toc());
                (name, bytes, shape)
            })
            .collect()
    })
}

fn corpus_case() -> impl Strategy<Value = (usize, Vec<TextEdit>)> {
    (0..CORPUS.len()).prop_flat_map(|i| (Just(i), rewrite_gen::edits(corpus()[i].2.clone())))
}

proptest! {
    #![proptest_config(config(64))]

    /// Requests on corpus images: a refusal of 9.10 (the format's first, then an invalid
    /// target's, before any other), or the checks of an applied plan.
    #[test]
    #[cfg_attr(miri, ignore = "reads corpus images; synthetic_requests runs under Miri")]
    fn corpus_requests((i, edits) in corpus_case()) {
        let (name, input, shape) = &corpus()[i];
        let raw2064 = *name == "layout-2064.iso";
        let mut targets = Vec::new();
        let invalid = edits.iter().any(|e| {
            let ok = match e.target {
                TextTarget::Disc(_) => true,
                TextTarget::Area(slot, _) => shape.areas.iter().any(|a| a.0 == slot),
                TextTarget::Track { slot, track, .. } => {
                    shape.areas.iter().any(|a| a.0 == slot && (1..=a.1 as u32).contains(&track))
                }
                _ => false,
            };
            let dup = targets.contains(&e.target);
            targets.push(e.target);
            !ok || dup
        });
        match outcome(input, &edits) {
            Err(r) => {
                prop_assert!(CODES.contains(&r.code()), "{}", name);
                if raw2064 {
                    prop_assert_eq!(r.code(), "sector-format-unsupported", "{}", name);
                } else if invalid {
                    prop_assert_eq!(r.code(), "text-target-invalid", "{}", name);
                }
            }
            Ok(plan) => {
                prop_assert!(!raw2064 && !invalid, "{} planned", name);
                let out = written(input, &plan);
                check_applied(input, &out, &plan, &edits)?;
                let differ = unedited_copies_differ(&out, &plan)?;
                prop_assert!(!differ || *name == "area-toc1-toc2-differ.iso", "{}: copies differ", name);
                check_files(input, &plan, &out, differ)?;
            }
        }
    }
}
