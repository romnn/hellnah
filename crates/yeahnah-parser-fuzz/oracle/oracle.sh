#!/bin/bash
# Reads NUL-terminated shell inputs on stdin and prints one record per input, fields separated
# by \x1f and records terminated by \x1e:
#
#   1  `bash -n` status
#   2  `bash -n` message, its first line
#   3  `dash -n` status
#   4  `zsh -n` status
#   5  bash-oracle status
#   6  bash-oracle's s-expressions, one line per complete command
#
# A status of 124 means the shell ran past the time limit; bash 5.2 loops forever on some
# inputs, and a parse takes milliseconds.
# `--` keeps an input that starts with `-` or `+` from reading as an option.
# No shell runs an input: `-n` and bash-oracle only parse it.
# This script still runs only inside the offline oracle container, never on the host.
set -u

while IFS= read -r -d '' src; do
  message=$(timeout 2 bash -n -c -- "$src" 2>&1 </dev/null)
  bash_status=$?
  timeout 2 dash -n -c -- "$src" >/dev/null 2>&1 </dev/null
  dash_status=$?
  timeout 2 zsh -n -c -- "$src" >/dev/null 2>&1 </dev/null
  zsh_status=$?
  tree=$(timeout 2 bash-oracle -e "$src" 2>/dev/null </dev/null)
  oracle_status=$?
  printf '%s\x1f%s\x1f%s\x1f%s\x1f%s\x1f%s\x1e' \
    "$bash_status" "${message%%$'\n'*}" "$dash_status" "$zsh_status" "$oracle_status" "$tree"
done
