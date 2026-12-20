<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Benchmark kit and run list

This directory defines what a consumer's machine runs to time scarletbook without access to
anything else (issue #224, #226): a **kit** of statically linked programs, a **run list**
(`runlist.json`) of the cases, and a reference **runner** (`run.py`). The results come back
as JSON lines, one per timed run. The figures are black-box: wall and CPU time of a process,
measured from outside it.

## The kit

Every release publishes two archives, built by `.github/workflows/benchkit.yml`:

| Asset | Build | Runs on |
|---|---|---|
| `scarletbook-benchkit-<version>-x86_64-linux.tar.gz` | generic x86-64 | any x86_64 Linux |
| `scarletbook-benchkit-<version>-x86_64-linux-v3.tar.gz` | `-C target-cpu=x86-64-v3` | x86-64-v3 CPUs only (AVX2, BMI1/2, FMA, MOVBE, ...) |

Each has a `.sha256` checksum and the release's build provenance attestation; verify both before
extracting (see "The sandboxed-runner contract", step 0). Match the names **exactly**: a prefix
or glob of the generic name also matches the `-v3` one, which stops with SIGILL on older CPUs.
The names share no prefix with the `bench-<version>-...` benchmark program assets of the same
release (named as sacd-spec's benchmark interface requires) or the
`scarletbook-ffi-<version>-...` C library archives. Every push to main uploads the same two
archives as workflow artifacts, `benchkit-x86_64-linux[-v3]-<commit>`, with archives named
`scarletbook-benchkit-<version>-<commit>-x86_64-linux[-v3].tar.gz` (the short commit after the
last released version), so they cannot be taken for release kits. They carry no attestation; use
them for development only.

An archive holds one directory:

| File | What it is |
|---|---|
| `bench` | the benchmark program (`bench --version`, `bench decode`, `bench dsf`, `bench realtime`, `bench open`, `bench first`; see `crates/scarletbook-bench`) |
| `scarletbook-synth` | writes the synthetic images of the run list |
| `callpattern` | the scarletbook-pcm `callpattern` example: DSD64 stereo to 176.4 kHz 24-bit, generated input |
| `runlist.json` | the cases (below) |
| `corpus/` | the two corpus images `scarletbook-synth` takes DST frames from (CC0, `corpus/LICENSE`) |
| `run.py` | the reference runner (below) |
| `evict.py` | evicts an image from the page cache for the cold cases, and checks that it left (below) |
| `table.py` | prints the Markdown table of `RESULTS.md` from the runner's output |
| `README.txt`, `README.md`, `LICENSE-*` | version, commit and build; this file; the licences |

The programs are statically linked against glibc (`x86_64-unknown-linux-gnu` with `-C
target-feature=+crt-static`, `profile dist`): they need no shared library, no network and no
privileges, and run on any x86_64 Linux kernel 3.2 or later. They are not musl builds: on the
Zen 2 benchmark host (Ryzen 9 3950X), musl builds of `bench` took 11 % longer than glibc ones,
from musl's allocator (all-thread DST decoding: 4.46 s against 4.02 s) and memcpy (plain DSD to
DSF: 2.03 s against 1.81 s), while the static glibc build timed the same as the dynamic one
(4.02 s and 1.81 s). Both builds pick the same run-time paths as any other build of their level:
the generic one also runs the AVX2 DST decoder and PCM kernels on CPUs that have them.

## The run list

`runlist.json` (`format_version` 1) has:

- `builds`: the build ids (`generic`, `v3`), their archive names, and the `/proc/cpuinfo`
  flags a build needs. A runner skips a build whose flags the CPU lacks and says so.
- `images`: each image's `scarletbook-synth` arguments after the output path. The images are
  deterministic (DST frames from the generated stress set, or from the corpus images in the
  kit), so any kit writes the same bytes; `approx_bytes` is for disk planning (about 8.6 GB in all).
- `defaults` and `cases`. Each case has an `id`, the `path` of #224 it measures, an `image`
  (or `null`), a `command` with placeholders, and, unless the default applies:
  - `rounds` (default 5): timed runs per build;
  - `alternation` (default `abba`): in each round every build runs once, in list order on even
    rounds and reversed on odd ones, so drift over time falls on both builds alike;
  - `cache` (default `warm`): the image is read once before the case, so it is in the page
    cache; `cold` is not used yet (the cold cases below evict inside the run);
  - `warmup_runs` (default 1): untimed runs per build before the rounds;
  - `stdout` (default `discard`): `keep` sends the program's stdout back (callpattern prints
    its own CPU time per second of audio, per call size, and an output checksum);
  - `frames`: the area's frames, for frames per second;
  - `figure`: the `name<TAB>value` line of the program's stdout that is the case's result, for
    cases timed inside the process; `table.py` shows it instead of wall and CPU time.
