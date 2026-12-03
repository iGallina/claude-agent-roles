#!/bin/sh
# Second-adopter test (REL-1 to REL-3): runs each drill of the README offline on a sandbox home.
#   sh scripts/second_adopter.sh            uses `rolekit` from PATH, or $ROLEKIT_BIN
# Prints one line per step: ok or FAIL. Exits 1 when any step fails. No account, no model, no network.
set -u
BIN="${ROLEKIT_BIN:-rolekit}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT" || exit 1
fail=0
run() {
  label="$1"; shift
  if "$@" >/dev/null 2>&1; then echo "ok    $label"; else echo "FAIL  $label"; fail=1; fi
}
run "rolekit --version" "$BIN" --version
ROLEKIT_HOME="$("$BIN" init --sandbox 2>/dev/null | tail -n 1)"
if [ -z "$ROLEKIT_HOME" ] || [ ! -d "$ROLEKIT_HOME" ]; then
  ROLEKIT_HOME="$(mktemp -d)"
  echo "FAIL  init --sandbox (using a plain temp home)"; fail=1
fi
export ROLEKIT_HOME ROLEKIT_RUNNER=fake
run "solo preset loads (default roster)" "$BIN" list
cp presets/six-roles.json "$ROLEKIT_HOME/roster.json"
run "six-roles preset loads" "$BIN" list
rm -f "$ROLEKIT_HOME/roster.json"
for d in blind-reader lost-reply door-replay replace-holder spawn-gates closed-pool desk-flood bad-summarizer; do
  run "drill $d" "$BIN" drill "$d"
done
run "adapter --fixture paseo" "$BIN" adapter --fixture paseo
run "doctor" "$BIN" doctor
run "build --check" "$BIN" build --check
run "python tests" python3 -m unittest discover -s tests
if python3 scripts/leak_scan.py 2>&1 | grep -q "leak-scan: 0 hits"; then echo "ok    leak scan"; else echo "FAIL  leak scan"; fail=1; fi
exit "$fail"
