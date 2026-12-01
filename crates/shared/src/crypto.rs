use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Wylicza sumę kontrolną SHA-256 i zwraca jako ciąg znaków hex (małe litery).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Porównuje dwa ciągi bajtów w czasie stałym (odporne na ataki czasowe).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.ct_eq(b).into()
}

/// Weryfikuje sumę kontrolną SHA-256 (niewrażliwa na wielkość liter heksadecymalnych).
pub fn verify_sha256(data: &[u8], expected_hex: &str) -> bool {
    let clean_expected = expected_hex.trim().to_ascii_lowercase();
    if clean_expected.len() != 64 {
        return false;
    }
    let actual = sha256_hex(data);
    constant_time_eq(actual.as_bytes(), clean_expected.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_constant_time_verification() {
        let data = b"tablica-rmm-binary-payload";
        let digest = sha256_hex(data);
        assert_eq!(digest.len(), 64);
        assert!(verify_sha256(data, &digest.to_uppercase()));
        assert!(!verify_sha256(b"other", &digest));
        assert!(!verify_sha256(data, "abcd"));
    }
}
