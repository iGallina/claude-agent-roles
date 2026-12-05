#!/usr/bin/env python3
"""Harness Stop / turn-end hook (DSK-26, F-101): run `rolekit desk check-turn` on a session's turn end.

Repo-only file (NOT installed by rolekit). Wire as a Stop or turn-end hook so a session that asks
the owner a free-text question outside the Desk is refused before the turn reaches the owner.

Protocol:
  - Reads hook JSON object (or plain turn text) on stdin or first CLI argument.
  - Extracts the assistant turn text from `last_assistant_message`, `assistant_message`, `text`,
    `turn_text`, `message`, `content`, or the last assistant entry of `transcript_path`.
    If the JSON object is a structured Desk ask (no hook text fields), passes it as-is.
  - Invokes `rolekit desk check-turn --payload <tmpfile>` (`ROLEKIT_BIN` overrides `rolekit`).
  - Exit 0: turn passed (or empty turn text).
  - Exit 2: refused by DSK-26; prints the refusal message to stdout and stderr.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile

TEXT_KEYS = (
    "last_assistant_message",
    "assistant_message",
    "turn_text",
    "text",
    "message",
    "content",
)
VALID_CMD = "rolekit desk check-turn --payload <PATH>"


def _extract_from_transcript(path: str) -> str:
    if not path or not os.path.isfile(path):
        return ""
    last = ""
    try:
        with open(path, encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                try:
                    entry = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if not isinstance(entry, dict):
                    continue
                role = str(entry.get("role") or entry.get("type") or "").lower()
                if role in ("user", "system"):
                    continue
                for key in ("text", "content", "message"):
                    val = entry.get(key)
                    if isinstance(val, str) and val.strip():
                        last = val.strip()
                        break
                    if isinstance(val, list):
                        parts = [
                            p.get("text", "")
                            for p in val
                            if isinstance(p, dict) and isinstance(p.get("text"), str)
                        ]
                        joined = "\n".join(p for p in parts if p).strip()
                        if joined:
                            last = joined
                            break
    except OSError:
        return ""
    return last


def extract_payload(raw: str) -> tuple[str, str | None]:
    """Return (payload_for_check_turn, optional_session_id)."""
    stripped = raw.strip()
    if not stripped:
        return "", None
    try:
        parsed = json.loads(stripped)
    except json.JSONDecodeError:
        return stripped, None

    if not isinstance(parsed, dict):
        return stripped, None

    session_id = parsed.get("session_id")
    if not isinstance(session_id, str) or not session_id.strip():
        session_id = None

    for key in TEXT_KEYS:
        val = parsed.get(key)
        # H-16: an empty text key must not hide the transcript fallback.
        if isinstance(val, str) and val.strip():
            return val.strip(), session_id
        if isinstance(val, dict):
            for subkey in ("text", "content"):
                inner = val.get(subkey)
                if isinstance(inner, str) and inner.strip():
                    return inner.strip(), session_id

    transcript = parsed.get("transcript_path")
    if isinstance(transcript, str) and transcript.strip():
        return _extract_from_transcript(transcript.strip()), session_id

    # Structured Desk ask JSON passed directly to check-turn.
    if any(k in parsed for k in ("summary", "kind", "options", "project", "scope")):
        return stripped, session_id

    return "", session_id


def _refuse(msg: str, code: int = 2) -> int:
    print(msg)
    print(msg, file=sys.stderr)
    return code


def main() -> int:
    raw = sys.argv[1] if len(sys.argv) > 1 else sys.stdin.read()
    payload, session_id = extract_payload(raw)
    if not payload:
        return 0

    rolekit_bin = os.environ.get("ROLEKIT_BIN") or "rolekit"
    env = os.environ.copy()
    if not env.get("ROLEKIT_SESSION") and session_id:
        env["ROLEKIT_SESSION"] = session_id

    tmp_path = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", prefix="rolekit-turn-", suffix=".txt", delete=False
        ) as tmp:
            tmp.write(payload)
            tmp_path = tmp.name

        proc = subprocess.run(
            [rolekit_bin, "desk", "check-turn", "--payload", tmp_path],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as exc:
        return _refuse(
            f"refused DSK-26: cannot execute {rolekit_bin} ({exc}). Valid: {VALID_CMD}",
            code=2,
        )
    finally:
        if tmp_path and os.path.exists(tmp_path):
            try:
                os.unlink(tmp_path)
            except OSError:
                pass

    if proc.returncode == 0:
        return 0

    msg = (proc.stderr or proc.stdout).strip()
    if not msg:
        msg = f"refused DSK-26: turn end refused. Valid: {VALID_CMD}"
    return _refuse(msg, code=proc.returncode)


if __name__ == "__main__":
    sys.exit(main())
