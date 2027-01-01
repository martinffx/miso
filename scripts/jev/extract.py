"""Replay local Keymaker logs. Only the state field may be sent for review."""
from collections import Counter, deque
from datetime import datetime
import json
from pathlib import Path
import re
import sys


def timestamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00")).timestamp()


CREATED_BY = timestamp("2027-01-01T11:34:00Z")
FREEZE = timestamp("2027-01-01T11:45:00Z")


def relative_path(raw, root):
    try:
        path = Path(json.loads(raw)["path"])
        if path.is_absolute():
            path = path.relative_to(root)
    except (ValueError, KeyError, TypeError):
        return None
    if ".." in path.parts or not re.fullmatch(r"[A-Za-z0-9._/-]{1,180}", str(path)):
        return None
    if len(path.parts) >= 3 and path.parts[0] == ".worktrees":
        path = Path(*path.parts[2:])
    if any(part.startswith(".") or part.lower() in {"credentials", "auth.json", "secrets"}
           for part in path.parts):
        return None
    return str(path)


def windows(rows):
    events = iter(rows)
    created = next(events)["event"]
    session = created["id"][:8]
    root = created["origin"]["workspace_root"]
    task = created["kind"]["Delegated"]["label"].splitlines()[0][:120]
    start = timestamp(created["created_at"])
    active = 0
    streaming = None
    settled = set()
    totals = Counter()
    recent = deque(maxlen=20)
    due = 300
    for row in events:
        now = timestamp(row["at"])
        if now > FREEZE:
            break
        event = row["event"]
        if "AssignmentOpened" in event:
            active, streaming, due = 0, None, 300
            totals.clear()
            recent.clear()
            continue
        elapsed = int(now - start)
        tool = event.get("item", {}).get("Tool")
        if tool:
            result = tool["lifecycle"].get("Exec", {}).get("Settled", {}).get("result")
            if result is None or tool["id"] in settled:
                continue
            settled.add(tool["id"])
            name = tool["name"]
            if name not in {"shell", "read", "write", "edit", "skill", "todo"}:
                name = "other"
            status = result["status"]
            if status not in {"completed", "failed", "denied", "interrupted", "cancelled"}:
                status = "unknown"
            action = {"tool": name, "status": status, "at_s": elapsed}
            if name in {"read", "write", "edit"}:
                path = relative_path(tool["input"], root)
                if path:
                    action["path"] = path
            totals[name] += 1
            recent.append(action)
        assistant = event.get("turn", {}).get("Assistant")
        if not assistant:
            continue
        if assistant["status"] == "Streaming":
            if streaming is None:
                streaming = now
            continue
        if streaming is not None:
            active += max(0, now - streaming)
            streaming = None
        if assistant["status"] == "AwaitingToolResponse" and active >= due:
            timing = {"elapsed_s": elapsed, "active_s": int(active)}
            state = {"task": task, **timing, "totals": dict(totals), "recent": list(recent)}
            yield {"session": session, **timing, "state": state}
            # A single long response permits only one review at its boundary.
            due = (int(active) // 300 + 1) * 300


def main():
    root = Path.home() / ".config/miso/sessions"
    sessions = sampled = count = 0
    for file in sorted(root.glob("*/*/children/*.jsonl")):
        with file.open() as log:
            first = json.loads(next(log))
            created = first["event"]
            if created["kind"].get("Delegated", {}).get("definition") != "keymaker":
                continue
            if timestamp(created["created_at"]) > CREATED_BY:
                continue
            rows = [first]
            for line in log:
                if not line.endswith("\n"):
                    break
                row = json.loads(line)
                if timestamp(row["at"]) > FREEZE:
                    break
                rows.append(row)
        if not any("deepseek" in row["event"].get("model", "") for row in rows):
            continue
        sessions += 1
        samples = list(windows(rows))
        sampled += bool(samples)
        count += len(samples)
        for sample in samples:
            print(json.dumps(sample))
    print(f"{sessions} sessions, {sampled} sampled, {count} windows", file=sys.stderr)


if __name__ == "__main__":
    main()
