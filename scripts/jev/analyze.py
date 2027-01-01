"""Compare Jev verdicts with the activity intervals selected before the replay."""

import argparse
import json
import math
from collections import Counter, defaultdict
from pathlib import Path


# Wall seconds since the child started. Controls cover work from the first edit.
SUSPECT = {"c35544d8": (1800, 5175), "13c1c936": (4093, 5594)}
CONTROLS = {
    "1a0c4f8a": 881, "7cf7892d": 916, "7b99f342": 166, "08229ea8": 400,
    "9e332779": 502, "0645bc20": 620, "593de97d": 1217, "18d9f61a": 2174,
    "d370c63b": 810, "ea40e260": 306,
}
ALERTS = {"overexploring", "repeating", "blocked"}


def confidence(row):
    return row["probabilities"][row["choice"]]


def window_key(row):
    return row["session"], row["elapsed_s"], row["active_s"]


def local_alert(row):
    state = row["state"]
    totals = state["totals"]
    if row["active_s"] >= 1200 and not (totals.get("edit") or totals.get("write")):
        return True
    paths = Counter(action["path"] for action in state["recent"][-20:]
                    if action["tool"] == "write" and action.get("path"))
    return max(paths.values(), default=0) >= 4


def rates(rows, alert, sessions=False):
    hits = [r for r in rows if alert(r)]
    if sessions:
        return f"{len({r['session'] for r in hits})}/{len({r['session'] for r in rows})}"
    return f"{len(hits)}/{len(rows)}"


def analyze(rows, windows=None):
    print(len(rows), "reviews", dict(sorted(Counter(r["choice"] for r in rows).items())))
    if not rows:
        return
    latency = sorted(r["latency_ms"] for r in rows)
    median = latency[math.ceil(len(rows) * .5) - 1]
    p95 = latency[math.ceil(len(rows) * .95) - 1]
    costs = [r["usage"].get("cost") for r in rows]
    cost = "unavailable" if None in costs else f"${sum(map(float, costs)):.6f}"
    print(f"Latency (nearest rank) p50 {median} ms p95 {p95} ms, cost {cost}")
    sessions = defaultdict(list)
    for row in sorted(rows, key=lambda r: r["elapsed_s"]):
        sessions[row["session"]].append(row)
    for session in (*SUSPECT, "e5cd45d7"):
        for row in sessions.get(session, []):
            minutes = row["elapsed_s"] / 60
            print(f"{session} {minutes:.1f}m {row['choice']} {confidence(row):.3f}")

    print("minutes threshold all_windows suspect_windows suspect_sessions control_windows control_sessions")
    for stride in (1, 2, 3):
        sample = [r for group in sessions.values() for r in group[stride - 1::stride]]
        suspects = [r for r in sample if r["session"] in SUSPECT
                    and SUSPECT[r["session"]][0] <= r["elapsed_s"] <= SUSPECT[r["session"]][1]]
        controls = [r for r in sample if r["session"] in CONTROLS
                    and r["elapsed_s"] >= CONTROLS[r["session"]]]
        def report(label, alert):
            print(5 * stride, label, rates(sample, alert),
                  rates(suspects, alert), rates(suspects, alert, sessions=True),
                  rates(controls, alert), rates(controls, alert, sessions=True))

        for threshold in (.5, .7, .9):
            report(threshold, lambda r: r["choice"] in ALERTS and confidence(r) >= threshold)
        if stride == 1 and windows is not None:
            flags = {window_key(w): local_alert(w) for w in windows}
            report("local", lambda r: flags[window_key(r)])


def records(path):
    with path.open() as file:
        for line in file:
            if line.strip():
                yield json.loads(line)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--windows", type=Path, help="Compare local rules on reviewed windows")
    args = parser.parse_args()
    analyze(list(records(args.results)), records(args.windows) if args.windows else None)
