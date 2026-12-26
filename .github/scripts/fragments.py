# SPDX-License-Identifier: MIT OR Apache-2.0
"""Change fragments: one file per pull request, folded into CHANGELOG.md and CLEANROOM.md
when a release is prepared, so that independent pull requests never edit the same lines.

    fragments.py check
    fragments.py require BASE_REF
    fragments.py assemble VERSION DATE

changelog.d/<name>.md   a CHANGELOG entry; the first line is the section (Added, Changed,
                        Deprecated, Removed, Fixed or Security), the rest is the entry's
                        Markdown list item(s).
cleanroom.d/<name>.md   one row of the CLEANROOM.md Log table, starting with `| <date> |`.

`check` validates every fragment. `require BASE_REF` fails if the change since BASE_REF
touches library or program code (crates/*/src, Cargo.toml or Cargo.lock) without adding a
fragment to both directories; tests, corpus, fuzz targets, docs and CI need none, and nor
does a release assembly (it changes CHANGELOG.md and removes changelog fragments). `assemble` moves the CHANGELOG.md `## [Unreleased]` entries and
every changelog fragment under `## [VERSION] - DATE`, appends the cleanroom rows to the Log,
and deletes the fragments. It also keeps the link references at the end of CHANGELOG.md
(#564): it adds `[VERSION]: .../compare/vPREV...vVERSION`, where PREV is the version
`[Unreleased]` compared from, and moves `[Unreleased]` to compare from vVERSION.

After a candidate (#555), when the newest release in CHANGELOG.md is `X.Y.Z-rc.N` and VERSION
is `X.Y.Z-rc.M` (M > N) or the final `X.Y.Z`, the release keeps one section: `assemble` folds
the new entries into the candidate's section and renames it `## [VERSION] - DATE`, and its
link reference becomes `[VERSION]`, still comparing from the release before the candidate.
`assemble` refuses a CHANGELOG.md without exactly one `[Unreleased]: .../compare/vPREV...HEAD`
whose PREV is the newest release, and a VERSION that is already there or older than it.

A release version is `X.Y.Z`, or a release candidate `X.Y.Z-rc.N` with N from 1 and no
leading zero (#555); `assemble` refuses any other VERSION, and `require` recognises a
release only by a heading and a version line of that form.
"""

import re
import subprocess
import sys
from pathlib import Path

SECTIONS = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"]
ROW = re.compile(r"^\| \d{4}-\d{2}-\d{2} \| .+ \| .+ \|$")
# A release version: X.Y.Z, or the release candidate X.Y.Z-rc.N (N >= 1, #555).
VERSION = r"\d+\.\d+\.\d+(?:-rc\.[1-9]\d*)?"
DATE = r"\d{4}-\d{2}-\d{2}"
CHANGELOG_D = Path("changelog.d")
CLEANROOM_D = Path("cleanroom.d")


def fragments(directory):
    return sorted(p for p in directory.glob("*.md") if p.name != "README.md")


def read_changelog(path):
    lines = path.read_text(encoding="utf-8").strip("\n").split("\n")
    section = lines[0].strip()
    body = "\n".join(lines[1:]).strip("\n")
    if section not in SECTIONS:
        raise ValueError(f"{path}: first line must be one of {', '.join(SECTIONS)}, not {section!r}")
    if not body.lstrip().startswith("- "):
        raise ValueError(f"{path}: the entry must be a Markdown list item starting with '- '")
    return section, body


def read_cleanroom(path):
    text = path.read_text(encoding="utf-8").strip("\n")
    if "\n" in text or not ROW.match(text):
        raise ValueError(f"{path}: must be one Log row, `| YYYY-MM-DD | stage | notes |`")
    return text


def check():
    for p in fragments(CHANGELOG_D):
        read_changelog(p)
    for p in fragments(CLEANROOM_D):
        read_cleanroom(p)


