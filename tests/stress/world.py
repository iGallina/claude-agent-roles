"""One sandbox for one scenario: the isolation check, a rolekit store, a stub paseo and the record
of what was accepted."""

import datetime
import json
import os
import random
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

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
                 senders=8, parent=None):
        self.parent = parent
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

    def config(self, fault=None, latency=None, probe=False):
        with open(os.path.join(self.stub, "config.json"), "w") as f:
            json.dump({"fault": fault, "latency": latency or {}, "probe": probe}, f)

    def add_agent(self, agent, role, labelled=True):
        self.role_agent = self.role_agent or {}
        if role:
            self.role_agent[role] = agent
        self.agents.append({"id": agent, "name": role or "bystander", "status": "idle",
                            "labels": {"rolekit_session": agent}, "workspace_labelled": labelled})
        with stub.locked(self.stub):
            stub.save(self.stub, self.agents)

    def set_holder(self, role, agent):
        parent = ["--parent", self.parent] if self.parent else []
        self.must("set", role, agent, "--name", role, "--desc", "synthetic", *parent)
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

    def tick(self):
        result = self.run("tick")
        with open(os.path.join(self.dir, "tick.stderr"), "a") as f:
            f.write(result[2])
        return result

    def ingest(self, sender, to, kind="notification", key=None, cut=None, payload=None):
        args = ["ingest", "--from-role", sender, "--to-role", to, "--kind", kind,
                "--payload", payload or self.payload, "--generation", "1"]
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
        running = sum(r.startswith("running") for r in reds)
        if not quiet and running:
            self.not_judged = running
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
