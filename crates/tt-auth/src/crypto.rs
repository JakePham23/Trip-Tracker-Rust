//! The Rust port of `packages/auth/src/crypto.ts`.

#![forbid(unsafe_code)]

use crate::pinned;

use std::sync::OnceLock;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use argon2::password_hash::{PasswordHash, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use data_encoding::BASE32_NOPAD;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::RngCore as _;
use sha1::Sha1;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

type HmacSha1 = Hmac<Sha1>;
type HmacSha256 = Hmac<Sha256>;

const HKDF_SALT: &[u8] = b"trip-tracker:hkdf:v1";
const MAX_SHA256_HKDF_BYTES: usize = 255 * 32;
const DEFAULT_PRIVATE_CIDRS: &str = "127.0.0.0/8,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,::1/128";
const DUMMY_PASSWORD: &str = "triptracker-constant-time-dummy-password";

static EPHEMERAL_ENC_KEY: OnceLock<[u8; 32]> = OnceLock::new();
static DUMMY_PASSWORD_HASH: OnceLock<String> = OnceLock::new();

fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

fn fill_random_bytes(buf: &mut [u8]) {
    if std::env::var_os("RUST_ANYTHING_SEED").is_some() {
        for chunk in buf.chunks_mut(4) {
            let v = pinned::next_u32().to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&v[..n]);
        }
    } else {
        rand::rngs::OsRng.fill_bytes(buf);
    }
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    fill_random_bytes(&mut out);
    out
}

fn get_ephemeral_key_bytes() -> [u8; 32] {
    *EPHEMERAL_ENC_KEY.get_or_init(|| {
        let mut key = [0u8; 32];
        fill_random_bytes(&mut key);
        key
    })
}

fn resolve_master_secret_string(configured_key: Option<&str>) -> String {
    let raw = match configured_key {
        Some(k) => k.to_string(),
        None => std::env::var("AUTH_ENCRYPTION_KEY").unwrap_or_default(),
    };
    if !raw.is_empty() {
        raw
    } else {
        hex::encode(get_ephemeral_key_bytes())
    }
}

fn resolve_legacy_encryption_key_bytes(configured_key: Option<&str>) -> Vec<u8> {
    let raw = match configured_key {
        Some(k) => k.to_string(),
        None => std::env::var("AUTH_ENCRYPTION_KEY").unwrap_or_default(),
    };
    if raw.len() == 64
        && raw.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(decoded) = hex::decode(&raw)
    {
        return decoded;
    }
    if !raw.is_empty() {
        return Sha256::digest(raw.as_bytes()).to_vec();
    }
    get_ephemeral_key_bytes().to_vec()
}

fn derive_purpose_key_bytes(
    master_secret: &str,
    purpose: &str,
    length: usize,
) -> Result<Vec<u8>, String> {
    if master_secret.is_empty() {
        return Err("RangeError: masterSecret must be a non-empty string".to_string());
    }
    let trimmed_purpose = js_trim(purpose);
    if trimmed_purpose.is_empty() {
        return Err("RangeError: purpose must be a non-empty string".to_string());
    }
    if !(1..=MAX_SHA256_HKDF_BYTES).contains(&length) {
        return Err(format!(
            "RangeError: length must be an integer between 1 and {MAX_SHA256_HKDF_BYTES}"
        ));
    }

    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), master_secret.as_bytes());
    let mut okm = vec![0u8; length];
    hk.expand(trimmed_purpose.as_bytes(), &mut okm)
        .map_err(|_| "Error: HKDF expansion failed".to_string())?;
    Ok(okm)
}

fn resolve_purpose_key_bytes(
    purpose: &str,
    configured_key: Option<&str>,
) -> Result<Vec<u8>, String> {
    let master = resolve_master_secret_string(configured_key);
    derive_purpose_key_bytes(&master, purpose, 32)
}

fn decode_base64url_lenient(input: &str) -> Result<Vec<u8>, String> {
    let stripped: String = input
        .chars()
        .filter(|c| !is_js_whitespace(*c) && *c != '=')
        .collect();
    URL_SAFE_NO_PAD
        .decode(stripped.as_bytes())
        .map_err(|_| "Error: Invalid base64url".to_string())
}

