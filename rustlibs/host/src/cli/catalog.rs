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
    command!("", "agentpack", "Pin skills and plugins for every coding agent", run = true),
    command!("add", "add SPEC", "Add and pin a package dependency", run = true, flags = flags![
        ("global", "", Bool, "false", "keep it in your global packages, which new chats on every machine load", false),
        ("owner", "", Array, "[]", "with --global, load only in this GitHub owner's repositories (OWNER, repeatable)", false),
        ("plugin", "", String, "", "add only the plugin of this name from the marketplace catalog at SPEC (without it, every plugin the catalog lists is added) (NAME)", false),
    ]),
    command!("agent", "agent [ARGS...]", "Launch Cursor Agent with a staged HOME", raw = true, run = true, aliases = &["cursor-agent"]),
    command!("agy", "agy [ARGS...]", "Launch Antigravity with the project workspace", raw = true, run = true),
    command!("claude", "claude [ARGS...]", "Launch Claude Code with staged plugins", raw = true, run = true),
    command!("codex", "codex [ARGS...]", "Launch Codex with a staged CODEX_HOME", raw = true, run = true),
    command!("completion", "completion", "Generate the autocompletion script for the specified shell", long = "Generate the autocompletion script for agentpack for the specified shell.\nSee each sub-command's help for details on how to use the generated script.\n"),
    command!("completion bash", "bash", "Generate the autocompletion script for bash", run = true, long = "Generate the autocompletion script for the bash shell.\n\nThis script depends on the 'bash-completion' package.\nIf it is not installed already, you can install it via your OS's package manager.\n\nTo load completions in your current shell session:\n\n\tsource <(agentpack completion bash)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\tagentpack completion bash > /etc/bash_completion.d/ap\n\n#### macOS:\n\n\tagentpack completion bash > $(brew --prefix)/etc/bash_completion.d/ap\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion fish", "fish", "Generate the autocompletion script for fish", run = true, long = "Generate the autocompletion script for the fish shell.\n\nTo load completions in your current shell session:\n\n\tagentpack completion fish | source\n\nTo load completions for every new session, execute once:\n\n\tagentpack completion fish > ~/.config/fish/completions/agentpack.fish\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion powershell", "powershell", "Generate the autocompletion script for powershell", run = true, long = "Generate the autocompletion script for powershell.\n\nTo load completions in your current shell session:\n\n\tagentpack completion powershell | Out-String | Invoke-Expression\n\nTo load completions for every new session, add the output of the above command\nto your powershell profile.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("completion zsh", "zsh", "Generate the autocompletion script for zsh", run = true, long = "Generate the autocompletion script for the zsh shell.\n\nIf shell completion is not already enabled in your environment you will need\nto enable it.  You can execute the following once:\n\n\techo \"autoload -U compinit; compinit\" >> ~/.zshrc\n\nTo load completions in your current shell session:\n\n\tsource <(agentpack completion zsh)\n\nTo load completions for every new session, execute once:\n\n#### Linux:\n\n\tagentpack completion zsh > \"${fpath[1]}/_agentpack\"\n\n#### macOS:\n\n\tagentpack completion zsh > $(brew --prefix)/share/zsh/site-functions/_agentpack\n\nYou will need to start a new shell for this setup to take effect.\n", flags = flags![
        ("no-descriptions", "", Bool, "false", "disable completion descriptions", false),
    ]),
    command!("config", "config", "Compare configuration observation receipts"),
    command!("config compare", "compare RECEIPT_A RECEIPT_B", "Diff two probe receipts", run = true, flags = flags![
        ("json", "", Bool, "false", "emit JSON comparison", false),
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
    command!("grok", "grok [ARGS...]", "Launch Grok with a staged GROK_HOME", raw = true, run = true),
    command!("help", "help [command]", "Help about any command", run = true, long = "Help provides help for any command in the application.\nSimply type agentpack help [path to command] for full details."),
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
    command!("mcp list", "list", "List configured MCP servers", run = true),
    command!("mcp remove", "remove NAME", "Remove an MCP server", run = true, flags = flags![
        ("global", "", Bool, "false", "remove it from your global packages", false),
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
