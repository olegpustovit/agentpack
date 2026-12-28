#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HarnessKind {
    Claude,
    Cursor,
    Codex,
    OpenCode,
    Grok,
    Agy,
    Omp,
}

pub const ALL_HARNESSES: [HarnessKind; 7] = [
    HarnessKind::Claude,
    HarnessKind::Cursor,
    HarnessKind::Codex,
    HarnessKind::OpenCode,
    HarnessKind::Grok,
    HarnessKind::Agy,
    HarnessKind::Omp,
];

impl HarnessKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "cursor" | "agent" | "cursor-agent" => Some(Self::Cursor),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            "grok" => Some(Self::Grok),
            "agy" => Some(Self::Agy),
            "omp" => Some(Self::Omp),
            _ => None,
        }
    }

    pub fn target_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Grok => "grok",
            Self::Agy => "agy",
            Self::Omp => "omp",
        }
    }

    pub fn lib_name(self) -> &'static str {
        match self {
            Self::Claude => "harness_claude",
            Self::Cursor => "harness_cursor",
            Self::Codex => "harness_codex",
            Self::OpenCode => "harness_opencode",
            Self::Grok => "harness_grok",
            Self::Agy => "harness_agy",
            Self::Omp => "harness_omp",
        }
    }

    pub fn cli_names(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude"],
            Self::Cursor => &["cursor-agent", "agent"],
            Self::Codex => &["codex"],
            Self::OpenCode => &["opencode"],
            Self::Grok => &["grok"],
            Self::Agy => &["agy"],
            Self::Omp => &["omp"],
        }
    }
}

pub struct Harness {
    kind: HarnessKind,
    pub(crate) bundle: &'static str,
    pub(crate) capability: &'static str,
    pub(crate) inheritance: &'static str,
    pub(crate) overlay: Option<&'static str>,
    pub(crate) probe_revision: Option<&'static str>,
    override_var: &'static str,
}

impl Harness {
    pub fn target(&self) -> &'static str {
        self.kind.target_name()
    }

    pub(crate) fn renders_hooks(&self) -> bool {
        self.kind != HarnessKind::Grok
    }

    pub(crate) fn executable(&self) -> Result<std::path::PathBuf, String> {
        super::resolve_binary(self.override_var, self.kind.cli_names()[0])
    }
}

pub static HARNESSES: [Harness; 7] = [
    Harness {
        kind: HarnessKind::Claude,
        bundle: "plugins/agentpack-bundle",
        capability: "external: uses --plugin-dir and --settings; no workspace overlay",
        inheritance: "Claude still reads real ~/.claude.json and ~/.claude/settings.json; agentpack only adds --plugin-dir/--settings",
        overlay: None,
        probe_revision: Some("claude-probe-v4"),
        override_var: "CLAUDE_CODE_PATH",
    },
    Harness {
        kind: HarnessKind::Cursor,
        bundle: "cursor/agentpack-bundle",
        capability: "workspace-write: writes .cursor/agents when agent artifacts exist",
        inheritance: "Cursor fake HOME bridges user cli-config/mcp, seeds ~/.cursor/skills, and may write .cursor/agents in the workspace",
        overlay: Some(".cursor/agents"),
        probe_revision: None,
        override_var: "CURSOR_AGENT_PATH",
    },
    Harness {
        kind: HarnessKind::Codex,
        bundle: "codex-home",
        capability: "external-home: uses CODEX_HOME; native project instructions may still apply",
        inheritance: "Codex keeps native history/auth continuity under CODEX_HOME bridging",
        overlay: None,
        probe_revision: Some("codex-probe-v4"),
        override_var: "CODEX_PATH",
    },
    Harness {
        kind: HarnessKind::OpenCode,
        bundle: "opencode",
        capability: "external: uses OPENCODE_CONFIG_DIR; no workspace overlay",
        inheritance: "OpenCode keeps its native config root; agentpack composes pack assets with native config and plugins",
        overlay: None,
        probe_revision: Some("opencode-probe-v1"),
        override_var: "OPENCODE_PATH",
    },
    Harness {
        kind: HarnessKind::Grok,
        bundle: "grok/agentpack-bundle",
        capability: "external-home: uses GROK_HOME; also reads real ~/.claude and ~/.grok",
        inheritance: "Grok reads real ~/.grok and ~/.claude in addition to GROK_HOME",
        overlay: None,
        probe_revision: None,
        override_var: "GROK_PATH",
    },
    Harness {
        kind: HarnessKind::Agy,
        bundle: "agy/agentpack-bundle",
        capability: "workspace-write: writes .agents/plugins/agentpack-bundle",
        inheritance: "Antigravity leaves HOME untouched and writes a copy of the pack as a workspace plugin",
        overlay: Some(".agents/plugins/agentpack-bundle"),
        probe_revision: None,
        override_var: "AGY_PATH",
    },
    Harness {
        kind: HarnessKind::Omp,
        bundle: "omp",
        capability: "external: uses --plugin-dir; native profile, settings and credentials remain in place",
        inheritance: "OMP uses an additive --plugin-dir and keeps native profile settings, credentials, sessions and project discovery",
        overlay: None,
        probe_revision: None,
        override_var: "OMP_PATH",
    },
];

pub(crate) fn by_target(target: &str) -> Option<&'static Harness> {
    HARNESSES.iter().find(|harness| harness.target() == target)
}
