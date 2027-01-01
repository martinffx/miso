import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import judge


class ReplayTest(unittest.TestCase):
    def test_focused_summary_distinguishes_edits_from_full_writes(self):
        state = dict(task="Implement parser", active_s=1200, elapsed_s=1800,
                     totals={"write": 4, "edit": 1, "other": 1}, recent=[
                         dict(tool="write", status="completed", path="src/a", at_s=300),
                         dict(tool="write", status="completed", path="src/a", at_s=400),
                         dict(tool="write", status="completed", path="src/b", at_s=500),
                         dict(tool="edit", status="failed", path="src/a", at_s=600),
                     ])
        original = json.loads(judge.body_for(state))
        focused = json.loads(judge.body_for(state, focused=True))
        self.assertNotEqual(original["questions"], focused["questions"])
        self.assertEqual(json.loads(original["state"]), state)
        self.assertEqual(json.loads(focused["state"])["summary"], {
            "active_minutes": 20, "recent_span_minutes": 5,
            "recent_max_full_writes_per_path": 2, "total_edit_write_attempts": 5,
            "recent_failures": 1,
        })

    def test_preview_send_resume(self):
        state = dict(task="Check parser", active_s=300, elapsed_s=310,
                     totals={"read": 1}, recent=[dict(tool="read", at_s=90,
                     status="completed", path="src/parser.rs")])
        row = dict(session="12345678", elapsed_s=310, active_s=300, state=state)
        with tempfile.TemporaryDirectory() as folder, patch("judge.post") as post:
            windows = Path(folder) / "windows"
            results = Path(folder) / "results"
            windows.write_text((json.dumps(row) + "\n") * 2)
            args = [str(windows), str(results)]
            self.assertEqual(judge.main(args), 0)
            post.assert_not_called()
            self.assertFalse(results.exists())
            answer = dict(type="choice", choice="progressing", probabilities={"progressing": .92})
            usage = {"cost": .000023}
            post.return_value = dict(answers={"progress": answer}, usage=usage)
            with patch.dict("os.environ", OPENROUTER_API_KEY="test"):
                self.assertEqual(judge.main(args + ["--send"]), 0)
                self.assertEqual(judge.main(args + ["--send"]), 0)
            post.assert_called_once()
            body = json.loads(post.call_args.args[0])
            self.assertEqual(json.loads(body["state"]), state)
            self.assertEqual(body["questions"]["progress"]["type"], "choice")
            record = json.loads(results.read_text())
            self.assertEqual(record["usage"], usage)
            self.assertEqual(record["choice"], "progressing")
            self.assertEqual(record["session"], row["session"])
            with self.assertRaisesRegex(ValueError, "separate results"):
                judge.main(args + ["--focused"])
            focused = Path(folder) / "focused"
            with patch.dict("os.environ", OPENROUTER_API_KEY="test"):
                self.assertEqual(judge.main([str(windows), str(focused), "--focused", "--send"]), 0)
            self.assertNotEqual(json.loads(focused.read_text())["hash"], record["hash"])
            self.assertEqual(json.loads(post.call_args.args[0])["questions"]["progress"], judge.FOCUSED)

    def test_reject_raw_fields_and_absolute_paths(self):
        for action in [dict(command="secret"), dict(path="/outside"), dict(path="../x")]:
            with self.assertRaises(ValueError):
                judge.body_for(dict(task="Task", active_s=300, elapsed_s=310,
                                    totals={}, recent=[dict(tool="read", status="completed",
                                                           at_s=10, **action)]))

    def test_retry_only_rate_limits(self):
        with patch("judge.http.client.HTTPSConnection") as connection, patch("judge.time.sleep"):
            response = connection.return_value.getresponse.return_value
            response.status = 429
            response.getheader.return_value = "1"
            with self.assertRaisesRegex(RuntimeError, "429"):
                judge.post(b"{}", "test")
            self.assertEqual(connection.call_count, 3)
            response.status = 302
            with self.assertRaisesRegex(RuntimeError, "302"):
                judge.post(b"{}", "test")
            self.assertEqual(connection.call_count, 4)
