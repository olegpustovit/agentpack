use super::{
    buffer,
    json_cell::{fields, frame, nullable_string, object, whitespace, JsonString},
    PROJECTION_COMPAT,
};
use ap_abi::ERR_FAILED;

pub(super) const INVALID_GENERATION: i32 = 5;

pub(super) fn project(body: &[u8], expected: i64) -> Result<Box<[u8]>, i32> {
    std::str::from_utf8(body).map_err(|_| PROJECTION_COMPAT)?;
    let [client, state] = fields(body, [b"client", b"state"]).ok_or(PROJECTION_COMPAT)?;
    // The full reader validates the client even during static delivery.
    // shortcut: the static writer's empty client covers the ordinary path.
    if !matches!(
        client,
        None | Some(b"null" | b"{}" | br#"{"client_id":"","auth_url":"","token_url":""}"#)
    ) {
        return Err(PROJECTION_COMPAT);
    }
    let [generation, status, headers, env, token, renewer, updated_at, updated_by] = match state {
        None | Some(b"null") => [None; 8],
        Some(state) => fields(
            state,
            [
                b"generation",
                b"status",
                b"headers",
                b"env",
                b"token",
                b"renewer",
                b"updated_at",
                b"updated_by",
            ],
        )
        .ok_or(PROJECTION_COMPAT)?,
    };
    if !matches!(token, None | Some(b"null")) {
        return Err(PROJECTION_COMPAT);
    }
    let generation = match generation {
        None | Some(b"null") => 0,
        Some(value) => std::str::from_utf8(value)
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or(PROJECTION_COMPAT)?,
    };
    let status = nullable_string(status).ok_or(PROJECTION_COMPAT)?;
    nullable_string(renewer).ok_or(PROJECTION_COMPAT)?;
    nullable_string(updated_by).ok_or(PROJECTION_COMPAT)?;
    let maps = [
        string_map(headers).ok_or(PROJECTION_COMPAT)?,
        string_map(env).ok_or(PROJECTION_COMPAT)?,
    ];
    if generation != expected {
        return Err(INVALID_GENERATION);
    }
    let updated = updated_at.unwrap_or_default();
    let size = 4 * 4 + status.len + updated.len() + maps.iter().map(map_size).sum::<usize>();
    let mut output = buffer(size).ok_or(ERR_FAILED)?;
    let mut next = output.as_mut();
    status.write(frame(&mut next, status.len));
    frame(&mut next, updated.len()).copy_from_slice(updated);
    for map in &maps {
        let entry = frame(&mut next, map_size(map));
        if let Some(pairs) = map {
            let (marker, mut next) = entry.split_at_mut(1);
            marker[0] = 1;
            for (key, value) in pairs {
                key.write(frame(&mut next, key.len));
                value.write(frame(&mut next, value.len));
            }
        }
    }
    Ok(output)
}

type StringMap<'a> = Option<Vec<(JsonString<'a>, JsonString<'a>)>>;

fn string_map(input: Option<&[u8]>) -> Option<StringMap<'_>> {
    let Some(mut map) = input.filter(|value| *value != b"null") else {
        return Some(None);
    };
    let mut entries = Vec::new();
    object(&mut map, 0, |key, value| {
        entries.push((key, nullable_string(Some(value))?));
        Some(())
    })?;
    whitespace(map).is_empty().then_some(Some(entries))
}

fn map_size(map: &StringMap<'_>) -> usize {
    map.as_ref().map_or(0, |pairs| {
        1 + pairs
            .iter()
            .map(|(key, value)| 8 + key.len + value.len)
            .sum::<usize>()
    })
}
