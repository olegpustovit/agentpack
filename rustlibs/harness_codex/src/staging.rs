use ap_abi::{
    output::{publish, reclaim, Output},
    ApBuf, ERR_OK, ERR_UNSUPPORTED,
};

pub(super) const TAG: &[u8] = b"config\0";

pub(super) fn hook([executable, event, kind, path]: [&[u8]; 4], bytes: &mut Vec<u8>) -> bool {
    if [executable, path].into_iter().any(|path| path.is_empty() || path.len() > 4096
        || path.contains(&0) || std::str::from_utf8(path).is_err())
        || !matches!(kind, b"command" | b"http" | b"agent" | b"prompt")
    {
        return false;
    }
    bytes.extend_from_slice(b"plan\0");
    if matches!(event, b"PreToolUse" | b"PermissionRequest" | b"PostToolUse" | b"PreCompact" | b"PostCompact"
        | b"UserPromptSubmit" | b"SubagentStart" | b"SubagentStop" | b"Stop" | b"SessionStart" | b"SessionEnd")
    {
        ap_abi::output::shell_word(bytes, executable);
        bytes.extend_from_slice(b" hook-exec ");
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(b" --target codex --spec ");
        ap_abi::output::shell_word(bytes, path);
    }
    true
}
thread_local! {
    static CONFIG: Output = const { Output::new() };
}

