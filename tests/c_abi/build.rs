//! Compile the C replay program and generate its vector data from the golden files.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    string::String,
    vec::Vec,
};

use predsync_compiler::{EnumDef, FieldType, ScalarType, parse_schema};
use predsync_core::Slot;
use predsync_testkit::{Json, json, scenario_paths};

const HEADER: &str = r#"#ifndef PREDSYNC_C_ABI_VECTORS_H
#define PREDSYNC_C_ABI_VECTORS_H

#include <stddef.h>
#include <stdint.h>
#include "predsync.h"

#define CSTATUS_OK ((PredsyncStatus)0)
#define CSTATUS_ERROR ((PredsyncStatus)6)
#define CSTATUS_DECODE_ERROR ((PredsyncStatus)7)

#define CLITERAL_SCALAR 0u
#define CLITERAL_STR 1u
#define CLITERAL_LIST 2u

#define CELEM_NONE 0u
#define CELEM_BOOL 1u
#define CELEM_U8 2u
#define CELEM_U16 3u
#define CELEM_U32 4u
#define CELEM_U64 5u
#define CELEM_I8 6u
#define CELEM_I16 7u
#define CELEM_I32 8u
#define CELEM_I64 9u
#define CELEM_F32 10u
#define CELEM_F64 11u
#define CELEM_ENUM 12u

#define COP_ENCODE 0u
#define COP_DELIVER 1u
#define COP_FEED_HEX 2u
#define COP_EXPECT_DECODED 3u
#define COP_DROP 4u

#define CVALID_VALID 0u
#define CVALID_PREDICTED 1u
#define CVALID_UNKNOWN 2u
#define CVALID_RESYNC 3u

typedef struct {
    uint32_t kind;
    uint32_t element;
    uint64_t scalar;
    const char *text;
    const uint64_t *items;
    size_t len;
} CLiteral;

typedef struct {
    uint32_t op;
    uint64_t now_ns;
    size_t value_count;
    const CLiteral *values;
    size_t from_step;
    const uint8_t *frame;
    size_t frame_len;
    uint32_t expect_error;
    const uint8_t *expect_frame;
    size_t expect_frame_len;
    uint32_t expect_n_reset;
    uint32_t expect_n_included;
    uint32_t expect_n_predicted;
    uint32_t expect_n_refresh;
    uint32_t has_counts;
    size_t field_count;
    const CLiteral *field_values;
    const uint32_t *field_validities;
    uint32_t expect_missed;
    uint8_t expect_resynced;
    uint32_t has_decoded;
} CStep;

typedef struct {
    const char *name;
    const char *yaml;
    uint64_t tick_ns;
    uint16_t max_resets;
    uint8_t resync_n;
    size_t step_count;
    const CStep *steps;
} CVector;

extern const CVector PREDSYNC_C_VECTORS[];
extern const size_t PREDSYNC_C_VECTOR_COUNT;

int predsync_c_replay_vectors(void);

#endif
"#;

#[derive(Debug, Clone)]
enum Literal {
    Scalar { bits: u64, element: u32 },
    Str { text: String },
    List { bits: Vec<u64>, element: u32 },
}

#[derive(Debug)]
struct Step {
    op: u32,
    now_ns: u64,
    values: Vec<Literal>,
    from_step: usize,
    frame: Vec<u8>,
    expect_error: u32,
    expect_frame: Vec<u8>,
    counts: Option<[u32; 4]>,
    field_values: Vec<Literal>,
    field_validities: Vec<u32>,
    expect_missed: u32,
    expect_resynced: bool,
}

#[derive(Debug)]
struct Vector {
    name: String,
    yaml: String,
    tick_ns: u64,
    max_resets: u16,
    resync_n: u8,
    steps: Vec<Step>,
}

fn c_string(text: &str) -> String {
    let mut out = String::from("\"");
    for byte in text.as_bytes() {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            byte if byte.is_ascii_graphic() || *byte == b' ' => out.push(*byte as char),
            byte => out.push_str(&format!("\\{:03o}", byte)),
        }
    }
    out.push('"');
    out
}

