use super::PreparedLaunch;
use std::{collections::BTreeMap, path::Path};

#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
pub(super) enum Finish {
    Codex,
    Grok { native: PathBuf, shared: PathBuf },
}

impl PreparedLaunch {
    /// Call after authorization and before any adapter probe that consumes the staged sign-in.
    pub(crate) fn before_spawn(
        &mut self,
        agentpack_home: &Path,
        owner_authorized: bool,
        environment: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        #[cfg(unix)]
        {
            let key = match self.target.as_str() {
                "codex" => "CODEX_HOME",
                "cursor" => "CURSOR_CONFIG_DIR",
                "grok" => "GROK_HOME",
                _ => return Ok(()),
            };
            let staged = self
                .harness_home
                .as_deref()
                .ok_or("missing prepared agent home")?;
            let configured = environment
                .get(key)
                .filter(|path| !path.is_empty())
                .map(Path::new)
                .ok_or_else(|| format!("missing prepared {key}"))?;
            let cursor_config = (self.target == "cursor").then(|| staged.join(".cursor"));
            let expected = cursor_config.as_deref().unwrap_or(staged);
            let same_location = |path: &Path, expected: &Path| {
                path == expected
                    || path
                        .canonicalize()
                        .ok()
                        .zip(expected.canonicalize().ok())
                        .is_some_and(|(path, expected)| path == expected)
            };
            // WP11 can supply an account-private home. Shared credential work belongs only to the leased home.
            if !same_location(configured, expected) {
                return Ok(());
            }
            if !owner_authorized
                || !crate::gateway::credentials::owns_agent_credentials(agentpack_home)
            {
                return Err(format!(
                    "{} requires an account-isolated home for this worker",
                    self.target
                ));
            }
            if self.finish.is_some() {
                return Ok(());
            }
            match self.target.as_str() {
                "codex" => {
                    let home = self
                        .codex_home
                        .as_ref()
                        .ok_or("missing leased Codex home")?;
                    home.reconcile()?;
                    home.reclaim_alongside_launch();
                    self.finish = Some(Finish::Codex);
                }
                "cursor" => {
                    let file_login = super::cursor::prepare_sign_in(
                        &super::user_home()?,
                        staged,
                        environment
                            .get("AGENT_CLI_CREDENTIAL_STORE")
                            .map(String::as_str),
                    )?;
                    if file_login {
                        let key = "AGENT_CLI_CREDENTIAL_STORE";
                        environment.insert(key.into(), "file".into());
                        let shared = environment
                            .entry("AGENTPACK_SHARED_ENV".into())
                            .or_default();
                        if !shared.split(',').any(|value| value == key) {
                            if !shared.is_empty() {
                                shared.push(',');
                            }
                            shared.push_str(key);
                        }
                    }
                }
                "grok" => {
                    let native = super::user_home()?.join(".grok");
                    let shared = agentpack_home.join("shared/grok");
                    super::grok::sync_credentials(&native, staged, &shared, false)?;
                    self.finish = Some(Finish::Grok { native, shared });
                }
                _ => unreachable!("credential lifecycle target was validated"),
            }
        }
        #[cfg(not(unix))]
        let _ = (agentpack_home, owner_authorized, environment);
        Ok(())
    }

    /// Commit credential changes after the child has been reaped while both leases are still held.
    pub(crate) fn after_exit(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        if let Some(finish) = self.finish.take() {
            return match finish {
                Finish::Codex => self
                    .codex_home
                    .as_ref()
                    .ok_or("missing leased Codex home")?
                    .reconcile(),
                Finish::Grok { native, shared } => super::grok::sync_credentials(
                    &native,
                    self.harness_home
                        .as_deref()
                        .ok_or("missing prepared Grok home")?,
                    &shared,
                    true,
                ),
            };
        }
        Ok(())
    }
}
