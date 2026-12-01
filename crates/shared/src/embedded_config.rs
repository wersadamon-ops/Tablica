use sha2::{Digest, Sha256};

use crate::crypto::constant_time_eq;
use crate::model::AgentConfig;
use crate::SharedError;

const MAGIC: &[u8; 8] = b"TABCFG01";
const PAYLOAD_LEN_BYTES: usize = 4;
const SHA256_BYTES: usize = 32;
const TRAILER_FOOTER_LEN: usize = PAYLOAD_LEN_BYTES + SHA256_BYTES + MAGIC.len();
pub const MAX_EMBEDDED_CONFIG_BYTES: usize = 16 * 1024;

#[derive(Debug)]
enum TrailerParseError {
    NoMagic,
    Corrupted(String),
}

fn parse_trailer_parts(exe_bytes: &[u8]) -> Result<(&[u8], &[u8]), TrailerParseError> {
    if exe_bytes.len() < MAGIC.len() || &exe_bytes[exe_bytes.len() - MAGIC.len()..] != MAGIC {
        return Err(TrailerParseError::NoMagic);
    }
    if exe_bytes.len() < TRAILER_FOOTER_LEN {
        return Err(TrailerParseError::Corrupted(
            "Stopka konfiguracji jest krótsza niż wymagany nagłówek".to_string(),
        ));
    }

    let footer_start = exe_bytes.len() - TRAILER_FOOTER_LEN;
    let len_slice = &exe_bytes[footer_start..footer_start + PAYLOAD_LEN_BYTES];
    let sha_slice = &exe_bytes
        [footer_start + PAYLOAD_LEN_BYTES..footer_start + PAYLOAD_LEN_BYTES + SHA256_BYTES];

    let len_arr: [u8; 4] = len_slice.try_into().map_err(|_| {
        TrailerParseError::Corrupted("Nieprawidłowa długość pola rozmiaru stopki".to_string())
    })?;
    let payload_len = u32::from_le_bytes(len_arr) as usize;
    if payload_len == 0 || payload_len > MAX_EMBEDDED_CONFIG_BYTES {
        return Err(TrailerParseError::Corrupted(format!(
            "Nieprawidłowy rozmiar osadzonej konfiguracji: {payload_len} bajtów"
        )));
    }
    if footer_start < payload_len {
        return Err(TrailerParseError::Corrupted(
            "Rozmiar osadzonej konfiguracji przekracza długość pliku".to_string(),
        ));
    }

    let payload_start = footer_start - payload_len;
    let payload = &exe_bytes[payload_start..footer_start];
    let actual_digest = Sha256::digest(payload);
    if !constant_time_eq(actual_digest.as_slice(), sha_slice) {
        return Err(TrailerParseError::Corrupted(
            "Niezgodna suma kontrolna SHA-256 osadzonej konfiguracji".to_string(),
        ));
    }

    Ok((&exe_bytes[..payload_start], payload))
}

/// Zwraca wycinek pliku `.exe` pozbawiony poprawnej stopki konfiguracyjnej `TABCFG01`.
/// Jeśli stopka nie występuje lub nie przechodzi weryfikacji, zwraca oryginalny wycinek.
pub fn strip_embedded_config(exe_bytes: &[u8]) -> &[u8] {
    match parse_trailer_parts(exe_bytes) {
        Ok((clean, _)) => clean,
        Err(_) => exe_bytes,
    }
}

/// Odczytuje i weryfikuje konfigurację `AgentConfig` ze stopki `TABCFG01` na końcu pliku `.exe`.
pub fn extract_embedded_config(exe_bytes: &[u8]) -> Result<Option<AgentConfig>, SharedError> {
    let payload = match parse_trailer_parts(exe_bytes) {
        Ok((_, json_bytes)) => json_bytes,
        Err(TrailerParseError::NoMagic) => return Ok(None),
        Err(TrailerParseError::Corrupted(msg)) => return Err(SharedError::Crypto(msg)),
    };

    let cfg: AgentConfig = serde_json::from_slice(payload)
        .map_err(|e| SharedError::Serialization(format!("Błędny JSON w stopce TABCFG01: {e}")))?;
    Ok(Some(cfg))
}

