use super::*;

// A cost update reports the running total since this adapter loaded. Only its delta is billable.
pub(super) fn record(db: &mut Handle, key: &[u8], entry: &Value, restored: i64) -> Result<()> {
    let p = &entry["payload"];
    if !field(p, "_subagent").is_empty() {
        return Ok(());
    }
    let end = entry["kind"] == "turn_end";
    let meta = &p["_meta"];
    let mut model = field(meta, "_claude/model");
    let mut cost = -1;
    let mut agent_ms = 0;
    let mut counts = [0; 4];
    let ts = entry["ts"].as_i64().unwrap_or_default();
    let index = integer(entry["seq"].as_i64().unwrap_or_default());
    if end {
        if p["stopReason"] == "error" {
            return Ok(());
        }
        model = field(meta, "modelId");
        let mut most = -1;
        for usage in meta["quota"]["model_usage"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let tokens = usage["token_count"]["totalTokens"]
                .as_i64()
                .unwrap_or_default();
            if tokens > most {
                most = tokens;
                model = field(usage, "model");
            }
        }
        let grok = p["usage"].is_null();
        let usage = if grok { &meta["usage"] } else { &p["usage"] };
        let n = |key: &str| usage[key].as_i64().unwrap_or_default();
        counts = [
            n("inputTokens"),
            n("outputTokens"),
            n("cachedReadTokens"),
            n("cachedWriteTokens"),
        ];
        if grok {
            counts[0] = counts[0].saturating_sub(counts[2]).max(0);
            counts[3] = n("cacheCreationTokens");
            if let Some(ticks) = usage["costUsdTicks"].as_i64() {
                cost = ticks / 10_000;
            }
        } else {
            counts[1] = counts[1].saturating_add(n("thoughtTokens"));
        }
        bound_rows(db,DB_PREPARE,b"SELECT kind,json_extract(body,'$.ts') FROM conversation_events WHERE session_id=? AND seq<? AND kind IN ('prompt','turn_end') ORDER BY seq DESC LIMIT 1",&[key,&index],2,|r|{
            if state::db_string(r)?=="prompt" { agent_ms=ts.saturating_sub(take_integer(r)?).max(0); } else { take_integer(r)?; }
            Ok(())
        })?;
    } else if entry["kind"] == "usage_update" {
        if let Some(total) = usd(p) {
            cost = total;
            bound_rows(db,DB_PREPARE,b"SELECT body FROM conversation_events WHERE session_id=? AND seq<? AND seq>? AND kind='usage_update' AND json_extract(body,'$.payload.cost.amount') IS NOT NULL AND json_extract(body,'$.payload._subagent') IS NULL ORDER BY seq DESC LIMIT 1",&[key,&index,&integer(restored)],1,|r|{
                let prev:Value=serde_json::from_str(&state::db_string(r)?).map_err(|_|"invalid usage")?;
                if let Some(last)=usd(&prev["payload"]).filter(|n|*n<=total){cost-=last;}
                Ok(())
            })?;
        }
        if cost < 0 && model.is_empty() {
            return Ok(());
        }
    } else {
        return Ok(());
    }
    let turns = integer(i64::from(end));
    let [input, output, read, write] = counts.map(integer);
    execute(db,DB_EXEC,&[b"UPDATE sessions SET turns=turns+?1,input_tokens=input_tokens+?2,output_tokens=output_tokens+?3,
        cache_read_tokens=cache_read_tokens+?4,cache_write_tokens=cache_write_tokens+?5,
        cost_micros=CASE WHEN ?6<0 THEN cost_micros ELSE max(cost_micros,0)+?6 END,model=coalesce(nullif(?7,''),model) WHERE id=?8",
        &turns,&input,&output,&read,&write,&integer(cost),&text_param(model),key])?;
    if end || cost > 0 {
        execute(db,DB_EXEC,&[b"INSERT INTO usage_hourly(hour,node_id,harness,folder_id,model,turns,sessions,input_tokens,output_tokens,
            cache_read_tokens,cache_write_tokens,cost_micros,agent_ms)
            SELECT ?1,node_id,harness,folder_id,model,?2,?2>0 AND turns=?2,?3,?4,?5,?6,?7,?8 FROM sessions WHERE id=?9
            ON CONFLICT(hour,node_id,harness,folder_id,model) DO UPDATE SET turns=turns+excluded.turns,sessions=sessions+excluded.sessions,
            input_tokens=input_tokens+excluded.input_tokens,output_tokens=output_tokens+excluded.output_tokens,
            cache_read_tokens=cache_read_tokens+excluded.cache_read_tokens,cache_write_tokens=cache_write_tokens+excluded.cache_write_tokens,
            cost_micros=cost_micros+excluded.cost_micros,agent_ms=agent_ms+excluded.agent_ms",
            &integer(ts/3_600_000*3600),&turns,&input,&output,&read,&write,&integer(cost.max(0)),&integer(agent_ms),key])?;
    }
    Ok(())
}
fn usd(p: &Value) -> Option<i64> {
    let cost = &p["cost"];
    if !matches!(field(cost, "currency"), "" | "USD") {
        return None;
    }
    cost["amount"]
        .as_f64()
        .filter(|v| *v >= 0.)
        .map(|v| (v * 1e6).round() as i64)
}
