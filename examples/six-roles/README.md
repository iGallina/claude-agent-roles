# Six roles

The full chain of the repository README. `roster.json` equals `presets/six-roles.json`.

```sh
ROLEKIT_HOME="$(mktemp -d)"; export ROLEKIT_HOME
rolekit init --sandbox
cp examples/six-roles/roster.json "$ROLEKIT_HOME/roster.json"
rolekit list
```

Keys: `chief-of-staff`, `account-manager+client-a`, `project-manager+checkout`, `personal-assistant`, `task-worker+fix-race`, `researcher+why-slow`.
