//! Cryptographic primitives for `postiz-my`.
//!
//! - Mandatory AES-256-GCM encryption at rest (`v1:<base64(nonce12 || ciphertext)>`)
//! - PBKDF2-HMAC-SHA256 password hashing (100,000 iterations, 16-byte CSPRNG salt, constant-time compare)
//! - Domain-separated HS256 JWT tokens preventing cross-purpose token confusion (GHSA-fw23-6gv6-pr5p)
//! - SHA-256 hex digest, constant-time HMAC-SHA256 webhook signatures
//! - RFC 9562 UUIDv7 generator and CSPRNG token/API-key/short-code generators

use crate::ports::AppError;
use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

const ENC_PREFIX_V1: &str = "v1:";
#[cfg(not(target_arch = "wasm32"))]
const PBKDF2_ITERATIONS: u32 = 100_000;
/// Cloudflare Workers Free enforces a 10ms CPU limit per request; 10,000 PBKDF2-HMAC-SHA256
/// iterations keeps password hashing/verification within Free-tier Wasm CPU budgets while
/// matching the minimum verified floor in `verify_password`.
#[cfg(target_arch = "wasm32")]
const PBKDF2_ITERATIONS: u32 = 10_000;
const PBKDF2_PREFIX: &str = "pbkdf2_sha256";

pub const DOMAIN_SESSION: &str = "session";
pub const DOMAIN_PASSWORD_RESET: &str = "password_reset";
pub const DOMAIN_INVITE: &str = "org_invite";
pub const DOMAIN_REVIEW: &str = "client_review";

/// Parse a 32-byte `MASTER_KEY` from 64-char hex or base64 (standard or URL-safe).
pub fn parse_master_key(raw: &str) -> Result<[u8; 32], AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Internal("MASTER_KEY is empty".into()));
    }

    if trimmed.len() == 64 {
        if let Ok(bytes) = hex::decode(trimmed) {
            if bytes.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
    }

    if let Ok(bytes) = STANDARD.decode(trimmed) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Ok(key);
        }
    }

    if let Ok(bytes) = URL_SAFE_NO_PAD.decode(trimmed) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Ok(key);
        }
    }

    Err(AppError::Internal(
        "MASTER_KEY must be a 32-byte random key encoded as 64 hex chars or base64".into(),
    ))
}

/// Fill a buffer with cryptographically secure random bytes.
pub fn random_bytes(buf: &mut [u8]) -> Result<(), AppError> {
    getrandom::getrandom(buf).map_err(|e| AppError::Internal(format!("CSPRNG failure: {e}")))
}

/// Generate a fresh random 32-byte key (for development auto-generation or tests).
pub fn generate_master_key() -> Result<[u8; 32], AppError> {
    let mut key = [0u8; 32];
    random_bytes(&mut key)?;
    Ok(key)
}

/// Encrypt a secret using AES-256-GCM with a fresh 12-byte CSPRNG nonce.
/// Output format: `v1:<base64(nonce_12 || ciphertext_with_tag)>`.
pub fn encrypt_secret(key: &[u8; 32], plaintext: &str) -> Result<String, AppError> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| AppError::Internal(format!("AES-256-GCM init error: {e}")))?;

    let mut nonce_bytes = [0u8; 12];
    random_bytes(&mut nonce_bytes)?;
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| AppError::Internal(format!("AES-256-GCM encrypt error: {e}")))?;

    let mut payload = Vec::with_capacity(12 + ciphertext.len());
    payload.extend_from_slice(&nonce_bytes);
    payload.extend_from_slice(&ciphertext);

    Ok(format!("{ENC_PREFIX_V1}{}", STANDARD.encode(payload)))
}

