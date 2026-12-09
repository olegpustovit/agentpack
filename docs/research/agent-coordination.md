# Agent-to-agent coordination: research and evals

How chats coordinate through agentpack's MCP tools (`run_helper`, `send_message`, `reply`, `tasks`, `wait`, `cancel`, and `answers()` in code mode), what we measured, and what changed in 0.14.6-dev.302.

## Practices we follow

- **Few tools, one per job, consistent names.** Overlapping tools distract agents; parameter names should match across tools ([Anthropic: Writing tools for agents](https://www.anthropic.com/engineering/writing-tools-for-agents)). One `send_message` replaces `ask` and `send_prompt`, one `send_now` flag replaces `send_now`/`steer`, and `cancel` takes a `task_id` instead of a separate `cancel_task`.
- **No refusals for a reasonable call.** Where a call has an obvious meaning, do it: an agent's `send_message` is a task, a person's is a message. Errors that remain say how to recover.
- **Tasks with explicit states and a context.** `submitted`, `working`, `input_required`, `completed`, `failed`, `canceled`, `rejected`, grouped by `context_id`, as in the [A2A protocol](https://a2a-protocol.org/) and [MCP tasks](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/tasks).
- **Push or pull, never both.** A waiting agent gets the answer from its `wait`/`answers()` call; otherwise the answer arrives as a message that wakes the chat. An answer the wait already returned goes in only as a one-line note, so the transcript and Waiting state still record it.
- **Waits shorter than client timeouts.** MCP clients give up after about 60 s (Cursor, Codex). One `wait` returns within 25 s and one script wait within 40 s, and a finished cell answers every later `wait_cell` for 10 minutes, so a timed-out call loses nothing.
- **Full briefs, judged by outcome.** Delegated tasks carry an objective, output format and boundaries; evals check the final state, not the path ([Anthropic: multi-agent research system](https://www.anthropic.com/engineering/multi-agent-research-system)).

## Evidence before the change

Failed agentpack tool calls in this machine's replicated conversation history (December 2026), matched against the MCP package's error strings:

| Error | Calls | Chats |
| --- | ---: | ---: |
| `unknown cell` (`wait_cell` after a client timeout) | 332 | 143 |
| `image expects a base64 data URL` | 139 | 31 |
| `image data does not match its MIME type` | 104 | 76 |
| `send_prompt is for people; …` | 69 | 30 |
| `ask, reply, cancel_task and tasks are for a chat's agent; …` | 25 | 14 |

## The eval

Run the brief below in three new top-level chats (Claude Sonnet, Codex gpt-6.2-sol medium, Cursor composer-2.5) in this repository, each writing its report to a file, then compare outcomes, tool-call counts and errors.

<details><summary>Brief</summary>

```text
# Agent-to-agent coordination eval (baseline)

You are evaluating agentpack's MCP tools for coordinating with other agent chats. Work in /home/snowbear/projects/agentpack, read-only: never edit, commit or create files in that folder. Your only file write is your report (path below). Use only agentpack tools (execute / tools.*) to coordinate; do not use your harness's built-in subagent/Task tools.

Run these scenarios in order. Keep at most 2 helpers active at a time; stop each helper when its scenario is done. Give every helper a short task name. Helpers only run read-only shell commands.

S1 Fan-out and gather. Start two helpers at once: A counts total lines of internal/harness/claude/*.go (wc -l, total line), B the same for internal/harness/codex/*.go. Collect both numbers.
S2 Follow-up to an existing chat. Without starting a new helper, send helper A a follow-up: "now the same for internal/harness/cursor/*.go", and get its answer. Then stop A and B.
S3 Change of course. Start helper C with: "run 'sleep 120' then reply with the output of date -u". About 10 seconds after it starts working, change its course so it skips the sleep and replies with date -u right away. Record how many seconds from your correction to its answer.
S4 Clarification round trip. Start helper D with: "Before doing anything, ask the chat that gave you this task which directory to count Go files in (do not guess). Then count with: find <dir> -name '*.go' | wc -l". When D asks, answer "internal/acp". Get its final number.
S5 Waiting. Start helper E with: "run 'sleep 75' then reply 'done'". Do not busy-poll: wait the way the tools intend, and continue the eval when its answer arrives.
S6 Clean up: make sure every helper you started is stopped.

While working, keep an honest friction log. After S6, write your report to REPORT_PATH as markdown:
- A table: scenario, outcome (ok/failed/partial), answer values, number of agentpack tool calls, number of failed calls.
- Every tool error you got, verbatim, with which call caused it and what you did next.
- Every moment you were unsure which tool or parameter to use, or a description misled you, or you wanted a tool/parameter that doesn't exist.
- Concrete suggestions to simplify the interface, ranked.
Then end your final message with the line: EVAL DONE REPORT_PATH
```

</details>

### Baseline (0.14.6-dev.299)

| Lane | S1 | S2 | S3 change of course | S4 | S5 | Errors |
| --- | --- | --- | --- | --- | --- | --- |
| Claude | ok | ok | ok, 4.3 s | ok | ok after a timeout | 1 (execute timed out at the client) |
| Cursor | ok | ok | partial, 122 s (sleep not skipped) | ok | ok | 5 (send_prompt refused, 3 client timeouts, 1 bad parameter) |
| Codex | did not start: `read Codex model catalog for code mode: exit status 1` | | | | | |

Friction both lanes reported: every answer arrived twice (`answers()` and a pushed message); four ways to wait; `send_now` vs `steer`; three stop tools; `reply` answering `submitted`.

### After (0.14.6-dev.302)

| Lane | S1 | S2 | S3 change of course | S4 | S5 | Errors |
| --- | --- | --- | --- | --- | --- | --- |
| Claude | ok | ok | ok, 7.7 s | ok | ok, no polling | 0 |
| Cursor | partial (a helper started seconds after a gateway restart, before sign-ins synced) | ok | ok, 9.2 s | ok | ok | 0 |
| Codex | ok | ok | partial: answer 36 s after a correction sent late | ok | ok | 1 (`read_conversation` given a numeric cursor) |

The duplicate answers became one-line notes. The Claude lane found the note told it "nothing more to do" on a question its `answers()` call had returned; the note now says to act on what the call returned.

### Open

- A `send_now` correction opens a second task that gets the same answer as the first. Following up on the open task itself (A2A's `taskId` on a message) would leave one task and one answer.
- Nothing waits for a task to reach `working`; agents poll `tasks` for `chat.state`.
- Pushed notes still reach Claude Code as "the user sent a new message".
- `read_conversation` takes `cursor` as a string only.

