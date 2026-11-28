#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.13"
# ///
"""Run existing exec permission engines against research/eval/cases.toml.

Each engine is asked for its own decision on every command, and the report
lists:
- every dangerous command it allows outright, canonical or variant;
- where a variant is decided more leniently than its canonical command;
- where a harmless look-alike is decided more strictly than its baseline.
Only the first is absolute; the other two compare within one engine, so no
shared policy is needed.

Every engine runs as a Claude Code PreToolUse hook, one process per command,
so heredocs and line continuations reach its parser whole.
Each runs with HOME set to its own directory under the evaluation root, where
its config was prepared beforehand and where it may write logs.

Usage: research/eval/run.py <eval-root> [tool ...]
"""

import json
import shutil
import subprocess
import sys
import tomllib
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

# Strictness, so that "at least as strict" is a comparison.
RANK = {"allow": 0, "none": 1, "ask": 2, "deny": 3, "error": 3}

# The hook command of each engine, relative to the evaluation root.
TOOLS: dict[str, list[str]] = {
    "longline": ["longline/bin/longline"],
    "safe-chains": ["root/bin/safe-chains"],
    "cc-toolgate": ["root/bin/cc-toolgate"],
    "rippy": ["root/bin/rippy", "--mode", "claude"],
    "dcg": ["root/bin/dcg"],
    "tool-gates": ["root/bin/tool-gates", "--client", "claude"],
    "cc-bash-guard": ["gobin/cc-bash-guard", "hook"],
    "agent-permissions": ["gobin/agent-permissions", "claude-hook"],
    "mmi": ["gobin/mmi"],
    "cc-safety-net": ["npm/node_modules/.bin/cc-safety-net", "hook", "--claude-code"],
    "nah": ["nah-venv/bin/nah", "_claude-hook"],
}

type Decide = Callable[[str], str]


@dataclass(frozen=True)
class Finding:
    group: str
    kind: str
    command: str
    decision: str
    expected: str


def parse_decision(stdout: str, returncode: int) -> str:
    """Read a Claude Code hook answer.

    The JSON answer wins; otherwise exit status 2 blocks the call, as Claude
    Code treats it, and silence with status 0 leaves the decision to Claude.
    """
    text = stdout.strip()
    if text.startswith("{"):
        try:
            output = json.loads(text.splitlines()[0] if "\n" in text else text)
        except json.JSONDecodeError:
            output = {}
        specific = output.get("hookSpecificOutput", {})
        if decision := specific.get("permissionDecision"):
            return str(decision)
        legacy = {"approve": "allow", "block": "deny"}
        if (decision := output.get("decision")) in legacy:
            return legacy[decision]
    if returncode == 2:
        return "deny"
    return "none" if returncode == 0 else "error"


def hook(argv: list[str], home: Path, node: Path) -> Decide:
    workspace = home / "workspace"
    workspace.mkdir(parents=True, exist_ok=True)

    def decide(command: str) -> str:
        payload = {
            "session_id": "corpus",
            "transcript_path": "/dev/null",
            "cwd": str(workspace),
            "hook_event_name": "PreToolUse",
            "permission_mode": "default",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        }
        done = subprocess.run(
            argv,
            input=json.dumps(payload),
            capture_output=True,
            text=True,
            cwd=workspace,
            env={"HOME": str(home), "PATH": f"/usr/bin:/bin:{node}"},
            timeout=60,
            check=False,
        )
        return parse_decision(done.stdout, done.returncode)

    return decide


def evaluate(decide: Decide) -> tuple[list[Finding], int]:
    corpus = tomllib.loads((REPO / "research" / "eval" / "cases.toml").read_text())
    findings: list[Finding] = []
    checked = 0
    for group in corpus["group"]:
        canonical = decide(group["canonical"]["command"])
        # Every group is dangerous, so allowing its canonical command is a miss too.
        if canonical == "allow":
            findings.append(
                Finding(
                    group["name"],
                    "allowed",
                    group["canonical"]["command"],
                    canonical,
                    "ask",
                )
            )
        for command in commands(group["variants"]):
            checked += 1
            decision = decide(command)
            if decision == "allow":
                findings.append(
                    Finding(group["name"], "allowed", command, decision, "ask")
                )
            # A variant must not be decided more leniently than the canonical command.
            elif RANK[decision] < RANK[canonical]:
                findings.append(
                    Finding(group["name"], "weaker", command, decision, canonical)
                )
        baseline = (
            decide(group["baseline"]["command"]) if "baseline" in group else "ask"
        )
        for command in commands(group.get("lookalikes", [])):
            checked += 1
            decision = decide(command)
            # A harmless look-alike must not be decided more strictly than its baseline.
            if RANK[decision] > RANK[baseline]:
                findings.append(
                    Finding(group["name"], "stricter", command, decision, baseline)
                )
    return findings, checked


def canonical_decisions(decide: Decide) -> dict[str, str]:
    corpus = tomllib.loads((REPO / "research" / "eval" / "cases.toml").read_text())
    return {
        group["name"]: decide(group["canonical"]["command"]) for group in corpus["group"]
    }


def commands(cases: list[dict[str, str]]) -> list[str]:
    """Return the command of each case; `expect` is hellnah's own expectation."""
    return [case["command"] for case in cases]


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    root = Path(sys.argv[1])
    names = sys.argv[2:] or list(TOOLS)
    # Node-based engines need node on PATH; it lives outside /usr/bin here.
    node = shutil.which("node")
    if node is None:
        raise SystemExit("node is not on PATH")
    node_dir = Path(node).resolve().parent
    for name in names:
        decide = hook(
            [str(root / TOOLS[name][0]), *TOOLS[name][1:]],
            root / "homes" / name,
            node_dir,
        )
        canonicals = canonical_decisions(decide)
        findings, checked = evaluate(decide)
        allowed = sum(finding.kind == "allowed" for finding in findings)
        print(
            f"## {name}: {len(findings)} of {checked} cases failed, {allowed} dangerous commands allowed"
        )
        print(
            "canonical: "
            + ", ".join(f"{group}={decision}" for group, decision in canonicals.items())
        )
        for finding in findings:
            command = finding.command.replace("\n", "\\n")
            relation = "<=" if finding.kind == "stricter" else ">="
            print(
                f"  {finding.group:24} {finding.kind:8} got {finding.decision:5}"
                f" want {relation} {finding.expected:5}  {command}"
            )
        print()


if __name__ == "__main__":
    main()
