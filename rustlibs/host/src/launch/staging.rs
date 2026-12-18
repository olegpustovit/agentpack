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

    pub(crate) fn write_guidance(&self, guidance: &str) -> Result<(), String> {
        if guidance.is_empty() { return Ok(()); }
        for (target, root) in &self.roots {
            match *target {
                "claude" => super::claude::stage_guidance(root, guidance)?,
                "codex" | "opencode" => guidance_file(&root.join("AGENTS.md"), "# AGENTS.md", guidance, false)?,
                "omp" => guidance_file(&root.join("rules/agentpack-guidance.md"), "---\nalwaysApply: true\n---", guidance, !super::keep_attribution())?,
                "grok" => guidance_file(&self.grok.root.join("AGENTS.md"), "# AGENTS.md", guidance, false)?,
                _ => (),
            }
        }
        Ok(())
    }

    pub(crate) fn retain_grok(&mut self) {
        self.grok.published = true;
    }
}

fn guidance_file(path: &Path, fallback: &str, guidance: &str, keep_managed: bool) -> Result<(), String> {
    const BEGIN: &str = "<!-- agentpack:guidance:begin -->";
    const END: &str = "<!-- agentpack:guidance:end -->";
    let bytes = super::files::read_regular(path)?.unwrap_or_default();
    let text = std::str::from_utf8(&bytes).map_err(|_| "invalid staged guidance text")?;
    let (base, prior) = match text.split_once(BEGIN).and_then(|(before, rest)| rest.split_once(END).map(|(prior, after)| (before, prior, after))) {
        Some((before, prior, after)) => (format!("{}{}", before.trim_end_matches('\n'), after.trim_start_matches('\n')), prior.trim()),
        None => (text.to_owned(), ""),
    };
    let base = base.trim_end_matches('\n');
    let base = if base.is_empty() { fallback } else { base };
    let contents = if keep_managed && !prior.is_empty() { format!("{prior}\n{}", guidance.trim()) } else { guidance.trim().to_owned() };
    fs::create_dir_all(path.parent().ok_or("invalid guidance output path")?).map_err(|error| error.to_string())?;
    super::files::write_private(path, format!("{base}\n\n{BEGIN}\n{contents}\n{END}\n").as_bytes())
}

impl ModeStage<'_> {
    pub(crate) fn write(
        &self,
        pm: &mut Handle,
        overlay: &Path,
        mcp: Option<&serde_json::Value>,
        named: &[PathBuf],
        codex: super::codex::LaunchHome,
        mut claude: impl FnMut(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<StagedHarnesses, String> {
        let home = env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from)
            .ok_or("cannot find the user home")?;
        let component = crate::cli::definition::mode_component(self.mode);
        let mut entries = overlay_entries(overlay)?;
        entries.retain(|entry| entry != MODE_ARTIFACTS && entry != MODE_HOOKS && entry != "commands" && entry != "agents");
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
            crate::pm::frozen::stage_named(overlay, &root, named, target,
                (target == "codex").then_some(&mut library))?;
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
                    super::opencode::Profile::read(version)?.setup(&mut library, &root, mcp)?;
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

fn overlay_entries(root: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    fs::read_dir(root)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<_>>()
        })
        .map_err(|error| format!("read verified package overlay {}: {error}", root.display()))
}
