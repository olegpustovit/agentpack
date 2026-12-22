//! APNs registration and test intents for the native app.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Production,
    Development,
}

impl Environment {
    pub fn from_entitlement(value: &str) -> Option<Self> {
        match value {
            "production" => Some(Self::Production),
            "development" => Some(Self::Development),
            _ => None,
        }
    }
}

pub fn endpoint(environment: Environment, token: &[u8]) -> Option<Box<str>> {
    use std::fmt::Write as _;

    if !(32..=100).contains(&token.len()) {
        return None;
    }
    let mut endpoint = String::with_capacity(17 + token.len() * 2);
    endpoint.push_str(match environment {
        Environment::Production => "apns:production:",
        Environment::Development => "apns:development:",
    });
    for byte in token {
        write!(endpoint, "{byte:02x}").ok()?;
    }
    Some(endpoint.into_boxed_str())
}

pub fn enqueue(
    queue: &mut crate::intents::Queue,
    client: &crate::client::Client,
    account: &str,
    kind: crate::intents::Kind,
    endpoint: &str,
) -> std::io::Result<crate::intents::Id> {
    let body = match &kind {
        crate::intents::Kind::SetPushEvents { preferences: [needs_you, finished] } => {
            serde_json::json!({"endpoint":endpoint,"needs_you":needs_you,"finished":finished})
        }
        _ => serde_json::json!({"endpoint":endpoint}),
    }.to_string();
    queue.enqueue(client.gateway.origin(), account, None, kind, &body)
}

#[cfg(test)]
#[test]
fn endpoint_matches_the_gateway_token_policy() {
    let token = [0xab; 32];
    let production = endpoint(Environment::Production, &token).unwrap();
    assert_eq!(&*production, format!("apns:production:{}", "ab".repeat(32)));
    assert!(endpoint(Environment::Development, &token)
        .unwrap()
        .starts_with("apns:development:"));
    assert!(endpoint(Environment::Production, &[0; 31]).is_none());
    assert!(endpoint(Environment::Production, &[0; 101]).is_none());
    assert!(Environment::from_entitlement("simulator").is_none());
}