/// Decrypt an AES-256-GCM secret produced by `encrypt_secret`.
pub fn decrypt_secret(key: &[u8; 32], encoded: &str) -> Result<String, AppError> {
    let b64 = encoded
        .strip_prefix(ENC_PREFIX_V1)
        .ok_or_else(|| AppError::Internal("Unsupported or corrupted secret envelope".into()))?;

    let payload = STANDARD
        .decode(b64)
        .map_err(|_| AppError::Internal("Invalid base64 in encrypted secret".into()))?;

    if payload.len() < 12 + 16 {
        return Err(AppError::Internal(
            "Encrypted secret payload is truncated".into(),
        ));
    }

    let (nonce_bytes, ciphertext) = payload.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| AppError::Internal(format!("AES-256-GCM init error: {e}")))?;

    let plaintext = cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ciphertext)
        .map_err(|_| {
            AppError::Internal(
                "Failed to decrypt secret (invalid key or tampered ciphertext)".into(),
            )
        })?;

    String::from_utf8(plaintext)
        .map_err(|_| AppError::Internal("Decrypted secret is not valid UTF-8".into()))
}

/// Hash a password with PBKDF2-HMAC-SHA256 (100,000 iterations, 16-byte CSPRNG salt).
/// Output format: `pbkdf2_sha256$100000$<base64_salt>$<base64_dk>`.
pub fn hash_password(password: &str) -> Result<String, AppError> {
    if password.is_empty() {
        return Err(AppError::BadRequest("Password cannot be empty".into()));
    }

    let mut salt = [0u8; 16];
    random_bytes(&mut salt)?;

    let mut dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut dk);

    Ok(format!(
        "{PBKDF2_PREFIX}${PBKDF2_ITERATIONS}${}${}",
        URL_SAFE_NO_PAD.encode(salt),
        URL_SAFE_NO_PAD.encode(dk)
    ))
}

/// Constant-time PBKDF2-HMAC-SHA256 password verification.
pub fn verify_password(password: &str, stored_hash: &str) -> bool {
    let parts: Vec<&str> = stored_hash.split('$').collect();
    if parts.len() != 4 || parts[0] != PBKDF2_PREFIX {
        return false;
    }

    let iterations: u32 = match parts[1].parse() {
        Ok(i) if (10_000..=2_000_000).contains(&i) => i,
        _ => return false,
    };

    let salt = match URL_SAFE_NO_PAD.decode(parts[2]) {
        Ok(s) if s.len() >= 8 => s,
        _ => return false,
    };

    let expected_dk = match URL_SAFE_NO_PAD.decode(parts[3]) {
        Ok(d) if d.len() == 32 => d,
        _ => return false,
    };

    let mut computed_dk = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut computed_dk);

    bool::from(computed_dk.ct_eq(&expected_dk))
}

/// Derive a domain-separated HS256 signing key so tokens signed for one domain
/// (e.g., password reset or review link) can NEVER verify under another domain
/// (e.g., session auth). Fixes GHSA-fw23-6gv6-pr5p.
fn derive_domain_key(master_key: &[u8; 32], domain: &str) -> [u8; 32] {
    let mut mac =
        <HmacSha256 as Mac>::new_from_slice(master_key).expect("HMAC accepts any key length");
    mac.update(b"postiz-my:jwt:domain:v1:");
    mac.update(domain.as_bytes());
    let result = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

/// Sign a domain-separated HS256 JWT token with `iat`, `exp`, and `dom` claims.
pub fn sign_token(
    master_key: &[u8; 32],
    domain: &str,
    claims: &Value,
    ttl_secs: i64,
    now_unix: i64,
) -> Result<String, AppError> {
    let header_json = json!({
        "alg": "HS256",
        "typ": "JWT",
        "dom": domain,
    });

    let mut payload_obj = match claims {
        Value::Object(map) => map.clone(),
        _ => {
            return Err(AppError::Internal(
                "JWT claims must be a JSON object".into(),
            ))
        }
    };
    payload_obj.insert("dom".into(), Value::String(domain.to_string()));
    payload_obj.insert("iat".into(), json!(now_unix));
    payload_obj.insert("exp".into(), json!(now_unix + ttl_secs));

    let header_b64 = URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(&header_json).map_err(|e| AppError::Internal(e.to_string()))?);
    let payload_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&Value::Object(payload_obj))
            .map_err(|e| AppError::Internal(e.to_string()))?,
    );
    let signing_input = format!("{header_b64}.{payload_b64}");

    let domain_key = derive_domain_key(master_key, domain);
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&domain_key)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());

    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Verify a domain-separated HS256 JWT token in constant time, validating
