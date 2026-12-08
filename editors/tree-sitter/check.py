"""Checks that an injection query marks the value of every `when` in policy files as CEL.

Usage: check.py GRAMMAR CEL_GRAMMAR QUERIES POLICY...

The query runs over each policy with the grammar. The check then requires each pattern to inject
CEL, one injected range for each `when` the TOML holds, and each range to be the text between
the string's quotes. A pattern with `#offset!` moves its range, as Neovim does, and one without
leaves the string's child nodes out, as editors do: its quotes and a basic string's escapes.
Every value must also parse as CEL without an error.
"""

import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

PATTERN = re.compile(r"^\s*pattern: (\d+)$")
CAPTURE = re.compile(
    r"capture: (?:\d+ - )?(injection\.content|child), start: \((\d+), (\d+)\), "
    r"end: \((\d+), (\d+)\)"
)
OFFSET = re.compile(r"#offset!\s+@injection\.content\s+(-?\d+)\s+(-?\d+)\s+(-?\d+)\s+(-?\d+)")
# A directive and its arguments, up to the parenthesis that closes it.
DIRECTIVE = re.compile(r"\(\s*(#[\w-]+[!?])([^()]*)\)")
# The predicates a pattern may test, which set nothing an editor reads.
PREDICATES = {"#eq?", "#any-of?", "#match?", "#not-match?"}
# A directive's words, each quoted string whole.
WORD = re.compile(r'"(?:[^"\\]|\\.)*"|[^\s()]+')
ESCAPE = re.compile(r'\\([btnfr"\\]|u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|[ \t]*\r?\n)')


def tree_sitter(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(["tree-sitter", *args], capture_output=True, text=True)


def whens(value: object) -> int:
    """Counts the `when` keys anywhere in a parsed TOML value."""
    if isinstance(value, dict):
        return ("when" in value) + sum(whens(item) for item in value.values())
    if isinstance(value, list):
        return sum(whens(item) for item in value)
    return 0


def patterns(query: str) -> list[str]:
    """Returns the query's top-level patterns, in order, without comments."""
    found, depth, current = [], 0, ""
    for line in query.splitlines():
        for character in line.split(";", 1)[0]:
            depth += (character == "(") - (character == ")")
            current += character
            if depth == 0 and current.strip():
                found.append(current.strip())
                current = ""
        current += "\n" if depth else ""
    return found


def captures(grammar: Path, query: str, policy: Path) -> list[tuple[int, str, tuple, tuple]]:
    """Returns each capture of the query on the policy: its pattern, name, start and end."""
    with tempfile.NamedTemporaryFile("w", suffix=".scm") as file:
        file.write(query)
        file.flush()
        result = tree_sitter("query", "-p", str(grammar), file.name, str(policy))
    if result.returncode != 0:
        sys.exit(f"tree-sitter query failed on {policy}:\n{result.stderr}")
    found, pattern = [], None
    for line in result.stdout.splitlines():
        if match := PATTERN.match(line):
            pattern = int(match[1])
        elif match := CAPTURE.search(line):
            row, column, end_row, end_column = map(int, match.groups()[1:])
            found.append((pattern, match[1], (row, column), (end_row, end_column)))
    return found


def injected(grammar: Path, query: str, policy: Path, offsets: list) -> list[tuple[str, str, bool]]:
    """Returns each range the query injects as CEL, as written and as the editor shows it, and
    whether the editor leaves the string's children out of it."""
    rows = policy.read_bytes().split(b"\n")
    children = [
        (start, end)
        for _, _, start, end in captures(grammar, "(string _ @child)", policy)
    ]
    texts = []
    for pattern, name, start, end in captures(grammar, query, policy):
        if name != "injection.content":
            continue
        raw = text(rows, start, end)
        offset = offsets[pattern]
        if offset:
            shown = text(
                rows,
                (start[0] + offset[0], start[1] + offset[1]),
                (end[0] + offset[2], end[1] + offset[3]),
            )
        else:
            # The text between the children inside the range.
            shown, at = "", start
            for child_start, child_end in sorted(children):
                if start <= child_start and child_end <= end:
                    shown += text(rows, at, child_start)
                    at = child_end
            shown += text(rows, at, end)
        texts.append((raw, shown, not offset))
    return texts


def text(rows: list[bytes], start: tuple, end: tuple) -> str:
    """Returns the text between two positions, whose columns count bytes."""
    lines = rows[start[0] : end[0] + 1]
    lines[-1] = lines[-1][: end[1]]
    lines[0] = lines[0][start[1] :]
    return b"\n".join(lines).decode()


def main() -> None:
    grammar, cel, queries, *policies = map(Path, sys.argv[1:])
    query = (queries / "injections.scm").read_text()
    failures, offsets = [], []
    for index, pattern in enumerate(patterns(query)):
        found = OFFSET.findall(pattern)
        # Every directive but the predicates, as its exact words: one language setting, and at
        # most one offset of the injected range.
        settings = sorted(
            [name, *WORD.findall(arguments)]
            for name, arguments in DIRECTIVE.findall(pattern)
            if name not in PREDICATES
        )
        language = ["#set!", "injection.language", '"cel"']
        offset = [["#offset!", "@injection.content", *found[0]]] if len(found) == 1 else []
        if len(found) > 1 or settings != sorted([language, *offset]):
            failures.append(
                f"pattern {index} must set only injection.language to cel, with at most one offset"
            )
        offsets.append(tuple(map(int, found[0])) if found else None)
    with tempfile.TemporaryDirectory() as scratch:
        values = []
        for policy in policies:
            expected = whens(tomllib.loads(policy.read_text()))
            found = injected(grammar, query, policy, offsets)
            if len(found) != expected:
                failures.append(f"{policy}: {expected} `when` values, {len(found)} injected")
            for raw, shown, without_children in found:
                quotes = 3 if raw.startswith(("'''", '"""')) else 1
                inner = raw[quotes:-quotes]
                # Editors leave a basic string's escapes out with its other children.
                if without_children and raw.startswith('"'):
                    inner = ESCAPE.sub("", inner)
                if shown != inner:
                    failures.append(f"{policy}: injected {shown!r} from {raw!r}")
                # The CEL check reads the value TOML gives.
                path = Path(scratch) / f"{len(values)}.cel"
                path.write_text(tomllib.loads(f"v = {raw}")["v"])
                values.append(str(path))
        if values and tree_sitter("parse", "-p", str(cel), "-q", *values).returncode != 0:
            failures.append("a `when` does not parse as CEL")
    if failures:
        sys.exit("\n".join(failures))
    print(f"every `when` in {len(policies)} policies is injected as CEL by {queries}")


if __name__ == "__main__":
    main()