fn hex_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    assert_eq!(bytes.len() % 2, 0, "odd hex string {text}");
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let pair = std::str::from_utf8(pair).unwrap();
            u8::from_str_radix(pair, 16).unwrap()
        })
        .collect()
}

fn element_code(scalar: &ScalarType) -> u32 {
    match scalar {
        ScalarType::Bool => 1,
        ScalarType::U8 => 2,
        ScalarType::U16 => 3,
        ScalarType::U32 => 4,
        ScalarType::U64 => 5,
        ScalarType::I8 => 6,
        ScalarType::I16 => 7,
        ScalarType::I32 => 8,
        ScalarType::I64 => 9,
        ScalarType::F32 => 10,
        ScalarType::F64 => 11,
        ScalarType::Enum(_) => 12,
    }
}

fn scalar_bits(scalar: &ScalarType, value: &Json) -> Result<u64, String> {
    if let ScalarType::Enum(name) = scalar {
        return match value {
            Json::Num(_) => Ok(value.as_u64()?),
            Json::Str(text) => Err(format!("enum {name} needs a schema to resolve {text}")),
            _ => Err("enum value must be a string or index".into()),
        };
    }
    Ok(match scalar {
        ScalarType::Bool => Slot::from_bool(value.as_bool()?).0,
        ScalarType::U8 => Slot::from_u8(value.as_u64()? as u8).0,
        ScalarType::U16 => Slot::from_u16(value.as_u64()? as u16).0,
        ScalarType::U32 => Slot::from_u32(value.as_u64()? as u32).0,
        ScalarType::U64 => Slot::from_u64(value.as_u64()?).0,
        ScalarType::I8 => Slot::from_i8(value.as_f64()? as i8).0,
        ScalarType::I16 => Slot::from_i16(value.as_f64()? as i16).0,
        ScalarType::I32 => Slot::from_i32(value.as_f64()? as i32).0,
        ScalarType::I64 => Slot::from_i64(value.as_f64()? as i64).0,
        ScalarType::F32 => Slot::from_f32(value.as_f64()? as f32).0,
        ScalarType::F64 => Slot::from_f64(value.as_f64()?).0,
        ScalarType::Enum(_) => unreachable!(),
    })
}

fn enum_index(enums: &[EnumDef], name: &str, value: &Json) -> Result<u64, String> {
    let definition = enums
        .iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| format!("unknown enum {name}"))?;
    match value {
        Json::Num(_) => Ok(value.as_u64()?),
        Json::Str(text) => definition
            .variants
            .iter()
            .position(|variant| variant == text)
            .map(|index| index as u64)
            .ok_or_else(|| format!("unknown variant {text} in {name}")),
        _ => Err("enum value must be a string or index".into()),
    }
}

fn literal(field_type: &FieldType, enums: &[EnumDef], value: &Json) -> Result<Literal, String> {
    Ok(match field_type {
        FieldType::Scalar(ScalarType::Enum(name)) => {
            let bits = match value {
                Json::Null => 0,
                _ => enum_index(enums, name, value)?,
            };
            Literal::Scalar { bits, element: 12 }
        }
        FieldType::Scalar(scalar) => {
            let bits = if matches!(value, Json::Null) {
                0
            } else {
                scalar_bits(scalar, value)?
            };
            Literal::Scalar {
                bits,
                element: element_code(scalar),
            }
        }
        FieldType::String => Literal::Str {
            text: value.as_str()?.to_owned(),
        },
        FieldType::List(scalar) => {
            let items = value
                .as_array()?
                .iter()
                .map(|item| scalar_bits(scalar, item))
                .collect::<Result<Vec<_>, _>>()?;
            Literal::List {
                bits: items,
                element: element_code(scalar),
            }
        }
    })
}

fn validity_code(text: &str) -> u32 {
    match text {
        "Valid" => 0,
        "Predicted" => 1,
        "Unknown" => 2,
        "ReSync" => 3,
        other => panic!("unknown validity {other}"),
    }
}

