#!/usr/bin/env bash
# Fails when a tracked .rs file is over the hard limit and not allowlisted; warns over the target.
# See ADR-0003. Each allowlist line is "<max lines> <path>": a listed file may not grow past its
# recorded size, and the list only shrinks: a file under its recorded size fails until the entry
# is lowered, so headroom from a shrink cannot be spent on growth. Remove a file once it is under
# the limit.
set -euo pipefail
cd "$(dirname "$0")/.."

limit=1000
target=500
allowlist=scripts/file-size-allowlist

fail=0
while read -r lines file; do
  max=$(awk -v f="$file" '$2 == f { print $1 }' "$allowlist")
  if [[ -n "$max" ]]; then
    if (( lines <= limit )); then
      echo "error: $file is under $limit lines; remove it from $allowlist" >&2
      fail=1
    elif (( lines > max )); then
      echo "error: $file grew to $lines lines (allowlisted at $max)" >&2
      fail=1
    elif (( lines < max )); then
      echo "error: $file shrank to $lines lines; lower its entry in $allowlist from $max" >&2
      fail=1
    else
      echo "allowlisted: $file ($lines of $max lines)"
    fi
  elif (( lines > limit )); then
    echo "error: $file has $lines lines (limit $limit)" >&2
    fail=1
  elif (( lines > target )); then
    echo "warning: $file has $lines lines (target $target)"
  fi
done < <(git ls-files -z '*.rs' | xargs -0 wc -l | awk '$2 != "total"')

exit $fail
