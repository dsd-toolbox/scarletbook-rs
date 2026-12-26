# SPDX-License-Identifier: MIT OR Apache-2.0
"""Tests of fragments.py `check`, `assemble` and `require` on a fixture in a temporary directory."""

import subprocess
import sys
import tempfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "fragments.py"

CHANGELOG = """# Changelog

Intro.

## [Unreleased]

### Added

- Old addition (#1).

### Fixed

- Old fix (#2).

## [0.1.0] - 2026-01-01

### Added

- First release.

[Unreleased]: https://example.invalid/compare/v0.1.0...HEAD
"""

CLEANROOM = """# Clean room

## Log

| Date | Stage | Notes |
|---|---|---|
| 2026-01-01 | first | done. |
"""


def run(cwd, *args):
    return subprocess.run([sys.executable, "-I", str(SCRIPT), *args], cwd=cwd, capture_output=True, text=True)


def fixture(d):
    (d / "CHANGELOG.md").write_text(CHANGELOG, encoding="utf-8")
    (d / "CLEANROOM.md").write_text(CLEANROOM, encoding="utf-8")
    (d / "changelog.d").mkdir()
    (d / "cleanroom.d").mkdir()
    (d / "changelog.d" / "README.md").write_text("ignored\n", encoding="utf-8")
    (d / "changelog.d" / "a.md").write_text("Added\n- New addition (#3).\n", encoding="utf-8")
    (d / "changelog.d" / "b.md").write_text("Changed\n- New change (#4).\n", encoding="utf-8")
    (d / "cleanroom.d" / "a.md").write_text("| 2026-02-01 | new | none. |\n", encoding="utf-8")


