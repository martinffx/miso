#!/usr/bin/env bash
# Fails when a tracked .rs file is over the hard limit and not allowlisted; warns over the target.
# See ADR-0003. The allowlist only shrinks: remove a file once it is under the limit.
set -euo pipefail
cd "$(dirname "$0")/.."

limit=1000
target=500
allowlist=scripts/file-size-allowlist

fail=0
while read -r lines file; do
  allowed=0
  grep -qxF "$file" "$allowlist" && allowed=1
  if (( lines > limit )); then
    if (( allowed )); then
      echo "allowlisted: $file ($lines lines)"
    else
      echo "error: $file has $lines lines (limit $limit)" >&2
      fail=1
    fi
  elif (( allowed )); then
    echo "error: $file is under $limit lines; remove it from $allowlist" >&2
    fail=1
  elif (( lines > target )); then
    echo "warning: $file has $lines lines (target $target)"
  fi
done < <(git ls-files -z '*.rs' | xargs -0 wc -l | awk '$2 != "total"')

exit $fail
