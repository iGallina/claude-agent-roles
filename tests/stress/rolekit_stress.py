#!/usr/bin/env python3
"""Black-box stress test of a built `rolekit`, with a stub `paseo` and no model call.

    python3 rolekit_stress.py --bin ROLEKIT --out DIR [--seed 1] [--scale 1] [--agents 80] [--only NAME]
"""

import argparse
import collections
import datetime
import hashlib
import json
import os
import random
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

import bars
import shape
import stub_paseo as stub
from oracle import judge

BASE = datetime.datetime(2026, 1, 5, 0, 0, tzinfo=datetime.timezone.utc)
REPO = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
ROLES = ["project-manager+alpha", "account-manager+alpha", "chief-of-staff"]
REAL_LATENCY = {"logs": 0.35, "ls": 0.13, "ls-a": 0.9, "permit": 0.9}


class Refused(Exception):
    pass


def check_isolation(env, out):
    """Fail closed: every path the run can reach sits under `out`."""
    root = os.path.realpath(out) + os.sep
    for name in ("HOME", "PASEO_CLI", "PASEO_INBOX_CLI", "SUB_TRIAGE_BIN", "ROLEKIT_HOME",
                 "ROLEKIT_PASEO_BIN"):
        value = env.get(name)
        if not value:
            raise Refused(f"{name} is unset: the real Paseo would be the fallback")
        if not os.path.realpath(value).startswith(root):
            raise Refused(f"{name} points outside the output folder")


def uid(n):
    return f"00000000-0000-4000-8000-{n:012d}"


