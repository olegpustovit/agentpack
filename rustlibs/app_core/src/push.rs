//! APNs push subscription endpoint formatting.

const ENV_PRODUCTION: &str = "production";
const ENV_DEVELOPMENT: &str = "development";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApnsEnv {
    Production,
    Development,
}

impl ApnsEnv {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Production => ENV_PRODUCTION,
            Self::Development => ENV_DEVELOPMENT,
        }
    }

    pub fn from_debug_build(debug_assertions: bool) -> Self {
        if debug_assertions {
            Self::Development
        } else {
            Self::Production
        }
    }
}

pub fn endpoint(env: ApnsEnv, token: &[u8]) -> Option<String> {
    if token.is_empty() || token.len() > 200 || !token.iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = std::str::from_utf8(token).ok()?;
    Some(format!("apns:{}:{}", env.as_str(), hex.to_ascii_lowercase()))
}

pub fn endpoint_from_device_token(env: ApnsEnv, token: &[u8]) -> Option<String> {
    if token.is_empty() || token.len() > 100 {
        return None;
    }
    let mut hex = Vec::with_capacity(token.len() * 2);
    for byte in token {
        hex.push(hex_digit(byte >> 4));
        hex.push(hex_digit(byte & 0x0f));
    }
    endpoint(env, &hex)
}

fn hex_digit(nibble: u8) -> u8 {
    let nibble = nibble & 0x0f;
    if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + (nibble - 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_formats_production_and_development() {
        let token = b"abcdEF01";
        assert_eq!(
            endpoint(ApnsEnv::Production, token).as_deref(),
            Some("apns:production:abcdef01")
        );
        assert_eq!(
            endpoint(ApnsEnv::Development, token).as_deref(),
            Some("apns:development:abcdef01")
        );
    }

    #[test]
    fn endpoint_rejects_invalid_tokens() {
        assert!(endpoint(ApnsEnv::Production, b"").is_none());
        assert!(endpoint(ApnsEnv::Production, b"gg").is_none());
    }

    #[test]
    fn env_follows_debug_flag() {
        assert_eq!(ApnsEnv::from_debug_build(true), ApnsEnv::Development);
        assert_eq!(ApnsEnv::from_debug_build(false), ApnsEnv::Production);
    }

    #[test]
    fn endpoint_from_binary_token() {
        assert_eq!(
            endpoint_from_device_token(ApnsEnv::Development, &[0xab, 0xcd, 0x01])
                .as_deref(),
            Some("apns:development:abcd01")
        );
    }
}