fn decrypt_aes_256_gcm(
    key: &[u8],
    iv: &[u8],
    tag: &[u8],
    ciphertext: &[u8],
) -> Result<String, String> {
    let cipher =
        Aes256Gcm::new_from_slice(key).map_err(|_| "Error: Invalid AES-256-GCM key".to_string())?;
    if iv.len() != 12 {
        return Err("Error: Invalid initialization vector length".to_string());
    }
    if tag.len() != 16 {
        return Err("Error: Invalid auth tag length".to_string());
    }
    let nonce = Nonce::from_slice(iv);
    let auth_tag = Tag::from_slice(tag);
    let mut buffer = ciphertext.to_vec();
    cipher
        .decrypt_in_place_detached(nonce, b"", &mut buffer, auth_tag)
        .map_err(|_| "Error: Unsupported state or unable to authenticate data".to_string())?;
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

fn decode_base32_ignore_padding(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim_end_matches('=');
    for b in trimmed.bytes() {
        let up = b.to_ascii_uppercase();
        if !matches!(up, b'A'..=b'Z' | b'2'..=b'7') {
            return Err("Error: Invalid character".to_string());
        }
    }
    if matches!(trimmed.len() % 8, 1 | 3 | 6) {
        return Err("Error: Invalid padding".to_string());
    }
    let upper = trimmed.to_ascii_uppercase();
    BASE32_NOPAD
        .decode(upper.as_bytes())
        .map_err(|_| "Error: Invalid padding".to_string())
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let c = *b;
        if c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(c as char);
        } else {
            out.push('%');
            let hi = (c >> 4) & 0x0f;
            let lo = c & 0x0f;
            out.push(char::from(if hi < 10 { b'0' + hi } else { b'A' + hi - 10 }));
            out.push(char::from(if lo < 10 { b'0' + lo } else { b'A' + lo - 10 }));
        }
    }
    out
}

fn hotp_sha1_6(key: &[u8], counter: u64) -> Result<u32, String> {
    let mut mac = <HmacSha1 as Mac>::new_from_slice(key)
        .map_err(|_| "Error: Invalid HMAC key".to_string())?;
    mac.update(&counter.to_be_bytes());
    let result = mac.finalize().into_bytes();
    let offset = (result[19] & 0x0f) as usize;
    let bin = ((u32::from(result[offset]) & 0x7f) << 24)
        | (u32::from(result[offset + 1]) << 16)
        | (u32::from(result[offset + 2]) << 8)
        | u32::from(result[offset + 3]);
    Ok(bin % 1_000_000)
}

/// Port of `generateSecureToken` (`packages/auth/src/crypto.ts:49`).
pub fn generate_secure_token(byte_length: Option<f64>) -> Result<String, String> {
    let size = byte_length.unwrap_or(32.0);
    if size.is_nan() || !(0.0..=2_147_483_647.0).contains(&size) {
        return Err(format!(
            "RangeError: The value of \"size\" is out of range. It must be >= 0 && <= 2147483647. Received {}",
            crate::js::number_to_string(size)
        ));
    }
    let len = size.trunc() as usize;
    let bytes = random_bytes(len);
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Port of `sha256Hex` (`packages/auth/src/crypto.ts:57`).
pub fn sha256_hex(raw: String) -> Result<String, String> {
    Ok(hex::encode(Sha256::digest(raw.as_bytes())))
}

/// Convenience helper for SHA-256 hex digest of a token.
pub fn hash_token_sha256(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.as_bytes()))
}

/// Generate a random 160-bit TOTP secret encoded as Base32 (unpadded).
pub fn generate_totp_secret_base32() -> String {
    BASE32_NOPAD.encode(&random_bytes(20))
}

/// Hash a password using Argon2id (19 MiB, t=2, p=1, 32-byte output).
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt_bytes = random_bytes(16);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|_| "Error: Failed to encode Argon2 salt".to_string())?;
    let params = Params::new(19456, 2, 1, Some(32))
        .map_err(|_| "Error: Invalid Argon2 parameters".to_string())?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|_| "Error: Argon2 hashing failed".to_string())?;
    Ok(hash.to_string())
}

/// Verify a password against an Argon2id PHC string.
pub fn verify_password(stored_hash: &str, candidate: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(candidate.as_bytes(), &parsed)
        .is_ok()
}

