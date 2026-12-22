use super::*;

const PREFIX: &str = "native_mutation_receipt:";
const RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
const INVALID: Failure = (400, "invalid operation ID");
const EXISTS: Failure = (409, "this operation already has a receipt");

pub(super) struct Receipt(String);

impl Receipt {
    pub(super) fn for_account(
        g: &mut Gateway,
        request: &Request,
        call: &Call,
        kind: &str,
    ) -> Result<Option<Self>, Failure> {
        if unique_header(request, "Idempotency-Key")
            .map_err(|_| INVALID)?
            .is_none()
        {
            return Ok(None);
        }
        let account = account(g.db, call)?;
        Self::from_request(
            request,
            kind,
            &format!("{}\0{}", account.email, account.incarnation),
        )
    }

    pub(super) fn from_request(
        request: &Request,
        kind: &str,
        incarnation: &str,
    ) -> Result<Option<Self>, Failure> {
        let Some(id) = unique_header(request, "Idempotency-Key").map_err(|_| INVALID)? else {
            return Ok(None);
        };
        if id.len() != 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(INVALID);
        }
        let mut digest = Sha256::new();
        digest.update(kind.as_bytes());
        digest.update([0]);
        digest.update(incarnation.as_bytes());
        digest.update([0]);
        digest.update(id.as_bytes());
        let hex: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Some(Self(format!("{PREFIX}{hex}"))))
    }

    pub(super) fn begin(&self, db: &mut Handle) -> Result<(), Failure> {
        let now = now_ms()?;
        exec(db, &[b"DELETE FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)
            AND key GLOB ? AND abs(CAST(value AS INTEGER))<?",
            &text_param(&format!("{PREFIX}*")), &integer(now - RETENTION_MS)])?;
        let inserted = integer_query(
            db,
            b"INSERT INTO node_settings(node_id,key,value)
            VALUES ((SELECT node_id FROM local_node WHERE id=1),?,?)
            ON CONFLICT(node_id,key) DO NOTHING RETURNING 1",
            &[&text_param(&self.0), &text_param(&(-now).to_string())],
        )
        .map_err(|_| UNAVAILABLE)?;
        if inserted.is_some() {
            Ok(())
        } else {
            Err(EXISTS)
        }
    }

    pub(super) fn complete(&self, db: &mut Handle) -> Result<(), Failure> {
        exec(db, &[b"UPDATE node_settings SET value=? WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND key=?",
            &text_param(&now_ms()?.to_string()), &text_param(&self.0)])
    }

    pub(super) fn completed(&self, db: &mut Handle) -> Result<bool, Failure> {
        Ok(integer_query(
            db,
            b"SELECT 1 FROM node_settings WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)
            AND key=? AND CAST(value AS INTEGER)>=?",
            &[&text_param(&self.0), &integer(now_ms()? - RETENTION_MS)],
        )
        .map_err(|_| UNAVAILABLE)?
        .is_some())
    }

    fn outcome(&self, db: &mut Handle) -> Result<Reply, Failure> {
        let completed = self.completed(db)?;
        Ok(add(
            json_response(format!("{{\"completed\":{completed}}}\n")),
            "Cache-Control",
            "no-store",
        ))
    }
}

pub(super) fn outcome(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let kind = call
        .arg("kind")
        .filter(|kind| matches!(*kind, "clean" | "pack" | "resolve" | "git-commit" | "git-review" | "git-merge"))
        .ok_or(INVALID)?;
    Receipt::for_account(g, request, call, kind)?
        .ok_or(INVALID)?
        .outcome(g.db)
}

pub(super) fn logout_outcome(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    // The operation ID is an unguessable capability for this boolean, even after the session is revoked.
    Receipt::from_request(request, "logout-all", "")?
        .ok_or(INVALID)?
        .outcome(g.db)
}
