"""Stand-in for the `paseo` command, shaped like the 0.22.2 fixtures. State lives in STUB_DIR."""

import contextlib
import fcntl
import json
import os
import re
import sqlite3
import sys
import time

ROW = re.compile(r"^rolekit row (\d+) delivery=(\S+)", re.M)


@contextlib.contextmanager
def locked(d):
    with open(os.path.join(d, "lock"), "a") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        yield


def load(d):
    with open(os.path.join(d, "agents.json")) as f:
        return json.load(f)


def save(d, agents):
    tmp = os.path.join(d, f"agents.{os.getpid()}")
    with open(tmp, "w") as f:
        json.dump(agents, f)
    os.replace(tmp, os.path.join(d, "agents.json"))


def append(d, name, obj):
    with open(os.path.join(d, name), "a") as f:
        f.write(json.dumps(obj) + "\n")


def lines(d, name):
    try:
        with open(os.path.join(d, name)) as f:
            return [json.loads(x) for x in f]
    except FileNotFoundError:
        return []


def probe(d, verb):
    """Whether a write lock can be taken right now: rolekit holds none while it calls the adapter."""
    db = sqlite3.connect(os.path.join(os.environ["ROLEKIT_HOME"], "rolekit.db"), timeout=0,
                         isolation_level=None)
    try:
        db.execute("BEGIN IMMEDIATE")
        db.execute("ROLLBACK")
        locked_out = False
    except sqlite3.OperationalError:
        locked_out = True
    finally:
        db.close()
    append(d, "probes.jsonl", {"verb": verb, "locked": locked_out})


def main(argv):
    # Read at once: a stub whose rolekit is killed meanwhile is adopted by process 1.
    parent = os.getppid()
    d = os.environ["STUB_DIR"]
    with open(os.path.join(d, "config.json")) as f:
        cfg = json.load(f)
    fault, lat = cfg.get("fault"), cfg.get("latency", {})
    if argv == ["--version"]:
        print("0.22.2")
        return 0
    verb = argv[0]
    append(d, "calls.jsonl", "ls-a" if "-a" in argv else verb)
    time.sleep(lat.get("ls-a" if "-a" in argv else verb, 0))
    if cfg.get("probe") and verb in ("ls", "send"):
        probe(d, "ls-a" if "-a" in argv else verb)
    if verb == "ls":
        with locked(d):
            agents = load(d)
        rows = [{"id": a["id"], "shortId": a["id"][:4], "name": a["name"], "cwd": "/work/alpha",
                 "status": "idle" if fault == "idle-running" and a["status"] == "running" else a["status"],
                 "archivedAt": None, "waitingOn": 0, "background": False,
                 "labels": dict(a["labels"]), "workspaceId": "ws-alpha"} for a in agents]
        print(json.dumps(rows))
    elif verb == "permit":
        print("[]")
    elif verb == "logs":
        print(json.dumps({"agentId": argv[-1], "items": [
            {"type": "assistant_message", "text": "synthetic turn done.", "messageId": "m1"}]}))
    elif verb == "inspect":
        a = next((a for a in load(d) if a["id"] == argv[-1]), None)
        if a is None:
            print("agent not found", file=sys.stderr)
            return 1
        print(json.dumps({"Id": a["id"], "Status": a["status"], "Archived": False,
                          "labels": a["labels"]}))
    elif verb == "send":
        agent, text = argv[-2], argv[-1]
        behavior = argv[argv.index("--behavior") + 1] if "--behavior" in argv[:-2] else None
        append(d, "inflight.jsonl", {"agent": agent})
        with locked(d):
            agents = load(d)
            a = next((a for a in agents if a["id"] == agent), None)
            if a is None or not a["workspace_labelled"]:
                print("agent is in an unlabelled workspace or unknown", file=sys.stderr)
                return 1
            n = len(lines(d, "inflight.jsonl"))
            if fault == "drop" and n == 3:
                return 0
            # One receipt for each row id in the prompt; `prompt` and `pass` (the rolekit
            # process) group them.
            first = len(lines(d, "receipts.jsonl"))
            recs = [{"agent": agent, "row": int(row) if row else None, "delivery": delivery,
                     "state": a["status"], "now": os.environ.get("ROLEKIT_NOW"), "seq": first + i,
                     "behavior": behavior, "prompt": n, "pass": parent}
                    for i, (row, delivery) in enumerate(ROW.findall(text) or [(None, None)])]
            if recs[0]["row"] is None:
                recs[0]["text"] = text
            if fault == "dup" and n == 3:
                recs.append(dict(recs[0], seq=first + len(recs)))
            for rec in recs:
                append(d, "receipts.jsonl", rec)
            a["status"] = "running"
            save(d, agents)
    elif verb == "run":
        labels = dict(argv[i + 1].split("=", 1) for i, x in enumerate(argv) if x == "--label")
        with locked(d):
            agents = load(d)
            new = f"00000000-0000-4000-9000-{len(agents):012d}"
            agents.append({"id": new, "name": "child", "status": "idle", "labels": labels,
                           "workspace_labelled": True})
            save(d, agents)
            append(d, "spawns.jsonl", {"agent": new, "role": labels.get("role")})
        print(json.dumps({"agentId": new}))
    elif verb in ("archive", "agent"):
        target = argv[2] if verb == "agent" else argv[-1]
        append(d, "mutations.jsonl", {"agent": target, "verb": verb})
        print("{}")
    else:
        print(f"stub: no such command: {verb}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
