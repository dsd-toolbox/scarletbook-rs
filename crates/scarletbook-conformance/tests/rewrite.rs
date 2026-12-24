// SPDX-License-Identifier: MIT OR Apache-2.0

//! Every case of the sacd-spec text rewrite corpus (`corpus/rewrite-manifest.json`,
//! specification 9), checked against the plan of a rewrite.
//!
//! A plan writes nothing. Its outcome, refusal detail, changed LSNs and channel counts are
//! compared as they are. For `output_sha256`, the plan is applied to a new file through
//! the library's write path (`TextRewritePlan::apply_to_copy`, which verifies it), and
//! that file is hashed and read back. It is also applied in place to a copy of the input
//! (`TextRewritePlan::apply_in_place`), which must give the same hash, and restored from
//! its undo record (`rewrite::restore_from_undo`), which must give the input's hash back.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use scarletbook::rewrite::{
    self, CopyOptions, InPlaceOptions, TextEdit, TextRewritePlan, TextRewriteRefusal, TextTarget,
};
use scarletbook::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
use scarletbook::{Disc, Error, Slot};
use scarletbook_conformance::{corpus_dir, sha256_hex};
use serde_json::{Value, json};

/// A slot's name in the rewrite manifest (specification 9, 9.10): `2ch` or `mch`.
fn slot_name(slot: Slot) -> &'static str {
    match slot {
        Slot::TwoChannel => "2ch",
        Slot::Multichannel => "mch",
    }
}

fn slot(v: &Value) -> Slot {
    let name = v["slot"].as_str().unwrap();
    *Slot::ALL.iter().find(|&&s| slot_name(s) == name).unwrap_or_else(|| panic!("slot {name}"))
}

fn by_name<T: Copy>(all: &[T], name: fn(T) -> &'static str, field: &str) -> T {
    *all.iter().find(|&&i| name(i) == field).unwrap_or_else(|| panic!("field {field}"))
}

fn target(v: &Value) -> TextTarget {
    let field = v["field"].as_str().unwrap();
    match v["scope"].as_str().unwrap() {
        "disc" => TextTarget::Disc(by_name(DiscTextItem::ALL, DiscTextItem::name, field)),
        "area" => TextTarget::Area(slot(v), by_name(AreaTextItem::ALL, AreaTextItem::name, field)),
        "track" => TextTarget::Track {
            slot: slot(v),
            track: v["track"].as_u64().unwrap() as u32,
            item: by_name(TrackTextItem::ALL, TrackTextItem::name, field),
        },
        other => panic!("scope {other}"),
    }
}

/// A target as the manifest names it, for comparing refusal details.
fn target_json(t: TextTarget) -> Value {
    match t {
        TextTarget::Disc(item) => json!({"scope": "disc", "field": item.name()}),
        TextTarget::Area(slot, item) => {
            json!({"scope": "area", "slot": slot_name(slot), "field": item.name()})
        }
        TextTarget::Track { slot, track, item } => {
            json!({"scope": "track", "slot": slot_name(slot), "track": track, "field": item.name()})
        }
        _ => panic!("target {t:?}"),
    }
}