def main():
    failures = []
    total = 0

    def expect(cond, what):
        nonlocal total
        total += 1
        if not cond:
            failures.append(what)

    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        fixture(d)
        expect(run(d, "check").returncode == 0, "check accepts valid fragments")
        r = run(d, "assemble", "0.2.0", "2026-02-02")
        expect(r.returncode == 0, f"assemble succeeds: {r.stderr}")
        c = (d / "CHANGELOG.md").read_text(encoding="utf-8")
        expect("## [Unreleased]\n\n## [0.2.0] - 2026-02-02\n\n### Added\n\n- Old addition (#1).\n- New addition (#3).\n"
               in c, "Added keeps the old entry and appends the fragment")
        expect("### Changed\n\n- New change (#4).\n" in c, "a new section is created")
        expect(c.index("### Changed") < c.index("### Fixed") < c.index("## [0.1.0]"),
               "sections in Keep a Changelog order, before the earlier release")
        expect("- Old fix (#2)." in c, "Fixed keeps the old entry")
        r_ = (d / "CLEANROOM.md").read_text(encoding="utf-8")
        expect(r_.endswith("| 2026-01-01 | first | done. |\n| 2026-02-01 | new | none. |\n"), "the row is appended")
        expect(sorted(p.name for p in (d / "changelog.d").iterdir()) == ["README.md"], "changelog fragments removed")
        expect(not any((d / "cleanroom.d").iterdir()), "cleanroom fragments removed")

    # A release candidate's version (#555): X.Y.Z-rc.N, N from 1 with no leading zero.
    for version in ["0.2.0-rc.1", "0.2.0-rc.12"]:
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            fixture(d)
            r = run(d, "assemble", version, "2026-02-02")
            expect(r.returncode == 0, f"assemble accepts {version}: {r.stderr}")
            c = (d / "CHANGELOG.md").read_text(encoding="utf-8")
            expect(f"## [Unreleased]\n\n## [{version}] - 2026-02-02\n\n### Added\n" in c,
                   f"assemble writes the {version} heading")
    for version, date in [("0.2.0-rc", "2026-02-02"), ("0.2.0-rc.0", "2026-02-02"),
                          ("0.2.0-rc.01", "2026-02-02"), ("0.2.0-beta.1", "2026-02-02"),
                          ("0.2.0-rc.1.2", "2026-02-02"), ("0.2.0-RC.1", "2026-02-02"),
                          ("v0.2.0", "2026-02-02"), ("0.2", "2026-02-02"),
                          ("0.2.0", "2026-2-2"), ("0.2.0", "today")]:
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            fixture(d)
            r = run(d, "assemble", version, date)
            expect(r.returncode == 1, f"assemble refuses {version} {date}")
            expect((d / "CHANGELOG.md").read_text(encoding="utf-8") == CHANGELOG
                   and (d / "changelog.d" / "a.md").exists(),
                   f"assemble of {version} {date} changes nothing")

    for name, content, what in [
        ("changelog.d/x.md", "Bogus\n- x\n", "an unknown section"),
        ("changelog.d/x.md", "Added\nno list item\n", "an entry that is not a list item"),
        ("cleanroom.d/x.md", "| not a date | a | b |\n", "a row without a date"),
        ("cleanroom.d/x.md", "| 2026-01-01 | a | b |\n| 2026-01-02 | c | d |\n", "two rows in one fragment"),
    ]:
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            fixture(d)
            (d / name).write_text(content, encoding="utf-8")
            expect(run(d, "check").returncode == 1, f"check refuses {what}")

    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        fixture(d)
        (d / "CHANGELOG.md").write_text(CHANGELOG.replace("## [Unreleased]\n", "## [Unreleased]\n\nstray\n"),
                                        encoding="utf-8")
        expect(run(d, "assemble", "0.2.0", "2026-02-02").returncode == 1,
               "assemble refuses text before the first section")

    # The link references (#564). A new release adds its own and moves [Unreleased].
    U = "https://example.invalid/compare/"
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        fixture(d)
        r = run(d, "assemble", "0.2.0", "2026-02-02")
        c = (d / "CHANGELOG.md").read_text(encoding="utf-8")
        expect(r.returncode == 0 and c.endswith(f"- First release.\n\n[Unreleased]: {U}v0.2.0...HEAD\n"
                                                f"[0.2.0]: {U}v0.1.0...v0.2.0\n"),
               f"a new release adds [0.2.0] and moves [Unreleased]: {r.stderr}")

    # Candidate, next candidate, final: one section, whose link always compares from the
    # release before the first candidate (#555, #564).
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        fixture(d)
        r1 = run(d, "assemble", "0.2.0-rc.1", "2026-02-02")
        (d / "changelog.d" / "c.md").write_text("Fixed\n- Candidate fix (#5).\n", encoding="utf-8")
        (d / "cleanroom.d" / "c.md").write_text("| 2026-02-03 | fix | none. |\n", encoding="utf-8")
        r2 = run(d, "assemble", "0.2.0-rc.2", "2026-02-03")
        rc2 = (d / "CHANGELOG.md").read_text(encoding="utf-8")
        expect(r1.returncode == 0 and r2.returncode == 0, f"assemble rc.1 then rc.2: {r1.stderr}{r2.stderr}")
        expect("## [Unreleased]\n\n## [0.2.0-rc.2] - 2026-02-03\n\n### Added\n" in rc2
               and "0.2.0-rc.1" not in rc2 and rc2.count("## [0.2.0") == 1,
               "rc.2 continues rc.1's section, renamed, with no rc.1 heading or link left")
        expect("### Fixed\n\n- Old fix (#2).\n- Candidate fix (#5).\n\n## [0.1.0]" in rc2,
               "rc.2's fragment joins the candidate's Fixed block")
        expect(rc2.endswith(f"[Unreleased]: {U}v0.2.0-rc.2...HEAD\n[0.2.0-rc.2]: {U}v0.1.0...v0.2.0-rc.2\n"),
               "rc.2's link compares from the release before the candidate")
        r3 = run(d, "assemble", "0.2.0", "2026-02-04")
        final = (d / "CHANGELOG.md").read_text(encoding="utf-8")
        expect(r3.returncode == 0 and final == rc2.replace("0.2.0-rc.2", "0.2.0").replace("2026-02-03", "2026-02-04"),
               f"the final changes only the version and the date: {r3.stderr}")
        expect(final.endswith(f"[Unreleased]: {U}v0.2.0...HEAD\n[0.2.0]: {U}v0.1.0...v0.2.0\n"),
               "the final's link compares from the release before the candidate")
        expect((d / "CLEANROOM.md").read_text(encoding="utf-8").endswith(
            "| 2026-02-01 | new | none. |\n| 2026-02-03 | fix | none. |\n"), "each assembly appends its rows")

    # A candidate that is the oldest release, with prose before its blocks: the fold keeps the
    # prose, adds a missing block in its place, and stops at the link references.
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        fixture(d)
        (d / "CHANGELOG.md").write_text(
            CHANGELOG.replace("## [0.1.0] - 2026-01-01\n\n### Added\n\n- First release.\n",
                              "## [0.1.0-rc.1] - 2026-01-01\n\n**A summary.**\n\n### Removed\n\n- Gone (#0).\n")
            .replace(f"[Unreleased]: {U}v0.1.0...HEAD\n",
                     f"[Unreleased]: {U}v0.1.0-rc.1...HEAD\n[0.1.0-rc.1]: {U}v0.0.9...v0.1.0-rc.1\n"),
            encoding="utf-8")
        r = run(d, "assemble", "0.1.0", "2026-02-02")
        c = (d / "CHANGELOG.md").read_text(encoding="utf-8")
        expect(r.returncode == 0 and c.endswith(
            "## [Unreleased]\n\n## [0.1.0] - 2026-02-02\n\n**A summary.**\n\n"
            "### Added\n\n- Old addition (#1).\n- New addition (#3).\n\n"
            "### Changed\n\n- New change (#4).\n\n### Removed\n\n- Gone (#0).\n\n"
            "### Fixed\n\n- Old fix (#2).\n\n"
            f"[Unreleased]: {U}v0.1.0...HEAD\n[0.1.0]: {U}v0.0.9...v0.1.0\n"),
               f"the final of the oldest release keeps its prose and stops at the links: {r.stderr}\n{c}")

    # Refused, changing nothing: a missing or wrong [Unreleased], a VERSION that is not newer,
    # a link that is already there, and a candidate without its link.
    for desc, changelog, version in [
        ("no [Unreleased] link", CHANGELOG.replace(f"[Unreleased]: {U}v0.1.0...HEAD\n", ""), "0.2.0"),
        ("[Unreleased] not comparing to HEAD",
         CHANGELOG.replace("v0.1.0...HEAD", "v0.1.0...v0.2.0"), "0.2.0"),
        ("two [Unreleased] links", CHANGELOG + f"[Unreleased]: {U}v0.1.0...HEAD\n", "0.2.0"),
        ("[Unreleased] comparing from an older release",
         CHANGELOG.replace("v0.1.0...HEAD", "v0.0.9...HEAD"), "0.2.0"),
        ("a version already released", CHANGELOG, "0.1.0"),
        ("an older version", CHANGELOG, "0.0.9"),
        ("the candidate of a released version", CHANGELOG, "0.1.0-rc.1"),
        ("a link reference already there", CHANGELOG + f"[0.2.0]: {U}v0.1.0...v0.2.0\n", "0.2.0"),
        ("a candidate's final without the candidate's link",
         CHANGELOG.replace("## [0.1.0] - 2026-01-01", "## [0.2.0-rc.1] - 2026-01-01")
         .replace("v0.1.0...HEAD", "v0.2.0-rc.1...HEAD"), "0.2.0"),
        ("an older candidate after a newer one",
         CHANGELOG.replace("## [0.1.0] - 2026-01-01", "## [0.2.0-rc.2] - 2026-01-01")
         .replace("v0.1.0...HEAD", "v0.2.0-rc.2...HEAD\n" f"[0.2.0-rc.2]: {U}v0.1.0...v0.2.0-rc.2"), "0.2.0-rc.1"),
    ]:
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            fixture(d)
            (d / "CHANGELOG.md").write_text(changelog, encoding="utf-8")
            r = run(d, "assemble", version, "2026-02-02")
            expect(r.returncode == 1 and (d / "CHANGELOG.md").read_text(encoding="utf-8") == changelog
                   and (d / "changelog.d" / "a.md").exists()
                   and (d / "CLEANROOM.md").read_text(encoding="utf-8") == CLEANROOM,
                   f"assemble {version} refuses {desc}, changing nothing: {r.stderr.strip()}")

    # `require`: a release with no fragments to fold in passes only with both marks (#403).
    def repo(d):
        def git(*a):
            subprocess.run(["git", *a], cwd=d, check=True, capture_output=True)
        git("init", "-q", "-b", "main")
        git("config", "user.email", "t@example.invalid")
        git("config", "user.name", "t")
        (d / "Cargo.toml").write_text('[workspace.package]\nversion = "1.0.0"\n', encoding="utf-8")
        (d / "CHANGELOG.md").write_text("# Changelog\n\n## [Unreleased]\n\n## [1.0.0] - 2026-01-01\n", encoding="utf-8")
        (d / "crates" / "x" / "src").mkdir(parents=True)
        (d / "crates" / "x" / "src" / "lib.rs").write_text("// v1\n", encoding="utf-8")
        (d / "changelog.d").mkdir()
        (d / "cleanroom.d").mkdir()
        (d / "changelog.d" / "README.md").write_text("r\n", encoding="utf-8")
        (d / "cleanroom.d" / "README.md").write_text("r\n", encoding="utf-8")
        git("add", "-A")
        git("commit", "-q", "-m", "base")
        git("tag", "base")
        return git

    def release(version):
        return ({"CHANGELOG.md": f"# Changelog\n\n## [Unreleased]\n\n## [{version}] - 2026-02-02\n\n"
                                 "## [1.0.0] - 2026-01-01\n"},
                {"Cargo.toml": f'[workspace.package]\nversion = "{version}"\n'})

    heading = "# Changelog\n\n## [Unreleased]\n\n## [1.0.1] - 2026-02-02\n\n## [1.0.0] - 2026-01-01\n"
    bumped = '[workspace.package]\nversion = "1.0.1"\n'
    # Release candidates (#555): accepted as release marks in the X.Y.Z-rc.N form only. The
    # code change makes `require` depend on the marks.
    code = {"crates/x/src/lib.rs": "// v2\n"}
    rc_cases = [(f"a release candidate {v} with a code change", {**h, **c, **code}, True)
                for v in ["1.0.1-rc.1", "1.0.1-rc.10"] for h, c in [release(v)]]
    rc_cases += [(f"a code change with the release marks of {v}", {**h, **c, **code}, False)
                 for v in ["1.0.1-rc", "1.0.1-rc.0", "1.0.1-rc.01", "1.0.1-beta.1", "1.0.1-rc.1.2",
                           "1.0.1-rc.1+build"]
                 for h, c in [release(v)]]
    for desc, files, ok in rc_cases + [
        ("a release with a new heading and a version bump", {"CHANGELOG.md": heading, "Cargo.toml": bumped}, True),
        ("a code change that only adds a release heading", {"CHANGELOG.md": heading, "crates/x/src/lib.rs": "// v2\n"}, False),
        ("a version bump without a release heading", {"Cargo.toml": bumped}, False),
        ("a code change without fragments", {"crates/x/src/lib.rs": "// v2\n"}, False),
        ("a code change with both fragments",
         {"crates/x/src/lib.rs": "// v2\n", "changelog.d/x.md": "Fixed\n- x (#1).\n",
          "cleanroom.d/x.md": "| 2026-02-02 | x | none. |\n"}, True),
    ]:
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            git = repo(d)
            for name, content in files.items():
                (d / name).write_text(content, encoding="utf-8")
            git("add", "-A")
            git("commit", "-q", "-m", "change")
            r = run(d, "require", "base")
            expect((r.returncode == 0) == ok, f"require {'accepts' if ok else 'refuses'} {desc}: {r.stderr.strip()}")

    # The final release after a candidate (#555): one more commit on the release-prep branch
    # changes only the version lines and the changelog date. Since the candidate's base it is
    # a release in the X.Y.Z form; since the candidate alone, too.
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        git = repo(d)
        h, c = release("1.0.1-rc.1")
        for name, content in {**h, **c}.items():
            (d / name).write_text(content, encoding="utf-8")
        git("add", "-A")
        git("commit", "-q", "-m", "1.0.1-rc.1")
        git("tag", "rc")
        (d / "CHANGELOG.md").write_text(h["CHANGELOG.md"].replace("[1.0.1-rc.1] - 2026-02-02", "[1.0.1] - 2026-02-03"),
                                        encoding="utf-8")
        (d / "Cargo.toml").write_text(c["Cargo.toml"].replace("1.0.1-rc.1", "1.0.1"), encoding="utf-8")
        git("add", "-A")
        git("commit", "-q", "-m", "1.0.1")
        for base in ["base", "rc"]:
            r = run(d, "require", base)
            expect(r.returncode == 0, f"require accepts the final after a candidate, since {base}: {r.stderr.strip()}")

    # A release that folds fragments in deletes them; that passes without the release marks.
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        git = repo(d)
        (d / "cleanroom.d" / "y.md").write_text("| 2026-01-02 | y | none. |\n", encoding="utf-8")
        git("add", "-A")
        git("commit", "-q", "-m", "fragment")
        git("tag", "-f", "base")
        (d / "cleanroom.d" / "y.md").unlink()
        (d / "CHANGELOG.md").write_text("# Changelog\n\n## [Unreleased]\n\nfolded\n\n## [1.0.0] - 2026-01-01\n", encoding="utf-8")
        (d / "crates" / "x" / "src" / "lib.rs").write_text("// v2\n", encoding="utf-8")
        git("add", "-A")
        git("commit", "-q", "-m", "release")
        r = run(d, "require", "base")
        expect(r.returncode == 0, f"require accepts a release that deletes folded fragments: {r.stderr.strip()}")

    for f in failures:
        print(f"FAIL: {f}", file=sys.stderr)
    print(f"fragments-test.py: {total} checks, {len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
