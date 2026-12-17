use super::{
    buffer,
    json_cell::{fields, frame, nullable_string, object, JsonString},
    PROJECTION_COMPAT,
};
use ap_abi::ERR_FAILED;

pub(super) const INVALID_PAYLOAD: i32 = 4;

pub(super) fn project(body: &[u8], expected: i64) -> Result<Box<[u8]>, i32> {
    std::str::from_utf8(body).map_err(|_| PROJECTION_COMPAT)?;
    let [state] = fields(body, [b"state"]).ok_or(PROJECTION_COMPAT)?;
    let state = state.ok_or(INVALID_PAYLOAD)?;
    let [generation, status, renewer, headers, env, token] = if state == b"null" {
        [None; 6]
    } else {
        fields(
            state,
            [
                b"generation",
                b"status",
                b"renewer",
                b"headers",
                b"env",
                b"token",
            ],
        )
        .ok_or(PROJECTION_COMPAT)?
    };
    let generation = match generation {
        None | Some(b"null") => 0,
        Some(value) => std::str::from_utf8(value)
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .ok_or(INVALID_PAYLOAD)?,
    };
    if generation != expected {
        return Err(INVALID_PAYLOAD);
    }
    let status = nullable_string(status).ok_or(INVALID_PAYLOAD)?;
    let renewer = nullable_string(renewer).ok_or(INVALID_PAYLOAD)?;
    let (access, kind, issued, expiry) = match token {
        None | Some(b"null") => (None, JsonString::default(), None, None),
        Some(token) => {
            let [access, kind, issued, expiry] = fields(
                token,
                [b"access_token", b"token_type", b"issued_at", b"expiry"],
            )
            .ok_or(PROJECTION_COMPAT)?;
            (
                Some(nullable_string(access).ok_or(INVALID_PAYLOAD)?),
                nullable_string(kind).ok_or(INVALID_PAYLOAD)?,
                issued,
                expiry,
            )
        }
    };
    let headers = if access.is_some() {
        if let Some(mut map) = headers.filter(|value| *value != b"null") {
            // Go validates stored headers even when the access token replaces them.
            object(&mut map, 0, |_, value| {
                nullable_string(Some(value)).map(|_| ())
            })
            .ok_or(INVALID_PAYLOAD)?;
        }
        None
    } else {
        headers
    };
    let raw = [headers, env, issued, expiry].map(|field| field.unwrap_or_default());
    let scheme_len = if kind.len == 0 { 6 } else { kind.len };
    let authorization_len = access.map_or(0, |access| scheme_len + 1 + access.len);
    let len = 1
        + 7 * 4
        + authorization_len
        + status.len
        + renewer.len
        + raw.iter().map(|value| value.len()).sum::<usize>();
    let mut result = buffer(len).ok_or(ERR_FAILED)?;
    result[0] = u8::from(access.is_some_and(|access| access.len != 0));
    let mut next = &mut result[1..];
    let authorization = frame(&mut next, authorization_len);
    if let Some(access) = access {
        let (scheme, tail) = authorization.split_at_mut(scheme_len);
        if kind.len == 0 {
            scheme.copy_from_slice(b"Bearer");
        } else {
            kind.write(scheme);
            if scheme.eq_ignore_ascii_case(b"bearer") {
                scheme.copy_from_slice(b"Bearer");
            }
        }
        tail[0] = b' ';
        access.write(&mut tail[1..]);
    }
    for value in [status, renewer] {
        value.write(frame(&mut next, value.len));
    }
    for value in raw {
        frame(&mut next, value.len()).copy_from_slice(value);
    }
    Ok(result)
}
