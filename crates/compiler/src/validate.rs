//! Semantic validation of parsed schema types.

use predsync_schema::{
    MAX_ENUM_VARIANTS, MAX_FIELDS, MAX_MESSAGES, MAX_WINDOW, MessageSchema, ParsedSchema,
    PredictorKind, SchemaError, SchemaSet, Warning, WarningKind, is_identifier,
};
use std::string::String;
use std::vec::Vec;

/// Validate parsed messages and attach non-fatal warnings.
pub fn validate(messages: Vec<MessageSchema>) -> Result<ParsedSchema, SchemaError> {
    if messages.len() > MAX_MESSAGES {
        return Err(SchemaError::Unsupported("too many messages".into()));
    }
    let mut warnings = Vec::new();
    for message in &messages {
        validate_message(message, &mut warnings)?;
    }
    Ok(ParsedSchema {
        set: SchemaSet { messages },
        warnings,
    })
}

fn validate_message(
    message: &MessageSchema,
    warnings: &mut Vec<Warning>,
) -> Result<(), SchemaError> {
    if !is_identifier(&message.name) {
        return Err(SchemaError::InvalidIdentifier(message.name.clone()));
    }
    if let Some(namespace) = &message.namespace
        && !is_identifier(namespace)
    {
        return Err(SchemaError::InvalidIdentifier(namespace.clone()));
    }
    validate_enums(message)?;
    if message.fields.len() > MAX_FIELDS {
        return Err(SchemaError::TooManyFields(message.fields.len()));
    }

    let mut names = Vec::with_capacity(message.fields.len());
    for (index, field) in message.fields.iter().enumerate() {
        if !is_identifier(&field.name) {
            return Err(SchemaError::InvalidIdentifier(field.name.clone()));
        }
        if names.contains(&field.name) {
            return Err(SchemaError::DuplicateField(index));
        }
        names.push(field.name.clone());
        validate_field(message, field, index, warnings)?;
    }
    Ok(())
}

fn validate_enums(message: &MessageSchema) -> Result<(), SchemaError> {
    let mut names = Vec::with_capacity(message.enums.len());
    for (index, enum_def) in message.enums.iter().enumerate() {
        if !is_identifier(&enum_def.name) {
            return Err(SchemaError::InvalidIdentifier(enum_def.name.clone()));
        }
        if names.contains(&enum_def.name) {
            return Err(SchemaError::DuplicateEnum(index));
        }
        names.push(enum_def.name.clone());
        if enum_def.variants.is_empty() {
            return Err(SchemaError::EnumNoVariants(index));
        }
        if enum_def.variants.len() > MAX_ENUM_VARIANTS {
            return Err(SchemaError::EnumTooLarge(index));
        }
        let mut variants = Vec::with_capacity(enum_def.variants.len());
        for variant in &enum_def.variants {
            if !is_identifier(variant) {
                return Err(SchemaError::InvalidIdentifier(variant.clone()));
            }
            if variants.contains(variant) {
                return Err(SchemaError::DuplicateVariant(index));
            }
            variants.push(variant.clone());
        }
    }
    Ok(())
}

fn validate_field(
    message: &MessageSchema,
    field: &predsync_schema::FieldSchema,
    index: usize,
    warnings: &mut Vec<Warning>,
) -> Result<(), SchemaError> {
    validate_max_len(field, index)?;
    validate_quantise(field, index)?;
    validate_range(field, index)?;
    validate_predictor_and_tolerance(field, index)?;
    validate_periods(message, field, index, warnings)
}

fn validate_max_len(field: &predsync_schema::FieldSchema, index: usize) -> Result<(), SchemaError> {
    if field.ty.requires_max_len() {
        match field.max_len {
            None => return Err(SchemaError::MissingMaxLen(index)),
            Some(0) => return Err(SchemaError::ZeroMaxLen(index)),
            Some(_) => {}
        }
    } else if field.max_len.is_some() {
        return Err(SchemaError::MaxLenOnFixedType(index));
    }
    Ok(())
}

fn validate_quantise(
    field: &predsync_schema::FieldSchema,
    index: usize,
) -> Result<(), SchemaError> {
    if let Some(step) = field.quantise {
        if !step.is_finite() || step <= 0.0 {
            return Err(SchemaError::QuantiseNotPositive(index));
        }
        if !field.ty.is_numeric() {
            return Err(SchemaError::QuantiseNotAllowedForType(index));
        }
    }
    Ok(())
}

