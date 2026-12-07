//! The Rust port of `packages/server-core/src/admin-handoff.ts`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

use crate::pinned;

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MIN_ADMIN_INTERNAL_SECRET_LENGTH: usize = 32;
const ADMIN_HANDOFF_TTL_SEC: f64 = 60.0;
const ADMIN_PROD_SESSION_COOKIE_NAME: &str = "__Host-trip_admin_session";
const ADMIN_DEV_SESSION_COOKIE_NAME: &str = "trip_admin_session";

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn is_nullish(v: &Value) -> bool {
    v.is_null() || crate::js::is_undefined(v)
}

fn parse_js_number_opt(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    if let Some(s) = v
        .as_object()
        .and_then(|o| o.get("$num"))
        .and_then(Value::as_str)
    {
        return match s {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            "-0" => Some(-0.0),
            _ => s.parse::<f64>().ok(),
        };
    }
    None
}

fn json_stringify_sanitize(v: &Value) -> Option<Value> {
    if crate::js::is_undefined(v) {
        return None;
    }
    if let Some(n) = parse_js_number_opt(v) {
        if !n.is_finite() {
            return Some(Value::Null);
        }
        if n == 0.0 {
            return Some(serde_json::json!(0));
        }
        return Some(v.clone());
    }
    Some(v.clone())
}

fn decode_uri_component(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Port of `signAdminHandoffToken` (`packages/server-core/src/admin-handoff.ts:33`).
pub fn sign_admin_handoff_token(input: serde_json::Value) -> Result<String, String> {
    let Some(obj) = input.as_object() else {
        return Err("TypeError: Cannot read properties of undefined (reading 'trim')".to_string());
    };

    let raw_secret = match obj.get("secret") {
        Some(v) if !crate::js::is_undefined(v) && !v.is_null() => v
            .as_str()
            .ok_or_else(|| "TypeError: input.secret.trim is not a function".to_string())?,
        _ => {
            return Err(
                "TypeError: Cannot read properties of undefined (reading 'trim')".to_string(),
            );
        }
    };

    let secret = js_trim(raw_secret);
    if secret.encode_utf16().count() < MIN_ADMIN_INTERNAL_SECRET_LENGTH {
        return Err(format!(
            "AUTH_ENCRYPTION_KEY must be at least {MIN_ADMIN_INTERNAL_SECRET_LENGTH} characters to sign admin handoff tokens."
        ));
    }

    let now_sec_val: Value = match obj.get("nowEpochSec") {
        Some(v) if !is_nullish(v) => v.clone(),
        _ => {
            let secs = (pinned::now_ms() / 1000.0).floor() as u64;
            Value::from(secs)
        }
    };

    let nonce_val: Value = match obj.get("nonce") {
        Some(v) if !is_nullish(v) => v.clone(),
        _ => {
            let mut bytes = [0u8; 16];
            getrandom::getrandom(&mut bytes).map_err(|e| e.to_string())?;
            Value::String(hex::encode(bytes))
        }
    };

    let mut payload = Map::new();
    if let Some(sub) = obj.get("sub").and_then(json_stringify_sanitize) {
        payload.insert("sub".to_string(), sub);
    }
    if let Some(email) = obj.get("email").and_then(json_stringify_sanitize) {
        payload.insert("email".to_string(), email);
    }
    if let Some(display_name) = obj.get("displayName").and_then(json_stringify_sanitize) {
        payload.insert("displayName".to_string(), display_name);
    }
    payload.insert("role".to_string(), Value::String("admin".to_string()));
    if let Some(nonce) = json_stringify_sanitize(&nonce_val) {
        payload.insert("nonce".to_string(), nonce);
    }

    let iat_val = json_stringify_sanitize(&now_sec_val).unwrap_or(Value::Null);
    payload.insert("iat".to_string(), iat_val);

    let exp_val = match parse_js_number_opt(&now_sec_val) {
        Some(n) => {
            let exp = n + ADMIN_HANDOFF_TTL_SEC;
            if !exp.is_finite() {
                Value::Null
            } else if exp == 0.0 {
                serde_json::json!(0)
            } else if exp.fract() == 0.0 && exp.abs() <= 9_007_199_254_740_991.0 {
                serde_json::json!(exp as i64)
            } else {
                serde_json::json!(exp)
            }
        }
        None => Value::Null,
    };
    payload.insert("exp".to_string(), exp_val);

    let json_str = serde_json::to_string(&Value::Object(payload)).map_err(|e| e.to_string())?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(json_str.as_bytes());

    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|e| e.to_string())?;
    mac.update(payload_b64.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    Ok(format!("{payload_b64}.{sig_b64}"))
}

/// Port of `hashAdminSessionToken` (`packages/server-core/src/admin-handoff.ts:179`).
pub fn hash_admin_session_token(raw_token: String) -> Result<String, String> {
    let digest = Sha256::digest(raw_token.as_bytes());
    Ok(hex::encode(digest))
}

/// Port of `extractAdminSessionCookie` (`packages/server-core/src/admin-handoff.ts:183`).
pub fn extract_admin_session_cookie(
    cookie_header: Option<String>,
) -> Result<Option<String>, String> {
    let Some(header) = cookie_header else {
        return Ok(None);
    };
    if header.is_empty() {
        return Ok(None);
    }

    let mut map: HashMap<&str, String> = HashMap::new();
    for part in header.split(';') {
        let Some(idx) = part.find('=') else {
            continue;
        };
        if idx == 0 {
            continue;
        }
        let key = js_trim(&part[..idx]);
        let val = js_trim(&part[idx + 1..]);
        if key.is_empty() || val.is_empty() {
            continue;
        }
        let decoded = decode_uri_component(val).unwrap_or_else(|| val.to_string());
        map.insert(key, decoded);
    }

    Ok(map
        .get(ADMIN_PROD_SESSION_COOKIE_NAME)
        .or_else(|| map.get(ADMIN_DEV_SESSION_COOKIE_NAME))
        .cloned())
}
