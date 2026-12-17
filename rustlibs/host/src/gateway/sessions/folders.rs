// Folder routes for the New session sheet.
use super::*;
use serde::Deserialize;

// POST /api/folders creates one folder under an absolute parent.
pub(in crate::gateway) fn create(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let result = create_folder(request, call);
    if let Err((_, message)) = &result {
        g.logs.hook.fail_msg(message);
    }
    result
}

fn create_folder(request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    // session.Actor.CanStartNewFolder
    let browser = match call.caller {
        Caller::Browser => true,
        Caller::Peer { forwarded, account } => forwarded && account,
        _ => false,
    };
    if !browser {
        return Err((403, "A browser account is required to create folders."));
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        parent: String,
        #[serde(default)]
        name: String,
    }
    let input: Option<Input> = read_input(request)?;
    let Input { parent, name } = input.unwrap_or(Input {
        parent: String::new(),
        name: String::new(),
    });
    if !Path::new(&parent).is_absolute() || parent.contains('\0') {
        return Err((400, "folder path must be absolute"));
    }
    let invalid_windows = cfg!(windows)
        && (name.trim_end_matches(['.', ' ']) != name
            || name.contains(['<', '>', '"', '|', '?', '*']));
    if name.trim().is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || invalid_windows
    {
        return Err((400, "Enter a single folder name."));
    }
    let path = Path::new(&parent).join(&name);
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(&path) {
        Ok(()) => {
            let path = paths::clean(&path.to_string_lossy());
            let body = serde_json::to_string(&serde_json::json!({ "path": path }))
                .map_err(|_| UNAVAILABLE)?;
            Ok(json_response(saved_sessions::escape_json(&body) + "\n"))
        }
        Err(e) => Err(match e.kind() {
            std::io::ErrorKind::AlreadyExists => (409, "That name is already in use."),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                (404, "Parent folder not found.")
            }
            std::io::ErrorKind::PermissionDenied => (403, "Parent folder is inaccessible."),
            _ => (500, "Couldn't create the folder."),
        }),
    }
}
