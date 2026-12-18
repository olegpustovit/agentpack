//! Bridge to libap_secrets (ops 1-14). Gateway handlers never hold raw crypto or
//! projection logic; every seal, open, redaction, keychain attribute check, and
//! delivery projection executes inside the verified ap_secrets cdylib.

use crate::libraries::{self, Handle};
use ap_abi::ERR_OK;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use subtle::ConstantTimeEq;
use zeroize::{Zeroize, Zeroizing};

pub(crate) const OP_SEAL: u32 = 1;
pub(crate) const OP_OPEN: u32 = 2;
pub(crate) const OP_RECORD_PUT: u32 = 3;
pub(crate) const OP_RECORD_GET: u32 = 4;
pub(crate) const OP_KEYCHAIN_MODIFIED: u32 = 5;
pub(crate) const OP_OAUTH_AUTHORIZATION: u32 = 6;
pub(crate) const OP_GITHUB_REDACTION: u32 = 7;
pub(crate) const OP_MCP_ENVIRONMENT: u32 = 8;
pub(crate) const OP_MCP_HEADERS: u32 = 9;
pub(crate) const OP_MCP_VAULT_SCREEN: u32 = 10;
const OP_CREDENTIAL_SCREEN: u32 = 15;
pub(crate) const OP_AGENT_SIGN_IN_DECODE: u32 = 11;
pub(crate) const OP_GIT_DELIVERY: u32 = 12;
pub(crate) const OP_OAUTH_DELIVERY: u32 = 13;
pub(crate) const OP_STATIC_MCP_DELIVERY: u32 = 14;

