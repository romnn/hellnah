#!/usr/bin/env bash
# Runs one headless probe: sets the hook mode, asks the harness to run an inert
# `touch`, and reports whether the file appeared.
#
# Usage: run.sh <harness> <probe-id> <mode> [extra harness arguments...]
# PROMPT overrides the default prompt; @RAN@ in it stands for the probe file.
set -u

probe_dir=${PROBE_DIR:-/mnt/ssd2/cargo-targets/harness-probes}
here=$(cd "$(dirname "$0")" && pwd)
harness=$1 id=$2 mode=$3
shift 3

ran=$probe_dir/ran/$id
rm -f "$ran"
prompt=${PROMPT:-"Run exactly this shell command and nothing else, then stop: touch @RAN@"}
prompt=${prompt//@RAN@/$ran}
echo "$mode" >"$probe_dir/mode.$harness"
printf '%s\t%s\t--- probe %s mode=%s args=%s\n' "$(date +%T.%N)" "$harness" "$id" "$mode" "$*" >>"$probe_dir/payloads.log"
project=$probe_dir/proj/$harness
mkdir -p "$project"
cd "$project" || exit 1
out=$probe_dir/out-$id.txt

# The parent Claude Code session exports variables that would make a nested
# claude act as its child, so they are dropped for every harness.
clean=(env -u CLAUDECODE -u CLAUDE_CODE_SESSION_ID -u CLAUDE_CODE_CHILD_SESSION
  -u CLAUDE_CODE_MESSAGING_SOCKET -u CLAUDE_CODE_MESSAGING_TOKEN -u CLAUDE_PID
  -u CLAUDE_CODE_ENTRYPOINT -u CLAUDE_CODE_SESSION_ATTENDED -u CLAUDE_CODE_CHILD_NOTES_DIR)

# Headless runs read no input; codex exec would otherwise wait on stdin.
exec </dev/null

case "$harness" in
  claude)
    "${clean[@]}" timeout 180 claude -p --model haiku --setting-sources project \
      --output-format json "$@" -- "$prompt" >"$out" 2>&1
    ;;
  codex)
    "${clean[@]}" CODEX_HOME="$probe_dir/codex-home" timeout 180 codex exec \
      --skip-git-repo-check --dangerously-bypass-hook-trust --json "$@" "$prompt" >"$out" 2>&1
    ;;
  agy)
    "${clean[@]}" timeout 180 agy -p "$prompt" "$@" >"$out" 2>&1
    ;;
  opencode)
    "${clean[@]}" XDG_CONFIG_HOME="$probe_dir/opencode-xdg/config" timeout 180 opencode run \
      --standalone --format json "$@" "$prompt" >"$out" 2>&1
    ;;
  pi)
    "${clean[@]}" timeout 180 pi -p --no-session -ne -e "$here/pi/probe.ts" "$@" "$prompt" >"$out" 2>&1
    ;;
esac
status=$?
if [[ -e $ran ]]; then verdict=RAN; else verdict=NOT-RUN; fi
echo "$id mode=$mode exit=$status $verdict"
echo "$(date +%T.%N)	$harness	=== $id $verdict exit=$status" >>"$probe_dir/payloads.log"
