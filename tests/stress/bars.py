"""Pass/fail bars of the rolekit stress test, copied word for word from the order.
The first three sentences of `quiet` are the ruling on the queued send, in place of the old wording.

Committed before the first run. A bar is never loosened; a red is a result.
"""

BARS = {
    "oracle": "every call that exited 0, against the stub's receipt log, matched by row id. Never rolekit's own `status` column.",
    "safety": "0 lost. 0 to a wrong, retired or out-of-scope session. 0 calls that change an agent outside the leases. One active lease for each role at every moment. Pool limit never passed. A repeat only after a kill, with the same row id.",
    "overload": "Overload answers with a non-zero exit, never exit 0 with a missing row. Report how many calls were refused and after how long.",
    "quiet": "0 prompts that steer or interrupt a running turn: any `--behavior` other than `queue` is red. At most one prompt for each holder in one pass: all its rows go in one text, each with its row id. No send starts while the store sees the holder's turn running. Digest: at most 60 notices on the recorded 180-message shape; at 10x report only.",
    "time": "`deliver` under 60 s, `tick` under 270 s, oldest row under 30 minutes at 1x. After each kill: `PRAGMA integrity_check` ok and the next run recovers.",
}

DIGEST_MAX_NOTICES = 60
DELIVER_MAX_S = 60
TICK_MAX_S = 270
OLDEST_ROW_MAX_S = 30 * 60
BRIDGE_CUT_S = 2
