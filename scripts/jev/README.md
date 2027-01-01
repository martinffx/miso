# Replay subagent progress checks

Use the **local rule every five active minutes in observation mode**. It caught both
suspected stalls and flagged 16 of 32 sampled sessions. Review the alerts before
enabling nudges or automatic stops. Jev at 0.7 remains an exploratory comparison.

## Reproduce the replay

Run from the repository root with Python 3.11+ for ISO timestamps with variable
fractional precision. The scripts use the standard library. The
extractor reads `~/.config/miso/sessions/*/*/children/*.jsonl`. The time cutoffs
and evaluation intervals refer to one local dataset. Other logs will yield
different coverage.

```sh
python3 -B -m unittest discover -s scripts/jev
work=$(mktemp -d)
python3 -B scripts/jev/extract.py > "$work/windows"
python3 -B scripts/jev/judge.py "$work/windows" "$work/baseline"
less "$work/windows"
```

The dry run validates the windows and counts pending requests. Inspect the task
labels and paths for sensitive information before sending. Each paid request
sends OpenRouter the short task label, timing, tool totals and up to 20 recent
actions with outcomes and filtered relative paths. Commands, output, file contents,
reasoning and session IDs stay local. The focused run adds derived activity counts.
Set `OPENROUTER_API_KEY` or use the macOS fallback in
`~/Library/Application Support/miso/auth.json`.

```sh
python3 -B scripts/jev/judge.py "$work/windows" "$work/baseline" --send
python3 -B scripts/jev/analyze.py "$work/baseline" --windows "$work/windows"
python3 -B scripts/jev/judge.py "$work/windows" "$work/focused" --focused --send
python3 -B scripts/jev/analyze.py "$work/focused" --windows "$work/windows"
```

Use `--limit 1` with `--send` for one paid check. Reuse each variant's results
file to resume. Keep the directory private and outside the repository.

## Sample and results

The extractor found 44 DeepSeek Keymaker logs created by 11:34 UTC on
2027-01-01. It included events through 11:45 UTC. Thirty-two sessions yielded
298 windows. Twelve never reached a checkpoint. The extractor sums assistant
streaming time per assignment and samples at the next tool boundary after each
five-minute mark. Long responses can cross several marks. Follow-up assignments
keep the original task label. Timelines use wall minutes from session start,
including idle intervals. The 10- and 15-minute simulations take every second
or third checkpoint per session.

We selected two suspected stalls before replay, covering 14 windows. Ten
successful sessions served as controls. Eight had checkpoints after the first
edit, yielding 14 control windows. These intervals approximate progress. Windows
from the same run overlap and the remaining windows lack labels.

| Five-minute check | All alerts | Suspect alerts | Control alerts | Replay cost | USD per active hour |
|---|---:|---:|---:|---:|---:|
| Local rule | 100/298 | 12/14 | 0/14 | $0 | $0 |
| Baseline Jev at 0.7 | 0/298 | 0/14 | 0/14 | $0.011362 | $0.00046 |
| Focused Jev at 0.7 | 148/298 | 12/14 | 0/14 | $0.012007 | $0.00048 |

The local rule flags 20 active minutes with no edit or write attempt in the
assignment, or four full writes to one path in the latest 20 actions. Shell
edits are invisible. It first flagged the session cache at 24.3 minutes, the
session picker at 25.5 and the TUI rewrite cycle at 81.9.

After seeing the baseline, we refined the question on the same sample.
Focused Jev flagged 21 sessions at 0.7. It flagged the cache at 9.4 minutes,
the picker at 14.5 and repeated TUI writes at 81.9. It also flagged
exploration before the first edit in two successful runs, ACP at 11.8 minutes
(0.92) and the sessions command at 12.7 (0.87). Those possible false positives fall
outside the control intervals. A 0.9 threshold or a 15-minute cadence missed
the rewrite episode. Validate on fresh, independently labelled runs before
using confidence to intervene.

Both runs used `typesafe/jev-1.16-20261216` via a moving alias. Hourly estimates
assume 12 checks at the observed mean cost. Median and 95th percentile latency
were 295 and 454 ms for baseline, 275 and 425 ms for focused.