pub(crate) const SECRET_FORMAT_VERSION: u8 = 1;
pub(crate) const SECRET_HEADER_SIZE: usize = 1 + 16;
pub(crate) const NONCE_LEN: usize = 24;
pub(crate) const TAG_LEN: usize = 16;
pub(crate) const VAULT_SEAL_FORMAT: i64 = 1;
pub(crate) const VAULT_READER_REVISION: u8 = 1;
pub(crate) const AGENT_CREDENTIAL_LIMIT: usize = 1 << 20;
const MAX_SECRET_OUTPUT: usize = 2 * 1024 * 1024;
const PROJECTION_COMPAT: i32 = 3;
const INVALID_OAUTH_PAYLOAD: i32 = 4;
const INVALID_STATIC_GENERATION: i32 = 5;

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct SecretCapability {
    pub(crate) version: u8,
    pub(crate) key_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SecretRecord<'a> {
    pub(crate) table: &'a str,
    pub(crate) account: &'a str,
    pub(crate) row: &'a str,
    pub(crate) revision: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct VaultEnvelope {
    pub(crate) seal_format: i64,
    pub(crate) seal_revision: u64,
    #[serde(with = "base64_bytes")]
    pub(crate) sealed_payload: Vec<u8>,
}

pub(crate) mod base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        s.serialize_str(&encoded)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

pub(crate) mod opt_base64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(bytes: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                s.serialize_str(&encoded)
            }
            None => s.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        let opt = Option::<String>::deserialize(d)?;
        match opt {
            None => Ok(None),
            Some(text) => base64::engine::general_purpose::STANDARD
                .decode(text.as_bytes())
                .map(Some)
                .map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GitIdentityDelivery {
    pub(crate) ssh_private: Zeroizing<String>,
    pub(crate) ssh_public: String,
    pub(crate) gh_token: Zeroizing<String>,
    pub(crate) gh_login: String,
    pub(crate) aliases: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OAuthTokenTiming {
    pub(crate) issued_at: String,
    pub(crate) expiry: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OAuthDelivery {
    pub(crate) generation: i64,
    pub(crate) status: String,
    pub(crate) renewer: String,
    pub(crate) headers: BTreeMap<String, Zeroizing<String>>,
    pub(crate) env: BTreeMap<String, Zeroizing<String>>,
    pub(crate) token: Option<OAuthTokenTiming>,
    pub(crate) access_present: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StaticMcpDelivery {
    pub(crate) generation: i64,
    pub(crate) status: String,
    pub(crate) headers: BTreeMap<String, Zeroizing<String>>,
    pub(crate) env: BTreeMap<String, Zeroizing<String>>,
    pub(crate) updated_at: String,
}

pub(crate) struct SecretsCodec {
    handle: Handle,
    caps: u64,
}

impl SecretsCodec {
    pub(crate) fn load_pinned() -> Result<Self, String> {
        let lib = libraries::load_pinned("secrets")?;
        Self::from_verified(&lib)
    }

    pub(crate) fn from_verified(lib: &libraries::VerifiedLibrary) -> Result<Self, String> {
        if lib.info.abi_major != 1 || lib.info.caps & 1 == 0 {
            return Err("incompatible libap_secrets ABI".into());
        }
        if lib.info.caps & (1 << 9) != 0 && lib.info.abi_minor < 1 {
            return Err("incompatible libap_secrets OAuth delivery ABI".into());
        }
        if lib.info.caps & (1 << 10) != 0 && lib.info.abi_minor < 2 {
            return Err("incompatible libap_secrets static MCP delivery ABI".into());
        }
        if lib.info.caps & (1 << 11) != 0 && lib.info.abi_minor < 3 {
            return Err("incompatible libap_secrets credential screening ABI".into());
        }
        let handle = lib.allocate()?;
        Ok(Self {
            handle,
            caps: lib.info.caps,
        })
    }

    pub(crate) fn seal(
        &mut self,
        record: &SecretRecord<'_>,
        key: &[u8; 32],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, String> {
        let (header, aad) = secret_context(record, key)?;
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| format!("generate nonce: {e}"))?;
        let (status, [body]) = self.handle.invoke(
            OP_RECORD_PUT,
            &[plaintext, key, &nonce, &aad],
            plaintext.len().saturating_add(NONCE_LEN + TAG_LEN + 64),
        )?;
        if status != ERR_OK || body.len() != plaintext.len() + NONCE_LEN + TAG_LEN {
            return Err("libap_secrets record operation failed".into());
        }
        let mut sealed = Vec::with_capacity(SECRET_HEADER_SIZE + body.len());
        sealed.extend_from_slice(&header);
        sealed.extend_from_slice(&body);
        Ok(sealed)
    }

    pub(crate) fn open(
        &mut self,
        record: &SecretRecord<'_>,
        key: &[u8; 32],
        envelope: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        let (body, aad) = sealed_record_input(record, key, envelope)?;
        let expected = body
            .len()
            .checked_sub(NONCE_LEN + TAG_LEN)
            .ok_or("invalid sealed secret envelope")?;
        let (status, [plaintext]) = self.handle.invoke(
            OP_RECORD_GET,
            &[body, key, &aad],
            expected.max(64),
        )?;
        if status != ERR_OK || plaintext.len() != expected {
            return Err("libap_secrets record operation failed".into());
        }
        Ok(Zeroizing::new(plaintext))
    }

    /// Op 5: parse macOS `security find-generic-password` attribute output only (never reads secrets).
    pub(crate) fn keychain_modified(&mut self, attributes: &[u8]) -> Result<Option<String>, String> {
        if self.caps & 2 == 0 {
            return Err("libap_secrets lacks keychain metadata capability".into());
        }
        let (status, [out]) = self
            .handle
            .invoke(OP_KEYCHAIN_MODIFIED, &[attributes], 64)?;
        if status != ERR_OK {
            return Err("libap_secrets keychain metadata failed".into());
        }
        if out.is_empty() {
            return Ok(None);
        }
        if out.len() != 14 {
            return Err("invalid libap_secrets keychain timestamp".into());
        }
        String::from_utf8(out)
            .map(Some)
            .map_err(|_| "invalid libap_secrets keychain timestamp".into())
    }

    /// Op 6: build Authorization header value from token_type and access_token.
    pub(crate) fn oauth_authorization(
        &mut self,
        kind: &str,
        access: &str,
    ) -> Result<Zeroizing<String>, String> {
        if self.caps & 4 == 0 {
            return Err("libap_secrets lacks OAuth authorization capability".into());
        }
        let expected = if kind.is_empty() { 6 } else { kind.len() } + 1 + access.len();
        let (status, [out]) = self.handle.invoke(
            OP_OAUTH_AUTHORIZATION,
            &[kind.as_bytes(), access.as_bytes()],
            expected.max(64),
        )?;
        if status != ERR_OK || out.len() != expected {
            return Err("libap_secrets OAuth authorization operation failed".into());
        }
        String::from_utf8(out)
            .map(Zeroizing::new)
            .map_err(|_| "libap_secrets OAuth authorization non-UTF8".into())
    }

    /// Op 7: redact GitHub token and its HTTP Basic form from diagnostic text.
    pub(crate) fn redact_github(&mut self, text: &str, token: &str) -> Result<String, String> {
        if self.caps & 8 == 0 {
            return Err("libap_secrets lacks GitHub redaction capability".into());
        }
        let max = text.len().saturating_mul(10).saturating_add(64);
        let (status, [out]) = self.handle.invoke(
            OP_GITHUB_REDACTION,
            &[text.as_bytes(), token.as_bytes()],
            max.min(MAX_SECRET_OUTPUT),
        )?;
        if status != ERR_OK {
            return Err("libap_secrets GitHub redaction operation failed".into());
        }
        String::from_utf8(out).map_err(|_| "libap_secrets GitHub redaction non-UTF8".into())
    }

    /// Op 8: join authorized env name and value as NAME=VALUE.
    pub(crate) fn mcp_environment(
        &mut self,
        name: &str,
        value: &str,
    ) -> Result<Zeroizing<String>, String> {
        if self.caps & 16 == 0 {
            return Err("libap_secrets lacks MCP environment capability".into());
        }
        let expected = name.len() + 1 + value.len();
        let (status, [out]) = self.handle.invoke(
            OP_MCP_ENVIRONMENT,
            &[name.as_bytes(), value.as_bytes()],
            expected.max(64),
        )?;
        if status != ERR_OK || out.len() != expected {
            return Err("libap_secrets MCP environment operation failed".into());
        }
        String::from_utf8(out)
            .map(Zeroizing::new)
            .map_err(|_| "libap_secrets MCP environment non-UTF8".into())
    }

    /// Op 9: encode sorted UTF-8 MCP bridge headers JSON.
    pub(crate) fn mcp_headers_json(
        &mut self,
        headers: &BTreeMap<String, Zeroizing<String>>,
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        if self.caps & 32 == 0 {
            return Err("libap_secrets lacks MCP headers capability".into());
        }
        if headers.is_empty() {
            return Ok(Zeroizing::new(b"{}".to_vec()));
        }
        let mut inputs: Vec<&[u8]> = Vec::with_capacity(headers.len() * 2);
        let mut max_out: usize = 2 + 6 * headers.len();
        for (k, v) in headers {
            inputs.push(k.as_bytes());
            inputs.push(v.as_bytes());
            max_out = max_out
                .saturating_add(k.len().saturating_mul(6))
                .saturating_add(v.len().saturating_mul(6));
        }
        let (status, [out]) =
            self.handle
                .invoke(OP_MCP_HEADERS, &inputs, max_out.min(MAX_SECRET_OUTPUT))?;
        if status != ERR_OK || out.len() < 2 || out[0] != b'{' {
            return Err("libap_secrets MCP header operation failed".into());
        }
        Ok(Zeroizing::new(out))
    }

    /// Op 15: screen a fragment using the pinned credential rules.
    pub(crate) fn screen_credential_text(&mut self, value: &str) -> Result<bool, String> {
        if self.caps & (1 << 11) == 0 {
            return Err("libap_secrets lacks credential screening capability".into());
        }
        let (status, [out]) = self.handle.invoke(OP_CREDENTIAL_SCREEN, &[value.as_bytes()], 1)?;
        match (status, out.as_slice()) {
            (ERR_OK, [0]) => Ok(false),
            (ERR_OK, [1]) => Ok(true),
            _ => Err("libap_secrets credential screening failed".into()),
        }
    }

    /// Op 10: screen UTF-8 text against authorized secret literals.
    pub(crate) fn mcp_vault_screen(
        &mut self,
        data: &[u8],
        literals: &[&[u8]],
    ) -> Result<bool, String> {
        if self.caps & 64 == 0 {
            return Err("libap_secrets lacks MCP vault screen capability".into());
        }
        let mut inputs = Vec::with_capacity(1 + literals.len());
        inputs.push(data);
        inputs.extend_from_slice(literals);
        let (status, [out]) = self.handle.invoke(OP_MCP_VAULT_SCREEN, &inputs, 8)?;
        if status != ERR_OK || out.len() != 1 || out[0] > 1 {
            return Err("libap_secrets MCP Vault screening operation failed".into());
        }
        Ok(out[0] == 1)
    }

    /// Op 11: decode base64 agent sign-in data field.
    pub(crate) fn agent_sign_in_decode(&mut self, encoded: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
        if self.caps & 128 == 0 {
            return Err("libap_secrets lacks agent sign-in decode capability".into());
        }
        if encoded.len() % 4 != 0 {
            return Err("libap_secrets agent sign-in decode failed".into());
        }
        let mut expected = (encoded.len() / 4) * 3;
        if encoded.ends_with(b"=") {
            expected -= 1;
            if encoded.ends_with(b"==") {
                expected -= 1;
            }
        }
        let (status, [out]) = self.handle.invoke(
            OP_AGENT_SIGN_IN_DECODE,
            &[encoded],
            expected.max(64),
        )?;
        if status != ERR_OK || out.len() != expected {
            return Err("libap_secrets agent sign-in decode failed".into());
        }
        Ok(Zeroizing::new(out))
    }

    /// Op 12: sealed Git identity projection with generation check.
    pub(crate) fn git_identity_delivery(
        &mut self,
        record: &SecretRecord<'_>,
        key: &[u8; 32],
        envelope: &[u8],
        generation: i64,
    ) -> Result<Option<GitIdentityDelivery>, String> {
        if self.caps & (1 << 8) == 0 {
            return Ok(None);
        }
        let (body, aad) = sealed_record_input(record, key, envelope)?;
        let gen = generation.to_le_bytes();
        let (status, [out]) = self.handle.invoke(
            OP_GIT_DELIVERY,
            &[body, key, &aad, &gen],
            2 * 64 * 1024,
        )?;
        if status == PROJECTION_COMPAT && out.is_empty() {
            return Ok(None);
        }
        if status != ERR_OK || out.is_empty() {
            return Err("libap_secrets Git identity delivery failed".into());
        }
        let mut slice = out.as_slice();
        let ssh_private = Zeroizing::new(read_proj_str(&mut slice)?);
        let ssh_public = read_proj_str(&mut slice)?;
        let gh_token = Zeroizing::new(read_proj_str(&mut slice)?);
        let gh_login = read_proj_str(&mut slice)?;
        let mut aliases = Vec::new();
        while !slice.is_empty() {
            aliases.push(read_proj_str(&mut slice)?);
        }
        Ok(Some(GitIdentityDelivery {
            ssh_private,
            ssh_public,
            gh_token,
            gh_login,
            aliases,
        }))
    }

    /// Op 13: sealed OAuth delivery projection.
    pub(crate) fn oauth_delivery(
        &mut self,
        record: &SecretRecord<'_>,
        key: &[u8; 32],
        envelope: &[u8],
        generation: i64,
    ) -> Result<Option<OAuthDelivery>, String> {
        if self.caps & (1 << 9) == 0 {
            return Ok(None);
        }
        let (body, aad) = sealed_record_input(record, key, envelope)?;
        let gen = generation.to_le_bytes();
        let (status, [out]) = self.handle.invoke(
            OP_OAUTH_DELIVERY,
            &[body, key, &aad, &gen],
            2 * 64 * 1024,
        )?;
        if status == PROJECTION_COMPAT && out.is_empty() {
            return Ok(None);
        }
        if status == INVALID_OAUTH_PAYLOAD {
            return Err("invalid sealed OAuth delivery payload".into());
        }
        if status != ERR_OK || out.is_empty() {
            return Err("libap_secrets record operation failed".into());
        }
        let mut slice = out.as_slice();
        let flag = *slice.first().ok_or("invalid sealed OAuth delivery payload")?;
        if flag > 1 {
            return Err("invalid sealed OAuth delivery payload".into());
        }
        let access_present = flag == 1;
        slice = &slice[1..];
        let authorization = read_proj_str(&mut slice)?;
        let status_str = read_proj_str(&mut slice)?;
        let renewer = read_proj_str(&mut slice)?;
        let headers_raw = read_proj_bytes(&mut slice)?;
        let env_raw = read_proj_bytes(&mut slice)?;
        let issued_raw = read_proj_bytes(&mut slice)?;
        let expiry_raw = read_proj_bytes(&mut slice)?;
        if !slice.is_empty() {
            return Err("invalid sealed OAuth delivery payload".into());
        }
        let mut env = BTreeMap::new();
        if !env_raw.is_empty() {
            let parsed: BTreeMap<String, String> = serde_json::from_slice(env_raw)
                .map_err(|_| "invalid sealed OAuth delivery payload")?;
            for (k, v) in parsed {
                env.insert(k, Zeroizing::new(v));
            }
        }
        let mut headers = BTreeMap::new();
        let mut token = None;
        if !authorization.is_empty() {
            if !headers_raw.is_empty() {
                return Err("invalid sealed OAuth delivery payload".into());
            }
            let issued_at = if issued_raw.is_empty() {
                String::new()
            } else {
                serde_json::from_slice::<String>(issued_raw)
                    .map_err(|_| "invalid sealed OAuth delivery payload")?
            };
            let expiry = if expiry_raw.is_empty() {
                String::new()
            } else {
                serde_json::from_slice::<String>(expiry_raw)
                    .map_err(|_| "invalid sealed OAuth delivery payload")?
            };
            token = Some(OAuthTokenTiming { issued_at, expiry });
            headers.insert("Authorization".into(), Zeroizing::new(authorization));
        } else {
            if access_present || !issued_raw.is_empty() || !expiry_raw.is_empty() {
                return Err("invalid sealed OAuth delivery payload".into());
            }
            if !headers_raw.is_empty() {
                let parsed: BTreeMap<String, String> = serde_json::from_slice(headers_raw)
                    .map_err(|_| "invalid sealed OAuth delivery payload")?;
                for (k, v) in parsed {
                    headers.insert(k, Zeroizing::new(v));
                }
            }
        }
        Ok(Some(OAuthDelivery {
            generation,
            status: status_str,
            renewer,
            headers,
            env,
            token,
            access_present,
        }))
    }

    /// Op 14: sealed static MCP delivery projection.
    pub(crate) fn static_mcp_delivery(
        &mut self,
        record: &SecretRecord<'_>,
        key: &[u8; 32],
        envelope: &[u8],
        generation: i64,
    ) -> Result<Option<StaticMcpDelivery>, String> {
        if self.caps & (1 << 10) == 0 {
            return Ok(None);
        }
        let (body, aad) = sealed_record_input(record, key, envelope)?;
        let gen = generation.to_le_bytes();
        let (status, [out]) = self.handle.invoke(
            OP_STATIC_MCP_DELIVERY,
            &[body, key, &aad, &gen],
            2 * 64 * 1024,
        )?;
        if status == PROJECTION_COMPAT && out.is_empty() {
            return Ok(None);
        }
        if status == INVALID_STATIC_GENERATION {
            return Err("invalid sealed MCP credential generation".into());
        }
        if status != ERR_OK || out.is_empty() {
            return Err("libap_secrets record operation failed".into());
        }
        let mut slice = out.as_slice();
        let status_str = read_proj_str(&mut slice)?;
        let updated_raw = read_proj_bytes(&mut slice)?;
        let headers_raw = read_proj_bytes(&mut slice)?;
        let env_raw = read_proj_bytes(&mut slice)?;
        if !slice.is_empty() {
            return Err("invalid sealed credential payload".into());
        }
        let updated_at = if updated_raw.is_empty() {
            String::new()
        } else {
            serde_json::from_slice::<String>(updated_raw)
                .map_err(|_| "invalid sealed credential payload")?
        };
        let headers = decode_proj_string_map(headers_raw)?;
        let env = decode_proj_string_map(env_raw)?;
        Ok(Some(StaticMcpDelivery {
            generation,
            status: status_str,
            headers,
            env,
            updated_at,
        }))
    }
}

fn read_proj_bytes<'a>(slice: &mut &'a [u8]) -> Result<&'a [u8], String> {
    if slice.len() < 4 {
        return Err("invalid libap_secrets projection".into());
    }
    let len = u32::from_le_bytes(slice[..4].try_into().unwrap()) as usize;
    *slice = &slice[4..];
    if len > slice.len() {
        return Err("invalid libap_secrets projection".into());
    }
    let (head, tail) = slice.split_at(len);
    *slice = tail;
    Ok(head)
}

fn read_proj_str(slice: &mut &[u8]) -> Result<String, String> {
    let bytes = read_proj_bytes(slice)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| "invalid libap_secrets projection".into())
}

fn decode_proj_string_map(mut raw: &[u8]) -> Result<BTreeMap<String, Zeroizing<String>>, String> {
    let mut result = BTreeMap::new();
    if raw.is_empty() {
        return Ok(result);
    }
    if raw[0] != 1 {
        return Err("invalid sealed credential payload".into());
    }
    raw = &raw[1..];
    while !raw.is_empty() {
        let key = read_proj_str(&mut raw)?;
        let val = read_proj_str(&mut raw)?;
        result.insert(key, Zeroizing::new(val));
    }
    Ok(result)
}

pub(crate) fn valid_secret_envelope(envelope: &[u8]) -> bool {
    envelope.len() >= SECRET_HEADER_SIZE + NONCE_LEN + TAG_LEN
        && envelope[0] == SECRET_FORMAT_VERSION
}

pub(crate) fn secret_header(key: &[u8; 32]) -> [u8; SECRET_HEADER_SIZE] {
    let digest = Sha256::digest(key);
    let mut header = [0u8; SECRET_HEADER_SIZE];
    header[0] = SECRET_FORMAT_VERSION;
    header[1..].copy_from_slice(&digest[..16]);
    header
}

pub(crate) fn mesh_secret_capability(key: &[u8; 32], reader_ready: bool) -> SecretCapability {
    if !reader_ready || key == &[0u8; 32] {
        return SecretCapability::default();
    }
    let header = secret_header(key);
    SecretCapability {
        version: header[0],
        key_id: hex_encode(&header[1..]),
    }
}

pub(crate) fn sealed_secret_capability(envelope: &[u8]) -> Result<SecretCapability, String> {
    if !valid_secret_envelope(envelope) {
        return Err("invalid sealed secret envelope".into());
    }
    Ok(SecretCapability {
        version: envelope[0],
        key_id: hex_encode(&envelope[1..SECRET_HEADER_SIZE]),
    })
}

pub(crate) fn check_secret_write_preflight(
    local: &SecretCapability,
    enrolled: &[String],
    verified: &BTreeMap<String, SecretCapability>,
) -> Result<(), String> {
    let valid_hex = local.key_id.len() == (SECRET_HEADER_SIZE - 1) * 2
        && local
            .key_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if local.version != SECRET_FORMAT_VERSION || !valid_hex {
        return Err("local sealed secret reader is unavailable".into());
    }
    for peer in enrolled {
        if verified.get(peer) != Some(local) {
            return Err(format!(
                "peer {peer:?} has no matching sealed secret reader"
            ));
        }
    }
    Ok(())
}

fn append_uvarint(out: &mut Vec<u8>, mut x: u64) {
    while x >= 0x80 {
        out.push((x as u8) | 0x80);
        x >>= 7;
    }
    out.push(x as u8);
}

pub(crate) fn secret_context(
    record: &SecretRecord<'_>,
    key: &[u8; 32],
) -> Result<([u8; SECRET_HEADER_SIZE], Vec<u8>), String> {
    if key == &[0u8; 32] {
        return Err("mesh secret key unavailable".into());
    }
    if record.table.is_empty() || record.account.is_empty() || record.row.is_empty() {
        return Err("incomplete sealed secret identity".into());
    }
    let header = secret_header(key);
    let mut aad = Vec::with_capacity(
        22 + SECRET_HEADER_SIZE + record.table.len() + record.account.len() + record.row.len() + 32,
    );
    aad.extend_from_slice(b"agentpack:mesh-secret\x00");
    aad.extend_from_slice(&header);
    for field in [record.table, record.account, record.row] {
        append_uvarint(&mut aad, field.len() as u64);
        aad.extend_from_slice(field.as_bytes());
    }
    append_uvarint(&mut aad, record.revision);
    Ok((header, aad))
}

pub(crate) fn sealed_record_input<'a>(
    record: &SecretRecord<'_>,
    key: &[u8; 32],
    envelope: &'a [u8],
) -> Result<(&'a [u8], Vec<u8>), String> {
    if !valid_secret_envelope(envelope) {
        return Err("invalid sealed secret envelope".into());
    }
    let (header, aad) = secret_context(record, key)?;
    if !bool::from(envelope[..SECRET_HEADER_SIZE].ct_eq(&header)) {
        return Err("sealed secret key unavailable".into());
    }
    Ok((&envelope[SECRET_HEADER_SIZE..], aad))
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 {
        return Err("invalid hex string".into());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("invalid hex digit".into()),
    }
}

pub(crate) fn random_hex(bytes_len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; bytes_len];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(hex_encode(&bytes))
}

