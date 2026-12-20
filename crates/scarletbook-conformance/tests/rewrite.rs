// SPDX-License-Identifier: MIT OR Apache-2.0

//! Every case of the sacd-spec text rewrite corpus (`corpus/rewrite-manifest.json`,
//! specification 9), checked against the plan of a rewrite.
//!
//! A plan writes nothing. Its outcome, refusal detail, changed LSNs and channel counts are
//! compared as they are; for `output_sha256`, the plan's sector writes are applied to a copy
//! of the image in memory, which is hashed and read back. Writing a file is not part of
//! the plan (#526, later steps).

use std::fs;
use std::io::Cursor;
use std::path::Path;

use scarletbook::rewrite::{TextEdit, TextRewritePlan, TextRewriteRefusal, TextTarget};
use scarletbook::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
use scarletbook::{Disc, Error, Slot};
use scarletbook_conformance::{corpus_dir, sha256_hex};
use serde_json::{Value, json};

fn slot(v: &Value) -> Slot {
    let name = v["slot"].as_str().unwrap();
    *Slot::ALL.iter().find(|s| s.name() == name).unwrap_or_else(|| panic!("slot {name}"))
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
        TextTarget::Area(slot, item) => json!({"scope": "area", "slot": slot.name(), "field": item.name()}),
        TextTarget::Track { slot, track, item } => {
            json!({"scope": "track", "slot": slot.name(), "track": track, "field": item.name()})
        }
        _ => panic!("target {t:?}"),
    }
}

fn check_plan(case: &Value, image: &[u8], plan: &TextRewritePlan, fails: &mut Vec<String>) {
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
            (a.slot.name().to_owned(), counts)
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
    // The plan's sectors applied to a copy: the whole image's hash, and the edits read back.
    let mut out = image.to_vec();
    for w in plan.sector_writes() {
        let at = w.offset as usize;
        out[at..at + w.data.len()].copy_from_slice(w.data);
    }
    let hash = sha256_hex(&out);
    if expected["output_sha256"].as_str() != Some(hash.as_str()) {
        fails.push(format!("output SHA-256 {hash}, expected {}", expected["output_sha256"]));
    }
    let disc = match Disc::open(Cursor::new(out)) {
        Ok(d) => d,
        Err(e) => return fails.push(format!("the planned image does not open: {e}")),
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

fn check_case(root: &Path, case: &Value) -> Vec<String> {
    let mut fails = Vec::new();
    let image = fs::read(root.join(case["input"].as_str().unwrap())).unwrap();
    if case["input_sha256"].as_str() != Some(sha256_hex(&image).as_str()) {
        return vec!["image SHA-256 does not match the manifest".into()];
    }
    let edits: Vec<TextEdit> = case["request"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| TextEdit::new(target(e), e["value"].as_str().unwrap()))
        .collect();
    let mut disc = Disc::open(Cursor::new(image.clone())).unwrap();
    match (case["expected"]["outcome"].as_str(), disc.plan_text_rewrite(&edits)) {
        (Some("ok"), Ok(plan)) => check_plan(case, &image, &plan, &mut fails),
        (Some("refuse"), Err(Error::TextRewriteRefused(r))) => check_refusal(case, &r, &mut fails),
        (outcome, got) => {
            fails.push(format!("expected {outcome:?} {}, got {got:?}", case["expected"]["error"]))
        }
    }
    fails
}

#[test]
fn rewrite_corpus() {
    let dir = corpus_dir();
    let text = fs::read_to_string(dir.join("rewrite-manifest.json")).unwrap();
    let manifest: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["format_version"], 1);
    let cases = manifest["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 17, "unexpected case count");
    let root = dir.join("..");
    let mut failed = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("?");
        let fails = check_case(&root, case);
        if !fails.is_empty() {
            eprintln!("FAIL {id}:");
            for f in &fails {
                eprintln!("  {f}");
            }
            failed.push(id.to_owned());
        }
    }
    let ok = cases.iter().filter(|c| c["expected"]["outcome"] == "ok").count();
    assert_eq!(ok, 7);
    assert!(failed.is_empty(), "{} of {} cases failed: {failed:?}", failed.len(), cases.len());
}
