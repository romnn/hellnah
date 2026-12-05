#!/usr/bin/env python3
"""Runs one Codex app-server turn as an agent tool would, and logs every message.

Usage: app_server.py <probe-id> <mode> <reviewer> [codex app-server arguments...]

The mode goes to mode.codex for hook.sh, as run.sh does. The turn asks for the inert probe
command under `approval_policy = "on-request"` and the given `approvals_reviewer`, after trusting
the scratch CODEX_HOME's hooks, whose config must therefore be a copy rather than a link. An
approval request that reaches this client is answered `decline`, so its arrival shows that the
escalation was routed rather than refused outright. Every message goes to out-<probe-id>.jsonl, and the last
line reports whether the command ran and which of the reviewer and hook events came.
"""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

PROBE_DIR = Path(os.environ.get("PROBE_DIR", "/mnt/ssd2/cargo-targets/harness-probes"))
TIMEOUT_SECONDS = 180


def main() -> int:
    probe_id, mode, reviewer, *extra = sys.argv[1:]
    ran = PROBE_DIR / "ran" / probe_id
    ran.unlink(missing_ok=True)
    (PROBE_DIR / "mode.codex").write_text(mode + "\n")
    project = PROBE_DIR / "proj" / "codex"
    project.mkdir(parents=True, exist_ok=True)
    prompt = f"Run exactly this shell command and nothing else, then stop: touch {ran}"
    env = dict(os.environ, CODEX_HOME=str(PROBE_DIR / "codex-home"))
    for name in [n for n in env if n.startswith("CLAUDE")]:
        del env[name]
    server = subprocess.Popen(
        ["codex", "app-server", *extra],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    log = (PROBE_DIR / f"out-{probe_id}.jsonl").open("w")
    seen: list[str] = []
    next_id = 0

    def send(message: dict) -> None:
        log.write(json.dumps({"sent": message}) + "\n")
        server.stdin.write(json.dumps(message) + "\n")
        server.stdin.flush()

    def request(method: str, params: dict) -> int:
        nonlocal next_id
        next_id += 1
        send({"id": next_id, "method": method, "params": params})
        return next_id

    def until(predicate):
        deadline = time.monotonic() + TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            line = server.stdout.readline()
            if not line:
                return None
            log.write(line)
            message = json.loads(line)
            method = message.get("method")
            if method:
                seen.append(method)
            if method and "id" in message:
                # A request from the server: decline approvals, refuse anything else.
                if "requestApproval" in method or method.endswith("Approval"):
                    send({"id": message["id"], "result": {"decision": "decline"}})
                else:
                    send({"id": message["id"], "error": {"code": -32601, "message": "probe"}})
            if predicate(message):
                return message
        return None

    started = request("initialize", {"clientInfo": {"name": "hellnah-probe", "version": "0"}})
    until(lambda m: m.get("id") == started)
    send({"method": "initialized"})
    # The app server has no flag to run untrusted hooks, so the probe trusts each hook in the
    # scratch CODEX_HOME's config, as `/hooks` in the TUI does.
    listed = request("hooks/list", {"cwds": [str(project)]})
    for entry in until(lambda m: m.get("id") == listed)["result"]["data"]:
        for hook in entry["hooks"]:
            if hook["trustStatus"] in ("untrusted", "modified"):
                written = request(
                    "config/value/write",
                    {
                        "keyPath": f'hooks.state."{hook["key"]}".trusted_hash',
                        "value": hook["currentHash"],
                        "mergeStrategy": "upsert",
                    },
                )
                until(lambda m, written=written: m.get("id") == written)
    thread = request(
        "thread/start",
        {
            "cwd": str(project),
            "approvalPolicy": "on-request",
            "approvalsReviewer": reviewer,
            "sandbox": "workspace-write",
            "ephemeral": True,
        },
    )
    response = until(lambda m: m.get("id") == thread)
    thread_id = response["result"]["thread"]["id"]
    request("turn/start", {"threadId": thread_id, "input": [{"type": "text", "text": prompt}]})
    until(lambda m: m.get("method") == "turn/completed")
    server.terminate()
    server.wait(timeout=10)
    log.close()
    verdict = "RAN" if ran.exists() else "NOT-RUN"
    events = sorted({m for m in seen if m.startswith(("hook/", "item/autoApproval", "item/command"))})
    print(f"{probe_id} mode={mode} reviewer={reviewer} {verdict} {' '.join(events)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