/// Constant-time password verification: performs dummy Argon2id work when `stored_hash` is missing.
pub async fn verify_password_constant_time(stored_hash: Option<&str>, candidate: &str) -> bool {
    match stored_hash {
        Some(hash) if !hash.is_empty() => verify_password(hash, candidate),
        _ => {
            if let Ok(dummy) = get_dummy_password_hash().await {
                let _ = verify_password(&dummy, candidate);
            }
            false
        }
    }
}

/// Port of `constantTimeEquals` (`packages/auth/src/crypto.ts:65`).
pub fn constant_time_equals(a: String, b: String) -> Result<bool, String> {
    let ba = a.as_bytes();
    let bb = b.as_bytes();
    if ba.len() != bb.len() {
        return Ok(false);
    }
    Ok(bool::from(ba.ct_eq(bb)))
}

/// Port of `resolvePurposeKey` (`packages/auth/src/crypto.ts:111`).
pub fn resolve_purpose_key(
    purpose: String,
    configured_key: Option<String>,
) -> Result<serde_json::Value, String> {
    let key = resolve_purpose_key_bytes(&purpose, configured_key.as_deref())?;
    Ok(serde_json::json!({ "$buffer": key }))
}

/// Port of `resolveEncryptionKey` (`packages/auth/src/crypto.ts:118`).
pub fn resolve_encryption_key(configured_key: Option<String>) -> Result<serde_json::Value, String> {
    resolve_purpose_key("totp-encryption".to_string(), configured_key)
}

pub fn resolve_encryption_key_bytes(configured_key: Option<&str>) -> Result<Vec<u8>, String> {
    resolve_purpose_key_bytes("totp-encryption", configured_key)
}

/// Port of `encryptSecret` (`packages/auth/src/crypto.ts:139`).
pub fn encrypt_secret(
    plain_text: String,
    configured_key: Option<String>,
) -> Result<String, String> {
    let key = resolve_purpose_key_bytes("totp-encryption", configured_key.as_deref())?;
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|_| "Error: Invalid AES-256-GCM key".to_string())?;
    let iv = random_bytes(12);
    let nonce = Nonce::from_slice(&iv);
    let mut buffer = plain_text.into_bytes();
    let tag = cipher
        .encrypt_in_place_detached(nonce, b"", &mut buffer)
        .map_err(|_| "Error: Encryption failed".to_string())?;
    Ok(format!(
        "v1:{}:{}:{}",
        URL_SAFE_NO_PAD.encode(&iv),
        URL_SAFE_NO_PAD.encode(tag.as_slice()),
        URL_SAFE_NO_PAD.encode(&buffer),
    ))
}

/// Port of `decryptSecret` (`packages/auth/src/crypto.ts:158`).
pub fn decrypt_secret(
    cipher_payload: String,
    configured_key: Option<String>,
) -> Result<String, String> {
    let parts: Vec<&str> = cipher_payload.split(':').collect();
    if parts.len() != 4 || parts[0] != "v1" {
        return Err("Error: Invalid encrypted secret format".to_string());
    }
    let iv = decode_base64url_lenient(parts[1])?;
    let tag = decode_base64url_lenient(parts[2])?;
    let ciphertext = decode_base64url_lenient(parts[3])?;

    let hkdf_key = resolve_purpose_key_bytes("totp-encryption", configured_key.as_deref())?;
    if let Ok(plain) = decrypt_aes_256_gcm(&hkdf_key, &iv, &tag, &ciphertext) {
        return Ok(plain);
    }

    let legacy_key = resolve_legacy_encryption_key_bytes(configured_key.as_deref());
    decrypt_aes_256_gcm(&legacy_key, &iv, &tag, &ciphertext)
}