pub(super) unsafe fn render(native_home: &[u8], out: *mut ApBuf) -> i32 {
    if native_home.len() > 4096 || std::str::from_utf8(native_home).is_err() {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = CONFIG.with(Output::take);
    buffer.extend_from_slice(TAG);
    buffer.extend_from_slice(b"cli_auth_credentials_store = 'file'\nmcp_oauth_credentials_store = 'file'\nsqlite_home = ");
    super::agents::quoted(&mut buffer, native_home);
    buffer.push(b'\n');
    unsafe { out.write(publish(buffer)) };
    ERR_OK
}

pub(super) unsafe fn free(buf: ApBuf) {
    let mut bytes = unsafe { reclaim(buf) };
    bytes.fill(0);
    let _ = CONFIG.try_with(|slot| slot.recycle(bytes));
}

pub(super) unsafe fn local_mcp(input: &[ApBuf], out: *mut ApBuf) -> i32 {
    let [name, command, cwd, has_cwd, disabled, argc, values @ ..] = input else {
        return ERR_UNSUPPORTED;
    };
    let [name, command, cwd, has_cwd, disabled, argc] =
        [name, command, cwd, has_cwd, disabled, argc]
            .map(|field| unsafe { super::input_bytes(field) });
    let Some((args, env)) = std::str::from_utf8(argc)
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .and_then(|count| values.split_at_checked(count))
    else {
        return ERR_UNSUPPORTED;
    };
    let limit = 1 << 20;
    if name.is_empty()
        || command.is_empty()
        || !matches!(has_cwd, b"true" | b"false")
        || !matches!(disabled, b"true" | b"false")
        || env.len() % 2 != 0
        || input
            .iter()
            .try_fold(128usize, |len, field| {
                len.checked_add(field.len.checked_mul(6)?)?.checked_add(8)
            })
            .is_none_or(|len| len > limit)
        || input
            .iter()
            .any(|field| std::str::from_utf8(unsafe { super::input_bytes(field) }).is_err())
    {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = CONFIG.with(Output::take);
    buffer.extend_from_slice(TAG);
    buffer.extend_from_slice(b"[mcp_servers.");
    buffer.extend_from_slice(name);
    buffer.extend_from_slice(b"]\n");
    if let Some((first, rest)) = args.split_first() {
        buffer.extend_from_slice(b"args = [");
        super::agents::quoted(&mut buffer, unsafe { super::input_bytes(first) });
        for arg in rest {
            buffer.extend_from_slice(b", ");
            super::agents::quoted(&mut buffer, unsafe { super::input_bytes(arg) });
        }
        buffer.extend_from_slice(b"]\n");
    }
    buffer.extend_from_slice(b"command = ");
    super::agents::quoted(&mut buffer, command);
    buffer.push(b'\n');
    if has_cwd == b"true" {
        buffer.extend_from_slice(b"cwd = ");
        super::agents::quoted(&mut buffer, cwd);
        buffer.push(b'\n');
    }
    if disabled == b"true" {
        buffer.extend_from_slice(b"enabled = false\n");
    }
    if !env.is_empty() {
        buffer.extend_from_slice(b"\n[mcp_servers.");
        buffer.extend_from_slice(name);
        buffer.extend_from_slice(b".env]\n");
        for pair in env.chunks_exact(2) {
            buffer.extend_from_slice(unsafe { super::input_bytes(&pair[0]) });
            buffer.extend_from_slice(b" = ");
            super::agents::quoted(&mut buffer, unsafe { super::input_bytes(&pair[1]) });
            buffer.push(b'\n');
        }
    }
    unsafe { out.write(publish(buffer)) };
    ERR_OK
}

pub(super) unsafe fn remote_mcp(input: &[ApBuf], out: *mut ApBuf) -> i32 {
    let [name, url, disabled, client, port, count, values @ ..] = input else {
        return ERR_UNSUPPORTED;
    };
    let [name, url, disabled, client, port, count] =
        [name, url, disabled, client, port, count].map(|field| unsafe { super::input_bytes(field) });
    let Some((scopes, headers)) = std::str::from_utf8(count).ok()
        .and_then(|value| value.parse::<usize>().ok())
        .and_then(|count| values.split_at_checked(count))
    else {
        return ERR_UNSUPPORTED;
    };
    if name.is_empty()
        || url.is_empty()
        || !matches!(disabled, b"true" | b"false")
        || headers.len() % 2 != 0
        || input.iter().try_fold(192usize, |len, field| len.checked_add(field.len.checked_mul(6)?)?.checked_add(8))
            .is_none_or(|len| len > (1 << 20))
        || input.iter().any(|field| {
            let field = unsafe { super::input_bytes(field) };
            field.contains(&0) || std::str::from_utf8(field).is_err()
        })
    {
        return ERR_UNSUPPORTED;
    }
    let mut buffer = CONFIG.with(Output::take);
    buffer.extend_from_slice(TAG);
    buffer.extend_from_slice(b"[mcp_servers.");
    buffer.extend_from_slice(name);
    buffer.extend_from_slice(b"]\n");
    if disabled == b"true" {
        buffer.extend_from_slice(b"enabled = false\n");
    }
    if let Some((first, rest)) = scopes.split_first() {
        buffer.extend_from_slice(b"scopes = [");
        super::agents::quoted(&mut buffer, unsafe { super::input_bytes(first) });
        for scope in rest {
            buffer.extend_from_slice(b", ");
            super::agents::quoted(&mut buffer, unsafe { super::input_bytes(scope) });
        }
        buffer.extend_from_slice(b"]\n");
    }
    buffer.extend_from_slice(b"url = ");
    super::agents::quoted(&mut buffer, url);
    buffer.push(b'\n');
    if !headers.is_empty() {
        buffer.extend_from_slice(b"\n[mcp_servers.");
        buffer.extend_from_slice(name);
        buffer.extend_from_slice(b".http_headers]\n");
        for pair in headers.chunks_exact(2) {
            buffer.extend_from_slice(unsafe { super::input_bytes(&pair[0]) });
            buffer.extend_from_slice(b" = ");
            super::agents::quoted(&mut buffer, unsafe { super::input_bytes(&pair[1]) });
            buffer.push(b'\n');
        }
    }
    if !client.is_empty() || !port.is_empty() {
        buffer.extend_from_slice(b"\n[mcp_servers.");
        buffer.extend_from_slice(name);
        buffer.extend_from_slice(b".oauth]\n");
        if !port.is_empty() {
            buffer.extend_from_slice(b"callback_port = ");
            buffer.extend_from_slice(port);
            buffer.push(b'\n');
        }
        if !client.is_empty() {
            buffer.extend_from_slice(b"client_id = ");
            super::agents::quoted(&mut buffer, client);
            buffer.push(b'\n');
        }
    }
    if buffer.len() > (1 << 20) {
        CONFIG.with(|slot| slot.recycle(buffer));
        return ERR_UNSUPPORTED;
    }
    unsafe { out.write(publish(buffer)) };
    ERR_OK
}
