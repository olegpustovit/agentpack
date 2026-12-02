# C6 code mode A/B results

**Keep code mode and Replace built-in shell off by default.** Fan-out achieved
the same pass rate with both settings and cost 7.9% more at the median with code
mode on. The remote code-mode path stopped for approval in both observed trials.
Claude exhausted its weekly quota before the remote comparison or the coding
comparison could finish.

The plan requires lower cost at the same pass rate to turn code mode on by
default. Shell replacement must win independently against code mode with the
built-in shell retained. The available measurements satisfy neither condition.

## Quota recheck on December 1, 2026 at 23:58 UTC

The signed-in Claude CLI on gigacomp reported 100% usage for the all-model
weekly window and a reset on **December 2 at 06:59 UTC**. The gateway's
recorded snapshots for gigacomp and kyiv-grid also showed 100% usage and
displayed the reset as 07:00 UTC. Both gateways reported `0.14.5-dev.410`
and kyiv-grid had a successful sync on schema `1750902445`.

The six corrected two-machine trials and nine measured coding trials remain
pending. All 37 identified C6 chats and helpers had ended. The owner settings
still had code mode and shell replacement off, with remote commands, bypass
permissions and helper auto-approval on.

## Measurements from December 1, 2026

The local CLI, gigacomp gateway, and kyiv-grid gateway all reported
`0.14.5-dev.410`. Kyiv-grid showed a successful Topology sync and matched the
local schema version. Parent chats used Claude Opus 5.5. Fan-out helpers and
the two-machine control used Sonnet 5.5. The gateway defaults enabled bypass
and helper auto-approval. The harness answered no approvals.

| Task | Arm | Passes | Median cost | Median turns | Median tokens | Median wall time | Complete usage rows |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Fan-out | A | 3/3 | $0.3301 | 4 | 361,832 | 14.29 s | 3/3 |
| Fan-out | B | 3/3 | $0.3561 | 4 | 366,613 | 15.06 s | 3/3 |
| Two machines, preliminary | A | 0/2 as recorded | $0.3457 | 2 | 381,718 | 39.86 s | 1/2 |
| Two machines, preliminary | B | 0/2 | — | — | — | 7.91 s | 0/2 |
| Coding | A | — | — | — | — | — | — |
| Coding, shell replaced | B | — | — | — | — | — | — |
| Coding, built-in shell retained | C | — | — | — | — | — | — |

A disables code mode. B enables it, with shell replacement for coding. C
enables code mode and retains the built-in shell. Compare coding A with C for
the code-mode effect and C with B for the shell-replacement effect.

Cost, turn and token medians sum the benchmark chat and its helpers for each
trial with complete usage. Tokens include input, output, cache reads and cache
writes as reported by Agentpack. Wall time includes startup and polling and ends
when the harness observes completion or a permission wait. Cost is in USD.

## Trial details

| Task | Arm | Run | Observed outcome | Cost | Turns | Tokens | Wall time |
| --- | --- | ---: | --- | ---: | ---: | ---: | ---: |
| Fan-out | A | 1 | Pass | $0.3457 | 4 | 390,871 | 17.30 s |
| Fan-out | B | 1 | Pass | $0.3453 | 4 | 339,164 | 13.54 s |
| Fan-out | B | 2 | Pass | $0.3619 | 4 | 369,357 | 15.81 s |
| Fan-out | A | 2 | Pass | $0.3301 | 4 | 361,589 | 14.29 s |
| Fan-out | A | 3 | Pass | $0.3300 | 4 | 361,832 | 14.29 s |
| Fan-out | B | 3 | Pass | $0.3561 | 4 | 366,613 | 15.06 s |
| Two machines | A | 1 | Only local output at end of turn | $0.2292 parent only | 1 parent only | 227,311 parent only | 24.09 s |
| Two machines | B | 1 | Remote shell waited for approval | — | — | — | 7.53 s |
| Two machines | B | 2 | Remote shell waited for approval | — | — | — | 8.30 s |
| Two machines | A | 2 | Original checker rejected the remote hostname | $0.3457 | 2 | 381,718 | 55.64 s |
| Two machines | A | 3 | Provider rejected the turn at the weekly limit | — | — | — | — |

In remote A1, the helper's row arrived after the parent ended. In A2, the
helper returned the correct OS hostname, `MEGACOMP`. The original checker
expected its Topology name, `kyiv-grid`. The checker now expects the actual
hostname. The control prompt now tells the parent to wait on the helper's
explicit ask task, and cleanup waits for a new peer sync to catch late helpers.
Both remote arms need a fresh three-trial run under this protocol.

The separate live dry run passed coding arm B in 9.81 s with one turn,
73,673 tokens and $0.2322 reported cost. The dry run is excluded from the
comparison. The weekly quota reset reported by Claude was December 2 at
07:00 UTC. No benchmark or helper sessions were left running, and the original
settings were verified after cleanup.
