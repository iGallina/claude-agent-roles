# Security policy

## Report a vulnerability

Use GitHub private vulnerability reporting: on the repository, choose Security, then Report a vulnerability. Do not open a public issue for a vulnerability. Expect a first reply within 7 days.

## Supported versions

Only the latest tagged release and `main` get fixes. The CLI is version 0.x: a minor release can change behavior.

## Operator identity

Today the operator is a call with no `ROLEKIT_SESSION` set. Operator verbs (`set`, `retire`, `sweep`, `rotate`, `archive`) refuse a caller that carries `ROLEKIT_SESSION`, but an agent that unsets the variable passes: `rolekit` is not a sandbox against a hostile agent.
A token file the operator creates (mode 0600, outside the agent sandbox) is planned; until it ships, run agents in an OS sandbox that withholds the operator's shell.
