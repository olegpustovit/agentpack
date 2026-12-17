use super::*;
use base64::Engine as _;

const UNAVAILABLE: Error = (
    409,
    "Code-mode shell is unavailable. Restart the chat and try again.",
);
const PREFIX: &str = "script-cell-";
const LOG_LIMIT: usize = 64 << 10;

impl Chat<'_> {
    pub(super) fn exec_log(&mut self, path: &str, body: &Value) -> Api<Value> {
        if self.agent.is_none() {
            return Err(UNAVAILABLE);
        }
        let cell = field(body, "cell");
        match path {
            "/exec/script" => self.script_row(body),
            "/exec/start" => {
                controls::fields(body, &["cell", "title", "input"])?;
                let id = format!("cell-{}", token().map_err(|_| FAILED)?);
                let mut row = json!({"sessionUpdate":"tool_call","toolCallId":id,"title":field(body,"title"),"kind":"other","status":"in_progress"});
                if let Some(input) = body.get("input").filter(|v| !v.is_null()) {
                    row["rawInput"] = input.clone();
                }
                self.exec_update("tool_call", row, cell)?;
                Ok(json!({"call":id}))
            }
            "/exec/done" => {
                controls::fields(body, &["cell", "call", "result", "error"])?;
                let result = &body["result"];
                let error = field(body, "error");
                let output = if error.is_empty() {
                    field(result, "output")
                } else {
                    error
                };
                let status =
                    if !error.is_empty() || result["exit_code"].as_i64().unwrap_or_default() != 0 {
                        "failed"
                    } else {
                        "completed"
                    };
                let start = output.ceil_char_boundary(output.len().saturating_sub(LOG_LIMIT));
                self.exec_update("tool_call_update", json!({"sessionUpdate":"tool_call_update","toolCallId":field(body,"call"),"status":status,"rawOutput":&output[start..]}), cell)?;
                Ok(json!({"done":true}))
            }
            _ => Err((404, "404 page not found")),
        }
    }

    fn script_row(&mut self, body: &Value) -> Api<Value> {
        controls::fields(body, &["cell_id", "code", "result", "images"])?;
        let id = field(body, "cell_id");
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err((409, "invalid script cell ID"));
        }
        let call = format!("{PREFIX}{id}");
        if let Some(code) = body["code"].as_str() {
            let mut row = json!({"sessionUpdate":"tool_call","toolCallId":call,"title":"execute","kind":"other","status":"in_progress"});
            if code.len() <= 512 << 10 {
                row["rawInput"] = json!({"code":code});
            }
            self.exec_update("tool_call", row, "")?;
        } else {
            let result = &body["result"];
            if result["cell_id"] != id {
                return Err((409, "invalid script cell result"));
            }
            let status = if result["running"] == true {
                "in_progress"
            } else if field(result, "error").is_empty() {
                "completed"
            } else {
                "failed"
            };
            let mut row = json!({"sessionUpdate":"tool_call_update","toolCallId":call,"title":"execute","status":status,"rawOutput":result});
            let mut content = Vec::new();
            for image in body["images"].as_array().into_iter().flatten() {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(field(image, "data"))
                    .map_err(|_| BAD)?;
                let saved = blobs::save(self.log.db, &self.endpoint.dir, &bytes)?;
                content.push(json!({"type":"content","content":{"type":"image","mimeType":saved["mime"],"blob":format!("sha256:{}",field(&saved,"sha"))}}));
            }
            if !content.is_empty() {
                row["content"] = Value::Array(content);
            }
            self.exec_update("tool_call_update", row, "")?;
        }
        Ok(json!({"done":true}))
    }

    fn exec_update(&mut self, kind: &str, mut row: Value, cell: &str) -> Api<()> {
        if !cell.is_empty() {
            row["_cell"] = cell.into();
        }
        self.log.append(kind, row).map_err(|_| FAILED)
    }
}
