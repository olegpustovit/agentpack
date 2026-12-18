use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::libraries::{self, Handle};

pub(crate) mod rule;

pub(crate) const MODE_ARTIFACTS: &str = ".artifact-projections";
pub(crate) const MODE_HOOKS: &str = ".hook-projections";
pub(crate) const TARGETS: [(&str, &str); 7] = [
    ("claude", "plugins/agentpack-bundle"),
    ("cursor", "cursor/agentpack-bundle"),
    ("codex", "codex-home"),
    ("opencode", "opencode"),
    ("grok", "grok/agentpack-bundle"),
    ("agy", "agy/agentpack-bundle"),
    ("omp", "omp"),
];

pub(crate) struct ModeStage<'a> {
    pub(crate) definition: &'a Path,
    pub(crate) workspace: &'a Path,
    pub(crate) mode: &'a str,
    pub(crate) state: &'a Path,
    pub(crate) root: &'a Path,
    pub(crate) agentpack: &'a Path,
}

pub(crate) struct StagedHarnesses {
    pub(crate) roots: Vec<(&'static str, PathBuf)>,
    pub(crate) codex: super::codex::LaunchHome,
    grok: super::grok::Home,
}

impl StagedHarnesses {
    pub(crate) fn publish_codex(&mut self, stage: &Path) -> Result<(), String> {
        self.codex.publish(stage)
    }

    pub(crate) fn retain_grok(&mut self) {
        self.grok.published = true;
    }
}

impl ModeStage<'_> {
    pub(crate) fn write(
        &self,
        pm: &mut Handle,
        overlay: &Path,
        mcp: Option<&serde_json::Value>,
        codex: super::codex::LaunchHome,
        mut claude: impl FnMut(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<StagedHarnesses, String> {
        let home = env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .ok_or("cannot find the user home")?;
        let component = crate::cli::definition::mode_component(self.mode);
        let mut entries = overlay_entries(overlay)?;
        entries.retain(|entry| entry != MODE_ARTIFACTS && entry != MODE_HOOKS);
        let mut roots = Vec::with_capacity(TARGETS.len());
        let mut grok = None;
        for (target, relative) in TARGETS {
            let root = self.root.join(relative);
            fs::create_dir_all(&root)
                .map_err(|error| format!("create staging directory {}: {error}", root.display()))?;
            let raw = entries.iter()
                .filter(|entry| *entry != "hooks" || matches!(target, "claude" | "cursor" | "omp" | "grok"))
                .cloned().collect::<Vec<_>>();
            if !raw.is_empty() {
                super::copy_seed_using(pm, overlay, &root, &raw)?;
            }
            let hooks = overlay.join(MODE_HOOKS).join(target);
            if hooks.is_dir() {
                super::copy_seed_using(pm, &hooks, &root, &overlay_entries(&hooks)?)?;
            }
            let rules = overlay.join(MODE_ARTIFACTS).join(target);
            if rules.is_dir() {
                let skills = rules.join("skills");
                if skills.is_dir() {
                    for name in overlay_entries(&skills)? {
                        if overlay.join("skills").join(&name).exists() {
                            return Err(format!(
                                "multiple packages own output skills/{}",
                                name.to_string_lossy()
                            ));
                        }
                    }
                }
                super::copy_seed_using(pm, &rules, &root, &overlay_entries(&rules)?)?;
            }
            let mut library = libraries::load_pinned(&format!("harness_{target}"))?.allocate()?;
            let inventory = match target {
                "claude" => {
                    let (attribution, companions) = super::claude::companions(&mut library)?;
                    claude(&root, &companions)?;
                    if let Some(mcp) = mcp {
                        super::claude::stage_direct_mcp(&mut library, &root, attribution, mcp)?;
                    }
                    root
                }
                "cursor" => {
                    super::cursor::stage(
                        &mut library,
                        pm,
                        &root,
                        &home,
                        &home.join(".cursor"),
                        mcp,
                    )?;
                    root
                }
                "codex" => {
                    codex.stage(
                        &home.join(".codex"),
                        &root,
                        &mut library,
                        pm,
                        mcp,
                    )?;
                    codex.root().to_owned()
                }
                "opencode" => {
                    let version = match super::process::command(
                        "OpenCode",
                        "OPENCODE_PATH",
                        "opencode",
                        self.workspace,
                    ) {
                        Ok(command) => {
                            super::opencode::major(command.get_program(), self.workspace)?
                        }
                        Err(_) => 0,
                    };
                    super::opencode::Profile::read(version)?.setup(&mut library, &root, self.workspace, mcp)?;
                    root
                }
                "grok" => {
                    grok = Some(super::grok::stage(
                        &mut library,
                        &root,
                        &home.join(".grok"),
                        self.state,
                        &component,
                        mcp,
                    )?);
                    root
                }
                "agy" => {
                    super::agy::write_companions(&mut library, &root)?;
                    if let Some(mcp) = mcp {
                        super::agy::stage_mcp(&mut library, &root, mcp)?;
                    }
                    root
                }
                "omp" => {
                    super::omp::write_companions(&mut library, &root)?;
                    if let Some(mcp) = mcp {
                        super::omp::write_mcp(&mut library, &root, mcp)?;
                    }
                    root
                }
                _ => unreachable!("unknown staged harness"),
            };
            roots.push((target, inventory));
        }
        roots.sort_unstable_by_key(|(target, _)| *target);
        Ok(StagedHarnesses {
            roots,
            codex,
            grok: grok.unwrap(),
        })
    }
}

pub(crate) fn overlay_entries(root: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    fs::read_dir(root)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<_>>()
        })
        .map_err(|error| format!("read verified package overlay {}: {error}", root.display()))
}
