# Failure catalog

Summary: failures that the design answers, anonymized. Names, hosts, accounts and ids are placeholders. Each row gives the failure, what the operator saw, and the control that now answers it.

| # | Failure | What the operator saw | Control |
|---|---|---|---|
| 1 | A reader went blind and its output looked fine. | A count of 0 read as "nothing to do". | `beat --ok --count 0` needs a proof and a canary; a silent reader gives one alarm (`drill blind-reader`). |
| 2 | A reply went to a session that was already gone. | A sender waited, no error. | Reply by role key, not by session id (`drill lost-reply`). |
| 3 | A session id written in a brief went stale. | A message to a retired holder. | Session ids live only in `leases`; a send to a `retired` session never leaves the adapter. |
| 4 | A harmless step stopped for a permission prompt. | An unattended night with a blocked worker. | `two-way` effectors proceed in the same call; one `BLOCKED` row for a `one-way` call (`drill door-replay`). |
| 5 | A deploy was approved by the wrong session. | The approval reached a manager, not the worker that ran. | One approval reaches the session that executes. |
| 6 | A holder that could not take a turn was asked to rotate itself. | The rotation never ran. | Code rotates and archives; zero calls to the failed holder (`drill replace-holder`). |
| 7 | Many spawns at once used all capacity. | Every spawn failed, none said why. | One admission path; `closed until <T>` (`drill spawn-gates`, `drill closed-pool`). |
| 8 | The owner list grew faster than anyone read it. | Items with no due time, duplicates. | Caps, dedupe and a reserved slot for the oldest item (`drill desk-flood`). |
| 9 | A summary model gave bad output. | A wrong group summary. | Code shows the raw view and raises no alarm (`drill bad-summarizer`). |
| 10 | A tool claimed "sent" with no proof. | A message marked sent that nobody got. | Code owns each claim of `ok`, `sent`, a time or a count. `uncertain` never replays. |
| 11 | A test touched live state. | A real roster changed by a test. | Tests and drills run only on a sandbox home with an offline adapter (`fake`, the sandboxed `cli` adapter, or a `paseo` replay); live daemons and network adapters are refused (`GEN-2`). |
| 12 | The monitor host went down. | No alarm, because the alarm lived on that host. | A documented limit: keep an independent observer ([limits](limits.md)). |
