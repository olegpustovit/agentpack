// Command and flag metadata from the Go public command inventory.
use super::{Command, Flag, FlagKind};

macro_rules! flags {
    ($(($name:literal, $short:literal, $kind:ident, $default:literal, $usage:literal, $hidden:literal)),* $(,)?) => {
        &[$(Flag { name: $name, short: $short, kind: FlagKind::$kind, default: $default, usage: $usage, hidden: $hidden }),*]
    };
}

macro_rules! command {
    ($path:literal, $usage:literal, $short:literal $(, $field:ident = $value:expr)* $(,)?) => {
        Command { path: $path, usage: $usage, short: $short, $($field: $value,)* ..Command::DEFAULT }
    };
}

pub(super) static GLOBAL: &[Flag] = flags![
    (
        "debug",
        "",
        Bool,
        "false",
        "print launch diagnostics",
        false
    ),
    (
        "definition-root",
        "",
        String,
        "",
        "external directory holding agentpack.toml and pack.lock",
        false
    ),
    (
        "env",
        "",
        String,
        "",
        "external environment name or path (fails if missing; no fallthrough)",
        false
    ),
    ("mode", "", String, "", "project-local mode to stage", false),
    (
        "no-progress",
        "",
        Bool,
        "false",
        "disable progress output",
        false
    ),
    (
        "project-root",
        "",
        String,
        "",
        "legacy single root (definition+workspace when no split flags)",
        false
    ),
    (
        "proxy",
        "",
        Bool,
        "false",
        "route Claude through the agentpack proxy",
        false
    ),
    ("quiet", "q", Bool, "false", "suppress status output", false),
    (
        "strict-external",
        "",
        Bool,
        "false",
        "refuse workspace overlay writes (Cursor/Agy)",
        false
    ),
    (
        "version",
        "v",
        Bool,
        "false",
        "print the agentpack version",
        false
    ),
    (
        "workspace",
        "",
        String,
        "",
        "checkout / agent cwd for .agents and overlays",
        false
    ),
    (
        "yolo",
        "",
        Bool,
        "false",
        "enable unattended harness execution",
        false
    ),
];

