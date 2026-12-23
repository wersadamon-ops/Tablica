use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::crypto::constant_time_eq;
use crate::SharedError;

type HmacSha256 = Hmac<Sha256>;

const PASSWORD_ROUNDS: u32 = 10_000;

/// Zwraca aktualny czas UTC w milisekundach od epoki Unix.
pub fn now_epoch_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Zwraca aktualny czas UTC w sekundach od epoki Unix.
pub fn now_epoch_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Generuje kryptograficznie bezpieczny losowy ciąg znaków hex o zadanej liczbie bajtów entropii.
pub fn generate_random_hex(byte_len: usize) -> String {
    let safe_len = byte_len.clamp(8, 256);
    let mut buf = vec![0u8; safe_len];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Wylicza podpis HMAC-SHA256 uwierzytelniający agenta względem serwera.
pub fn compute_agent_hmac(
    psk: &str,
    station_id: &str,
    nonce: &str,
    timestamp_ms: i64,
) -> Result<String, SharedError> {
    if psk.is_empty() {
        return Err(SharedError::Crypto("Pusty klucz PSK".to_string()));
    }
    let mut mac = HmacSha256::new_from_slice(psk.as_bytes())
        .map_err(|e| SharedError::Crypto(e.to_string()))?;
    let payload = format!("{station_id}|{nonce}|{timestamp_ms}");
    mac.update(payload.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Weryfikuje podpis HMAC-SHA256 agenta z kontrolą okna czasowego przeciwko replay attacks.
pub fn verify_agent_hmac(
    psk: &str,
    station_id: &str,
    nonce: &str,
    timestamp_ms: i64,
    now_ms: i64,
    max_skew_ms: i64,
    signature_hex: &str,
) -> bool {
    if (now_ms - timestamp_ms).abs() > max_skew_ms {
        return false;
    }
    let Ok(expected) = compute_agent_hmac(psk, station_id, nonce, timestamp_ms) else {
        return false;
    };
    let clean_sig = signature_hex.trim().to_ascii_lowercase();
    constant_time_eq(expected.as_bytes(), clean_sig.as_bytes())
}

fn derive_salted_key(secret: &str, salt: &[u8]) -> Result<Vec<u8>, SharedError> {
    let mut current = Vec::from(salt);
    for _ in 0..PASSWORD_ROUNDS {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
            .map_err(|e| SharedError::Crypto(e.to_string()))?;
        mac.update(&current);
        current = mac.finalize().into_bytes().to_vec();
    }
    Ok(current)
}

/// Tworzy bezpieczny hash hasła/PIN-u z losową 16-bajtową solą i rozciąganiem klucza.
pub fn hash_secret(secret: &str) -> Result<String, SharedError> {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let derived = derive_salted_key(secret, &salt)?;
    Ok(format!(
        "hmacsha256${}${}",
        hex::encode(salt),
        hex::encode(derived)
    ))
}

/// Weryfikuje hasło lub PIN względem zapisanego hasha `hmacsha256$<salt>$<hash>`.
pub fn verify_secret(secret: &str, stored_hash: &str) -> bool {
    let parts: Vec<&str> = stored_hash.split('$').collect();
    if parts.len() != 3 || parts[0] != "hmacsha256" {
        return false;
    }
    let Ok(salt) = hex::decode(parts[1]) else {
        return false;
    };
    let Ok(expected) = hex::decode(parts[2]) else {
        return false;
    };
    let Ok(actual) = derive_salted_key(secret, &salt) else {
        return false;
    };
    constant_time_eq(&actual, &expected)
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionClaims {
    sub: String,
    exp: i64,
}

/// Wystawia podpisany token sesji panelu nauczyciela (format `hex(json).hex(hmac)`).
pub fn issue_session_token(
    secret: &str,
    subject: &str,
    ttl_secs: i64,
    now_epoch_secs: i64,
) -> Result<String, SharedError> {
    if secret.is_empty() {
        return Err(SharedError::Crypto("Pusty sekret sesji".to_string()));
    }
    let claims = SessionClaims {
        sub: subject.to_string(),
        exp: now_epoch_secs.saturating_add(ttl_secs),
    };
    let json_bytes =
        serde_json::to_vec(&claims).map_err(|e| SharedError::Serialization(e.to_string()))?;
    let payload_hex = hex::encode(&json_bytes);
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| SharedError::Crypto(e.to_string()))?;
    mac.update(payload_hex.as_bytes());
    let sig_hex = hex::encode(mac.finalize().into_bytes());
    Ok(format!("{payload_hex}.{sig_hex}"))
}

/// Weryfikuje podpis oraz czas ważności tokena sesji i zwraca podmiot (`sub`).
pub fn verify_session_token(secret: &str, token: &str, now_epoch_secs: i64) -> Option<String> {
    let (payload_hex, sig_hex) = token.split_once('.')?;
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(payload_hex.as_bytes());
    let expected_sig = hex::encode(mac.finalize().into_bytes());
    if !constant_time_eq(
        expected_sig.as_bytes(),
        sig_hex.trim().to_ascii_lowercase().as_bytes(),
    ) {
        return None;
    }
    let payload_bytes = hex::decode(payload_hex).ok()?;
    let claims: SessionClaims = serde_json::from_slice(&payload_bytes).ok()?;
    if claims.exp < now_epoch_secs {
        return None;
    }
    Some(claims.sub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_hmac_roundtrip_and_skew_check() {
        let psk = generate_random_hex(32);
        let nonce = generate_random_hex(16);
        let ts = 1_700_000_000_000i64;
        let sig = compute_agent_hmac(&psk, "stanowisko_01", &nonce, ts).expect("hmac");
        assert!(verify_agent_hmac(
            &psk,
            "stanowisko_01",
            &nonce,
            ts,
            ts + 1500,
            60_000,
            &sig
        ));
        assert!(!verify_agent_hmac(
            &psk,
            "stanowisko_02",
            &nonce,
            ts,
            ts + 1500,
            60_000,
            &sig
        ));
        assert!(!verify_agent_hmac(
            &psk,
            "stanowisko_01",
            &nonce,
            ts,
            ts + 120_000,
            60_000,
            &sig
        ));
    }

    #[test]
    fn password_and_session_tokens() {
        let hashed = hash_secret("SekretSzkoly123!").expect("hash");
        assert!(verify_secret("SekretSzkoly123!", &hashed));
        assert!(!verify_secret("bledne", &hashed));

        let secret = generate_random_hex(32);
        let tok = issue_session_token(&secret, "nauczyciel", 3600, 10_000).expect("token");
        assert_eq!(
            verify_session_token(&secret, &tok, 10_500).as_deref(),
            Some("nauczyciel")
        );
        assert_eq!(verify_session_token(&secret, &tok, 14_000), None);
        assert_eq!(verify_session_token("wrong", &tok, 10_500), None);
    }
}
