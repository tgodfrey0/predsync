//! YAML front end: parses the v1 grammar into schema types without validating it.

use predsync_core::hash::message_id;
use predsync_schema::{
    EnumDef, FieldSchema, FieldType, MessageSchema, PredictorKind, PredictorSpec, ScalarType,
    SchemaError, SyncDefaults, ToleranceMode, ToleranceSpec, is_identifier,
};
use serde_yaml::{Mapping, Value as Yaml};
use std::collections::BTreeMap;
use std::string::String;
use std::vec::Vec;

/// Parse YAML into a schema set and hand it to the validator.
pub fn parse_schema(source: &str) -> Result<predsync_schema::ParsedSchema, SchemaError> {
    let root: Yaml = serde_yaml::from_str(source)
        .map_err(|error| SchemaError::Unsupported(error.to_string()))?;
    let root_mapping = root
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("schema root must be a mapping".into()))?;
    let messages = match get(root_mapping, "messages") {
        Some(value) => {
            reject_keys(root_mapping, &["messages"])?;
            let sequence = value
                .as_sequence()
                .ok_or_else(|| SchemaError::Unsupported("messages must be a sequence".into()))?;
            sequence
                .iter()
                .map(parse_message)
                .collect::<Result<Vec<_>, _>>()?
        }
        None => vec![parse_message(&root)?],
    };
    super::validate::validate(messages)
}

/// Parse multiple single-document YAML sources into one schema set.
///
/// This is convenience sugar for applications that keep one message per file.
/// It merges the messages and re-runs validation, including message-ID collision
/// checks across all sources.
pub fn parse_schemas(sources: &[&str]) -> Result<predsync_schema::ParsedSchema, SchemaError> {
    let mut messages = Vec::new();
    let mut ids: BTreeMap<u8, String> = BTreeMap::new();

    for source in sources {
        let parsed = parse_schema(source)?;
        for message in parsed.set.messages {
            let qualified = message.qualified_name();
            match ids.entry(message.id) {
                std::collections::btree_map::Entry::Occupied(existing) => {
                    if existing.get() != &qualified {
                        return Err(SchemaError::Unsupported(format!(
                            "message ID {} collision: {} and {}",
                            message.id,
                            existing.get(),
                            qualified
                        )));
                    }
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(qualified);
                }
            }
            messages.push(message);
        }
    }

    super::validate::validate(messages)
}

fn get<'a>(mapping: &'a Mapping, key: &str) -> Option<&'a Yaml> {
    mapping.get(Yaml::String(String::from(key)))
}

fn reject_keys(mapping: &Mapping, allowed: &[&str]) -> Result<(), SchemaError> {
    for (key, _) in mapping {
        let Some(key) = key.as_str() else {
            return Err(SchemaError::Unsupported("non-string key".into()));
        };
        if !allowed.contains(&key) {
            return Err(SchemaError::Unsupported(format!("unknown key {key}")));
        }
    }
    Ok(())
}

fn required_string(mapping: &Mapping, key: &str) -> Result<String, SchemaError> {
    let value =
        get(mapping, key).ok_or_else(|| SchemaError::Unsupported(format!("missing {key}")))?;
    value
        .as_str()
        .map(String::from)
        .ok_or_else(|| SchemaError::Unsupported(format!("{key} must be a string")))
}

fn optional_string(mapping: &Mapping, key: &str) -> Result<Option<String>, SchemaError> {
    match get(mapping, key) {
        None | Some(Yaml::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(String::from)
            .map(Some)
            .ok_or_else(|| SchemaError::Unsupported(format!("{key} must be a string"))),
    }
}

fn as_u64(value: &Yaml, key: &str) -> Result<u64, SchemaError> {
    value
        .as_u64()
        .ok_or_else(|| SchemaError::Unsupported(format!("{key} must be a non-negative integer")))
}

fn number_as_f64(value: &Yaml, key: &str) -> Result<f64, SchemaError> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|number| number as f64))
        .or_else(|| value.as_u64().map(|number| number as f64))
        .ok_or_else(|| SchemaError::Unsupported(format!("{key} must be a number")))
}

