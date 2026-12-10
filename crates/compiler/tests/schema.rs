use predsync_compiler::{ParsedSchema, parse_schema, parse_schemas};
use predsync_core::hash::message_id;
use predsync_schema::{
    FieldSchema, FieldType, MessageSchema, PredictorKind, ScalarType, SchemaError, SchemaSet,
    ToleranceMode, WarningKind, ref_::PredictorKindRef,
};

const FULL_SCHEMA: &str = r#"
namespace: robot
name: pose
id: 12
sync:
  refresh: 10
  reset: 50
  max_resets_per_frame: 2
enums:
  - name: Status
    variants: [Idle, Moving, Fault]
fields:
  - name: x
    type: f32
    quantise: 0.01
    range: [-100.0, 100.0]
    predictor: { type: linear, window: 5 }
    tolerance: { abs: 0.01, rel: 0.01, mode: all }
    refresh: 10
    reset: 50
  - name: flags
    type: u8
  - name: mode
    type: Status
    predictor: { type: hold_last }
  - name: waypoint_ids
    type: [u16]
    max_len: 32
  - name: label
    type: string
    max_len: 64
    predictor: { type: hold_last }
"#;

fn field_yaml(lines: &[&str]) -> String {
    let mut yaml = String::from("  - ");
    yaml.push_str(lines[0]);
    yaml.push('\n');
    for line in &lines[1..] {
        yaml.push_str("    ");
        yaml.push_str(line);
        yaml.push('\n');
    }
    yaml
}

fn schema(fields: &[&[&str]]) -> String {
    let mut yaml = String::from("name: test\nfields:\n");
    for lines in fields {
        yaml.push_str(&field_yaml(lines));
    }
    yaml
}

fn assert_error_kind(yaml: &str, expected: SchemaError) {
    let got = parse_schema(yaml).unwrap_err();
    assert_eq!(
        std::mem::discriminant(&got),
        std::mem::discriminant(&expected),
        "expected {expected:?}, got {got:?}"
    );
}

fn parsed(yaml: &str) -> ParsedSchema {
    parse_schema(yaml).unwrap()
}

fn set(yaml: &str) -> SchemaSet {
    parsed(yaml).set
}

fn message(yaml: &str) -> MessageSchema {
    set(yaml).messages.into_iter().next().unwrap()
}

fn field(yaml: &str) -> FieldSchema {
    message(yaml).fields.into_iter().next().unwrap()
}

#[test]
fn parse_minimal_schema() {
    let parsed = parsed("name: tiny\nfields:\n  - name: v\n    type: f64\n");
    assert_eq!(parsed.set.messages.len(), 1);
    assert!(parsed.warnings.is_empty());
    let message = &parsed.set.messages[0];
    assert_eq!(message.name, "tiny");
    assert_eq!(message.namespace, None);
    assert_eq!(message.id, message_id("tiny"));
    assert_eq!(message.fields.len(), 1);
    assert_eq!(message.fields[0].name, "v");
    assert_eq!(message.fields[0].ty, FieldType::Scalar(ScalarType::F64));
    assert!(!parsed.set.id_byte_present());
}

#[test]
fn parse_full_schema() {
    let parsed = parsed(FULL_SCHEMA);
    assert!(parsed.warnings.is_empty());
    let message = &parsed.set.messages[0];
    assert_eq!(message.namespace.as_deref(), Some("robot"));
    assert_eq!(message.name, "pose");
    assert_eq!(message.id, 12);
    let sync = message.sync.as_ref().unwrap();
    assert_eq!(sync.refresh, Some(10));
    assert_eq!(sync.reset, Some(50));
    assert_eq!(sync.max_resets_per_frame, Some(2));
    assert_eq!(message.enums.len(), 1);
    assert_eq!(message.enums[0].name, "Status");
    assert_eq!(message.enums[0].variants, ["Idle", "Moving", "Fault"]);
    assert_eq!(message.fields.len(), 5);

    let x = &message.fields[0];
    assert_eq!(x.ty, FieldType::Scalar(ScalarType::F32));
    assert_eq!(x.quantise, Some(0.01));
    assert_eq!(x.range, Some((-100.0, 100.0)));
    let predictor = x.predictor.as_ref().unwrap();
    assert_eq!(predictor.kind, PredictorKind::Linear);
    assert_eq!(predictor.window, Some(5));
    let tolerance = x.tolerance.as_ref().unwrap();
    assert_eq!(tolerance.abs, Some(0.01));
    assert_eq!(tolerance.rel, Some(0.01));
    assert_eq!(tolerance.mode, ToleranceMode::All);
    assert_eq!(x.refresh, Some(10));
    assert_eq!(x.reset, Some(50));
}

