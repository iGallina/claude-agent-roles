"""Tests of the harness itself. Run: python3 -m unittest discover -s tests/stress"""

import unittest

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


if __name__ == "__main__":
    unittest.main()
