// Images an MCP caller attaches to a message: a file, a blob of the sending chat, or base64
// (message_images.go).
use super::*;
use base64::Engine;

const MAX_IMAGES: usize = 8;
const MAX_BYTES: usize = 8 << 20;
const TOO_LARGE: &str = "message images exceed 8 MiB total";

pub(in crate::gateway) struct Image {
    name: String,
    data: Vec<u8>,
}

// The images as an agentMessage carries them; empty when there are none.
pub(in crate::gateway) fn json(images: &[Image]) -> Value {
    images
        .iter()
        .map(|image| {
            let mut out =
                json!({"data": base64::engine::general_purpose::STANDARD.encode(&image.data)});
            if !image.name.is_empty() {
                out["name"] = image.name.as_str().into();
            }
            out
        })
        .collect::<Vec<_>>()
        .into()
}

pub(in crate::gateway) fn read(ctx: &Ctx, inputs: &[Value]) -> Result<Vec<Image>, String> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    if inputs.len() > MAX_IMAGES {
        return Err("a message holds at most 8 images".into());
    }
    let chat = if ctx.actor.chat.is_empty() {
        None
    } else {
        Some(tools::stored(ctx, &ctx.actor.chat)?.ok_or("session not found")?)
    };
    let home = ctx.gateway(|g| g.archive.home.to_path_buf())?;
    let mut remaining = MAX_BYTES;
    let mut images = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        let field = |key: &str| input[key].as_str().unwrap_or_default();
        if !field("path").is_empty() && chat.is_none() && !ctx.actor.local_paths {
            return Err("remote MCP clients must attach images as base64 or data URLs".into());
        }
        let image = image(&home, chat.as_ref(), input, remaining)
            .map_err(|e| format!("image {}: {e}", index + 1))?;
        remaining -= image.data.len();
        images.push(image);
    }
    Ok(images)
}

fn image(
    home: &std::path::Path,
    chat: Option<&Value>,
    input: &Value,
    remaining: usize,
) -> Result<Image, String> {
    let field = |key: &str| input[key].as_str().unwrap_or_default();
    let mut name = field("name").to_owned();
    if name.len() > 255 {
        return Err("image name exceeds 255 bytes".into());
    }
    let (path, blob, data) = (field("path"), field("blob"), field("data"));
    let mut declared = "";
    let bytes = match (!path.is_empty(), !blob.is_empty(), !data.is_empty()) {
        (true, false, false) => {
            let mut file = std::path::PathBuf::from(path);
            if !file.is_absolute() {
                let directory = chat
                    .and_then(|c| c["directory"].as_str())
                    .filter(|d| !d.is_empty())
                    .ok_or("image path must be absolute outside a sending chat")?;
                file = std::path::Path::new(directory).join(path);
            }
            // Refuse devices and pipes before opening a file supplied by the caller.
            let regular = std::fs::metadata(&file)
                .ok()
                .filter(|m| m.is_file())
                .ok_or("image path must name a readable regular file")?;
            if regular.len() > remaining as u64 {
                return Err(TOO_LARGE.into());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(&file)
                .map_err(|_| "could not open image file")?
                .take(remaining as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| "could not read image file")?;
            if name.is_empty() {
                name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
            }
            bytes
        }
        (false, true, false) => {
            let chat = chat.ok_or("image blob must come from the sending chat")?;
            let sha =
                worker::conversation::blobs::sha(blob.strip_prefix("sha256:").unwrap_or(blob))
                    .ok_or("invalid image blob SHA-256")?;
            let dir = home
                .join("network/sessions")
                .join(chat["id"].as_str().unwrap_or_default());
            worker::conversation::blobs::load(&dir, &sha)
                .map_err(|_| "image blob is unavailable in the sending chat")?
        }
        (false, false, true) => {
            let mut encoded = data;
            if let Some(header) = data.strip_prefix("data:") {
                let (mime, rest) = header
                    .split_once(',')
                    .ok_or("invalid base64 image data URL")?;
                declared = mime
                    .strip_suffix(";base64")
                    .filter(|m| !m.is_empty())
                    .ok_or("invalid base64 image data URL")?;
                encoded = rest;
            }
            if encoded.len() > remaining.div_ceil(3) * 4 {
                return Err(TOO_LARGE.into());
            }
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| "invalid base64 image data")?
        }
        _ => return Err("give exactly one of path, data or blob".into()),
    };
    if bytes.len() > remaining {
        return Err(TOO_LARGE.into());
    }
    let mime = worker::conversation::blobs::mime(&bytes);
    if !mime.starts_with("image/") || !declared.is_empty() && declared != mime {
        return Err("image data must match PNG, JPEG, GIF or WebP".into());
    }
    Ok(Image {
        name: sanitize(&name),
        data: bytes,
    })
}

// network.SanitizePromptImageName.
fn sanitize(name: &str) -> String {
    let name = name.replace('\\', "/");
    let base = name
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let base = if name.is_empty() {
        "."
    } else if base.is_empty() {
        "/"
    } else {
        base
    };
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if matches!(clean, "" | "." | ".." | "/") {
        "attachment".into()
    } else {
        clean.into()
    }
}

// uploadPromptImages sends the bytes to the chosen machine's ordinary session blob route.
pub(in crate::gateway) fn upload(
    ctx: &Ctx,
    node: &str,
    id: &str,
    images: &[Image],
) -> Result<Vec<Value>, String> {
    let path = tools::on_node(
        &format!("/api/sessions/{}/conversation/blobs", tools::segment(id)),
        node,
    );
    let mut refs = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let stored = ctx
            .api(Method::Post, &path, image.data.clone())
            .map_err(|e| format!("upload image {}: {}", index + 1, e.1))?;
        let stored: Value = serde_json::from_slice(&stored)
            .map_err(|e| format!("upload image {}: unexpected gateway answer: {e}", index + 1))?;
        let mut reference = json!({"sha": stored["sha"]});
        if !image.name.is_empty() {
            reference["name"] = image.name.as_str().into();
        }
        refs.push(reference);
    }
    Ok(refs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_like_go() {
        for (name, want) in [
            ("a/b.png", "b.png"),
            ("c:\\x\\y.png", "y.png"),
            ("", "attachment"),
            ("..", "attachment"),
            ("/", "attachment"),
            (" z.png ", "z.png"),
            ("dir/", "dir"),
        ] {
            assert_eq!(sanitize(name), want, "{name}");
        }
    }
}
