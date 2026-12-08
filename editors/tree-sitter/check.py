"""Checks that the injection query marks the value of every `when` in policy files as CEL.

Usage: check.py TOML_GRAMMAR CEL_GRAMMAR QUERIES POLICY...

The query runs over each policy with the TOML grammar. The check then requires each pattern to
inject CEL with one offset, one injected range for each `when` the TOML holds, each range to be
the text between the string's quotes, and each value to parse as CEL without an error. The query
Helix gets, without its offsets, must inject one range for each `when` too.
"""

import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

PATTERN = re.compile(r"^\s*pattern: (\d+)$")
CAPTURE = re.compile(
    r"capture: (?:\d+ - )?injection\.content, start: \((\d+), (\d+)\), end: \((\d+), (\d+)\)"
)
OFFSET = re.compile(r"#offset! @injection\.content (-?\d+) (-?\d+) (-?\d+) (-?\d+)")
LANGUAGE = re.compile(r'#set! injection\.language "([^"]*)"')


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


def injected(toml: Path, query: Path, policy: Path, offsets: list) -> list[tuple[str, str]]:
    """Returns each range the query injects as CEL, as written and with its pattern's offsets
    applied; the CLI reports ranges without them."""
    result = tree_sitter("query", "-p", str(toml), str(query), str(policy))
    if result.returncode != 0:
        sys.exit(f"tree-sitter query failed on {policy}:\n{result.stderr}")
    rows = policy.read_bytes().split(b"\n")
    pattern = None
    texts = []
    for line in result.stdout.splitlines():
        if found := PATTERN.match(line):
            pattern = int(found[1])
        elif found := CAPTURE.search(line):
            start_row, start_column, end_row, end_column = map(int, found.groups())
            row_offset, column_offset, end_row_offset, end_column_offset = offsets[pattern]
            raw = text(rows, start_row, start_column, end_row, end_column)
            shown = text(
                rows,
                start_row + row_offset,
                start_column + column_offset,
                end_row + end_row_offset,
                end_column + end_column_offset,
            )
            texts.append((raw, shown))
    return texts


def text(rows: list[bytes], start_row: int, start_column: int, end_row: int, end_column: int) -> str:
    """Returns the text between two positions, whose columns count bytes."""
    lines = rows[start_row : end_row + 1]
    lines[-1] = lines[-1][:end_column]
    lines[0] = lines[0][start_column:]
    return b"\n".join(lines).decode()


def main() -> None:
    toml, cel, queries, *policies = map(Path, sys.argv[1:])
    query = queries / "injections.scm"
    failures, offsets = [], []
    for index, pattern in enumerate(patterns(query.read_text())):
        found = OFFSET.findall(pattern)
        if LANGUAGE.findall(pattern) != ["cel"] or len(found) != 1:
            failures.append(f"pattern {index} must inject cel with one offset")
        offsets.append(tuple(map(int, found[0])) if found else (0, 0, 0, 0))
    with tempfile.TemporaryDirectory() as scratch:
        # What Helix runs: the query without its offsets, which Helix rejects.
        helix = Path(scratch) / "helix.scm"
        helix.write_text("".join(
            line for line in query.read_text().splitlines(keepends=True) if "#offset!" not in line
        ))
        values = []
        for policy in policies:
            expected = whens(tomllib.loads(policy.read_text()))
            found = injected(toml, query, policy, offsets)
            if len(found) != expected:
                failures.append(f"{policy}: {expected} `when` values, {len(found)} injected")
            if len(injected(toml, helix, policy, [(0, 0, 0, 0)] * len(offsets))) != expected:
                failures.append(f"{policy}: the query without offsets misses a `when`")
            for raw, shown in found:
                quotes = 3 if raw.startswith(("'''", '"""')) else 1
                if shown != raw[quotes:-quotes]:
                    failures.append(f"{policy}: injected {shown!r} from {raw!r}")
                # The editor shows the text as written; the CEL check reads the value TOML
                # gives, which differs only in a basic string's escapes.
                path = Path(scratch) / f"{len(values)}.cel"
                path.write_text(tomllib.loads(f"v = {raw}")["v"])
                values.append(str(path))
        if values and tree_sitter("parse", "-p", str(cel), "-q", *values).returncode != 0:
            failures.append("a `when` does not parse as CEL")
    if failures:
        sys.exit("\n".join(failures))
    print(f"every `when` in {len(policies)} policies is injected as CEL")


if __name__ == "__main__":
    main()
