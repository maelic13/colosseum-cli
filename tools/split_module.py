"""Split one Rust module file into child modules by concern, moving items
verbatim.

A one-off refactoring aid, kept beside the other tools so a split can be
repeated or reviewed. It cuts the file's top-level items, each with the
comments and attributes attached to it, and assigns each to a child module
named in a plan; an item the plan does not name is an error, so nothing moves
by accident. The parent keeps its header (the module comment and its `use`
lines), declares the children, re-exports them, and keeps its `#[cfg(test)]`
module. A moved item that was private becomes `pub(super)`, so its former
neighbours, now siblings, still reach it.

Usage: python tools/split_module.py <file.rs> <plan.json>

The plan is a JSON object:

    {"directory": "spsa",
     "modules": {"args": {"doc": "The command-line arguments.",
                          "items": ["SpsaCommand", "SpsaEngineArgs"]}},
     "shared_members": ["RawGame"]}

`shared_members` names types whose private fields and methods the children
share; they become `pub(super)` too. A tuple struct's fields are left to the
reader.

Children are written to `<directory>/<name>.rs` beside the file, in the
order the plan lists them.
"""

import json
import re
import sys
from pathlib import Path

ITEM = re.compile(
    r"^(?:pub(?:\([a-z]+\))? )?(?:async )?(?:unsafe )?"
    r"(?P<kind>fn|struct|enum|impl|const|static|type|trait|union|macro_rules!)\b"
)
ATTACHED = re.compile(r"^(///|//|#\[|#!\[)")
PRIVATE = re.compile(r"^(?P<lead>(?:async )?(?:unsafe )?)(?P<kind>fn|struct|enum|const|static|type|trait|union)\b")


MEMBER = re.compile(r"^(?P<indent>    )(?P<rest>(?:const )?(?:async )?fn |[a-z_][a-z0-9_]*: )")


def widen_member(line: str) -> str:
    """A private field or method of a type its siblings share, as `pub(super)`."""
    return MEMBER.sub(r"\g<indent>pub(super) \g<rest>", line)


def item_name(line: str) -> str:
    kind = ITEM.match(line).group("kind")
    rest = line[ITEM.match(line).end() :].strip()
    if kind == "impl":
        rest = re.sub(r"^<[^>]*>\s*", "", rest)
        target = rest.split(" for ", 1)[1] if " for " in rest else rest
        return re.split(r"[\s<{]", target.strip(), 1)[0].split("::")[-1]
    if kind == "macro_rules!":
        return re.split(r"[\s{(]", rest, 1)[0]
    return re.split(r"[\s<({:;=]", rest, 1)[0]


def split(path: Path, plan: dict) -> None:
    lines = path.read_text(encoding="utf-8").split("\n")
    tests = next(
        (index for index, line in enumerate(lines) if line == "#[cfg(test)]" and index + 1 < len(lines) and lines[index + 1].startswith("mod tests")),
        len(lines),
    )
    starts = []
    for index in range(tests):
        if ITEM.match(lines[index]):
            begin = index
            while begin > 0 and ATTACHED.match(lines[begin - 1]):
                begin -= 1
            starts.append((begin, item_name(lines[index])))
    if not starts:
        raise SystemExit("no items found")
    header_end = starts[0][0]
    while header_end > 0 and lines[header_end - 1] == "":
        header_end -= 1
    header = lines[:header_end]
    chunks = []
    for number, (begin, name) in enumerate(starts):
        end = starts[number + 1][0] if number + 1 < len(starts) else tests
        chunks.append((name, lines[begin:end]))

    owner = {}
    for module, spec in plan["modules"].items():
        for name in spec["items"]:
            if name in owner:
                raise SystemExit(f"{name} is planned twice")
            owner[name] = module
    unplanned = sorted({name for name, _ in chunks} - set(owner))
    if unplanned:
        raise SystemExit("not in the plan: " + ", ".join(unplanned))
    absent = sorted(set(owner) - {name for name, _ in chunks})
    if absent:
        raise SystemExit("planned but not found: " + ", ".join(absent))

    shared = set(plan.get("shared_members", []))
    bodies = {module: [] for module in plan["modules"]}
    public = {module: False for module in plan["modules"]}
    for name, chunk in chunks:
        if any(ITEM.match(line) and line.startswith("pub") for line in chunk):
            public[owner[name]] = True
        widened = [PRIVATE.sub(r"pub(super) \g<lead>\g<kind>", line) if PRIVATE.match(line) else line for line in chunk]
        if name in shared:
            widened = [widen_member(line) for line in widened]
        while widened and widened[-1] == "":
            widened.pop()
        bodies[owner[name]].append("\n".join(widened))

    directory = path.parent / plan["directory"]
    directory.mkdir(exist_ok=True)
    for module, spec in plan["modules"].items():
        text = f"//! {spec['doc']}\n\nuse super::*;\n\n" + "\n\n".join(bodies[module]) + "\n"
        (directory / f"{module}.rs").write_text(text, encoding="utf-8", newline="\n")

    declarations = [f"mod {module};" for module in plan["modules"]]
    # A module with nothing public is only for its siblings: a re-export
    # would export nothing.
    exports = [
        f"pub(crate) use {module}::*;" if public[module] else f"use {module}::*;"
        for module in plan["modules"]
    ]
    parent = header + [""] + declarations + [""] + exports + [""] + lines[tests:]
    path.write_text("\n".join(parent), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    split(Path(sys.argv[1]), json.loads(Path(sys.argv[2]).read_text(encoding="utf-8")))
