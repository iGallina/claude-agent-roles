#!/usr/bin/env python3
"""Black-box stress test of a built `rolekit`, with a stub `paseo` and no model call.

    python3 rolekit_stress.py --bin ROLEKIT --out DIR [--seed 1] [--scale 1] [--agents 80] [--only NAME]
"""

import argparse
import collections
import hashlib
import json
import os
import shutil
import signal
import sys
import time
from concurrent.futures import ThreadPoolExecutor

import bars
import shape
import stub_paseo as stub
from oracle import judge
from world import REAL_LATENCY, REPO, ROLES, Refused, World, check_isolation, summary, uid  # noqa: F401


def play_day(w, a, digest=False):
    """One synthetic day. A holder that got a row runs for 1 to 10 minutes, then is idle."""
    busy, seen, times = {}, 0, {"deliver": 0.0}
    recorded = digest and a.scale == 1
    events = shape.RECORDED if recorded else shape.day(w.rng, a.scale)
    last = 0.0
    step = 0.0
    w.sent = 0
    refused = 0
    ticked, w.ticks = [0.0], []

    def pass_():
        nonlocal seen
        for agent, until in list(busy.items()):
            if until <= w.now:
                del busy[agent]
                w.status("idle", {agent})
        times["deliver"] = max(times["deliver"], w.run("deliver")[3])
        if digest:
            w.run("digest", "tick")
        elif a.scale == 1 and w.now - ticked[0] >= 3600:
            ticked[0] = w.now
            w.ticks.append(w.run("tick")[0])
        got = w.receipts()
        for r in got[seen:]:
            busy[r["agent"]] = w.now + w.rng.uniform(60, 600)
        seen = len(got)

    for at, kind in events:
        while step + 300 < at:
            step += 300
            w.now = step
            if (digest and (step - last < 3600 or busy)) or len({r["row"] for r in w.receipts()} & w.accepted.keys()) < len(w.accepted):
                pass_()
        w.now = last = at
        to = "personal-assistant" if digest else w.rng.choice(ROLES)
        mine = os.path.join(w.dir, f"message-{w.sent:05d}.md")
        with open(mine, "w") as f:
            f.write(f"synthetic marker-{w.sent:05d}\n")
        w.sent += 1
        refused += w.ingest(w.rng.choice(w.senders), to, kind, payload=mine)[0] != 0
        if a.scale == 1:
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
    if any(w.ticks):
        reds.append(f"time: {sum(map(bool, w.ticks))} tick calls exited non-zero")
    if a.scale == 1 and oldest >= bars.OLDEST_ROW_MAX_S:
        reds.append(f"time: oldest row waited {oldest / 60:.0f} min")
    if slowest >= bars.DELIVER_MAX_S:
        reds.append("time: deliver over 60 s")
    return reds, f"{n} messages, {refused} refused, oldest {oldest / 60:.0f} min, slowest deliver {slowest:.1f} s, {len(w.ticks)} ticks"


def digest(a):
    w = World(a, "digest", roles=ROLES + ["personal-assistant"])
    shutil.copy(os.path.join(REPO, "templates", "digest", "wake-table.json"), w.env["ROLEKIT_HOME"])
    with open(os.path.join(w.env["ROLEKIT_HOME"], "digest.json"), "w") as f:
        json.dump({"role": "personal-assistant", "name": "Digest",
                   "repos": {"widgets": "example-org/widgets"}, "hold_max": "none"}, f)
    n, refused, _ = play_day(w, a, digest=True)
    got = w.receipts()
    by_id = sum(r["row"] is not None for r in got)
    reds = [r for r in judge({}, got, w.holders) if r.startswith(("running", "behavior", "grouped"))]
    text = "\n".join(r.get("text", "") for r in got)
    named = sum(f"marker-{i:05d}" in text or f"message-{i:05d}.md" in text for i in range(n))
    second = sum("Second call" in r.get("text", "") and "\nDigest:" not in r.get("text", "")
                 and "\nNow:" not in r.get("text", "") for r in got)
    if named < n:
        reds.append(f"lost: {n - named} messages are in no notice")
    notices = len({r["prompt"] for r in got})
    if a.scale == 1 and notices > bars.DIGEST_MAX_NOTICES:
        reds.append(f"digest: {notices} notices")
    return reds, (f"{n} messages, {refused} refused, {notices} notices ({by_id} carry a row id; "
                  f"{named} of {n} messages matched by their marker; {second} notices are only second calls, "
                  "since the harness holder never answers)")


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
    prompts, rows = len({r["prompt"] for r in first}), len({r["row"] for r in first})
    w.drain()
    reds = w.judge(quiet=True)
    if (prompts, rows) != (1, 40):
        reds.append(f"grouped: one pass sent {prompts} prompts with {rows} row ids, not 1 with 40")
    return reds, f"one pass sent {prompts} prompts with {rows} row ids, {into_running} rows into a running turn"


