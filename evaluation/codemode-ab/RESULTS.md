# Code mode A/B results

## Every harness: Cursor, Antigravity and Grok (latest)

**Code mode now covers all seven harnesses.** Grok's ACP session carries an `agentProfile`
whose `disallowedTools` removes its shell, file, patch, search and monitor tools. Antigravity
starts with `--agent agentpack-code-mode`, a staged agent that allows only `read_file`, web
search, questions, steps, tasks and the agentpack MCP server. Cursor cannot hide anything,
so the worker refuses the commands it asks permission for. A `preToolUse` hook in its staged
home denies `Write`, `Delete`, `Shell` and every MCP tool except agentpack's. The hook only
denies when the Cursor process has `AGENTPACK_CODE_MODE` set, because the staged home is shared
by every chat of a mode.

A connected MCP tool now returns its `structuredContent` to a script, or its text as one
string, instead of MCP's `{content: [...]}` envelope. Cursor's scripts wrote
`[object Object]` with the envelope and failed 0/3 (`results/mcp-cursor-hook-raw-result.jsonl`).

`mcp` task, three runs per arm, medians, measured December 3, 2026 on gigacomp:

| Harness | Arm | Passes | Tokens | Wall time |
| --- | --- | ---: | ---: | ---: |
| Cursor (its default model) | A native | 3/3 | not reported | **13.5 s** |
| Cursor (its default model) | B code mode | 3/3 | not reported | 14.3 s |
| Grok (its default model) | A native | 3/3 | 168,422 ($0.131) | 54.1 s |
| Grok (its default model) | B code mode | 3/3 | **64,622 ($0.073)** | **18.1 s** |
| Antigravity (its default model) | A native | 2/3 | 430,825 | 169.2 s |
| Antigravity (its default model) | B code mode | **3/3** | **22,200** | **33.1 s** |
| Claude Opus 5.5, results unwrapped | A native | 3/3 | 94,349 ($0.128) | 7.5 s |
| Claude Opus 5.5, results unwrapped | B code mode | 3/3 | 89,171 ($0.146) | 8.3 s |

Binary hashes matched before and after each batch (`d0b5031b` for Antigravity, `85dabba6` for
Cursor and Claude). Files: `results/mcp-agy.jsonl`, `results/mcp-cursor.jsonl`,
`results/mcp-claude-unwrapped.jsonl`, `results/mcp-grok.jsonl`.

- **Antigravity over ACP never offers package MCP servers to its agent.** This was reproduced
  with a bare plugin and no agentpack agent file. Native runs found the server's schema files
  and either gave up or launched the server script by hand. Code mode is the only way it
  reaches them.
- **Cursor still tries the native MCP tool once**, because its staged `mcp.json` lists the
  server. The hook denies the call, and the agent then uses one `execute`. Cursor reports no
  token usage, so only wall time compares.
- **Claude's cost varies between runs.** Code mode cost $0.146 against $0.125 the previous
  time on the same task. The results change touched only the script's return value.
- **OpenCode on the free model fails code mode.** The free `opencode/big-pickle` model answers
  "Free usage limit reached" to any request that denies `read` or `edit`, and the plain request
  succeeds a minute later (`results/mcp-opencode.jsonl`, code mode 0/3). On OpenAI, borrowed
  from Codex's sign-in (`-model openai/gpt-5.6-sol`, binary `6bfb738e`), both tasks pass:

  | Task | A native | B code mode |
  | --- | --- | --- |
  | MCP | 3/3, 13,530 tokens, 12.1 s | 3/3, **9,827** tokens, **7.5 s** |
  | Coding | 3/3, 14,100 tokens, 17.3 s | 3/3, **10,517** tokens, **16.6 s** |

  (`results/mcp-opencode-openai.jsonl`, `results/coding-opencode-openai.jsonl`)
- **Grok reaches `execute` through its MCP meta-tools** (`search_tool`, `use_tool`). Its file
  write and check ran inside scripts (`results/mcp-grok.jsonl`, binary `85dabba6`).

## Package MCP servers inside scripts, and more harnesses

