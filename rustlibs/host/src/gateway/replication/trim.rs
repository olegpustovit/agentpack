//! A trimmed log keeps one row per current value and every delete record. A machine that
//! missed the rest replays what is left through the ordinary pages, so catching up needs no
//! second protocol, cursor or peer capability.
use super::*;

/// One origin's rows after a cursor. A trimmed event row reads its body from the event
/// itself; a NULL body means a later row in the log replaced it.
pub(super) const PAGE: &[u8] = br#"SELECT l."table",l.pk,l."column",
 CASE WHEN l.value IS NULL AND l."table"='conversation_events' AND l."column"='body' THEN
  (SELECT e.body FROM event_clock c JOIN conversation_events e
   ON e.session_id=json_extract(CAST(l.pk AS TEXT),'$[0]') AND e.seq=json_extract(CAST(l.pk AS TEXT),'$[1]')
   WHERE c.pk=l.pk AND c.version=l.batch)
 ELSE l.value END,
 l.hlc,b.seq,b.origin,b.seq,l.node,l.owner,l.owner_hlc,l.op
 FROM sync_batches b CROSS JOIN sync_log l ON l.batch=b.id
 WHERE b.origin=?1 AND b.seq>?2 ORDER BY b.seq,l.id"#;

// A held batch is not applied yet, so no clock speaks for its rows.
macro_rules! rows {
    () => {
        r#" SELECT l.id FROM sync_batches b CROSS JOIN sync_log l ON l.batch=b.id
 WHERE b.origin=?1 AND b.seq>?2 AND b.seq<=?3
 AND NOT EXISTS(SELECT 1 FROM sync_deferred d WHERE d.peer=b.origin AND d.version=b.seq)"#
    };
}
// A row without a clock is replaced only when a delete record covers it.
macro_rules! deleted {
    () => {
        r#"EXISTS(SELECT 1 FROM sync_log d WHERE d."table"=l."table" AND d.pk=l.pk
 AND d.op IN ('delete','seed_delete') AND (d.hlc,d.node)>=(l.hlc,l.node))"#
    };
}
// Delete records stay for machines that join later. Ownership checks read the history of
// node_id, and an archive prune needs the clock that travelled with it.
pub(super) const SUPERSEDED: &str = concat!(
    "DELETE FROM sync_log WHERE id IN (",
    rows!(),
    r#" AND l."column" NOT IN ('-1','node_id') AND l."table"<>'archive_event_clocks'
 AND CASE l."table" WHEN 'conversation_events' THEN
  coalesce((SELECT c.version<>l.batch FROM event_clock c WHERE c.pk=l.pk),"#,
    deleted!(),
    r#") ELSE coalesce((SELECT c.version<>l.batch FROM field_clock c
  WHERE c."table"=l."table" AND c.pk=l.pk AND c."column"=l."column"),"#,
    deleted!(),
    ") END)"
);
// Only a body identical to the event's own is dropped, so serving it loses nothing.
pub(super) const DUPLICATED: &str = concat!(
    "UPDATE sync_log SET value=NULL WHERE id IN (",
    rows!(),
    r#" AND l."table"='conversation_events' AND l."column"='body' AND l.value IS NOT NULL
 AND EXISTS(SELECT 1 FROM event_clock c JOIN conversation_events e
  ON e.session_id=json_extract(CAST(l.pk AS TEXT),'$[0]') AND e.seq=json_extract(CAST(l.pk AS TEXT),'$[1]')
  WHERE c.pk=l.pk AND c.version=l.batch AND e.body IS l.value))"#
);

const UNSEEN: i64 = 14 * 86_400_000;
const RESCAN: i64 = 7 * 86_400_000;
const HOUR: i64 = 3_600_000;
pub(super) const BATCHES: usize = 200;

/// Records that a peer is still around. Peers ask every few seconds: write once an hour.
pub(super) fn seen(db: &mut Handle, peer: &str, now: i64) -> Result<(), String> {
    let peer = text_param(peer);
    let fresh = "SELECT count(*) FROM sync_peer_seen WHERE peer=?1 AND at>?2";
    if scalar(db, fresh, &[&peer, &integer(now - HOUR)])? != 0 {
        return Ok(());
    }
    // A sync read never waits for a writer: skip the note, the next request tries again.
    let wait = scalar(db, "PRAGMA busy_timeout", &[])?;
    execute(db, DB_EXEC, &[b"PRAGMA busy_timeout(0)"])?;
    let _ = execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO sync_peer_seen(peer,at) VALUES (?1,?2) ON CONFLICT(peer) DO UPDATE SET at=excluded.at",
            &peer,
            &integer(now),
        ],
    );
    execute(
        db,
        DB_EXEC,
        &[format!("PRAGMA busy_timeout({wait})").as_bytes()],
    )
}