def burst(a):
    """Suspect 1: writers while `deliver` holds the store during each send, at real time limits."""
    reds, info = [], []
    for latency in (0.05, 0.1, 0.35, 1, 6):
        roles = ROLES + [f"project-manager+p{i}" for i in range(9)]
        w = World(a, f"burst-{latency}", roles=roles, senders=40, latency={"send": latency, "ls-a": REAL_LATENCY["ls-a"]})
        for i, role in enumerate(roles):
            w.ingest(w.senders[i], role)
        passes = [w.popen("deliver")]
        # The writers start while the first send runs: before it, `deliver` only reads.
        limit = time.monotonic() + 60
        while "send" not in stub.lines(w.stub, "calls.jsonl"):
            if time.monotonic() > limit or passes[0].poll() is not None:
                raise RuntimeError("deliver sent nothing: the burst would test nothing")
            time.sleep(0.05)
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


def lock_free(a):
    """One sender: while `deliver` and `tick` call `ls` and `send`, the store's write lock is free."""
    w = World(a, "lock-free")
    for role in ROLES:
        w.ingest(w.senders[0], role)
    w.config(probe=True)
    codes = [w.run("deliver")[0], w.run("tick")[0]]
    probes = stub.lines(w.stub, "probes.jsonl")
    held = collections.Counter(p["verb"] for p in probes if p["locked"])
    reds = [f"locked: {n} {verb} calls ran under the write lock" for verb, n in held.items()]
    if not {"ls-a", "send"} <= {p["verb"] for p in probes} or any(codes):
        reds.append(f"blind: probes {len(probes)}, exit codes {codes}")
    return reds, f"{len(probes)} probes, {sum(held.values())} under the write lock"


def kill_points(a):
    """`deliver` dies after the claim and before the send, and after the send and before the
    record: the next pass gives each row once, under the same delivery id."""
    reds, info = [], []
    for fault in ("ROLEKIT_FAULT_BEFORE_SEND", "ROLEKIT_FAULT_BEFORE_DELIVERY_COMMIT"):
        w = World(a, fault[14:].lower().replace("_", "-"))
        for i in range(5):
            w.ingest(w.senders[i], ROLES[0])
        w.env[fault] = "1"
        died = w.run("deliver")[0]
        del w.env[fault]
        early = len(w.receipts())
        w.status("idle")  # a holder that got the prompt runs; the next pass waits for its turn
        code = w.run("deliver")[0]
        got = w.receipts()
        open_rows = w.store("SELECT count(*) FROM messages WHERE status != 'delivered'")[0][0]
        ids = sorted({r["delivery"] for r in got})
        if (died, code, open_rows) != (70, 0, 0) or ids != sorted(f"{row}-g1" for row in w.accepted):
            reds.append(f"recover: {fault}: exits {died} and {code}, {open_rows} rows open, ids {ids}")
        reds += w.judge()
        info.append(f"{fault[14:]}: {early} rows sent before the death, {len(got)} in all")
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


def day_at(a, scale):
    reds, info = day(argparse.Namespace(**dict(vars(a), scale=scale)))
    return reds, f"{scale}x = {180 * scale / 24:.0f} messages per hour; {info}"