/// A directory of its own for the written images, removed when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check_plan(case: &Value, input: &Path, out_dir: &Path, plan: &TextRewritePlan, fails: &mut Vec<String>) {
    let expected = &case["expected"];
    let lsns: Vec<u64> = plan.changed_lsns();
    if json!(lsns) != expected["changed_lsns"] {
        fails.push(format!("changed LSNs {lsns:?}, expected {}", expected["changed_lsns"]));
    }
    let areas: serde_json::Map<String, Value> = plan
        .area_channels()
        .iter()
        .map(|a| {
            let counts =
                json!({"text_channel_count": a.text_channel_count, "sacdttxt_sector_count": a.track_text_sectors});
            (slot_name(a.slot).to_owned(), counts)
        })
        .collect();
    let report = json!({
        "sector_size": plan.sector_format().stored_size(),
        "master_text_channel_count": plan.master_text_channel_count(),
        "areas": areas,
    });
    if report != expected["report"] {
        fails.push(format!("report {report}, expected {}", expected["report"]));
    }
    // The plan written to a new file, as a caller writes it: the file's hash, and the
    // edits read back from it.
    let output = out_dir.join(format!("{}.iso", case["id"].as_str().unwrap()));
    if let Err(e) = plan.apply_to_copy(input, &output, CopyOptions::new()) {
        return fails.push(format!("the plan was not applied: {e}"));
    }
    let hash = sha256_hex(&fs::read(&output).unwrap());
    if expected["output_sha256"].as_str() != Some(hash.as_str()) {
        fails.push(format!("output SHA-256 {hash}, expected {}", expected["output_sha256"]));
    }
    if fs::read(input).map(|b| sha256_hex(&b)).ok().as_deref() != case["input_sha256"].as_str() {
        fails.push("the input image was changed".into());
    }
    check_in_place(case, input, out_dir, plan, fails);
    let disc = match Disc::open(BufReader::new(File::open(&output).unwrap())) {
        Ok(d) => d,
        Err(e) => return fails.push(format!("the written image does not open: {e}")),
    };
    for edit in case["request"].as_array().unwrap() {
        let value = edit["value"].as_str().unwrap();
        let got = match target(edit) {
            TextTarget::Disc(item) => disc.toc().master.text.get(item).map(str::to_owned),
            TextTarget::Area(slot, item) => {
                disc.toc().area(slot).and_then(|a| a.text.get(item).map(str::to_owned))
            }
            TextTarget::Track { slot, track, item } => disc
                .toc()
                .area(slot)
                .and_then(|a| a.track(track))
                .and_then(|t| t.text.get(item).map(str::to_owned)),
            t => panic!("target {t:?}"),
        };
        if got.as_deref() != (!value.is_empty()).then_some(value) {
            fails.push(format!("{} reads back as {got:?}", target(edit)));
        }
    }
}

/// The plan applied in place to a copy of the input, then undone from its undo record.
fn check_in_place(
    case: &Value,
    input: &Path,
    out_dir: &Path,
    plan: &TextRewritePlan,
    fails: &mut Vec<String>,
) {
    let copy = out_dir.join(format!("{}-in-place.iso", case["id"].as_str().unwrap()));
    fs::copy(input, &copy).unwrap();
    let undo = match plan.apply_in_place(&copy, InPlaceOptions::new()) {
        Ok(u) => u,
        Err(e) => return fails.push(format!("the plan was not applied in place: {e}")),
    };
    let hash = sha256_hex(&fs::read(&copy).unwrap());
    if case["expected"]["output_sha256"].as_str() != Some(hash.as_str()) {
        fails
            .push(format!("in place: output SHA-256 {hash}, expected {}", case["expected"]["output_sha256"]));
    }
    if let Err(e) = rewrite::restore_from_undo(&copy, &undo) {
        return fails.push(format!("in place: not restored: {e}"));
    }
    let hash = sha256_hex(&fs::read(&copy).unwrap());
    if case["input_sha256"].as_str() != Some(hash.as_str()) {
        fails.push(format!("in place: restored SHA-256 {hash}, expected the input's"));
    }
    fs::remove_file(&copy).unwrap();
    fs::remove_file(&undo).unwrap();
}

fn check_refusal(case: &Value, r: &TextRewriteRefusal, fails: &mut Vec<String>) {
    let expected = &case["expected"];
    if Some(r.code()) != expected["error"].as_str() {
        return fails.push(format!("refused with {}, expected {}", r.code(), expected["error"]));
    }
    let (key, got) = match r {
        TextRewriteRefusal::DoesNotFit { overflows, .. } => {
            let list: Vec<Value> = overflows
                .iter()
                .map(|o| {
                    json!({"container": o.container.to_string(), "needed_bytes": o.needed_bytes, "limit_bytes": o.limit_bytes})
                })
                .collect();
            ("overflows", json!(list))
        }
        TextRewriteRefusal::UnrepresentableCharacter { characters, .. } => {
            let list: Vec<Value> = characters
                .iter()
                .map(|u| {
                    let mut v = target_json(u.target);
                    v["index"] = json!(u.index);
                    v["code_point"] = json!(format!("U+{:04X}", u32::from(u.character)));
                    v
                })
                .collect();
            ("unrepresentable", json!(list))
        }
        TextRewriteRefusal::TocCopiesDiffer { copies, .. } => {
            let list: Vec<String> = copies.iter().map(|c| c.copy.to_string()).collect();
            ("differing_copies", json!(list))
        }
        _ => return,
    };
    if expected.get(key) != Some(&got) {
        fails.push(format!("{key} {got}, expected {}", expected[key]));
    }
}