class World:
    """One sandbox: a home, a rolekit store, a stub paseo and the record of what was accepted."""

    def __init__(self, a, name, runner="paseo", listed=0, fault=None, latency=None, roles=ROLES,
                 senders=8):
        self.bin, self.rng = a.bin, random.Random(f"{a.seed}:{name}")
        self.dir = tempfile.mkdtemp(prefix=f"{name}-", dir=a.out)
        self.stub = os.path.join(self.dir, "stub")
        for sub in ("stub", "home"):
            os.mkdir(os.path.join(self.dir, sub))
        cli = os.path.join(self.stub, "paseo")
        with open(cli, "w") as f:
            f.write(f"#!{sys.executable} -S\nimport sys\nsys.path.insert(0, {os.path.dirname(os.path.abspath(__file__))!r})\n"
                    "import stub_paseo\nsys.exit(stub_paseo.main(sys.argv[1:]))\n")
        os.chmod(cli, 0o755)
        self.env = {"HOME": os.path.join(self.dir, "home"), "PATH": "/usr/bin:/bin",
                    "ROLEKIT_HOME": os.path.join(self.dir, "rk"), "ROLEKIT_RUNNER": runner,
                    "ROLEKIT_PASEO_BIN": cli, "PASEO_CLI": cli, "PASEO_INBOX_CLI": cli,
                    "SUB_TRIAGE_BIN": cli, "STUB_DIR": self.stub}
        check_isolation(self.env, a.out)
        self.config(fault, latency)
        self.payload = os.path.join(self.dir, "payload.md")
        with open(self.payload, "w") as f:
            f.write("synthetic message\n")
        self.now, self.accepted, self.holders, self.agents = 0.0, {}, {}, []
        self.senders = [f"task-worker+w{i:02d}" for i in range(senders)]
        for i, role in enumerate(roles + self.senders):
            self.add_agent(uid(i + 1), role)
        for i in range(max(0, listed - len(self.agents))):
            self.add_agent(uid(1000 + i), None, labelled=i % 5 != 0)
        self.must("init", "--sandbox")
        preset = os.path.join(REPO, "presets", "six-roles.json")
        shutil.copy(preset, os.path.join(self.env["ROLEKIT_HOME"], "roster.json"))
        if runner == "fake":
            with open(os.path.join(self.env["ROLEKIT_HOME"], "fake-runner.json"), "w") as f:
                json.dump({"next": 9000, "agents": {a["id"]: {"labels": [], "archived": False}
                                                   for a in self.agents}}, f)
        for role in roles + self.senders:
            self.set_holder(role, self.role_agent[role])

    role_agent = None

    def config(self, fault=None, latency=None):
        with open(os.path.join(self.stub, "config.json"), "w") as f:
            json.dump({"fault": fault, "latency": latency or {}}, f)

    def add_agent(self, agent, role, labelled=True):
        self.role_agent = self.role_agent or {}
        if role:
            self.role_agent[role] = agent
        self.agents.append({"id": agent, "name": role or "bystander", "status": "idle",
                            "labels": {"rolekit_session": agent}, "workspace_labelled": labelled})
        with stub.locked(self.stub):
            stub.save(self.stub, self.agents)

    def set_holder(self, role, agent):
        self.must("set", role, agent, "--name", role, "--desc", "synthetic")
        self.holders.setdefault(role, []).append(
            {"agent": agent, "from_seq": len(self.receipts()), "to_seq": None})

    def status(self, state, only=None):
        with stub.locked(self.stub):
            self.agents = stub.load(self.stub)
            for a in self.agents:
                if only is None or a["id"] in only:
                    a["status"] = state
            stub.save(self.stub, self.agents)

    def env_now(self):
        at = BASE + datetime.timedelta(seconds=int(self.now))
        return dict(self.env, ROLEKIT_NOW=at.strftime("%Y-%m-%dT%H:%M:%SZ"))

    def popen(self, *args):
        return subprocess.Popen([self.bin, *args], env=self.env_now(), cwd=self.env["HOME"],
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def run(self, *args, cut=None):
        """(exit code, stdout, stderr, seconds). A call cut at `cut` seconds exits -9."""
        start = time.monotonic()
        p = self.popen(*args)
        try:
            out, err = p.communicate(timeout=cut or 600)
        except subprocess.TimeoutExpired:
            p.kill()
            out, err = p.communicate()
        return p.returncode, out, err, time.monotonic() - start

    def must(self, *args):
        code, out, err, _ = self.run(*args)
        if code:
            raise RuntimeError(f"setup call {args[:2]} exited {code}: {err.strip()[:300]}")
        return out

    def ingest(self, sender, to, kind="notification", key=None, cut=None):
        args = ["ingest", "--from-role", sender, "--to-role", to, "--kind", kind,
                "--payload", self.payload, "--generation", "1"]
        args += ["--result", "DONE"] if kind == "report" else []
        args += ["--key", key] if key else []
        res = self.run(*args, cut=cut)
        if res[0] == 0:
            row = int(res[1].split()[1])
            self.accepted.setdefault(row, {"to": to, "at": self.now})
        return res

    def receipts(self):
        return stub.lines(self.stub, "receipts.jsonl")

    def drain(self, passes=200):
        quiet = 0
        for _ in range(passes):
            before = len(self.receipts())
            self.now += 60
            self.status("idle")
            res = self.run("deliver")
            quiet = quiet + 1 if len(self.receipts()) == before else 0
            if quiet == 3:
                break
        return res

    def store(self, sql):
        db = sqlite3.connect(os.path.join(self.env["ROLEKIT_HOME"], "rolekit.db"), timeout=10)
        try:
            return db.execute(sql).fetchall()
        finally:
            db.close()

    def judge(self, killed=False, accepted=None, quiet=False):
        """`quiet=False` leaves the busy-turn bar to the day, digest and suspect 2 scenarios."""
        reds = judge(self.accepted if accepted is None else accepted, self.receipts(),
                     self.holders, killed)
        leased = {h["agent"] for hs in self.holders.values() for h in hs}
        reds += ["outside: a call changed an agent outside the leases"
                 for m in stub.lines(self.stub, "mutations.jsonl") if m["agent"] not in leased]
        if self.store("SELECT 1 FROM leases WHERE state='active' GROUP BY role_key HAVING count(*)>1"):
            reds.append("lease: a role has two active leases")
        if self.store("PRAGMA integrity_check") != [("ok",)]:
            reds.append("store: integrity_check is not ok")
        return reds if quiet else [r for r in reds if not r.startswith("running")]

    def oldest(self):
        first = {}
        for r in self.receipts():
            if r["row"] in self.accepted and r["row"] not in first:
                at = datetime.datetime.strptime(r["now"], "%Y-%m-%dT%H:%M:%SZ")
                first[r["row"]] = (at.replace(tzinfo=datetime.timezone.utc) - BASE).total_seconds() - self.accepted[r["row"]]["at"]
        return max(first.values(), default=0)


def summary(reds):
    kinds = {}
    for r in reds:
        kinds[r.split(":")[0]] = kinds.get(r.split(":")[0], 0) + 1
    return ", ".join(f"{v} {k}" for k, v in kinds.items())


def play_day(w, a, digest=False):
    """One synthetic day. A holder that got a row runs for 1 to 10 minutes, then is idle."""
    busy, seen, times = {}, 0, {"deliver": 0.0}
    events = shape.day(w.rng, a.scale)
    step = 0.0
    refused = 0

    def pass_():
        nonlocal seen
        for agent, until in list(busy.items()):
            if until <= w.now:
                del busy[agent]
                w.status("idle", {agent})
        times["deliver"] = max(times["deliver"], w.run("deliver")[3])
        if digest:
            w.run("digest", "tick")
        got = w.receipts()
        for r in got[seen:]:
            busy[r["agent"]] = w.now + w.rng.uniform(60, 600)
        seen = len(got)

    for at, kind in events:
        while step + 300 < at:
            step += 300
            w.now = step
            if digest or len({r["row"] for r in w.receipts()} & w.accepted.keys()) < len(w.accepted):
                pass_()
        w.now = at
        to = "personal-assistant" if digest else w.rng.choice(ROLES)
        refused += w.ingest(w.rng.choice(w.senders), to, kind)[0] != 0
        pass_()
    for _ in range(36):
        w.now += 300
        pass_()
    return len(events), refused, times["deliver"]


def day(a):
    w = World(a, "day")
    n, refused, slowest = play_day(w, a)
    reds = w.judge(quiet=True)
    oldest = w.oldest()
    if a.scale == 1 and oldest >= bars.OLDEST_ROW_MAX_S:
        reds.append(f"time: oldest row waited {oldest / 60:.0f} min")
    if slowest >= bars.DELIVER_MAX_S:
        reds.append("time: deliver over 60 s")
    return reds, f"{n} messages, {refused} refused, oldest {oldest / 60:.0f} min, slowest deliver {slowest:.1f} s"


def digest(a):
    w = World(a, "digest", roles=ROLES + ["personal-assistant"])
    shutil.copy(os.path.join(REPO, "templates", "digest", "wake-table.json"), w.env["ROLEKIT_HOME"])
    with open(os.path.join(w.env["ROLEKIT_HOME"], "digest.json"), "w") as f:
        json.dump({"role": "personal-assistant", "name": "Digest",
                   "repos": {"widgets": "example-org/widgets"}, "hold_max": "none"}, f)
    n, refused, _ = play_day(w, a, digest=True)
    got = w.receipts()
    by_id = sum(r["row"] is not None for r in got)
    reds = [r for r in judge({}, got, w.holders) if r.startswith("running")]
    if a.scale == 1 and len(got) > bars.DIGEST_MAX_NOTICES:
        reds.append(f"digest: {len(got)} notices")
    return reds, f"{n} messages, {refused} refused, {len(got)} notices ({by_id} carry a row id)"


def small(a, fault=None):
    """Twelve rows, never more than one queued for the holder, so a clean run is green."""
    w = World(a, f"small-{fault or 'clean'}", fault=fault, senders=2)
    for i in range(6):
        w.now += 600
        w.status("idle")
        w.ingest(w.senders[0], ROLES[0])
        w.run("deliver")  # idle holder: sent, the holder starts a turn
        w.ingest(w.senders[1], ROLES[0])
        w.run("deliver")  # running holder: held
        w.status("idle")
        w.run("deliver")
    w.drain()
    return w.judge(quiet=True)


def faults(a):
    clean = small(a)
    reds, info = [], [f"clean run: {summary(clean) or 'green'}"]
    for fault in ("drop", "dup", "idle-running"):
        got = small(a, fault)
        info.append(f"{fault}: {summary(got) or 'green'}")
        want = {"drop": "lost", "dup": "repeat", "idle-running": "running"}[fault]
        if sum(r.startswith(want) for r in got) <= sum(r.startswith(want) for r in clean):
            reds.append(f"blind: planted fault {fault} stayed green")
    return reds, "; ".join(info)


def one_holder(a):
    """Suspect 2: 40 rows queued for one idle holder, then one `deliver`."""
    w = World(a, "suspect2")
    for i in range(40):
        w.ingest(w.senders[i % 8], ROLES[0])
    w.run("deliver")
    first = w.receipts()
    into_running = sum(r["state"] == "running" for r in first)
    w.drain()
    return w.judge(quiet=True), f"one pass sent {len(first)}, {into_running} of them into a running turn"


def burst(a):
    """Suspect 1: writers while `deliver` holds the store during each send, at real time limits."""
    reds, info = [], []
    for latency in (0.05, 0.1, 0.35, 1, 6):
        roles = ROLES + [f"project-manager+p{i}" for i in range(9)]
        w = World(a, f"burst-{latency}", roles=roles, senders=40, latency={"send": latency})
        for i, role in enumerate(roles):
            w.ingest(w.senders[i], role)
        passes = [w.popen("deliver")]
        time.sleep(0.3)
        passes.append(w.popen("tick"))
        with ThreadPoolExecutor(6) as pool:
            # even senders are the bridge (cut at 2 s), odd senders wait as long as rolekit does
            sent = list(pool.map(lambda n: w.ingest(w.senders[n], w.rng.choice(roles),
                                                    cut=None if n % 2 else bars.BRIDGE_CUT_S), range(40)))
        for p in passes:
            p.communicate()
        refused = [r for r in sent if r[0] != 0]
        w.config()
        w.drain()
        got = w.judge()
        after = min((r[3] for r in refused), default=0)
        own = [r for r in refused if r[0] != -9]
        info.append(f"send {latency} s: {len(refused)}/40 refused" + (f" (first after {after:.1f} s; {len(refused) - len(own)} cut at 2 s, {len(own)} by rolekit"
                    + (f" after {min(r[3] for r in own):.1f} s" if own else "") + ")" if refused else "") + (f", {summary(got)}" if got else ""))
        reds += got + ([f"refused: {len(refused)} writers at send {latency} s"] if refused else [])
    return reds, "; ".join(info)


def kill(a, victim):
    w = World(a, f"kill-{victim}", listed=20 if victim == "tick" else 0)
    reds, repeats, hit = [], 0, 0
    for round_ in range(8):
        w.now += 600
        w.status("idle")
        if victim == "sender":
            p = w.popen("ingest", "--from-role", w.senders[0], "--to-role", ROLES[0], "--kind",
                        "notification", "--payload", w.payload, "--generation", "1")
            time.sleep(w.rng.uniform(0, 0.04))
        else:
            for i, role in enumerate(ROLES):
                w.ingest(w.senders[i], role)
            w.config(latency={"send": 0.4, "logs": 0.1})
            p = w.popen(victim)
            time.sleep(w.rng.uniform(0.15, 1.2))
        p.send_signal(signal.SIGKILL)
        out = p.communicate()[0]
        hit += p.returncode == -9
        if victim == "sender" and p.returncode == 0:  # it finished first: its row is owed
            w.accepted[int(out.split()[1])] = {"to": ROLES[0], "at": w.now}
        time.sleep(0.6 if victim != "sender" else 0)
        w.config()
        if w.store("PRAGMA integrity_check") != [("ok",)]:
            reds.append(f"store: integrity_check not ok after kill {round_}")
        code = w.run(victim if victim != "sender" else "deliver")[0]
        if code:
            reds.append(f"recover: next run exited {code} after kill {round_}")
    w.drain()
    rows = [r["row"] for r in w.receipts() if r["row"] is not None]
    repeats = len(rows) - len(set(rows))
    return reds + w.judge(killed=True), f"8 kills, {hit} hit a live process, {repeats} repeats with the same row id, {len(w.accepted)} accepted rows"


def rotate(a):
    w = World(a, "rotate")
    role = ROLES[0]
    w.status("running", {w.role_agent[role]})
    for i in range(6):
        w.ingest(w.senders[i], role)
    w.run("deliver")
    early = len(w.receipts())
    w.must("retire", role)
    w.holders[role][-1]["to_seq"] = len(w.receipts())
    w.add_agent(uid(500), None)
    w.status("running", {w.role_agent[role]})
    w.set_holder(role, uid(500))
    w.drain()
    return w.judge(), f"6 rows queued, {early} sent before the rotation, {len(w.receipts())} receipts in all"


def dupkeys(a):
    w = World(a, "dupkeys")
    with ThreadPoolExecutor(7) as pool:
        sent = list(pool.map(lambda _: w.ingest(w.senders[0], ROLES[0], key="same-key"), range(21)))
    w.drain()
    rows = {r[1].strip() for r in sent if r[0] == 0}
    reds = w.judge() + ([f"repeat: one key made {len(rows)} rows"] if len(rows) > 1 else [])
    return reds, f"21 calls with one key: {sum(r[0] != 0 for r in sent)} refused, {len(rows)} row"


def many_agents(a, latency=None, name="agents"):
    w = World(a, name, listed=a.agents, latency=latency)
    for i, role in enumerate(ROLES):
        w.ingest(w.senders[i], role)
    d = w.run("deliver")
    before = len(stub.lines(w.stub, "calls.jsonl"))
    t = w.run("tick")
    calls = collections.Counter(stub.lines(w.stub, "calls.jsonl")[before:])
    computed = sum(n * REAL_LATENCY.get(verb, 0.13) for verb, n in calls.items())
    reds = []
    if d[3] >= bars.DELIVER_MAX_S or d[0]:
        reds.append(f"time: deliver {d[3]:.0f} s exit {d[0]}")
    if t[3] >= bars.TICK_MAX_S or t[0]:
        reds.append(f"time: tick {t[3]:.0f} s exit {t[0]}")
    w.config()
    w.drain()
    if computed >= bars.TICK_MAX_S:
        reds.append(f"time: tick needs {computed:.0f} s of real latency")
    return reds + w.judge(), (f"{a.agents} listed, {'real' if latency else 'zero'} latency: deliver {d[3]:.1f} s, tick {t[3]:.1f} s; "
                              f"tick calls {dict(calls)}, calls x real latency = {computed:.0f} s")


def determinism(a):
    """Layer (a): `fake` runner, the same seed twice."""
    def once():
        w = World(a, "fake", runner="fake")
        trace = []
        for i in range(20):
            w.now += 60
            trace.append(w.ingest(w.rng.choice(w.senders), w.rng.choice(ROLES))[:2])
            trace.append(w.run("deliver")[:2])
        with open(os.path.join(w.env["ROLEKIT_HOME"], "fake-runner.json")) as f:
            trace.append(sorted((k, v.get("inbox", [])) for k, v in json.load(f)["agents"].items()))
        return json.loads(json.dumps(trace).replace(w.dir, "DIR"))
    first, second = once(), once()
    reds = [] if first == second else ["differs: the same seed gave another output"]
    return reds, f"{len(first) - 1} calls twice, {sum(len(box) for _, box in first[-1])} texts in the fake inboxes"


SCENARIOS = {
    "faults": ("oracle", faults),
    "determinism": ("oracle", determinism),
    "day": ("safety", day),
    "digest": ("quiet", digest),
    "suspect2-one-holder": ("quiet", one_holder),
    "suspect1-burst": ("overload", burst),
    "kill-sender": ("time", lambda a: kill(a, "sender")),
    "kill-deliver": ("time", lambda a: kill(a, "deliver")),
    "kill-tick": ("time", lambda a: kill(a, "tick")),
    "rotate": ("safety", rotate),
    "duplicate-keys": ("safety", dupkeys),
    "agents": ("time", many_agents),
    "agents-real-latency": ("time", lambda a: many_agents(a, REAL_LATENCY, "agents-real")),
}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--scale", type=int, default=1)
    p.add_argument("--agents", type=int, default=80)
    p.add_argument("--only", action="append", choices=list(SCENARIOS))
    a = p.parse_args()
    a.bin, a.out = os.path.abspath(a.bin), os.path.realpath(a.out)
    os.makedirs(a.out, exist_ok=True)
    with open(a.bin, "rb") as f:
        print("binary sha256", hashlib.sha256(f.read()).hexdigest())
    results = []
    for name in a.only or SCENARIOS:
        bar, fn = SCENARIOS[name]
        start = time.monotonic()
        try:
            reds, info = fn(a)
            verdict = "FAIL" if reds else "PASS"
        except Exception as e:  # a scenario that cannot run is neither green nor red
            reds, info, verdict = [], f"{type(e).__name__}: {e}", "ERROR"
        repeat = f"python3 tests/stress/rolekit_stress.py --bin <ROLEKIT> --out <DIR> --seed {a.seed} --scale {a.scale} --agents {a.agents} --only {name}"
        results.append({"repeat": repeat, "scenario": name, "bar": bar, "result": verdict, "info": info,
                        "reds": reds, "seconds": round(time.monotonic() - start, 1)})
        print(f"{verdict:5} {name} [{bar}] {results[-1]['seconds']} s | {info} | {summary(reds)}", flush=True)
        if verdict != "PASS":
            print("      repeat:", repeat, flush=True)
    with open(os.path.join(a.out, f"results-seed{a.seed}-x{a.scale}.json"), "w") as f:
        json.dump(results, f, indent=1)
    return int(any(r["result"] != "PASS" for r in results))


if __name__ == "__main__":
    sys.exit(main())
