// SPDX-License-Identifier: MIT OR Apache-2.0

//! Runs scarletbook against the sacd-spec conformance corpus (`corpus/README.md`).

pub mod json;
pub mod synth;

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use scarletbook::audio::{self, FRAME_BYTES_PER_CHANNEL};
use scarletbook::{CursorOptions, Disc, ErrorClass, FrameContent, FrameSpan, Slot, WarningCode};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The corpus directory of this repository.
pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus")
}

/// Loads the manifest's cases.
pub fn load_cases(corpus: &Path) -> Result<Vec<Value>, String> {
    load_manifest(corpus, "manifest.json")
}

/// Loads the cases of the manifest `name` of the corpus, `manifest.json` or
/// `recovery-manifest.json` (corpus README, "Recovery manifest").
pub fn load_manifest(corpus: &Path, name: &str) -> Result<Vec<Value>, String> {
    let text = std::fs::read_to_string(corpus.join(name)).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if v["format_version"] != 1 {
        return Err("unsupported manifest format_version".into());
    }
    v["cases"].as_array().cloned().ok_or_else(|| "manifest has no cases".into())
}

/// Hex SHA-256.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn image_path(corpus: &Path, case: &Value) -> PathBuf {
    let id = case["id"].as_str().unwrap_or_default();
    corpus.join("images").join(format!("{id}.iso"))
}

/// Warnings that the corpus does not compare (corpus README, step 4).
fn optional(code: WarningCode) -> bool {
    matches!(
        code,
        WarningCode::AudioSectorMalformed
            | WarningCode::MasterTocCopiesDiffer
            | WarningCode::SampleFrequencyUnknown
    )
}

/// A warning as the corpus compares it: code, area and track, and the LSN, which only
/// `master-toc-copy-used` of the compared codes has (corpus README, "Recovery manifest").
fn warning_key(v: &Value) -> (String, String, String, String) {
    let s = |k: &str| v.get(k).map(|x| x.to_string()).unwrap_or_default();
    (s("code"), s("area"), s("track"), s("lsn"))
}

/// What checking one case found.
#[derive(Debug, Default)]
pub struct CaseReport {
    /// Mismatches; empty when the case passes.
    pub failures: Vec<String>,
    /// Tracks whose audio was compared.
    pub tracks_compared: usize,
    /// Frame ranges (play ranges, tracks with pauses) whose audio was compared.
    pub ranges_compared: usize,
    /// Stored frame lists and tracks' stored content compared.
    pub stored_compared: usize,
}

/// The decoded audio of one track: per-channel SHA-256 and the frame counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackAudio {
    /// One hash per channel.
    pub sha256: Vec<String>,
    /// Frames filled with 0x69.
    pub missing_frames: u64,
    /// DST frames filled with 0x55.
    pub invalid_dst_frames: u64,
}

/// Decodes a track and hashes its audio per channel.
pub fn track_audio<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    slot: Slot,
    number: u32,
) -> Result<TrackAudio, scarletbook::Error> {
    let cursor = disc.audio_cursor(slot, FrameSpan::Track(number), CursorOptions::new())?;
    Ok(hash_cursor(disc, cursor)?.0)
}

/// Hashes the audio a decoding cursor produces; returns the cursor for continuation.
fn hash_cursor<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    cursor: scarletbook::TrackAudioCursor,
) -> Result<(TrackAudio, scarletbook::TrackAudioCursor), scarletbook::Error> {
    let mut audio = disc.read_track_audio(cursor);
    let channels = audio.channels();
    let mut hashers: Vec<Sha256> = (0..channels).map(|_| Sha256::new()).collect();
    let mut chan = vec![0u8; FRAME_BYTES_PER_CHANNEL];
    for frame in audio.by_ref() {
        let frame = frame?;
        for (c, h) in hashers.iter_mut().enumerate() {
            audio::deinterleave(&frame.data, channels, c as u8, &mut chan)?;
            h.update(&chan);
        }
    }
    let result = TrackAudio {
        sha256: hashers.into_iter().map(|h| hex(&h.finalize())).collect(),
        missing_frames: audio.missing_frames(),
        invalid_dst_frames: audio.invalid_dst_frames(),
    };
    Ok((result, audio.into_cursor()))
}