def require(base):
    out = subprocess.run(
        ["git", "diff", "--name-status", "--no-renames", f"{base}...HEAD"],
        check=True, capture_output=True, text=True,
    ).stdout
    changed, added, deleted = [], set(), set()
    for line in out.splitlines():
        status, path = line.split("\t", 1)
        changed.append(path)
        if status == "A":
            added.add(path)
        elif status == "D":
            deleted.add(path)
    # A release assembly (`assemble`) folds the fragments into CHANGELOG.md and bumps the
    # version in the manifests: it removes fragments rather than adding them. A release can
    # fold in only cleanroom.d/ rows (1.0.0: no changelog entries, two clean-room rows).
    if "CHANGELOG.md" in changed and any(
        p.startswith(f"{CHANGELOG_D}/") or p.startswith(f"{CLEANROOM_D}/") for p in deleted
    ):
        return
    # A release with no fragments to fold in (1.0.1: the same code as 1.0.0) deletes none. It
    # is recognised by both of its marks together: a new `## [X.Y.Z] - DATE` heading in
    # CHANGELOG.md and a changed `version` in the root Cargo.toml. Either alone is not enough,
    # so a code change cannot pass by editing CHANGELOG.md or the version by itself.
    if release_marks(base):
        return
    code = [p for p in changed if re.match(r"^crates/[^/]+/src/", p) or p in ("Cargo.toml", "Cargo.lock")]
    if not code:
        return
    missing = [
        d for d in (CHANGELOG_D, CLEANROOM_D)
        if not any(p.startswith(f"{d}/") and p.endswith(".md") and not p.endswith("README.md") for p in added)
    ]
    if missing:
        raise ValueError(
            "this change touches code (" + ", ".join(code[:3]) + ("..." if len(code) > 3 else "")
            + ") but adds no fragment to " + " and ".join(f"{d}/" for d in missing)
            + "; see CONTRIBUTING.md, \"Change records\""
        )


def release_marks(base):
    """Whether the change since `base` adds a release heading to CHANGELOG.md and changes the
    workspace version in Cargo.toml."""

    def added_lines(path):
        out = subprocess.run(
            ["git", "diff", "--unified=0", f"{base}...HEAD", "--", path],
            check=True, capture_output=True, text=True,
        ).stdout
        return [l[1:] for l in out.splitlines() if l.startswith("+") and not l.startswith("+++")]

    heading = any(re.fullmatch(rf"## \[{VERSION}\] - {DATE}", l, re.ASCII) for l in added_lines("CHANGELOG.md"))
    version = any(re.fullmatch(rf'version = "{VERSION}"', l, re.ASCII) for l in added_lines("Cargo.toml"))
    return heading and version


HEADING = re.compile(rf"^## \[({VERSION})\] - {DATE}$", re.M | re.A)


def core(version):
    """The X.Y.Z of a version, and its candidate number (None for a final release)."""
    m = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)(?:-rc\.(\d+))?", version, re.ASCII)
    return tuple(int(g) for g in m.groups()[:3]), (int(m[4]) if m[4] else None)


def newer(a, b):
    """Whether version a comes after version b; X.Y.Z comes after all its candidates."""
    (ca, ra), (cb, rb) = core(a), core(b)
    if ca != cb:
        return ca > cb
    return (rb is not None) and (ra is None or ra > rb)


def links(text, version, fold):
    """CHANGELOG.md `text` with the link references for `version`: a new `[version]` (or, when
    `fold` names the candidate whose section this release continues, `[fold]` renamed), and
    `[Unreleased]` comparing from `version`."""
    ref = re.compile(rf"^\[Unreleased\]: (?P<url>\S+/compare/)v(?P<prev>{VERSION})\.\.\.HEAD$", re.M | re.A)
    found = list(ref.finditer(text))
    if len(found) != 1 or len(re.findall(r"^\[Unreleased\]:", text, re.M)) != 1:
        raise ValueError("CHANGELOG.md must have one link reference "
                         "`[Unreleased]: <repository>/compare/vX.Y.Z...HEAD` (#564)")
    m = found[0]
    url, prev = m["url"], m["prev"]
    newest = HEADING.search(text)
    if newest is None or newest[1] != prev:
        raise ValueError(f"CHANGELOG.md: [Unreleased] compares from v{prev}, but the newest release is "
                         f"{newest[1] if newest else 'none'}; fix the link references first (#564)")
    if re.search(rf"^\[{re.escape(version)}\]:", text, re.M):
        raise ValueError(f"CHANGELOG.md already has a link reference [{version}]")
    unreleased = f"[Unreleased]: {url}v{version}...HEAD"
    if fold is None:
        return text[:m.start()] + unreleased + f"\n[{version}]: {url}v{prev}...v{version}" + text[m.end():]
    old = re.compile(rf"^\[{re.escape(fold)}\]: {re.escape(url)}v(?P<base>{VERSION})\.\.\.v{re.escape(fold)}$", re.M | re.A)
    o = old.search(text)
    if o is None:
        raise ValueError(f"CHANGELOG.md has no link reference [{fold}]: {url}vW.V.U...v{fold} to rename")
    text = text[:o.start()] + f"[{version}]: {url}v{o['base']}...v{version}" + text[o.end():]
    return ref.sub(lambda _: unreleased, text, count=1)