#[test]
fn field_order_preserved() {
    let message = message(FULL_SCHEMA);
    let names: Vec<_> = message.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["x", "flags", "mode", "waypoint_ids", "label"]);
}

#[test]
fn error_duplicate_field() {
    let yaml = schema(&[&["name: x", "type: u8"], &["name: x", "type: u16"]]);
    assert_error_kind(&yaml, SchemaError::DuplicateField(0));
}

#[test]
fn error_unknown_type() {
    let yaml = schema(&[&["name: p", "type: vec3"]]);
    assert_error_kind(&yaml, SchemaError::UnknownType(String::new()));
}

#[test]
fn parse_custom_predictor_kind() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: kalman, window: 4 }",
        "tolerance: { abs: 0.1 }",
    ]]);
    let field = field(&yaml);
    let predictor = field.predictor.as_ref().unwrap();
    assert_eq!(
        predictor.kind,
        PredictorKind::Custom(String::from("kalman"))
    );
    assert_eq!(predictor.window, Some(4));
}

#[test]
fn parse_ewma_predictor_kind_and_alpha() {
    let yaml = schema(&[&[
        "name: p",
        "type: f64",
        "predictor: { type: ewma, alpha: 0.25 }",
        "tolerance: { abs: 0.1 }",
    ]]);
    let predictor = field(&yaml).predictor.unwrap();
    assert_eq!(predictor.kind, PredictorKind::Ewma);
    assert_eq!(predictor.alpha, Some(0.25));
    assert_eq!(predictor.window, None);
    assert_eq!(predictor.kind.min_samples(), 1);
    assert!(!predictor.kind.needs_window());

    let borrowed = set(&yaml);
    let borrowed = borrowed.as_schema_ref();
    let predictor = borrowed.messages.as_slice()[0].fields.as_slice()[0]
        .predictor
        .unwrap();
    assert_eq!(predictor.kind, PredictorKindRef::Ewma);
    assert_eq!(predictor.alpha, Some(0.25));
}

#[test]
fn ewma_fingerprint_includes_alpha() {
    let yaml = |alpha: f64| {
        schema(&[&[
            "name: p",
            "type: f64",
            &format!("predictor: {{ type: ewma, alpha: {alpha} }}"),
            "tolerance: { abs: 0.1 }",
        ]])
    };
    assert_ne!(
        set(&yaml(0.25)).predictor_fingerprint(),
        set(&yaml(0.5)).predictor_fingerprint()
    );
}

#[test]
fn error_ewma_without_alpha() {
    let yaml = schema(&[&[
        "name: p",
        "type: f64",
        "predictor: { type: ewma }",
        "tolerance: { abs: 0.1 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::MissingPredictorParam(String::new()));
}

#[test]
fn error_ewma_alpha_out_of_range() {
    for alpha in ["0", "-0.5", "1.5"] {
        let yaml = schema(&[&[
            "name: p",
            "type: f64",
            &format!("predictor: {{ type: ewma, alpha: {alpha} }}"),
            "tolerance: { abs: 0.1 }",
        ]]);
        let error = parse_schema(&yaml).unwrap_err().to_string();
        assert!(error.contains("alpha must be finite"), "{alpha}: {error}");
    }
}

#[test]
fn error_ewma_window_and_alpha_on_other_predictors() {
    let yaml = schema(&[&[
        "name: p",
        "type: f64",
        "predictor: { type: ewma, alpha: 0.5, window: 3 }",
        "tolerance: { abs: 0.1 }",
    ]]);
    let error = parse_schema(&yaml).unwrap_err().to_string();
    assert!(error.contains("window is not valid for ewma"), "{error}");

    let yaml = schema(&[&[
        "name: p",
        "type: f64",
        "predictor: { type: linear, window: 2, alpha: 0.5 }",
        "tolerance: { abs: 0.1 }",
    ]]);
    let error = parse_schema(&yaml).unwrap_err().to_string();
    assert!(error.contains("alpha is only valid for ewma"), "{error}");
}

#[test]
fn error_ewma_not_allowed_for_opaque_field() {
    let yaml = schema(&[&[
        "name: p",
        "type: bool",
        "predictor: { type: ewma, alpha: 0.5 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::PredictorNotAllowedForType(0));
}

#[test]
fn error_missing_predictor_param() {
    let yaml = schema(&[&["name: p", "type: f32", "predictor: { type: linear }"]]);
    assert_error_kind(&yaml, SchemaError::MissingPredictorParam(String::new()));
}

#[test]
fn error_window_too_small() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 1 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::WindowTooSmall(0));
}

#[test]
fn error_window_too_large() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 65 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::WindowTooLarge(0));
}

#[test]
fn error_predictor_without_tolerance() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 2 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::PredictorWithoutTolerance(0));
}