/// Decodes every track of an area that has audio, in order, continuing one cursor from
/// track to track. Returns each track's result by number.
pub fn area_audio_sequential<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    slot: Slot,
) -> Result<Vec<(u32, TrackAudio)>, scarletbook::Error> {
    let count = disc.toc().area(slot).map_or(0, |a| a.tracks.len() as u32);
    let mut out = Vec::new();
    let mut cursor = None;
    for n in 1..=count {
        if disc.check_track(slot, n).is_err() {
            continue;
        }
        let next = match cursor.take() {
            Some(prev) => disc.continue_track_audio(prev, slot, n)?,
            None => disc.audio_cursor(slot, FrameSpan::Track(n), CursorOptions::new())?,
        };
        let (result, back) = hash_cursor(disc, next)?;
        out.push((n, result));
        cursor = Some(back);
    }
    Ok(out)
}

/// Frame ranges (specification 4, 4.7.1; corpus README step 6), for manifests that carry
/// them: each area's play range and tracks with pauses.
fn check_ranges<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    expected: &Value,
    report: &mut CaseReport,
) {
    for ea in expected.as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(slot) = ea["area"].as_str().and_then(slot_from) else { continue };
        let Some(area) = disc.toc().area(slot).cloned() else { continue };
        if ea.get("play_range").is_some() {
            let playtime = area.playtime_frames();
            check_range(disc, slot, (0, playtime), &ea["play_range"], &format!("{slot} play range"), report);
        }
        if let Some(ranges) = ea.get("tracks_with_pauses").and_then(Value::as_array) {
            if ranges.len() != area.tracks.len() {
                report.failures.push(format!(
                    "{slot}: {} tracks with pauses, expected {}",
                    area.tracks.len(),
                    ranges.len()
                ));
            }
            for (er, track) in ranges.iter().zip(&area.tracks) {
                let n = u32::from(track.number);
                let what = format!("{slot} track {n} with pause");
                if er["number"].as_u64() != Some(u64::from(n)) {
                    report.failures.push(format!("{what}: expected number {}", er["number"]));
                    continue;
                }
                match disc.track_range_with_pause(slot, n) {
                    Ok(range) => check_range(disc, slot, range, er, &what, report),
                    Err(e) => report.failures.push(format!("{what}: {e}")),
                }
            }
        }
    }
}