def all_errors(a):
    """Every listed agent in `error` for two simulated hours (a usage limit)."""
    w = World(a, "errors", listed=20, parent=ROLES[0])
    transcripts(w, "limit")
    codes, errors, into_error, alarms, waiting = [], [], 0, [], set()
    for i in range(24):
        w.now += 300
        w.status("error")
        role = w.rng.choice(ROLES)
        waiting.add(role)
        w.ingest(w.senders[i % 8], role)
        before = len(w.receipts())
        code, stdout = w.run("deliver")[:2]
        codes.append(code)
        alarms += [line.split()[-1] for line in stdout.splitlines() if line.startswith("ALARM hold-ceiling ")]
        into_error += sum(r["state"] == "error" for r in w.receipts()[before:])
        if i % 4 == 3:
            tick_code, _, stderr, _ = w.tick()
            codes.append(tick_code)
            errors.extend(stderr.splitlines())
    w.drain()
    reds = w.judge() + ([f"recover: {sum(c != 0 for c in codes)} calls exited non-zero"] if any(codes) else [])
    spawns = stub.lines(w.stub, "spawns.jsonl")
    archives = sum(m["verb"] == "archive" for m in stub.lines(w.stub, "mutations.jsonl"))
    reds.extend(rotation_reds(spawns, 0))
    if archives:
        reds.append(f"rotated: {archives} archive calls during a usage limit")
    if errors:
        reds.append(f"stderr: {len(errors)} lines, first: {errors[0][:200]}")
    if into_error:
        reds.append(f"error: {into_error} rows were sent to a holder in error")
    if sorted(alarms) != sorted(waiting):
        reds.append(f"alarm: {sorted(alarms)} for the held roles {sorted(waiting)}")
    return reds, (f"{into_error} of {len(w.accepted)} rows sent to a holder in error; {len(alarms)} hold alarms; "
                  f"{len(spawns)} run and {archives} archive calls")


def child_in_error(a):
    """Suspect 4 and the pool limit: a pool of 2, then one spawned child stays in `error` for 8 ticks."""
    w = World(a, "suspect4", senders=1)
    brief = os.path.join(w.dir, "brief.md")
    with open(brief, "w") as f:
        f.write("synthetic brief. done when: true\n")
    w.must("pool", "upsert", "default", "--provider", "default", "--scope", "default", "--wip-limit", "2")
    spawns = [w.run("spawn", "--role", f"task-worker+child{i}", "--brief", brief)[0] for i in range(3)]
    reds = [] if spawns == [0, 0, spawns[2]] and spawns[2] else [f"pool: three spawns on a limit of 2 exited {spawns}"]

    def runs():
        return stub.lines(w.stub, "calls.jsonl").count("run")

    before, most = runs(), 0
    for _ in range(8):
        w.now += 300
        with stub.locked(w.stub):
            agents = stub.load(w.stub)
            for x in agents:
                if x["labels"].get("role") == "task-worker+child0":
                    x["status"] = "error"
            stub.save(w.stub, agents)
        w.run("tick")
        most = max(most, w.store("SELECT count(*) FROM leases WHERE state='active' AND role_key LIKE 'task-worker+child%'")[0][0])
    made = runs() - before
    if most > 2:
        reds.append(f"pool: {most} active children on a limit of 2")
    if made > 1:
        reds.append(f"replaced: the child in error got {made} replacements in 8 ticks, with no cap")
    return reds, f"third spawn on a limit of 2 exited {spawns[2]}; {made} replacements in 8 ticks; at most {most} active children"


