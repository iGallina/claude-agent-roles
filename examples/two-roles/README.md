# Two roles

One Project Manager per area and a Task Worker for each bounded task. The smallest chain that still has a reviewer.

```sh
ROLEKIT_HOME="$(mktemp -d)"; export ROLEKIT_HOME
rolekit init --sandbox
cp examples/two-roles/roster.json "$ROLEKIT_HOME/roster.json"
rolekit list
```

Keys: `project-manager+checkout`, `task-worker+fix-race`.
