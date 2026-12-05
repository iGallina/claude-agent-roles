# Security policy

## Report a vulnerability

Use GitHub private vulnerability reporting: on the repository, choose Security, then Report a vulnerability. Do not open a public issue for a vulnerability. Expect a first reply within 7 days.

## Supported versions

Only the latest tagged release and `main` get fixes. The CLI is version 0.x: a minor release can change behavior.

## Operator identity

The operator is a caller that proves it. A call with `ROLEKIT_SESSION` set is a session, and operator verbs refuse it. A call with no `ROLEKIT_SESSION` is the operator only in one of two cases:

- `ROLEKIT_HOME` is a sandbox home (made by `rolekit init --sandbox`; tests and drills run there offline), or
- the operator token file exists and holds the token whose SHA-256 the store of this `ROLEKIT_HOME` keeps (`rolekit operator init` stores it; a file that only has the right shape is no proof). Its path is `$XDG_CONFIG_HOME/rolekit/operator-token` (default `$HOME/.config/rolekit/operator-token`) or `$ROLEKIT_OPERATOR_TOKEN_FILE`. The override is ignored in a sandbox home, and a file inside `ROLEKIT_HOME` is no proof. The file must be a regular file with no group or other mode bits (the check is on those bits only; `rolekit operator init` creates 0600).

`rolekit operator init` needs `ROLEKIT_HOME` and its store. It creates the file with mode 0600, prints its path and never the token, and refuses to overwrite. A session cannot run it. On a live home with no token on record, `operator init` is first use: any caller with no session runs it and becomes the operator. When the store already holds an operator token, it exits 2 with the requirement id of the verb and changes neither the file nor the stored hash, whatever path `ROLEKIT_OPERATOR_TOKEN_FILE` names. It stamps `set_at` with the CLI clock and appends one `events` row. A relative token path starts at the current directory, and `..` applies after the link of the component before it. A lost token: the operator stops every caller of this home and deletes the row with `sqlite3 "$ROLEKIT_HOME/rolekit.db" "DELETE FROM operator_proof"`; then `rolekit operator init` makes a new token. The delete is an operator act outside `rolekit` and leaves no `events` row.
Without the token, a live home refuses every call that has no `ROLEKIT_SESSION` (reads such as `list`, `status` and `desk view` too), except `init` on a new home, `doctor`, `beat`, `check`, `drill`, `presets` (also spelled `preset`) and `tick` without `--now`. `presets generate` writes files with no proof; `rolekit` never reads them back; generate again before an install. A `ROLEKIT_SESSION` that is blank (spaces only) counts as no session for the proof gate only; an operator verb still refuses a set variable, blank or not. A session id that names no active lease is refused with exit 2 by every other verb, including `status` and `pool list`; the message names the requirement id of the verb. These verbs also refuse a session: `monitor register|require-canary`, `approval record`, `door mark-reversible`, `rotate`, `archive`, `resolve`, `set`, `retire`, `sweep`, `desk close`, `desk answer`, `desk probe-moot`, `desk resolve`, `desk advisor record`, `desk advisor promote`, `desk record-*`, `outward approve|send|probe|reconcile` and `pool upsert|close|reopen`: exit 2 with the requirement id of the verb, valid command named. `tick --now` by a session exits 2 with `GEN-5` (only the operator sets the clock). A session that unsets `ROLEKIT_SESSION` gets no authority this way.
The limit that stays: a session that can write `rolekit.db` with another tool (or `touch` the `.sandbox` mark) passes each rule here; only an OS sandbox or another account stops it. The token is a file, not a secret the kernel guards. An agent that runs as the operator's own account and can read `$HOME/.config` can read it. Run agents in an OS sandbox or under another account so the file is out of their reach.