/// One stored frame as the manifest lists it: number, `dst` or `plain`, length and hash.
type Stored = (u64, &'static str, u64, String);

fn stored(number: u32, content: &FrameContent) -> Option<Stored> {
    let (kind, bytes) = match content {
        FrameContent::Dst(b) => ("dst", b),
        FrameContent::Dsd(b) => ("plain", b),
        FrameContent::Missing => return None,
    };
    Some((u64::from(number), kind, bytes.len() as u64, sha256_hex(bytes)))
}

/// Stored content (specification 4, 4.6.1; corpus README step 7), for manifests that
/// carry `stored_frames`: the area's stored frame list must equal it, and so must the
/// stored content of each track with audio, restricted to the track's range.
fn check_stored<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    expected: &Value,
    report: &mut CaseReport,
) {
    for ea in expected.as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(slot) = ea["area"].as_str().and_then(slot_from) else { continue };
        let Some(area) = disc.toc().area(slot).cloned() else { continue };
        let Some(exp) = ea.get("stored_frames").and_then(Value::as_array) else {
            // Manifests with frame ranges leave `stored_frames` out only for areas whose
            // channel count is not 1 to 6 (4.6.1 item 1); older manifests have neither.
            if ea.get("play_range").is_some() {
                match disc.stored_frame_list(slot) {
                    Err(scarletbook::Error::ChannelCountUnsupported { .. }) => report.stored_compared += 1,
                    Err(e) => report
                        .failures
                        .push(format!("{slot}: stored frame list: {e}, expected channel-count-unsupported")),
                    Ok(_) => report
                        .failures
                        .push(format!("{slot}: stored frame list offered, the manifest has none")),
                }
            }
            continue;
        };
        let exp: Vec<(u64, String, u64, String)> = exp
            .iter()
            .map(|f| {
                let text = |k: &str| f[k].as_str().unwrap_or_default().to_owned();
                (
                    f["frame"].as_u64().unwrap_or(u64::MAX),
                    text("stored"),
                    f["bytes"].as_u64().unwrap_or(0),
                    text("sha256"),
                )
            })
            .collect();
        let same = |got: &[Stored], want: &[(u64, String, u64, String)]| {
            got.len() == want.len()
                && got.iter().zip(want).all(|(g, w)| g.0 == w.0 && g.1 == w.1 && g.2 == w.2 && g.3 == w.3)
        };
        // Form 1: the area's stored frame list.
        let list: Result<Vec<Stored>, scarletbook::Error> = match disc.stored_frame_list(slot) {
            Ok(frames) => frames
                .map(|f| {
                    f.map(|f| {
                        let content = match f.kind {
                            scarletbook::FrameKind::Dst => FrameContent::Dst(f.data),
                            scarletbook::FrameKind::Dsd => FrameContent::Dsd(f.data),
                        };
                        stored(f.number, &content).unwrap_or_default()
                    })
                })
                .collect(),
            Err(e) => Err(e),
        };
        match list {
            Ok(list) if same(&list, &exp) => report.stored_compared += 1,
            Ok(_) => report.failures.push(format!("{slot}: stored frame list differs")),
            Err(e) => report.failures.push(format!("{slot}: stored frame list: {e}")),
        }
        // Form 2: the stored content of each track, play range and track with pause that
        // has audio: the listed frames inside its range, every other position missing, and
        // the missing count of its manifest entry.
        let mut targets: Vec<(String, Option<u32>, &Value)> = Vec::new();
        let tracks = ea["tracks"].as_array().map(Vec::as_slice).unwrap_or_default();
        for (et, track) in tracks.iter().zip(&area.tracks) {
            targets.push((format!("{slot} track {}", track.number), Some(u32::from(track.number)), et));
        }
        if let Some(er) = ea.get("play_range") {
            targets.push((format!("{slot} play range"), None, er));
        }
        for er in
            ea.get("tracks_with_pauses").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
        {
            targets.push((format!("{slot} track {} with pause", er["number"]), None, er));
        }
        for (what, track, entry) in targets {
            if entry["outcome"] != "ok" {
                continue;
            }
            let (Some(first), Some(end)) = (entry["first_frame"].as_u64(), entry["end_frame"].as_u64())
            else {
                report.failures.push(format!("{what}: no frame range in the manifest"));
                continue;
            };
            let want: Vec<_> = exp.iter().filter(|f| (first..end).contains(&f.0)).cloned().collect();
            let opened = match track {
                Some(n) => disc.track_frames(slot, n),
                None => match (u32::try_from(first), u32::try_from(end)) {
                    (Ok(a), Ok(b)) => disc.range_frames(slot, a, b),
                    _ => Err(scarletbook::Error::InvalidArgument("frame range out of range")),
                },
            };
            let got = opened.and_then(|mut frames| {
                let listed: Result<Vec<Option<Stored>>, _> =
                    frames.by_ref().map(|f| f.map(|f| stored(f.number, &f.content))).collect();
                Ok((listed?.into_iter().flatten().collect::<Vec<_>>(), frames.missing_frames()))
            });
            match got {
                Ok((got, missing)) => {
                    if !same(&got, &want) {
                        report.failures.push(format!("{what}: stored content differs"));
                    } else if entry["missing_frames"].as_u64() != Some(missing) {
                        report.failures.push(format!(
                            "{what}: {missing} missing positions, expected {}",
                            entry["missing_frames"]
                        ));
                    } else {
                        report.stored_compared += 1;
                    }
                }
                Err(e) => report.failures.push(format!("{what}: stored content: {e}")),
            }
        }
    }
}

