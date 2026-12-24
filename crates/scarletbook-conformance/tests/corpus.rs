// SPDX-License-Identifier: MIT OR Apache-2.0

//! Every case of the sacd-spec conformance corpus, read with TOC recovery off and on
//! (specification 1, 1.5.3; corpus README, "Recovery manifest").

use std::path::Path;

use scarletbook_conformance::{CaseReport, check_case_report_with, corpus_dir, load_cases, load_manifest};
use serde_json::Value;

/// The case of `recovery-manifest.json` whose recovery is specification 3, 3.2.1 (an area
/// TOC-2 used for a TOC-1 without a valid signature), the second step of #546. Until then
/// its `manifest.json` entry is checked in the recovering run, and its recovery entry is
/// checked to fail, so that the step that implements 3.2.1 has to swap them.
const AREA_TOC2_CASE: &str = "master-toc1-garbage-toc2-ok";

/// What one run over a list of cases found.
#[derive(Debug, Default)]
struct Totals {
    failed: Vec<String>,
    tracks: usize,
    ranges: usize,
    stored: usize,
}

impl Totals {
    fn add(&mut self, id: &str, report: CaseReport) {
        self.tracks += report.tracks_compared;
        self.ranges += report.ranges_compared;
        self.stored += report.stored_compared;
        if !report.failures.is_empty() {
            eprintln!("FAIL {id}:");
            for f in &report.failures {
                eprintln!("  {f}");
            }
            self.failed.push(id.to_owned());
        }
    }
}

fn run(dir: &Path, cases: &[Value], toc_recovery: bool) -> Totals {
    let mut totals = Totals::default();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?");
        totals.add(id, check_case_report_with(dir, case, toc_recovery));
    }
    eprintln!(
        "recovery {toc_recovery}: tracks with audio compared: {}, frame ranges compared: {}, stored content \
         compared: {}",
        totals.tracks, totals.ranges, totals.stored
    );
    totals
}

/// `manifest.json` in full, with the figures every reader of it must reach.
fn check_manifest(toc_recovery: bool) {
    let dir = corpus_dir();
    let cases = load_cases(&dir).unwrap_or_else(|e| panic!("manifest: {e}"));
    assert_eq!(cases.len(), 136, "unexpected case count");
    let totals = run(&dir, &cases, toc_recovery);
    // Every track the manifest expects audio for.
    assert_eq!(totals.tracks, 457);
    // Every play range and track with pause the manifest expects audio for (outcome
    // `ok`): of 205 play ranges and 737 tracks with pauses, the rest are skipped or
    // refused, which `check_range` compares by code.
    assert_eq!(totals.ranges, 662);
    // Corpus README step 7, in the 203 areas with `stored_frames`: their stored frame
    // lists (203) and the stored content of every `ok` track (457), play range (198) and
    // track with pause (464); and the 2 areas without, whose lists are refused with
    // channel-count-unsupported.
    assert_eq!(totals.stored, 1324);
    assert!(
        totals.failed.is_empty(),
        "{} of {} cases failed: {:?}",
        totals.failed.len(),
        cases.len(),
        totals.failed
    );
}

/// A reader that does not recover: `manifest.json` in full, with no replacement.
#[test]
fn corpus_without_recovery() {
    check_manifest(false);
}

/// A recovering reader (the default): `manifest.json`, whose case [`AREA_TOC2_CASE`] the
/// recovery manifest replaces once 3.2.1 is implemented (README: no other case of
/// `manifest.json` has a different outcome with recovery), then every case of
/// `recovery-manifest.json`, TOC, warnings (with the LSN of `master-toc-copy-used`) and
/// audio.
#[test]
fn corpus_with_recovery() {
    check_manifest(true);
    let dir = corpus_dir();
    let cases = load_manifest(&dir, "recovery-manifest.json").unwrap_or_else(|e| panic!("manifest: {e}"));
    assert_eq!(cases.len(), 7, "unexpected recovery case count");
    let (pending, master): (Vec<Value>, Vec<Value>) =
        cases.into_iter().partition(|c| c["id"].as_str() == Some(AREA_TOC2_CASE));
    assert_eq!(pending.len(), 1, "{AREA_TOC2_CASE} is in the recovery manifest");
    let totals = run(&dir, &master, true);
    assert!(
        totals.failed.is_empty(),
        "{} of {} cases failed: {:?}",
        totals.failed.len(),
        master.len(),
        totals.failed
    );
    // The audio of the 5 cases that are read (recovery-master-none is rejected): 17 tracks,
    // 23 play ranges and tracks with pauses, and 46 stored frame lists and stored contents.
    assert_eq!((totals.tracks, totals.ranges, totals.stored), (17, 23, 46));
    // TODO(#546 step 2): specification 3, 3.2.1 is not implemented yet, so its case still
    // has the outcome of `manifest.json` (checked above) and not that of the recovery
    // manifest. Step 2 removes this and checks it with the others.
    let report = check_case_report_with(&dir, &pending[0], true);
    assert!(
        !report.failures.is_empty(),
        "{AREA_TOC2_CASE} passes: 3.2.1 is implemented, check it with the others"
    );
}
