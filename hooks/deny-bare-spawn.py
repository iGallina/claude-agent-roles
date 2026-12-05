#!/usr/bin/env python3
"""Harness hook (GRD-3): deny a bare session-create call that does not pass through `rolekit spawn`.

Repo-only file (NOT installed by rolekit). Wire as a PreToolUse hook when an adapter declares
`spawn` as `enforced`.

Protocol:
  - Reads tool-call JSON object on stdin (or first CLI argument).
  - Exit 0: allowed (non-create tool, legitimate `rolekit spawn`, or `ROLEKIT_SPAWN_ADMITTED=1`).
  - Exit 2: denied bare session-create call, or empty/invalid/non-object hook payload;
    prints requirement ID `GRD-3` and the valid command `rolekit spawn --role <ROLE_KEY>`.
"""
import json
import os
import re
import shlex
import sys

BARE_TOOL_NAMES = {
    "create_agent",
    "create-agent",
    "session_create",
    "session-create",
    "mcp__paseo__create_agent",
    "mcp_paseo_create_agent",
}

BARE_CMD_PATTERNS = [
    re.compile(
        r"\bpaseo\b(?:\s+-\S+)*\s+(?:run|import|create-agent|agent(?:\s+-\S+)*\s+(?:create|run|import))\b"
    ),
    re.compile(r"\bcreate_agent\b"),
    re.compile(r"\bsession-create\b"),
]

# Global `paseo` options that take a separate value (`paseo --host local run ...`, F-43).
PASEO_VALUE_FLAGS = {"--host", "--home", "--format", "-o"}

VALID_CMD = "rolekit spawn --role <ROLE_KEY>"


def _is_bare_tool(tool_name: str) -> bool:
    name = tool_name.strip().lower()
    if name in BARE_TOOL_NAMES:
        return True
    return name.endswith("__create_agent") or name.endswith("_create_agent")


def _extract_command(tool_input) -> str:
    if not isinstance(tool_input, dict):
        return ""
    for key in ("command", "CommandLine", "cmd"):
        val = tool_input.get(key)
        if isinstance(val, str):
            return val
    return ""


def _tokens(command: str) -> list:
    """Split a shell line into words; `;`, `&&`, `|` and friends become their own tokens."""
    lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    lexer.commenters = ""
    try:
        return list(lexer)
    except ValueError:
        return command.split()


def _skip_paseo_options(tokens: list, idx: int) -> int:
    while idx < len(tokens) and tokens[idx].startswith("-"):
        if tokens[idx] == "--":
            idx += 1
            break
        idx += 2 if tokens[idx] in PASEO_VALUE_FLAGS else 1
    return idx


def _paseo_creates(tokens: list) -> bool:
    """True when a `paseo` word is followed (past its global options) by a create subcommand."""
    for i, tok in enumerate(tokens):
        if os.path.basename(tok) != "paseo":
            continue
        j = _skip_paseo_options(tokens, i + 1)
        if j >= len(tokens):
            continue
        sub0 = tokens[j]
        if sub0 in ("run", "import", "create-agent"):
            return True
        if sub0 == "agent":
            k = _skip_paseo_options(tokens, j + 1)
            if k < len(tokens) and tokens[k] in ("create", "run", "import"):
                return True
    return False


def _is_bare_shell_create(command: str) -> bool:
    cmd = command.strip()
    if not cmd:
        return False
    # F-43: never bypass bare-create detection because `rolekit spawn` appears in a comment or
    # compound command (`paseo agent create x # rolekit spawn`), nor because a global option
    # carries a separate value (`paseo --host local run hi`).
    if _paseo_creates(_tokens(cmd)):
        return True
    return any(p.search(cmd) for p in BARE_CMD_PATTERNS)


def check_payload(payload: dict) -> tuple[bool, str]:
    """Return (allowed, message)."""
    if os.environ.get("ROLEKIT_SPAWN_ADMITTED") == "1":
        return True, ""

    tool_name = str(payload.get("tool_name") or payload.get("tool") or "")
    tool_input = payload.get("tool_input") or payload.get("input") or {}

    if _is_bare_tool(tool_name):
        return (
            False,
            f"deny GRD-3: bare session-create tool {tool_name!r} is forbidden. valid command: {VALID_CMD}",
        )

    command = _extract_command(tool_input)
    if _is_bare_shell_create(command):
        return (
            False,
            f"deny GRD-3: bare session-create command is forbidden. valid command: {VALID_CMD}",
        )

    return True, ""


def _deny(msg: str) -> int:
    print(msg)
    print(msg, file=sys.stderr)
    return 2


def main() -> int:
    raw = sys.argv[1] if len(sys.argv) > 1 else sys.stdin.read()
    raw = raw.strip()
    if not raw:
        return _deny(f"deny GRD-3: empty hook payload. valid command: {VALID_CMD}")
    try:
        payload = json.loads(raw)
    except json.JSONDecodeError as exc:
        return _deny(f"deny GRD-3: invalid hook payload ({exc}). valid command: {VALID_CMD}")

    if not isinstance(payload, dict):
        return _deny(
            f"deny GRD-3: hook payload must be a JSON object. valid command: {VALID_CMD}"
        )

    allowed, msg = check_payload(payload)
    if not allowed:
        return _deny(msg)
    return 0


if __name__ == "__main__":
    sys.exit(main())