**Every MCP server a package stages now runs inside scripts instead of beside `execute`,
and OpenCode and OMP get code mode.** The gateway starts a package's local MCP server
itself, in the chat folder with its staged environment and any Vault environment
values, and calls HTTP servers directly or through their Vault login. Claude, Codex and
OpenCode no longer list those servers. OMP still does, because it cannot hide one server
per session. `execute`'s description now lists each connected tool's call shape, so a
script calls one without a `tool_search` first. The file tools run the hooks of
`Read`, `Write` and `Edit`. Codex code mode chats get web search back: the copied model
catalog turns responses-lite off, so web search is Codex's hosted tool again.

The new `mcp` task adds a path package whose stdio MCP server returns a per-trial word.
The agent must call it and save the word. Measured December 3, 2026 on gigacomp, three
runs per arm, medians, binary hash `e780478a…` before and after
(`results/mcp-*.jsonl`):

| Harness | Arm | Passes | Cost | Tokens | Wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| Claude Opus 5.5 | A native | 3/3 | $0.125 | 94,389 | 7.5 s |
| Claude Opus 5.5 | B code mode | 3/3 | $0.125 | **89,248** | 8.3 s |
| Codex gpt-6.2-sol | A Codex code mode | 3/3 | — | 60,541 | **13.5 s** |
| Codex gpt-6.2-sol | B agentpack code mode | 3/3 | — | **50,961** | 16.5 s |
| OMP (its default model) | A native | 3/3 | $0.071 | 102,297 | 22.6 s |
| OMP (its default model) | B code mode | 3/3 | **$0.015** | **15,126** | **6.0 s** |

OMP coding task, three runs per arm (`results/coding-omp.jsonl`): native 3/3, $0.037,
47,690 tokens, 9.0 s; code mode 3/3, **$0.023**, **23,700** tokens, **8.3 s**.

Turning responses-lite off changes every Codex turn, so the whole Codex suite ran again
(`results/responses-full-codex.jsonl`, tokens with helpers):

| Task | A Codex code mode | B agentpack code mode |
| --- | --- | --- |
| Two machines | 3/3, 354,450 tokens, 30.1 s | 3/3, **67,670** tokens, **20.4 s** |
| Fan-out, 3 helpers | 2/3, 160,454 tokens, **16.6 s** | 3/3, **131,387** tokens, 21.8 s |
| Coding | 3/3, **61,029** tokens, **13.5 s** | 3/3, 67,843 tokens, 18.1 s |
| MCP | 3/3, 75,867 tokens, **15.1 s** | 3/3, **67,605** tokens, 17.3 s |

Codex coding with code mode now uses 11% more tokens than native, where it used 16% fewer
with responses-lite on. Codex's counts vary a lot between runs: the same build's MCP arm B
used 50,961 tokens in the earlier run and 67,605 here. Three runs cannot separate
responses-lite from that noise. If coding cost matters more than web search, turn web
search back off instead.

Before `execute` listed connected tools, Claude's code mode arm spent an extra `execute`
on `tool_search` and cost more than native: $0.147 and 117,360 tokens
(`results/mcp-claude-before-listing.jsonl`).

At the time, Cursor, Antigravity and Grok had no code mode; the section above adds them. Claude keeps WebSearch, WebFetch, Skill, TodoWrite and AskUserQuestion,
Codex keeps `request_user_input`, `view_image` and its plan tool, and OpenCode and OMP keep
their web, skill, question and todo tools: none of them act on the machine, and scripts have
no equivalent. A remote MCP server that signs in with OAuth stays with the agent. OpenCode
was checked against `opencode debug agent` (1.19.6), not with a model turn.

## Code mode as the only way to act

**Code mode now replaces the agent's own tools, as Claude Code's and Codex's own code
modes do, and it is the default.** The agent sees `execute`, `wait_cell` and
`tool_search`. Scripts call `sh`, `read`, `write`, `edit`, `apply_patch`, the agentpack
tools and connected MCP tools. Claude's Bash, PowerShell, Monitor, Read, Write, Edit,
MultiEdit, NotebookEdit, Glob and Grep are disabled. Codex runs with a copy of its
model catalog that has no shell, no `apply_patch` and no Codex code mode. Only those
two harnesses get code mode.

