"""Tests for hooks/check-turn-end.py (H-16, DSK-26)."""
import json
import os
import subprocess
import sys
import tempfile
import unittest

import helpers


HOOK = helpers.path("hooks", "check-turn-end.py")
QUESTION = "Should we deploy now?"


class CheckTurnEndHookTests(unittest.TestCase):
    def test_empty_last_assistant_message_falls_through_to_transcript(self):
        with tempfile.TemporaryDirectory() as tmp:
            transcript = os.path.join(tmp, "transcript.jsonl")
            with open(transcript, "w", encoding="utf-8") as fh:
                fh.write(json.dumps({"role": "assistant", "text": QUESTION}) + "\n")

            fake = os.path.join(tmp, "fake-rolekit")
            with open(fake, "w", encoding="utf-8") as fh:
                fh.write(
                    "#!/bin/sh\n"
                    'file=""\n'
                    'while [ "$#" -gt 0 ]; do\n'
                    '  if [ "$1" = "--payload" ]; then shift; file="$1"; fi\n'
                    "  shift\n"
                    "done\n"
                    f'if grep -F "{QUESTION}" "$file" >/dev/null 2>&1; then exit 2; fi\n'
                    "exit 0\n"
                )
            os.chmod(fake, 0o755)

            for empty_val in ("", "   "):
                payload = {
                    "last_assistant_message": empty_val,
                    "transcript_path": transcript,
                }
                res = subprocess.run(
                    [sys.executable, "-I", HOOK, json.dumps(payload)],
                    capture_output=True,
                    text=True,
                    env={"PATH": os.environ.get("PATH", ""), "ROLEKIT_BIN": fake},
                    check=False,
                )
                self.assertEqual(
                    res.returncode,
                    2,
                    f"empty last_assistant_message={empty_val!r} must fall through to transcript: "
                    f"stdout={res.stdout!r} stderr={res.stderr!r}",
                )
                self.assertIn("DSK-26", res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
