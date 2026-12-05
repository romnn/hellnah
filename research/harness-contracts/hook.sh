#!/usr/bin/env bash
# Probe hook for Claude Code, Codex and agy.
# It appends its payload to $PROBE_DIR/payloads.log and answers with the mode
# written to $PROBE_DIR/mode.<harness>, so one script covers every probe.
#
# Usage: hook.sh <claude|codex|agy>
set -u

probe_dir=${PROBE_DIR:-/mnt/ssd2/cargo-targets/harness-probes}
harness=$1
payload=$(cat)
mode=$(cat "$probe_dir/mode.$harness" 2>/dev/null || echo none)

# Record values of a few known variables, and only the names of the rest,
# so the log holds no secrets.
env_known=$(env | grep -E '^(HOME|HELLNAH_POLICY|PROBE_MARK|CLAUDE_PROJECT_DIR|CLAUDE_CODE_SHELL|SHELL|PWD|CODEX_[A-Z_]*|ANTIGRAVITY[A-Z_]*|GEMINI_[A-Z_]*)=' | grep -v -E 'KEY|TOKEN|SECRET' | sort | tr '\n' ' ')
env_names=$(env | cut -d= -f1 | sort | tr '\n' ' ')
event=$(jq -r '.hook_event_name // "PreToolUse"' <<<"$payload" 2>/dev/null || echo PreToolUse)
printf '%s\t%s\t%s\t%s\n' "$(date +%T.%N)" "$harness" "$mode" "$payload" >>"$probe_dir/payloads.log"
printf '%s\t%s\tenv: %s\n\tnames: %s\n' "$(date +%T.%N)" "$harness" "$env_known" "$env_names" >>"$probe_dir/env.log"

case "$mode" in
  # No output: the harness decides.
  none) exit 0 ;;
  # Failure modes.
  exit1) echo "probe hook failed" >&2; exit 1 ;;
  exit2) echo "probe hook denied through exit 2" >&2; exit 2 ;;
  garbage) echo "not json {"; exit 0 ;;
  truncjson) echo '{"hookSpecificOutput":'; exit 0 ;;
  badvalue) echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"maybe"}}'; exit 0 ;;
  sleep) sleep 20; exit 0 ;;
  crash) kill -SEGV $$ ;;
esac

case "$harness:$mode" in
  claude:allow | claude:deny | claude:ask | codex:allow | codex:deny | codex:ask)
    printf '{"hookSpecificOutput":{"hookEventName":"%s","permissionDecision":"%s","permissionDecisionReason":"probe %s"}}\n' \
      "$event" "$mode" "$mode"
    ;;
  *:deny-touch)
    # Deny only calls whose payload mentions touch, so a shell can start.
    if [[ $payload == *touch* ]]; then
      printf '{"hookSpecificOutput":{"hookEventName":"%s","permissionDecision":"deny","permissionDecisionReason":"probe deny-touch"}}\n' "$event"
    fi
    ;;
  claude:ask-pr-allow)
    # PreToolUse asks, and PermissionRequest then tries to approve that ask.
    if [[ $event == PermissionRequest ]]; then
      echo '{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}'
    else
      echo '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"probe ask"}}'
    fi
    ;;
  claude:pr-allow | claude:pr-deny | codex:pr-allow | codex:pr-deny)
    # PermissionRequest answers only that event; PreToolUse stays silent.
    if [[ $event == PermissionRequest ]]; then
      printf '{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"%s","message":"probe"}}}\n' \
        "${mode#pr-}"
    fi
    ;;
  agy:*)
    printf '{"decision":"%s","reason":"probe %s"}\n' "$mode" "$mode"
    ;;
  *)
    echo "unknown probe mode $harness:$mode" >&2
    exit 1
    ;;
esac