Every arm passed every trial except one native Codex two-machine trial. Code mode
used fewer tokens on every task in both harnesses. Measured December 3, 2026 on
gigacomp with kyiv-grid. Three runs per arm, rotated, medians. The gateway binary hash
was the same before and after each run (Claude `0147e9f2…`, Codex `b08b00c7…`).
Helpers are Claude Sonnet 5.5 in both harnesses.

Claude Opus 5.5 parent (`results/full-replacement-claude.jsonl`):

| Task | Arm | Passes | Cost | Tokens | Wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| Two machines | A native | 3/3 | $0.397 | 383,761 | 21.1 s |
| Two machines | B code mode | 3/3 | **$0.130** | **68,023** | **9.0 s** |
| Fan-out, 3 helpers | A native | 3/3 | $0.282 | 216,200 | 14.3 s |
| Fan-out, 3 helpers | B code mode | 3/3 | $0.282 | **183,995** | **13.5 s** |
| Coding | A native | 3/3 | $0.123 | 70,715 | 7.5 s |
| Coding | B code mode | 3/3 | **$0.120** | **66,492** | **6.8 s** |

Codex (gpt-6.2-sol) parent, where arm A is Codex's own code mode
(`results/full-replacement-codex.jsonl`). Codex reports no cost, so compare tokens:

| Task | Arm | Passes | Tokens (parent) | Tokens (with helpers) | Wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| Two machines | A Codex code mode | 2/3 | 202,732 | 412,073 | 38.3 s |
| Two machines | B agentpack code mode | 3/3 | **50,739** | **50,739** | **17.3 s** |
| Fan-out, 3 helpers | A Codex code mode | 3/3 | 166,389 | 227,867 | 20.3 s |
| Fan-out, 3 helpers | B agentpack code mode | 3/3 | **52,276** | **113,714** | **19.6 s** |
| Coding | A Codex code mode | 3/3 | 60,887 | 60,887 | **14.3 s** |
| Coding | B agentpack code mode | 3/3 | **51,098** | **51,098** | 15.8 s |

What the trials found and what changed:

| Problem | Fix |
| --- | --- |
| A script spent a whole `execute` call on `tool_search` to learn `run_helper`'s arguments | The `execute` description lists every tool's call shape, such as `run_helper({prompt, agent?, effort?, model?})` (fan-out ran before this fix) |
| Codex in direct mode failed every turn: `Function 'web.run' is reserved for use by this model` | Every current Codex model uses responses-lite, whose `web.run` the API accepts only from Codex's own code mode, so code mode turns Codex web search off |

Gaps at the time: no Codex web search, package stdio MCP servers still direct tools, no hooks for the file tools, and code mode only in Claude and Codex. The section above closes them except where it says otherwise.

## Earlier run: code mode beside native tools

**Turn code mode on by default. Keep Replace built-in shell off.** The shipped
default for `code_mode` is now on. `replace_shell` stays off.

After the fixes below, code mode passed every trial. It cost 65% less on the
two-machine task, 3% less on the fan-out task and 2.6% more on the coding
task. The coding difference is $0.003 per trial, within run-to-run noise.
Replacing the shell cost 1.8% more than keeping it, so it does not meet the
rule that it must win on its own.

Measured on December 3, 2026 on gigacomp, with kyiv-grid as the remote machine.
Parent chats used Claude Opus 5.5 and helpers used Sonnet 5.5. Each task and arm
ran three times, with the arm order rotated. All values are medians. The
gateway binary's SHA-256 was the same before and after each run (`02621ff4…`),
so no other deploy changed the arm under test. Raw rows are in `results/`.

- A: native tools, code mode off.
- B: code mode on. For coding, the built-in shell is also replaced.
- C (coding only): code mode on, built-in shell kept.

## Final (`results/final.jsonl`)