pub(crate) fn random_base32_text() -> Result<String, String> {
    // Matches Go's crypto/rand.Text(): 26-char base32 (no padding) of 128 bits.
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(26);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for byte in raw {
        buf = (buf << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buf >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buf << (5 - bits)) & 0x1f) as usize] as char);
    }
    Ok(out)
}

/// Read the separately provisioned 32-byte mesh key under `<home>/vault-keys/mesh.key`.
/// Enforces owner-only permissions (0700 dir, 0600 regular file, no symlinks, no macOS ACLs,
/// owner-only Windows DACL). Never creates a fallback key.
pub(crate) fn load_mesh_secret_key(home: &Path) -> Result<Zeroizing<[u8; 32]>, String> {
    if !home.is_absolute() {
        return Err("mesh secret key requires an absolute agentpack home".into());
    }
    let mut file = open_mesh_secret_key(&home.join("vault-keys"))
        .map_err(|e| format!("open local mesh secret key: {e}"))?;
    let mut buf = [0u8; 33];
    let mut read_total = 0;
    loop {
        let n = file
            .read(&mut buf[read_total..])
            .map_err(|e| format!("read local mesh secret key: {e}"))?;
        if n == 0 {
            break;
        }
        read_total += n;
        if read_total == buf.len() {
            break;
        }
    }
    if read_total != 32 {
        buf.zeroize();
        return Err("mesh secret key must contain exactly 32 raw bytes".into());
    }
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&buf[..32]);
    buf.zeroize();
    if *key == [0u8; 32] {
        return Err("mesh secret key is all zeros".into());
    }
    Ok(key)
}

