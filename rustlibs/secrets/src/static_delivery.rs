use super::{
    buffer,
    json_cell::{fields, frame, nullable_string, object, whitespace},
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
    nullable_string(updated_at).ok_or(PROJECTION_COMPAT)?;
    let maps = [headers, env];
    let sizes = [
        map_size(headers).ok_or(PROJECTION_COMPAT)?,
        map_size(env).ok_or(PROJECTION_COMPAT)?,
    ];
    if generation != expected {
        return Err(INVALID_GENERATION);
    }
    let updated = updated_at.unwrap_or_default();
    let size = (4usize * 4)
        .checked_add(status.len)
        .and_then(|n| n.checked_add(updated.len()))
        .and_then(|n| n.checked_add(sizes[0]))
        .and_then(|n| n.checked_add(sizes[1]))
        .ok_or(ERR_FAILED)?;
    let mut output = buffer(size).ok_or(ERR_FAILED)?;
    let mut next = output.as_mut();
    status.write(frame(&mut next, status.len));
    frame(&mut next, updated.len()).copy_from_slice(updated);
    for (map, map_len) in maps.into_iter().zip(sizes) {
        write_map(map, frame(&mut next, map_len));
    }
    Ok(output)
}

fn map_size(input: Option<&[u8]>) -> Option<usize> {
    let Some(mut map) = input.filter(|value| *value != b"null") else {
        return Some(0);
    };
    let mut size = 1usize;
    object(&mut map, 0, |key, value| {
        let value = nullable_string(Some(value))?;
        size = size
            .checked_add(8)?
            .checked_add(key.len)?
            .checked_add(value.len)?;
        Some(())
    })?;
    whitespace(map).is_empty().then_some(size)
}

fn write_map(input: Option<&[u8]>, entry: &mut [u8]) {
    let Some(mut map) = input.filter(|value| *value != b"null") else {
        return;
    };
    let (marker, mut next) = entry.split_at_mut(1);
    marker[0] = 1;
    object(&mut map, 0, |key, value| {
        let value = nullable_string(Some(value)).expect("validated string value");
        key.write(frame(&mut next, key.len));
        value.write(frame(&mut next, value.len));
        Some(())
    })
    .expect("validated string map");
}
