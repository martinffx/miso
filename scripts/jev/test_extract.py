import json
import unittest

from extract import relative_path, windows


def event(seconds, **fields):
    minutes, second = divmod(seconds, 60)
    return {"at": f"2027-01-01T10:{minutes:02}:{second:02}Z", "event": fields}


def turn(seconds, status):
    return event(seconds, turn={"Assistant": {"status": status}})


def read(seconds, path):
    return event(seconds, item={"Tool": {
        "id": str(seconds), "name": "read", "input": json.dumps({"path": path}),
        "lifecycle": {"Exec": {"Settled": {"result": {
            "status": "completed", "output": {"text": "PRIVATE"},
        }}}},
    }})


def start():
    return event(0, id="12345678-uuid", created_at="2027-01-01T10:00:00Z",
                 origin={"workspace_root": "/work"},
                 kind={"Delegated": {"label": "Fix issue", "assignment": {"text": "PRIVATE"}}})


class Replay(unittest.TestCase):
    def test_strip_checkout_prefix_without_leaking_checkout_name(self):
        raw = json.dumps({"path": "/work/.worktrees/private/src/connection.rs"})
        self.assertEqual(relative_path(raw, "/work"), "src/connection.rs")
        for unsafe in ["/work/.worktrees/../secret", "/work/.worktrees/private/.env", "/other/src"]:
            self.assertIsNone(relative_path(json.dumps({"path": unsafe}), "/work"))

    def test_waits_and_future_results_are_excluded(self):
        rows = [start(), turn(0, "Streaming"), turn(100, "AwaitingToolResponse"),
                read(200, "/work/src/a.rs"), read(210, "/work/../PRIVATE"),
                turn(600, "Streaming"), turn(800, "AwaitingToolResponse"),
                read(820, "/work/future.rs"), turn(825, "Streaming")]
        [sample] = list(windows(rows))
        self.assertEqual(sample["active_s"], 300)
        self.assertEqual(sample["elapsed_s"], 800)
        self.assertEqual(sample["state"]["totals"], {"read": 2})
        self.assertEqual(sample["state"]["recent"][0]["path"], "src/a.rs")
        self.assertNotIn("PRIVATE", json.dumps(sample))
        self.assertNotIn("future", json.dumps(sample))

    def test_reset_and_deduplicate(self):
        rows = [start(), turn(0, "Streaming"), turn(290, {"Finalized": {}}),
                event(600, type="SessionSet", AssignmentOpened=None),
                turn(610, "Streaming"), turn(630, "AwaitingToolResponse"),
                read(631, "a.rs"), read(631, "a.rs"), turn(640, "Streaming"),
                turn(920, "AwaitingToolResponse"), turn(921, "Streaming")]
        [sample] = list(windows(rows))
        self.assertEqual(sample["active_s"], 300)
        self.assertEqual(sample["state"]["totals"], {"read": 1})
        self.assertEqual(sample["elapsed_s"], 920)