#[cfg(unix)]
fn open_mesh_secret_key(directory: &Path) -> Result<File, String> {
    use nix::fcntl::{open, openat, OFlag};
    use nix::sys::stat::{Mode, SFlag};

    let dir_fd = open(
        directory,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let dir_file = File::from(dir_fd);
    check_unix_mesh_key_mode(&dir_file, SFlag::S_IFDIR.bits(), 0o700)?;
    let fd = openat(
        &dir_file,
        "mesh.key",
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    drop(dir_file);
    let file = File::from(fd);
    check_unix_mesh_key_mode(&file, SFlag::S_IFREG.bits(), 0o600)?;
    Ok(file)
}

#[cfg(unix)]
fn check_unix_mesh_key_mode(file: &File, file_type: nix::sys::stat::mode_t, mode: u32) -> Result<(), String> {
    use nix::sys::stat::fstat;
    use std::os::fd::AsRawFd;
    extern "C" {
        fn geteuid() -> u32;
    }
    let stat = fstat(file).map_err(|e| e.to_string())?;
    let euid = unsafe { geteuid() };
    if stat.st_uid != euid || (stat.st_mode as u32) != (file_type as u32 | mode) {
        return Err(
            "mesh key and its directory must be owner-only regular file and directory with modes 0600 and 0700".into(),
        );
    }
    check_mesh_key_acl(file.as_raw_fd())
}

#[cfg(target_os = "macos")]
fn check_mesh_key_acl(fd: i32) -> Result<(), String> {
    extern "C" {
        fn acl_get_fd(fd: i32) -> *mut std::ffi::c_void;
        fn acl_free(obj: *mut std::ffi::c_void) -> i32;
        fn __error() -> *mut i32;
    }
    unsafe {
        *__error() = 0;
        let acl = acl_get_fd(fd);
        let err = *__error();
        if !acl.is_null() {
            acl_free(acl);
            return Err("mesh key and its directory cannot have extended ACLs".into());
        }
        if err != nix::errno::Errno::ENOENT as i32 {
            return Err("could not verify the mesh key ACL".into());
        }
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn check_mesh_key_acl(_fd: i32) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn open_mesh_secret_key(directory: &Path) -> Result<File, String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::{null_mut};
    use windows_sys::Win32::Foundation::{LocalFree, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        EqualSid, GetAce, GetTokenInformation, TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_TYPE_DISK,
        OPEN_EXISTING, READ_CONTROL,
    };

    fn current_user_sid() -> Result<(Vec<usize>, PSID), String> {
        let token = -4isize as *mut c_void;
        let mut length = 0u32;
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut length) };
        if (length as usize) < size_of::<TOKEN_USER>() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let mut buf = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
        if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), length, &mut length) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        Ok((buf, sid))
    }

    fn open_private(path: &Path, user: PSID, directory: bool) -> Result<File, String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
        if directory {
            flags |= FILE_FLAG_BACKUP_SEMANTICS;
        }
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | READ_CONTROL,
                FILE_SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let file = unsafe { File::from_raw_handle(handle) };
        let meta = file.metadata().map_err(|e| e.to_string())?;
        let attrs = meta.file_attributes();
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
            || (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || ((attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) != directory
        {
            return Err("invalid mesh key file or directory".into());
        }
        let mut owner = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut sd = null_mut();
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        if status != 0 {
            return Err(std::io::Error::from_raw_os_error(status as i32).to_string());
        }
        let private_err = "mesh key and its directory require current-user ownership and an owner-only ACL";
        let ok = unsafe {
            let mut valid = !owner.is_null()
                && EqualSid(owner, user) != 0
                && !dacl.is_null()
                && (*dacl).AceCount == 1;
            if valid {
                let mut entry = null_mut();
                if GetAce(dacl, 0, &mut entry) == 0 {
                    valid = false;
                } else {
                    let header = &*entry.cast::<ACE_HEADER>();
                    let ace = &*entry.cast::<ACCESS_ALLOWED_ACE>();
                    valid = header.AceType == 0
                        && EqualSid((&raw const ace.SidStart).cast_mut().cast(), user) != 0;
                }
            }
            LocalFree(sd);
            valid
        };
        if !ok {
            return Err(private_err.into());
        }
        Ok(file)
    }

    let (_buf, sid) = current_user_sid()?;
    let _dir = open_private(directory, sid, true)?;
    open_private(&directory.join("mesh.key"), sid, false)
}