fn check_case(root: &Path, out_dir: &Path, case: &Value) -> Vec<String> {
    let mut fails = Vec::new();
    let input = root.join(case["input"].as_str().unwrap());
    let image = fs::read(&input).unwrap();
    if case["input_sha256"].as_str() != Some(sha256_hex(&image).as_str()) {
        return vec!["image SHA-256 does not match the manifest".into()];
    }
    let edits: Vec<TextEdit> = case["request"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| TextEdit::new(target(e), e["value"].as_str().unwrap()))
        .collect();
    let mut disc = Disc::open(BufReader::new(File::open(&input).unwrap())).unwrap();
    match (case["expected"]["outcome"].as_str(), disc.plan_text_rewrite(&edits)) {
        (Some("ok"), Ok(plan)) => check_plan(case, &input, out_dir, &plan, &mut fails),
        (Some("refuse"), Err(Error::TextRewriteRefused(r))) => check_refusal(case, &r, &mut fails),
        (outcome, got) => {
            fails.push(format!("expected {outcome:?} {}, got {got:?}", case["expected"]["error"]))
        }
    }
    fails
}

/// Cases of the manifest that are not checked yet, with the change that turns each on.
///
/// TODO(#546 step 2): a rewrite reads without the recovery of specification 1, 1.5.3 and
/// 3, 3.2.1 (9.4 item 1). The first case's image comes with #546's corpus update.
const NOT_YET: [(&str, &str); 2] =
    [("rewrite-needs-recovery", "#546 step 2"), ("rewrite-recovered-slot-is-skipped", "#546 step 2")];

#[test]
fn rewrite_corpus() {
    let dir = corpus_dir();
    let text = fs::read_to_string(dir.join("rewrite-manifest.json")).unwrap();
    let manifest: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["format_version"], 1);
    let cases = manifest["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 24, "unexpected case count");
    for (id, _) in NOT_YET {
        assert!(cases.iter().any(|c| c["id"] == id), "{id} is not in the manifest");
    }
    let root = dir.join("..");
    let out =
        TempDir(std::env::temp_dir().join(format!("scarletbook-rewrite-corpus-{}", std::process::id())));
    let _ = fs::remove_dir_all(&out.0);
    fs::create_dir_all(&out.0).unwrap();
    let mut failed = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?");
        if let Some((_, by)) = NOT_YET.iter().find(|(skip, _)| *skip == id) {
            eprintln!("SKIP {id}: checked from {by}");
            continue;
        }
        let fails = check_case(&root, &out.0, case);
        if !fails.is_empty() {
            eprintln!("FAIL {id}:");
            for f in &fails {
                eprintln!("  {f}");
            }
            failed.push(id.to_owned());
        }
    }
    let ok = cases.iter().filter(|c| c["expected"]["outcome"] == "ok").count();
    assert_eq!(ok, 8);
    assert!(failed.is_empty(), "{} of {} cases failed: {failed:?}", failed.len(), cases.len());
    // One image per case that is applied, and no temporary file, copy or undo record.
    assert_eq!(fs::read_dir(&out.0).unwrap().count(), ok, "files left in the output directory");
}

/// The order of a report list (specification 9, 9.10): the disc, then slot `2ch`'s area and
/// track text, then slot `mch`'s, whatever the request's order.
#[test]
fn overflows_in_report_order() {
    let input = corpus_dir().join("images/dsd-stereo-mch-2048.iso");
    let mut disc = Disc::open(BufReader::new(File::open(&input).unwrap())).unwrap();
    let long = |n| "x".repeat(n);
    let edits = [
        TextEdit::new(TextTarget::Area(Slot::Multichannel, AreaTextItem::Description), long(1950)),
        TextEdit::new(
            TextTarget::Track { slot: Slot::TwoChannel, track: 1, item: TrackTextItem::Title },
            long(1600),
        ),
        TextEdit::new(TextTarget::Area(Slot::TwoChannel, AreaTextItem::Description), long(1950)),
        TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), long(2100)),
    ];
    let r = match disc.plan_text_rewrite(&edits) {
        Err(Error::TextRewriteRefused(r)) => r,
        other => panic!("{other:?}"),
    };
    let TextRewriteRefusal::DoesNotFit { overflows, .. } = &*r else { panic!("{r:?}") };
    let got: Vec<String> = overflows.iter().map(|o| o.container.to_string()).collect();
    assert_eq!(got, ["disc", "area:2ch", "tracks:2ch", "area:mch"]);
}