#[test]
fn error_tolerance_without_predictor() {
    let yaml = schema(&[&["name: p", "type: f32", "tolerance: { abs: 0.1 }"]]);
    assert_error_kind(&yaml, SchemaError::ToleranceWithoutPredictor(0));
}

#[test]
fn error_no_tolerance_bound() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 2 }",
        "tolerance: {}",
    ]]);
    assert_error_kind(&yaml, SchemaError::NoToleranceBound(0));
}

#[test]
fn error_tolerance_below_quantise_step() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "quantise: 0.01",
        "predictor: { type: linear, window: 2 }",
        "tolerance: { abs: 0.001 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::ToleranceBelowQuantiseStep(0));
}

#[test]
fn error_range_without_quantise() {
    let yaml = schema(&[&["name: p", "type: f32", "range: [0.0, 1.0]"]]);
    assert_error_kind(&yaml, SchemaError::RangeWithoutQuantise(0));
}

#[test]
fn error_invalid_range() {
    let yaml = schema(&[&["name: p", "type: f32", "quantise: 0.1", "range: [1.0, 0.0]"]]);
    assert_error_kind(&yaml, SchemaError::InvalidRange(0));
}

#[test]
fn error_quantise_not_positive() {
    let yaml = schema(&[&["name: p", "type: f32", "quantise: 0.0"]]);
    assert_error_kind(&yaml, SchemaError::QuantiseNotPositive(0));
}

#[test]
fn error_quantise_not_allowed_for_type() {
    let yaml = schema(&[&["name: p", "type: bool", "quantise: 1.0"]]);
    assert_error_kind(&yaml, SchemaError::QuantiseNotAllowedForType(0));
}

#[test]
fn error_reset_not_multiple_of_refresh() {
    let yaml = format!(
        "name: test\nsync:\n  refresh: 10\n  reset: 25\nfields:\n{}\n",
        field_yaml(&[
            "name: p",
            "type: f32",
            "predictor: { type: linear, window: 2 }",
            "tolerance: { abs: 0.1 }",
        ])
    );
    assert_error_kind(&yaml, SchemaError::ResetNotMultipleOfRefresh(0));
}

#[test]
fn error_refresh_below_window() {
    let yaml = format!(
        "name: test\nsync:\n  refresh: 3\nfields:\n{}\n",
        field_yaml(&[
            "name: p",
            "type: f32",
            "predictor: { type: linear, window: 5 }",
            "tolerance: { abs: 0.1 }",
        ])
    );
    assert_error_kind(&yaml, SchemaError::RefreshBelowWindow(0));
}

#[test]
fn error_zero_period() {
    let yaml = "name: test\nsync:\n  refresh: 0\nfields:\n  - name: p\n    type: u8\n";
    assert_error_kind(yaml, SchemaError::ZeroPeriod(0));
}

#[test]
fn error_too_many_fields() {
    let mut yaml = String::from("name: test\nfields:\n");
    for i in 0..65 {
        yaml.push_str(&field_yaml(&[&format!("name: f{i}"), "type: u8"]));
    }
    assert_error_kind(&yaml, SchemaError::TooManyFields(0));
}

#[test]
fn error_unknown_enum() {
    let yaml = schema(&[&["name: p", "type: Missing"]]);
    assert_error_kind(&yaml, SchemaError::UnknownEnum(0));
}