/// algorithm, domain separation, and expiry against `now_unix`.
pub fn verify_token(
    master_key: &[u8; 32],
    expected_domain: &str,
    token: &str,
    now_unix: i64,
) -> Result<Value, AppError> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(AppError::Unauthorized("Malformed token".into()));
    }

    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let provided_sig = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|_| AppError::Unauthorized("Invalid token signature encoding".into()))?;

    let domain_key = derive_domain_key(master_key, expected_domain);
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&domain_key)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    mac.update(signing_input.as_bytes());
    let expected_sig = mac.finalize().into_bytes();

    if provided_sig.len() != expected_sig.len()
        || !bool::from(provided_sig.as_slice().ct_eq(expected_sig.as_slice()))
    {
        return Err(AppError::Unauthorized("Invalid token signature".into()));
    }

    let header_bytes = URL_SAFE_NO_PAD
        .decode(parts[0])
        .map_err(|_| AppError::Unauthorized("Invalid token header".into()))?;
    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| AppError::Unauthorized("Invalid token header JSON".into()))?;

    if header.get("alg").and_then(|v| v.as_str()) != Some("HS256") {
        return Err(AppError::Unauthorized("Unsupported token algorithm".into()));
    }
    if header.get("dom").and_then(|v| v.as_str()) != Some(expected_domain) {
        return Err(AppError::Unauthorized("Token domain mismatch".into()));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| AppError::Unauthorized("Invalid token payload".into()))?;
    let payload: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| AppError::Unauthorized("Invalid token payload JSON".into()))?;

    if payload.get("dom").and_then(|v| v.as_str()) != Some(expected_domain) {
        return Err(AppError::Unauthorized("Token domain claim mismatch".into()));
    }

    let exp = payload
        .get("exp")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| AppError::Unauthorized("Token missing exp claim".into()))?;

    if now_unix >= exp {
        return Err(AppError::Unauthorized("Token expired".into()));
    }

    Ok(payload)
}

