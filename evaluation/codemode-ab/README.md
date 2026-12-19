# Code mode A/B evaluation

The results are archived here. The original harness and the commands below run
from the pre-cutover checkout at `cd114a0b`.

Run from that checkout on gigacomp with the local gateway and Claude available. `-harness codex` runs the parent chats on Codex (its default model), and `-harness omp` or `-harness opencode` on those agents; helpers stay Claude Sonnet.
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
The dry run measures one code-mode coding trial. The full run makes
three trials per task and arm, rotating the order of the arms across repeats.
Each trial starts an Opus 5.5 chat in a fresh temporary Git repository registered
with `ap claude --version`. The two-machines control uses a Sonnet helper in a
recent folder on kyiv-grid and runs its read-only check in `/tmp`. The output
checker expects `gigacomp` and `MEGACOMP` from the two hosts’ `hostname -s`.
The `mcp` task adds a path package whose stdio MCP server returns a per-trial word; the agent must call it and save the word. In arm B the server is reachable only from scripts.

- A turns code mode off: the agent keeps its own tools (for Codex, its own code mode).
- B turns code mode on, which hides the agent's own shell and file tools.

The harness patches only `code_mode` on the owner defaults
and restores it as soon as the start request returns. It uses the owner's
existing bypass and helper settings. The harness stops and closes each trial and
its helpers, including after Ctrl-C, so trial chats move to History. It records a
pending approval as a failed trial and never answers one, except that
`-approve-remote` allows a two-machines code-mode chat's pending `sh` prompts for
kyiv-grid and records how many it answered in `approvals`. Before counting the
native arm's helper, it waits for a fresh kyiv-grid sync.

Another deploy to gigacomp during a run silently changes the arm under test.
Record `sha256sum ~/.local/bin/ap` before and after a run and discard it if they
differ. If a provider error ends the turn before usage data is
available, the harness writes the failure and stops the benchmark. A machine or gateway outage can prevent cleanup or
restoration. The harness reports those failures.

Standard output is JSONL with one row per trial. Cost, turns and token counts
come from `/api/usage` for the parent chat and its helpers. A missing usage row
or a negative `cost_micros` represents unavailable cost. Wall time runs from
session setup to the first observed completion or approval wait. Use the same
pass rate and lower cost as the decision rule for enabling either setting.
