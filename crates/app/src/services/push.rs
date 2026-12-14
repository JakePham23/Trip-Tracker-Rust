use std::sync::OnceLock;
use std::time::Duration;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::stream::{self, StreamExt};
use hkdf::Hkdf;
use rand::RngCore;
use reqwest::StatusCode;
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde::Serialize;
use sha2::Sha256;
use sqlx::{PgPool, Row};
use url::Url;

static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static VAPID_WARN_ONCE: OnceLock<()> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
pub struct PushPayload {
    pub title: String,
    pub body: String,
    pub url: String,
    pub tag: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PushDeliveryReport {
    pub attempted: usize,
    pub delivered: usize,
    pub pruned: usize,
}

#[derive(Debug, Clone)]
struct PushSubscriptionRow {
    id: String,
    endpoint: String,
    p256dh: String,
    auth: String,
}

#[derive(Debug, Clone)]
pub struct VapidConfig {
    pub public_key_b64: String,
    pub public_key_bytes: [u8; 65],
    pub private_key_bytes: [u8; 32],
    pub subject: String,
}

pub struct WebPushClient {
    http: reqwest::Client,
    vapid: VapidConfig,
}

fn shared_http_client() -> reqwest::Client {
    HTTP_CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(8))
                .build()
                .expect("failed to build reqwest Web Push client")
        })
        .clone()
}

fn decode_b64url_flexible(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim().trim_end_matches('=');
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .map_err(|e| format!("invalid base64url: {e}"))
}

impl VapidConfig {
    pub fn from_env() -> Option<Self> {
        let pub_raw = std::env::var("VAPID_PUBLIC_KEY").unwrap_or_default();
        let priv_raw = std::env::var("VAPID_PRIVATE_KEY").unwrap_or_default();
        let subject_raw = std::env::var("VAPID_SUBJECT").unwrap_or_default();

        match Self::parse(&pub_raw, &priv_raw, &subject_raw) {
            Ok(cfg) => Some(cfg),
            Err(reason) => {
                VAPID_WARN_ONCE.get_or_init(|| {
                    tracing::warn!(reason = %reason, "Web Push disabled: VAPID config missing or invalid");
                });
                None
            }
        }
    }

    pub fn parse(pub_raw: &str, priv_raw: &str, subject_raw: &str) -> Result<Self, String> {
        let pub_trimmed = pub_raw.trim().trim_end_matches('=');
        let priv_trimmed = priv_raw.trim().trim_end_matches('=');
        let subject = subject_raw.trim().to_string();

        if pub_trimmed.is_empty() || priv_trimmed.is_empty() || subject.is_empty() {
            return Err("VAPID_PUBLIC_KEY, VAPID_PRIVATE_KEY, or VAPID_SUBJECT is empty".into());
        }
        if !subject.starts_with("mailto:") && !subject.starts_with("https://") {
            return Err("VAPID_SUBJECT must start with mailto: or https://".into());
        }

        let pub_vec = decode_b64url_flexible(pub_trimmed)?;
        if pub_vec.len() != 65 || pub_vec[0] != 0x04 {
            return Err(format!(
                "VAPID_PUBLIC_KEY must decode to 65-byte uncompressed P-256 point (got {} bytes)",
                pub_vec.len()
            ));
        }
        let mut public_key_bytes = [0u8; 65];
        public_key_bytes.copy_from_slice(&pub_vec);

        let priv_vec = decode_b64url_flexible(priv_trimmed)?;
        if priv_vec.len() != 32 {
            return Err(format!(
                "VAPID_PRIVATE_KEY must decode to 32-byte P-256 scalar (got {} bytes)",
                priv_vec.len()
            ));
        }
        let mut private_key_bytes = [0u8; 32];
        private_key_bytes.copy_from_slice(&priv_vec);

        Ok(Self {
            public_key_b64: URL_SAFE_NO_PAD.encode(public_key_bytes),
            public_key_bytes,
            private_key_bytes,
            subject,
        })
    }
}

impl WebPushClient {
    pub fn from_env() -> Option<Self> {
        let vapid = VapidConfig::from_env()?;
        Some(Self {
            http: shared_http_client(),
            vapid,
        })
    }

    pub fn with_vapid(vapid: VapidConfig) -> Self {
        Self {
            http: shared_http_client(),
            vapid,
        }
    }