| Task | Arm | Passes | Cost | Tokens | Wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| Two machines | A native | 3/3 | $0.405 | 415,632 | 21.8 s |
| Two machines | B code mode | 3/3 | **$0.141** | **103,384** | **10.5 s** |
| Fan-out, 3 helpers | A native | 3/3 | $0.297 | 254,012 | 16.6 s |
| Fan-out, 3 helpers | B code mode | 3/3 | **$0.287** | **211,680** | **15.8 s** |
| Coding | A native | 3/3 | $0.123 | 71,067 | 6.8 s |
| Coding | C code mode, shell kept | 3/3 | $0.124 | 75,292 | 6.8 s |
| Coding | B code mode, shell replaced | 3/3 | $0.127 | 75,550 | 8.3 s |

Code mode wins most when a step spans machines or needs several tool calls in
sequence. The native two-machine arm must start a helper chat on kyiv-grid,
which pays for a second agent. Code mode runs `tools.sh({cmd, node})` from the
same script and needed no approvals, because remote commands now follow
bypass. On a single-command coding task there is nothing to batch, so code
mode can at best match native.

Costs include the parent and every helper. Tokens count input, output, cache
reads and cache writes. In the fan-out task, both arms' helpers ran with the
owner's code mode default on.

## Before the fixes (stock dev.482)

| Task | Arm | Passes | Cost | Tokens | Wall time |
| --- | --- | ---: | ---: | ---: | ---: |
| Two machines | B code mode | 0/2, stopped for approval | — | — | — |
| Fan-out | A / B | 3/3 / 3/3 | $0.342 / $0.357 | 369,571 / 375,076 | 15.1 / 14.3 s |
| Coding | A / C / B | 3/3 each | $0.123 / $0.123 / **$0.198** | 71,056 / 71,172 / **235,874** | 7.5 / 6.8 / 15.0 s |

## What the transcripts showed, and the fixes

| Problem observed | Cost | Fix |
| --- | --- | --- |
| Every model called `tools.sh({command})`, Bash's parameter name. `sh` read only `cmd` and silently ran an empty command | 2–7 failed calls and a schema lookup per chat | `sh` accepts `command`; an empty command fails; the description shows the signature |
| A script's misnamed field, such as `reply({message})`, was silently dropped | 2 extra `execute` calls | Script tool calls reject unknown fields and list the real ones |
| `sh` returned `output` beside `stdout` and `stderr` | every log twice | Scripts get `{exit_code, stdout, stderr, truncated}`; an older peer's combined output arrives as `stdout` |
| Claude Code passed the model the JSON-escaped `structuredContent` | every newline and quote escaped again | `execute` and `wait_cell` return plain text only |
| `execute` was deferred behind tool search, and nothing said where the shell went | 1–2 round trips | `execute` is always loaded; the server instructions explain code mode |
| A remote `sh` always asked, even under bypass | stalled every remote trial | Remote commands follow bypass, like a helper started on that machine |
| Agents hand-wrote `tasks`/`wait` polling loops over several `execute` calls | 1–2 round trips and bulky results | `await answers(task_ids)` returns `[{task_id, state, result}]` |
| Helpers were told to answer with `reply` | one extra request per helper, in both arms | Helpers answer in their final message; `reply` is for early answers and questions |
| `tools.tool_search` was undefined inside scripts | a failed call | Scripts can call it |
| Agentpack tools were listed twice, directly and in scripts | larger tool list, less batching | In code mode the server lists only `execute`, `wait_cell` and `tool_search` |
| A script's `ask` did not mark the chat as waiting for a reply | idle chats looked finished | Cell rows titled `ask` open a reply wait |

The order of the fixes mattered. Before the round-trip guidance, the
shell-replaced coding arm read 89,000 cached tokens over about six requests: one
Read, Read, Edit and `execute` per step. Native Claude needed about three,
because it chains `cat`, edits and `go test` in one Bash call. The instructions
now say that each `execute` is a model round trip and should cover a whole step.
In the final run, the coding arms read 62,000 cached tokens with code mode and
58,000 without, over the same number of requests. The difference is the
always-loaded `execute` declaration and the code-mode instructions.

## Harness notes

Trials close their chats so the temporary `.codemode-ab-*` folders stay out
of the sidebar. A deploy by another session during one run replaced the binary
under test. That run was discarded, and runs are now valid only if the binary
hash is unchanged. Three trials per arm on small tasks can detect a 2× cost
difference but not a 3% one. Treat the fan-out and coding differences as parity.
