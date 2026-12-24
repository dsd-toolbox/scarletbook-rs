<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Measured performance, per release

Numbers for consumers deciding which version and which build to use. Each release adds a
section, newest first, measured on the project's benchmark host: NVMe, `performance` governor,
Linux. Its CPU and memory changed on 2026-12-16, and each section names which host it used:

- from 1.4.0: **the Zen 3 benchmark host**, an AMD Ryzen 9 5950X (16 cores / 32 threads, SMT on)
  with 62 GB RAM;
- before that: **the Zen 2 benchmark host**, an AMD Ryzen 9 3950X (16 cores / 32 threads, SMT on)
  with 125 GB RAM.

Ratios within a section compare like with like, but absolute times from before and after the
change do not compare. Other CPUs differ (#224 also measures Zen 5 and Raptor Lake, through the
kit).

## Method

- **Builds:** the release's benchmark kits (`scarletbook-benchkit-<version>-x86_64-linux.tar.gz`,
  generic, and `...-v3.tar.gz`, x86-64-v3), or kits built the same way from the release tag
  (`benchmarks/compare.sh build`): statically linked, profile `dist`. The generic build also
  picks the AVX2 DST decoder and PCM kernels at run time on CPUs that have them.
- **Cases and images:** `benchmarks/runlist.json`, unchanged unless the section says so:
  synthetic images from `scarletbook-synth` (DST from the generated stress frames, so every
  machine writes the same bytes), in the page cache (warm), output to `/dev/null`.
- **Runs:** each case runs every build of both versions in turn, alternating (ABBA), after one
  untimed run of each; 5 rounds (3 for `callpattern` and the 20-minute one-thread DST case); each run starts a fresh copy of its
  program (`benchmarks/README.md`, "Fresh copies"). Figures are medians over the rounds: wall
  time, and CPU time (user + system) of the process. For DSD to PCM, `callpattern`'s own
  figure: CPU milliseconds per second of stereo DSD64 converted to 176.4 kHz 24-bit, at 1, 8
  and 256 frames per call (the sacdfs call pattern is a few frames per call).
- **Ratio:** the newer version's median wall time over the older one's, per build; below 1
  is faster.

To reproduce, from a checkout of the newer version (on the benchmark host, build and
time under the host's exclusive lock, which takes timed runs only when the machine is otherwise
idle):

```sh
benchmarks/compare.sh build ../cmp 3eb96dc v0.5.6   # git revisions or source directories
benchmarks/compare.sh run ../cmp > table.md         # about 20 minutes on the Zen 2 benchmark host, about 8.6 GB of images; not yet timed on Zen 3
```

`compare.sh run` passes extra options to `run.py`, for example `--case dst-decode-2ch-t1`.

## Correction, 2026-11-05: what the lock excluded

Every figure in this file from the Zen 2 benchmark host taken before 2026-11-05 was timed under a lock that excluded only
this project's own work, not other users' timed runs on the machine. So those runs were exposed to
other users' load. Whether any such run actually overlapped is not known. Alternating runs and
per-round ratios should still hold, since both builds of a round saw the same conditions, but that has
not been tested. **Absolute seconds, and above all the slowest-frame and slowest-window figures of
`bench realtime`, should be read with this in mind.** From 2026-11-05, timing runs go inside the
machine's shared `benchlock`, and idle fuzzing pauses whenever any `benchlock` process exists (#259).

## Not measured

Not in the run list yet, so not in these tables:

- **Cold runs** (image evicted from the page cache) of the whole-area cases.
- **The first 128 KiB** of 5 or 6 channels, or without a complete seek index.
- **The C interface:** `bench` calls the Rust API.
- **DSD to PCM from an image** (`callpattern` converts generated DSD in memory) and DST areas
  to PCM.

In the run list, but not in every table:

- **TOC open** and the **first 128 KiB** of a track, stereo, through a complete seek index: from
  `bench open` and `bench first` (#224), so for versions from 0.5.9. Earlier sections do not have
  them.
- Released versions before 0.5.6 have no `bench dsf` and no `callpattern`, so their cells for
  DSF and DSD to PCM are blank, unless an equivalent revision is compared instead (0.5.6
  below uses `3eb96dc` for 0.5.5).

## 1.5.0

1.5.0 against 1.4.0: a 7-round ABBA of `bench decode --sink null` (the area read track by track), `bench open` (100 opens to the parsed TOC, page cache) and `bench first` (100 reads of a track's first 128 KiB through a complete seek index) on the Zen 3 benchmark host (Ryzen 9 5950X), 2026-12-24 11:52–12:06 UTC. A is v1.4.0, B is main at `8ca4b95`, the code of the 1.5.0 release (the release commit changes only versions and documentation). Both are generic x86-64 static `dist` builds, run under the exclusive benchmark lock with a fresh binary copy per run. Each decode case first checked that A's and B's `--sink hash` output was identical; open and first had one untimed run of each first. Decode figures are process wall and CPU times; open and first figures are each program's own median over its 100 iterations.

The host was otherwise idle: 1-, 5- and 15-minute load averages 6.38, 7.34, 9.33 at the start and 18.58, 12.02, 10.42 at the end; CPU pressure (`/proc/pressure/cpu`, "some", avg10 and avg60) 0.00 and 0.15 at the start and 1.87 and 0.83 at the end. The load average was inflated by idle uninterruptible tasks (CPU PSI near 0), so the run started under the exclusive benchmark lock with its idle-load threshold raised from 4 to 9. The end figures include this run's own all-thread cases.

| Case | A wall (s) | B wall (s) | B/A wall, median of 7 rounds | range | B/A CPU, median | same output |
|---|---:|---:|---:|---:|---:|:---:|
| DST stereo 20 min, 1 thread | 15.500 | 15.549 | 1.003 | 1.001–1.013 | 1.003 | yes |
| DST stereo 50 min (stress), all threads | 3.373 | 3.385 | 1.003 | 0.995–1.014 | 1.005 | yes |
| DST 6 ch 10 min (stress), 1 thread | 28.877 | 29.091 | 1.003 | 0.997–1.009 | 1.004 | yes |
| DST 6 ch 10 min (stress), all threads | 2.252 | 2.250 | 0.994 | 0.982–1.007 | 0.998 | yes |
| plain DSD stereo 78 min, 1 thread | 0.263 | 0.264 | 1.005 | 0.976–1.021 | 1.005 | yes |
| plain DSD 6 ch 25 min, 1 thread | 0.279 | 0.278 | 0.993 | 0.988–1.029 | 0.993 | yes |

| Case | A median (µs) | B median (µs) | B/A, median of 7 rounds | range |
|---|---:|---:|---:|---:|
| open to parsed TOC, DST stereo 20 min image | 11.9 | 11.9 | 1.002 | 0.791–1.270 |
| open to parsed TOC, plain DSD 6 ch 25 min image | 12.0 | 12.0 | 0.988 | 0.909–1.015 |
| first 128 KiB, DST stereo, 1 thread | 2485.7 | 2502.2 | 1.001 | 0.987–1.015 |
| first 128 KiB, DST stereo, all threads | 2068.1 | 2067.7 | 1.002 | 0.969–1.020 |
| first 128 KiB, plain DSD stereo, 1 thread | 20.4 | 20.4 | 0.995 | 0.980–1.031 |

Every median is within 1.2 % of 1.000 and inside its round-to-round range. Opening the DST image takes about 12 µs, so its range (0.791–1.270) is wide; the median is 1.002. No read or decode path changed since 1.4.0. The open path did: the TOC recovery (#546) reads a master TOC copy or an area's TOC-2 only when the first is unusable, so these intact images do the same reads as before, and the TOC's text walk counts its text structures (#538).

**The text rewrite (new in 1.5.0, so no comparison):** a timing program outside the repository, built with the `dist` profile against the same `8ca4b95`, run under the same lock at 12:06 UTC (under a minute in all), a fresh copy per image, 21 iterations per image, medians (minimum–maximum). Each iteration opens the image (`Disc::open` on a `BufReader<File>`), plans two edits (the album title and track 1's title of the stereo area), applies the plan to a new copy in the same directory, deletes that copy, then applies the same plan in place to a private copy of the image (with its undo record) and restores it with `rewrite::restore_from_undo`. All files are on NVMe, on a file system where copying shares extents (btrfs): `apply_to_copy` copies the image with the standard library's `fs::copy`, which shares the extents there, so its time hardly depends on the image's size; on a file system without that, it adds a full copy of the image. Every apply and restore syncs the files it writes, so most of these times are syncs.

| Image | size | sectors written | open (ms) | plan (ms) | `apply_to_copy` (ms) | `apply_in_place` (ms) | `restore_from_undo` (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|
| `full-text.iso` | 1.2 MB | 5 | 0.03 | 0.14 | 10.8 (10.6–15.5) | 15.7 (15.2–16.2) | 5.3 |
| `dst-20min-2ch.iso` | 390.2 MB | 5 | 0.03 | 0.16 | 13.1 (13.0–13.4) | 15.9 (15.6–16.3) | 5.4 |
| `plain-dsd-78min-2ch.iso` | 3.31 GB | 5 | 0.03 | 0.14 | 13.4 (13.2–13.8) | 15.9 (15.5–16.4) | 5.5 |

**Not measured:** the C ABI, the DSF/DSDIFF writers, seek-index and speculative reads, `x86-64-v3` builds, cold-cache runs, images that need TOC recovery (damaged copies), text rewrites with more edits or on raw 2054-byte images, and the rewrite on file systems without shared extents.

## 1.4.0

1.4.0 against 1.3.4: a 7-round ABBA of `bench decode --sink null` (the area read track by track through `read_track_audio`/`continue_track_audio`) on the Zen 3 benchmark host (Ryzen 9 5950X), 2026-12-20 13:41–13:58 UTC. A is v1.3.4, B is the 1.4.0 release tree. Both are generic x86-64 static `dist` builds, run under the exclusive benchmark lock with a fresh binary copy per run. Each case first checked that A's and B's `--sink hash` output was identical.

**The host was not quiet.** The lock let the run start when the 1-minute load average fell to 3.93, but the 5- and 15-minute averages were still 13.89 and 25.51, and the 1-minute average was 15.71 at the end (14.87 and 20.66 for 5 and 15 minutes). Every A and B wall time is between 20 % longer and twice as long as in #525's quiet run below. The ranges are wide, so read the medians with them.

| Case | A wall (s) | B wall (s) | B/A wall, median of 7 rounds | range | B/A CPU, median | same output |
|---|---:|---:|---:|---:|---:|:---:|
| DST stereo 20 min, 1 thread | 19.826 | 19.756 | 1.001 | 0.987–1.008 | 1.001 | yes |
| DST stereo 50 min (stress), all threads | 6.914 | 6.331 | 0.992 | 0.722–1.042 | 1.004 | yes |
| DST 6 ch 10 min (stress), 1 thread | 35.009 | 35.450 | 0.997 | 0.984–1.037 | 0.997 | yes |
| DST 6 ch 10 min (stress), all threads | 2.720 | 2.643 | 0.996 | 0.948–1.011 | 1.003 | yes |
| plain DSD stereo 78 min, 1 thread | 0.356 | 0.353 | 1.001 | 0.965–1.016 | 0.999 | yes |
| plain DSD 6 ch 25 min, 1 thread | 0.407 | 0.434 | 1.049 | 0.933–1.083 | 1.052 | yes |

Every median sits inside its round-to-round range. The one outlier is plain DSD 6 ch at 1.049, a run of about 0.4 s whose range is 0.933–1.083. Plain-DSD reads changed in 1.4.0 only by #525, and #525's quiet run below measured that case at 0.994.

#525 is the only change on the read path since 1.3.4: a read checks the caller's cancel flag instead of the disc's own, with the same relaxed `Arc<AtomicBool>` load per read of at most 32 sectors. The other changes are tests, documentation and refactors of the seek search (`locate`) that don't change behaviour. #525 was timed before merge with the same method, on a quiet host (1-minute load 2.94 at the start, 12.82 at the end, the end figure including its own all-thread cases), 2026-12-19 22:47–23:01 UTC, `main` at `e0fa7e7` (A) against `main` plus #525 (B):

| Case | A wall (s) | B wall (s) | B/A wall, median of 7 rounds | range | B/A CPU, median | same output |
|---|---:|---:|---:|---:|---:|:---:|
| DST stereo 20 min, 1 thread | 15.609 | 15.571 | 1.001 | 0.989–1.002 | 1.001 | yes |
| DST stereo 50 min (stress), all threads | 3.373 | 3.369 | 1.000 | 0.999–1.006 | 1.002 | yes |
| DST 6 ch 10 min (stress), 1 thread | 29.082 | 29.119 | 1.001 | 0.997–1.018 | 1.001 | yes |
| DST 6 ch 10 min (stress), all threads | 2.249 | 2.246 | 0.999 | 0.990–1.004 | 1.000 | yes |
| plain DSD stereo 78 min, 1 thread | 0.263 | 0.260 | 0.987 | 0.962–1.019 | 0.987 | yes |
| plain DSD 6 ch 25 min, 1 thread | 0.234 | 0.232 | 0.994 | 0.969–1.018 | 0.994 | yes |

**Not measured:** a 1.3.4 → 1.4.0 run on a quiet host (it will be re-queued and added here if it differs), the C ABI, the DSF/DSDIFF writers, seek-index and speculative reads, `x86-64-v3` builds, cold-cache runs, and reads with a caller-supplied flag.

## 1.3.4

Not timed. 1.3.4 fixes #496 (#497): `AreaIndex::absorb` refuses a cursor whose damage checkpoints are of another area, image size or interval, as documented. That is a check on absorbing into a caller's seek index, not on a hot path; nothing decodes, converts or reads differently. The 1.0.0 section below stands for 1.3.4's throughput.

## 1.3.3

Not timed. 1.3.3 fixes #476 (#484): `AreaIndex::absorb` refuses a provisional cursor of another area, image size, interval or image, as documented. That is a check on absorbing into a caller's seek index, not on a hot path; nothing decodes, converts or reads differently. The 1.0.0 section below stands for 1.3.3's throughput.

## 1.3.2

Not timed. 1.3.2 fixes #461 (#462): loading a saved seek index refuses a checkpoint whose malformed count disagrees with the malformed sectors kept below it, or a first checkpoint with `a` other than 0, and the joins (`absorb`, `extend`, `extend_past_marks`, `merge`) keep the same rules. These are validity checks on loading and on operations of persisted seek indexes, not on a hot path; nothing decodes, converts or reads differently, and an index the library built loads and saves byte for byte as in 1.3.1. The 1.0.0 section below stands for 1.3.2's throughput.

## 1.3.1

Not timed. 1.3.1 fixes #458 (#459): a seek index loaded from forged bytes refuses, or does not join, checkpoints that do not continue its last one, so it never saves bytes that loading refuses. That is a validity check on operations of persisted seek indexes (`absorb`, `extend`, `extend_past_marks`, `merge`), not on a hot path; nothing decodes, converts or reads differently, and an index the library built takes the same checkpoints as in 1.3.0. The 1.0.0 section below stands for 1.3.1's throughput.

## 1.3.0

Not timed. 1.3.0 changes where reads past unreadable sectors start (#443: #447, #449, #450) and adds calls that build the seek index's state past marked sectors ahead of the reads (`AreaIndex::extend_past_marks`, `Disc::extend_seek_index_past_marks` and their C counterparts, #451). These change how many sectors a reading past a mark reads, not how fast anything decodes or converts, and #447 measured that by read count: after one eager pass, the first 75-frame range past a new mark took 2 to 3 read calls instead of 49 to 178. With no sector marked, the output is unchanged (the existing tests and the conformance corpus pass unchanged). Timings with marks set are not measured. The 1.0.0 section below stands for 1.3.0's throughput.

## 1.2.0

Not timed. 1.2.0 adds unreadable sectors (#435, #439). With no sector marked, the output is unchanged (the existing tests and the conformance corpus pass unchanged), and the added work on that path is one atomic load per sector checked (the set's "any marks" flag). A short no-marks overhead check against v1.1.1 was prepared for the Zen 2 benchmark host but not taken: the host's shared benchmark lock waited over an hour for the load to fall and the run was withdrawn. Timings with marks set, including the rescan of a range opened past a mark (#441), are not measured. The 1.0.0 section below stands for 1.2.0's throughput.

## 1.1.1

Not timed. 1.1.1 fixes two cases of provisional seeking (#434, #436; #431, #437) that read more sectors than needed. They change how many sectors a reading reads, not how fast anything decodes or converts, and their pull requests measured that exactly by read count: #434's exact-scan fallbacks went from 130 to 0 on an 8-image sweep, and a replay of sacdfs's head-then-tail sequence reads 19.64 MB in pass 2 against 25.75 MB on 1.1.0 (0.6.2: 23.54 MB). The 1.0.0 section below stands for 1.1.1's throughput.

## 1.1.0

Not measured. 1.1.0 deprecates the C library's `sb_pcm_*` functions (#398, #399): since `v1.0.2` the crates changed only in attributes (`#[deprecated]`, the header's `SB_DEPRECATED`) and documentation, so no code path that runs changed, and the 1.0.0 section below stands for 1.1.0.

## 1.0.2

Not measured. 1.0.2 changes documentation and comments only (#412): no code changed since `v1.0.1`, so the 1.0.0 section below stands for 1.0.2.

## 1.0.1

Not measured. 1.0.1 is 1.0.0's code under a new version, released to publish `scarletbook-ffi` 1.x on crates.io (#401): the crates' sources are unchanged since `v1.0.0`, so the 1.0.0 section below stands for 1.0.1.

## 1.0.0

Measured on the Zen 2 benchmark host (AMD Ryzen 9 3950X), 2026-11-23, with `compare.sh` (generic kits, statically linked, profile `dist`): 0.7.0 = `v0.7.0` and 1.0.0 = the release-prep tree (`7a5999d`, main after #396, plus version changes; the crates' sources are byte-identical to v0.7.0). Timed under the machine's shared benchmark lock. The run list is the standard one with every case at 7 rounds (a copy of `runlist.json` with `defaults.rounds` 7 and the per-case `rounds` removed, passed with `--runlist`). 238 runs, none failed.

| Path | Build | 0.7.0 wall s | 0.7.0 CPU s | 1.0.0 wall s | 1.0.0 CPU s | 1.0.0 / 0.7.0 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 2 channels | generic | 5.575 | 5.53 | 5.586 | 5.56 | 1.002 | 1.003 [0.989-1.085] |
| DST decode, one thread, 2 channels, corpus frames | generic | 18.494 | 18.40 | 18.498 | 18.40 | 1.000 | 1.000 [0.978-1.002] |
| DST decode, all threads, 2 channels | generic | 4.234 | 109.12 | 4.232 | 109.24 | 1.000 | 1.000 [0.995-1.004] |
| DST decode, one thread, 6 channels | generic | 7.627 | 7.59 | 7.590 | 7.54 | 0.995 | 0.996 [0.973-1.004] |
| DST decode, all threads, 6 channels | generic | 2.770 | 72.58 | 2.779 | 72.47 | 1.003 | 1.004 [0.992-1.025] |
| plain-DSD area to DSF, 2 channels | generic | 0.490 | 0.48 | 0.488 | 0.48 | 0.997 | 0.997 [0.991-1.017] |
| plain-DSD area to DSF, 5 channels | generic | 0.538 | 0.53 | 0.538 | 0.53 | 1.001 | 1.001 [0.991-1.009] |
| DST area to DSF, all threads | generic | 3.560 | 112.86 | 3.566 | 112.71 | 1.002 | 1.003 [0.990-1.007] |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, one thread | generic | 3.90 / 3.82 / 3.82 ms per s | - | 3.89 / 3.82 / 3.82 ms per s | - | 1.000 | - |
| open to parsed TOC, page cache | generic | 14.9 µs | - | 14.7 µs | - | 0.987 | -, within spread |
| open to parsed TOC, evicted | generic | 214.7 µs | - | 216.8 µs | - | 1.010 | -, within spread |
| first 128 KiB, 2 channels, plain DSD, page cache | generic | 24.9 µs | - | 24.7 µs | - | 0.994 | - |
| first 128 KiB, 2 channels, plain DSD, evicted | generic | 269.2 µs | - | 275.0 µs | - | 1.021 | -, within spread |
| first 128 KiB, 2 channels, DST, one thread, page cache | generic | 3696.2 µs | - | 3695.5 µs | - | 1.000 | - |
| first 128 KiB, 2 channels, DST, one thread, evicted | generic | 4091.9 µs | - | 4091.7 µs | - | 1.000 | - |
| first 128 KiB, 2 channels, DST, all threads, page cache | generic | 2201.3 µs | - | 2215.6 µs | - | 1.007 | - |
| first 128 KiB, 2 channels, DST, all threads, evicted | generic | 4214.5 µs | - | 4298.4 µs | - | 1.020 | -, within spread |

Medians of 7 rounds, alternating builds, a fresh copy of each program and image per round, images in the page cache unless evicted, output to `/dev/null`. The DSD-to-PCM cells are at 1 / 8 / 256 frames per call. `open` and `first` cells are the program's own median in microseconds; the per-round column is computed from process wall times, so it is left out for them. Spread between rounds above 5 %, so read as a range: DST decode one thread 2 channels 5.551 to 6.195 s (1.0.0, one slow round); the corpus-frames case 18.483 to 19.496 s (0.7.0); open, page cache 13.5 to 16.8 µs (0.7.0) and 13.8 to 18.2 µs (1.0.0); open, evicted 205.8 to 255.8 µs and 204.8 to 228.1 µs; first 128 KiB plain DSD, evicted 252.4 to 285.3 µs and 253.2 to 278.2 µs; first 128 KiB DST all threads, evicted 3853.9 to 4487.5 µs and 3879.4 to 4805.7 µs.

**No change, as expected for the same code.** Every whole-area median of per-round ratios is between 0.996 and 1.004 with 2 to 4 of 7 rounds faster; one-thread 2-channel DST has one slow 1.0.0 round (1.085), and its median is 1.003. The all-thread rows are slower in absolute seconds than in the 0.7.0 section (2 channels 4.23 s against 3.56 s there) for both versions alike: the machine's conditions differ between the two days, so compare within one table only.

**Consumer figures:** none new; 1.0.0 is 0.7.0's code, so the 0.7.0 section's Intel figures (#383) stand.

**Not measured for 1.0.0:** the x86-64-v3 build (built, not timed); `znver5` and AVX-512 builds, Zen 5; Intel; real output files; the first 128 KiB of 5 or 6 channels or without a seek index; cold runs of whole areas; the C interface; `bench realtime`; `--lanes`.

## 0.7.0

Measured on the Zen 2 benchmark host (AMD Ryzen 9 3950X), 2026-11-23, with `compare.sh` (generic kits, statically linked, profile `dist`): 0.6.2 = `v0.6.2` and 0.7.0 = the release-prep tree (`446994c`, main after #392, plus version changes). Timed under the machine's shared benchmark lock. The run list is the standard one with every case at 7 rounds (a copy of `runlist.json` with `defaults.rounds` 7 and the per-case `rounds` removed, passed with `--runlist`). 238 runs, none failed.

| Path | Build | 0.6.2 wall s | 0.6.2 CPU s | 0.7.0 wall s | 0.7.0 CPU s | 0.7.0 / 0.6.2 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 2 channels | generic | 5.562 | 5.52 | 5.574 | 5.53 | 1.002 | 1.003 [0.997-1.007] |
| DST decode, one thread, 2 channels, corpus frames | generic | 18.536 | 18.43 | 18.498 | 18.40 | 0.998 | 0.998 [0.994-1.006] |
| DST decode, all threads, 2 channels | generic | 3.587 | 112.90 | 3.562 | 111.76 | 0.993 | 0.992 [0.986-0.996] |
| DST decode, one thread, 6 channels | generic | 6.997 | 6.96 | 7.104 | 7.06 | 1.015 | 1.009 [0.992-1.021], unresolved |
| DST decode, all threads, 6 channels | generic | 2.340 | 73.73 | 2.350 | 73.87 | 1.004 | 1.004 [0.997-1.009] |
| plain-DSD area to DSF, 2 channels | generic | 0.456 | 0.45 | 0.455 | 0.45 | 0.997 | 0.999 [0.973-1.008] |
| plain-DSD area to DSF, 5 channels | generic | 0.506 | 0.50 | 0.506 | 0.49 | 1.000 | 0.999 [0.989-1.007] |
| DST area to DSF, all threads | generic | 3.591 | 113.74 | 3.555 | 112.61 | 0.990 | 0.989 [0.985-0.995] |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, one thread | generic | 3.90 / 3.82 / 3.81 ms per s | - | 3.90 / 3.81 / 3.81 ms per s | - | 0.997 | - |
| open to parsed TOC, page cache | generic | 14.6 µs | - | 14.0 µs | - | 0.960 | -, within spread |
| open to parsed TOC, evicted | generic | 224.4 µs | - | 231.3 µs | - | 1.031 | -, within spread |
| first 128 KiB, 2 channels, plain DSD, page cache | generic | 25.1 µs | - | 24.7 µs | - | 0.985 | -, within spread |
| first 128 KiB, 2 channels, plain DSD, evicted | generic | 273.5 µs | - | 269.9 µs | - | 0.987 | -, within spread |
| first 128 KiB, 2 channels, DST, one thread, page cache | generic | 3674.2 µs | - | 3702.2 µs | - | 1.008 | - |
| first 128 KiB, 2 channels, DST, one thread, evicted | generic | 4130.4 µs | - | 4119.2 µs | - | 0.997 | -, within spread |
| first 128 KiB, 2 channels, DST, all threads, page cache | generic | 2221.5 µs | - | 2210.1 µs | - | 0.995 | - |
| first 128 KiB, 2 channels, DST, all threads, evicted | generic | 4593.6 µs | - | 4364.4 µs | - | 0.950 | -, within spread |

Medians of 7 rounds, alternating builds, a fresh copy of each program and image per round, images in the page cache unless evicted, output to `/dev/null`. The DSD-to-PCM cells are at 1 / 8 / 256 frames per call. `open` and `first` cells are the program's own median in microseconds; the per-round column is computed from process wall times, so it is left out for them. Spread between rounds above 5 %, so read as a range: open, page cache 13.7 to 16.4 µs (0.6.2) and 13.7 to 17.0 µs (0.7.0); open, evicted 213.2 to 236.3 µs and 207.3 to 257.7 µs; first 128 KiB plain DSD, page cache 24.2 to 25.4 µs (0.7.0); first 128 KiB plain DSD, evicted 264.3 to 278.8 µs and 262.4 to 299.3 µs; first 128 KiB DST one thread, evicted 4055.9 to 4283.5 µs and 4044.2 to 4329.3 µs; first 128 KiB DST all threads, evicted 3890.4 to 4871.3 µs and 4109.0 to 4472.7 µs.

**What changed on measured paths:** #392 (a new decoder's tables written once) and #390 (partial DSF rows, which the run list doesn't exercise; it reads whole areas). #388 changes only where a DSF chain's files split, which the run list doesn't time. No row moves beyond about 2 % or beyond its spread: all-thread stereo DST decoding (0.992) and DST to DSF (0.989) are about 1 % faster in all 7 rounds; one-thread 6-channel DST is 1.009 [0.992-1.021] with 2 of 7 rounds faster, unresolved (#259); `first` DST one thread in the page cache is 1.008, within the noise of the other `first` rows.

**Consumer figures, Intel (#383, not this host):** on an Intel Core i9-13900H (Raptor Lake), one thread on one pinned core, a real disc's 6-channel DST frames, 7 rotated rounds, measured by sacdfs against `446994c`: single-frame `DstDecoder::decode` 22.92 s (0.5.9), 24.53 s (0.6.2), 24.53 s (0.7.0), so still about 7 % slower than 0.5.9 on a P-core (median of per-round ratios 1.071); grouped `decode_many` 17.19, 17.60, 17.65 s (1.027). E-core: single 41.42, 40.95, 40.98 s (0.989); grouped 33.92, 33.51, 33.47 s (0.986), at parity. pysacd, real 5.1 DST disc to DSF through the C ABI on the same CPU's P-cores, 0.6.2 against 0.5.9: 1.8 % slower with one thread, 0.9 % with five. Tracked in #383.

**Not measured for 0.7.0:** the x86-64-v3 build (built, not timed); `znver5` and AVX-512 builds, Zen 5; real output files, including DSF chains; the first 128 KiB of 5 or 6 channels or without a seek index; cold runs of the whole-area cases; the C interface; `bench realtime`; `--lanes`.

## 0.6.2

Two measurements, neither with `compare.sh`; both on the Zen 2 benchmark host (AMD Ryzen 9 3950X), one thread, in 7 rounds under the exclusive benchmark lock, each round running both programs in the opposite order on even rounds, with a fresh copy of each program.

**Single DST frames (#378, #379), 2026-11-20.** A harness that calls `DstDecoder::decode` frame by frame over all of an area's DST frames with one reused decoder, built against `main` at 97733cc (0.6.1's decoder) and against the fix (`1e76a03`, the code of this release), profile `release`. The default-lanes rows use `bench decode --threads 1`. Images: the generated `dst-stress-6ch-10m` and `dst-20min-2ch`, and for 1 and 5 channels the corpus images `dst-features-1ch` and `dst-features-5ch` decoded 3000 and 1500 times.

| Path | 0.6.1 s | 0.6.2 s | Median of per-round ratios [range] |
|---|---|---|---|
| single frames, 1 channel | 23.51 | 23.55 | 1.002 [1.000-1.004] |
| single frames, 2 channels | 25.05 | 24.98 | 0.998 [0.992-1.006] |
| single frames, 5 channels | 34.20 | 32.67 | 0.956 [0.949-0.962] |
| single frames, 6 channels | 42.60 | 40.82 | 0.956 [0.950-0.983] |
| single frames, 6 channels, i686 pentium4 | 65.89 | 66.28 | 1.005 [0.994-1.022] |
| default lanes (2 frames), 6 channels | 34.75 | 34.56 | 0.994 [0.982-1.005] |
| default lanes (2 frames), 2 channels | 18.55 | 18.57 | 1.001 [0.993-1.006] |

The bisection that found the cause (#330's Q table) is on #378: single 6-channel frames went from 41.08 s in 0.5.6 to 42.67 s in 0.6.0 on these frames.

**DSD to PCM on i686 (#374, #377), 2026-11-18.** `scarletbook-pcm`'s `throughput` example (best of 3 passes of 10 s per configuration), as static i686 musl binaries with `-C target-cpu=pentium4` and as the x86-64 release build. The full tables are in #374 (before: 0.6.1's code) and #377 (before: #374). Combined, for 6 channels in ms of CPU per second of audio on i686: 176.4 kHz Standard 26.85 to 25.11, Low 32.46 to 30.73, 88.2 kHz Standard 19.04 to 18.70, 352.8 kHz Standard 33.19 to 31.59, 176.4 kHz Wide unchanged. x86-64 was unchanged in both.

**Not measured:** in-order Atom cores; real-disc frames for #378 (a consumer's figure, 11 %, is on #378); Zen 5, Raptor Lake, AVX-512 and x86-64-v3 builds; the other paths of the 0.6.0 table, which this release doesn't change.

## 0.6.1

Measured on the Zen 2 benchmark host (AMD Ryzen 9 3950X), 2026-11-17, for #369 (#370). **Not with `compare.sh`:** these are `bench` programs built with `cargo build --release` (profile `release`, not `dist`), as static i686 musl binaries with `-C target-cpu=pentium4` and as the x86-64 release build. Before is `main` at the branch point of #370, which decodes as 0.6.0 does, and after is `bd4d672`, whose decoder is this release's. The command is `bench decode IMAGE --area mc|2ch --threads 1 --sink null` on the synthetic images `dst-stress-6ch-10m` and `dst-20min-2ch`. It ran in 7 rounds under the exclusive benchmark lock: each round runs both programs for each case, in the opposite order on even rounds, with a fresh copy of each program. All 56 runs succeeded. Figures are median wall times, and the last column is the median of per-round ratios.

| Path | Build | Before wall s | After wall s | After / before | Median of per-round ratios [range] |
|---|---|---|---|---|---|
| DST decode, one thread, 6 channels | i686 musl, pentium4 | 93.05 | 55.71 | 0.599 | 0.597 [0.592-0.601] |
| DST decode, one thread, 2 channels | i686 musl, pentium4 | 61.59 | 31.29 | 0.508 | 0.508 [0.506-0.510] |
| DST decode, one thread, 6 channels | x86-64 release (AVX2 decoder at run time) | 34.75 | 34.77 | 1.001 | 1.001 [0.984-1.012] |
| DST decode, one thread, 2 channels | x86-64 release (AVX2 decoder at run time) | 18.71 | 18.67 | 0.998 | 0.999 [0.995-1.007] |

**On i686, 6-channel DST takes 40 % less time and 2-channel 49 % less. On x86-64 there is no change.** An i686 build with SSE3, SSSE3 and MOVBE enabled was no faster than the pentium4 build: 6 channels 55.50 against 55.66 s, 2 channels 31.37 against 31.42 s, 2 rounds. On the same core, i686 still takes about 1.6 times as long as x86-64 for 6 channels.

sacdfs's black-box figures for the same change are on #369 (i9-13900H, its own i686 pentium4 build, 0.6.0 against this code). 6-channel DST took 0.583 of the time on one E-core and 0.587 on two E-cores with 4 threads; 2-channel took 0.577 and 0.582. The output was byte-identical to x86-64 on 1,004 files.

**Not measured:** in-order Atom cores; more than one thread here; x86-64-v3 and the `dist` profile for this release, since the x86-64 code is unchanged; the other paths of the 0.6.0 table, also unchanged.

## 0.6.0

Measured on the Zen 2 benchmark host (AMD Ryzen 9 3950X), 2026-11-16, with `compare.sh` (generic kits, statically linked, profile `dist`): 0.5.9 = `v0.5.9` and 0.6.0 = the release-prep tree at `90f480a`. Timed under the machine's shared benchmark lock. 162 runs, none failed. Later changes in 0.6.0 (#360, #362, #363) touch the C interface's `_free` functions, documentation and a new capacity API, none of the measured paths.

| Path | Build | 0.5.9 wall s | 0.5.9 CPU s | 0.6.0 wall s | 0.6.0 CPU s | 0.6.0 / 0.5.9 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 2 channels | generic | 6.070 | 6.04 | 5.437 | 5.40 | 0.896 | 0.899 [0.890-0.958] |
| DST decode, one thread, 2 channels, corpus frames | generic | 20.056 | 19.96 | 18.543 | 18.45 | 0.925 | 0.924 [0.923-0.927] |
| DST decode, all threads, 2 channels | generic | 3.833 | 120.71 | 3.518 | 110.71 | 0.918 | 0.918 [0.910-0.927] |
| DST decode, one thread, 6 channels | generic | 7.364 | 7.32 | 7.010 | 6.96 | 0.952 | 0.949 [0.943-0.960] |
| DST decode, all threads, 6 channels | generic | 2.468 | 77.73 | 2.335 | 73.56 | 0.946 | 0.947 [0.942-0.955] |
| plain-DSD area to DSF, 2 channels | generic | 0.487 | 0.48 | 0.483 | 0.48 | 0.992 | 0.996 [0.990-0.998], unresolved |
| plain-DSD area to DSF, 5 channels | generic | 0.533 | 0.53 | 0.531 | 0.52 | 0.997 | 1.002 [0.983-1.006], unresolved |
| DST area to DSF, all threads | generic | 3.825 | 121.30 | 3.528 | 111.49 | 0.922 | 0.923 [0.917-0.926] |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, one thread | generic | 3.89 / 3.81 / 3.80 ms per s | - | 3.90 / 3.81 / 3.81 ms per s | - | 1.000 | - |
| open to parsed TOC, page cache | generic | 14.7 µs | - | 15.2 µs | - | 1.039 | -, within spread |
| open to parsed TOC, evicted | generic | 200.7 µs | - | 200.2 µs | - | 0.997 | -, within spread |
| first 128 KiB, 2 channels, plain DSD, page cache | generic | 27.9 µs | - | 28.2 µs | - | 1.013 | -, within spread |
| first 128 KiB, 2 channels, plain DSD, evicted | generic | 248.1 µs | - | 245.2 µs | - | 0.989 | -, within spread |
| first 128 KiB, 2 channels, DST, one thread, page cache | generic | 3983.7 µs | - | 3681.9 µs | - | 0.924 | - |
| first 128 KiB, 2 channels, DST, one thread, evicted | generic | 4358.2 µs | - | 4101.1 µs | - | 0.941 | - |
| first 128 KiB, 2 channels, DST, all threads, page cache | generic | 2352.6 µs | - | 2228.2 µs | - | 0.947 | - |
| first 128 KiB, 2 channels, DST, all threads, evicted | generic | 4138.1 µs | - | 4165.4 µs | - | 1.007 | -, within spread |

Medians of 5 rounds (3 for the 20-minute DST case and DSD to PCM), alternating builds, a fresh copy of each program and image per round, images in the page cache, output to `/dev/null`. The DSD-to-PCM cells are at 1 / 8 / 256 frames per call. `open` and `first` cells are the program's own median in microseconds; the per-round column is computed from process wall times, so it is left out for them. Spread between rounds above 5 %, so read as a range: open, page cache 13.6 to 19.2 µs (0.5.9) and 13.7 to 18.3 µs (0.6.0); open, evicted 192.7 to 218.1 µs and 186.3 to 223.2 µs; first 128 KiB plain DSD, page cache 27.2 to 29.1 µs and 27.0 to 30.3 µs; first 128 KiB plain DSD, evicted 247.0 to 260.0 µs (0.5.9); first 128 KiB DST all threads, evicted 3993.5 to 4247.1 µs and 4037.9 to 4465.5 µs.

**DST:** #330's Q table, 5 to 10 % less time at one and at all threads, with every round faster. #338 (one inlined copy of the symbol loops, for debug builds) is in the same figures; it was not separated.

**Plain-DSD rows:** differences under about 2 % are unresolved (#259). 2 channels 0.996 (5 of 5 rounds a little faster), 5 channels 1.002 (3 of 5 slower): no change resolved either way. The absolute seconds are lower than in the 0.5.9 section for both versions alike, so compare within this table only.

**5 channels.** The run list has no 5-channel DST case, so this is a separate run, same method, 5 rounds, 20 runs, none failed:

| Path (not in the run list) | Build | 0.5.9 wall s | 0.5.9 CPU s | 0.6.0 wall s | 0.6.0 CPU s | 0.6.0 / 0.5.9 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 5 channels, corpus frames, 3 min | generic | 7.449 | 7.40 | 7.068 | 7.02 | 0.949 | 0.945 [0.938-0.949] |
| DST decode, all threads, 5 channels, corpus frames, 10 min | generic | 1.598 | 50.17 | 1.464 | 45.83 | 0.916 | 0.917 [0.911-0.925] |

No row is slower than 0.5.9 beyond noise.

Not measured for 0.6.0: the x86-64-v3 build; AVX-512 builds (`znver5`, including 0.5.9's 5-channel slowdown there), Zen 5 and Raptor Lake; real output files; the first 128 KiB of 5 or 6 channels or without a seek index; cold runs of the whole-area cases; the C interface (see "Not measured"); `bench realtime` (the 0.5.9 section's table is the latest); `--lanes`.

## 0.5.9

Measured on the Zen 2 benchmark host (AMD Ryzen 9 3950X), 2026-11-06, with `compare.sh` (generic kits, statically linked, profile `dist`): 0.5.8 = `v0.5.8` and 0.5.9 = the release-prep tree. Timed under the machine's shared benchmark lock. 122 runs, none failed. The kit was built just before #283 merged; #283 changes only comments, Miri-only tests and CI, no timed code.

| Path | Build | 0.5.8 wall s | 0.5.8 CPU s | 0.5.9 wall s | 0.5.9 CPU s | 0.5.9 / 0.5.8 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 2 channels | generic | 6.131 | 6.09 | 6.079 | 6.05 | 0.991 | 0.992 [0.981-0.998] |
| DST decode, one thread, 2 channels, corpus frames | generic | 20.296 | 20.19 | 20.013 | 19.91 | 0.986 | 0.988 [0.984-0.988] |
| DST decode, all threads, 2 channels | generic | 4.010 | 126.66 | 3.880 | 122.07 | 0.968 | 0.965 [0.962-0.979] |
| DST decode, one thread, 6 channels | generic | 7.645 | 7.61 | 7.373 | 7.33 | 0.964 | 0.965 [0.962-0.984] |
| DST decode, all threads, 6 channels | generic | 2.593 | 81.48 | 2.483 | 78.23 | 0.958 | 0.961 [0.951-0.964] |
| plain-DSD area to DSF, 2 channels | generic | 0.553 | 0.55 | 0.557 | 0.55 | 1.006 | 1.004 [0.987-1.006], unresolved |
| plain-DSD area to DSF, 5 channels | generic | 0.611 | 0.60 | 0.600 | 0.59 | 0.982 | 0.970 [0.957-0.982], see below |
| DST area to DSF, all threads | generic | 4.041 | 128.03 | 3.900 | 123.38 | 0.965 | 0.965 [0.875-0.970] |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, one thread | generic | 4.25 / 4.16 / 4.16 ms per s | - | 3.89 / 3.82 / 3.82 ms per s | - | 0.918 | - |
| open to parsed TOC, page cache | generic | - | - | 16.9 µs | - | - | - |
| open to parsed TOC, evicted | generic | - | - | 213.3 µs | - | - | - |
| first 128 KiB, 2 channels, plain DSD, page cache | generic | - | - | 29.5 µs | - | - | - |
| first 128 KiB, 2 channels, plain DSD, evicted | generic | - | - | 244.5 µs | - | - | - |
| first 128 KiB, 2 channels, DST, one thread, page cache | generic | - | - | 4003.0 µs | - | - | - |
| first 128 KiB, 2 channels, DST, one thread, evicted | generic | - | - | 4407.9 µs | - | - | - |
| first 128 KiB, 2 channels, DST, all threads, page cache | generic | - | - | 2362.9 µs | - | - | - |
| first 128 KiB, 2 channels, DST, all threads, evicted | generic | - | - | 4335.2 µs | - | - | - |

Medians of 5 rounds (3 for the 20-minute DST case and DSD to PCM), a fresh copy of each program and image per round, images in the page cache, output to `/dev/null`. The DSD-to-PCM cells are at 1 / 8 / 256 frames per call. `open` and `first` are new in 0.5.9's kit: their cells are the program's own median in microseconds, with no 0.5.8 figure. Spread between rounds above 5 %, so read as a range: plain-DSD 2 channels 0.537 to 0.567 s (0.5.8) and 0.532 to 0.566 s (0.5.9); plain-DSD 5 channels 0.562 to 0.644 s and 0.538 to 0.624 s; DST area to DSF 4.021 to 4.455 s (0.5.8); open, page cache 14.7 to 18.7 µs; open, evicted 192.6 to 235.5 µs; first 128 KiB plain DSD, evicted 236.5 to 253.4 µs; first 128 KiB DST all threads, evicted 4159.3 to 4798.9 µs.

**Plain-DSD rows:** differences under about 2 % are unresolved (#259), so they aren't stated as "within 1 %". The 2-channel row (1.006; 3 of 5 rounds slower, 2 faster) shows no change either way. The 5-channel row is 0.982 as a ratio of medians, under that line, and 0.970 as the median of per-round ratios, with all 5 rounds below 1. That agrees with #287's own 0.970 over 7 rounds, which is why it is reported as a likely gain and not a settled figure.

No row is slower than 0.5.8 beyond noise.

**5 channels (#288).** The run list has no 5-channel DST case, so this is a separate run, same method, 5 rounds, 20 runs, none failed:

| Path (not in the run list) | Build | 0.5.8 wall s | 0.5.8 CPU s | 0.5.9 wall s | 0.5.9 CPU s | 0.5.9 / 0.5.8 | Median of per-round ratios [range] |
|---|---|---|---|---|---|---|---|
| DST decode, one thread, 5 channels, corpus frames, 3 min | generic | 8.147 | 8.11 | 7.459 | 7.41 | 0.916 | 0.915 [0.913-0.923] |
| DST decode, all threads, 5 channels, corpus frames, 10 min | generic | 1.877 | 59.01 | 1.608 | 50.41 | 0.856 | 0.856 [0.853-0.857] |

### `bench realtime` (#255), under the shared lock

Generic kit, one pinned core, background fuzzing paused, image in the page cache, a fresh program copy per run, 5 runs per image, one short lock hold per run. Median [range]. This replaces the 0.5.8 section's `bench realtime` table, which predates the lock. 0.5.8's column is from #255 (2026-11-05); 0.5.9's was taken on 2026-11-06, in separate runs, not alternating with 0.5.8.

| Figure | Need | 6ch DST stress, 10 min, 0.5.8 | 6ch, 0.5.9 | Stereo DST stress, 50 min, 0.5.8 | Stereo, 0.5.9 |
|---|---|---|---|---|---|
| Mean real-time factor | ≥ 4× | 15.46× [15.19-15.52] | 15.80× [15.55-15.85] | 47.52× [47.36-47.58] | 47.94× [46.63-48.02] |
| Slowest 1-second window | ≥ 2× | 12.36× [6.69-13.83] | 14.56× [14.50-15.01] | 38.51× [13.33-38.60] | 37.17× [24.71-39.17] |
| 99.9th percentile frame | | 2.055 ms [2.023-2.317] | 1.930 ms [1.914-1.961] | 0.639 ms [0.636-0.839] | 0.634 ms [0.631-0.657] |
| Slowest frame | ≤ 6.7 ms | 4.743 ms [2.859-5.878] | 4.166 ms [2.451-4.675] | 3.432 ms [3.292-3.450] | 3.433 ms [3.268-3.463] |
| Frames over 6.7 ms | 0 | 0 in all runs | 0 in all runs | 0 in all runs | 0 in all runs |
| Seek to first frame, median of 200 | ≤ 100 ms | 1.906 ms [1.894-1.964] | 1.859 ms [1.855-1.869] | 0.636 ms [0.635-0.638] | 0.636 ms [0.634-0.640] |
| Seek to first frame, slowest of 200 | ≤ 100 ms | 2.836 ms [2.783-2.848] | 2.734 ms [2.704-2.815] | 0.922 ms [0.920-0.945] | 0.916 ms [0.912-0.922] |

All needs are met in every run. The tails still vary between runs: treat the slowest-window and slowest-frame rows as floors to check, not as figures to compare between versions.

Not measured for 0.5.9: the x86-64-v3 build; AVX-512 builds, Zen 5 and Raptor Lake; real output files; the first 128 KiB of 5 or 6 channels or without a seek index; cold runs of the whole-area cases; the C interface (see "Not measured"); `--lanes` is not in the run list (#318 has its figures). For `bench realtime`: an i9-13900H (#255's reference host), real discs, the corpus's own 6-channel areas, cold seeks and all-thread decoding.

## 0.5.8

Measured on the Zen 2 benchmark host (3950X), 2026-11-05, with `compare.sh` (generic kits,
statically linked, profile `dist`): 0.5.7 = `v0.5.7` and 0.5.8 = the release-prep tree. No path's
code changed for speed in this release, and no row moves by more than 1 % in this run. On the
plain-DSD rows that isn't a resolved figure: differences under about 2 % are unresolved (see
"Compare within this section only"), so their ratios mean "no change resolved", not "within 1 %".

| Path | Build | 0.5.7 wall s | 0.5.7 CPU s | 0.5.8 wall s | 0.5.8 CPU s | 0.5.8 / 0.5.7 |
|---|---|---|---|---|---|---|
| DST decode, one thread, 2 channels | generic | 6.131 | 6.10 | 6.129 | 6.10 | 1.000 |
| DST decode, one thread, 2 channels, corpus frames | generic | 20.302 | 20.21 | 20.343 | 20.24 | 1.002 |
| DST decode, all threads, 2 channels | generic | 4.030 | 126.82 | 4.012 | 126.63 | 0.996 |
| DST decode, one thread, 6 channels | generic | 7.592 | 7.54 | 7.593 | 7.55 | 1.000 |
| DST decode, all threads, 6 channels | generic | 2.582 | 81.26 | 2.584 | 81.41 | 1.001 |
| plain-DSD area to DSF, 2 channels | generic | 0.555 | 0.55 | 0.555 | 0.55 | 1.001 |
| plain-DSD area to DSF, 5 channels | generic | 0.614 | 0.61 | 0.618 | 0.61 | 1.007 |
| DST area to DSF, all threads | generic | 4.025 | 127.45 | 4.037 | 128.04 | 1.003 |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, one thread | generic | 4.23 / 4.12 / 4.12 ms per s | - | 4.25 / 4.15 / 4.14 ms per s | - | 1.007 |

Medians of 5 rounds (3 for the 20-minute DST case and DSD to PCM; 82 runs), a fresh copy of each
program and image per round, images in the page cache, output to `/dev/null`. The DSD-to-PCM cells
are at 1 / 8 / 256 frames per call.

**Compare within this section only.** The plain-DSD rows read 0.555 s and 0.614 s for 0.5.7 here,
against 0.483 s and 0.540 s for the same library in the 0.5.7 section. The DST rows agree within 1 %.
Byte-identical fresh copies of an image differ by that much (#259). Free-memory state changes these
seconds: `run.py` on the same library gave rounds like this table's in one run (9 of 10 at 0.540 s or
above, at 36 GB free under 2 MiB and 9 GB above), medians of 0.517 to 0.533 s in three others, and some
rounds near 0.48 s in two of those, never as a median (`README.md`, "Fresh copies"). That makes it a
candidate: nothing recorded the memory state during this run, the state doesn't yet predict a table's median,
and other users' runs, which the shared lock did not yet exclude, can't be tested after the fact.

Within a round both builds read the same copy, and the per-round ratios stayed within 0.7 % in this run.
That isn't a general bound: over 20 later stereo rounds they stayed within 1.8 %, except one 1.042 after
reclaim started. So this table's comparison holds for differences above about 2 % on the plain-DSD rows;
smaller ones are unresolved.

### `bench realtime` (#255, new)

One thread, under the host's exclusive lock, pinned with `taskset -c 2`, 5 runs of a fresh copy;
median [range]:

| Figure | 6ch DST stress, 10 min | Stereo DST stress, 50 min |
|---|---|---|
| Mean real-time factor | 15.20× [15.08-15.39] | 47.42× [47.04-47.64] |
| Slowest 1-second window | 12.74× [9.96-14.03] | 19.24× [12.77-33.58] |
| 99.9th percentile frame | 2.118 ms [1.974-2.529] | 0.700 ms [0.634-0.790] |
| Slowest frame | 4.651 ms [3.127-4.752] | 3.273 ms [3.266-3.433] |
| Frames over 6.7 ms | 0 in all runs | 0 in all runs |
| Seek to first frame, median of 200 | 1.940 ms [1.927-1.961] | 0.639 ms [0.637-0.645] |
| Seek to first frame, slowest of 200 | 2.718 ms [2.687-2.790] | 0.928 ms [0.927-3.459] |

The slowest-window row varies widely between runs: treat it as a floor to check, not a figure to
compare between versions.

Not measured for 0.5.8: the x86-64-v3 build; TOC open, first 128 KiB, cold runs and the C interface
(see "Not measured"); for `bench realtime`, an i9-13900H (#255's reference host), real discs, cold
seeks and all-thread decoding.

## 0.5.7

Measured on the Zen 2 benchmark host (3950X), 2026-11-02, with `compare.sh` (generic kits,
statically linked, profile `dist`): the **generic** build of each version, medians of alternating
runs (5 rounds; 3 for `dst-decode-2ch-t1-corpus` and `callpattern`), a fresh copy of each program
per run, images in the page cache. The library revisions are 0.5.6 = `v0.5.6` (`61aecd0`) and
0.5.7 = `da90c24` (its library and `bench` sources are those of the release commit). A third kit,
**0.5.6 with 0.5.7's `bench`** (the v0.5.6 tree with `crates/scarletbook-bench` of `da90c24`), ran
in the same rounds to separate the tool change below from the library change. Ratios are the
medians of the per-round ratios of wall times.

| Path | Run-list case | 0.5.6 | 0.5.6, new `bench` | 0.5.7 | 0.5.7 / 0.5.6 | tool¹ | library¹ |
|---|---|---|---|---|---|---|---|
| plain-DSD stereo area (78 min) to DSF, one thread | `dsf-plain-2ch` | 0.704 s | 0.600 s | 0.483 s | 0.693 | 0.857 | 0.805 |
| plain-DSD 5-channel area (30 min) to DSF, one thread | `dsf-plain-5ch` | 0.977 s | 0.894 s | 0.540 s | 0.553 | 0.913 | 0.605 |
| plain-DSD 6-channel area (25 min) to DSF, one thread | (not in the run list)² | 0.712 s | 0.624 s | 0.510 s | 0.719 | 0.874 | 0.816 |
| DST decode, stereo (20 min, corpus frames), one thread | `dst-decode-2ch-t1-corpus` | 20.62 s | 20.62 s | 20.18 s | 0.979 | 1.001 | 0.979 |
| DST decode, stereo (5 min, stress frames), one thread | `dst-decode-2ch-t1` | 6.23 s | 6.21 s | 6.10 s | 0.981 | 0.996 | 0.985 |
| DST decode, 6 channels (2 min, stress frames), one thread | `dst-decode-6ch-t1` | 7.68 s | 7.66 s | 7.62 s | 0.994 | 0.999 | 0.993 |
| DST decode, stereo (50 min, stress frames), all threads | `dst-decode-2ch-tall` | 3.99 s | 4.02 s | 4.03 s | 1.005 | 1.005 | 1.001 |
| DST decode, 6 channels (10 min, stress frames), all threads | `dst-decode-6ch-tall` | 2.61 s | 2.59 s | 2.59 s | 0.990 | 0.990 | 0.997 |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, 8 frames per call | `pcm-callpattern` | 4.08 ms per s | 4.12 ms per s | 4.09 ms per s | 1.002 | – | – |

¹ **The measuring tool changed between these versions.** #239 made `bench` open images with
`BufReader::new` instead of a 1 MiB `BufReader`, as consumers' code does (the 1 MiB buffer copied
every byte twice). The 0.5.7 / 0.5.6 column therefore includes a tool effect that is not a library
gain: "tool" is 0.5.6 with the new `bench` over 0.5.6, "library" is 0.5.7 over 0.5.6 with the new
`bench`. The library gains are #230 (every DSF row) and #237 (5 channels; 0.875 s to 0.637 s in
#237's own same-tool measurement), and #241 (stereo DST on one thread).
² `dsf-plain-5ch`'s command on an image written by `scarletbook-synth IMAGE --minutes 25 --area mc
--mc-channels 6 --kind dsd`, through a run-list override (`run.py --runlist`).

The stereo all-threads case was slower in every round (by 0.3-1.2 %), and by 1.3 % (median of
per-round ratios) in an earlier separate run of 0.5.6 against 0.5.7 only; the third kit puts it on
the tool change. An earlier run of the one-thread cases in a one-thread timing slot (one core
complex) gave the same ratios within 1 %.

**Correction (#248).** The seconds of the three plain-DSD rows in the first version of this
section were inflated by `run.py` (0.861 / 0.695 / 0.579 s stereo, 1.092 / 0.957 / 0.607 s 5
channels, 0.757 / 0.652 / 0.538 s 6 channels), and the 0.5.6 DSF cells did not match the 0.5.6
section. The images it timed were byte-identical files whose page-cache pages made every read of
them slower: `dd bs=8k` read the stereo image in 0.50 s against 0.41 s for a copy of it, and once
the same file was re-read into other pages it timed like the copy. `run.py` now times a fresh
copy of the image in each round (`README.md`, "Fresh copies"). The rows above are a re-run of the
same three kits with the fixed runner, on the Zen 2 benchmark host, 2026-11-02, and agree within
1.5 % with direct `bench dsf` runs. The 0.5.7 / 0.5.6 changes moved by at most 2 points; the split
between tool and library moved by up to 5 points (stereo: tool 0.805 to 0.857, library 0.834 to
0.805). The DST rows did not move (two re-run within 0.8 %), and the DSD-to-PCM row reads no
image.

Not measured for 0.5.7: the x86-64-v3 build; DST to DSF; TOC open, first 128 KiB, cold runs and
the C interface (see "Not measured").

## 0.5.6

Measured on the Zen 2 benchmark host (3950X) by the owner, 2026-11-02: the **generic** build of
each version, medians of alternating runs (5 rounds for DSF, 3 for DST and DSD to PCM; the rounds
of each cell within 1 % of each other), images in the page cache. The library revisions are
0.5.5 = `3eb96dc` (the merge of #212: the library is identical to v0.5.5, and it is the first
revision with `bench dsf`) and 0.5.6 = `6765ff2`. The images are those of the run list, written by
`scarletbook-synth`; each is byte-identical to the run list's recipe (checked with `cmp`).

| Path | Run-list case | Command | 0.5.5 | 0.5.6 | 0.5.6 / 0.5.5 |
|---|---|---|---|---|---|
| plain-DSD stereo area (78 min) to DSF | `dsf-plain-2ch` | `bench dsf IMAGE --area 2ch --threads 1 --out /dev/null` | 2.61 s | 0.70 s | 0.27 |
| plain-DSD 5-channel area (30 min) to DSF | `dsf-plain-5ch` | `bench dsf IMAGE --area mc --threads 1 --out /dev/null` | 2.45 s | 0.97 s | 0.40 |
| DST decode, stereo (50 min, stress frames), all threads | `dst-decode-2ch-tall` | `bench decode IMAGE --area 2ch --threads 32 --sink null` | 4.05 s | 3.98 s | 0.98 |
| DST decode, 6 channels (10 min, stress frames), all threads | `dst-decode-6ch-tall` | `bench decode IMAGE --area mc --threads 32 --sink null` | 2.84 s | 2.75 s | 0.97 |
| DST decode, stereo (20 min, corpus frames), one thread | `dst-decode-2ch-t1-corpus` | `bench decode IMAGE --area 2ch --threads 1 --sink null` | 20.26 s | 20.83 s | 1.03 |
| DSD to PCM, stereo DSD64 to 176.4 kHz 24-bit, 8 frames per call | `pcm-callpattern` | `callpattern 60 7 8` | 5.09 ms per s | 4.08 ms per s | 0.80 |

Times are wall clock; DSD to PCM is CPU milliseconds per second of audio. `--threads 32` is
`--threads 0` on this machine. The one-thread stereo DST figure is 3 % slower in 0.5.6, a
regression tracked on #203.

Not measured for 0.5.6: the x86-64-v3 build; DST decode on one thread for the stress images
and for 6 channels; DST to DSF; TOC open, first 128 KiB, cold runs and the C interface (see
"Not measured").
