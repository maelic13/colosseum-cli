#!/usr/bin/env python3
"""Check that comments in the code are short and speak of the code alone.

The rule is AGENTS.md, *Comments*. Every tracked source, test, tool and
workflow file is read, and the check fails on:

1. another chess engine, engine project or match runner, named anywhere,
   the file's own name included;
2. a plan, a decision record, a numbered phase or step, or a person, cited
   in a comment: the reason stands in the sentence or is not given;
3. a comment longer than MAX_LINES, or a module's longer than
   MAX_MODULE_LINES;
4. a source file named in a comment that does not exist.

Usage:
    python tools/check_comments.py [FILE ...]
    python tools/check_comments.py --self-test
"""

import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
# The command line's help is the argument's own text, not a comment, so it
# has no line limit; `cargo run -p colosseum-docs` prints it for review.
SUFFIXES = {".rs", ".py", ".toml", ".yml", ".json", ".txt", ".pgn", ".epd"}
OUTSIDE = re.compile(r"^(docs/|Cargo\.lock$|LICENSE$)")
# The names this check looks for are written here and nowhere else.
SELF = "tools/check_comments.py"

NAMES = re.compile(
    r"(?<![a-z])(basilisk|rarog|manta|stockfish|rybka|deep junior|junior|hydra|houdini|"
    r"komodo|critter|ethereal|berserk|reckless|sabertooth|obsidian|leela|lc0|shredder|hiarcs|"
    r"fritz|crafty|fruit|fast-?chess|cute-?chess|openbench|fishtest|ordo|bayeselo)(?![a-z])", re.I)
CITES = re.compile(
    r"\b(PLAN|GUIDE|AGENTS|CLAUDE)(_GUI)?(\.md)?\b|\bADR-\d+|§|\b[Pp]hase[ -]\d|"
    r"\b[Ss]teps? \d|\b[Rr]equests? \d+\.\d|\b[Mm]aintainer|\bdocs/architecture\b")
SOURCE_FILE = re.compile(r"(?<![\w./-])[\w./-]*\w\.(?:rs|py)\b")

MAX_LINES = 5
MAX_MODULE_LINES = 8


def comment_on(line: str, suffix: str) -> str:
    """The comment on a line, without any code before it."""
    marker = r"(?:^|\s)(//.*)" if suffix == ".rs" else r"(?:^|\s)(#.*)"
    found = re.search(marker, line)
    return found[1] if found and suffix in {".rs", ".py", ".toml", ".yml"} else ""


def long_blocks(lines: list[str]):
    """(line, length, limit) of each Rust comment block over its limit."""
    start = length = 0
    for number, line in enumerate([*lines, ""], 1):
        if re.match(r"\s*//", line):
            start = start if length else number
            length += 1
            continue
        if length:
            first = lines[start - 1].lstrip()
            limit = MAX_MODULE_LINES if first.startswith("//!") else MAX_LINES
            is_help = re.match(r"\s*#\[(arg|command|value)\b", line)
            if length > limit and not is_help:
                yield start, length, limit
        length = 0


def problems_in(name: str, text: str, file_names: set[str]) -> list[str]:
    suffix, lines = pathlib.PurePosixPath(name).suffix, text.splitlines()
    found = [f"{name}: is named after another project: {m[0]}" for m in NAMES.finditer(name)]
    for number, line in enumerate(lines, 1):
        comment = comment_on(line, suffix)
        said = [("names another project", m[0]) for m in NAMES.finditer(line)]
        said += [("cites a plan, a record or a person", m[0]) for m in CITES.finditer(comment)]
        said += [("names a file that does not exist", m[0]) for m in SOURCE_FILE.finditer(comment)
                 if pathlib.PurePosixPath(m[0]).name not in file_names]
        found += [f"{name}:{number}: {why}: {what}" for why, what in said]
    if suffix == ".rs":
        found += [f"{name}:{start}: {length} comment lines, over the limit of {limit}"
                  for start, length, limit in long_blocks(lines)]
    return found


def self_test() -> int:
    files = {"real.rs"}
    clean = "\n".join(["//! What this is.", "", "/// Sends the clock. See real.rs.", "fn a() {}",
                       *["/// Help."] * 9, "#[arg(long)]", "b: u32,", "let junction = 1; // ordinary"])
    planted = {
        "names another project": "fn stockfish_plays() {}",
        "cites a plan, a record or a person": "/// As PLAN asks.",
        "names a file that does not exist": "// See gone.rs.",
        "comment lines, over the limit of 5": "\n".join(["// Word."] * 6),
        "comment lines, over the limit of 8": "\n".join(["//! Word."] * 9),
    }
    failed = [f"clean text fails: {p}" for p in problems_in("a.rs", clean, files)]
    failed += [f"not caught: {why}" for why, text in planted.items()
               if not any(why in p for p in problems_in("a.rs", text, files))]
    failed += [] if problems_in("tests/stockfish.rs", "", files) else ["not caught: a file's name"]
    print("\n".join(failed) or f"comment check self-test: PASS ({len(planted) + 1} planted problems)")
    return 1 if failed else 0


def main(arguments: list[str]) -> int:
    if arguments == ["--self-test"]:
        return self_test()
    done = subprocess.run(["git", "-C", str(ROOT), "ls-files", "-co", "--exclude-standard"],
                          capture_output=True, check=True, text=True, encoding="utf-8")
    tracked = [f for f in done.stdout.splitlines() if (ROOT / f).is_file()]
    file_names = {pathlib.PurePosixPath(f).name for f in tracked}
    chosen = {pathlib.Path(a).resolve().relative_to(ROOT).as_posix() for a in arguments}
    names = [f for f in tracked if pathlib.PurePosixPath(f).suffix in SUFFIXES
             and not OUTSIDE.match(f) and f != SELF and (not chosen or f in chosen)]
    problems = [p for name in names
                for p in problems_in(name, (ROOT / name).read_text(encoding="utf-8"), file_names)]
    for problem in problems:
        print(problem)
    print(f"{len(names)} files: {len(problems) or 'no'} comment problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
