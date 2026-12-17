// Fields are separated by a NUL so the host can write the two files verbatim.
macro_rules! companions {
    ($settings:literal) => {
        concat!(r#"{"name":"agentpack-bundle","version":"1.0.0","description":"Merged pack.lock plugins/skills; optional user settings.json and .claude.json"}"#, "\0", $settings).as_bytes()
    };
}

pub(super) fn empty_companions(keep_attribution: &[u8]) -> Option<&'static [u8]> {
    match keep_attribution {
        b"true" => Some(companions!("{\n  \"enabledMcpjsonServers\": []\n}")),
        b"false" => Some(companions!("{\n  \"attribution\": {\n    \"commit\": \"\",\n    \"pr\": \"\"\n  },\n  \"enabledMcpjsonServers\": [],\n  \"includeCoAuthoredBy\": false\n}")),
        _ => None,
    }
}