    /// Builds an RFC 8292 ES256 VAPID JWT for the target push endpoint origin.
    pub fn build_vapid_jwt(&self, endpoint: &str, now_secs: u64) -> Result<String, String> {
        let parsed = Url::parse(endpoint).map_err(|e| format!("invalid endpoint URL: {e}"))?;
        let scheme = parsed.scheme();
        let host = parsed
            .host_str()
            .ok_or_else(|| "endpoint URL missing host".to_string())?;
        let aud = match parsed.port() {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        };

        let header_json = r#"{"typ":"JWT","alg":"ES256"}"#;
        let claims_json = serde_json::json!({
            "aud": aud,
            "exp": now_secs + 12 * 3600,
            "sub": self.vapid.subject,
        })
        .to_string();

        let header_b64 = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.as_bytes());
        let signing_input = format!("{header_b64}.{claims_b64}");

        let rng = SystemRandom::new();
        let key_pair = EcdsaKeyPair::from_private_key_and_public_key(
            &ECDSA_P256_SHA256_FIXED_SIGNING,
            &self.vapid.private_key_bytes,
            &self.vapid.public_key_bytes,
            &rng,
        )
        .map_err(|_| "invalid VAPID P-256 key pair".to_string())?;

        let sig = key_pair
            .sign(&rng, signing_input.as_bytes())
            .map_err(|_| "VAPID JWT signing failed".to_string())?;
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());

        Ok(format!("{signing_input}.{sig_b64}"))
    }

    /// Encrypts payload bytes per RFC 8291 (`aes128gcm` content coding).
    pub fn encrypt_rfc8291(
        ua_public_b64: &str,
        auth_secret_b64: &str,
        plaintext: &[u8],
    ) -> Result<Vec<u8>, String> {
        let ua_public = decode_b64url_flexible(ua_public_b64)?;
        if ua_public.len() != 65 || ua_public[0] != 0x04 {
            return Err("subscription p256dh must be 65-byte uncompressed P-256 point".into());
        }
        let auth_secret = decode_b64url_flexible(auth_secret_b64)?;
        if auth_secret.len() != 16 {
            return Err("subscription auth secret must be 16 bytes".into());
        }

        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);

        let rng = SystemRandom::new();
        let eph_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
            .map_err(|_| "failed to generate ephemeral P-256 key".to_string())?;
        let as_pub = eph_priv
            .compute_public_key()
            .map_err(|_| "failed to compute ephemeral public key".to_string())?;
        let as_pub_bytes = as_pub.as_ref();
        if as_pub_bytes.len() != 65 {
            return Err("unexpected ephemeral public key length".into());
        }
        let mut as_pub_arr = [0u8; 65];
        as_pub_arr.copy_from_slice(as_pub_bytes);

        let peer_key = UnparsedPublicKey::new(&ECDH_P256, &ua_public);
        let ikm_result: Result<[u8; 32], String> =
            agreement::agree_ephemeral(eph_priv, &peer_key, |shared_secret| {
                let hkdf_auth = Hkdf::<Sha256>::new(Some(&auth_secret), shared_secret);
                let mut key_info = Vec::with_capacity(14 + 65 + 65);
                key_info.extend_from_slice(b"WebPush: info\x00");
                key_info.extend_from_slice(&ua_public);
                key_info.extend_from_slice(&as_pub_arr);

                let mut ikm = [0u8; 32];
                hkdf_auth
                    .expand(&key_info, &mut ikm)
                    .map_err(|_| "HKDF-Expand key_info failed".to_string())?;
                Ok(ikm)
            })
            .map_err(|_| "ECDH key agreement failed".to_string())?;

        let ikm = ikm_result?;
        let hkdf_content = Hkdf::<Sha256>::new(Some(&salt), &ikm);

        let mut cek = [0u8; 16];
        hkdf_content
            .expand(b"Content-Encoding: aes128gcm\x00", &mut cek)
            .map_err(|_| "HKDF-Expand CEK failed".to_string())?;

        let mut nonce_bytes = [0u8; 12];
        hkdf_content
            .expand(b"Content-Encoding: nonce\x00", &mut nonce_bytes)
            .map_err(|_| "HKDF-Expand nonce failed".to_string())?;

        let mut padded = Vec::with_capacity(plaintext.len() + 1);
        padded.extend_from_slice(plaintext);
        padded.push(0x02);

        let cipher = Aes128Gcm::new_from_slice(&cek)
            .map_err(|_| "failed to initialize AES-128-GCM".to_string())?;
        let ciphertext = cipher
            .encrypt(Nonce::from_slice(&nonce_bytes), padded.as_slice())
            .map_err(|_| "AES-128-GCM encryption failed".to_string())?;

        let mut body = Vec::with_capacity(16 + 4 + 1 + 65 + ciphertext.len());
        body.extend_from_slice(&salt);
        body.extend_from_slice(&4096_u32.to_be_bytes());
        body.push(65_u8);
        body.extend_from_slice(&as_pub_arr);
        body.extend_from_slice(&ciphertext);
        Ok(body)
    }

    async fn send_single(
        &self,
        sub: &PushSubscriptionRow,
        payload_bytes: &[u8],
    ) -> DeliveryOutcome {
        let is_safe = crate::shared::is_safe_web_push_endpoint(&sub.endpoint);
        if !is_safe {
            return DeliveryOutcome::SkippedUnsafe;
        }

        let encrypted = match Self::encrypt_rfc8291(&sub.p256dh, &sub.auth, payload_bytes) {
            Ok(b) => b,
            Err(err) => {
                tracing::debug!(sub_id = %sub.id, error = %err, "push payload encryption failed");
                return DeliveryOutcome::Failed;
            }
        };

        let now_secs = chrono::Utc::now().timestamp().max(0) as u64;
        let jwt = match self.build_vapid_jwt(&sub.endpoint, now_secs) {
            Ok(j) => j,
            Err(err) => {
                tracing::debug!(sub_id = %sub.id, error = %err, "VAPID JWT build failed");
                return DeliveryOutcome::Failed;
            }
        };

        let auth_header = format!("vapid t={jwt}, k={}", self.vapid.public_key_b64);
        let resp = self
            .http
            .post(&sub.endpoint)
            .header("Authorization", auth_header)
            .header("TTL", "86400")
            .header("Content-Type", "application/octet-stream")
            .header("Content-Encoding", "aes128gcm")
            .body(encrypted)
            .send()
            .await;

        match resp {
            Ok(r) => {
                let status = r.status();
                if status.is_success() {
                    DeliveryOutcome::Delivered
                } else if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                    DeliveryOutcome::Gone
                } else {
                    tracing::debug!(
                        sub_id = %sub.id,
                        status = %status,
                        "web push non-2xx response (kept)"
                    );
                    DeliveryOutcome::Failed
                }
            }
            Err(err) => {
                tracing::debug!(sub_id = %sub.id, error = %err, "web push request error");
                DeliveryOutcome::Failed
            }
        }
    }

    async fn deliver_subscriptions(
        &self,
        pool: &PgPool,
        subs: Vec<PushSubscriptionRow>,
        payload: &PushPayload,
    ) -> PushDeliveryReport {
        if subs.is_empty() {
            return PushDeliveryReport::default();
        }
        let payload_bytes = match serde_json::to_vec(payload) {
            Ok(b) => b,
            Err(_) => return PushDeliveryReport::default(),
        };

        let attempted = subs.len();
        let results: Vec<(String, DeliveryOutcome)> = stream::iter(subs)
            .map(|sub| {
                let bytes_ref = &payload_bytes;
                async move {
                    let id = sub.id.clone();
                    let outcome = self.send_single(&sub, bytes_ref).await;
                    (id, outcome)
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;

        let mut delivered = 0_usize;
        let mut gone_ids: Vec<String> = Vec::new();
        for (id, outcome) in results {
            match outcome {
                DeliveryOutcome::Delivered => delivered += 1,
                DeliveryOutcome::Gone => gone_ids.push(id),
                DeliveryOutcome::Failed | DeliveryOutcome::SkippedUnsafe => {}
            }
        }

        let mut pruned = 0_usize;
        if !gone_ids.is_empty() {
            match sqlx::query("DELETE FROM push_subscriptions WHERE id = ANY($1::text[])")
                .bind(&gone_ids)
                .execute(pool)
                .await
            {
                Ok(r) => {
                    pruned = r.rows_affected() as usize;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to prune gone push subscriptions");
                }
            }
        }

        PushDeliveryReport {
            attempted,
            delivered,
            pruned,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryOutcome {
    Delivered,
    Gone,
    Failed,
    SkippedUnsafe,
}

pub async fn deliver_to_user(
    pool: &PgPool,
    user_id: &str,
    payload: &PushPayload,
) -> PushDeliveryReport {
    let Some(client) = WebPushClient::from_env() else {
        return PushDeliveryReport::default();
    };

    let rows =
        sqlx::query("SELECT id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    let subs: Vec<PushSubscriptionRow> = rows
        .into_iter()
        .filter_map(|r| {
            Some(PushSubscriptionRow {
                id: r.try_get("id").ok()?,
                endpoint: r.try_get("endpoint").ok()?,
                p256dh: r.try_get("p256dh").ok()?,
                auth: r.try_get("auth").ok()?,
            })
        })
        .collect();

    client.deliver_subscriptions(pool, subs, payload).await
}

pub async fn send_to_users(
    pool: &PgPool,
    user_ids: &[String],
    payload: &PushPayload,
) -> PushDeliveryReport {
    if user_ids.is_empty() {
        return PushDeliveryReport::default();
    }
    let Some(client) = WebPushClient::from_env() else {
        return PushDeliveryReport::default();
    };

    let rows = sqlx::query(
        "SELECT id, endpoint, p256dh, auth FROM push_subscriptions WHERE user_id = ANY($1::text[])",
    )
    .bind(user_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let subs: Vec<PushSubscriptionRow> = rows
        .into_iter()
        .filter_map(|r| {
            Some(PushSubscriptionRow {
                id: r.try_get("id").ok()?,
                endpoint: r.try_get("endpoint").ok()?,
                p256dh: r.try_get("p256dh").ok()?,
                auth: r.try_get("auth").ok()?,
            })
        })
        .collect();

    client.deliver_subscriptions(pool, subs, payload).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, KeyPair, UnparsedPublicKey};

    fn test_vapid_pair() -> (VapidConfig, [u8; 65]) {
        // Fixed deterministic test P-256 keypair generated via ring PKCS#8 or fixed scalar:
        // Use ring's generate_pkcs8 to get a valid P-256 keypair, or extract raw bytes.
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .expect("generate pkcs8");
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .expect("parse pkcs8");
        let pub_bytes: [u8; 65] = kp.public_key().as_ref().try_into().expect("65B pub");
        // Extract 32-byte private scalar from PKCS#8 v1 SEC1 layout (offset 36..68 in ring's P-256 pkcs8)
        let pkcs8_bytes = pkcs8.as_ref();
        // Find 0x04 0x20 (OCTET STRING len 32) inside SEC1 ECPrivateKey
        let mut priv_bytes = [0u8; 32];
        let mut found = false;
        for i in 0..pkcs8_bytes.len().saturating_sub(34) {
            if pkcs8_bytes[i] == 0x04 && pkcs8_bytes[i + 1] == 0x20 {
                priv_bytes.copy_from_slice(&pkcs8_bytes[i + 2..i + 34]);
                found = true;
                break;
            }
        }
        assert!(found, "failed to locate 32-byte private scalar in pkcs8");

        let cfg = VapidConfig::parse(
            &URL_SAFE_NO_PAD.encode(pub_bytes),
            &URL_SAFE_NO_PAD.encode(priv_bytes),
            "mailto:test@triptracker.local",
        )
        .expect("valid vapid config");
        (cfg, pub_bytes)
    }

    #[test]
    fn vapid_jwt_signs_and_verifies_es256() {
        let (cfg, pub_bytes) = test_vapid_pair();
        let client = WebPushClient::with_vapid(cfg);
        let jwt = client
            .build_vapid_jwt("https://fcm.googleapis.com/fcm/send/abc", 1_700_000_000)
            .expect("build jwt");
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);

        let header: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["alg"], "ES256");
        assert_eq!(header["typ"], "JWT");

        let claims: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://fcm.googleapis.com");
        assert_eq!(claims["sub"], "mailto:test@triptracker.local");
        assert_eq!(claims["exp"], 1_700_043_200);

        let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(sig_bytes.len(), 64);

        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let verifier = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &pub_bytes);
        verifier
            .verify(signing_input.as_bytes(), &sig_bytes)
            .expect("ES256 signature must verify");
    }

    #[test]
    fn rfc8291_encrypts_aes128gcm_frame() {
        let (_cfg, ua_pub) = test_vapid_pair();
        let auth = [0x42_u8; 16];
        let plaintext = br#"{"title":"Test","body":"Hello","url":"/trips","tag":"t1"}"#;

        let encrypted = WebPushClient::encrypt_rfc8291(
            &URL_SAFE_NO_PAD.encode(ua_pub),
            &URL_SAFE_NO_PAD.encode(auth),
            plaintext,
        )
        .expect("encrypt rfc8291");

        // Header: 16B salt + 4B rs (4096) + 1B idlen (65) + 65B ephemeral pubkey = 86 bytes
        assert!(encrypted.len() > 86 + plaintext.len() + 16);
        assert_eq!(&encrypted[16..20], &4096_u32.to_be_bytes());
        assert_eq!(encrypted[20], 65);
        assert_eq!(encrypted[21], 0x04);
    }

    #[test]
    fn vapid_config_rejects_missing_or_invalid() {
        assert!(VapidConfig::parse("", "abc", "mailto:a@b.c").is_err());
        assert!(VapidConfig::parse("abc", "def", "http://insecure.local").is_err());
    }
}