fn validate_range(field: &predsync_schema::FieldSchema, index: usize) -> Result<(), SchemaError> {
    if let Some((low, high)) = field.range {
        if field.quantise.is_none() {
            return Err(SchemaError::RangeWithoutQuantise(index));
        }
        if !low.is_finite() || !high.is_finite() || low >= high {
            return Err(SchemaError::InvalidRange(index));
        }
    }
    Ok(())
}

fn validate_predictor_and_tolerance(
    field: &predsync_schema::FieldSchema,
    index: usize,
) -> Result<(), SchemaError> {
    if let Some(predictor) = &field.predictor
        && field.ty.is_opaque()
        && !matches!(predictor.kind, PredictorKind::HoldLast)
    {
        return Err(SchemaError::PredictorNotAllowedForType(index));
    }
    if let Some(predictor) = &field.predictor
        && matches!(predictor.kind, PredictorKind::Custom(_))
        && predictor.window.is_none()
    {
        return Err(SchemaError::MissingPredictorParam(String::from("window")));
    }
    if let Some(predictor) = &field.predictor
        && matches!(predictor.kind, PredictorKind::Ewma)
    {
        match predictor.alpha {
            None => return Err(SchemaError::MissingPredictorParam(String::from("alpha"))),
            Some(alpha) if !alpha.is_finite() || alpha <= 0.0 || alpha > 1.0 => {
                return Err(SchemaError::Unsupported(
                    "alpha must be finite and in (0, 1]".into(),
                ));
            }
            Some(_) => {}
        }
    }

    if let Some(predictor) = &field.predictor {
        if predictor.kind.needs_window() && predictor.window.is_none() {
            return Err(SchemaError::MissingPredictorParam(String::from("window")));
        }
        if let Some(window) = predictor.window {
            if window > MAX_WINDOW {
                return Err(SchemaError::WindowTooLarge(index));
            }
            if window < predictor.kind.min_samples() {
                return Err(SchemaError::WindowTooSmall(index));
            }
        }
    }

    if field.tolerance.is_some() && field.ty.is_opaque() {
        return Err(SchemaError::ToleranceNotAllowedForType(index));
    }
    if field.predictor.is_some() && field.tolerance.is_none() && !field.ty.is_opaque() {
        return Err(SchemaError::PredictorWithoutTolerance(index));
    }
    if field.tolerance.is_some() && field.predictor.is_none() {
        return Err(SchemaError::ToleranceWithoutPredictor(index));
    }

    if let Some(tolerance) = &field.tolerance {
        if tolerance.abs.is_none() && tolerance.rel.is_none() {
            return Err(SchemaError::NoToleranceBound(index));
        }
        if let (Some(step), Some(abs)) = (field.quantise, tolerance.abs)
            && abs < step
        {
            return Err(SchemaError::ToleranceBelowQuantiseStep(index));
        }
    }
    Ok(())
}

fn validate_periods(
    message: &MessageSchema,
    field: &predsync_schema::FieldSchema,
    index: usize,
    warnings: &mut Vec<Warning>,
) -> Result<(), SchemaError> {
    let refresh = field.refresh.or_else(|| message.sync.as_ref()?.refresh);
    let reset = field.reset.or_else(|| message.sync.as_ref()?.reset);
    if refresh == Some(0) || reset == Some(0) {
        return Err(SchemaError::ZeroPeriod(index));
    }
    if let (Some(refresh), Some(reset)) = (refresh, reset)
        && reset % refresh != 0
    {
        return Err(SchemaError::ResetNotMultipleOfRefresh(index));
    }
    if let (Some(predictor), Some(window), Some(refresh)) = (
        &field.predictor,
        field.predictor.as_ref().and_then(|p| p.window),
        refresh,
    ) && predictor.kind.needs_window()
        && refresh < u32::from(window)
    {
        return Err(SchemaError::RefreshBelowWindow(index));
    }
    if field.predictor.is_some() && refresh.is_none() && reset.is_none() {
        warnings.push(Warning {
            kind: WarningKind::NoRecoveryConfigured,
            message: String::from("no recovery on a one-way link beyond the startup Reset"),
        });
    }
    Ok(())
}
