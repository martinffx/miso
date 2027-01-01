import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


def report(*rows, windows=None):
    with tempfile.TemporaryDirectory() as folder:
        results = Path(folder) / "results.jsonl"
        results.write_text("".join(json.dumps(row) + "\n" for row in rows))
        args = [sys.executable, Path(__file__).with_name("analyze.py"), results]
        if windows is not None:
            path = Path(folder) / "windows.jsonl"
            path.write_text("".join(json.dumps(row) + "\n" for row in windows))
            args.extend(["--windows", path])
        return subprocess.check_output(args, text=True)


def sample(session, elapsed, choice, confidence):
    return dict(session=session, elapsed_s=elapsed, choice=choice,
                probabilities={choice: confidence}, latency_ms=elapsed, usage={"cost": 0.00001})


class AnalysisTest(unittest.TestCase):
    def test_local_rule_uses_only_judged_windows(self):
        windows = []
        rows = []
        for session, elapsed, active, totals, paths in [
            ("c35544d8", 1800, 1200, {"read": 2}, []),
            ("c35544d8", 2100, 1199, {}, []),
            ("13c1c936", 4100, 600, {"write": 4}, ["a"] * 4),
            ("1a0c4f8a", 1300, 1200, {"edit": 1}, []),
            ("1a0c4f8a", 1600, 1500, {"write": 8}, ["a"] * 3 + ["b"] + [""] * 4),
            ("1a0c4f8a", 1900, 1800, {}, []),
        ]:
            row = sample(session, elapsed, "progressing", .95)
            row["active_s"] = active
            rows.append(row)
            recent = [dict(tool="write", path=path) for path in paths]
            windows.append(dict(session=session, elapsed_s=elapsed, active_s=active,
                                state=dict(totals=totals, recent=recent)))
        output = report(*rows[:-1], windows=windows[::-1])
        self.assertIn("5 local 2/5 2/3 2/2 0/2 0/1", output)

    def test_boundary_windows_and_per_session_cadence(self):
        output = report(
            sample("c35544d8", 5175, "repeating", .49),
            sample("1a0c4f8a", 900, "progressing", .98),
            sample("c35544d8", 1800, "overexploring", .7),
            sample("1a0c4f8a", 700, "blocked", .95),
        )
        self.assertIn("c35544d8 30.0m overexploring 0.700", output)
        self.assertIn("cost $0.000040", output)
        self.assertIn("p50 900 ms p95 5175 ms", output)
        self.assertIn("5 0.7 2/4 1/2 1/1 0/1 0/1", output)
        self.assertIn("10 0.5 0/2 0/1 0/1 0/1 0/1", output)
        self.assertIn("15 0.9 0/0 0/0 0/0 0/0 0/0", output)

    def test_missing_cost_and_low_confidence(self):
        row = sample("13c1c936", 4100, "blocked", .51)
        row["usage"] = {}
        output = report(row)
        self.assertIn("cost unavailable", output)
        self.assertIn("5 0.7 0/1 0/1 0/1 0/0 0/0", output)