def transcripts(w, kind):
    """What a Claude session leaves on disk after a failed turn. `unknown` leaves nothing."""
    if kind == "unknown":
        return
    home = w.env["HOME"]
    record, project = os.path.join(home, ".paseo", "agents", "alpha"), os.path.join(home, ".claude", "projects", "-work-alpha")
    os.makedirs(record, exist_ok=True)
    os.makedirs(project, exist_ok=True)
    fail = {"type": "assistant", "isApiErrorMessage": True, "timestamp": "2026-01-05T00:00:01Z",
            "error": "rate_limit" if kind == "limit" else "server_error",
            "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "synthetic failure"}]}}
    ask = {"type": "user", "timestamp": "2026-01-05T00:00:00Z", "uuid": "u1", "message": {"content": "synthetic prompt"}}
    for x in stub.load(w.stub):
        with open(os.path.join(record, x["id"] + ".json"), "w") as f:
            json.dump({"cwd": "/work/alpha", "persistence": {"sessionId": x["id"]}}, f)
        with open(os.path.join(project, x["id"] + ".jsonl"), "w") as f:
            f.write(json.dumps(ask) + "\n" + json.dumps(fail) + "\n")


def rotation_reds(spawns, allowed):
    by_role = collections.Counter(spawn["role"] for spawn in spawns)
    return [f"rotated: {role} got {n} run calls" for role, n in by_role.items() if n > allowed]


def parented_errors(a, kind):
    """11 parented holders and 2 spawned children in `error` for two simulated hours."""
    w = World(a, f"errors-{kind}", listed=20, parent=ROLES[0])
    brief = os.path.join(w.dir, "brief.md")
    with open(brief, "w") as f:
        f.write("synthetic brief. done when: true\n")
    w.must("pool", "upsert", "default", "--provider", "default", "--scope", "default", "--wip-limit", "2")
    for i in range(2):
        w.must("spawn", "--role", f"task-worker+child{i}", "--brief", brief)

    def archived():
        return [m["agent"] for m in stub.lines(w.stub, "mutations.jsonl") if m["verb"] == "archive"]

    run_start, archive_start = len(stub.lines(w.stub, "spawns.jsonl")), len(archived())
    out, errors = [], []
    for _ in range(24):
        w.now += 300
        w.status("error")
        transcripts(w, kind)
        code, stdout, stderr, _ = w.tick()
        out += stdout.splitlines()
        errors += stderr.splitlines() + ([f"tick exited {code}"] if code else [])
    holders = w.store("SELECT role_key, max(generation) - min(generation), max(generation) FROM leases GROUP BY role_key")
    spawns = stub.lines(w.stub, "spawns.jsonl")[run_start:]
    archives = archived()[archive_start:]
    retired = len(set(archives))
    allowed = 1 if kind == "other" else 0
    reds = [f"rotated: {k} got {n} replacements" for k, n, _ in holders if n > allowed]
    reds.extend(rotation_reds(spawns, allowed))
    if retired > allowed * len(holders):
        reds.append(f"calls: {retired} sessions archived for {len(holders)} holders")
    for k, _, _ in holders:
        alarms = sum(line.startswith(f"ALARM {k} ") for line in out)
        if alarms != 1:
            reds.append(f"alarm: {k} had {alarms} alarms")
    if errors:
        reds.append(f"stderr: {len(errors)} lines, first: {errors[0][:200]}")
    return reds, (f"{len(holders)} holders, {len(spawns)} run and {len(archives)} archive calls "
                  f"({retired} sessions), {sum(x.startswith('ALARM') for x in out)} alarms")


def logs_bound(a):
    """One tick reads each leased session at most once, however many agents are listed."""
    reds, seen = [], []
    for listed in (20, 300):
        w = World(a, f"logs-{listed}", listed=listed)
        leases = w.store("SELECT count(*) FROM leases WHERE state='active'")[0][0]
        before = stub.lines(w.stub, "calls.jsonl").count("logs")
        w.must("tick")
        seen.append(stub.lines(w.stub, "calls.jsonl").count("logs") - before)
        if seen[-1] > leases:
            reds.append(f"logs: {seen[-1]} calls for {leases} leases with {listed} listed agents")
    if seen[0] != seen[1]:
        reds.append(f"logs: 20 listed agents cost {seen[0]} calls, 300 cost {seen[1]}")
    return reds, f"logs calls for one tick: {seen[0]} with 20 listed, {seen[1]} with 300"


SCENARIOS = {
    "logs-bound": ("time", logs_bound),
    "errors-2h-limit": ("safety", lambda a: parented_errors(a, "limit")),
    "errors-2h-other": ("safety", lambda a: parented_errors(a, "other")),
    "errors-2h-unknown": ("safety", lambda a: parented_errors(a, "unknown")),
    "faults": ("oracle", faults),
    "determinism": ("oracle", determinism),
    "day": ("safety", day),
    "digest": ("quiet", digest),
    "suspect2-one-holder": ("quiet", one_holder),
    "suspect1-burst": ("overload", burst),
    "lock-free-send": ("overload", lock_free),
    "kill-sender": ("time", lambda a: kill(a, "sender")),
    "kill-deliver": ("time", lambda a: kill(a, "deliver")),
    "kill-points": ("time", kill_points),
    "kill-tick": ("time", lambda a: kill(a, "tick")),
    "rotate": ("safety", rotate),
    "duplicate-keys": ("safety", dupkeys),
    "agents": ("time", many_agents),
    "agents-real-latency": ("time", lambda a: many_agents(a, REAL_LATENCY, "agents-real")),
    "agents-300": ("time", lambda a: many_agents(argparse.Namespace(**dict(vars(a), agents=300)), None, "agents-300")),
    "suspect4-child-error": ("safety", child_in_error),
    "errors-2h": ("safety", all_errors),
    "day-10x": ("safety", lambda a: day_at(a, 10)),
    "day-50x": ("safety", lambda a: day_at(a, 50)),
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
            World.not_judged = 0
            reds, info = fn(a)
            if World.not_judged:
                info += f" [running-turn receipts not judged here: {World.not_judged}]"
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
