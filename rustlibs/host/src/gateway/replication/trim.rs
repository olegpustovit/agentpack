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
const SUPERSEDED: &str = concat!(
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
const DUPLICATED: &str = concat!(
    "UPDATE sync_log SET value=NULL WHERE id IN (",
    rows!(),
    r#" AND l."table"='conversation_events' AND l."column"='body' AND l.value IS NOT NULL
 AND EXISTS(SELECT 1 FROM event_clock c JOIN conversation_events e
  ON e.session_id=json_extract(CAST(l.pk AS TEXT),'$[0]') AND e.seq=json_extract(CAST(l.pk AS TEXT),'$[1]')
  WHERE c.pk=l.pk AND c.version=l.batch AND e.body IS l.value))"#
);

/// Trims one origin's batches in (after, through]. The caller owns the transaction.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn compact(db: &mut Handle, origin: &[u8], after: i64, through: i64) -> Result<(), String> {
    for sql in [SUPERSEDED, DUPLICATED] {
        execute(db, DB_EXEC, &[sql.as_bytes(), origin, &integer(after), &integer(through)])?;
    }
    Ok(())
}
