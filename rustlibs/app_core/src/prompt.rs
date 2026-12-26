use serde_json::{json, Value};

#[derive(Debug, PartialEq, Eq)]
pub struct Attachment<'a> {
    pub sha: &'a str,
    pub name: Option<&'a str>,
    pub mime: &'a str,
    pub width: u64,
    pub height: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResourceLink<'a> {
    pub sha: &'a str,
    pub name: &'a str,
}

pub fn request(
    text: &str,
    attachments: &[Attachment<'_>],
    image_supported: Option<bool>,
    resource_link: Option<&ResourceLink<'_>>,
) -> (&'static str, Value) {
    if let Some(link) = resource_link {
        return (
            "prompt",
            json!({"text": text, "resource_link": {"sha": link.sha, "name": link.name}}),
        );
    }
    let body = match attachments {
        [] => json!({"text": text}),
        [file] if image_supported.is_some() && preview_image(file.mime) => {
            if image_supported == Some(true) {
                json!({"text": text, "image": {"sha": file.sha, "mime": file.mime, "width": file.width, "height": file.height}})
            } else {
                json!({"text": text, "resource_link": {"sha": file.sha, "name": file.name.unwrap_or_default()}})
            }
        }
        files => {
            let images = files.iter().map(|file| json!({
                "sha": file.sha, "name": file.name.unwrap_or_default(), "width": file.width, "height": file.height,
            })).collect::<Vec<_>>();
            return ("prompt/images", json!({"text": text, "images": images}));
        }
    };
    ("prompt", body)
}

fn preview_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

#[derive(Debug, PartialEq, Eq)]
pub struct RetryInput<'a> {
    pub text: &'a str,
    pub attachments: Vec<Attachment<'a>>,
    pub resource_link: Option<ResourceLink<'a>>,
}

pub fn retry_input(prompt: &Value, image_supported: bool) -> Option<RetryInput<'_>> {
    let text = prompt["text"]["text"]
        .as_str()
        .or(prompt["text"].as_str())
        .unwrap_or_default();
    let mut input = RetryInput {
        text,
        attachments: Vec::new(),
        resource_link: None,
    };
    if let Some(images) = prompt["images"]
        .as_array()
        .filter(|images| !images.is_empty())
    {
        input.attachments = images
            .iter()
            .map(|image| {
                let attachment = recorded_attachment(image)?;
                attachment.name?;
                Some(attachment)
            })
            .collect::<Option<_>>()?;
    } else if let Some(sha) = recorded_sha(&prompt["resource_link"]) {
        input.resource_link = Some(ResourceLink {
            sha,
            name: recorded_name(&prompt["resource_link"])?,
        });
    } else if let Some(image) = recorded_attachment(&prompt["image"]) {
        if !image_supported {
            return None;
        }
        input.attachments.push(image);
    } else if text.trim().is_empty() {
        return None;
    }
    Some(input)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct RecordedFiles {
    body: Box<str>,
    many: bool,
    pub requires_image: bool,
    pub names: Vec<Box<str>>,
}

impl RecordedFiles {
    pub(crate) fn heap_bytes(&self) -> usize {
        size_of::<Self>() + self.body.len() + self.names.capacity() * size_of::<Box<str>>()
            + self.names.iter().map(|name| name.len()).sum::<usize>()
    }

    pub(crate) fn from_prompt(payload: &Value) -> Option<Self> {
        let input = retry_input(payload, true)?;
        if input.attachments.is_empty() && input.resource_link.is_none() { return None; }
        let legacy_image = input.resource_link.is_none() && payload["images"].as_array().is_none_or(Vec::is_empty);
        let (endpoint, body) = request("", &input.attachments, legacy_image.then_some(true), input.resource_link.as_ref());
        let names = input.attachments.iter().filter_map(|file| file.name).chain(input.resource_link.iter().map(|link| link.name))
            .map(Box::from).collect();
        Some(Self { body: body.to_string().into(), many: endpoint == "prompt/images", requires_image: legacy_image, names })
    }

    pub(crate) fn prepare(&self, session: Box<str>, text: &str) -> Result<(crate::intents::Kind, Value), crate::client::ErrorKind> {
        use crate::intents::Kind;
        let mut body: Value = serde_json::from_slice(self.body.as_bytes()).map_err(|_| crate::client::ErrorKind::InvalidResponse)?;
        let fields = body.as_object_mut().ok_or(crate::client::ErrorKind::InvalidResponse)?;
        fields.insert("text".into(), json!(text));
        Ok((if self.many { Kind::PromptImages { session } } else { Kind::Prompt { session } }, body))
    }
}

fn recorded_sha(value: &Value) -> Option<&str> {
    let blob = value["blob"].as_str()?;
    let sha = if blob
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sha256:"))
    {
        &blob[7..]
    } else {
        blob
    };
    (!sha.is_empty()).then_some(sha)
}

fn recorded_name(value: &Value) -> Option<&str> {
    value["name"].as_str().filter(|name| !name.is_empty())
}

