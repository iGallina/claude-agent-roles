#!/usr/bin/env python3
"""Read-only fleet health report for live Paseo sessions. Seed of the rolekit Monitor.

    python3 scripts/fleet_health.py                      run `paseo ls --json` once, print the report
    python3 scripts/fleet_health.py --from-file ls.json  read a saved copy instead (tests)
    python3 scripts/fleet_health.py --out report.txt     also write the report to this one file

Per live session one `session` line. Per problem one line:
    SILENT <role> <id> idle <age> with running children
    UNWATCHED <child id> finished, no [watch] delivered
    PROVIDER <id> <error class>
    NOLABEL <id>

Exit codes: 0 healthy, 1 problems, 2 input unreadable, 3 output unwritable. The only command it runs is
`paseo ls --json` (30 s timeout). It never sends, archives or writes anything but --out.

What the input can show: `paseo ls --json` has no `[watch]` field and no error field. So
- Children are seen only when they carry the label `paseo.parent-agent-id`; sessions started with `paseo run` or
  profile-run carry none today. Without the label `running` and `unwatched` stay 0 and only NOLABEL can fire.
- SILENT is limited to the five manager roles (chief-of-staff, account-manager, project-manager,
  personal-assistant, sub-triage). Any other parent with running children prints no SILENT.
- A child that is idle but has `waitingOn` above 0 waits on its own children and does not count as finished.
- UNWATCHED means: a child finished inside the window and its parent has had no message since
  (`lastUserMessageAt` older than the child's `updatedAt`). This is a proxy for a missing `[watch]`, with three limits:
  a later message to the parent from anyone clears the flag (false negative); the proxy assumes a delivered
  `[watch]` moves `lastUserMessageAt` (not proved); `updatedAt` can move for other reasons than finishing
  (false alarm for up to the window).
- PROVIDER reads `lastError` (text or object) or `status: error` when the daemon supplies one. Classes:
  auth-expired, usage-limit, error. The current `paseo ls --json` supplies none, so this class stays quiet there.

Standard library only. Python 3.9 or newer.
"""
import argparse
import json
import re
import subprocess
import sys
from datetime import datetime, timedelta, timezone

PARENT_LABEL = "paseo.parent-agent-id"
FINISHED = ("idle", "closed")
MANAGERS = ("chief-of-staff", "account-manager", "project-manager", "personal-assistant", "sub-triage")
AUTH = re.compile(r"auth|expired|log ?in|unauthori[sz]ed|\b401\b", re.I)
LIMIT = re.compile(r"usage|limit|quota|rate|\b429\b", re.I)


def limits_text():
    """The exit codes and limits of the module docstring; --help reuses them as its epilog."""
    return __doc__[__doc__.index("Exit codes:"):].split("\n\nStandard library")[0]


def parse_time(value):
    if not value:
        return None
    try:
        t = datetime.fromisoformat(str(value).replace("Z", "+00:00"))
    except ValueError:
        return None
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def fmt_age(delta):
    minutes = max(int(delta.total_seconds() // 60), 0)
    if minutes < 60:
        return "%dm" % minutes
    return "%dh%02dm" % divmod(minutes, 60)


def is_live(a):
    return not a.get("archivedAt") and a.get("status") != "closed"


def error_class(a):
    err = a.get("lastError")
    if isinstance(err, dict):
        err = err.get("class") or err.get("type") or err.get("message")
    if not err:
        return "error" if a.get("status") == "error" else None
    err = str(err)
    if AUTH.search(err):
        return "auth-expired"
    if LIMIT.search(err):
        return "usage-limit"
    return "error"


def analyse(agents, now, silence_min=30, window_min=60):
    """(session lines, problem lines) for a list of `paseo ls --json` records."""
    kids = {}
    for a in agents:
        parent = (a.get("labels") or {}).get(PARENT_LABEL)
        if parent and not a.get("archivedAt"):
            kids.setdefault(parent, []).append(a)
    sessions, problems = [], []

    def unwatched(parent):
        """Children of `parent` that finished inside the window with no later message to the parent."""
        seen = parse_time(parent.get("lastUserMessageAt"))
        out = []
        for c in kids.get(parent["id"], []):
            done = parse_time(c.get("updatedAt"))
            if c.get("status") not in FINISHED or done is None or (c.get("waitingOn") or 0) > 0:
                continue
            if now - done > timedelta(minutes=window_min):
                continue
            if seen is None or seen < done:
                out.append(c)
        return out

    for a in agents:
        if not is_live(a):
            continue
        aid = a["id"]
        role = (a.get("labels") or {}).get("role") or None
        running = [c for c in kids.get(aid, []) if c.get("status") == "running"]
        late = unwatched(a)
        err = error_class(a)
        updated = parse_time(a.get("updatedAt"))
        age = now - updated if updated else timedelta(0)
        sessions.append("session %s %s idle %s running=%d unwatched=%d error=%s"
                        % (role or "none", aid, fmt_age(age), len(running), len(late), err or "none"))
        if role is None:
            problems.append("NOLABEL %s" % aid)
        if err:
            problems.append("PROVIDER %s %s" % (aid, err))
        if running and role in MANAGERS and age > timedelta(minutes=silence_min):
            problems.append("SILENT %s %s idle %s with running children" % (role, aid, fmt_age(age)))
        for c in late:
            problems.append("UNWATCHED %s finished, no [watch] delivered" % c["id"])
    return sessions, problems


def load(args):
    if args.from_file:
        with open(args.from_file, encoding="utf-8") as f:
            return json.load(f)
    try:
        r = subprocess.run(["paseo", "ls", "--json"], capture_output=True, text=True, timeout=30)
    except subprocess.TimeoutExpired:
        raise RuntimeError("paseo ls --json did not answer within 30 s")
    if r.returncode != 0:
        raise RuntimeError("paseo ls --json failed: %s" % r.stderr.strip()[:200])
    return json.loads(r.stdout)


def check_records(agents):
    for a in agents:
        if not isinstance(a, dict):
            raise ValueError("a record is not an object")
        if not isinstance(a.get("id"), str) or not a["id"]:
            raise ValueError("a record has no id")


def main(argv=None):
    p = argparse.ArgumentParser(description="Read-only fleet health report.", epilog=limits_text(),
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--from-file", help="read this saved `paseo ls --json` file instead of running paseo")
    p.add_argument("--out", help="also write the report to this file")
    p.add_argument("--silence-min", type=int, default=30, help="minutes without activity before SILENT (30)")
    p.add_argument("--unwatched-window-min", type=int, default=60, help="only children finished this recently (60)")
    p.add_argument("--now", help="ISO time to measure from (default: the clock; for tests)")
    args = p.parse_args(argv)
    try:
        agents = load(args)
        if not isinstance(agents, list):
            raise ValueError("expected a JSON list")
        check_records(agents)
        now = parse_time(args.now) if args.now else datetime.now(timezone.utc)
        if now is None:
            raise ValueError("bad --now")
    except (OSError, ValueError, RuntimeError) as e:  # FileNotFoundError is an OSError; JSON errors are ValueError
        print("fleet-health: cannot read input: %s" % e, file=sys.stderr)
        return 2
    sessions, problems = analyse(agents, now, args.silence_min, args.unwatched_window_min)
    lines = sessions + problems
    text = "\n".join(lines) + ("\n" if lines else "")
    sys.stdout.write(text)
    if args.out:
        try:
            with open(args.out, "w", encoding="utf-8") as f:
                f.write(text)
        except OSError as e:
            print("fleet-health: cannot write output: %s" % e, file=sys.stderr)
            return 3
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
