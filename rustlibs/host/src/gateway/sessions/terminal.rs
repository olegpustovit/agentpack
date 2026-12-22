use super::*;

const OUTCOME_UNKNOWN: Failure = (
    503,
    "terminal launch outcome unknown. Check this session before starting another",
);

pub(super) fn start(g: &mut Gateway, request: Request, call: &Call, input: Input) {
    let prepared = (|| {
        let (actor, account) = actor_json(g.db, call)?;
        let node = mesh::node_id(g.db)?;
        let claim = if input.id.is_empty() {
            None
        } else {
            client_token(&input.id).ok_or((400, "invalid terminal session ID"))?;
            Some(Claim {
                id: input.id.clone(),
                fingerprint: fingerprint(&actor, &input)?,
                node: node.clone(),
                email: account.email.clone(),
                incarnation: account.incarnation.clone(),
            })
        };
        if let Some(claim) = &claim {
            if let Some(row) = claim.read(g.db)? {
                return Ok(Prepared::Existing(public(row)?));
            }
        }
        validate_git_identity(g.db, &account, input.git_identity.as_deref())?;
        let directory = paths::clean(&input.directory);
        let native = if input.agent_session_id.is_empty() {
            &input.resume
        } else {
            &input.agent_session_id
        };
        let preparation = workspace_start::select(g, call, &directory, &input, native)?;
        let slot = interactive_start_slot(g)?;
        if let Some(claim) = &claim {
            if !insert_claim(g.db, &claim.id, &claim.fingerprint, &[])? {
                let row = claim.read(g.db)?.ok_or(START_CLAIMED)?;
                return Ok(Prepared::Existing(public(row)?));
            }
        }
        if !matches!(
            input.harness.as_str(),
            "agy" | "agent" | "claude" | "codex" | "grok" | "omp" | "opencode"
        ) {
            return Err(UNAVAILABLE);
        }
        let workspace = if preparation.is_none() {
            if !Path::new(&directory).is_absolute() {
                return Err(UNKNOWN_FOLDER);
            }
            Some(workspace(g, call, &directory, String::new())?)
        } else {
            None
        };
        let mut info = serde_json::json!({
            "node_id": node,
            "reachable": true,
            "directory": directory,
            "harness": input.harness,
            "mode": input.mode,
            "state": saved_sessions::Terminal::default(),
            "started_by": actor,
        });
        for (key, value) in [
            ("id", input.id),
            ("transport", input.transport),
            ("name", input.name),
            ("parent_id", input.parent_id),
            ("agent_session_id", native.clone()),
        ] {
            if !value.is_empty() {
                info[key] = value.into();
            }
        }
        if let Some(workspace) = workspace {
            set_workspace(&mut info, &workspace);
        }
        if let Some(identity) = input.git_identity {
            info["git_identity"] = identity.into();
        }
        Ok(Prepared::Launch {
            info,
            claim,
            slot,
            preparation,
        })
    })();
    match prepared {
        Ok(Prepared::Existing(body)) => call.finish(request, Ok(json_response(body))),
        Ok(Prepared::Launch {
            mut info,
            claim,
            slot,
            preparation,
        }) => {
            let logs = g.logs.hook.logs();
            respond_after_launch(g, request, slot, move |home| {
                if let Some(plan) = preparation {
                    let mut db = connection().map_err(|_| UNAVAILABLE)?;
                    let selected = plan.materialize(&mut db, None).map_err(|failure| {
                        let mut event = obs::Event::new(
                            &logs.node,
                            "gateway",
                            "background",
                            "worktree_create",
                            "",
                        );
                        event.fail(&failure.cause);
                        logs.record(event);
                        failure
                    });
                    let selected = match selected {
                        Ok(selected) => selected,
                        Err(failure) => {
                            if failure.response == workspace_start::GITHUB_PREPARATION {
                                if let Some(claim) = &claim {
                                    claim.release(&mut db)?;
                                }
                            }
                            return Err(failure.response);
                        }
                    };
                    info["directory"] = selected.directory.clone().into();
                    set_workspace(&mut info, &selected.workspace);
                    selected.retain();
                }
                let id = launch_harness(home, &info, None, None).map_err(|_| UNAVAILABLE)?;
                let body = if let Some(claim) = claim {
                    if id != claim.id {
                        return Err(OUTCOME_UNKNOWN);
                    }
                    let mut db = connection().map_err(|_| UNAVAILABLE)?;
                    public(claim.read(&mut db)?.ok_or(OUTCOME_UNKNOWN)?)?
                } else {
                    info["id"] = id.clone().into();
                    saved_sessions::render(&info)?
                };
                Ok((id, body))
            });
        }
        Err(failure) => finish_start_error(request, call, failure),
    }
}

fn set_workspace(info: &mut Value, workspace: &Workspace) {
    for (field, value) in [
        ("folder_id", &workspace.folder_id),
        ("definition_root", &workspace.definition_root),
        ("worktree_of", &workspace.worktree_of),
    ] {
        if !value.is_empty() {
            info[field] = value.clone().into();
        }
    }
}

enum Prepared {
    Existing(String),
    Launch {
        info: Value,
        claim: Option<Claim>,
        slot: worker_conversation::DispatchSlot,
        preparation: Option<workspace_start::Preparation>,
    },
}

struct Claim {
    id: String,
    fingerprint: [u8; 32],
    node: String,
    email: String,
    incarnation: String,
}

impl Claim {
    fn release(&self, db: &mut Handle) -> Result<(), Failure> {
        let fingerprint = [&[4][..], &self.fingerprint].concat();
        exec(db, &[b"DELETE FROM session_start_requests WHERE session_id=?1 AND fingerprint=?2 AND NOT EXISTS (SELECT 1 FROM sessions WHERE id=?1)", &text_param(&self.id), &fingerprint]).map_err(|_| UNAVAILABLE)
    }

    fn read(&self, db: &mut Handle) -> Result<Option<SessionRow>, Failure> {
        if !claim_exists(db, &self.id, &self.fingerprint)? {
            return Ok(None);
        }
        let row = saved_sessions::lookup(db, &self.id, false, "")?.ok_or(OUTCOME_UNKNOWN)?;
        if row.node_id != self.node
            || row.transport != "terminal"
            || !row.writable_by_account(&self.email, &self.incarnation, false)
        {
            return Err(START_CLAIMED);
        }
        if !row.state.interactive {
            return Err(OUTCOME_UNKNOWN);
        }
        Ok(Some(row))
    }
}

fn fingerprint(actor: &Value, input: &Input) -> Result<[u8; 32], Failure> {
    // Match Go's ordered request JSON so a claim survives switching hosts.
    #[derive(serde::Serialize)]
    #[serde(rename_all = "PascalCase")]
    struct RequestFingerprint<'a> {
        actor: Actor,
        input: &'a Input,
    }
    let request = RequestFingerprint {
        actor: ordered_actor(actor),
        input,
    };
    let json = serde_json::to_string(&request).map_err(|_| UNAVAILABLE)?;
    Ok(Sha256::digest(saved_sessions::escape_json(&json)).into())
}