def merge(section, blocks):
    """A released section's body (prose, then `### ` blocks) with `blocks` ({section: [entries]})
    appended to its blocks; a section it lacks goes before the first later one in SECTIONS."""
    lines = section.strip("\n").split("\n") if section.strip() else []
    prose, order, body, current = [], [], {}, None
    for line in lines:
        if line.startswith("### "):
            current = line[4:].strip()
            order.append(current)
            body[current] = []
        elif current is None:
            prose.append(line)
        else:
            body[current].append(line)
    for s, new in blocks.items():
        if not new:
            continue
        if s in body:
            body[s] = ["\n".join(body[s]).strip("\n") + "\n" + "\n".join(new)]
            continue
        later = [i for i, o in enumerate(order) if o in SECTIONS and s in SECTIONS
                 and SECTIONS.index(o) > SECTIONS.index(s)]
        order.insert(later[0] if later else len(order), s)
        body[s] = ["\n".join(new)]
    out = []
    if "".join(prose).strip():
        out.append("\n".join(prose).strip("\n") + "\n")
    for s in order:
        out.append(f"### {s}\n\n" + "\n".join(body[s]).strip("\n") + "\n")
    return "\n".join(out)


def assemble(version, date):
    if not re.fullmatch(VERSION, version, re.ASCII):
        raise ValueError(f"VERSION must be X.Y.Z or X.Y.Z-rc.N (N from 1), not {version!r}")
    if not re.fullmatch(DATE, date, re.ASCII):
        raise ValueError(f"DATE must be YYYY-MM-DD, not {date!r}")
    check()
    changelog = Path("CHANGELOG.md")
    text = changelog.read_text(encoding="utf-8")
    head = "## [Unreleased]\n"
    start = text.index(head) + len(head)
    end = text.index("\n## [", start)
    # The entries already under Unreleased, by section.
    entries = {s: [] for s in SECTIONS}
    current = None
    for line in text[start:end].strip("\n").split("\n"):
        if line.startswith("### "):
            current = line[4:].strip()
            entries.setdefault(current, [])
        elif current is not None:
            entries[current].append(line)
        elif line.strip():
            raise ValueError(f"CHANGELOG.md: text under [Unreleased] before any ### section: {line!r}")
    blocks = {s: ["\n".join(v).strip("\n")] if "".join(v).strip() else [] for s, v in entries.items()}
    for p in fragments(CHANGELOG_D):
        section, body = read_changelog(p)
        blocks[section].append(body)
    # The newest release; a candidate of the same X.Y.Z is continued, not followed (#555).
    newest = HEADING.search(text, end)
    fold = None
    if newest is not None:
        if not newer(version, newest[1]):
            raise ValueError(f"VERSION {version} is not newer than the newest release {newest[1]}")
        if core(newest[1])[1] is not None and core(newest[1])[0] == core(version)[0]:
            fold = newest[1]
    # The link references first: they check CHANGELOG.md as it is, before anything changes.
    text = links(text, version, fold)
    newest = HEADING.search(text, end)
    if fold is None:
        out = []
        for s in SECTIONS + [s for s in blocks if s not in SECTIONS]:
            if blocks.get(s):
                out.append(f"### {s}\n\n" + "\n".join(blocks[s]) + "\n")
        new = f"\n## [{version}] - {date}\n\n" + "\n".join(out)
        text = text[:start] + new + text[end:]
    else:
        # The candidate's section runs to the next release heading or, for the oldest
        # release, to the link references; Unreleased becomes empty.
        after = text.find("\n## [", newest.end())
        if after < 0:
            refs = re.search(r"\n+(?:\[[^\]]+\]: \S+\n?)+$", text)
            after = refs.start() + 1 if refs else len(text)
        merged = merge(text[newest.end():after], blocks)
        text = text[:start] + f"\n## [{version}] - {date}\n\n" + merged + text[after:]
    changelog.write_text(text, encoding="utf-8")

    cleanroom = Path("CLEANROOM.md")
    rows = [read_cleanroom(p) for p in fragments(CLEANROOM_D)]
    c = cleanroom.read_text(encoding="utf-8").rstrip("\n").split("\n")
    if not c[-1].startswith("| "):
        raise ValueError("CLEANROOM.md must end with the Log table")
    cleanroom.write_text("\n".join(c + rows) + "\n", encoding="utf-8")
    for p in fragments(CHANGELOG_D) + fragments(CLEANROOM_D):
        p.unlink()


def main():
    try:
        if sys.argv[1:2] == ["check"] and len(sys.argv) == 2:
            check()
        elif sys.argv[1:2] == ["require"] and len(sys.argv) == 3:
            check()
            require(sys.argv[2])
        elif sys.argv[1:2] == ["assemble"] and len(sys.argv) == 4:
            assemble(sys.argv[2], sys.argv[3])
        else:
            print(__doc__, file=sys.stderr)
            return 2
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        print(f"fragments.py: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
