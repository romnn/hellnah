#!/bin/bash
# Reads NUL-terminated shell inputs on stdin and prints one record per input:
# fields separated by \x1f, records terminated by \x1e.
#   1-2  bash -n status and messages
#   3    dash -n status
#   4    zsh -n status
#   5-6  bash-oracle status and s-expression
#   7-8  bash `declare -f` status and output
#   9-10 zsh `functions` status and output
# It only runs inside the spike's container, which has no network.
set -u
FS=$'\x1f'
RS=$'\x1e'

# Prints the status and the combined output of a command as two fields, or
# "absent" when the image lacks the program.
run() {
  local out status
  if ! command -v "$1" >/dev/null; then
    printf 'absent%s' "$FS"
    return
  fi
  out=$(timeout 5 "$@" 2>&1 </dev/null)
  status=$?
  printf '%s%s%s' "$status" "$FS" "$out"
}

# Prints only the status of a command.
status() {
  if ! command -v "$1" >/dev/null; then
    printf 'absent'
    return
  fi
  timeout 5 "$@" >/dev/null 2>&1 </dev/null
  printf '%s' "$?"
}

while IFS= read -r -d '' src; do
  printf '%s%s' "$(run bash -n -c "$src")" "$FS"
  printf '%s%s' "$(status dash -n -c "$src")" "$FS"
  printf '%s%s' "$(status zsh -n -c "$src")" "$FS"
  printf '%s%s' "$(run bash-oracle -e "$src")" "$FS"
  # Wrapping the input in a function makes the shell print its own parse back.
  # The newline before the closing brace keeps a trailing comment or
  # here-document from swallowing it.
  printf '%s%s' "$(run bash -c 'eval "__yn() {
$1
}" && declare -f __yn' _ "$src")" "$FS"
  printf '%s%s' "$(run zsh -c 'eval "__yn() {
$1
}" && functions __yn' _ "$src")" "$RS"
done
