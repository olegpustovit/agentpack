use super::{digest, json, Error, Value};

pub(super) fn append_grok_lsp(plan: &mut Vec<Value>, contents: &str, mcp: Option<&[u8]>) -> Result<(), Error> {
    let native;
    let bytes = if let Some(bytes) = mcp {
        bytes
    } else {
        let path = crate::launch::user_home()?.join(".grok/config.toml");
        native = crate::launch::files::read_regular(&path)?;
        native.as_deref().unwrap_or_default()
    };
    let mut seed = if !bytes.is_empty() {
        let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
        toml_edit::de::from_str(text).map_err(|_| super::super::rejected("invalid TOML settings seed"))?
    } else {
        json!({})
    };
    let features = seed
        .as_object_mut()
        .expect("TOML seed is an object")
        .entry("features")
        .or_insert_with(|| json!({}));
    let tools = features
        .as_object_mut()
        .ok_or_else(|| {
            super::super::rejected("plan LSP grok: features must be a TOML table")
        })?
        .entry("lsp_tools")
        .or_insert(Value::Bool(true));
    if *tools == Value::Bool(false) {
        lsp_warning(plan, "grok", "Grok user config already disables LSP tools");
    }
    let data = grok_toml(&seed)?;
    lsp_file(plan, "grok", "lsp.json", "lsp", contents.as_bytes());
    lsp_file(plan, "grok", "config.toml", "features", data.as_bytes());
    Ok(())
}

fn grok_toml(seed: &Value) -> Result<String, Error> {
    use toml_edit::visit_mut::{self, VisitMut};
    #[derive(Default)]
    struct GoStyle {
        entered_root: bool,
        separate_header: bool,
    }
    impl VisitMut for GoStyle {
        fn visit_table_mut(&mut self, table: &mut toml_edit::Table) {
            if self.entered_root {
                table.set_implicit(false);
                table.decor_mut().set_prefix(if self.separate_header { "\n" } else { "" });
            }
            self.entered_root = true;
            self.separate_header = !table.get_values().is_empty();
            visit_mut::visit_table_mut(self, table);
        }


        fn visit_value_mut(&mut self, value: &mut toml_edit::Value) {
            if let Some(text) = value
                .as_str()
                .filter(|text| !text.contains('\'') && !text.chars().any(char::is_control))
            {
                // Go's TOML encoder uses literal strings when they need no escapes.
                let mut literal = format!("'{text}'")
                    .parse::<toml_edit::Value>()
                    .expect("TOML literal string");
                *literal.decor_mut() = value.decor().clone();
                *value = literal;
            } else {
                visit_mut::visit_value_mut(self, value);
            }
        }
    }
    let error = || super::super::rejected("encode Grok LSP configuration");
    let data = toml_edit::ser::to_string_pretty(seed).map_err(|_| error())?;
    let mut document = data
        .parse::<toml_edit::DocumentMut>()
        .map_err(|_| error())?;
    GoStyle::default().visit_document_mut(&mut document);
    Ok(document.to_string())
}

fn lsp_warning(plan: &mut Vec<Value>, target: &str, reason: &str) {
    plan.push(
        json!({"id":format!("lsp-warning:{target}:0"),"kind":"lsp_omission","name":target,
        "winner":"omitted","omitted":true,"reason":reason,"evidence":"generated"}),
    );
}

fn lsp_file(plan: &mut Vec<Value>, target: &str, path: &str, scope: &str, data: &[u8]) {
    plan.push(
        json!({"id":format!("lsp-file:{target}:{path}"),"kind":"lsp_file","name":path,
        "output_path":path,"winner":"merged","evidence":"generated",
        "properties":{"target":target,"scope":scope,"rendered_digest":digest(data)}}),
    );
}