#[test]
fn error_duplicate_enum() {
    let yaml = "name: test\nenums:\n  - name: Mode\n    variants: [A]\n  - name: Mode\n    variants: [B]\nfields:\n  - name: p\n    type: Mode\n";
    assert_error_kind(yaml, SchemaError::DuplicateEnum(0));
}

#[test]
fn error_enum_no_variants() {
    let yaml = "name: test\nenums:\n  - name: Mode\n    variants: []\nfields:\n  - name: p\n    type: Mode\n";
    assert_error_kind(yaml, SchemaError::EnumNoVariants(0));
}

#[test]
fn error_duplicate_variant() {
    let yaml = "name: test\nenums:\n  - name: Mode\n    variants: [A, A]\nfields:\n  - name: p\n    type: Mode\n";
    assert_error_kind(yaml, SchemaError::DuplicateVariant(0));
}

#[test]
fn error_enum_too_large() {
    let mut variants = String::from("variants: [");
    for i in 0..65_537 {
        if i > 0 {
            variants.push_str(", ");
        }
        variants.push_str(&format!("V{i}"));
    }
    variants.push(']');
    let yaml = format!(
        "name: test\nenums:\n  - name: Mode\n    {variants}\nfields:\n  - name: p\n    type: Mode\n"
    );
    assert_error_kind(&yaml, SchemaError::EnumTooLarge(0));
}

#[test]
fn error_invalid_identifier() {
    let yaml = schema(&[&["name: 1bad", "type: u8"]]);
    assert_error_kind(&yaml, SchemaError::InvalidIdentifier(String::new()));
}

#[test]
fn error_missing_max_len() {
    let yaml = schema(&[&["name: label", "type: string"]]);
    assert_error_kind(&yaml, SchemaError::MissingMaxLen(0));
}

#[test]
fn error_max_len_on_fixed_type() {
    let yaml = schema(&[&["name: p", "type: u8", "max_len: 4"]]);
    assert_error_kind(&yaml, SchemaError::MaxLenOnFixedType(0));
}

#[test]
fn error_zero_max_len() {
    let yaml = schema(&[&["name: label", "type: string", "max_len: 0"]]);
    assert_error_kind(&yaml, SchemaError::ZeroMaxLen(0));
}

#[test]
fn error_list_element_not_scalar() {
    let yaml = schema(&[&["name: labels", "type: [string]", "max_len: 4"]]);
    assert_error_kind(&yaml, SchemaError::ListElementNotScalar(0));
}

#[test]
fn parse_list_type_as_one_element_sequence() {
    let yaml = schema(&[&["name: ids", "type: [u16]", "max_len: 4"]]);
    assert_eq!(field(&yaml).ty, FieldType::List(ScalarType::U16));
}

#[test]
fn error_legacy_list_type_spelling() {
    let yaml = schema(&[&["name: ids", "type: \"list[u16]\"", "max_len: 4"]]);
    let error = parse_schema(&yaml).unwrap_err().to_string();
    assert!(error.contains("list types are written as [u16]"), "{error}");
}

#[test]
fn error_malformed_list_type() {
    for type_line in ["type: []", "type: [u16, u8]", "type: [[u16]]"] {
        let yaml = schema(&[&["name: ids", type_line, "max_len: 4"]]);
        let error = parse_schema(&yaml).unwrap_err();
        assert!(
            matches!(
                error,
                SchemaError::ListElementNotScalar(0) | SchemaError::Unsupported(_)
            ),
            "{type_line}: {error:?}"
        );
    }
}

#[test]
fn error_legacy_predictor_kind_key() {
    let yaml = schema(&[&[
        "name: p",
        "type: f64",
        "predictor: { kind: linear, window: 2 }",
        "tolerance: { abs: 0.1 }",
    ]]);
    let error = parse_schema(&yaml).unwrap_err().to_string();
    assert!(error.contains("predictor kind is spelled type"), "{error}");
}