fn parse_message(value: &Yaml) -> Result<MessageSchema, SchemaError> {
    let mapping = value
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("message must be a mapping".into()))?;
    reject_keys(
        mapping,
        &["namespace", "name", "id", "sync", "enums", "fields"],
    )?;

    let name = required_string(mapping, "name")?;
    let namespace = optional_string(mapping, "namespace")?;
    let id = match get(mapping, "id") {
        None | Some(Yaml::Null) => {
            let qualified = match &namespace {
                Some(prefix) => format!("{prefix}.{name}"),
                None => name.clone(),
            };
            message_id(&qualified)
        }
        Some(value) => {
            let id = as_u64(value, "id")?;
            u8::try_from(id)
                .map_err(|_| SchemaError::Unsupported("id must be in 0..=255".into()))?
        }
    };
    let sync = match get(mapping, "sync") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(parse_sync(value)?),
    };
    let enums = match get(mapping, "enums") {
        None | Some(Yaml::Null) => Vec::new(),
        Some(value) => parse_enums(value)?,
    };
    let fields = match get(mapping, "fields") {
        Some(value) => parse_fields(value, &enums)?,
        None => return Err(SchemaError::Unsupported("fields are required".into())),
    };

    Ok(MessageSchema {
        namespace,
        name,
        id,
        sync,
        enums,
        fields,
    })
}

fn parse_sync(value: &Yaml) -> Result<SyncDefaults, SchemaError> {
    let mapping = value
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("sync must be a mapping".into()))?;
    reject_keys(mapping, &["refresh", "reset", "max_resets_per_frame"])?;
    let refresh = parse_optional_u32(mapping, "refresh")?;
    let reset = parse_optional_u32(mapping, "reset")?;
    let max_resets_per_frame = match get(mapping, "max_resets_per_frame") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            let cap = as_u64(value, "max_resets_per_frame")?;
            Some(u8::try_from(cap).map_err(|_| {
                SchemaError::Unsupported("max_resets_per_frame is too large".into())
            })?)
        }
    };
    Ok(SyncDefaults {
        refresh,
        reset,
        max_resets_per_frame,
    })
}

fn parse_optional_u32(mapping: &Mapping, key: &str) -> Result<Option<u32>, SchemaError> {
    match get(mapping, key) {
        None | Some(Yaml::Null) => Ok(None),
        Some(value) => {
            let number = as_u64(value, key)?;
            u32::try_from(number)
                .map(Some)
                .map_err(|_| SchemaError::Unsupported(format!("{key} is too large")))
        }
    }
}

fn parse_enums(value: &Yaml) -> Result<Vec<EnumDef>, SchemaError> {
    let sequence = value
        .as_sequence()
        .ok_or_else(|| SchemaError::Unsupported("enums must be a sequence".into()))?;
    sequence
        .iter()
        .map(|item| {
            let mapping = item
                .as_mapping()
                .ok_or_else(|| SchemaError::Unsupported("enum must be a mapping".into()))?;
            reject_keys(mapping, &["name", "variants"])?;
            let name = required_string(mapping, "name")?;
            let variants = get(mapping, "variants")
                .and_then(Yaml::as_sequence)
                .ok_or_else(|| SchemaError::Unsupported("variants must be a sequence".into()))?
                .iter()
                .map(|variant| {
                    variant
                        .as_str()
                        .map(String::from)
                        .ok_or_else(|| SchemaError::Unsupported("variant must be a string".into()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(EnumDef { name, variants })
        })
        .collect()
}

fn parse_fields(value: &Yaml, enums: &[EnumDef]) -> Result<Vec<FieldSchema>, SchemaError> {
    let sequence = value
        .as_sequence()
        .ok_or_else(|| SchemaError::Unsupported("fields must be a sequence".into()))?;
    sequence
        .iter()
        .enumerate()
        .map(|(index, item)| parse_field(item, enums, index))
        .collect()
}

fn parse_field(value: &Yaml, enums: &[EnumDef], index: usize) -> Result<FieldSchema, SchemaError> {
    let mapping = value
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("field must be a mapping".into()))?;
    reject_keys(
        mapping,
        &[
            "name",
            "type",
            "quantise",
            "range",
            "predictor",
            "tolerance",
            "refresh",
            "reset",
            "max_len",
        ],
    )?;
    let name = required_string(mapping, "name")?;
    let type_value =
        get(mapping, "type").ok_or_else(|| SchemaError::Unsupported("missing type".into()))?;
    let ty = parse_field_type(type_value, enums, index)?;
    let quantise = match get(mapping, "quantise") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(number_as_f64(value, "quantise")?),
    };
    let range = match get(mapping, "range") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            let bounds = value.as_sequence().ok_or_else(|| {
                SchemaError::Unsupported("range must be a two-element sequence".into())
            })?;
            if bounds.len() != 2 {
                return Err(SchemaError::Unsupported(
                    "range must have exactly two bounds".into(),
                ));
            }
            Some((
                number_as_f64(&bounds[0], "range lower bound")?,
                number_as_f64(&bounds[1], "range upper bound")?,
            ))
        }
    };
    let predictor = match get(mapping, "predictor") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(parse_predictor(value)?),
    };
    let tolerance = match get(mapping, "tolerance") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(parse_tolerance(value)?),
    };
    let refresh = parse_optional_u32(mapping, "refresh")?;
    let reset = parse_optional_u32(mapping, "reset")?;
    let max_len = match get(mapping, "max_len") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            let length = as_u64(value, "max_len")?;
            Some(
                u16::try_from(length)
                    .map_err(|_| SchemaError::Unsupported("max_len is too large".into()))?,
            )
        }
    };

    Ok(FieldSchema {
        name,
        ty,
        quantise,
        range,
        predictor,
        tolerance,
        refresh,
        reset,
        max_len,
    })
}

