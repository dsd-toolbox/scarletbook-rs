# Contributing

Thank you for helping. Bug reports, corpus failures, fuzzing finds and pull requests are
welcome. Security problems go through [SECURITY.md](SECURITY.md), not public issues.

## The clean-room rule

scarletbook-rs is a clean-room implementation: every behaviour comes from the
specifications and conformance corpus of
[dsd-toolbox/sacd-spec](https://github.com/dsd-toolbox/sacd-spec), and nothing else about SACD or
DST. [CLEANROOM.md](CLEANROOM.md) is the record of how it was written. A contribution that
breaks the rule cannot be accepted, however good it is, so please read this section before
you start.

By opening a pull request you confirm that, for the work in it, you followed these rules.
They summarise CLEANROOM.md ("Rules followed", "General references consulted" with the
owner's decision B, and "Patent hygiene"); if the two ever disagree, CLEANROOM.md governs.

- **SACD/DST sources.** The only SACD/DST material you consulted is `dsd-toolbox/sacd-spec`:
  its specifications, the charset tables, the conformance corpus and its README, and its
  `PROVENANCE.md`.
- **No implementations.** You did not read, search for, fetch or install the source of any
  SACD or DST implementation, including pysacd, sacd-ripper, `sacd_extract`, FFmpeg's DST
  decoder, sacd-rs, the dst-decoder crate and the Philips/ISO reference decoder. If you
  have studied such code in the past, say so in the pull request; the owner decides whether
  the contribution can be taken.
- **No code from repositories that contain one (decision B).** You opened no source file,
  of any kind, from a repository that also contains an SACD or DST implementation. FFmpeg
  is one: nothing from it may be read, not even code unrelated to SACD, nor its commit
  pages or mailing-list threads.
- **No SACD, DSD or DST search terms.** You made no search, for any purpose, with terms
  that name SACD, DSD or DST. If a search on another subject returns such a result, report
  it in the pull request without opening it.
- **No patents.** You read no patent, live or expired, and opened no patent page.
- **No copied code.** You copied no code from any other project into this repository.
  Ordinary dependencies from crates.io are fine; cargo-deny checks their licences.

General references that are neither SACD nor DST material may be used: Rust
documentation, compiler and CPU manuals, profilers, algorithm books and papers, GitHub
documentation, and general techniques of unrelated projects. Papers, articles, books and
documentation are preferred to code. **No technique may be adopted on the strength of code
alone**: every technique you adopt must also be supported by a paper, article, book or
documentation. List every source you consulted in the pull request, with its URL or
citation and the date you read it, so that it can be recorded in CLEANROOM.md. For each
technique adopted for performance, give the earliest dated non-code source you found and
read that describes it; sources published before 2006 are preferred, and a technique whose
earliest source is from 2006 or later is flagged in "Patent hygiene" for review.

If the specification is ambiguous or incomplete, do not guess and do not look at how
another reader does it. Open an issue on `dsd-toolbox/sacd-spec`, mark the affected code with
a `TODO` that names the issue, and carry on with the rest.

## Issues

Each open issue says what it is planned for, how much it matters, where it stands and who has
it (#194).

- **Milestone:** the release it is planned for, such as `1.0.1`, or `Docs` for
  documentation-only changes, or `Later`.
  Umbrella and design issues that track other work have no milestone and carry `tracking`.
- **Priority**, one of:
  - `P1`: must be in its milestone's release;
  - `P2`: planned for it, but may slip one release;
  - `P3`: nice to have.
- **Status**, where one applies:
  - `status: in progress`: claimed and being worked on;
  - `status: in review`: a pull request is open;
  - `status: fixed on main`: merged. The issue stays open until the release that contains it
    is published; the reviewer closes it after verifying the release's tag and assets;
  - `status: needs decision`: waiting on a decision by the issue's requester or the
    maintainers.
- **Model**, one of:
  - `model: opus`: hard work, such as concurrency, performance, design and bugs whose cause
    is unknown;
  - `model: sonnet`: routine work, such as well-specified features, tests, documentation and
    CI.
- Type labels (`bug`, `enhancement`, `performance`, `documentation`, ...) stay as before.

**Claiming.** Work on an issue only after claiming it, and never start on one that someone
else has claimed; ask on the issue instead.
1. Check that it carries no `status: in progress` or `status: in review` label and no
   unreleased claim in its comments.
2. Comment `Claimed by <agent> (<model>)` and add `status: in progress`.
3. If you stop without a pull request, say on the issue that you are releasing it, and
   remove the label.
4. When your pull request opens, change the label to `status: in review`. The pull request
   says `Part of #N`, never `Closes #N` or `Fixes #N`, even when it resolves the whole issue:
   GitHub would close the issue at merge, and it stays open until step 5.
5. After it merges, the label becomes `status: fixed on main`. The reviewer closes the issue
   once the release that ships it has been verified.

## Code

- `unsafe` lives only in `scarletbook-ffi`, where every unsafe operation has its own
  `SAFETY:` comment. There are two exceptions, each one `dispatch` module of a crate that
  denies `unsafe_code` elsewhere: calls to `#[target_feature]` builds of safe code after
  run-time feature detection, with no intrinsics or raw pointers, each call with its own
  `SAFETY:` comment, checked by the crate's `tests/unsafe_policy.rs`:
  - `scarletbook-pcm`'s `dispatch`, the AVX2 and FMA filter kernels (#173) and the loops
    around them: `pick`, `quantise` and `interleave` (#216, #223);
  - the core crate's `dispatch`: one `#[target_feature]` wrapper (AVX2, BMI, LZCNT and
    MOVBE) with two call sites, the DST decoder (#146) and the output path, `Layout::fill`
    and `Layout::read_at` with the DSF and DSDIFF fill beneath them (#202).

  Both are to be revisited under #199, for a safe alternative such as struct target
  features (RFC 3525) or per-CPU builds.
- Images are hostile input: bound every allocation (specification 7), check every position,
  return typed errors, and never panic across the C ABI.
- Every new source file starts with an SPDX header:
  `// SPDX-License-Identifier: MIT OR Apache-2.0` (or `#` for YAML and shell).
- Match the surrounding code's style, comments and naming.
- After changing the C ABI, regenerate the header with cbindgen 0.29.4:
  `cbindgen --config cbindgen.toml --crate scarletbook-ffi --output include/scarletbook.h`
  in `crates/scarletbook-ffi`; CI checks it is up to date. Then run
  `python3 .github/scripts/abi-check.py`: it says whether the ABI baseline needs `--write` (an
  addition) or a new ABI version (a breaking change), as
  [Changing the C ABI](docs/contributing.md#changing-the-c-abi) describes.
- Record the change in fragments, not in CHANGELOG.md or the CLEANROOM.md Log directly (see
  "Change records" below).

## Change records

Each pull request that changes library or program code (`crates/*/src/`, `Cargo.toml`,
`Cargo.lock`) adds two small files, so that pull requests never edit the same lines. Changes
to tests, the corpus, fuzz targets, documentation or CI need none, though a user-visible one
may still add them:

- `changelog.d/<name>.md`: its CHANGELOG entry (first line `Added`, `Changed`, `Deprecated`,
  `Removed`, `Fixed` or `Security`, then the list item);
- `cleanroom.d/<name>.md`: its row of the CLEANROOM.md Log, on one line.

See the READMEs in those directories for the format. CI checks both. They are folded into
CHANGELOG.md and CLEANROOM.md by `.github/scripts/fragments.py assemble VERSION DATE` in the
pull request that prepares a release. Sources consulted, tools and specification updates
still go into their sections of CLEANROOM.md directly.

## Checks

CI runs these; please run them before you push:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --no-default-features
```

If you changed `scarletbook` or `scarletbook-ffi`, also run Miri with CI's pinned nightly,
one command per crate: `cargo +nightly-2026-10-30 miri test -p scarletbook-ffi`, and for
`scarletbook` the slices of `.github/workflows/miri.yml` that cover your change. Each slice's
command is in that file; the core crate's whole test suite takes over an hour under Miri.
Never run the two crates in one command: feature unification would turn on `parallel` for
both. On pull requests that change a crate, CI runs the short slices: `scarletbook-ffi`'s
tests and a few of the core crate's. The core crate's full tests and the dispatch modules'
wrappers run on every push to `main` and nightly (`.github/workflows/miri-full.yml`). If you
changed dependencies, also run `cargo deny check`. A second version of a crate fails it
(`multiple-versions = "deny"`, #522). First try to remove the duplicate: align the
dependency requirements, or `cargo update -p <crate>` so one version satisfies both. If it
can't go yet, add `{ crate = "name@version", reason = "..." }` to `skip` in `deny.toml`, saying
which dependency pulls that version in and when it can go; drop the entry once it has. If you
changed any Markdown, run CI's
`link-check`, which checks relative links and anchors offline:
`python3 -I .github/scripts/linkcheck.py`. The minimum supported Rust version is 1.85;
[docs/stability.md](docs/stability.md#minimum-supported-rust-version) says when it can rise.

If you changed `scarletbook-ffi`, CI's `lsan` job checks it for memory leaks with
LeakSanitizer (#238): every handle and buffer the C interface hands out must be released by
its documented call, on success and on every error path. On x86-64 Linux, run the same
checks with:

```sh
RUSTFLAGS=-Zsanitizer=leak cargo +nightly test -p scarletbook-ffi --all-features \
  --target x86_64-unknown-linux-gnu --tests
cargo build -p scarletbook-ffi --release
cc -std=c99 -g -fsanitize=address,undefined -fno-sanitize-recover=all -Icrates/scarletbook-ffi/include \
  crates/scarletbook-ffi/examples/smoke.c target/release/libscarletbook_ffi.a -lpthread -ldl -lm -o smoke-asan
./smoke-asan corpus/images/dst-features-2ch-6ch.iso
```

A leak prints `SUMMARY: LeakSanitizer: ...` with the allocating stack and fails the run. The
`--target` keeps the sanitizer off build scripts and procedural macros. The C smoke test is
built with AddressSanitizer, whose leak check is on by default, and UndefinedBehaviorSanitizer
(#465); the library itself is not instrumented, so this checks the C caller and the header.
With GCC they need the `libasan` and `libubsan` packages; clang needs none.

CI's `tsan` job (#445) runs a read on a disc while its clone verifies the seek index, on
two threads, under ThreadSanitizer, through the Rust API and the C interface. TSan needs the
standard library instrumented too, or the locks it takes are invisible to it and the
allocations made under them are reported as races:

```sh
RUSTFLAGS=-Zsanitizer=thread cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu \
  -p scarletbook --test seek_verify -- --exact a_read_on_a_disc_while_its_clone_verifies
```

(`rustup component add rust-src --toolchain nightly` first; the same with
`-p scarletbook-ffi --test seek`.) A C program checked with `-fsanitize=thread` needs the
library built the same way: `cargo +nightly build -Zbuild-std --target
x86_64-unknown-linux-gnu -p scarletbook-ffi --release` with that `RUSTFLAGS`.

Two more memory checks (#238). `crates/scarletbook-ffi/tests/no_growth.rs`, part of the
tests, checks that the heap comes back to the same size after each of a run of short
open → seek → decode → close cycles. The memory soak (`.github/workflows/soak.yml`, weekly)
repeats a fuller cycle for an hour: corpus discs opened, seeked, decoded (DST and plain
DSD), converted to PCM and laid out as DSF and DSDIFF files, through the Rust API and the C
interface. It samples resident memory and the heap every minute, and passes when both
plateau after warm-up. To run it locally (on Linux, which gives the resident memory):

```sh
cargo run --release -p scarletbook-ffi --example soak -- --minutes 60 --csv soak.csv
```

It prints one row per minute and ends with `verdict: plateau` (exit 0) or `verdict: growth`
(exit 1). `--sample-secs` sets the sampling interval. Images given as arguments replace the
default corpus discs. `--leak N` leaks N bytes per cycle on purpose, to show that the verdict
catches it. The module documentation of `examples/soak.rs` explains the verdict.

Mutation testing (#465): `.github/workflows/mutants.yml` runs
[cargo-mutants](https://mutants.rs/) weekly on the core crate's seek index, demultiplexing
and DST decoder. Each mutant is one small change to the code, built and tested; one the
tests still pass ("missed") is behaviour no test checks. A missed mutant that changes real
behaviour wants a test; one that cannot change behaviour (an equivalent mutant) goes into
`exclude_re` in `.cargo/mutants.toml` with its reason. Known survivors that no pattern can
leave out alone are listed, with a count per file, function and change and their issue, in
`.cargo/mutants-known.toml`. A missed mutant not in that list, or missed more often than
listed, fails the weekly job, as does a shard that did not finish; the job is not a required
check and never runs on pull requests. The mutants are split into 32 shards of about 90; each
weekly run tests eight of them, so a full rotation takes four weeks. To run
it locally (cargo-mutants
27.1.0 and cargo-nextest; a few hours for all ~2,900 mutants on 16 threads):

```sh
cargo mutants -p scarletbook -j 4                  # all of them; report in mutants.out/
cargo mutants -p scarletbook -j 4 --shard 0/32 --sharding round-robin   # one CI shard
```

GitHub Actions are pinned by full commit SHA with the version in a comment, and checkouts
use `persist-credentials: false`; zizmor checks the workflows.

## Licence

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
under MIT OR Apache-2.0, without any additional terms or conditions.
