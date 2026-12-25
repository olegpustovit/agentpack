# Claude harness library

## Terminal session lifecycle, ABI 1.2

Operation 10 (capability mask `0x200`) takes no inputs. It returns the
terminal resume flag and hook timeout in seconds, followed by NUL-separated
event, matcher, and state triples. The host appends the opaque native session
ID to the resume flag. It adds the state hooks to the launch's settings and
keeps the existing hooks. The host also quotes the executable and worker
session ID and handles the state report. The recipe itself needs neither
session ID. ABI 1.1 and 1.0 use the host's fallback recipe.

## ACP bootstrap, ABI 1.3

Operation 11 (capability mask `0x400`) takes one field, the UTF-8 bytes
`true` or `false` for replacing native subagents. The reply contains five
NUL-separated fields and an optional sixth field, in this order.

1. Exact adapter package pin, `@agentclientprotocol/claude-agent-acp@0.100.0`.
2. Whether the adapter queues prompts during a turn.
3. Whether it accepts native steering during a turn.
4. Whether to prepare session plugins and settings when opening or resuming a session.
5. The environment prefix `CLAUDE_CODE_EXECUTABLE=`. Append the resolved executable path.
6. The optional assignment `CLAUDE_CODE_DISABLE_WORKFLOWS=1` when replacing subagents.

The caller resolves the pinned adapter through its verified cache, selects the
credential environment, spawns the subprocess, and uses the existing plugin
and settings operations for the session frame. The host checks the native
pin against its preflight pin. Older libraries use operation 7 for the command
environment when available. Published ABI 1.0 also has the
host recipe. The published ABI and product release pin are preserved.