- `missing`: the #224 paths the kit cannot time yet, and why.

Placeholders: `{kit}` the unpacked directory of the build being timed, `{image}` the case's
image file, `{scratch}` a writable directory, `{evict}` the eviction helper beside the runner. Threads `0` mean one per logical CPU.

| Case | #224 path | Image |
|---|---|---|
| `dst-decode-2ch-t1` | DST decode, one thread, 2 ch | 5 min 2 ch DST |
| `dst-decode-2ch-t1-corpus` | DST decode, one thread, 2 ch, corpus frames | 20 min 2 ch DST (frames of the corpus images in the kit) |
| `dst-decode-2ch-tall` | DST decode, all threads, 2 ch | 50 min 2 ch DST |
| `dst-decode-6ch-t1` | DST decode, one thread, 6 ch | 2 min 6 ch DST |
| `dst-decode-6ch-tall` | DST decode, all threads, 6 ch | 10 min 6 ch DST |
| `dsf-plain-2ch` | plain-DSD area to DSF, 2 ch, one thread (to `/dev/null`) | 78 min 2 ch plain DSD |
| `dsf-plain-5ch` | plain-DSD area to DSF, 5 ch, one thread (to `/dev/null`) | 30 min 5 ch plain DSD |
| `dsf-dst-2ch-tall` | DST area to DSF, all threads (to `/dev/null`) | 50 min 2 ch DST |
| `pcm-callpattern` | DSD to PCM, one thread | none (generated in memory) |
| `open-warm`, `open-cold` | open to parsed TOC | 5 min 2 ch DST, 1-minute tracks |
| `first-plain-2ch-warm`, `-cold` | first 128 KiB, 2 ch plain DSD | 5 min 2 ch plain DSD, 1-minute tracks |
| `first-dst-2ch-t1-warm`, `-cold` | first 128 KiB, 2 ch DST, one thread | 5 min 2 ch DST, 1-minute tracks |
| `first-dst-2ch-tall-warm`, `-cold` | first 128 KiB, 2 ch DST, all threads | 5 min 2 ch DST, 1-minute tracks |

Not in the kit yet (`missing`): the first 128 KiB of 5 or 6 channels or without a seek index,
cold runs of the whole-area cases, the C interface (`bench` uses the Rust API), and DSD to PCM
from an image.

**DST lanes.** `bench decode ... --lanes K` (1 to 4) decodes `K` DST frames together on each
thread instead of the library's default for the channel count (`TrackAudioCursor::with_dst_lanes`,
#203). The output is the same, so `--sink hash` must not change. It is not in the run list: time
the commands yourself, with fresh copies, alternating (see "Fresh copies").

### Open and first 128 KiB

These last microseconds, far less than starting a process, so `bench open` and `bench first` time
them inside the process, print the median, and the case's `figure` is that median. The wall and
CPU time of such a run say nothing about them. `first` reads the middle track of the area, on a
disc already open, with a complete seek index built untimed: it is a seek, not a scan. A cursor
without an index scans the area from its start, which is a different figure.

**Cold.** With `--evict`, `bench` runs `evict.py IMAGE` before each iteration, untimed: `fsync`,
then `posix_fadvise(POSIX_FADV_DONTNEED)`. No root is needed. `bench` is `forbid(unsafe_code)` and
the Rust standard library has no such call, so the helper is Python, like the runner. The kernel
can ignore the advice, as on tmpfs, so the helper then counts the file's cached pages with
`mincore`, and fails the run if any remain: a cold figure on a cached file would look like a very
fast disc. So keep `--work` on a disk-backed filesystem, and own the image files, as the runner's
copies are. (`RWF_NOWAIT` reads are no substitute for that check: on the Zen 2 benchmark host,
Linux 7.1 on btrfs, such reads of an evicted file put about one page per read back in the cache.)

**What cold does not cover.** Only the file's data pages are evicted. The kernel's dentry, inode and
filesystem metadata caches stay warm (dropping those takes root), and a drive's own cache may
still hold the sectors just read.

## The sandboxed-runner contract