/// Dokleja konfigurację `AgentConfig` w formacie `TABCFG01` do oczyszczonej kopii binarki `.exe`.
/// Operacja jest idempotentna: uprzednia stopka `TABCFG01` jest wcześniej odcinana.
pub fn append_embedded_config(exe_bytes: &[u8], cfg: &AgentConfig) -> Result<Vec<u8>, SharedError> {
    let clean = strip_embedded_config(exe_bytes);
    let json_bytes = serde_json::to_vec(cfg)
        .map_err(|e| SharedError::Serialization(format!("Błąd serializacji AgentConfig: {e}")))?;

    if json_bytes.is_empty() || json_bytes.len() > MAX_EMBEDDED_CONFIG_BYTES {
        return Err(SharedError::FrameTooLarge(json_bytes.len()));
    }

    let len_u32 = u32::try_from(json_bytes.len())
        .map_err(|_| SharedError::FrameTooLarge(json_bytes.len()))?;
    let digest = Sha256::digest(&json_bytes);

    let mut out = Vec::with_capacity(clean.len() + json_bytes.len() + TRAILER_FOOTER_LEN);
    out.extend_from_slice(clean);
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&len_u32.to_le_bytes());
    out.extend_from_slice(digest.as_slice());
    out.extend_from_slice(MAGIC);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cfg() -> AgentConfig {
        AgentConfig {
            station_name: "Stanowisko 01".to_string(),
            server_addrs: vec!["192.168.1.10".to_string(), "100.92.14.55".to_string()],
            server_port: 4500,
            udp_port: 45454,
            psk: "a".repeat(64),
            cert_sha256: "b".repeat(64),
            unlock_pin_hash: String::new(),
            allow_udp_discovery: true,
        }
    }

    #[test]
    fn roundtrip_append_extract_and_strip() {
        let base_exe = b"MZ\x90\x00fake-pe-executable-bytes";
        assert!(extract_embedded_config(base_exe)
            .expect("no trailer")
            .is_none());
        assert_eq!(strip_embedded_config(base_exe), base_exe);

        let cfg = sample_cfg();
        let bundled = append_embedded_config(base_exe, &cfg).expect("append");
        assert!(bundled.len() > base_exe.len() + TRAILER_FOOTER_LEN);
        assert!(bundled.ends_with(MAGIC));

        let extracted = extract_embedded_config(&bundled)
            .expect("extract")
            .expect("some cfg");
        assert_eq!(extracted.station_name, cfg.station_name);
        assert_eq!(extracted.server_addrs, cfg.server_addrs);
        assert_eq!(extracted.psk, cfg.psk);
        assert_eq!(extracted.cert_sha256, cfg.cert_sha256);

        let stripped = strip_embedded_config(&bundled);
        assert_eq!(stripped, base_exe);
    }

    #[test]
    fn double_append_is_idempotent() {
        let base_exe = b"MZ-base-binary-content";
        let cfg1 = sample_cfg();
        let mut cfg2 = sample_cfg();
        cfg2.station_name = "Stanowisko 12".to_string();
        cfg2.psk = "c".repeat(64);

        let first = append_embedded_config(base_exe, &cfg1).expect("first");
        let second = append_embedded_config(&first, &cfg2).expect("second");

        assert_eq!(strip_embedded_config(&second), base_exe);
        let extracted = extract_embedded_config(&second)
            .expect("extract second")
            .expect("some");
        assert_eq!(extracted.station_name, "Stanowisko 12");
        assert_eq!(extracted.psk, "c".repeat(64));
    }

    #[test]
    fn rejects_corrupted_sha256_and_oversized_payload() {
        let base_exe = b"MZ-test";
        let cfg = sample_cfg();
        let mut bundled = append_embedded_config(base_exe, &cfg).expect("append");

        // Uszkódź jeden bajt w sekcji SHA-256 (przed końcowym MAGIC 8 B)
        let sha_pos = bundled.len() - MAGIC.len() - 1;
        bundled[sha_pos] ^= 0xFF;

        assert!(extract_embedded_config(&bundled).is_err());
        assert_eq!(strip_embedded_config(&bundled), bundled.as_slice());

        let mut huge_cfg = sample_cfg();
        huge_cfg.psk = "x".repeat(MAX_EMBEDDED_CONFIG_BYTES + 128);
        let err = append_embedded_config(base_exe, &huge_cfg).expect_err("oversized");
        assert!(matches!(err, SharedError::FrameTooLarge(_)));
    }
}