/// Port of `buildTotpUri` (`packages/auth/src/crypto.ts:184`).
pub fn build_totp_uri(input: serde_json::Value) -> Result<String, String> {
    let obj = input
        .as_object()
        .ok_or_else(|| "TypeError: Cannot read properties of null or non-object".to_string())?;
    let email_val = obj
        .get("email")
        .ok_or_else(|| "TypeError: Missing email".to_string())?;
    if crate::js::is_undefined(email_val) {
        return Err("TypeError: Missing email".to_string());
    }
    let email = email_val
        .as_str()
        .ok_or_else(|| "TypeError: email must be a string".to_string())?;

    let secret_val = obj
        .get("secretBase32")
        .ok_or_else(|| "TypeError: Missing secretBase32".to_string())?;
    if crate::js::is_undefined(secret_val) {
        return Err("TypeError: Missing secretBase32".to_string());
    }
    let secret_base32 = secret_val
        .as_str()
        .ok_or_else(|| "TypeError: secretBase32 must be a string".to_string())?;

    let key_bytes = decode_base32_ignore_padding(secret_base32)?;
    let encoded_secret = BASE32_NOPAD.encode(&key_bytes);
    let encoded_email = encode_uri_component(email);
    Ok(format!(
        "otpauth://totp/Trip%20Tracker:{encoded_email}?issuer=Trip+Tracker&algorithm=SHA1&secret={encoded_secret}&period=30&digits=6"
    ))
}

/// Port of `verifyTotpCode` (`packages/auth/src/crypto.ts:189`).
pub fn verify_totp_code(secret_base32: String, code: String) -> Result<bool, String> {
    let normalized: String = code.chars().filter(|c| !is_js_whitespace(*c)).collect();
    if normalized.len() != 6 || !normalized.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(false);
    }
    let Ok(target) = normalized.parse::<u32>() else {
        return Ok(false);
    };
    let Ok(key_bytes) = decode_base32_ignore_padding(&secret_base32) else {
        return Ok(false);
    };

    let now_secs = pinned::now_secs().floor() as i64;
    let current_step = now_secs.div_euclid(30);
    for delta in -1_i64..=1_i64 {
        let step = current_step + delta;
        if step < 0 {
            continue;
        }
        if let Ok(otp) = hotp_sha1_6(&key_bytes, step as u64)
            && otp == target
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Port of `generateRecoveryCodes` (`packages/auth/src/crypto.ts:203`).
pub fn generate_recovery_codes(count: Option<f64>) -> Result<Vec<String>, String> {
    let limit = count.unwrap_or(8.0);
    if limit.is_nan() || limit <= 0.0 {
        return Ok(Vec::new());
    }
    let total = limit.ceil() as usize;
    let mut codes = Vec::with_capacity(total.min(1024));
    for _ in 0..total {
        let raw_bytes = random_bytes(5);
        let encoded = BASE32_NOPAD.encode(&raw_bytes);
        codes.push(format!("{}-{}", &encoded[..4], &encoded[4..8]));
    }
    Ok(codes)
}

/// Port of `normalizeRecoveryCode` (`packages/auth/src/crypto.ts:212`).
pub fn normalize_recovery_code(code: String) -> Result<String, String> {
    let out: String = js_trim(&code)
        .to_uppercase()
        .chars()
        .filter(|c| matches!(c, 'A'..='Z' | '0'..='9'))
        .collect();
    Ok(out)
}

/// Port of `extractIpPrefix` (`packages/auth/src/crypto.ts:219`).
pub fn extract_ip_prefix(raw_ip: Option<String>) -> Result<String, String> {
    let Some(raw) = raw_ip else {
        return Ok("unknown".to_string());
    };
    if raw.is_empty() {
        return Ok("unknown".to_string());
    }
    let first = raw.split(',').next().map(js_trim).unwrap_or("");
    if first.is_empty() {
        return Ok("unknown".to_string());
    }
    let cleaned = first.strip_prefix("::ffff:").unwrap_or(first);
    if cleaned.contains('.') {
        let octets: Vec<&str> = cleaned.split('.').collect();
        if octets.len() == 4 {
            return Ok(format!("{}.{}.{}.0/24", octets[0], octets[1], octets[2]));
        }
    }
    if cleaned.contains(':') {
        let groups: Vec<&str> = cleaned.split(':').filter(|s| !s.is_empty()).collect();
        let take = groups.len().min(3);
        return Ok(format!("{}::/48", groups[..take].join(":")));
    }
    Ok("unknown".to_string())
}

/// Port of `getDummyPasswordHash` (`packages/auth/src/crypto.ts:243`).
pub async fn get_dummy_password_hash() -> Result<String, String> {
    if let Some(cached) = DUMMY_PASSWORD_HASH.get() {
        return Ok(cached.clone());
    }
    let salt_bytes = random_bytes(16);
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|_| "Error: Failed to encode Argon2 salt".to_string())?;
    let params = Params::new(19456, 2, 1, Some(32))
        .map_err(|_| "Error: Invalid Argon2 parameters".to_string())?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = argon2
        .hash_password(DUMMY_PASSWORD.as_bytes(), &salt)
        .map_err(|_| "Error: Argon2 hashing failed".to_string())?
        .to_string();
    let _ = DUMMY_PASSWORD_HASH.set(hash.clone());
    Ok(hash)
}