**Inputs:** one or both kit archives of one release, verified and unpacked; about 26 GB of free
disk: 8.6 GB for the images, 0.85 GB for the self-check, and the per-round copies of one case's
image (up to 5 × 3.3 GB); nothing else. **Network:** none, after the download and verification.
**Privileges:** none.

**What the runner executes**, in this order:

0. **Verify each archive before extracting it** (required). The checksum proves the bytes are
   intact; the attestation proves this repository's release workflow built them:

   ```sh
   sha256sum -c scarletbook-benchkit-<version>-x86_64-linux.tar.gz.sha256
   gh attestation verify scarletbook-benchkit-<version>-x86_64-linux.tar.gz -R dsd-toolbox/scarletbook-rs \
     --signer-workflow dsd-toolbox/scarletbook-rs/.github/workflows/release.yml \
     --source-ref refs/tags/v<version> --deny-self-hosted-runners
   ```

   and the same for the `-v3` archive. Stop if either fails. `--source-ref` accepts only a
   kit built from the tag `v<version>`, not one attested by a run on another branch or tag
   (SECURITY.md, "Release assets"). Kits up to 1.3.4 were built before the project moved to
   dsd-toolbox; verify them with `aclater/scarletbook-rs` in both `-R` and `--signer-workflow`.

1. For each image a selected case needs: `<kit>/scarletbook-synth <work>/<image id>.iso <synth
   arguments>`, with either kit (the bytes are the same). Images can be kept between versions
   while their arguments are unchanged.
