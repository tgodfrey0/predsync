//! Encoder implementation.

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{
        collections::BTreeMap,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
    use predsync_compiler::parse_schema;
    use predsync_schema::{FieldType, MessageSchema, ScalarType as SchemaScalar, SchemaSet};
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    #[derive(Debug, Clone, PartialEq)]
    enum Json {
        Null,
        Bool(bool),
        Num(f64),
        Str(String),
        Arr(Vec<Json>),
        Obj(BTreeMap<String, Json>),
    }

    impl Json {
        fn get(&self, key: &str) -> Option<&Json> {
            match self {
                Json::Obj(map) => map.get(key),
                _ => None,
            }
        }

        fn as_str(&self) -> &str {
            match self {
                Json::Str(text) => text,
                _ => panic!("expected JSON string"),
            }
        }

        fn as_bool(&self) -> bool {
            match self {
                Json::Bool(value) => *value,
                _ => panic!("expected JSON bool"),
            }
        }

        fn as_f64(&self) -> f64 {
            match self {
                Json::Num(value) => *value,
                _ => panic!("expected JSON number"),
            }
        }

        fn as_u64(&self) -> u64 {
            self.as_f64() as u64
        }

        fn as_array(&self) -> &[Json] {
            match self {
                Json::Arr(items) => items,
                _ => panic!("expected JSON array"),
            }
        }
    }

    struct JsonParser<'a> {
        bytes: &'a [u8],
        pos: usize,
    }

    impl<'a> JsonParser<'a> {
        fn new(text: &'a str) -> Self {
            Self {
                bytes: text.as_bytes(),
                pos: 0,
            }
        }

        fn skip_whitespace(&mut self) {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }

        fn parse(mut self) -> Json {
            let value = self.value();
            self.skip_whitespace();
            assert_eq!(self.pos, self.bytes.len(), "trailing JSON data");
            value
        }

        fn value(&mut self) -> Json {
            self.skip_whitespace();
            match self.bytes[self.pos] {
                b'{' => self.object(),
                b'[' => self.array(),
                b'"' => Json::Str(self.string()),
                b't' => {
                    self.literal(b"true");
                    Json::Bool(true)
                }
                b'f' => {
                    self.literal(b"false");
                    Json::Bool(false)
                }
                b'n' => {
                    self.literal(b"null");
                    Json::Null
                }
                b'-' | b'0'..=b'9' => self.number(),
                other => panic!("unexpected JSON byte {other}"),
            }
        }

        fn literal(&mut self, text: &[u8]) {
            assert_eq!(&self.bytes[self.pos..self.pos + text.len()], text);
            self.pos += text.len();
        }

        fn number(&mut self) -> Json {
            let start = self.pos;
            while self.pos < self.bytes.len()
                && matches!(
                    self.bytes[self.pos],
                    b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'
                )
            {
                self.pos += 1;
            }
            let text = core::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
            Json::Num(text.parse().unwrap())
        }

        fn string(&mut self) -> String {
            assert_eq!(self.bytes[self.pos], b'"');
            self.pos += 1;
            let mut out = String::new();
            loop {
                let byte = self.bytes[self.pos];
                self.pos += 1;
                match byte {
                    b'"' => return out,
                    b'\\' => {
                        let escaped = self.bytes[self.pos];
                        self.pos += 1;
                        match escaped {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{0008}'),
                            b'f' => out.push('\u{000C}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let code = self.hex4();
                                out.push(char::from_u32(code).unwrap());
                            }
                            other => panic!("unsupported JSON escape {other}"),
                        }
                    }
                    _ => out.push(byte as char),
                }
            }
        }

        fn hex4(&mut self) -> u32 {
            let mut value = 0u32;
            for _ in 0..4 {
                let byte = self.bytes[self.pos];
                self.pos += 1;
                value = value * 16 + (byte as char).to_digit(16).unwrap();
            }
            value
        }

        fn object(&mut self) -> Json {
            assert_eq!(self.bytes[self.pos], b'{');
            self.pos += 1;
            let mut map = BTreeMap::new();
            loop {
                self.skip_whitespace();
                if self.bytes[self.pos] == b'}' {
                    self.pos += 1;
                    return Json::Obj(map);
                }
                let key = self.string();
                self.skip_whitespace();
                assert_eq!(self.bytes[self.pos], b':');
                self.pos += 1;
                let value = self.value();
                map.insert(key, value);
                self.skip_whitespace();
                if self.bytes[self.pos] == b',' {
                    self.pos += 1;
                }
            }
        }

        fn array(&mut self) -> Json {
            assert_eq!(self.bytes[self.pos], b'[');
            self.pos += 1;
            let mut items = Vec::new();
            loop {
                self.skip_whitespace();
                if self.bytes[self.pos] == b']' {
                    self.pos += 1;
                    return Json::Arr(items);
                }
                items.push(self.value());
                self.skip_whitespace();
                if self.bytes[self.pos] == b',' {
                    self.pos += 1;
                }
            }
        }
    }

    fn json(text: &str) -> Json {
        JsonParser::new(text).parse()
    }

    fn schema_set(yaml: &str) -> SchemaSet {
        parse_schema(yaml).unwrap().set
    }

    fn schema(lines: &[&str]) -> SchemaSet {
        let mut yaml = String::new();
        for line in lines {
            yaml.push_str(line);
            yaml.push('\n');
        }
        schema_set(&yaml)
    }

    fn config() -> EncoderConfig {
        EncoderConfig {
            tick_ns: 1_000_000,
            max_resets_per_frame: None,
        }
    }

    fn encoder(set: &SchemaSet, cfg: EncoderConfig) -> Encoder {
        Encoder::new(set, 0, cfg).unwrap()
    }

    fn enum_index(message: &MessageSchema, name: &str, value: &Json) -> u64 {
        let variants = &message
            .enums
            .iter()
            .find(|definition| definition.name == name)
            .unwrap()
            .variants;
        match value {
            Json::Str(text) => variants.iter().position(|variant| variant == text).unwrap() as u64,
            Json::Num(number) => *number as u64,
            _ => panic!("invalid enum value"),
        }
    }

    fn scalar(ty: &SchemaScalar, message: &MessageSchema, value: &Json) -> Slot {
        match ty {
            SchemaScalar::Bool => Slot::from_bool(match value {
                Json::Bool(flag) => *flag,
                Json::Num(number) => *number != 0.0,
                _ => panic!("invalid bool value"),
            }),
            SchemaScalar::Enum(name) => Slot::from_u64(enum_index(message, name, value)),
            SchemaScalar::U8 => Slot::from_u8(value.as_f64() as u8),
            SchemaScalar::U16 => Slot::from_u16(value.as_f64() as u16),
            SchemaScalar::U32 => Slot::from_u32(value.as_f64() as u32),
            SchemaScalar::U64 => Slot::from_u64(value.as_u64()),
            SchemaScalar::I8 => Slot::from_i8(value.as_f64() as i8),
            SchemaScalar::I16 => Slot::from_i16(value.as_f64() as i16),
            SchemaScalar::I32 => Slot::from_i32(value.as_f64() as i32),
            SchemaScalar::I64 => Slot::from_i64(value.as_f64() as i64),
            SchemaScalar::F32 => Slot::from_f32(value.as_f64() as f32),
            SchemaScalar::F64 => Slot::from_f64(value.as_f64()),
        }
    }

    fn value_for(message: &MessageSchema, field_index: usize, input: &Json) -> Value {
        match &message.fields[field_index].ty {
            FieldType::Scalar(ty) => Value::Scalar(scalar(ty, message, input)),
            FieldType::String => Value::Str(input.as_str().to_string()),
            FieldType::List(ty) => Value::List(
                input
                    .as_array()
                    .iter()
                    .map(|item| scalar(ty, message, item))
                    .collect(),
            ),
        }
    }

    fn values_for(message: &MessageSchema, inputs: &[Json]) -> Vec<Value> {
        inputs
            .iter()
            .enumerate()
            .map(|(index, input)| value_for(message, index, input))
            .collect()
    }

    fn number(value: f64) -> Json {
        Json::Num(value)
    }

    fn frame_has_prefix(frame: &[u8], prefix: &[u8]) -> bool {
        frame.len() >= prefix.len() && &frame[..prefix.len()] == prefix
    }

    fn vector_paths() -> Vec<PathBuf> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors");
        let mut paths = fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                path.extension()
                    .is_some_and(|extension| extension == "json")
                    && !name.starts_with("predictor_")
            })
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn encode_steps(vector: &Json) -> (SchemaSet, Vec<(usize, Json)>) {
        let yaml = vector.get("schema_yaml").unwrap().as_str();
        let set = schema_set(yaml);
        let steps = vector
            .get("steps")
            .unwrap()
            .as_array()
            .iter()
            .enumerate()
            .filter(|(_, step)| step.get("op").unwrap().as_str() == "encode")
            .map(|(index, step)| (index, step.clone()))
            .collect();
        (set, steps)
    }

    #[test]
    fn plan_changes_nothing() {
        let set = schema(&[
            "name: plan",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 1.0",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let before = encoder.state_hashes().collect::<Vec<_>>();
        let first = encoder
            .plan(&[Value::Scalar(Slot::from_f64(1.0))], 0)
            .unwrap();
        assert_eq!(first.generation, 0);
        let second = encoder
            .plan(&[Value::Scalar(Slot::from_f64(2.0))], 1_000_000)
            .unwrap();
        assert_eq!(second.generation, 0);
        assert_eq!(second.t, 1);
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), before);
        let mut out = vec![0u8; second.len];
        encoder.commit(second, &mut out).unwrap();
    }

    #[test]
    fn stale_plan_rejected() {
        let set = schema(&[
            "name: stale",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let stale = encoder
            .plan(&[Value::Scalar(Slot::from_f64(0.0))], 0)
            .unwrap();
        let fresh = encoder
            .plan(&[Value::Scalar(Slot::from_f64(1.0))], 1_000_000)
            .unwrap();
        let mut out = vec![0u8; fresh.len];
        encoder.commit(fresh, &mut out).unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut stale_out = vec![0u8; stale.len];
        assert_eq!(
            encoder.commit(stale, &mut stale_out),
            Err(EncodeError::StalePlan)
        );
        assert!(stale_out.iter().all(|&byte| byte == 0));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn commit_too_large_leaves_state_unchanged() {
        let set = schema(&[
            "name: large",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let plan = encoder
            .plan(&[Value::Scalar(Slot::from_f64(3.0))], 0)
            .unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert!(small.iter().all(|&byte| byte == 0));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
        let mut out = vec![0u8; plan.len];
        assert!(encoder.commit(plan, &mut out).is_ok());
    }

    #[test]
    fn first_frame_all_predictor_fields_reset() {
        let set = schema(&[
            "name: startup",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: z",
            "    type: u16",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let values = vec![
            Value::Scalar(Slot::from_f64(1.0)),
            Value::Scalar(Slot::from_f64(2.0)),
            Value::Scalar(Slot::from_u16(3)),
        ];
        let plan = encoder.plan(&values, 0).unwrap();
        assert_eq!(
            plan.presence,
            vec![Presence::Reset, Presence::Reset, Presence::Reset]
        );
        let mut out = vec![0u8; plan.len];
        let info = encoder.commit(plan, &mut out).unwrap();
        assert_eq!(info.n_reset, 3);
        assert_eq!(info.n_predicted, 0);
        assert_eq!(info.n_included, 0);
        assert_eq!(info.n_refresh, 0);
        assert_eq!(out[3], 0xFF);
    }

    #[test]
    fn no_predictor_fields_always_in_payload_without_presence_bits() {
        let set = schema(&[
            "name: fixed",
            "fields:",
            "  - name: flags",
            "    type: u8",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let values = vec![
            Value::Scalar(Slot::from_u8(5)),
            Value::Scalar(Slot::from_f64(1.0)),
        ];
        let plan = encoder.plan(&values, 0).unwrap();
        assert_eq!(plan.len, 15);
        let mut out = vec![0u8; plan.len];
        encoder.commit(plan, &mut out).unwrap();
        assert_eq!(out[3], 0x03);
        assert_eq!(out[4], 5);

        let mut out = vec![0u8; 32];
        let info = encoder.encode(&values, 1_000_000, &mut out).unwrap();
        assert_eq!(info.len, 14);
        assert_eq!(info.n_predicted, 1);
        assert_eq!(out[3], 0x00);
        assert_eq!(out[4], 5);
    }

    #[test]
    fn presence_bits_layout_matches_worked_example() {
        let set = schema(&[
            "name: presence",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 5",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        for t in 253u64..258 {
            let values = vec![
                Value::Scalar(Slot::from_f64(0.0)),
                Value::Scalar(Slot::from_f64(0.0)),
                Value::Scalar(Slot::from_f64(0.0)),
            ];
            let mut out = vec![0u8; 128];
            encoder.encode(&values, t * 1_000_000, &mut out).unwrap();
        }
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(1000.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let plan = encoder.plan(&values, 258 * 1_000_000).unwrap();
        assert_eq!(
            plan.presence,
            vec![Presence::Reset, Presence::Included, Presence::Predicted]
        );
        let mut out = vec![0u8; plan.len];
        let info = encoder.commit(plan, &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        assert_eq!(info.n_included, 1);
        assert_eq!(info.n_predicted, 1);
        assert!(frame_has_prefix(&out, &[0x05, 0x02, 0x01, 0x07]));
    }

    #[test]
    fn included_when_prediction_fails_or_unavailable() {
        let failed = schema(&[
            "name: failed",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&failed, config());
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.0))], 0, &mut out)
            .unwrap();
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(10.0))], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);

        let unavailable = schema(&[
            "name: unavailable",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: cubic, window: 4}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&unavailable, config());
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.0))], 0, &mut out)
            .unwrap();
        let plan = encoder
            .plan(&[Value::Scalar(Slot::from_f64(1.0))], 1_000_000)
            .unwrap();
        assert_eq!(plan.presence, vec![Presence::Included]);
    }

    #[test]
    fn predicted_when_within_tolerance() {
        let set = schema(&[
            "name: within",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.5",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.5}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        encoder
            .encode(&[Value::Scalar(Slot::from_f64(1.0))], 0, &mut out)
            .unwrap();
        let plan = encoder
            .plan(&[Value::Scalar(Slot::from_f64(1.2))], 1_000_000)
            .unwrap();
        assert_eq!(plan.presence, vec![Presence::Predicted]);
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(1.2))], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
    }

    #[test]
    fn refresh_only_when_prediction_good() {
        let set = schema(&[
            "name: refresh",
            "sync:",
            "  refresh: 2",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let sequence = [0.0, 0.0, 0.0, 10.0, 20.0];
        for (t, value) in sequence.into_iter().enumerate() {
            let info = encoder
                .encode(
                    &[Value::Scalar(Slot::from_f64(value))],
                    t as u64 * 1_000_000,
                    &mut out,
                )
                .unwrap();
            let expected = match t {
                0 => 1,
                1 | 2 => 0,
                3 => 0,
                _ => 0,
            };
            assert_eq!(info.n_reset, expected, "reset at frame {t}");
        }
        let plan = encoder
            .plan(&[Value::Scalar(Slot::from_f64(20.0))], 5_000_000)
            .unwrap();
        assert_eq!(plan.presence, vec![Presence::Refresh]);
    }

    #[test]
    fn refresh_due_persists_until_sent() {
        let set = schema(&[
            "name: refresh_due",
            "sync:",
            "  refresh: 1",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        for (t, value) in [0.0, 10.0, 20.0].into_iter().enumerate() {
            let info = encoder
                .encode(
                    &[Value::Scalar(Slot::from_f64(value))],
                    t as u64 * 1_000_000,
                    &mut out,
                )
                .unwrap();
            if t > 0 {
                assert_eq!(info.n_included, 1);
                assert_eq!(info.n_refresh, 0);
            }
        }
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(20.0))], 3_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_refresh, 1);
    }

    #[test]
    fn schedule_staggered_across_fields() {
        let set = schema(&[
            "name: stagger",
            "sync:",
            "  refresh: 8",
            "  reset: 16",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: d",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let encoder = encoder(&set, config());
        let refresh = encoder
            .predictors
            .iter()
            .map(|slot| slot.since_refresh)
            .collect::<Vec<_>>();
        let reset = encoder
            .predictors
            .iter()
            .map(|slot| slot.since_reset)
            .collect::<Vec<_>>();
        assert_eq!(refresh, vec![0, 2, 4, 6]);
        assert_eq!(reset, vec![0, 4, 8, 12]);
    }

    #[test]
    fn reset_cap_defers_extra_resets() {
        let set = schema(&[
            "name: cap",
            "sync:",
            "  reset: 1",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(
            &set,
            EncoderConfig {
                tick_ns: 1_000_000,
                max_resets_per_frame: Some(1),
            },
        );
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let mut out = vec![0u8; 64];
        for t in 0..3 {
            let info = encoder.encode(&values, t * 1_000_000, &mut out).unwrap();
            if t == 0 {
                assert_eq!(info.n_reset, 3);
            } else {
                assert_eq!(info.n_reset, 1);
                assert_eq!(info.n_predicted, 2);
            }
        }
    }

    #[test]
    fn startup_reset_ignores_cap() {
        let set = schema(&[
            "name: cap_start",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(
            &set,
            EncoderConfig {
                tick_ns: 1_000_000,
                max_resets_per_frame: Some(1),
            },
        );
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
        ];
        let mut out = vec![0u8; 64];
        let info = encoder.encode(&values, 0, &mut out).unwrap();
        assert_eq!(info.n_reset, 2);
    }

    #[test]
    fn period_counted_in_frames_not_time() {
        let set = schema(&[
            "name: frames",
            "sync:",
            "  refresh: 2",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let times = [0u64, 100 * 1_000_000, 101 * 1_000_000];
        for (index, now) in times.into_iter().enumerate() {
            let info = encoder
                .encode(&[Value::Scalar(Slot::from_f64(0.0))], now, &mut out)
                .unwrap();
            if index == 2 {
                assert_eq!(info.n_refresh, 1);
            }
        }
    }

    #[test]
    fn time_not_advancing_rejected() {
        let set = schema(&[
            "name: time",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ]);
        let mut encoder = encoder(&set, config());
        let values = [Value::Scalar(Slot::from_f64(0.0))];
        let mut out = vec![0u8; 64];
        encoder.encode(&values, 1_000_000, &mut out).unwrap();
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(&values, 1_000_000),
            Err(EncodeError::TimeNotAdvancing)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn wrong_value_count_rejected() {
        let set = schema(&[
            "name: count",
            "fields:",
            "  - name: x",
            "    type: f64",
            "  - name: y",
            "    type: f64",
        ]);
        let mut encoder = encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(encoder.plan(&[], 0), Err(EncodeError::WrongValueCount));
        assert_eq!(
            encoder.plan(
                &[
                    Value::Scalar(Slot::from_f64(0.0)),
                    Value::Scalar(Slot::from_f64(0.0)),
                    Value::Scalar(Slot::from_f64(0.0)),
                ],
                0
            ),
            Err(EncodeError::WrongValueCount)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn non_finite_rejected_state_unchanged() {
        let set = schema(&[
            "name: finite",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
        ]);
        let mut encoder = encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                encoder.plan(
                    &[
                        Value::Scalar(Slot::from_f64(0.0)),
                        Value::Scalar(Slot::from_f64(bad)),
                    ],
                    0
                ),
                Err(EncodeError::NonFinite(1))
            );
        }
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn saturation_sets_bound_applies_false() {
        let set = schema(&[
            "name: saturated",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 1.0",
            "    range: [-1.0, 1.0]",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 1.0}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(5.0))], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![false]);
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(0.5))], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![true]);
    }

    #[test]
    fn encode_info_counts_match_presence() {
        let set = schema(&[
            "name: counts",
            "fields:",
            "  - name: a",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "    reset: 2",
            "  - name: b",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: c",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: fixed",
            "    type: u8",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 128];
        let values = vec![
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_f64(0.0)),
            Value::Scalar(Slot::from_u8(7)),
        ];
        let plan = encoder.plan(&values, 2_000_000).unwrap();
        let info = encoder.commit(plan.clone(), &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        assert_eq!(info.n_predicted, 2);
        assert_eq!(info.n_included + info.n_refresh, 0);
        let codes = plan.presence;
        assert_eq!(
            info.n_reset as usize,
            codes
                .iter()
                .filter(|&&code| code == Presence::Reset)
                .count()
        );
        assert_eq!(
            info.n_predicted as usize,
            codes
                .iter()
                .filter(|&&code| code == Presence::Predicted)
                .count()
        );
    }

    #[test]
    fn frame_bytes_match_reference_vectors() {
        let mut checked = 0usize;
        for path in vector_paths() {
            let text = fs::read_to_string(&path).unwrap();
            let vector = json(&text);
            let (set, steps) = encode_steps(&vector);
            assert!(!steps.is_empty(), "{} has no encode steps", path.display());
            let encoder_cfg = vector.get("encoder").unwrap();
            let cfg = EncoderConfig {
                tick_ns: encoder_cfg.get("tick_ns").unwrap().as_u64(),
                max_resets_per_frame: match encoder_cfg.get("max_resets_per_frame").unwrap() {
                    Json::Null => None,
                    value => Some(value.as_u64() as u8),
                },
            };
            let mut encoder = encoder(&set, cfg);
            let message = &set.messages[0];
            let mut frames = BTreeMap::new();
            for (step_index, step) in steps {
                let inputs = step.get("values").unwrap().as_array();
                let values = values_for(message, inputs);
                let now_ns = step.get("now_ns").unwrap().as_u64();
                let out_cap = step
                    .get("out_cap")
                    .map_or(4096, |value| value.as_u64() as usize);
                let mut out = vec![0u8; out_cap];
                let expect = step.get("expect").unwrap();
                if let Some(error) = expect.get("error") {
                    let result = encoder.encode(&values, now_ns, &mut out);
                    assert_eq!(format!("{:?}", result.unwrap_err()), error.as_str());
                    continue;
                }
                let info = encoder.encode(&values, now_ns, &mut out).unwrap();
                let frame = out[..info.len].to_vec();
                frames.insert(step_index, frame.clone());
                assert_eq!(
                    frame
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>(),
                    expect.get("frame_hex").unwrap().as_str(),
                    "{} step {step_index}",
                    path.display()
                );
                for key in ["n_predicted", "n_included", "n_refresh", "n_reset"] {
                    if let Some(expected) = expect.get(key) {
                        let actual = match key {
                            "n_predicted" => info.n_predicted,
                            "n_included" => info.n_included,
                            "n_refresh" => info.n_refresh,
                            _ => info.n_reset,
                        };
                        assert_eq!(u64::from(actual), expected.as_u64());
                    }
                }
                if let Some(expected) = expect.get("bound_applies") {
                    let actual = expected
                        .as_array()
                        .iter()
                        .enumerate()
                        .map(|(index, value)| {
                            assert_eq!(info.bound_applies[index], value.as_bool());
                            true
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(actual.len(), info.bound_applies.len());
                }
                checked += 1;
            }
            assert!(!frames.is_empty());
        }
        assert!(checked > 0);
    }

    #[test]
    fn too_long_rejected_state_unchanged() {
        let set = schema(&[
            "name: lengths",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 2",
            "    predictor: {kind: hold_last}",
            "  - name: values",
            "    type: \"list[u8]\"",
            "    max_len: 2",
        ]);
        let mut encoder = encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let values = vec![Value::Str("abc".to_string()), Value::List(vec![])];
        assert_eq!(encoder.plan(&values, 0), Err(EncodeError::TooLong(0)));
        let values = vec![
            Value::Str("ok".to_string()),
            Value::List(vec![Slot::from_u8(1), Slot::from_u8(2), Slot::from_u8(3)]),
        ];
        assert_eq!(encoder.plan(&values, 0), Err(EncodeError::TooLong(1)));
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn invalid_value_kind_rejected() {
        let set = schema(&[
            "name: kinds",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 4",
            "  - name: count",
            "    type: u8",
            "  - name: values",
            "    type: \"list[u8]\"",
            "    max_len: 2",
        ]);
        let mut encoder = encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(&[Value::List(vec![]), number_slot(0), number_slot(0)], 0),
            Err(EncodeError::InvalidValue(0))
        );
        assert_eq!(
            encoder.plan(
                &[
                    Value::Str("ok".into()),
                    Value::Str("bad".into()),
                    number_slot(0)
                ],
                0
            ),
            Err(EncodeError::InvalidValue(1))
        );
        assert_eq!(
            encoder.plan(
                &[
                    Value::Str("ok".into()),
                    number_slot(0),
                    Value::Scalar(Slot::from_u8(1))
                ],
                0
            ),
            Err(EncodeError::InvalidValue(2))
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn enum_index_out_of_range_rejected() {
        let set = schema(&[
            "name: mode",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: mode",
            "    type: Status",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        assert_eq!(
            encoder.plan(&[Value::Scalar(Slot::from_u64(3))], 0),
            Err(EncodeError::InvalidValue(0))
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
    }

    #[test]
    fn string_unchanged_is_predicted_then_included_on_change() {
        let set = schema(&[
            "name: strings",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Str("hi".into())], 0, &mut out)
            .unwrap();
        assert_eq!(info.n_reset, 1);
        let info = encoder
            .encode(&[Value::Str("hi".into())], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
        let info = encoder
            .encode(&[Value::Str("bye".into())], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
    }

    #[test]
    fn list_equal_is_predicted_length_change_is_included() {
        let set = schema(&[
            "name: lists",
            "fields:",
            "  - name: ids",
            "    type: \"list[u16]\"",
            "    max_len: 4",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let list = |items: &[u16]| Value::List(items.iter().copied().map(Slot::from_u16).collect());
        let info = encoder.encode(&[list(&[1, 2])], 0, &mut out).unwrap();
        assert_eq!(info.n_reset, 1);
        let info = encoder
            .encode(&[list(&[1, 2])], 1_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_predicted, 1);
        let info = encoder
            .encode(&[list(&[1, 2, 3])], 2_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
        let info = encoder
            .encode(&[list(&[1, 9])], 3_000_000, &mut out)
            .unwrap();
        assert_eq!(info.n_included, 1);
    }

    #[test]
    fn variable_length_frame_size_computed_before_commit() {
        let set = schema(&[
            "name: variable",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let plan = encoder.plan(&[Value::Str("hello".into())], 0).unwrap();
        assert_eq!(plan.len, 3 + 1 + 2 + 5 + 2);
        let hashes = encoder.state_hashes().collect::<Vec<_>>();
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert_eq!(encoder.state_hashes().collect::<Vec<_>>(), hashes);
        let mut out = vec![0u8; plan.len];
        assert_eq!(encoder.commit(plan, &mut out).unwrap().len, 13);
    }

    #[test]
    fn too_large_with_long_list_leaves_state_unchanged() {
        let set = schema(&[
            "name: long_list",
            "fields:",
            "  - name: ids",
            "    type: \"list[u64]\"",
            "    max_len: 32",
        ]);
        let mut encoder = encoder(&set, config());
        let list = Value::List((0..32).map(Slot::from_u64).collect());
        let plan = encoder.plan(&[list], 0).unwrap();
        assert_eq!(plan.len, 3 + 2 + 32 * 8 + 2);
        let mut small = vec![0u8; plan.len - 1];
        assert_eq!(
            encoder.commit(plan.clone(), &mut small),
            Err(EncodeError::TooLarge)
        );
        assert!(small.iter().all(|&byte| byte == 0));
        let mut out = vec![0u8; plan.len];
        assert!(encoder.commit(plan, &mut out).is_ok());
    }

    #[test]
    fn refresh_and_reset_for_opaque_fields() {
        let set = schema(&[
            "name: opaque_recovery",
            "sync:",
            "  refresh: 2",
            "  reset: 4",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let mut codes = Vec::new();
        for t in 0..6u64 {
            let plan = encoder
                .plan(&[Value::Str("a".into())], t * 1_000_000)
                .unwrap();
            codes.push(plan.presence[0]);
            encoder.commit(plan, &mut out).unwrap();
        }
        assert_eq!(
            codes,
            vec![
                Presence::Reset,
                Presence::Predicted,
                Presence::Refresh,
                Presence::Predicted,
                Presence::Refresh,
                Presence::Reset,
            ]
        );
    }

    #[test]
    fn opaque_field_saturated_element_sets_bound_false() {
        let set = schema(&[
            "name: opaque_saturation",
            "fields:",
            "  - name: values",
            "    type: \"list[f64]\"",
            "    max_len: 4",
            "    quantise: 1.0",
            "    range: [-1.0, 1.0]",
            "    predictor: {kind: hold_last}",
        ]);
        let mut encoder = encoder(&set, config());
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::List(vec![Slot::from_f64(5.0)])], 0, &mut out)
            .unwrap();
        assert_eq!(info.bound_applies, vec![false]);
        let info = encoder
            .encode(
                &[Value::List(vec![Slot::from_f64(0.0)])],
                1_000_000,
                &mut out,
            )
            .unwrap();
        assert_eq!(info.bound_applies, vec![true]);
    }

    #[test]
    fn tick_ns_changes_wire_ticks_not_predictions_for_builtin_predictors() {
        let set = schema(&[
            "name: ticks",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: linear, window: 2}",
            "    tolerance: {abs: 0.1}",
        ]);
        let values = [0.0, 1.0, 2.0, 4.0];
        let run = |tick_ns: u64| {
            let mut encoder = encoder(
                &set,
                EncoderConfig {
                    tick_ns,
                    max_resets_per_frame: None,
                },
            );
            let mut frames = Vec::new();
            let mut counts = Vec::new();
            for (frame, value) in values.into_iter().enumerate() {
                let mut out = vec![0u8; 64];
                let info = encoder
                    .encode(
                        &[Value::Scalar(Slot::from_f64(value))],
                        frame as u64 * 3 * tick_ns,
                        &mut out,
                    )
                    .unwrap();
                frames.push(out[..info.len].to_vec());
                counts.push((
                    info.n_predicted,
                    info.n_included,
                    info.n_refresh,
                    info.n_reset,
                ));
            }
            (frames, counts)
        };
        let (fast, fast_counts) = run(1_000_000);
        let (slow, slow_counts) = run(3_000_000);
        assert_eq!(fast_counts, slow_counts);
        for (left, right) in fast.iter().zip(&slow) {
            assert_ne!(left[1..3], right[1..3]);
            assert_eq!(left[3], right[3]);
        }
    }

    fn number_slot(value: f64) -> Value {
        Value::Scalar(Slot::from_f64(value))
    }
}