fn parse_field_type(
    value: &Yaml,
    enums: &[EnumDef],
    index: usize,
) -> Result<FieldType, SchemaError> {
    if let Some(name) = value.as_str() {
        if name.starts_with("list[") {
            return Err(SchemaError::Unsupported(
                "list types are written as [u16], not list[u16]".into(),
            ));
        }
        if let Some(scalar) = builtin_scalar(name) {
            return Ok(FieldType::Scalar(scalar));
        }
        if name == "string" {
            return Ok(FieldType::String);
        }
        if enums.iter().any(|enum_def| enum_def.name == name) {
            return Ok(FieldType::Scalar(ScalarType::Enum(String::from(name))));
        }
        return Err(unknown_name_error(name, index));
    }
    if let Some(sequence) = value.as_sequence() {
        if sequence.len() != 1 {
            return Err(SchemaError::Unsupported(
                "list type must have exactly one element type".into(),
            ));
        }
        let Some(name) = sequence[0].as_str() else {
            return Err(SchemaError::ListElementNotScalar(index));
        };
        if name.starts_with("list[") {
            return Err(SchemaError::ListElementNotScalar(index));
        }
        return Ok(FieldType::List(parse_scalar_type(name, enums, index)?));
    }
    Err(SchemaError::Unsupported(
        "type must be a string or a one-element list".into(),
    ))
}

fn parse_scalar_type(
    name: &str,
    enums: &[EnumDef],
    index: usize,
) -> Result<ScalarType, SchemaError> {
    if let Some(scalar) = builtin_scalar(name) {
        return Ok(scalar);
    }
    if name == "string" || name.starts_with("list[") {
        return Err(SchemaError::ListElementNotScalar(index));
    }
    if enums.iter().any(|enum_def| enum_def.name == name) {
        return Ok(ScalarType::Enum(String::from(name)));
    }
    Err(unknown_name_error(name, index))
}

fn builtin_scalar(name: &str) -> Option<ScalarType> {
    Some(match name {
        "bool" => ScalarType::Bool,
        "u8" => ScalarType::U8,
        "u16" => ScalarType::U16,
        "u32" => ScalarType::U32,
        "u64" => ScalarType::U64,
        "i8" => ScalarType::I8,
        "i16" => ScalarType::I16,
        "i32" => ScalarType::I32,
        "i64" => ScalarType::I64,
        "f32" => ScalarType::F32,
        "f64" => ScalarType::F64,
        _ => return None,
    })
}

fn unknown_name_error(name: &str, index: usize) -> SchemaError {
    if is_identifier(name) && name.chars().next().is_some_and(char::is_uppercase) {
        SchemaError::UnknownEnum(index)
    } else {
        SchemaError::UnknownType(String::from(name))
    }
}

