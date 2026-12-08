"""Checks that the injection query marks the value of every `when` in policy files as CEL.

Usage: check.py TOML_GRAMMAR CEL_GRAMMAR QUERIES POLICY...

The query runs over each policy with the TOML grammar. The check then requires every pattern to
inject CEL, one injected range for each `when` the TOML holds, each range to be the text between
the string's quotes, and each value to parse as CEL without an error.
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
# The offsets each pattern applies to its range, in order; the CLI reports ranges without them.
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


def injected(toml: Path, queries: Path, policy: Path) -> list[tuple[str, str]]:
    """Returns each range the query injects as CEL, as written and with its offsets applied."""
    query = queries / "injections.scm"
    offsets = [tuple(map(int, found)) for found in OFFSET.findall(query.read_text())]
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
    query = (queries / "injections.scm").read_text()
    languages = LANGUAGE.findall(query)
    failures = []
    if languages != ["cel"] * len(OFFSET.findall(query)):
        failures.append(f"every pattern must inject cel, not {languages}")
    with tempfile.TemporaryDirectory() as scratch:
        values = []
        for policy in policies:
            expected = whens(tomllib.loads(policy.read_text()))
            found = injected(toml, queries, policy)
            if len(found) != expected:
                failures.append(f"{policy}: {expected} `when` values, {len(found)} injected")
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