/// Port of `computeIpHmac` (`packages/auth/src/crypto.ts:267`).
pub fn compute_ip_hmac(raw_ip: String, configured_key: Option<String>) -> Result<String, String> {
    let key = resolve_purpose_key_bytes("ip-hmac", configured_key.as_deref())?;
    let normalized =
        normalize_ip_candidate(Some(raw_ip))?.unwrap_or_else(|| "127.0.0.1".to_string());
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&key)
        .map_err(|_| "Error: Invalid HMAC key".to_string())?;
    mac.update(normalized.as_bytes());
    let hex_digest = hex::encode(mac.finalize().into_bytes());
    Ok(hex_digest[..32].to_string())
}

fn is_valid_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|part| {
        !part.is_empty()
            && part.len() <= 3
            && part.bytes().all(|b| b.is_ascii_digit())
            && part.parse::<u16>().is_ok_and(|n| n <= 255)
    })
}

/// Port of `normalizeIpCandidate` (`packages/auth/src/crypto.ts:273`).
pub fn normalize_ip_candidate(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = js_trim(&raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let stripped = trimmed.strip_prefix("::ffff:").unwrap_or(trimmed);
    if is_valid_ipv4(stripped) {
        return Ok(Some(stripped.to_string()));
    }
    if !stripped.is_empty()
        && stripped.contains(':')
        && stripped.bytes().all(|b| b.is_ascii_hexdigit() || b == b':')
    {
        return Ok(Some(stripped.to_ascii_lowercase()));
    }
    Ok(None)
}

fn parse_ipv4_to_u32(ip: &str) -> Option<u32> {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut result = 0_u32;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n = part.parse::<u32>().ok()?;
        if n > 255 {
            return None;
        }
        result = (result << 8) | n;
    }
    Some(result)
}

/// Port of `isIpInCidrs` (`packages/auth/src/crypto.ts:306`).
pub fn is_ip_in_cidrs(ip: String, cidrs_csv: String) -> Result<bool, String> {
    let Some(normalized) = normalize_ip_candidate(Some(ip))? else {
        return Ok(false);
    };
    let csv = js_trim(&cidrs_csv);
    let effective_csv = if csv.is_empty() {
        DEFAULT_PRIVATE_CIDRS
    } else {
        csv
    };
    let ipv4_int = parse_ipv4_to_u32(&normalized);

    for cidr in effective_csv
        .split(',')
        .map(js_trim)
        .filter(|s| !s.is_empty())
    {
        let mut parts = cidr.split('/');
        let network_raw = parts.next().map(str::to_string);
        let prefix_raw = parts.next();
        let Some(network) = normalize_ip_candidate(network_raw)? else {
            continue;
        };

        if let Some(ip_int) = ipv4_int
            && network.contains('.')
        {
            let Some(net_int) = parse_ipv4_to_u32(&network) else {
                continue;
            };
            let prefix = match prefix_raw {
                Some(raw) => {
                    let trimmed = js_trim(raw);
                    if trimmed.is_empty() {
                        0_i32
                    } else if let Ok(p) = trimmed.parse::<i32>() {
                        p
                    } else {
                        continue;
                    }
                }
                None => 32,
            };
            if !(0..=32).contains(&prefix) {
                continue;
            }
            let mask = if prefix == 0 {
                0_u32
            } else {
                u32::MAX << (32 - prefix as u32)
            };
            if (ip_int & mask) == (net_int & mask) {
                return Ok(true);
            }
        } else if ipv4_int.is_none() && network.contains(':') && normalized == network {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Port of `verifyOriginSecretHeader` (`packages/auth/src/crypto.ts:333`).
pub fn verify_origin_secret_header(
    provided: Option<String>,
    expected: String,
) -> Result<bool, String> {
    if expected.is_empty() {
        return Ok(false);
    }
    let Some(provided) = provided else {
        return Ok(false);
    };
    if provided.is_empty() {
        return Ok(false);
    }
    constant_time_equals(provided, expected)
}
