"""Judges what the stub received against what rolekit accepted. Never reads rolekit's `status`."""


def judge(accepted, receipts, holders, killed=False):
    """accepted: {row: {to, at}} for calls that exited 0. holders: {role: [{agent, from_seq,
    to_seq}]}, a retired holder has `to_seq` set. Returns the reds, empty when green."""
    reds = []
    by_row = {}
    for r in receipts:
        if "behavior" in r and r["behavior"] != "queue":
            reds.append(f"behavior: row {r['row']} was sent with --behavior {r['behavior']}, not queue")
        if r["state"] in ("running", "tool"):
            reds.append(f"running: row {r['row']} reached a holder whose turn is running")
        if r["row"] is None:
            continue
        by_row.setdefault(r["row"], []).append(r)
        if r["row"] in accepted:
            role = accepted[r["row"]]["to"]
            if not any(h["agent"] == r["agent"] and h["from_seq"] <= r["seq"]
                       and (h["to_seq"] is None or r["seq"] < h["to_seq"])
                       for h in holders.get(role, [])):
                reds.append(f"wrong: row {r['row']} for {role} reached another or retired session")
    prompts = {}
    for r in receipts:
        if r.get("pass", 1) > 1:  # 1: its rolekit is dead, the pass is unknown
            prompts.setdefault((r["pass"], r["agent"]), set()).add(r["prompt"])
    reds += [f"grouped: one pass sent {len(n)} prompts to one holder" for n in prompts.values()
             if len(n) > 1]
    reds += [f"lost: row {row} exited 0 and never arrived" for row in accepted if row not in by_row]
    for row, got in by_row.items():
        if len(got) > 1 and not (killed and len({g["delivery"] for g in got}) == 1):
            reds.append(f"repeat: row {row} arrived {len(got)} times")
    return sorted(reds, key=lambda s: not s.startswith("lost"))