fn recorded_attachment(value: &Value) -> Option<Attachment<'_>> {
    Some(Attachment {
        sha: recorded_sha(value)?,
        name: recorded_name(value),
        mime: value["mime"].as_str().unwrap_or("image/png"),
        width: value["width"].as_u64().unwrap_or_default(),
        height: value["height"].as_u64().unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_only_pdf_uses_named_route() {
        let file = Attachment {
            sha: "report",
            name: Some("report.pdf"),
            mime: "application/pdf",
            width: 0,
            height: 0,
        };
        assert_eq!(
            request("", &[file], Some(true), None),
            (
                "prompt/images",
                json!({
                    "text": "", "images": [{"sha": "report", "name": "report.pdf", "width": 0, "height": 0}]
                })
            )
        );
    }

    #[test]
    fn multi_image_request_preserves_names_and_dimensions() {
        let files = [
            Attachment {
                sha: "one",
                name: Some("one.png"),
                mime: "image/png",
                width: 10,
                height: 20,
            },
            Attachment {
                sha: "two",
                name: Some("two.webp"),
                mime: "image/webp",
                width: 30,
                height: 40,
            },
        ];
        let (route, body) = request("Review these", &files, Some(false), None);
        assert_eq!(route, "prompt/images");
        assert_eq!(
            body,
            json!({"text": "Review these", "images": [
                {"sha": "one", "name": "one.png", "width": 10, "height": 20},
                {"sha": "two", "name": "two.webp", "width": 30, "height": 40}
            ]})
        );
    }

    #[test]
    fn recorded_inline_image_requires_agent_support() {
        let blob = "a".repeat(64);
        let prompt = json!({"image": {"blob": format!("sha256:{blob}"), "mime": "image/webp", "width": 40, "height": 30}});
        assert_eq!(retry_input(&prompt, false), None);
        let retry = retry_input(&prompt, true).unwrap();
        assert_eq!(
            retry,
            RetryInput {
                text: "",
                attachments: vec![Attachment {
                    sha: &blob,
                    name: None,
                    mime: "image/webp",
                    width: 40,
                    height: 30
                }],
                resource_link: None,
            }
        );
        assert_eq!(
            request(retry.text, &retry.attachments, Some(true), None),
            (
                "prompt",
                json!({
                    "text": "", "image": {"sha": blob, "mime": "image/webp", "width": 40, "height": 30},
                })
            )
        );
        assert_eq!(
            request("", &retry.attachments, None, None).0,
            "prompt/images"
        );
        assert_eq!(
            request("", &retry.attachments, Some(false), None).1["resource_link"],
            json!({"sha": blob, "name": ""})
        );
    }

    #[test]
    fn recorded_multi_image_retry_keeps_every_blob_and_name() {
        let prompt = json!({"text": {"text": "Review these"}, "images": [
            {"blob": "sha256:one", "name": "one.png", "width": 10, "height": 20, "kind": "image"},
            {"blob": "SHA256:two", "name": "two.webp", "width": 30, "height": 40, "kind": "resource_link"}
        ]});
        assert_eq!(
            retry_input(&prompt, false).unwrap(),
            RetryInput {
                text: "Review these",
                attachments: vec![
                    Attachment {
                        sha: "one",
                        name: Some("one.png"),
                        mime: "image/png",
                        width: 10,
                        height: 20
                    },
                    Attachment {
                        sha: "two",
                        name: Some("two.webp"),
                        mime: "image/png",
                        width: 30,
                        height: 40
                    },
                ],
                resource_link: None,
            }
        );
        for malformed in [json!({"name": "one.png"}), json!({"blob": "sha256:one"})] {
            assert_eq!(
                retry_input(&json!({"text": "Review", "images": [malformed]}), true),
                None
            );
        }
    }

    #[test]
    fn recorded_file_link_retry_keeps_stored_name() {
        let prompt = json!({"resource_link": {"blob": "sha256:beef", "name": "screen.png"}});
        let retry = retry_input(&prompt, false).unwrap();
        assert_eq!(
            retry,
            RetryInput {
                text: "",
                attachments: Vec::new(),
                resource_link: Some(ResourceLink {
                    sha: "beef",
                    name: "screen.png"
                }),
            }
        );
        assert_eq!(
            request(
                retry.text,
                &retry.attachments,
                Some(true),
                retry.resource_link.as_ref()
            ),
            (
                "prompt",
                json!({
                    "text": "", "resource_link": {"sha": "beef", "name": "screen.png"},
                })
            )
        );
        assert_eq!(
            retry_input(&json!({"resource_link": {"blob": "sha256:beef"}}), false),
            None
        );
        assert_eq!(retry_input(&json!({"text": "   "}), false), None);
        assert_eq!(
            request("Only text", &[], None, None),
            ("prompt", json!({"text": "Only text"}))
        );
    }
}

#[test]
fn recorded_prompt_retry_keeps_gateway_blob_identity_and_file_kind() {
    use crate::intents::Kind;
    let sha = "b".repeat(64);
    let files = RecordedFiles::from_prompt(&json!({"images": [
        {"blob": format!("sha256:{sha}"), "name": "fixture.png", "mime": "image/png", "width": 320, "height": 200}
    ]})).unwrap();
    assert!(!files.requires_image);
    let (kind, body) = files.prepare("chat".into(), "same question").unwrap();
    assert!(matches!(kind, Kind::PromptImages { session } if session.as_ref() == "chat"));
    assert_eq!(body, json!({"text": "same question", "images": [{"sha": sha, "name": "fixture.png", "width": 320, "height": 200}]}));
    let resource = RecordedFiles::from_prompt(&json!({"resource_link": {"blob": format!("sha256:{sha}"), "name": "report.txt"}})).unwrap();
    let (kind, body) = resource.prepare("chat".into(), "same question").unwrap();
    assert!(matches!(kind, Kind::Prompt { .. }));
    assert_eq!(body["resource_link"]["sha"], sha);
    let legacy = RecordedFiles::from_prompt(&json!({"image": {"blob": format!("sha256:{sha}"), "mime": "image/png"}})).unwrap();
    assert!(legacy.requires_image);
    assert_eq!(legacy.prepare("chat".into(), "same question").unwrap().1["image"]["sha"], sha);
}