2. For each case: `rounds` rounds, alternating the builds as `alternation` says. Each round
   first writes a fresh copy of the case's image (a plain read/write copy, flushed to disk) and,
   if `cache` is `warm`, reads it once; every build of that round times that copy, and the
   first round also runs each build's `warmup_runs` on it. Each run is the case's `command` with
   the placeholders filled in, started directly (no shell), from any directory, with the program
   (`command[0]`) copied to a new file first and that copy started (see "Fresh copies"). Copies
   of programs and images are deleted after the case, not between runs or rounds. A case is
   skipped for a kit that lacks its program, or whose `bench` has no such command (`run.py` reads
   the commands from `bench`'s usage message), so comparing an older version leaves those cells
   blank and fails no runs. A case no kit can run does fail the run.
3. Nothing runs in the background meanwhile; an otherwise idle machine gives the most useful
   figures.

**Outputs:** one JSON object per timed run, one per line (JSON Lines), with at least:

| Field | Value |
|---|---|
| `case` | the case id |
| `build` | `generic` or `v3` |
| `version` | the last word of `bench --version` |
| `label` | the kit's label (`--kit BUILD@LABEL=DIR`), by default its version |
| `round` | 0, 1, ... |
| `exit` | the exit code; a non-zero one fails the run (`stderr` holds its first 4000 bytes) |
| `wall_s` | wall-clock seconds from start to exit |
| `user_s`, `sys_s`, `cpu_s` | the child's user, system and total CPU seconds (`wait4` rusage) |
| `max_rss_kib` | the child's peak resident set |
| `free_kib_by_order_before`, `free_kib_by_order_after` | free memory in KiB by block size, before and after the round's image copy is written: index n is blocks of 2^n pages (`/proc/buddyinfo`, all zones; null without that file) |
| `stdout` | the program's stdout, for cases with `stdout: keep` |
| `host` | `cpu` (model name), `logical_cpus`, `usable_cpus` (affinity), `smt`, `governor`, `mem_bytes`, `page_bytes`, `kernel` |

Extra fields are welcome (for example the machine's name, the date or the storage).

## Fresh copies

On the Zen 2 benchmark host (Ryzen 9 3950X), one file of `bench` decoded a DST area 42 % slower
than byte-identical copies of it: 1.77 s of CPU against 1.24 s, with the same instruction count,
on every run, until that file's page cache was dropped (`posix_fadvise(POSIX_FADV_DONTNEED)`),
after which it ran at 1.24 s too. Eight further copies all ran at 1.23-1.25 s. The physical
pages that happen to hold a program's code can cost that much, and the cost sticks to the file
while it stays cached. A run list that started the same file for every round would carry such an
offset through all of them; a fresh copy per run makes it a rare outlier, which the median of
the rounds absorbs.

**Images too (#248).** The first 0.5.7 table timed plain-DSD-to-DSF 10-18 % slower through
`run.py` than direct runs of the same binaries, and the runner was not the cause: on the same
image file, `run.py` and a direct shell run agreed within 1 %. The two methods had read different,
byte-identical image files. One of them cost about 90 ms more system time per 3.3 GB pass in
every run (`dd bs=8k` from the page cache: 0.50 s against 0.41 s for a copy); evicting it and
reading it back left it as slow (the freed pages were taken again), but reading it back while
8 GB of other memory was held put it on other pages, and it then timed like the copy. Copies
written right after other large files were deleted were slower in the same way, for the first
round or two. Which physical pages hold an image matters for the cases that stream gigabytes
from the page cache. So the runner writes a fresh copy of the image in each round and keeps the
copies until the case ends, so that no copy takes pages another just freed; the median of the
rounds absorbs a slow first round. On that host the plain-DSD rows then agree with direct runs on
images in the fast state within 1.5 %.

**Fresh copies differ too (#259).** A fresh copy removes the stuck offset, but not the spread between
copies. On the Zen 2 benchmark host, ten byte-identical fresh copies of the 78-minute stereo image, one
0.5.7 `bench`, three runs each: 0.484 to 0.543 s (12 %), median 0.507 s, while the runs of any one copy
agree within 1.2 %.

**The time moves in the kernel.** 56 measurements of about 30 copies, with perf counters (not independent:
each copy was measured more than once). Wall time ran from 0.475 to 0.589 s:

| Counter | Range |
|---|---|
| Kernel cycles | 973-1478 M |
| Kernel cache misses | 10.3-25.2 M |
| dTLB load misses | 0.14-1.77 M |
| User cycles | 1194-1246 M |
| Kernel instructions | 322-326 M |
| User instructions | 2923-2931 M |
| Clock | 4.49-4.61 GHz |

The kernel's 505 M range at this clock is about the whole wall range, so with user cycles flat, this says
where the time goes and nothing more. The same kernel instructions take up to 52 % more cycles. The misses
rise with wall time too, which is a correlation, not a mechanism. `wait4`'s user time ran from 0.24 to
0.30 s while user cycles stayed flat, so that split is too coarse to show this.

A copy keeps its time: five copies re-timed at once and again 60 s later stayed within 3 %, so the fall
round by round follows the copy, not the time. Temperature had no visible effect: one copy read 0.58-0.60 s
from 35 to 65 °C (Tctl), before and after 40 s of load on all threads.

**Free-memory state changes these seconds. It is a candidate for the gap between tables, and doesn't yet
predict a table's median.** Two chains of 12 fresh copies, all kept, each staged and then timed. "Taken from"
is the net fall in free memory by block size while the copy was written:

| Taken from | Copies | Wall time |
|---|---|---|
| Blocks under 256 KiB | 13 | 0.50-0.59 s |
| Partly blocks of 256 KiB to 2 MiB | 2 | 0.49 s |
| Mainly blocks of 256 KiB and over | 3 | 0.475-0.48 s |
| None free, kswapd reclaiming page cache | 6 | 0.52-0.56 s |

Copies taken from the same class still differ by up to 0.09 s, and within each chain they fell as the
small blocks ran out, so this split doesn't describe the state fully.

`run.py`, `dsf-plain-2ch`, two builds, five rounds, one run per row:

| Free GB at the start (under 2 MiB / from 2 MiB) | 0.5.7 rounds | 0.5.7 median | Of 10 runs, at 0.540 s or above | Of 10 runs, at 0.49 s or below |
|---|---|---|---|---|
| 36 / 9 | 0.586, 0.588, 0.584, 0.571, 0.538 s | 0.584 s | 9 | 0 |
| 27 / 9 | 0.536, 0.535, 0.533, 0.526, 0.506 s | 0.533 s | 1 | 0 |
| under 1 / 7, page cache filled first | 0.480, 0.482, 0.531, 0.573, 0.550 s | 0.531 s | 4 | 4 |
| the same, repeated | 0.483, 0.477, 0.517, 0.534, 0.538 s | 0.517 s | 1 | 4 |

In the last two rows, 7 GB lasts about two copies, then reclaim starts. One run gave rounds like the 0.5.8
table's, and two gave some rounds like the 0.5.7 section's 0.483 s, never as a median of five. The start state
doesn't separate the medians: 0.533 s against 0.531 and 0.517 s. This is stereo only.

**Not known.** Why smaller free blocks would cost more kernel cycles: a file's physical page layout can't be
read without root. What the memory state was during the published 0.5.7 and 0.5.8 runs: nothing recorded
it, so this doesn't show it caused their gap. `run.py` now records every block size before and after each
round's copy, so later tables can test this. What leaves memory in a given state, such as builds, idle
fuzzing or other users' work, wasn't tested.

**Other users' runs stay a candidate.** The load history during the earlier runs isn't available, so it
can't be tested directly. The lock doesn't remove the spread: the 56 measurements ran under it and saw at most
0.42 CPUs of other work. Competing work has a different look: 8 busy CPUs took one copy from 0.58 to 0.62 s
and the clock from 4.6 to 4.2 GHz, and 16 took it to 0.64-0.90 s with user times of 0.31-0.44 s, above the
0.5.8 stereo rounds' 0.25-0.28 s. That argues against 16 or more busy CPUs throughout those rounds, but
not against smaller load.

So **seconds can differ between tables by more than 10 % with no change in the code.** `table.py` lists any
cell whose rounds differ by more than 5 %. Compare seconds only as ranges.

**Ratios have limits too.** The builds of a round read the same copy, and in the 0.5.8 table's run their
per-round ratios agreed within 0.7 % while those rounds spread 7 % and 18 %. That held for that run; it
isn't a general bound. Over the 20 stereo rounds above, 0.5.8 / 0.5.7 stayed within 1.8 %, except one 1.042
after reclaim started, and the median ratio of each run was 0.999 to 1.012. So judge on the median over
rounds, and treat plain-DSD differences under about 2 % as unresolved: 1.001 and 1.007 mean "no change
resolved".

**The self-check.** Before the cases, `run.py` times plain-DSD-to-DSF on a 10-minute stereo
image eight times through its own path (a fresh program copy, `wait4`) and eight times as a
plain shell command (`sh -c 'exec bench ... >/dev/null 2>&1'`), ABBA, both on one staged copy of
the image, and exits with status 1 if the median of the per-round ratios is off 1 by more than
`--selftest-tolerance` percent (default 5). That catches anything the runner adds to a timed
run, which is what a kit's figures rely on. 5 % is above the run-to-run noise of this short case
(on the Zen 2 benchmark host the rounds varied by up to 4 % and the median ratio was 0.99)
and well below the 10-18 % of #248. `--no-selftest` skips it; `--selftest-only` runs only it.

In `benchkit.yml` the self-check does not gate the build: the smoke step runs `--smoke
--no-selftest`, and a separate step with `continue-on-error: true` runs `--selftest-only` and
writes its ratio to the job summary. That workflow also runs on the release tag, and a shared
CI runner is too noisy for a 5 % check on runs of 0.1-0.3 s to fail a release. On a consumer's
machine the check stays on by default, with the strict 5 %.

**The run list is code.** It names the programs the runner starts, so a consumer uses the
`runlist.json` inside the verified kit, never one from elsewhere. `run.py` also checks it: every
command must start a program of the kit (`{kit}/NAME`, NAME of letters, digits, `_` and `-`), and
image and case ids must match `^[a-z0-9-]+$`, as they become file names; anything else is
rejected with an error before anything runs. `run.py --runlist FILE` is a developer override,
for trying a changed run list from a checkout.

## The reference runner

`run.py` implements the contract with the Python 3.8+ standard library:

```sh
tar -xzf scarletbook-benchkit-<version>-x86_64-linux.tar.gz
tar -xzf scarletbook-benchkit-<version>-x86_64-linux-v3.tar.gz
g=scarletbook-benchkit-<version>-x86_64-linux
python3 -I $g/run.py --kit generic=$g --kit v3=$g-v3 --work work > results.jsonl
```

`--case ID` (repeatable) selects cases; `--smoke` runs every case once on tiny images, which
is what `benchkit.yml` does to check each kit (with the self-check in a non-blocking step). A full run of two builds takes about 10 minutes
on a 16-core Zen 2 machine and writes about 8.6 GB of images. `--kit BUILD@LABEL=DIR` times kits
of several versions in one alternation; `python3 -I table.py results.jsonl` prints the medians
as a Markdown table.

## Published numbers

[`RESULTS.md`](RESULTS.md) holds the measured figures per release on the Zen 3 benchmark host
(Ryzen 9 5950X) from 1.4.0, and on the Zen 2 benchmark host (Ryzen 9 3950X) before it, generic
and x86-64-v3, with the method and what was not measured. `compare.sh` reproduces a section: it builds kits from two revisions and times them against each other with
this run list.
