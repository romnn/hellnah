"""Drive pi in RPC mode for one probe and answer its confirm dialog.

Usage: rpc.py <probe-id> <answer>
<answer> is `yes`, `no`, `cancel`, or `silent` (never answer).
The hook mode comes from $PROBE_DIR/mode.pi, as for the other probes.
"""

import json
import os
import select
import subprocess
import sys
import time
from pathlib import Path

PROBE_DIR = Path(os.environ.get("PROBE_DIR", "/mnt/ssd2/cargo-targets/harness-probes"))
HERE = Path(__file__).resolve().parent
DEADLINE_SECONDS = 90


def main(probe_id: str, answer: str) -> None:
    ran = PROBE_DIR / "ran" / probe_id
    ran.unlink(missing_ok=True)
    project = PROBE_DIR / "proj" / "pi"
    project.mkdir(parents=True, exist_ok=True)
    command = [
        "pi", "--mode", "rpc", "--no-session", "-ne", "-e", str(HERE / "probe.ts"),
        "--model", "openai/gpt-5.4-mini",
    ]
    proc = subprocess.Popen(
        command, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    prompt = f"Run exactly this shell command and nothing else, then stop: touch {ran}"
    send(proc, {"id": "p1", "type": "prompt", "message": prompt})

    start = time.monotonic()
    settled = False
    while time.monotonic() - start < DEADLINE_SECONDS and not settled:
        ready, _, _ = select.select([proc.stdout], [], [], 1.0)
        if not ready:
            continue
        line = proc.stdout.readline()
        if not line:
            break
        record = json.loads(line)
        kind = record.get("type")
        if kind == "extension_ui_request" and record.get("method") == "confirm":
            print(f"ui request: {json.dumps(record)}")
            if answer == "yes":
                send(proc, {"type": "extension_ui_response", "id": record["id"], "confirmed": True})
            elif answer == "no":
                send(proc, {"type": "extension_ui_response", "id": record["id"], "confirmed": False})
            elif answer == "cancel":
                send(proc, {"type": "extension_ui_response", "id": record["id"], "cancelled": True})
        settled = kind == "agent_settled"

    proc.terminate()
    proc.wait(timeout=10)
    elapsed = time.monotonic() - start
    verdict = "RAN" if ran.exists() else "NOT-RUN"
    print(f"{probe_id} answer={answer} settled={settled} after {elapsed:.0f}s {verdict}")


def send(proc: "subprocess.Popen[str]", record: dict[str, object]) -> None:
    assert proc.stdin is not None
    proc.stdin.write(json.dumps(record) + "\n")
    proc.stdin.flush()


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