/// Compute lowercase hexadecimal SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Compute HMAC-SHA256 webhook signature header value (`sha256=<hex>`).
pub fn sign_webhook_payload(secret: &str, payload: &[u8]) -> String {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .expect("HMAC accepts any key length");
    mac.update(payload);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Verify an HMAC-SHA256 signature (accepts raw hex or `sha256=<hex>`) in constant time.
pub fn verify_hmac_hex(secret: &str, payload: &[u8], provided: &str) -> bool {
    let trimmed = provided.trim();
    let hex_part = trimmed.strip_prefix("sha256=").unwrap_or(trimmed);
    let provided_bytes = match hex::decode(hex_part) {
        Ok(b) if b.len() == 32 => b,
        _ => return false,
    };

    let mut mac = match <HmacSha256 as Mac>::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(payload);
    let expected = mac.finalize().into_bytes();

    bool::from(provided_bytes.as_slice().ct_eq(expected.as_slice()))
}

/// Generate a lexicographically sortable RFC 9562 UUIDv7 string using `now_unix_ms`
/// and 74 bits of CSPRNG entropy from `getrandom`.
pub fn new_uuid_v7(now_unix_ms: i64) -> String {
    let ts = (now_unix_ms.max(0) as u64) & 0x0000_FFFF_FFFF_FFFF;
    let mut rand_bytes = [0u8; 10];
    let _ = getrandom::getrandom(&mut rand_bytes);

    let mut b = [0u8; 16];
    b[0] = ((ts >> 40) & 0xFF) as u8;
    b[1] = ((ts >> 32) & 0xFF) as u8;
    b[2] = ((ts >> 24) & 0xFF) as u8;
    b[3] = ((ts >> 16) & 0xFF) as u8;
    b[4] = ((ts >> 8) & 0xFF) as u8;
    b[5] = (ts & 0xFF) as u8;

    // Version 7 (0111xxxx)
    b[6] = 0x70 | (rand_bytes[0] & 0x0F);
    b[7] = rand_bytes[1];

    // Variant 10xxxxxx
    b[8] = 0x80 | (rand_bytes[2] & 0x3F);
    b[9..16].copy_from_slice(&rand_bytes[3..10]);

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Generate a CSPRNG organization API key.
/// Returns `(plaintext_key, display_prefix, sha256_hash)`.
pub fn generate_api_key() -> Result<(String, String, String), AppError> {
    let mut raw = [0u8; 32];
    random_bytes(&mut raw)?;
    let body = URL_SAFE_NO_PAD.encode(raw);
    let plaintext = format!("pstz_{body}");
    let prefix = plaintext.chars().take(12).collect::<String>();
    let hash = sha256_hex(plaintext.as_bytes());
    Ok((plaintext, prefix, hash))
}

/// Generate an opaque CSPRNG URL-safe token (e.g., review links, invitations).
pub fn generate_opaque_token(num_bytes: usize) -> Result<String, AppError> {
    let mut raw = vec![0u8; num_bytes];
    random_bytes(&mut raw)?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

/// Generate a CSPRNG alphanumeric short link code (unambiguous base58-like alphabet).
pub fn generate_short_code(len: usize) -> Result<String, AppError> {
    const ALPHABET: &[u8] = b"23456789abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ";
    let mut raw = vec![0u8; len];
    random_bytes(&mut raw)?;
    let out: String = raw
        .into_iter()
        .map(|b| ALPHABET[(b as usize) % ALPHABET.len()] as char)
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_roundtrip_and_tamper_detection() {
        let key = generate_master_key().unwrap();
        let secret = "oauth_access_token_super_secret_12345";
        let enc1 = encrypt_secret(&key, secret).unwrap();
        let enc2 = encrypt_secret(&key, secret).unwrap();

        assert!(enc1.starts_with("v1:"));
        assert_ne!(
            enc1, enc2,
            "fresh random nonces must produce distinct ciphertexts"
        );
        assert_eq!(decrypt_secret(&key, &enc1).unwrap(), secret);
        assert_eq!(decrypt_secret(&key, &enc2).unwrap(), secret);

        // Wrong key must fail
        let other_key = generate_master_key().unwrap();
        assert!(decrypt_secret(&other_key, &enc1).is_err());

        // Tampered ciphertext must fail
        let mut tampered = enc1.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(decrypt_secret(&key, &tampered).is_err());
    }

    #[test]
    fn pbkdf2_password_hash_and_verify() {
        let hash = hash_password("CorrectHorseBatteryStaple!").unwrap();
        assert!(hash.starts_with("pbkdf2_sha256$100000$"));
        assert!(verify_password("CorrectHorseBatteryStaple!", &hash));
        assert!(!verify_password("wrong-password", &hash));
        assert!(!verify_password("", &hash));
    }

    #[test]
    fn domain_separated_jwt_prevents_cross_domain_forgery() {
        let key = generate_master_key().unwrap();
        let now = 1_750_000_000;
        let claims = json!({ "sub": "user-123", "email": "alice@example.com" });

        let reset_token = sign_token(&key, DOMAIN_PASSWORD_RESET, &claims, 900, now).unwrap();

        // Valid under its own domain
        let verified = verify_token(&key, DOMAIN_PASSWORD_RESET, &reset_token, now + 10).unwrap();
        assert_eq!(verified["sub"], "user-123");

        // MUST fail under session domain (GHSA-fw23-6gv6-pr5p)
        assert!(verify_token(&key, DOMAIN_SESSION, &reset_token, now + 10).is_err());

        // MUST fail after expiry
        assert!(verify_token(&key, DOMAIN_PASSWORD_RESET, &reset_token, now + 901).is_err());
    }

    #[test]
    fn webhook_hmac_verification() {
        let sig = sign_webhook_payload("whsec_test_123", br#"{"event":"post.published"}"#);
        assert!(sig.starts_with("sha256="));
        assert!(verify_hmac_hex(
            "whsec_test_123",
            br#"{"event":"post.published"}"#,
            &sig
        ));
        assert!(!verify_hmac_hex(
            "whsec_wrong",
            br#"{"event":"post.published"}"#,
            &sig
        ));
        assert!(!verify_hmac_hex(
            "whsec_test_123",
            br#"{"event":"tampered"}"#,
            &sig
        ));
    }

    #[test]
    fn uuidv7_is_sortable_and_valid_format() {
        let id1 = new_uuid_v7(1_750_000_000_000);
        let id2 = new_uuid_v7(1_750_000_000_050);
        assert_eq!(id1.len(), 36);
        assert_eq!(&id1[14..15], "7");
        assert!(id1 < id2);
    }
}
