"""Tests for hooks/deny-bare-spawn.py (GRD-3, F-43)."""
import json
import subprocess
import sys
import unittest

import helpers


HOOK = helpers.path("hooks", "deny-bare-spawn.py")


def run_hook(payload: dict) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "-I", HOOK, json.dumps(payload)],
        capture_output=True,
        text=True,
        env={},
        check=False,
    )


class DenyBareSpawnHookTests(unittest.TestCase):
    def test_denies_paseo_agent_run_and_import(self):
        cases = [
            'paseo agent run "x"',
            'paseo agent --host local run "x"',
            'paseo agent --host=local run "x"',
            'paseo --home /tmp/paseo-home agent --host local run "x"',
            "paseo agent import s1",
            "paseo agent --host local import s1",
            "paseo import s1",
            "paseo --host local import s1",
            'paseo run "x"',
            "paseo agent create s1",
        ]
        for cmd in cases:
            with self.subTest(cmd=cmd):
                res = run_hook({"tool_name": "Bash", "tool_input": {"command": cmd}})
                self.assertEqual(res.returncode, 2, f"expected deny for {cmd!r}: {res.stderr}")
                self.assertIn("GRD-3", res.stderr)
                self.assertIn("rolekit spawn --role <ROLE_KEY>", res.stderr)

    def test_allows_non_create_paseo_and_rolekit_spawn(self):
        cases = [
            "paseo ls",
            "paseo --host local ls",
            "paseo agent ls",
            "paseo agent --host local ls",
            "paseo agent inspect s1",
            "rolekit spawn --role task-worker+a",
        ]
        for cmd in cases:
            with self.subTest(cmd=cmd):
                res = run_hook({"tool_name": "Bash", "tool_input": {"command": cmd}})
                self.assertEqual(res.returncode, 0, f"expected allow for {cmd!r}: {res.stderr}")


if __name__ == "__main__":
    unittest.main()
