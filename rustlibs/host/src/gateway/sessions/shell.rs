use super::*;

pub(super) fn start(g: &mut Gateway, request: Request, call: &Call, input: Input) {
    let (info, folder_id) = match prepare(g, call, input) {
        Ok(plan) => plan,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let home = g.archive.home.to_owned();
    let trace = Arc::clone(&g.logs.hook.current.borrow());
    // Starting the shell opens state and publishes a worker endpoint before replying.
    let spawned = std::thread::Builder::new()
        .name("start-shell".into())
        .spawn(move || {
            let reply = match launch(&home, info, folder_id) {
                Ok(info) => {
                    trace.lock().unwrap().session_id =
                        info["id"].as_str().unwrap_or_default().into();
                    json_response(saved_sessions::escape_json(&info.to_string()) + "\n")
                }
                Err(failure) => {
                    trace.lock().unwrap().fail(&failure);
                    error(500, "gateway operation failed")
                }
            };
            http::respond(request, reply);
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("could not start shell worker");
    }
}

fn prepare(g: &mut Gateway, call: &Call, input: Input) -> Result<(Value, String), Failure> {
    if input.github.is_some() {
        return Err((400, "shell sessions cannot start from a GitHub repository"));
    }
    let (actor, account) = actor_json(g.db, call)?;
    let node = mesh::node_id(g.db)?;
    let mut folder_id = String::new();
    let mut worktree_of = String::new();
    let mut title = "";
    let user_home = || {
        std::env::home_dir()
            .map(|home| home.to_string_lossy().into_owned())
            .ok_or(UNAVAILABLE)
    };
    let directory = if input.parent_id.is_empty() {
        if !account.owner {
            return Err(OWNER);
        }
        if input.place == "home" {
            title = "Home";
            user_home()?
        } else {
            input.directory
        }
    } else {
        let parent = authorize_write(g.db, call, &input.parent_id).map_err(|e| {
            if e.0 == 404 {
                (404, "chat not found")
            } else {
                e
            }
        })?;
        if parent.transport != "acp" || parent.node_id != node {
            return Err((400, "choose a chat on this machine"));
        }
        match input.place.as_str() {
            "" | "chat" => {
                // shortcut: a parked chat folder must be restored by worktree support before launching its shell.
                let identity = worker::os::identity(Path::new(&parent.directory));
                if parent.folder_id.is_empty()
                    || identity.ok().as_deref() != Some(parent.folder_id.as_str())
                {
                    return Err((400, "the chat folder has changed"));
                }
                folder_id = parent.folder_id;
                worktree_of = parent.worktree_of;
                parent.directory
            }
            "main" if !parent.worktree_of.is_empty() => parent.worktree_of,
            "main" => parent.directory,
            "home" => {
                title = "Home";
                user_home()?
            }
            _ => return Err((400, "choose the chat, main or home folder")),
        }
    };
    if !Path::new(&directory).is_absolute() {
        return Err((400, "folder must be absolute"));
    }
    let mut info = serde_json::json!({
        "node_id": node,
        "reachable": true,
        "directory": paths::clean(&directory),
        "harness": "shell",
        "mode": "",
        "transport": "shell",
        "state": saved_sessions::Terminal::default(),
        "started_by": actor,
    });
    for (key, value) in [
        ("name", input.name),
        ("title", title.to_owned()),
        ("parent_id", input.parent_id),
        ("worktree_of", worktree_of),
    ] {
        if !value.is_empty() {
            info[key] = value.into();
        }
    }
    Ok((info, folder_id))
}

fn launch(home: &Path, mut info: Value, folder_id: String) -> Result<Value, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = login_shell()?;
    let mut environment: Vec<_> = std::env::vars()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    environment.push("TERM=xterm-256color".into());
    environment.push(format!("SHELL={}", program.display()));
    let mut session = info.clone();
    if !folder_id.is_empty() {
        session["folder_id"] = folder_id.into();
    }
    let id = spawn_worker(
        home,
        &exe,
        serde_json::json!({
            "transport": "shell",
            "program": program,
            "arguments": if cfg!(windows) { &[][..] } else { &["-l"][..] },
            "directory": session["directory"],
            "environment": environment,
            "rows": 24,
            "columns": 80,
            "session": session,
        }),
    )?;
    info["id"] = id.into();
    Ok(info)
}

#[cfg(unix)]
fn login_shell() -> Result<std::path::PathBuf, String> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt, path::PathBuf};
    if let Some(shell) = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) {
        let shell = PathBuf::from(shell);
        if shell.is_absolute() {
            return Ok(shell);
        }
        return shell
            .to_str()
            .and_then(worktrees::git::which)
            .ok_or_else(|| "could not locate the login shell".to_owned());
    }
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0u8; 16 << 10];
    // getpwuid_r stores the account and its shell in this caller-owned buffer.
    let status = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        )
    };
    if status == 0 && !found.is_null() {
        let shell = unsafe { (*found).pw_shell };
        if !shell.is_null() {
            let shell = unsafe { CStr::from_ptr(shell) }.to_bytes();
            if !shell.is_empty() {
                return Ok(PathBuf::from(std::ffi::OsStr::from_bytes(shell)));
            }
        }
    }
    Ok(PathBuf::from("/bin/sh"))
}

#[cfg(windows)]
fn login_shell() -> Result<std::path::PathBuf, String> {
    std::env::var_os("ComSpec")
        .map(std::path::PathBuf::from)
        .filter(|shell| shell.is_absolute())
        .or_else(|| worktrees::git::which("cmd"))
        .ok_or_else(|| "could not locate the Windows command shell".to_owned())
}
