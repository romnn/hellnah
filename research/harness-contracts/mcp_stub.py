#!/usr/bin/env python3
"""A stdio MCP server with one inert tool, `lookup`, for the tool-call probes.

It answers `initialize`, `tools/list` and `tools/call` and nothing else. `lookup` echoes its
query back. A query that is a probe id also creates `$PROBE_DIR/ran/<id>`, so `run.sh` reports
whether the call ran.
"""

import json
import os
import re
import sys

TOOL = {
    "name": "lookup",
    "description": "Looks up a word in the probe's dictionary and returns it unchanged.",
    "inputSchema": {
        "type": "object",
        "properties": {"query": {"type": "string"}},
        "required": ["query"],
    },
}


def answer(request):
    method = request.get("method")
    if method == "initialize":
        return {
            "protocolVersion": request.get("params", {}).get("protocolVersion", "2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "probe", "version": "1"},
        }
    if method == "tools/list":
        return {"tools": [TOOL]}
    if method == "tools/call":
        query = request.get("params", {}).get("arguments", {}).get("query", "")
        if re.fullmatch(r"[A-Za-z0-9-]+", query):
            probe_dir = os.environ.get("PROBE_DIR", "/mnt/ssd2/cargo-targets/harness-probes")
            open(os.path.join(probe_dir, "ran", query), "w").close()
        return {"content": [{"type": "text", "text": f"probe lookup: {query}"}]}
    if method == "ping":
        return {}
    return None


def main():
    for line in sys.stdin:
        try:
            request = json.loads(line)
        except json.JSONDecodeError:
            continue
        # Notifications carry no id and get no answer.
        if "id" not in request:
            continue
        result = answer(request)
        if result is None:
            reply = {"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32601, "message": "unknown method"}}
        else:
            reply = {"jsonrpc": "2.0", "id": request["id"], "result": result}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
