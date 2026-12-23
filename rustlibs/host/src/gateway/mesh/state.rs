use super::*;

pub(super) fn scalar(db: &mut Handle, sql: &[u8], args: &[&[u8]]) -> Result<String, Failure> {
    let mut value = String::new();
    bound_rows(db, DB_PREPARE, sql, args, 1, |r| {
        value = db_string(r)?;
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    Ok(value)
}
pub(in crate::gateway) fn node_id(db: &mut Handle) -> Result<String, Failure> {
    scalar(db, b"SELECT node_id FROM local_node WHERE id=1", &[])
}
pub(in crate::gateway) fn setting(db: &mut Handle, key: &str) -> Result<String, Failure> {
    let sql=b"SELECT value FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?";
    scalar(db, sql, &[&text_param(key)])
}
pub(in crate::gateway) fn save(db: &mut Handle, key: &str, value: &str) -> Result<(), Failure> {
    let sql=b"INSERT INTO node_settings(node_id,key,value) VALUES ((SELECT node_id FROM local_node WHERE id=1),?,?)
        ON CONFLICT(node_id,key) DO UPDATE SET value=excluded.value";
    exec(db, &[sql, &text_param(key), &text_param(value)])
}

// Move every owned key under the same sync binding in one transaction (state.BindNode).
pub(super) fn bind(db: &mut Handle, id: &str) -> Result<(), Failure> {
    if node_id(db)? == id {
        return Ok(());
    }
    transaction(db, true, |db| {
        let old = node_id(db)?;
        if old == id {
            return Ok(());
        }
        if !old.starts_with("site:") || id == "local" || id.starts_with("site:") || !valid(id) {
            return Err((500, "state belongs to a different stable node identity"));
        }
        let old = text_param(&old);
        let id = text_param(id);
        exec(db, &[b"UPDATE sync_meta SET binding=? WHERE id=1", &id])?;
        let mut updates = vec![];
        let columns=br#"SELECT printf('UPDATE "%w" SET "%w"=? WHERE "%w"=?',s.name,c.name,c.name)
            FROM sqlite_schema s JOIN pragma_table_info(s.name) c WHERE s.type='table' AND s.name NOT IN ('local_node','local_node_aliases') AND (c.name='node_id' OR c.name GLOB '*_node')"#;
        bound_rows(db, DB_PREPARE, columns, &[], 1, |r| {
            updates.push(db_string(r)?);
            Ok(())
        })
        .map_err(|_| UNAVAILABLE)?;
        for sql in updates.iter().map(String::as_str).chain([
            "UPDATE registry_drafts SET body=json_set(body,'$.node',?) WHERE json_valid(body) AND json_extract(body,'$.node')=?",
            "UPDATE agent_credentials SET value=json_set(value,'$.node',?) WHERE json_valid(value) AND json_extract(value,'$.node')=?",
            "UPDATE mesh_settings SET value=? WHERE key IN ('main_node','archive_node') AND value=?",
        ]) {
            exec(db, &[sql.as_bytes(), &id, &old])?;
        }
        exec(
            db,
            &[b"INSERT INTO local_node_aliases(node_id) VALUES (?)", &old],
        )?;
        exec(db, &[b"UPDATE local_node SET node_id=? WHERE id=1", &id])?;
        exec(db, &[b"UPDATE sync_meta SET binding='' WHERE id=1"])
    })
}

pub(super) fn valid(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}
pub(in crate::gateway) fn enrolled(db: &mut Handle, id: &str) -> Result<bool, Failure> {
    Ok(integer_query(
        db,
        b"SELECT mesh FROM registry_peers WHERE removed=0 AND node_id=?",
        &[&text_param(id)],
    )
    .map_err(|_| UNAVAILABLE)?
        == Some(1))
}
#[derive(PartialEq)]
pub(super) enum Mode {
    Contact,
    DiscoveredOwner,
    Join,
}

pub(super) fn enroll(db: &mut Handle, id: &str, mode: Mode) -> Result<(), Failure> {
    if !valid(id) {
        return Err((400, "invalid peer identity"));
    }
    if mode != Mode::Join && enrolled(db, id)? {
        return Ok(());
    }
    transaction(db, true, |db| {
        if integer_query(
            db,
            b"SELECT 1 FROM sqlite_schema WHERE name='local_vault_authority' AND type='table'",
            &[],
        )
        .map_err(|_| UNAVAILABLE)?
        .is_some()
        {
            return Err((503, "vault authority unavailable"));
        }
        let peer = text_param(id);
        let sql=b"INSERT INTO registry_peers(node_id,mesh,removed) VALUES (?,1,0)
            ON CONFLICT(node_id) DO UPDATE SET mesh=1,removed=0 WHERE registry_peers.removed=0 OR ?";
        exec(db, &[sql, &peer, &integer(i64::from(mode == Mode::Join))])?;
        if !enrolled(db, id)? {
            return Err((403, "peer is not enrolled"));
        }
        if mode == Mode::Contact {
            return Ok(());
        }
        let pending = scalar(db, b"SELECT join_peer FROM local_node WHERE id=1", &[])?;
        let accounts = has_accounts(db)?;
        if mode != Mode::Join && (accounts || !pending.is_empty()) {
            return Ok(());
        }
        if accounts {
            return Err((
                409,
                "gateway already has accounts; enroll it through the owner's replication settings",
            ));
        }
        if node_id(db)? == id {
            return Err((409, "cannot join this machine to itself"));
        }
        if !pending.is_empty() && pending != id {
            return Err((409, "a join to another peer is already pending"));
        }
        exec(
            db,
            &[b"UPDATE local_node SET join_peer=? WHERE id=1", &peer],
        )
    })
}
pub(super) fn has_accounts(db: &mut Handle) -> Result<bool, Failure> {
    Ok(
        integer_query(db, b"SELECT EXISTS(SELECT 1 FROM users)", &[]).map_err(|_| UNAVAILABLE)?
            == Some(1),
    )
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub(super) struct Sharing {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
}
impl Default for Sharing {
    fn default() -> Self {
        Self {
            enabled: true,
            allow: vec![],
        }
    }
}
impl Sharing {
    pub fn read(db: &mut Handle) -> Result<Self, Failure> {
        let raw = setting(db, "sharing")?;
        if raw.is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_str(&raw).map_err(|_| UNAVAILABLE)
    }
    pub fn save(&self, db: &mut Handle) -> Result<(), Failure> {
        if self
            .allow
            .iter()
            .any(|id| id.is_empty() || id.contains([' ', '/', '\\', '\t', '\r', '\n']))
        {
            return Err((400, "allow requires a stable Tailscale node ID or tag:name"));
        }
        save(
            db,
            "sharing",
            &serde_json::to_string(self).map_err(|_| UNAVAILABLE)?,
        )
    }
    pub fn toggle(&mut self, db: &mut Handle, enabled: bool) -> Result<(), Failure> {
        if enabled {
            local::snapshot()
                .map_err(|_| (500, "enable Tailscale first: Tailscale is unavailable"))?;
        }
        self.enabled = enabled;
        self.save(db)
    }
}