/// Decode a base64 field in agent sign-in JSON using op 11 when possible.
pub(crate) fn decode_agent_sign_in_json(
    codec: &mut Option<SecretsCodec>,
    raw: &[u8],
) -> Result<AgentSignIn, String> {
    #[derive(Deserialize)]
    struct Wire {
        #[serde(default)]
        data: Option<serde_json::Value>,
        #[serde(default)]
        rev: i64,
        #[serde(default)]
        modified: i64,
        #[serde(default)]
        node: String,
    }
    let wire: Wire = serde_json::from_slice(raw).map_err(|_| "invalid agent sign-in")?;
    let data = match wire.data {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let decoded = if let Some(c) = codec.as_mut() {
                if s.len() <= base64::encoded_len(AGENT_CREDENTIAL_LIMIT, true).unwrap_or(0)
                    && !s.contains('\\')
                {
                    c.agent_sign_in_decode(s.as_bytes())?
                } else {
                    Zeroizing::new(
                        base64::engine::general_purpose::STANDARD
                            .decode(s.as_bytes())
                            .map_err(|_| "invalid agent sign-in")?,
                    )
                }
            } else {
                Zeroizing::new(
                    base64::engine::general_purpose::STANDARD
                        .decode(s.as_bytes())
                        .map_err(|_| "invalid agent sign-in")?,
                )
            };
            Some(decoded)
        }
        Some(serde_json::Value::Array(arr)) => {
            let mut bytes = Vec::with_capacity(arr.len());
            for item in arr {
                let n = item
                    .as_u64()
                    .and_then(|v| u8::try_from(v).ok())
                    .ok_or("invalid agent sign-in")?;
                bytes.push(n);
            }
            Some(Zeroizing::new(bytes))
        }
        _ => return Err("invalid agent sign-in".into()),
    };
    Ok(AgentSignIn {
        data,
        rev: wire.rev,
        modified: wire.modified,
        node: wire.node,
    })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AgentSignIn {
    pub(crate) data: Option<Zeroizing<Vec<u8>>>,
    pub(crate) rev: i64,
    pub(crate) modified: i64,
    pub(crate) node: String,
}

