#!/usr/bin/env bash
# state-reporter.sh — fine-grained task status reporter for claude-code-monitor.
#
# Usage: state-reporter.sh <status> [message]
#   status: startup | running | waiting | error | remove
#
# Reads the Claude Code hook JSON payload from stdin, extracts session_id,
# and writes a tiny status file at ~/.claude-monitor/states/{session_id}.json.
#
# The "remove" status signals session end: the backend will delete the state
# file and remove the session from the panel.
#
# Registered in ~/.claude/settings.json for these hook events:
#   SessionStart(matcher=startup)  -> startup
#   UserPromptSubmit               -> running
#   Notification(matcher=permission_prompt) -> waiting "Permission required"
#   Notification(matcher=idle_prompt)       -> waiting "Idle input required"
#   Stop                           -> waiting "Waiting for input"
#   StopFailure                    -> error
#   SessionEnd                     -> remove
set -u

STATUS="${1:-waiting}"
MESSAGE="${2:-}"

# Capture hook payload from stdin (Claude Code passes JSON via stdin).
INPUT="$(cat || true)"

# Delegate JSON parsing / file writing to python3 to keep this script portable.
# Hooks must never break the Claude Code session, so swallow any python error.
STATUS="$STATUS" MESSAGE="$MESSAGE" INPUT="$INPUT" python3 <<'PYEOF' || true
import json
import os
import pathlib
import time

status = os.environ.get("STATUS", "waiting")
message = os.environ.get("MESSAGE", "")
input_str = os.environ.get("INPUT", "") or ""

try:
    data = json.loads(input_str) if input_str.strip() else {}
except Exception:
    data = {}

session_id = data.get("session_id") or f"unknown-{os.getpid()}"

states_dir = pathlib.Path.home() / ".claude-monitor" / "states"
states_dir.mkdir(parents=True, exist_ok=True)
state_file = states_dir / f"{session_id}.json"

# "remove" signals session end — delete the state file.
if status == "remove":
    if state_file.exists():
        state_file.unlink()
    exit(0)

state = {
    "session_id": session_id,
    "status": status,
    "message": message,
    "ts": time.time(),
}

tmp = state_file.with_suffix(".json.tmp")
tmp.write_text(json.dumps(state) + "\n")
os.replace(tmp, state_file)
PYEOF
