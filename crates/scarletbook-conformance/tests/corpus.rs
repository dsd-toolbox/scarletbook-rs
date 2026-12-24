// SPDX-License-Identifier: MIT OR Apache-2.0

//! Every case of the sacd-spec conformance corpus, read with TOC recovery off and on
//! (specification 1, 1.5.3; corpus README, "Recovery manifest").

use std::path::Path;

use scarletbook_conformance::{CaseReport, check_case_report_with, corpus_dir, load_cases, load_manifest};
use serde_json::Value;

/// The case of `recovery-manifest.json` that is also in `manifest.json`: its recovery is
/// specification 3, 3.2.1 (an area TOC-2 used for a TOC-1 without a valid signature), and
/// for a recovering reader its entry here replaces the one in `manifest.json` (corpus
/// README, "Recovery manifest").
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

/// `manifest.json` in full, with the entry of [`AREA_TOC2_CASE`] replaced by
/// `replacement` if there is one, and the tracks, play ranges and stored contents compared
/// (`figures`).
fn check_manifest(toc_recovery: bool, replacement: Option<&Value>, figures: (usize, usize, usize)) {
    let dir = corpus_dir();
    let mut cases = load_cases(&dir).unwrap_or_else(|e| panic!("manifest: {e}"));
    assert_eq!(cases.len(), 136, "unexpected case count");
    if let Some(r) = replacement {
        let at = cases.iter().position(|c| c["id"].as_str() == Some(AREA_TOC2_CASE));
        cases[at.unwrap_or_else(|| panic!("{AREA_TOC2_CASE} is in manifest.json"))] = r.clone();
    }
    let totals = run(&dir, &cases, toc_recovery);
    assert_eq!((totals.tracks, totals.ranges, totals.stored), figures);
    assert!(
        totals.failed.is_empty(),
        "{} of {} cases failed: {:?}",
        totals.failed.len(),
        cases.len(),
        totals.failed
    );
}

/// What `manifest.json` has every reader compare: every track it expects audio for (457);
/// every play range and track with pause it expects audio for (outcome `ok`: of 205 play
/// ranges and 737 tracks with pauses, the rest are skipped or refused, which `check_range`
/// compares by code); and, corpus README step 7, in the 203 areas with `stored_frames`,
/// their stored frame lists (203) and the stored content of every `ok` track (457), play
/// range (198) and track with pause (464), and the 2 areas without, whose lists are refused
/// with channel-count-unsupported (1324).
const MANIFEST_FIGURES: (usize, usize, usize) = (457, 662, 1324);

/// [`MANIFEST_FIGURES`] with the recovery entry of [`AREA_TOC2_CASE`], whose 2-channel area
/// is read from TOC-2: 3 more tracks, 4 more play ranges and tracks with pauses, and 8 more
/// stored frame lists and stored contents.
const RECOVERED_FIGURES: (usize, usize, usize) = (460, 666, 1332);

/// What `recovery-manifest.json` has a recovering reader compare: in the 5 master TOC cases
/// that are read (recovery-master-none is rejected), 17 tracks, 23 play ranges and tracks
/// with pauses, and 46 stored frame lists and stored contents; and those of
/// [`AREA_TOC2_CASE`]'s 2-channel area, as in [`RECOVERED_FIGURES`].
const RECOVERY_FIGURES: (usize, usize, usize) = (17 + 3, 23 + 4, 46 + 8);

/// A reader that does not recover: `manifest.json` in full, with no replacement.
#[test]
fn corpus_without_recovery() {
    check_manifest(false, None, MANIFEST_FIGURES);
}

/// A recovering reader (the default): `manifest.json` with the entry of [`AREA_TOC2_CASE`]
/// replaced by its recovery entry (README: no other case of `manifest.json` has a different
/// outcome with recovery), then every case of `recovery-manifest.json`, TOC, warnings (with
/// the LSN of `master-toc-copy-used`) and audio.
#[test]
fn corpus_with_recovery() {
    let dir = corpus_dir();
    let cases = load_manifest(&dir, "recovery-manifest.json").unwrap_or_else(|e| panic!("manifest: {e}"));
    assert_eq!(cases.len(), 7, "unexpected recovery case count");
    let area = cases.iter().find(|c| c["id"].as_str() == Some(AREA_TOC2_CASE));
    let area = area.unwrap_or_else(|| panic!("{AREA_TOC2_CASE} is in the recovery manifest"));
    // The replaced entry adds the audio of the 2-channel area read from TOC-2.
    check_manifest(true, Some(area), RECOVERED_FIGURES);
    let totals = run(&dir, &cases, true);
    assert!(
        totals.failed.is_empty(),
        "{} of {} cases failed: {:?}",
        totals.failed.len(),
        cases.len(),
        totals.failed
    );
    assert_eq!((totals.tracks, totals.ranges, totals.stored), RECOVERY_FIGURES);
}