fn decode_error_code(text: &str) -> u32 {
    match text {
        "TooShort" => 1,
        "CrcMismatch" => 2,
        "UnknownMessage" => 3,
        "Malformed" => 4,
        "StaleFrame" => 5,
        other => panic!("unknown decode error {other}"),
    }
}

fn load_vector(path: &Path) -> Vector {
    let text =
        fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let value = json(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let yaml = value.get("schema_yaml").unwrap().as_str().unwrap();
    let set = parse_schema(yaml)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .set;
    let message = &set.messages[0];
    let encoder_cfg = value.get("encoder").unwrap();
    let decoder_cfg = value.get("decoder").unwrap();
    let max_resets = match encoder_cfg.get("max_resets_per_frame").unwrap() {
        Json::Null => 0xffff,
        other => other.as_u64().unwrap() as u16,
    };

    let steps = value
        .get("steps")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            let op = match step.get("op").unwrap().as_str().unwrap() {
                "encode" => 0,
                "deliver" => 1,
                "feed_hex" => 2,
                "expect_decoded" => 3,
                "drop" => 4,
                other => panic!("unsupported step op {other}"),
            };
            let values = match step.optional("values") {
                Ok(Some(items)) => items
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(&message.fields)
                    .map(|(value, field)| literal(&field.ty, &message.enums, value).unwrap())
                    .collect(),
                _ => Vec::new(),
            };
            let frame = match step.optional("hex") {
                Ok(Some(hex)) => hex_bytes(hex.as_str().unwrap()),
                _ => Vec::new(),
            };
            let expect = step.optional("expect").unwrap();
            let expect_error = expect
                .and_then(|entry| entry.optional("error").unwrap())
                .map_or(0, |error| decode_error_code(error.as_str().unwrap()));
            let expect_frame = expect
                .and_then(|entry| entry.optional("frame_hex").unwrap())
                .map_or_else(Vec::new, |hex| hex_bytes(hex.as_str().unwrap()));
            let counts = expect
                .filter(|entry| entry.optional("n_reset").unwrap().is_some())
                .map(|entry| {
                    [
                        entry.get("n_reset").unwrap().as_u64().unwrap() as u32,
                        entry.get("n_included").unwrap().as_u64().unwrap() as u32,
                        entry.get("n_predicted").unwrap().as_u64().unwrap() as u32,
                        entry.get("n_refresh").unwrap().as_u64().unwrap() as u32,
                    ]
                });
            let field_values = match step.optional("fields") {
                Ok(Some(fields)) => fields
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(&message.fields)
                    .map(|(field, definition)| {
                        literal(&definition.ty, &message.enums, field.get("value").unwrap())
                            .unwrap()
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let field_validities = match step.optional("fields") {
                Ok(Some(fields)) => fields
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|field| validity_code(field.get("validity").unwrap().as_str().unwrap()))
                    .collect(),
                _ => Vec::new(),
            };
            Step {
                op,
                now_ns: step
                    .optional("now_ns")
                    .unwrap()
                    .map_or(0, |value| value.as_u64().unwrap()),
                values,
                from_step: step
                    .optional("from_step")
                    .unwrap()
                    .map_or(0, |value| value.as_u64().unwrap() as usize),
                frame,
                expect_error,
                expect_frame,
                counts,
                field_values,
                field_validities,
                expect_missed: step
                    .optional("missed")
                    .unwrap()
                    .map_or(0, |value| value.as_u64().unwrap() as u32),
                expect_resynced: step
                    .optional("resynced")
                    .unwrap()
                    .is_some_and(|value| value.as_bool().unwrap()),
            }
        })
        .collect();

    Vector {
        name: value.get("name").unwrap().as_str().unwrap().to_owned(),
        yaml: yaml.to_owned(),
        tick_ns: encoder_cfg.get("tick_ns").unwrap().as_u64().unwrap(),
        max_resets,
        resync_n: decoder_cfg.get("resync_n").unwrap().as_u64().unwrap() as u8,
        steps,
    }
}

fn emit_literal(source: &mut String, literal: &Literal, prefix: &str) -> String {
    let declaration = match literal {
        Literal::Scalar { .. } => String::new(),
        Literal::Str { text } => {
            let name = format!("{prefix}_text");
            source.push_str(&format!(
                "static const char {name}[] = {};\n",
                c_string(text)
            ));
            name
        }
        Literal::List { bits, .. } => {
            if bits.is_empty() {
                "NULL".to_owned()
            } else {
                let name = format!("{prefix}_items");
                source.push_str(&format!(
                    "static const uint64_t {name}[] = {{{}}};\n",
                    bits.iter()
                        .map(|bit| format!("{bit}ULL"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                name
            }
        }
    };
    let (kind, element, scalar, text, items, len) = match literal {
        Literal::Scalar { bits, element } => (
            0,
            *element,
            format!("{bits}ULL"),
            "NULL".into(),
            "NULL".into(),
            0,
        ),
        Literal::Str { text } => (
            1,
            0,
            "0ULL".into(),
            declaration.clone(),
            "NULL".into(),
            text.len(),
        ),
        Literal::List { bits, element } => (
            2,
            *element,
            "0ULL".into(),
            "NULL".into(),
            declaration.clone(),
            bits.len(),
        ),
    };
    format!("{{ {kind}u, {element}u, {scalar}, {text}, {items}, {len}ULL }}")
}

fn emit_array(source: &mut String, name: &str, ty: &str, items: &[String]) -> String {
    if items.is_empty() {
        return "NULL".to_owned();
    }
    source.push_str(&format!(
        "static const {ty} {name}[] = {{{}}};\n",
        items.join(", ")
    ));
    name.to_owned()
}

fn generate_sources(vectors: &[Vector]) -> (String, String) {
    let mut source = String::from("#include \"vectors.h\"\n\n");
    let mut step_arrays = Vec::new();

    for (vector_index, vector) in vectors.iter().enumerate() {
        let mut step_lines = Vec::new();
        for (step_index, step) in vector.steps.iter().enumerate() {
            let prefix = format!("v{vector_index}_s{step_index}");
            let mut values = Vec::new();
            for (index, literal) in step.values.iter().enumerate() {
                values.push(emit_literal(
                    &mut source,
                    literal,
                    &format!("{prefix}_v{index}"),
                ));
            }
            let value_array_name = emit_array(
                &mut source,
                &format!("{prefix}_values"),
                "CLiteral",
                &values,
            );

            let mut fields = Vec::new();
            for (index, literal) in step.field_values.iter().enumerate() {
                fields.push(emit_literal(
                    &mut source,
                    literal,
                    &format!("{prefix}_f{index}"),
                ));
            }
            let field_array_name = emit_array(
                &mut source,
                &format!("{prefix}_fields"),
                "CLiteral",
                &fields,
            );

            let validity_array_name = emit_array(
                &mut source,
                &format!("{prefix}_validities"),
                "uint32_t",
                &step
                    .field_validities
                    .iter()
                    .map(|code| format!("{code}u"))
                    .collect::<Vec<_>>(),
            );

            let frame_name = emit_array(
                &mut source,
                &format!("{prefix}_frame"),
                "uint8_t",
                &step
                    .frame
                    .iter()
                    .map(|byte| format!("0x{byte:02x}"))
                    .collect::<Vec<_>>(),
            );
            let expect_frame_name = emit_array(
                &mut source,
                &format!("{prefix}_expect"),
                "uint8_t",
                &step
                    .expect_frame
                    .iter()
                    .map(|byte| format!("0x{byte:02x}"))
                    .collect::<Vec<_>>(),
            );

            let [n_reset, n_included, n_predicted, n_refresh] = step.counts.unwrap_or([0; 4]);
            let has_counts = u32::from(step.counts.is_some());
            let has_decoded = u32::from(!step.field_values.is_empty());
            step_lines.push(format!(
                "{{ {}u, {}ULL, {}ULL, {}, {}ULL, {}, {}, {}ULL, {}, {}ULL, {}u, {}u, {}u, {}u, {}u, {}ULL, {}, {}, {}u, {}u, {}u }}",
                step.op,
                step.now_ns,
                step.values.len(),
                if step.values.is_empty() { "NULL".into() } else { value_array_name.clone() },
                step.from_step,
                if step.frame.is_empty() { "NULL".into() } else { frame_name.clone() },
                step.frame.len(),
                step.expect_error,
                if step.expect_frame.is_empty() { "NULL".into() } else { expect_frame_name.clone() },
                step.expect_frame.len(),
                n_reset,
                n_included,
                n_predicted,
                n_refresh,
                has_counts,
                step.field_values.len(),
                if step.field_values.is_empty() { "NULL".into() } else { field_array_name.clone() },
                if step.field_validities.is_empty() { "NULL".into() } else { validity_array_name.clone() },
                step.expect_missed,
                u32::from(step.expect_resynced),
                has_decoded,
            ));
        }
        let steps_name = format!("v{vector_index}_steps");
        source.push_str(&format!(
            "static const CStep {steps_name}[] = {{\n    {}\n}};\n",
            step_lines.join(",\n    ")
        ));
        step_arrays.push(steps_name);
    }

    for (index, vector) in vectors.iter().enumerate() {
        source.push_str(&format!(
            "static const CVector v{index} = {{ {}, {}, {}ULL, {}u, {}u, {}ULL, {} }};\n",
            c_string(&vector.name),
            c_string(&vector.yaml),
            vector.tick_ns,
            vector.max_resets,
            vector.resync_n,
            vector.steps.len(),
            step_arrays[index]
        ));
    }
    source.push_str(&format!(
        "const CVector PREDSYNC_C_VECTORS[] = {{{}}};\n",
        (0..vectors.len())
            .map(|index| format!("v{index}"))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    source.push_str(&format!(
        "const size_t PREDSYNC_C_VECTOR_COUNT = {}ULL;\n",
        vectors.len()
    ));

    (HEADER.to_owned(), source)
}

fn main() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let vectors = scenario_paths()
        .iter()
        .map(|path| load_vector(path))
        .collect::<Vec<_>>();
    assert_eq!(
        vectors.len(),
        22,
        "every scenario golden vector must be replayed"
    );

    let (header, source) = generate_sources(&vectors);
    fs::write(out_dir.join("vectors.h"), header).unwrap();
    fs::write(out_dir.join("vectors.c"), source).unwrap();

    let c_source = manifest.join("c/replay.c");
    let quickstart_source = manifest.join("../../examples/c/quickstart.c");
    let include_dir = manifest.join("../../crates/ffi/include");
    let archive = out_dir.join("libc_abi.a");
    let objects = [
        (c_source.clone(), "replay.o"),
        (quickstart_source.clone(), "quickstart.o"),
        (out_dir.join("vectors.c"), "vectors.o"),
    ]
    .map(|(source, name)| {
        let object = out_dir.join(name);
        let status = Command::new("cc")
            .args([
                "-std=c11", "-Wall", "-Wextra", "-Werror", "-O1", "-fPIC", "-c",
            ])
            .arg(&source)
            .args(["-o", &object.to_string_lossy()])
            .arg(format!("-I{}", include_dir.display()))
            .arg(format!("-I{}", out_dir.display()))
            .status()
            .expect("a C compiler is required for the M11 C ABI tests");
        assert!(
            status.success(),
            "C compilation failed for {}",
            source.display()
        );
        object
    });
    let status = Command::new("ar")
        .arg("rcs")
        .arg(&archive)
        .args(&objects)
        .status()
        .expect("ar is required for the M11 C ABI tests");
    assert!(status.success(), "C replay archiving failed");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=c_abi");
    for path in scenario_paths() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    for path in [
        c_source,
        quickstart_source,
        manifest.join("../../crates/ffi/include/predsync.h"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
