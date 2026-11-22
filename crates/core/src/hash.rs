//! FNV-1a hashes, message IDs and predictor state hashes.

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
