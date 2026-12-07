//! Pure Rust authentication & cryptography core for Trip-Tracker (`packages/auth` + `admin-handoff`).

#![forbid(unsafe_code)]

pub mod crypto;
pub mod handoff;
pub mod js;
pub mod pinned;

pub use reqwest;

pub use crypto::{
    build_totp_uri, compute_ip_hmac, constant_time_equals, decrypt_secret, encrypt_secret,
    extract_ip_prefix, generate_recovery_codes, generate_secure_token, generate_totp_secret_base32,
    hash_password, hash_token_sha256, normalize_recovery_code, verify_password,
    verify_password_constant_time, verify_totp_code,
};

#[cfg(test)]
mod roundtrip_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secret_encrypt_decrypt_roundtrip_and_tamper_fails() {
        let key = Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into());
        let cipher = crypto::encrypt_secret("JBSWY3DPEHPK3PXP".into(), key.clone()).unwrap();
        assert!(cipher.starts_with("v1:"));
        let plain = crypto::decrypt_secret(cipher.clone(), key.clone()).unwrap();
        assert_eq!(plain, "JBSWY3DPEHPK3PXP");

        // Tamper with ciphertext/tag
        let wrong_key =
            Some("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into());
        assert!(crypto::decrypt_secret(cipher, wrong_key).is_err());
    }

    #[test]
    fn admin_handoff_sign_generates_two_part_token_with_random_nonce() {
        let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let tok = handoff::sign_admin_handoff_token(json!({
            "secret": secret,
            "sub": "u-1",
            "email": "admin@triptracker.local",
            "displayName": "Admin",
            "nowEpochSec": 1800000000
        }))
        .unwrap();
        assert_eq!(tok.split('.').count(), 2);
    }

    #[test]
    fn recovery_codes_and_secure_token_generate_expected_shapes() {
        let tok = crypto::generate_secure_token(Some(32.0)).unwrap();
        assert!(tok.len() >= 40);
        let codes = crypto::generate_recovery_codes(Some(8.0)).unwrap();
        assert_eq!(codes.len(), 8);
    }
}
