"""Tests of the harness itself. Run: python3 -m unittest discover -s tests/stress"""

import json
import os
import tempfile
import unittest
from unittest import mock

import rolekit_stress
import stub_paseo
from oracle import judge
from rolekit_stress import Refused, check_isolation

SAFE = {"HOME": "/x/out/h", "PATH": "/usr/bin:/bin", "PASEO_CLI": "/x/out/paseo",
        "PASEO_INBOX_CLI": "/x/out/paseo", "SUB_TRIAGE_BIN": "/x/out/paseo",
        "ROLEKIT_HOME": "/x/out/rk", "ROLEKIT_PASEO_BIN": "/x/out/paseo"}


class Isolation(unittest.TestCase):
    def test_safe_env_passes(self):
        check_isolation(SAFE, "/x/out")

    def test_unset_cli_refuses(self):
        for name in ("PASEO_CLI", "PASEO_INBOX_CLI"):
            env = {k: v for k, v in SAFE.items() if k != name}
            with self.assertRaises(Refused):
                check_isolation(env, "/x/out")

    def test_path_outside_the_output_folder_refuses(self):
        for name, value in (("PASEO_CLI", "/Applications/Paseo.app/paseo"),
                            ("ROLEKIT_HOME", "/x/out/../real"), ("HOME", "/x")):
            with self.assertRaises(Refused):
                check_isolation(dict(SAFE, **{name: value}), "/x/out")


def got(row, agent="a1", state="idle", delivery=None, at=0, seq=0):
    return {"row": row, "agent": agent, "state": state, "delivery": delivery or f"{row}-g1",
            "now": at, "seq": seq}


class Oracle(unittest.TestCase):
    accepted = {1: {"to": "r", "at": 0}}
    holders = {"r": [{"agent": "a1", "from_seq": 0, "to_seq": None}]}

    def red(self, receipts, **kw):
        return judge(self.accepted, receipts, self.holders, **kw)

    def test_clean_run_is_green(self):
        self.assertEqual(self.red([got(1)]), [])

    def test_lost_row(self):
        self.assertIn("lost", self.red([])[0])

    def test_repeat_is_red_unless_after_a_kill(self):
        twice = [got(1), got(1, seq=1)]
        self.assertIn("repeat", self.red(twice)[0])
        self.assertEqual(self.red(twice, killed=True), [])

    def test_running_holder(self):
        self.assertIn("running", self.red([got(1, state="running")])[0])

    def test_wrong_and_retired_session(self):
        self.assertIn("wrong", self.red([got(1, agent="zz")])[0])
        holders = {"r": [{"agent": "a1", "from_seq": 0, "to_seq": 0},
                         {"agent": "a2", "from_seq": 0, "to_seq": None}]}
        self.assertIn("wrong", judge(self.accepted, [got(1)], holders)[0])


class StubSend(unittest.TestCase):
    """The stub and the oracle together: only `--behavior queue` is green."""

    def sent(self, *flags):
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, {"STUB_DIR": d}):
            stub_paseo.save(d, [{"id": "a1", "status": "idle", "workspace_labelled": True}])
            with open(os.path.join(d, "config.json"), "w") as f:
                json.dump({}, f)
            text = "rolekit row 1 delivery=1-g1 kind=notification"
            self.assertEqual(stub_paseo.main(["send", "--no-wait", *flags, "a1", text]), 0)
            return judge(Oracle.accepted, stub_paseo.lines(d, "receipts.jsonl"), Oracle.holders)

    def test_queue_is_green(self):
        self.assertEqual(self.sent("--behavior", "queue"), [])

    def test_every_row_of_a_prompt_is_read(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, {"STUB_DIR": d}):
            stub_paseo.save(d, [{"id": "a1", "status": "idle", "workspace_labelled": True}])
            with open(os.path.join(d, "config.json"), "w") as f:
                json.dump({}, f)
            text = "rolekit row 1 delivery=1-g1 kind=ask\nrolekit row 2 delivery=2-g1 kind=ask"
            stub_paseo.main(["send", "--behavior", "queue", "a1", text])
            got = stub_paseo.lines(d, "receipts.jsonl")
        self.assertEqual([(r["row"], r["seq"], r["prompt"]) for r in got], [(1, 0, 1), (2, 1, 1)])

    def test_two_prompts_to_one_holder_in_one_pass_are_red(self):
        two = [dict(got(1), prompt=1, **{"pass": 9}), dict(got(2, seq=1), prompt=2, **{"pass": 9})]
        accepted = {1: {"to": "r"}, 2: {"to": "r"}}
        self.assertEqual([r.split(":")[0] for r in judge(accepted, two, Oracle.holders)], ["grouped"])

    def test_other_behaviour_is_red(self):
        for flags in (("--behavior", "interrupt"), ("--behavior", "steer"), ()):
            self.assertEqual([r.split(":")[0] for r in self.sent(*flags)], ["behavior"], flags)


class Rotations(unittest.TestCase):
    def test_two_runs_for_one_role_break_the_cap(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, {"STUB_DIR": d}):
            stub_paseo.save(d, [{"id": "holder-b", "status": "idle"}])
            with open(os.path.join(d, "config.json"), "w") as f:
                json.dump({}, f)
            for _ in range(2):
                self.assertEqual(stub_paseo.main(["run", "--label", "role=holder-a"]), 0)
            spawns = stub_paseo.lines(d, "spawns.jsonl")
        self.assertEqual([s["role"] for s in spawns], ["holder-a", "holder-a"])
        self.assertEqual(rolekit_stress.rotation_reds(spawns, 1), ["rotated: holder-a got 2 run calls"])


if __name__ == "__main__":
    unittest.main()