// Peers that hold the log back: enrolled, and heard from in the last 14 days.
macro_rules! active {
    () => {
        " FROM sync_peer_seen s JOIN registry_peers r ON r.node_id=s.peer AND r.mesh=1 AND r.removed=0 "
    };
}

// A missing acknowledgement counts as nothing received. A peer never asks for its own origin.
pub(super) const FLOORS: &str = concat!(
    "SELECT p.origin,min(p.seq,coalesce((SELECT min(coalesce(a.seq,0))",
    active!(),
    "LEFT JOIN sync_peer_acks a ON a.peer=s.peer AND a.origin=p.origin
     LEFT JOIN mesh_nodes m ON m.node_id=s.peer AND m.site_id=p.origin
     WHERE s.at>?1 AND m.node_id IS NULL),p.seq)),coalesce(t.seq,0),coalesce(t.since,?2)
     FROM peer_positions p LEFT JOIN sync_trim t ON t.origin=p.origin"
);

/// Trims one chunk of one origin, of what every active peer has acknowledged.
/// Returns true when it did, so call again.
pub(super) fn step(db: &mut Handle, now: i64, batches: usize) -> Result<bool, String> {
    atomic(db, |db| {
        // A peer never heard from gets its 14 days from the first look.
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT OR IGNORE INTO sync_peer_seen(peer,at) SELECT node_id,?1 FROM registry_peers WHERE mesh=1 AND removed=0",
                &integer(now),
            ],
        )?;
        let since = integer(now - UNSEEN);
        let outdated = concat!(
            "SELECT count(*)",
            active!(),
            "JOIN mesh_nodes m ON m.node_id=s.peer WHERE s.at>?1 AND m.schema_version<>?2"
        );
        if scalar(db, outdated, &[&since, &integer(SCHEMA)])? != 0 {
            return Ok(false);
        }
        let mut origins = Vec::new();
        bound_rows(
            db,
            DB_PREPARE,
            FLOORS.as_bytes(),
            &[&since, &integer(now)],
            4,
            |row| {
                let origin = blob(&take_cell::<16>(row, 4)?);
                origins.push((
                    origin,
                    take_integer(row)?,
                    take_integer(row)?,
                    take_integer(row)?,
                ));
                Ok(())
            },
        )?;
        for (origin, through, mut done, mut since) in origins {
            // Rows that were current when first passed have since been replaced.
            if done >= through && now - since > RESCAN {
                (done, since) = (0, now);
            }
            // shortcut: a batch is never split (1,200 events take 45 ms); split by row id if a
            // much larger one appears.
            let end = scalar(
                db,
                "SELECT coalesce(max(seq),?2) FROM (SELECT seq FROM sync_batches
                 WHERE origin=?1 AND seq>?2 AND seq<=?3 ORDER BY seq LIMIT ?4)",
                &[&origin, &integer(done), &integer(through), &integer(batches as i64)],
            )?;
            let trimmed = end > done;
            if trimmed {
                compact(db, &origin, done, end)?;
            }
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO sync_trim(origin,seq,since) VALUES (?1,?2,?3) ON CONFLICT(origin)
                      DO UPDATE SET seq=excluded.seq,since=excluded.since WHERE seq<>excluded.seq OR since<>excluded.since",
                    &origin,
                    &integer(end),
                    &integer(since),
                ],
            )?;
            // One chunk a transaction: the writer never waits for every machine's share at once.
            if trimmed {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// The background pass, on its own thread: one chunk a transaction until nothing is left.
pub(super) fn run(db: &mut Handle, now: i64) -> Result<(), String> {
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT OR IGNORE INTO storage_samples(day,bytes)
              SELECT ?1/86400000,(page_count-freelist_count)*page_size
              FROM pragma_page_count(),pragma_freelist_count(),pragma_page_size()",
            &integer(now),
        ],
    )?;
    let mut batches = BATCHES;
    loop {
        let started = std::time::Instant::now();
        if !step(db, now, batches)? {
            return Ok(());
        }
        crate::state::give_way(db, started.elapsed(), &mut batches, 10..=BATCHES)?;
    }
}

/// Trims one origin's batches in (after, through]. The caller owns the transaction.
pub(super) fn compact(
    db: &mut Handle,
    origin: &[u8],
    after: i64,
    through: i64,
) -> Result<(), String> {
    for sql in [SUPERSEDED, DUPLICATED] {
        execute(
            db,
            DB_EXEC,
            &[sql.as_bytes(), origin, &integer(after), &integer(through)],
        )?;
    }
    Ok(())
}