/// Compares the frame range `[first, end)` of an area with a range object of the
/// manifest: its bounds, its outcome (4.7.1 item 4) and, with audio, its hashes and counts.
fn check_range<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    slot: Slot,
    (first, end): (u32, u32),
    expected: &Value,
    what: &str,
    report: &mut CaseReport,
) {
    let fails = &mut report.failures;
    if (expected["first_frame"].as_u64(), expected["end_frame"].as_u64())
        != (Some(u64::from(first)), Some(u64::from(end)))
    {
        fails.push(format!(
            "{what}: [{first}, {end}), expected [{}, {})",
            expected["first_frame"], expected["end_frame"]
        ));
        return;
    }
    let outcome = expected["outcome"].as_str().unwrap_or_default();
    match (outcome, disc.check_range(slot, first, end)) {
        ("ok", Ok(())) => {}
        ("ok", Err(e)) => return fails.push(format!("{what}: no audio ({e}), expected audio")),
        (_, Ok(())) => return fails.push(format!("{what}: audio produced, expected {}", expected["error"])),
        (_, Err(e)) => {
            if e.code() != expected["error"].as_str() {
                fails.push(format!("{what}: {:?}, expected {}", e.code(), expected["error"]));
            }
            let class = match e.class() {
                ErrorClass::TrackSkipped => "skip",
                ErrorClass::TrackRefused => "error",
                _ => "not a per-track outcome",
            };
            if class != outcome {
                fails.push(format!("{what}: outcome {class}, expected {outcome}"));
            }
            return;
        }
    }
    let got = match disc
        .audio_cursor(slot, FrameSpan::Range(first, end), CursorOptions::new())
        .and_then(|c| hash_cursor(disc, c))
    {
        Ok((got, _)) => got,
        Err(e) => return fails.push(format!("{what}: {e}")),
    };
    report.ranges_compared += 1;
    let exp_sha: Vec<String> = expected["sha256"]
        .as_array()
        .map(|a| a.iter().filter_map(|h| h.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    if got.sha256 != exp_sha {
        fails.push(format!("{what}: audio hashes differ"));
    }
    let counts = (expected["missing_frames"].as_u64(), expected["invalid_dst_frames"].as_u64());
    if counts != (Some(got.missing_frames), Some(got.invalid_dst_frames)) {
        fails.push(format!(
            "{what}: missing/invalid frames ({}, {}), expected {counts:?}",
            got.missing_frames, got.invalid_dst_frames
        ));
    }
}

fn slot_from(name: &str) -> Option<Slot> {
    Slot::ALL.into_iter().find(|s| s.name() == name)
}

fn check_audio<R: std::io::Read + std::io::Seek>(
    disc: &mut Disc<R>,
    expected: &Value,
    report: &mut CaseReport,
) {
    let fails = &mut report.failures;
    let exp_areas: Vec<&Value> = expected.as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let got_slots: Vec<&str> = disc.toc().areas.iter().map(|a| a.slot.name()).collect();
    let exp_slots: Vec<&str> = exp_areas.iter().filter_map(|a| a["area"].as_str()).collect();
    if got_slots != exp_slots {
        fails.push(format!("audio areas {got_slots:?}, expected {exp_slots:?}"));
        return;
    }
    for ea in exp_areas {
        let Some(slot) = ea["area"].as_str().and_then(slot_from) else {
            fails.push(format!("manifest names an unknown area {}", ea["area"]));
            continue;
        };
        let Some(area) = disc.toc().area(slot).cloned() else {
            fails.push(format!("expected an area from slot {slot}, the reader has none"));
            continue;
        };
        let exp_tracks = ea["tracks"].as_array().cloned().unwrap_or_default();
        let exp_numbers: Vec<u64> = exp_tracks.iter().filter_map(|t| t["number"].as_u64()).collect();
        let got_numbers: Vec<u64> = area.tracks.iter().map(|t| u64::from(t.number)).collect();
        if exp_numbers != got_numbers {
            fails.push(format!("{slot}: tracks {got_numbers:?}, expected {exp_numbers:?}"));
            continue;
        }
        let mut fresh: Vec<(u32, TrackAudio)> = Vec::new();
        for (et, track) in exp_tracks.iter().zip(&area.tracks) {
            let n = u32::from(track.number);
            let what = format!("{slot} track {n}");
            let range = (u64::from(track.start_frame), u64::from(track.end_frame()));
            if (et["first_frame"].as_u64(), et["end_frame"].as_u64()) != (Some(range.0), Some(range.1)) {
                fails.push(format!(
                    "{what}: frame range {range:?}, expected [{}, {})",
                    et["first_frame"], et["end_frame"]
                ));
            }
            let outcome = et["outcome"].as_str().unwrap_or_default();
            match (outcome, disc.check_track(slot, n)) {
                ("ok", Ok(())) => {}
                ("ok", Err(e)) => {
                    fails.push(format!("{what}: no audio ({e}), expected audio"));
                    continue;
                }
                (_, Ok(())) => {
                    fails.push(format!("{what}: audio produced, expected {}", et["error"]));
                    continue;
                }
                (_, Err(e)) => {
                    if e.code() != et["error"].as_str() {
                        fails.push(format!("{what}: {:?}, expected {}", e.code(), et["error"]));
                    }
                    // The outcome follows from the code's class (spec 7, 7.7.4).
                    let class = match e.class() {
                        ErrorClass::TrackSkipped => "skip",
                        ErrorClass::TrackRefused => "error",
                        _ => "not a per-track outcome",
                    };
                    if class != outcome {
                        fails.push(format!("{what}: outcome {class}, expected {outcome}"));
                    }
                    continue;
                }
            }
            match track_audio(disc, slot, n) {
                Err(e) => fails.push(format!("{what}: {e}")),
                Ok(got) => {
                    report.tracks_compared += 1;
                    fresh.push((n, got.clone()));
                    let exp_sha: Vec<String> = et["sha256"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|h| h.as_str().map(str::to_owned)).collect())
                        .unwrap_or_default();
                    if got.sha256 != exp_sha {
                        fails.push(format!("{what}: audio hashes differ"));
                    }
                    let counts = (et["missing_frames"].as_u64(), et["invalid_dst_frames"].as_u64());
                    if counts != (Some(got.missing_frames), Some(got.invalid_dst_frames)) {
                        fails.push(format!(
                            "{what}: missing/invalid frames ({}, {}), expected {counts:?}",
                            got.missing_frames, got.invalid_dst_frames
                        ));
                    }
                }
            }
        }
        // Continuing one cursor across the area's tracks must give the same audio as
        // decoding each track afresh (specification 4, 4.2 item 5).
        match area_audio_sequential(disc, slot) {
            Ok(seq) if seq == fresh => {}
            Ok(_) => fails.push(format!("{slot}: sequential decoding differs from per-track decoding")),
            Err(e) => fails.push(format!("{slot}: sequential decoding failed: {e}")),
        }
    }
}

/// Checks one case and returns the list of mismatches (empty when it passes).
pub fn check_case(corpus: &Path, case: &Value) -> Vec<String> {
    check_case_report(corpus, case).failures
}

/// Checks one case, TOC, warnings and audio, with the reader's default TOC recovery (on).
pub fn check_case_report(corpus: &Path, case: &Value) -> CaseReport {
    check_case_report_with(corpus, case, true)
}

/// [`check_case_report`] with TOC recovery on or off (`DiscOptions::with_toc_recovery`):
/// off, the reader is compared with `manifest.json` as a reader that does not recover;
/// on, with `manifest.json` and `recovery-manifest.json` (corpus README).
pub fn check_case_report_with(corpus: &Path, case: &Value, toc_recovery: bool) -> CaseReport {
    let mut report = CaseReport::default();
    report.failures = check_case_inner(corpus, case, toc_recovery, &mut report);
    report
}

fn check_case_inner(corpus: &Path, case: &Value, toc_recovery: bool, report: &mut CaseReport) -> Vec<String> {
    let mut fails = Vec::new();
    let path = image_path(corpus, case);
    let mut bytes = Vec::new();
    if let Err(e) = File::open(&path).and_then(|mut f| f.read_to_end(&mut bytes)) {
        return vec![format!("cannot read {}: {e}", path.display())];
    }
    if case["input_sha256"].as_str() != Some(sha256_hex(&bytes).as_str()) {
        return vec!["image SHA-256 does not match the manifest".into()];
    }
    drop(bytes);
    let expected = &case["expected"];
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) => return vec![e.to_string()],
    };
    let disc = Disc::options().with_toc_recovery(toc_recovery).open(BufReader::new(file));
    fails.append(&mut check_disc(disc, expected, report));
    fails
}