#[test]
fn error_predictor_not_allowed_for_type() {
    let yaml = schema(&[&[
        "name: label",
        "type: string",
        "max_len: 8",
        "predictor: { type: linear, window: 2 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::PredictorNotAllowedForType(0));
}

#[test]
fn error_tolerance_not_allowed_for_type() {
    let yaml = schema(&[&[
        "name: label",
        "type: string",
        "max_len: 8",
        "predictor: { type: hold_last }",
        "tolerance: { abs: 0.1 }",
    ]]);
    assert_error_kind(&yaml, SchemaError::ToleranceNotAllowedForType(0));
}

#[test]
fn error_unsupported() {
    assert_error_kind(
        "version: 2\nname: test\nfields:\n  - name: p\n    type: u8\n",
        SchemaError::Unsupported(String::new()),
    );
}

#[test]
fn warning_no_recovery_configured() {
    let parsed = parsed(&schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 2 }",
        "tolerance: { abs: 0.1 }",
    ]]));
    assert_eq!(parsed.warnings.len(), 1);
    assert_eq!(parsed.warnings[0].kind, WarningKind::NoRecoveryConfigured);
    assert!(
        parsed.warnings[0]
            .message
            .contains("no recovery on a one-way link beyond the startup Reset")
    );
}

#[test]
fn message_id_default_and_override() {
    let default = message("namespace: robot\nname: pose\nfields:\n  - name: p\n    type: u8\n");
    assert_eq!(default.id, message_id("robot.pose"));

    let overridden = message("name: pose\nid: 200\nfields:\n  - name: p\n    type: u8\n");
    assert_eq!(overridden.id, 200);
}

#[test]
fn ids_not_dependent_on_other_messages_in_set() {
    let alone = message("namespace: robot\nname: pose\nfields:\n  - name: p\n    type: u8\n");
    let with_others = set(
        "messages:\n  - namespace: robot\n    name: pose\n    fields:\n      - name: p\n        type: u8\n  - name: other\n    fields:\n      - name: q\n        type: u16\n",
    );
    assert_eq!(with_others.messages.len(), 2);
    assert_eq!(with_others.messages[0].id, alone.id);
    assert_eq!(with_others.messages[0].qualified_name(), "robot.pose");
}

#[test]
fn schema_set_id_byte_present_iff_more_than_one_message() {
    let one = set("name: one\nfields:\n  - name: p\n    type: u8\n");
    assert!(!one.id_byte_present());
    let two = set(
        "messages:\n  - name: one\n    fields:\n      - name: p\n        type: u8\n  - name: two\n    fields:\n      - name: q\n        type: u8\n",
    );
    assert!(two.id_byte_present());
}

#[test]
fn parse_is_deterministic() {
    assert_eq!(parsed(FULL_SCHEMA), parsed(FULL_SCHEMA));
}

#[test]
fn auto_tolerance_is_unsupported_error() {
    let yaml = schema(&[&[
        "name: p",
        "type: f32",
        "predictor: { type: linear, window: 2 }",
        "tolerance: { auto: true }",
    ]]);
    match parse_schema(&yaml).unwrap_err() {
        SchemaError::Unsupported(text) => assert!(text.contains("auto tolerance"), "{text}"),
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn parse_enum_variants_in_order() {
    let message = message(FULL_SCHEMA);
    assert_eq!(message.enums[0].variants, ["Idle", "Moving", "Fault"]);
    assert_eq!(
        message.fields[2].ty,
        FieldType::Scalar(ScalarType::Enum("Status".into()))
    );
}

#[test]
fn parse_list_of_enum() {
    let yaml = "name: test\nenums:\n  - name: Mode\n    variants: [A, B]\nfields:\n  - name: modes\n    type: [Mode]\n    max_len: 4\n";
    let field = field(yaml);
    assert_eq!(
        field.ty,
        FieldType::List(ScalarType::Enum(String::from("Mode")))
    );
    assert_eq!(field.max_len, Some(4));
}

#[test]
fn parse_string_and_list_with_max_len() {
    let message = message(FULL_SCHEMA);
    assert_eq!(message.fields[3].ty, FieldType::List(ScalarType::U16));
    assert_eq!(message.fields[3].max_len, Some(32));
    assert_eq!(message.fields[4].ty, FieldType::String);
    assert_eq!(message.fields[4].max_len, Some(64));
}

#[test]
fn parse_schemas_merges_single_message_documents() {
    let a = "name: alpha\nfields:\n  - name: x\n    type: u8\n";
    let b = "name: beta\nfields:\n  - name: y\n    type: u8\n";
    let parsed = parse_schemas(&[a, b]).unwrap();
    assert_eq!(parsed.set.messages.len(), 2);
}