impl AgentSignIn {
    pub(crate) fn present(&self) -> bool {
        self.data.is_some()
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        self.data.as_deref().map_or(&[], Vec::as_slice)
    }

    pub(crate) fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.bytes()).into()
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }

    pub(crate) fn encode_legacy(&self) -> Result<Zeroizing<Vec<u8>>, String> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            data: Option<String>,
            #[serde(skip_serializing_if = "is_zero_i64")]
            rev: i64,
            modified: i64,
            #[serde(skip_serializing_if = "str::is_empty")]
            node: &'a str,
        }
        fn is_zero_i64(v: &i64) -> bool {
            *v == 0
        }
        let wire = Wire {
            data: self
                .data
                .as_ref()
                .map(|d| base64::engine::general_purpose::STANDARD.encode(d.as_slice())),
            rev: self.rev,
            modified: self.modified,
            node: &self.node,
        };
        serde_json::to_vec(&wire)
            .map(Zeroizing::new)
            .map_err(|e| e.to_string())
    }
}

/// RFC 2104 HMAC-SHA256 for MCP conversion proofs.
pub(crate) fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k_pad = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        k_pad[..32].copy_from_slice(&hashed);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut i_pad = [0x36u8; 64];
    let mut o_pad = [0x5cu8; 64];
    for i in 0..64 {
        i_pad[i] ^= k_pad[i];
        o_pad[i] ^= k_pad[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_pad);
    for p in parts {
        inner.update(p);
    }
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(o_pad);
    outer.update(inner_hash);
    k_pad.zeroize();
    i_pad.zeroize();
    o_pad.zeroize();
    outer.finalize().into()
}