/// Checks a disc already opened (or its rejection) against a case's `expected`: TOC,
/// warnings and audio, as [`check_case_report`] does after opening the case's image. For
/// readers the corpus cannot hold, such as one that makes chosen reads fail (corpus README,
/// "Recovery manifest").
pub fn check_opened<R: std::io::Read + std::io::Seek>(
    disc: Result<Disc<R>, scarletbook::Error>,
    expected: &Value,
) -> CaseReport {
    let mut report = CaseReport::default();
    report.failures = check_disc(disc, expected, &mut report);
    report
}

fn check_disc<R: std::io::Read + std::io::Seek>(
    disc: Result<Disc<R>, scarletbook::Error>,
    expected: &Value,
    report: &mut CaseReport,
) -> Vec<String> {
    let mut fails = Vec::new();
    match (expected["outcome"].as_str(), disc) {
        (Some("reject"), Err(e)) => {
            if e.code() != expected["error"].as_str() {
                fails.push(format!("rejected with {:?}, expected {}", e.code(), expected["error"]));
            }
        }
        (Some("reject"), Ok(_)) => fails.push(format!("accepted, expected rejection {}", expected["error"])),
        (_, Err(e)) => fails.push(format!("rejected with {e}, expected acceptance")),
        (_, Ok(mut disc)) => {
            let got = json::toc(disc.toc());
            if got != expected["toc"] {
                fails.push(format!("TOC differs:\n  got      {got}\n  expected {}", expected["toc"]));
            }
            let got_w: BTreeSet<_> = disc
                .warnings()
                .iter()
                .filter(|w| !optional(w.code))
                .map(|w| warning_key(&json::warning(w)))
                .collect();
            let exp_w: BTreeSet<_> = expected["warnings"]
                .as_array()
                .map(|a| a.iter().map(warning_key).collect())
                .unwrap_or_default();
            if got_w != exp_w {
                fails.push(format!("warnings differ: got {got_w:?}, expected {exp_w:?}"));
            }
            check_audio(&mut disc, &expected["audio"], report);
            check_ranges(&mut disc, &expected["audio"], report);
            check_stored(&mut disc, &expected["audio"], report);
            fails.append(&mut report.failures);
        }
    }
    fails
}
