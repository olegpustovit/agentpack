use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs, io,
    path::{Path, PathBuf},
};

use crate::libraries::{self, Handle};
use super::registry::HARNESSES;

pub(crate) mod collisions;
pub(crate) mod rule;

pub(crate) const MODE_ARTIFACTS: &str = ".artifact-projections";
pub(crate) const MODE_HOOKS: &str = ".hook-projections";
pub(crate) const GUIDANCE_INPUT: &str = ".agentpack-guidance";
const GUIDANCE_BEGIN: &str = "<!-- agentpack:guidance:begin -->";
const GUIDANCE_END: &str = "<!-- agentpack:guidance:end -->";

pub(super) fn guidance_parts(existing: &str) -> Option<(&str, &str, &str)> {
    let (before, section) = existing.split_once(GUIDANCE_BEGIN)?;
    let (body, after) = section.split_once(GUIDANCE_END)?;
    Some((before, body, after))
}

pub(crate) fn render_guidance(existing: &str, body: &str) -> String {
    let mut base = if let Some((before, _, after)) = guidance_parts(existing) {
        before.trim_end_matches('\n').to_owned() + after.trim_start_matches('\n')
    } else {
        existing.to_owned()
    };
    base.truncate(base.trim_end_matches('\n').len());
    if base.is_empty() {
        base.push_str("# AGENTS.md");
    }
    format!("{base}\n\n{GUIDANCE_BEGIN}\n{}\n{GUIDANCE_END}\n", body.trim())
}

pub(super) fn take_guidance(root: &Path) -> Result<Option<String>, String> {
    let input = root.join(GUIDANCE_INPUT);
    let Some(bytes) = super::files::read_regular(&input)? else { return Ok(None) };
    let content = String::from_utf8(bytes).map_err(|_| "invalid staged guidance")?;
    fs::remove_file(&input).map_err(|error| format!("remove guidance input: {error}"))?;
    Ok(Some(content))
}

pub(super) fn write_guidance(path: &Path, base: &str, body: &str) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().unwrap()).map_err(|error| error.to_string())?;
    super::files::write_private(path, render_guidance(base, body).as_bytes())?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).map_err(|error| error.to_string())?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct HarnessLibraries(BTreeMap<&'static str, Handle>);

impl HarnessLibraries {
    pub(crate) fn load(&mut self, target: &'static str) -> Result<&mut Handle, String> {
        Ok(match self.0.entry(target) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(libraries::load_pinned(&format!("harness_{target}"))?.allocate()?),
        })
    }
}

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
        skills: &[PathBuf],
        codex: super::codex::LaunchHome,
        libraries: &mut HarnessLibraries,
        mut claude: impl FnMut(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<StagedHarnesses, String> {
        let home = super::user_home()?;
        let component = crate::cli::definition::mode_component(self.mode);
        let mut entries = overlay_entries(overlay)?;
        entries.retain(|entry| entry != MODE_ARTIFACTS && entry != MODE_HOOKS);
        let mut roots = Vec::with_capacity(HARNESSES.len());
        let mut grok = None;
        for harness in &HARNESSES {
            let target = harness.target();
            let root = self.root.join(harness.bundle);
            fs::create_dir_all(&root)
                .map_err(|error| format!("create staging directory {}: {error}", root.display()))?;
            let raw = entries.iter()
                .filter(|entry| *entry != "hooks" || matches!(target, "claude" | "cursor" | "omp" | "grok"))
                .cloned().collect::<Vec<_>>();
            if !raw.is_empty() {
                super::copy_staged_packages(pm, overlay, &root, &raw)?;
            }
            let hooks = overlay.join(MODE_HOOKS).join(target);
            if hooks.is_dir() {
                super::copy_staged_packages(pm, &hooks, &root, &overlay_entries(&hooks)?)?;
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
                super::copy_staged_packages(pm, &rules, &root, &overlay_entries(&rules)?)?;
            }
            let library = libraries.load(target)?;
            crate::pm::frozen::stage_mode_skills(overlay, &root, skills, target)?;
            let inventory = match target {
                "claude" => {
                    let (attribution, companions) = super::claude::companions(library)?;
                    claude(&root, &companions)?;
                    if let Some(mcp) = mcp {
                        super::claude::stage_direct_mcp(library, &root, attribution, mcp)?;
                    }
                    root
                }
                "cursor" => {
                    super::cursor::stage(
                        library,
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
                        library,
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
                    super::opencode::Profile::read(version)?.setup(library, &root, self.workspace, mcp)?;
                    root
                }
                "grok" => {
                    grok = Some(super::grok::stage(
                        library,
                        pm,
                        &root,
                        &home.join(".grok"),
                        self.state,
                        &component,
                        mcp,
                    )?);
                    root
                }
                "agy" => {
                    super::agy::write_companions(library, &root)?;
                    if let Some(mcp) = mcp {
                        super::agy::stage_mcp(library, &root, mcp)?;
                    }
                    root
                }
                "omp" => {
                    super::omp::write_companions(library, &root)?;
                    if let Some(mcp) = mcp {
                        super::omp::write_mcp(library, &root, mcp)?;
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
