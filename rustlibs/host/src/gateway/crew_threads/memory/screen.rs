use super::*;
use crate::gateway::credentials::secrets::SecretsCodec;
use base64::{
    alphabet,
    engine::{
        general_purpose::{GeneralPurpose, GeneralPurposeConfig},
        DecodePaddingMode,
    },
    Engine,
};
use std::cell::RefCell;
use zeroize::Zeroizing;

thread_local! {
    pub(super) static CODEC: RefCell<Option<SecretsCodec>> = const { RefCell::new(None) };
}

// The caller holds the same transaction used for the protected write.
pub(in crate::gateway) fn screen_text(
    db: &mut Handle,
    account: &str,
    values: &[&str],
) -> Result<(), Failure> {
    CODEC.with_borrow_mut(|codec| {
        if codec.is_none() {
            *codec = Some(SecretsCodec::load_pinned().map_err(|_| UNAVAILABLE_MEMORY)?);
        }
        let codec = codec.as_mut().unwrap();
        for value in values.iter().copied().filter(|s| !s.is_empty()) {
            if codec.screen_credential_text(value).map_err(|_| UNAVAILABLE_MEMORY)? { return Err(CREDENTIAL); }
        }
        let mut matched = false;
        let result = bound_rows(db, DB_PREPARE, br#"
            WITH owner AS (SELECT email FROM users WHERE incarnation=?)
            SELECT 'value',atom FROM mcp_credentials, json_tree(state) WHERE account IN owner AND type='text'
              AND (path IN ('$.env','$.headers') OR (path='$.token' AND key IN ('access_token','refresh_token')))
            UNION ALL SELECT 'value',coalesce(json_extract(client,'$.client_secret'),'') FROM mcp_credentials WHERE account IN owner AND client<>''
            UNION ALL SELECT 'value',atom FROM git_identities, json_tree(secret) WHERE account IN owner AND path='$' AND key IN ('ssh_private','gh_token') AND type='text'
            UNION ALL SELECT 'signin',value FROM agent_credentials
            "#, &[&text_param(account)], 2, |row| {
                let kind = db_string(row)?;
                let stored = Zeroizing::new(db_string(row)?);
                let mut contains = |literal: &str| {
                    let literal = go_trim(literal);
                    if literal.is_empty() { return Ok(false); }
                    for value in values {
                        if literal.len() <= value.len() && codec.mcp_vault_screen(value.as_bytes(), &[literal.as_bytes()])? { return Ok(true); }
                    }
                    Ok(false)
                };
                matched = match kind.as_str() {
                    "signin" => signin(&stored, &mut contains)?,
                    _ => contains(&stored)? || match stored.split_once(' ') {
                        Some((scheme, token)) if scheme.eq_ignore_ascii_case("Bearer") || scheme.replace('ſ', "s").eq_ignore_ascii_case("Basic") => contains(token)?,
                        _ => false,
                    },
                };
                if matched { return Err("credential matched".into()); }
                Ok(())
            });
        if matched { return Err(CREDENTIAL); }
        result.map_err(|_| UNAVAILABLE_MEMORY)
    })
}

fn signin(
    stored: &str,
    contains: &mut impl FnMut(&str) -> Result<bool, String>,
) -> Result<bool, String> {
    const B64: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
    );
    #[derive(Deserialize)]
    struct Envelope {
        data: Option<String>,
    }
    let invalid = || "invalid sign-in cell".to_owned();
    let envelope: Option<Envelope> = serde_json::from_value(fold_keys(
        serde_json::from_str(stored).map_err(|_| invalid())?,
    ))
    .map_err(|_| invalid())?;
    let data = Zeroizing::new(envelope.and_then(|e| e.data).unwrap_or_default());
    let clean = Zeroizing::new(data.replace(['\n', '\r'], ""));
    let decoded = Zeroizing::new(B64.decode(clean.as_bytes()).map_err(|_| invalid())?);
    if decoded.is_empty() {
        return Ok(false);
    }
    if contains(stored)? {
        return Ok(true);
    }
    if let Ok(text) = std::str::from_utf8(&decoded) {
        if contains(text)? {
            return Ok(true);
        }
    }
    match serde_json::from_slice::<Value>(&decoded) {
        Ok(data) => signin_fields(data, true, contains),
        Err(_) => Ok(false), // Raw UTF-8 data was checked above.
    }
}

fn signin_fields(
    data: Value,
    secret: bool,
    contains: &mut impl FnMut(&str) -> Result<bool, String>,
) -> Result<bool, String> {
    match data {
        Value::String(s) => {
            return if secret {
                contains(&Zeroizing::new(s))
            } else {
                Ok(false)
            }
        }
        Value::Array(values) => {
            for field in values {
                if signin_fields(field, secret, contains)? {
                    return Ok(true);
                }
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                let key: String = key
                    .chars()
                    .filter(|&c| c != '_')
                    .map(|c| {
                        if c == 'İ' {
                            'i'
                        } else {
                            c.to_lowercase().next().unwrap_or(c)
                        }
                    })
                    .collect();
                let secret = matches!(
                    key.as_str(),
                    "access"
                        | "refresh"
                        | "key"
                        | "apikey"
                        | "token"
                        | "accesstoken"
                        | "refreshtoken"
                        | "idtoken"
                        | "clientsecret"
                        | "password"
                );
                if signin_fields(field, secret, contains)? {
                    return Ok(true);
                }
            }
        }
        _ => {}
    }
    Ok(false)
}
