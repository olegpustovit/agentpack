use super::*;
use std::{ffi::OsString, time::Duration};
const CHANGED: &str =
    "main or archive gateway changed; review the current roles before trying again";
#[derive(PartialEq)]
struct Roles {
    local: String,
    main: String,
    archive: String,
    epoch: i64,
}
impl Roles {
    fn read(db: &mut Handle) -> Result<Self, String> {
        let mut roles = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT node_id,coalesce((SELECT value FROM mesh_settings
            WHERE key='main_node'),''),coalesce((SELECT value
            FROM mesh_settings WHERE key='archive_node'),''),coalesce((SELECT CAST(value AS INTEGER)
            FROM mesh_settings WHERE key='main_epoch'),0) FROM local_node
            WHERE id=1",
            &[],
            4,
            |row| {
                roles = Some(Self {
                    local: db_string(row)?,
                    main: db_string(row)?,
                    archive: db_string(row)?,
                    epoch: take_integer(row)?,
                });
                Ok(())
            },
        )?;
        roles.ok_or("missing local node".into())
    }
    fn set(&self, db: &mut Handle, path: &str) -> Result<(), String> {
        atomic(db, |db| {
            if Self::read(db)? != *self {
                return Err(CHANGED.into());
            }
            let local = text_param(&self.local);
            let name = hostname::get().map_err(|e| e.to_string())?;
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO node_settings(node_id,key,value) VALUES (?,'archive_path',?)
                ON CONFLICT(node_id,key) DO UPDATE SET value=excluded.value
                WHERE value<>excluded.value",
                    &local,
                    &text_param(path),
                ],
            )?;
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO mesh_nodes(node_id,name,site_id,schema_version,updated_at)
                        VALUES (?,?,(SELECT site FROM sync_meta),?,?) ON CONFLICT(node_id) DO UPDATE
                        SET name=excluded.name,site_id=excluded.site_id,schema_version=excluded.schema_version
                        WHERE name IS NOT excluded.name OR site_id IS NOT excluded.site_id OR schema_version
                        IS NOT excluded.schema_version",
                    &local,
                    &text_param(&name.to_string_lossy()),
                    &integer(SCHEMA),
                    &integer(state::now_ms()?),
                ],
            )?;
            if self.main != self.local {
                let next = self.epoch.checked_add(1).ok_or("main epoch exhausted")?;
                execute(
                    db,
                    DB_EXEC,
                    &[b"INSERT INTO mesh_settings(key,value) VALUES ('main_node',?),('main_epoch',?)
                        ON CONFLICT(key) DO UPDATE SET value=excluded.value", &local, &text_param(&next.to_string())],
                )?;
            }
            if self.main.is_empty() && self.archive.is_empty() {
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"INSERT INTO mesh_settings(key,value) VALUES ('archive_node',?)
                    ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        &local,
                    ],
                )?;
            }
            Ok(())
        })
    }
}
fn name(db: &mut Handle, node: &str) -> Result<String, String> {
    Ok(strings(
        db,
        "SELECT coalesce((SELECT name FROM mesh_nodes WHERE node_id=?1 AND name<>''),?1)",
        &[&text_param(node)],
        1,
    )?
    .remove(0)
    .remove(0))
}
fn request_release(home: &Path, roles: &Roles) -> Result<(), String> {
    let (node, address) = lifecycle::load_node(&home.join("network"))?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("node", &roles.main)
        .finish();
    let response = lifecycle::local_client(Duration::from_secs(15))
        .post(format!("http://{address}/api/sync/main/release?{query}"))
        .header("Authorization", format!("Bearer {}", node.secret))
        .header("Content-Type", "application/json")
        .send(json!({"epoch":roles.epoch}).to_string().as_bytes())
        .map_err(|_| "gateway unreachable")?;
    if !response.status().is_success() {
        return Err(format!("gateway returned {}", response.status()));
    }
    Ok(())
}
pub(crate) fn command(args: &[OsString]) -> Result<(), String> {
    let home = lifecycle::home()?;
    let lib = libraries::load_pinned("db")?;
    let mut db = state::bootstrap::open(&home, &lib)?;
    let roles = Roles::read(&mut db)?;
    let label = name(&mut db, &roles.main)?;
    match args {
        [] => {
            if roles.main.is_empty() {
                println!("none · archive not ready")
            } else {
                println!(
                    "{label} · {}",
                    if roles.main == roles.archive {
                        "archive ready"
                    } else {
                        "archive not ready"
                    }
                )
            }
        }
        [action] if action == "set" => {
            let path = std::path::absolute(home.join("archive.db")).map_err(|e| e.to_string())?;
            if roles.main != roles.local && (!roles.main.is_empty() || !roles.archive.is_empty()) {
                let holder = if roles.archive.is_empty() {
                    label.clone()
                } else {
                    name(&mut db, &roles.archive)?
                };
                let from = strings(
                    &mut db,
                    "SELECT coalesce((SELECT value FROM node_settings
                    WHERE node_id=? AND key='archive_path'),'$AGENTPACK_HOME/archive.db')",
                    &[&text_param(&roles.archive)],
                    1,
                )?
                .remove(0)
                .remove(0);
                eprint!("archive.db on {holder} holds older chats and must be copied to this machine.\nFrom {holder}:{from}\nTo {}\nStop the old gateway before copying. Copy archived network/sessions/<id>/blobs directories too, or restart both gateways to fetch attachments. Archiving is paused until you run ap gateway main archive-ready.\nType switch to change the main gateway: ",path.display());
                let mut answer = String::new();
                std::io::stdin()
                    .read_line(&mut answer)
                    .map_err(|e| e.to_string())?;
                if !answer.ends_with('\n') || answer.trim() != "switch" {
                    return Err("main gateway switch cancelled".into());
                }
            }
            roles.set(&mut db, path.to_str().ok_or("invalid archive path")?)?;
            if !roles.main.is_empty() && roles.main != roles.local {
                if let Err(e) = request_release(&home, &roles) {
                    eprintln!("warning: {label} did not release the main role ({e}); it keeps refreshing MCP sign-ins and sending notifications until this change reaches it.")
                }
            }
            println!("This machine is the main gateway.");
        }
        [action, flags @ ..]
            if action == "archive-ready" && (flags.is_empty() || flags == ["--empty"]) =>
        {
            if roles.main != roles.local {
                return Err("run archive-ready on the main gateway".into());
            }
            atomic(&mut db, |db| {
                if Roles::read(db)? != roles {
                    return Err(CHANGED.into());
                }
                archive::validate(db, &home, !flags.is_empty())?;
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"INSERT INTO mesh_settings(key,value) VALUES ('archive_node',?)
                    ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        &text_param(&roles.local),
                    ],
                )
            })?;
            println!("Archive ready on the main gateway.");
        }
        _ => return Err("unexpected gateway main arguments".into()),
    }
    Ok(())
}
pub(super) fn release(db: &mut Handle, request: &mut Request) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Release {
        epoch: i64,
    }
    let body: Release = serde_json::from_reader(request.as_reader().take(1024))
        .map_err(|_| (400, "invalid release request"))?;
    let released = atomic(db, |db| {
        let roles = Roles::read(db)?;
        if roles.main != roles.local {
            return Ok(false);
        }
        if roles.epoch != body.epoch {
            return Err(CHANGED.into());
        }
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT OR IGNORE INTO main_release(epoch) VALUES (?)",
                &integer(body.epoch),
            ],
        )?;
        Ok(true)
    })
    .map_err(|e| {
        if e == CHANGED {
            (409, CHANGED)
        } else {
            UNAVAILABLE
        }
    })?;
    Ok(json_response(json!({"released":released}).to_string()))
}
