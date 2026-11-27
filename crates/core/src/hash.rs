//! FNV-1a hashes, message IDs and predictor state hashes.

const FNV1A32_OFFSET: u32 = 0x811C_9DC5;
const FNV1A32_PRIME: u32 = 0x0100_0193;
pub const FNV1A64_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;
const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01B3;

/// FNV-1a over 32-bit words.
pub fn fnv1a32(data: &[u8]) -> u32 {
    let mut hash = FNV1A32_OFFSET;
    for &byte in data {
        hash = (hash ^ u32::from(byte)).wrapping_mul(FNV1A32_PRIME);
    }
    hash
}

/// Add bytes to an in-progress FNV-1a 64-bit hash.
pub fn fnv1a64_update(hash: u64, data: &[u8]) -> u64 {
    let mut hash = hash;
    for &byte in data {
        hash = (hash ^ u64::from(byte)).wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// FNV-1a over 64-bit words.
pub fn fnv1a64(data: &[u8]) -> u64 {
    fnv1a64_update(FNV1A64_OFFSET, data)
}

/// Fold a qualified message name into the one-byte wire message ID.
pub fn message_id(qualified_name: &str) -> u8 {
    let hash = fnv1a32(qualified_name.as_bytes());
    (hash ^ (hash >> 8) ^ (hash >> 16) ^ (hash >> 24)) as u8
}

/// State hash over an ordered predictor window, oldest entry first.
pub fn state_hash(samples: &[(u64, f64)]) -> u64 {
    state_hash_u64_pair_slice(samples)
}

/// State hash over an ordered predictor window, oldest entry first.
pub fn state_hash_u64_pair_slice(samples: &[(u64, f64)]) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &(samples.len() as u64).to_le_bytes());
    for &(t, x) in samples {
        hash = fnv1a64_update(hash, &t.to_le_bytes());
        hash = fnv1a64_update(hash, &x.to_bits().to_le_bytes());
    }
    hash
}

/// State hash for an EWMA predictor.
///
/// The byte order is sample count, alpha bits, last sample tick and smoothed
/// level bits, all little-endian. The Python reference model uses the same
/// order so state hashes agree across implementations.
pub fn ewma_state_hash(alpha: f64, last_t: u64, count: u64, level: f64) -> u64 {
    let mut hash = fnv1a64_update(FNV1A64_OFFSET, &count.to_le_bytes());
    hash = fnv1a64_update(hash, &alpha.to_bits().to_le_bytes());
    hash = fnv1a64_update(hash, &last_t.to_le_bytes());
    fnv1a64_update(hash, &level.to_bits().to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a32_known_vectors() {
        let cases: &[(&[u8], u32)] = &[
            (b"", 0x811C_9DC5),
            (b"a", 0xE40C_292C),
            (b"foobar", 0xBF9C_F968),
            (b"predsync", 0xB9CC_3325),
            (b"Pose", 0xDFC7_76A4),
        ];
        for (data, expected) in cases {
            assert_eq!(fnv1a32(data), *expected, "data {data:02x?}");
        }
    }

    #[test]
    fn message_id_fold_matches_vectors() {
        let cases = [
            ("pose", 0xC4),
            ("demo.Pose", 0x51),
            ("single_field_linear_startup", 0xA7),
            ("diff", 0x82),
        ];
        for (name, expected) in cases {
            assert_eq!(message_id(name), expected, "name {name}");
        }
    }

    #[test]
    fn fnv1a64_state_hash_matches_reference() {
        let samples = [(0, 0.0f64), (1, 1.0), (2, 4.0)];
        assert_eq!(state_hash(&samples), 0x7224_713F_CF5D_5E24);
        assert_eq!(state_hash(&[]), 0xA8C7_F832_281A_39C5);
    }
}