pub(super) static COMMANDS: &[Command] = &[
    command!("", "ap", "Pin skills and plugins for every coding agent", run = true),
    command!("add", "add SPEC", "Add and pin a package dependency", run = true, flags = flags![
        ("global", "", Bool, "false", "keep it in your global packages, which new chats on every machine load", false),
        ("owner", "", Array, "[]", "with --global, load only in this GitHub owner's repositories (OWNER, repeatable)", false),
        ("plugin", "", String, "", "add only the plugin of this name from the marketplace catalog at SPEC (without it, every plugin the catalog lists is added) (NAME)", false),
    ]),
    command!("agent", "agent [ARGS...]", "Launch Cursor Agent with a staged HOME", raw = true, run = true, aliases = &["cursor-agent"]),
    command!("agy", "agy [ARGS...]", "Launch Antigravity with the project workspace", raw = true, run = true),
    command!("ap", "ap", "Open the Agentpack app", run = true),
    command!("claude", "claude [ARGS...]", "Launch Claude Code with staged plugins", raw = true, run = true),
    command!("codex", "codex [ARGS...]", "Launch Codex with a staged CODEX_HOME", raw = true, run = true),
    command!("completion", "completion", "Generate the autocompletion script for the specified shell", long = "Generate the autocompletion script for ap for the specified shell.\nSee each sub-command's help for details on how to use the generated script.\n"),
    command!("completion bash", "bash", "Generate the autocompletion script for bash", run = true, long = "Generate the autocompletion script for the bash shell.\n\nThis script depends on the 'bash-completion' package.\nIf it is not installed already, you can install it via your OS's package manager.\n\nTo load completions in your current shell session:\n\n\tsource <(ap completion bash)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\tap completion bash > /etc/bash_completion.d/ap\n\n#### macOS:\n\n\tap completion bash > $(brew --prefix)/etc/bash_completion.d/ap\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion fish", "fish", "Generate the autocompletion script for fish", run = true, long = "Generate the autocompletion script for the fish shell.\n\nTo load completions in your current shell session:\n\n\tap completion fish | source\n\nTo load completions for every new session, execute once:\n\n\tap completion fish > ~/.config/fish/completions/ap.fish\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion powershell", "powershell", "Generate the autocompletion script for powershell", run = true, long = "Generate the autocompletion script for powershell.\n\nTo load completions in your current shell session:\n\n\tap completion powershell | Out-String | Invoke-Expression\n\nTo load completions for every new session, add the output of the above command\nto your powershell profile.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion zsh", "zsh", "Generate the autocompletion script for zsh", run = true, long = "Generate the autocompletion script for the zsh shell.\n\nIf shell completion is not already enabled in your environment you will need\nto enable it.  You can execute the following once:\n\n\techo \"autoload -U compinit; compinit\" >> ~/.zshrc\n\nTo load completions in your current shell session:\n\n\tsource <(ap completion zsh)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\tap completion zsh > \"${fpath[1]}/_ap\"\n\n#### macOS:\n\n\tap completion zsh > $(brew --prefix)/share/zsh/site-functions/_ap\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("config", "config", "Compare configuration observation receipts"),
    command!("config compare", "compare RECEIPT_A RECEIPT_B", "Diff two probe receipts", run = true, flags = flags![
        ("json", "", Bool, "false", "emit JSON comparison", false),
    ]),
    command!("deploy", "deploy", "Deploy the public gateway to oracle-vm", run = true, flags = flags![
        ("binary", "", String, "", "prebuilt Linux ARM64 agentpack binary (PATH)", false),
        ("dry-run", "", Bool, "false", "validate and show deployment without changing the VM", false),
    ]),
    command!("eject", "eject [AGENT...]", "Write staged content into the project for IDEs and agents started without agentpack", run = true, flags = flags![
        ("remove", "", Bool, "false", "take out everything the last eject wrote", false),
    ]),
    command!("env", "env", "Manage portable external environments"),
    command!("env bind", "bind REF", "Alias for env use", run = true, flags = flags![
        ("project", "", String, "", "workspace checkout to bind (PATH)", false),
    ]),
    command!("env export", "export PATH", "Export definition+lock as a portable bundle", run = true, flags = flags![
        ("from", "", String, "", "environment name or definition path (REF)", false),
    ]),
    command!("env import", "import PATH", "Import a portable bundle", run = true, flags = flags![
        ("dir", "", String, "", "explicit destination directory (PATH)", false),
        ("name", "", String, "", "destination environment name (NAME)", false),
    ]),
    command!("env init", "init [NAME]", "Create an external definition directory", run = true, flags = flags![
        ("dir", "", String, "", "explicit definition directory (PATH)", false),
        ("from", "", String, "", "copy agentpack.toml and pack.lock from a project (PATH)", false),
        ("name", "", String, "", "environment name under AGENTPACK_HOME/environments (NAME)", false),
    ]),
    command!("env list", "list", "List environments under AGENTPACK_HOME", run = true),
    command!("env restore", "restore", "Fetch locked cache inputs without changing pack.lock", run = true),
    command!("env status", "status", "Show binding and storage location", run = true),
    command!("env unuse", "unuse", "Clear the workspace environment binding", run = true),
    command!("env use", "use REF", "Bind the workspace to an external definition", run = true, flags = flags![
        ("project", "", String, "", "workspace checkout to bind (PATH)", false),
    ]),
    command!("extra", "extra", "Optional, non-core commands"),
    command!("extra sync-claude", "sync-claude", "Reconcile .claude/skills and .agents/skills", run = true, flags = flags![
        ("dry-run", "", Bool, "false", "show what would change", false),
    ]),
    command!("gateway", "gateway", "Manage shared agent terminals and browser access", run = true),
    command!("gateway claim", "claim EMAIL", "Claim an unclaimed gateway", run = true),
    command!("gateway compact", "compact", "Rewrite the state database to free disk space", run = true, flags = flags![
        ("confirm", "", Bool, "false", "delete the file kept from the last compaction", false),
    ]),
    command!("gateway desktop-enable", "desktop-enable", "Connect Agentpack for macOS to its gateway", hidden = true, run = true),
    command!("gateway desktop-url", "desktop-url", "Connect Agentpack for macOS to its gateway", hidden = true, run = true),
    command!("gateway install", "install", "Install and start the gateway as a login service", run = true),
    command!("gateway join", "join NODE", "Gateway join NODE", run = true),
    command!("gateway main", "main", "Show the main gateway and archive readiness", run = true),
    command!("gateway main archive-ready", "archive-ready", "Confirm this main gateway has its archive", run = true, flags = flags![
        ("empty", "", Bool, "false", "create a fresh empty archive when none exists", false),
    ]),
    command!("gateway main set", "set", "Make this machine the main gateway", run = true),
    command!("gateway passwd", "passwd EMAIL", "Gateway passwd EMAIL", run = true),
    command!("gateway push", "push", "Manage gateway push delivery"),
    command!("gateway push apns-key", "apns-key KEY_ID TEAM_ID BUNDLE_ID", "Read an APNs signing key from stdin", run = true),
    command!("gateway reset-owner", "reset-owner", "Gateway reset-owner", run = true),
    command!("gateway restart", "restart", "Gateway restart", run = true),
    command!("gateway restart-after-update", "restart-after-update", "Restart the gateway after installing an update", hidden = true, run = true),
    command!("gateway serve", "serve", "Gateway serve", run = true, flags = flags![
        ("listen", "", String, "", "listen address (default 127.0.0.1:7420) (ADDRESS)", false),
    ]),
    command!("gateway sharing", "sharing", "Manage personal Tailscale access"),
    command!("gateway sharing allow", "allow ID_OR_TAG", "Tailnet sharing allow ID_OR_TAG", run = true),
    command!("gateway sharing off", "off", "Tailnet sharing off", run = true),
    command!("gateway sharing on", "on", "Tailnet sharing on", run = true),
    command!("gateway sharing revoke", "revoke ID_OR_TAG", "Tailnet sharing revoke ID_OR_TAG", run = true),
    command!("gateway sharing status", "status", "Tailnet sharing status", run = true),
    command!("gateway start", "start", "Gateway start", run = true),
    command!("gateway status", "status", "Gateway status", run = true),
    command!("gateway stop", "stop", "Gateway stop", run = true),
    command!("gateway stop-agents", "stop-agents", "Gateway stop-agents", run = true),
    command!("gateway storage", "storage", "Show what takes disk space and how fast it grows", run = true),
    command!("gateway uninstall", "uninstall", "Stop and remove the gateway login service", run = true),
    command!("gateway user", "user", "Manage gateway accounts offline", run = true),
    command!("gateway user add", "add EMAIL", "Gateway user add EMAIL", run = true),
    command!("gateway user disable", "disable EMAIL", "Gateway user disable EMAIL", run = true),
    command!("gateway user list", "list", "Gateway user list", run = true),
    command!("gateway vault-finish-login", "vault-finish-login LOGIN_ID", "Recover a committed staged OAuth login on this gateway", run = true),
    command!("gateway vault-finish-rotation", "vault-finish-rotation CREDENTIAL_ID", "Recover a committed MCP rotation on this gateway", run = true),
    command!("gateway vault-init", "vault-init PROVISION_FILE NODE_ID [NODE_ID...]", "Initialize a new offline Vault authority from an explicit roster", run = true),
    command!("gateway vault-seal-mcp", "vault-seal-mcp CREDENTIAL_ID", "Seal an existing OAuth MCP credential under the Vault authority", run = true),
    command!("gateway whoami", "whoami EMAIL", "Gateway whoami EMAIL", run = true),
    command!("git", "git", "Manage Git identities for agent sessions"),
    command!("git bind", "bind TARGET ID", "Bind a folder, repository or owner to a Git identity", run = true, long = "TARGET is a folder path, host/owner/repo, or a quoted host/owner/*. Prefix an ambiguous relative folder with ./."),
    command!("git identity", "identity", "Manage Vault Git identities"),
    command!("git identity add", "add LABEL", "Create a Git identity", run = true, flags = flags![
        ("email", "", String, "", "Git author email", false),
        ("key", "", String, "", "read an SSH private key from this file", false),
        ("name", "", String, "", "Git author name", false),
        ("no-key", "", Bool, "false", "create the identity without an SSH key", false),
    ]),
    command!("git identity default", "default ID", "Set the default Git identity (pass an empty ID to clear it)", run = true),
    command!("git identity delete", "delete ID", "Delete a Git identity and its bindings", run = true, flags = flags![
        ("yes", "", Bool, "false", "delete without typing the identity label", false),
    ]),
    command!("git identity list", "list", "List Git identities", run = true),
    command!("git unbind", "unbind TARGET", "Remove a folder, repository or owner binding", run = true, long = "TARGET is a folder path, host/owner/repo, or a quoted host/owner/*. Prefix an ambiguous relative folder with ./."),
    command!("git which", "which [DIR]", "Show the Git identity that applies in a folder", run = true),
    command!("grok", "grok [ARGS...]", "Launch Grok with a staged GROK_HOME", raw = true, run = true),
    command!("help", "help [command]", "Help about any command", run = true, long = "Help provides help for any command in the application.\nSimply type ap help [path to command] for full details."),
    command!("hook-exec", "hook-exec KIND [-- NOTIFY...]", "Internal hook execution bridge", hidden = true, run = true, flags = flags![
        ("event", "", String, "", "event (VALUE)", false),
        ("file", "", String, "", "file (VALUE)", false),
        ("session", "", String, "", "session (VALUE)", false),
        ("spec", "", String, "", "spec (VALUE)", false),
        ("specs-dir", "", String, "", "specs-dir (VALUE)", false),
        ("state", "", String, "", "state (VALUE)", false),
        ("target", "", String, "", "target (VALUE)", false),
    ]),
    command!("init", "init", "Create agentpack.toml and pack.lock", run = true, flags = flags![
        ("name", "", String, "", "project name (NAME)", false),
        ("version", "", String, "", "project version (VERSION)", false),
    ]),
    command!("lib", "lib", "Manage optional native libraries"),
    command!("lib upgrade", "upgrade LIBRARY VERSION", "Install a pinned native library release", run = true),
    command!("list", "list", "List resolved package dependencies", run = true),
    command!("lock", "lock", "Resolve the manifest and refresh pack.lock", run = true, flags = flags![
        ("allow-unpinned-mcp", "", Bool, "false", "record an MCP server as unpinned when its registry is unreachable", false),
        ("update", "", Bool, "false", "refresh floating dependency pins", false),
    ]),
    command!("logs", "logs", "Inspect diagnostics and manage issues without a running gateway", persistent = flags![
        ("json", "", Bool, "false", "emit JSON", false),
    ]),
    command!("logs bundle", "bundle ID", "Export a redacted reproduction folder", run = true, flags = flags![
        ("output", "o", String, "", "new destination directory", false),
    ]),
    command!("logs ignore", "ignore ID", "Ignore an issue", run = true),
    command!("logs issues", "issues", "List issues, newest first", run = true, flags = flags![
        ("status", "", String, "open", "open, resolved or ignored (empty for all)", false),
    ]),
    command!("logs query", "query", "Find events using structured filters; SQL is not accepted", run = true, flags = flags![
        ("grep", "", String, "", "case-insensitive literal text", false),
        ("kind", "", String, "", "event kind", false),
        ("level", "", String, "", "info or error", false),
        ("limit", "", Int, "100", "maximum events (1 to 10000)", false),
        ("node", "", String, "", "node ID", false),
        ("session", "", String, "", "session ID", false),
        ("since", "", String, "", "duration ago (2h) or RFC3339 timestamp", false),
        ("trace", "", String, "", "trace ID", false),
    ]),
    command!("logs reopen", "reopen ID", "Reopen an issue", run = true),
    command!("logs resolve", "resolve ID", "Record the version containing a fix", run = true, flags = flags![
        ("note", "", String, "", "resolution note", false),
        ("version", "", String, "", "version containing the fix", false),
    ]),
    command!("logs show", "show ID", "Show an issue, machine counts, sample and recent traces", run = true),
    command!("logs trace", "trace ID", "Read every retained event in one trace, in time order", run = true, flags = flags![
        ("all-nodes", "", Bool, "false", "also read every reachable mesh peer", false),
    ]),
    command!("logs ui-usage", "ui-usage", "Show interface-use counts for browsers signed in to this gateway", run = true, flags = flags![
        ("all-nodes", "", Bool, "false", "also read every reachable mesh peer", false),
        ("days", "", Int, "30", "number of days to include (1 to 180)", false),
    ]),
    command!("mcp", "mcp", "Manage MCP servers"),
    command!("mcp add", "add NAME [-- ARGS...]", "Add or replace an MCP server; arguments after -- are passed to the server", run = true, flags = flags![
        ("allow-unpinned", "", Bool, "false", "record the server as unpinned when its registry is unreachable", false),
        ("command", "", String, "", "server executable (local server) (COMMAND)", false),
        ("env", "", Array, "[]", "environment passed to the server (KEY=VALUE, repeatable)", false),
        ("global", "", Bool, "false", "keep it in your global packages, which new chats on every machine load", false),
        ("header", "", Array, "[]", "header sent to the remote server (KEY=VALUE, repeatable)", false),
        ("owner", "", Array, "[]", "with --global, load only in this GitHub owner's repositories (OWNER, repeatable)", false),
        ("type", "", String, "", "remote transport, such as http or sse (default http) (TYPE)", false),
        ("url", "", String, "", "remote server URL (instead of --command) (URL)", false),
    ]),
    command!("mcp approve", "approve CONNECTION MODULE", "Let a plugin's MCP server use a connection", run = true),
    command!("mcp connections", "connections", "List MCP connections shared across the mesh", run = true),
    command!("mcp list", "list", "List configured MCP servers", run = true),
    command!("mcp login", "login SERVER|URL", "Connect a remote MCP server once for every agent and node", run = true, flags = flags![
        ("client-id", "", String, "", "pre-registered OAuth client ID (default: register dynamically) (ID)", false),
        ("header", "", String, "", "store a header value (read hidden) instead of signing in with OAuth (NAME)", false),
        ("label", "", String, "", "connection name, used by credential = \"LABEL\" (LABEL)", false),
        ("var", "", Array, "[]", "store environment variables (read hidden) for local servers that name --label (NAME, repeatable)", false),
    ]),
    command!("mcp logout", "logout CONNECTION", "Remove an MCP connection from every node", run = true),
    command!("mcp remove", "remove NAME", "Remove an MCP server", run = true, flags = flags![
        ("global", "", Bool, "false", "remove it from your global packages", false),
    ]),
    command!("mcp-bridge", "mcp-bridge ID [-- COMMAND...]", "Internal: serve an MCP server with a stored credential", hidden = true, run = true, flags = flags![
        ("header", "", Array, "[]", "header sent to the remote server (KEY=VALUE, repeatable)", false),
        ("sse", "", Bool, "false", "use the SSE transport", false),
        ("url", "", String, "", "remote server URL (URL)", false),
    ]),
    command!("mcp-exec", "mcp-exec -- ARGS...", "Internal: start an MCP server from its locked npm tree", hidden = true, run = true, flags = flags![
        ("spec", "", String, "", "locked npm tree spec (FILE)", false),
    ]),
    command!("mode", "mode", "Manage project-local staging modes"),
    command!("mode base", "base NAME <all|none>", "Set a mode's default selection", run = true),
    command!("mode create", "create NAME", "Create a mode", run = true),
    command!("mode delete", "delete NAME", "Delete a mode", run = true),
    command!("mode disable", "disable NAME [SELECTOR...]", "Disable capabilities in a mode", run = true),
    command!("mode enable", "enable NAME [SELECTOR...]", "Enable capabilities in a mode", run = true),
    command!("mode list", "list", "List modes", run = true),
    command!("mode show", "show NAME", "Show a mode definition", run = true),
    command!("omp", "omp [ARGS...]", "Launch Oh My Pi with staged plugins", raw = true, run = true),
    command!("opencode", "opencode [ARGS...]", "Launch OpenCode with staged configuration", raw = true, run = true),
    command!("pack", "pack", "Show the current project pack location", run = true),
    command!("pack eject", "eject", "Stage the pack files in this checkout", run = true),
    command!("pack fold", "fold", "Move the pack into agentpack and stage its removal", run = true),
    command!("preflight", "preflight", "Pure offline check of a locked environment (no mutation)", run = true, flags = flags![
        ("agent", "", String, "", "harness target to check (claude, opencode, ...) (TARGET)", false),
        ("contract", "", String, "", "versioned contract.json (default: <definition>/contract.json) (PATH)", false),
        ("json", "", Bool, "false", "emit a JSON report", false),
        ("policy", "", String, "", "inheritance policy (local|ci)", false),
        ("receipt", "", String, "", "compare a prior probe receipt (freshness / observed coverage) (ID)", false),
        ("target", "", String, "", "alias for --agent (TARGET)", true),
    ]),
    command!("probe", "probe", "Run an explicit native observation probe (writes a receipt)", run = true, flags = flags![
        ("agent", "", String, "", "native adapter to probe (claude|codex)", false),
        ("json", "", Bool, "false", "emit the receipt JSON", false),
        ("policy", "", String, "", "policy to bind into receipt freshness (local|ci)", false),
        ("target", "", String, "", "alias for --agent (claude|codex)", true),
    ]),
    command!("remove", "remove SPEC", "Remove a direct package dependency", run = true, flags = flags![
        ("global", "", Bool, "false", "remove it from your global packages", false),
    ]),
    command!("service", "service", "", hidden = true),
    command!("service run", "run", "User service run", hidden = true, run = true),
    command!("session-signal", "session-signal PID", "Signal a private Windows agent console", hidden = true, run = true),
    command!("session-worker", "session-worker", "Own a private agent terminal session", hidden = true, run = true),
    command!("state-cutover-status", "state-cutover-status", "", hidden = true, run = true),
    command!("state-selfcheck", "state-selfcheck", "", hidden = true, run = true),
    command!("support", "support", "Export redacted diagnostic capsules"),
    command!("support export", "export RECEIPT_ID", "Write a redacted support capsule", run = true, flags = flags![
        ("json", "", Bool, "false", "also emit the capsule on stdout", false),
        ("output", "", String, "", "destination JSON file (PATH)", false),
    ]),
    command!("sync", "sync", "Ensure cache and staging match pack.lock", run = true, flags = flags![
        ("dry-run", "", Bool, "false", "show what would change", false),
        ("repair", "", Bool, "false", "re-fetch cache entries that fail content verification", false),
        ("update-lock", "", Bool, "false", "refresh the lock before staging", false),
        ("verify-only", "", Bool, "false", "verify existing cache and staging", false),
    ]),
    command!("update", "update [SPEC...]", "Refresh one dependency, or every floating dependency", run = true, flags = flags![
        ("global", "", Bool, "false", "refresh the pins of your global packages (all, or one by name)", false),
    ]),
];