fn parse_predictor(value: &Yaml) -> Result<PredictorSpec, SchemaError> {
    let mapping = value
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("predictor must be a mapping".into()))?;
    if get(mapping, "kind").is_some() {
        return Err(SchemaError::Unsupported(
            "predictor kind is spelled type, not kind".into(),
        ));
    }
    reject_keys(mapping, &["type", "window", "alpha", "params", "version"])?;
    let kind_name = required_string(mapping, "type")?;
    let kind = match kind_name.as_str() {
        "linear" => PredictorKind::Linear,
        "quadratic" => PredictorKind::Quadratic,
        "cubic" => PredictorKind::Cubic,
        "ewma" => PredictorKind::Ewma,
        "hold_last" => PredictorKind::HoldLast,
        other => {
            if !is_identifier(other) {
                return Err(SchemaError::InvalidIdentifier(String::from(other)));
            }
            PredictorKind::Custom(String::from(other))
        }
    };
    let alpha = match get(mapping, "alpha") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            if kind != PredictorKind::Ewma {
                return Err(SchemaError::Unsupported(format!(
                    "alpha is only valid for ewma, not {kind_name}"
                )));
            }
            let alpha = number_as_f64(value, "alpha")?;
            if !alpha.is_finite() || alpha <= 0.0 || alpha > 1.0 {
                return Err(SchemaError::Unsupported(
                    "alpha must be finite and in (0, 1]".into(),
                ));
            }
            Some(alpha)
        }
    };
    let window = match get(mapping, "window") {
        None | Some(Yaml::Null) => None,
        Some(value) => {
            if !kind.needs_window() {
                return Err(SchemaError::Unsupported(format!(
                    "window is not valid for {kind_name}"
                )));
            }
            let number = as_u64(value, "window")?;
            Some(
                u8::try_from(number)
                    .map_err(|_| SchemaError::Unsupported("window is too large".into()))?,
            )
        }
    };
    let params = match get(mapping, "params") {
        None | Some(Yaml::Null) => Vec::new(),
        Some(Yaml::Mapping(params)) => parse_predictor_params(params)?,
        Some(_) => {
            return Err(SchemaError::Unsupported(
                "predictor params must be a mapping".into(),
            ));
        }
    };
    let version = match get(mapping, "version") {
        None | Some(Yaml::Null) => None,
        Some(value) => Some(as_u64(value, "version")?),
    };
    if !kind.is_custom() && (!params.is_empty() || version.is_some()) {
        return Err(SchemaError::Unsupported(
            "params and version are only valid for custom predictors".into(),
        ));
    }
    if kind.is_custom() && window.is_none() {
        return Err(SchemaError::MissingPredictorParam(String::from("window")));
    }
    if kind == PredictorKind::Ewma && alpha.is_none() {
        return Err(SchemaError::MissingPredictorParam(String::from("alpha")));
    }
    Ok(PredictorSpec {
        kind,
        window,
        alpha,
        params,
        version,
    })
}

fn parse_predictor_params(
    mapping: &Mapping,
) -> Result<Vec<(String, predsync_schema::PredictorParamValue)>, SchemaError> {
    let mut params = Vec::with_capacity(mapping.len());
    for (key, value) in mapping {
        let Some(key) = key.as_str() else {
            return Err(SchemaError::Unsupported(
                "predictor param name must be a string".into(),
            ));
        };
        if !is_identifier(key) {
            return Err(SchemaError::InvalidIdentifier(String::from(key)));
        }
        let parsed = if let Some(v) = value.as_i64() {
            predsync_schema::PredictorParamValue::Int(v)
        } else if let Some(v) = value.as_u64() {
            let v = i64::try_from(v).map_err(|_| {
                SchemaError::Unsupported("predictor param integer is too large".into())
            })?;
            predsync_schema::PredictorParamValue::Int(v)
        } else if let Some(v) = value.as_f64() {
            predsync_schema::PredictorParamValue::Float(v)
        } else {
            return Err(SchemaError::Unsupported(format!(
                "predictor param {key} must be a number"
            )));
        };
        params.push((String::from(key), parsed));
    }
    Ok(params)
}

fn parse_tolerance(value: &Yaml) -> Result<ToleranceSpec, SchemaError> {
    let mapping = value
        .as_mapping()
        .ok_or_else(|| SchemaError::Unsupported("tolerance must be a mapping".into()))?;
    reject_keys(mapping, &["abs", "rel", "mode", "auto"])?;
    if get(mapping, "auto").is_some() {
        return Err(SchemaError::Unsupported(
            "auto tolerance is not supported in v1".into(),
        ));
    }
    let abs = parse_optional_f64(mapping, "abs")?;
    let rel = parse_optional_f64(mapping, "rel")?;
    let mode = match optional_string(mapping, "mode")?.as_deref() {
        None | Some("all") => ToleranceMode::All,
        Some("any") => ToleranceMode::Any,
        Some(other) => {
            return Err(SchemaError::Unsupported(format!(
                "unknown tolerance mode {other}"
            )));
        }
    };
    Ok(ToleranceSpec { abs, rel, mode })
}

fn parse_optional_f64(mapping: &Mapping, key: &str) -> Result<Option<f64>, SchemaError> {
    match get(mapping, key) {
        None | Some(Yaml::Null) => Ok(None),
        Some(value) => number_as_f64(value, key).map(Some),
    }
}
