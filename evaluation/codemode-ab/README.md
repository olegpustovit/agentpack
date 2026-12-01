# Code mode A/B evaluation

Run from the checkout on gigacomp with the local gateway and Claude available.
The harness reads the gateway's loopback address and bearer from the Agentpack
home. It requires the local CLI and both gateways to run v0.14.5-dev.410 or
newer, with kyiv-grid synced in Topology. The account needs Agentpack tools,
remote commands and a recent Claude folder on kyiv-grid.

```sh
go build -o .build/codemode-ab ./evaluation/codemode-ab
.build/codemode-ab -dry-run
.build/codemode-ab > .build/codemode-ab-results.jsonl
```

Use `-task two-machines` to repeat just the two-machine trials.
The dry run measures one shell-replacement coding trial. The full run makes
three trials per task and arm, rotating the order of the arms across repeats.
Each trial starts an Opus 5.5 chat in a fresh temporary Git repository registered
with `ap claude --version`. The two-machines control uses a Sonnet helper in a
recent folder on kyiv-grid and runs its read-only check in `/tmp`. The output
checker expects `gigacomp` and `MEGACOMP` from the two hosts’ `hostname -s`.

- A turns code mode off.
- B turns code mode on and replaces the built-in shell for the coding task.
- C runs only the coding task with code mode on and the built-in shell retained,
  so comparing B with C measures the shell switch independently.

The harness patches only `code_mode` and `replace_shell` on the owner defaults
and restores both as soon as the start request returns. It uses the owner's
existing bypass and helper settings. The harness stops each trial and its
helpers, including after Ctrl-C. It records a pending approval as a failed trial
and never answers one. If a provider error ends the turn before usage data is
available, the harness writes the failure and stops the benchmark. A machine or gateway outage can prevent cleanup or
restoration. The harness reports those failures.

Standard output is JSONL with one row per trial. Cost, turns and token counts
come from `/api/usage` for the parent chat and its helpers. A missing usage row
or a negative `cost_micros` represents unavailable cost. Wall time runs from
session setup to the first observed completion or approval wait. Use the same
pass rate and lower cost as the decision rule for enabling either setting.
