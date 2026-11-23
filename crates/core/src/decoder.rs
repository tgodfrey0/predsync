//! Decoder implementation: parse is pure apart from the CRC diagnostic; apply mutates.

use alloc::{vec, vec::Vec};
use predsync_schema::{FieldSchema, MessageSchema, SchemaSet};

use crate::{
    ConfigError, FieldOut, Validity, Value,
    bits::read_bits,
    crc::crc16,
    encoder::{FieldInfo, FieldKind, NumericFinal, PredictorState, Presence, quant_bounds},
    quant::{deliver, final_value as finalise_value, quantised_value},
    slot::{ScalarType as SlotScalar, Slot},
    tol::within_tol,
};

const SEQ_HALF: u8 = 128;

/// Decoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecoderConfig {
    /// Consecutive late frames required before the stream is treated as restarted.
    pub resync_n: u8,
}

/// Errors returned by decoder operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The frame is shorter than a header, sequence, tick pair and CRC.
    TooShort,
    /// The CRC did not match; only the diagnostic counter changes.
    CrcMismatch,
    /// No message in the set has this ID.
    UnknownMessage,
    /// The frame is structurally valid but a field encoding is not.
    Malformed,
    /// The frame is late and the resync threshold has not been reached.
    StaleFrame,
}

/// A fully validated output frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// Which message in the schema set this frame carried.
    pub message_index: usize,
    /// One output per schema field, in schema order.
    pub fields: Vec<FieldOut>,
    /// Number of sequence numbers skipped since the last accepted frame.
    pub missed: u32,
    /// True when a `Refresh` disagreed with the receiver's prediction.
    pub resynced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldState {
    Trusted,
    Unknown,
    ReSync,
}

struct MessageState<'a, P> {
    fields: crate::managed::ManagedSlice<'a, FieldInfo>,
    pred_indices: crate::managed::ManagedSlice<'a, usize>,
    field_to_pred: crate::managed::ManagedSlice<'a, Option<usize>>,
    predictors: crate::managed::ManagedSlice<'a, P>,
    states: crate::managed::ManagedSlice<'a, FieldState>,
    opaque_words: crate::managed::ManagedSlice<'a, u64>,
    opaque_bytes: crate::managed::ManagedSlice<'a, u8>,
    staging_words: crate::managed::ManagedSlice<'a, u64>,
    staging_bytes: crate::managed::ManagedSlice<'a, u8>,
    expected_seq: u8,
    last_wire_ticks: Option<u16>,
    last_t: Option<u64>,
    stale_run: u8,
    last_stale_seq: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum StagedFinal {
    Numeric(NumericFinal),
    Bool(bool),
    Enum(u64),
    Str { off: usize, len: usize },
    List { off: usize, len: usize },
}

fn matches_staged_opaque<PB: crate::encoder::PredictorBuilder>(
    predictor: &PB,
    staged: StagedFinal,
    sw: &[u64],
    sb: &[u8],
    ow: &[u64],
    ob: &[u8],
) -> bool {
    match staged {
        StagedFinal::Str { off, len } => predictor.matches_opaque_ref(
            crate::opaque::OpaqueRef {
                kind: crate::opaque::OpaqueKind::Str,
                words: &[],
                bytes: &sb[off..off + len],
            },
            ow,
            ob,
        ),
        StagedFinal::List { off, len } => predictor.matches_opaque_ref(
            crate::opaque::OpaqueRef {
                kind: crate::opaque::OpaqueKind::List,
                words: &sw[off..off + len],
                bytes: &[],
            },
            ow,
            ob,
        ),
        StagedFinal::Bool(b) => {
            let w = [u64::from(b)];
            predictor.matches_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                ow,
                ob,
            )
        }
        StagedFinal::Enum(e) => {
            let w = [e];
            predictor.matches_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                ow,
                ob,
            )
        }
        _ => false,
    }
}
fn apply_staged_opaque<PB: crate::encoder::PredictorBuilder>(
    predictor: &mut PB,
    staged: StagedFinal,
    sw: &[u64],
    sb: &[u8],
    ow: &mut [u64],
    ob: &mut [u8],
) -> Result<(), DecodeError> {
    let ok = match staged {
        StagedFinal::Str { off, len } => predictor.update_opaque_ref(
            crate::opaque::OpaqueRef {
                kind: crate::opaque::OpaqueKind::Str,
                words: &[],
                bytes: &sb[off..off + len],
            },
            ow,
            ob,
        ),
        StagedFinal::List { off, len } => predictor.update_opaque_ref(
            crate::opaque::OpaqueRef {
                kind: crate::opaque::OpaqueKind::List,
                words: &sw[off..off + len],
                bytes: &[],
            },
            ow,
            ob,
        ),
        StagedFinal::Bool(b) => {
            let w = [u64::from(b)];
            predictor.update_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                ow,
                ob,
            )
        }
        StagedFinal::Enum(e) => {
            let w = [e];
            predictor.update_opaque_ref(
                crate::opaque::OpaqueRef {
                    kind: crate::opaque::OpaqueKind::Scalar,
                    words: &w,
                    bytes: &[],
                },
                ow,
                ob,
            )
        }
        _ => return Err(DecodeError::Malformed),
    };
    if ok {
        Ok(())
    } else {
        Err(DecodeError::Malformed)
    }
}
fn staged_to_value(
    staged: StagedFinal,
    ty: &predsync_schema::FieldType,
    staging_words: &[u64],
    staging_bytes: &[u8],
) -> Value {
    match staged {
        StagedFinal::Str { off, len } => Value::Str(
            alloc::string::String::from_utf8_lossy(&staging_bytes[off..off + len]).into_owned(),
        ),
        StagedFinal::List { off, len } => Value::List(
            staging_words[off..off + len]
                .iter()
                .map(|&w| Slot(w))
                .collect(),
        ),
        StagedFinal::Enum(i) => Value::Scalar(Slot(i)),
        StagedFinal::Bool(b) => Value::Scalar(Slot::from_bool(b)),
        StagedFinal::Numeric(n) => {
            let s = match ty {
                predsync_schema::FieldType::Scalar(s) => s,
                _ => &predsync_schema::ScalarType::F64,
            };
            Value::Scalar(match s {
                predsync_schema::ScalarType::F64 => Slot::from_f64(n.value),
                predsync_schema::ScalarType::F32 => Slot::from_f32(n.value as f32),
                predsync_schema::ScalarType::U8 => Slot::from_u8(n.value as u8),
                predsync_schema::ScalarType::U16 => Slot::from_u16(n.value as u16),
                predsync_schema::ScalarType::U32 => Slot::from_u32(n.value as u32),
                predsync_schema::ScalarType::U64 => Slot::from_u64(n.value as u64),
                predsync_schema::ScalarType::I8 => Slot::from_i8(n.value as i8),
                predsync_schema::ScalarType::I16 => Slot::from_i16(n.value as i16),
                predsync_schema::ScalarType::I32 => Slot::from_i32(n.value as i32),
                predsync_schema::ScalarType::I64 => Slot::from_i64(n.value as i64),
                predsync_schema::ScalarType::Bool => Slot::from_bool(n.value >= 0.5),
                predsync_schema::ScalarType::Enum(_) => Slot(n.value as u64),
            })
        }
    }
}

fn scalar_staged_to_slot(
    d: StagedFinal,
    child: &crate::encoder::ScalarDesc,
) -> Result<u64, DecodeError> {
    Ok(match d {
        StagedFinal::Bool(b) => u64::from(b),
        StagedFinal::Enum(e) => e,
        StagedFinal::Numeric(n) => {
            let sty = child.slot_ty.ok_or(DecodeError::Malformed)?;
            Slot(match sty {
                SlotScalar::F64 => Slot::from_f64(n.value).0,
                SlotScalar::F32 => Slot::from_f32(n.value as f32).0,
                SlotScalar::U8 => Slot::from_u8(n.value as u8).0,
                SlotScalar::U16 => Slot::from_u16(n.value as u16).0,
                SlotScalar::U32 => Slot::from_u32(n.value as u32).0,
                SlotScalar::U64 => Slot::from_u64(n.value as u64).0,
                SlotScalar::I8 => Slot::from_i8(n.value as i8).0,
                SlotScalar::I16 => Slot::from_i16(n.value as i16).0,
                SlotScalar::I32 => Slot::from_i32(n.value as i32).0,
                SlotScalar::I64 => Slot::from_i64(n.value as i64).0,
                SlotScalar::Bool => Slot::from_bool(n.value >= 0.5).0,
            })
            .0
        }
        _ => return Err(DecodeError::Malformed),
    })
}
fn dec_numeric(v: &StagedFinal) -> Option<NumericFinal> {
    match v {
        StagedFinal::Numeric(n) => Some(*n),
        _ => None,
    }
}
struct Parsed {
    message_index: usize,
    seq: u8,
    wire_ticks: u16,
    presence: Vec<Presence>,
    finals: Vec<Option<StagedFinal>>,
}

/// Decoder for one incoming stream; message IDs dispatch within that stream.
pub struct Decoder<'a, P: crate::encoder::PredictorBuilder = PredictorState> {
    messages: Vec<MessageSchema>,
    message_states: Vec<MessageState<'a, P>>,
    id_byte_present: bool,
    resync_n: u8,
    crc_fail_streak: u32,
}

impl Decoder<'_, PredictorState> {
    /// Construct a decoder for every message in `set`.
    pub fn new(set: &SchemaSet, cfg: DecoderConfig) -> Result<Self, ConfigError> {
        Self::with_predictors(set, cfg)
    }
}

impl Decoder<'_> {
    #[cfg(feature = "alloc")]
    pub fn with_registry(
        set: &SchemaSet,
        cfg: DecoderConfig,
        registry: &crate::registry::PredictorRegistry,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, cfg, Some(registry))
    }
}

impl<P: crate::encoder::PredictorBuilder + 'static> Decoder<'_, P> {
    /// Construct a decoder with a custom predictor builder/set.
    pub fn with_predictors(set: &SchemaSet, cfg: DecoderConfig) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, cfg, None)
    }

    fn with_predictors_and_registry(
        set: &SchemaSet,
        cfg: DecoderConfig,
        registry: Option<&crate::registry::PredictorRegistry>,
    ) -> Result<Self, ConfigError> {
        let mut message_states = Vec::with_capacity(set.messages.len());
        for message in &set.messages {
            let (fields_vec, pred_indices_vec, field_to_pred_vec) =
                crate::encoder::build_message_descriptors(message)?;
            let mut predictors_vec = Vec::with_capacity(pred_indices_vec.len());
            let mut opaque_words_len = 0usize;
            let mut opaque_bytes_len = 0usize;
            let mut staging_words_len = 0usize;
            let mut staging_bytes_len = 0usize;
            for spec in &message.fields {
                match &spec.ty {
                    predsync_schema::FieldType::String => {
                        staging_bytes_len += spec.max_len.unwrap_or(0) as usize;
                    }
                    predsync_schema::FieldType::List(_) => {
                        staging_words_len += spec.max_len.unwrap_or(0) as usize;
                    }
                    _ => {}
                }
            }
            for &field_index in &pred_indices_vec {
                let spec = &message.fields[field_index];
                let field = &fields_vec[field_index];
                let ctx = crate::encoder::BuildCtx {
                    #[cfg(feature = "alloc")]
                    registry,
                    #[cfg(not(feature = "alloc"))]
                    _marker: core::marker::PhantomData,
                };
                let mut state = P::build(spec, field, &ctx)?;
                match &spec.ty {
                    predsync_schema::FieldType::String => {
                        state.configure_opaque_pool(0, opaque_bytes_len);
                        opaque_bytes_len += spec.max_len.unwrap_or(0) as usize;
                    }
                    predsync_schema::FieldType::List(_) => {
                        state.configure_opaque_pool(opaque_words_len, 0);
                        opaque_words_len += spec.max_len.unwrap_or(0) as usize;
                    }
                    predsync_schema::FieldType::Scalar(
                        predsync_schema::ScalarType::Bool | predsync_schema::ScalarType::Enum(_),
                    ) => {
                        state.configure_opaque_pool(opaque_words_len, 0);
                        opaque_words_len += 1;
                    }
                    _ => {}
                }
                predictors_vec.push(state);
            }
            let n_pred = pred_indices_vec.len();
            message_states.push(MessageState {
                fields: crate::managed::ManagedSlice::owned(fields_vec),
                pred_indices: crate::managed::ManagedSlice::owned(pred_indices_vec),
                field_to_pred: crate::managed::ManagedSlice::owned(field_to_pred_vec),
                predictors: crate::managed::ManagedSlice::owned(predictors_vec),
                states: crate::managed::ManagedSlice::owned(vec![FieldState::Unknown; n_pred]),
                opaque_words: crate::managed::ManagedSlice::owned(vec![0u64; opaque_words_len]),
                opaque_bytes: crate::managed::ManagedSlice::owned(vec![0u8; opaque_bytes_len]),
                staging_words: crate::managed::ManagedSlice::owned(vec![0u64; staging_words_len]),
                staging_bytes: crate::managed::ManagedSlice::owned(vec![0u8; staging_bytes_len]),
                expected_seq: 0,
                last_wire_ticks: None,
                last_t: None,
                stale_run: 0,
                last_stale_seq: 0,
            });
        }
        Ok(Self {
            messages: set.messages.clone(),
            message_states,
            id_byte_present: set.id_byte_present(),
            resync_n: cfg.resync_n.max(1),
            crc_fail_streak: 0,
        })
    }

    /// Parse and apply one frame.
    pub fn feed(&mut self, frame: &[u8]) -> Result<Decoded, DecodeError> {
        let parsed = self.parse(frame)?;
        self.apply(parsed)
    }

    /// Number of consecutive CRC failures seen since the last good CRC.
    pub fn crc_fail_streak(&self) -> u32 {
        self.crc_fail_streak
    }

    /// Predictor state hashes for one message, in predictor-field order.
    pub fn state_hashes(&self, message_index: usize) -> impl Iterator<Item = u64> + '_ {
        self.message_states
            .get(message_index)
            .into_iter()
            .flat_map(|state| {
                state
                    .predictors
                    .iter()
                    .map(crate::predictor::Predictor::state_hash)
            })
    }

    /// Whether each predictor field is trusted, in predictor-field order.
    pub fn field_trust(&self, message_index: usize) -> impl Iterator<Item = bool> + '_ {
        self.message_states
            .get(message_index)
            .into_iter()
            .flat_map(|state| {
                state
                    .states
                    .iter()
                    .map(|field_state| *field_state == FieldState::Trusted)
            })
    }

    fn parse(&mut self, frame: &[u8]) -> Result<Parsed, DecodeError> {
        if frame.len() < usize::from(self.id_byte_present) + 5 {
            return Err(DecodeError::TooShort);
        }
        let crc_at = frame.len() - 2;
        let declared = u16::from_le_bytes([frame[crc_at], frame[crc_at + 1]]);
        if crc16(&frame[..crc_at]) != declared {
            self.crc_fail_streak = self.crc_fail_streak.saturating_add(1);
            return Err(DecodeError::CrcMismatch);
        }
        self.crc_fail_streak = 0;

        let (message_index, mut offset) = if self.id_byte_present {
            let Some(index) = self
                .messages
                .iter()
                .position(|message| message.id == frame[0])
            else {
                return Err(DecodeError::UnknownMessage);
            };
            (index, 1usize)
        } else {
            (0usize, 0usize)
        };
        let message = &self.messages[message_index];
        let state = &self.message_states[message_index];
        let seq = frame[offset];
        let wire_ticks = u16::from_le_bytes([frame[offset + 1], frame[offset + 2]]);
        offset += 3;

        let n_pred = state.pred_indices.len();
        let presence_bytes = (2usize * n_pred).div_ceil(8);
        if frame.len() < offset + presence_bytes + 2 {
            return Err(DecodeError::TooShort);
        }
        let mut presence = Vec::with_capacity(n_pred);
        for slot in 0..n_pred {
            let code =
                read_bits(frame, offset * 8 + slot * 2, 2).map_err(|_| DecodeError::Malformed)?;
            presence.push(match code {
                0 => Presence::Predicted,
                1 => Presence::Included,
                2 => Presence::Refresh,
                3 => Presence::Reset,
                _ => return Err(DecodeError::Malformed),
            });
        }
        let unused = presence_bytes * 8 - 2 * n_pred;
        if unused > 0
            && read_bits(frame, offset * 8 + 2 * n_pred, unused as u8)
                .map_err(|_| DecodeError::Malformed)?
                != 0
        {
            return Err(DecodeError::Malformed);
        }
        offset += presence_bytes;

        let limit_bits = crc_at * 8;
        let mut bit_pos = offset * 8;
        let mut word_cur = 0usize;
        let mut byte_cur = 0usize;
        let mut finals = Vec::with_capacity(message.fields.len());
        let field_to_pred = self.message_states[message_index]
            .field_to_pred
            .as_slice()
            .to_vec();
        let field_infos: Vec<FieldInfo> = self.message_states[message_index]
            .fields
            .as_slice()
            .to_vec();
        for (field_index, spec) in message.fields.iter().enumerate() {
            if field_to_pred
                .get(field_index)
                .copied()
                .flatten()
                .is_some_and(|slot| presence[slot] == Presence::Predicted)
            {
                finals.push(None);
                continue;
            }
            let state2 = &mut self.message_states[message_index];
            finals.push(Some(read_final(
                frame,
                &mut bit_pos,
                message,
                &field_infos[field_index],
                spec,
                limit_bits,
                state2.staging_words.as_mut_slice(),
                state2.staging_bytes.as_mut_slice(),
                &mut word_cur,
                &mut byte_cur,
            )?));
        }
        let consumed_bytes = (bit_pos - offset * 8).div_ceil(8);
        if offset + consumed_bytes != crc_at {
            return Err(DecodeError::Malformed);
        }
        Ok(Parsed {
            message_index,
            seq,
            wire_ticks,
            presence,
            finals,
        })
    }

    fn apply(&mut self, parsed: Parsed) -> Result<Decoded, DecodeError> {
        let resync_n = self.resync_n;
        let messages = &self.messages;
        let states = &mut self.message_states;
        let state = &mut states[parsed.message_index];
        let message = &messages[parsed.message_index];

        let mut first = state.last_t.is_none();
        let mut missed = 0u32;
        let mut late_counters = None;
        if !first {
            let distance = parsed.seq.wrapping_sub(state.expected_seq);
            if distance >= SEQ_HALF {
                let consecutive =
                    state.stale_run > 0 && parsed.seq == state.last_stale_seq.wrapping_add(1);
                let run = if consecutive {
                    state.stale_run.saturating_add(1)
                } else {
                    1
                };
                late_counters = Some((run, parsed.seq));
                if run < resync_n {
                    state.stale_run = run;
                    state.last_stale_seq = parsed.seq;
                    return Err(DecodeError::StaleFrame);
                }
                first = true;
            } else {
                missed = u32::from(distance);
            }
        }

        let t = if first {
            u64::from(parsed.wire_ticks)
        } else {
            let dt = parsed
                .wire_ticks
                .wrapping_sub(state.last_wire_ticks.ok_or(DecodeError::Malformed)?);
            if dt == 0 {
                return Err(DecodeError::Malformed);
            }
            state
                .last_t
                .ok_or(DecodeError::Malformed)?
                .checked_add(u64::from(dt))
                .ok_or(DecodeError::Malformed)?
        };
        if let Some((run, seq)) = late_counters {
            state.stale_run = run;
            state.last_stale_seq = seq;
        }
        state.stale_run = 0;
        if first {
            for predictor in state.predictors.as_mut_slice() {
                predictor.reset();
            }
        }
        if first || missed > 0 {
            state.states.fill(FieldState::Unknown);
        }

        let mut out = Vec::with_capacity(message.fields.len());
        let mut resynced = false;
        for (field_index, spec) in message.fields.iter().enumerate() {
            let final_value = parsed.finals[field_index].as_ref();
            let Some(pred_slot) = state.field_to_pred[field_index] else {
                let final_value = final_value.ok_or(DecodeError::Malformed)?;
                out.push(FieldOut {
                    validity: Validity::Valid,
                    value: staged_to_value(
                        *final_value,
                        &spec.ty,
                        &state.staging_words,
                        &state.staging_bytes,
                    ),
                });
                continue;
            };
            let pred_field_index = state.pred_indices[pred_slot];
            let field = &state.fields[pred_field_index];
            let predictor = &mut state.predictors[pred_slot];
            let field_state = &mut state.states[pred_slot];
            match parsed.presence[pred_slot] {
                Presence::Predicted => {
                    let guess = if *field_state != FieldState::Trusted {
                        None
                    } else if field.kind.is_opaque() {
                        predictor.predict_opaque_value(&state.opaque_words, &state.opaque_bytes)
                    } else {
                        let slot_ty = field.slot_ty.ok_or(DecodeError::Malformed)?;
                        predictor.predict(t).map(|guess| {
                            staged_to_value(
                                StagedFinal::Numeric(NumericFinal {
                                    value: deliver(guess, field.quant.as_ref(), slot_ty),
                                    q: None,
                                    saturated: false,
                                }),
                                &spec.ty,
                                &state.staging_words,
                                &state.staging_bytes,
                            )
                        })
                    };
                    match guess {
                        Some(value) => out.push(FieldOut {
                            validity: Validity::Predicted,
                            value,
                        }),
                        None => {
                            *field_state = FieldState::Unknown;
                            out.push(FieldOut {
                                validity: Validity::Unknown,
                                value: Value::Scalar(Slot(0)),
                            });
                        }
                    }
                }
                Presence::Included => {
                    let final_value = final_value.ok_or(DecodeError::Malformed)?;
                    if field.kind.is_opaque() {
                        apply_staged_opaque(
                            predictor,
                            *final_value,
                            &state.staging_words,
                            &state.staging_bytes,
                            &mut state.opaque_words,
                            &mut state.opaque_bytes,
                        )?;
                    } else {
                        let n = dec_numeric(final_value).ok_or(DecodeError::Malformed)?;
                        predictor
                            .update(t, n.value)
                            .map_err(|_| DecodeError::Malformed)?;
                    }
                    out.push(FieldOut {
                        validity: Validity::Valid,
                        value: staged_to_value(
                            *final_value,
                            &spec.ty,
                            &state.staging_words,
                            &state.staging_bytes,
                        ),
                    });
                }
                Presence::Refresh => {
                    let final_value = final_value.ok_or(DecodeError::Malformed)?;
                    if *field_state == FieldState::Trusted {
                        let matches = if field.kind.is_opaque() {
                            matches_staged_opaque(
                                predictor,
                                *final_value,
                                &state.staging_words,
                                &state.staging_bytes,
                                &state.opaque_words,
                                &state.opaque_bytes,
                            )
                        } else {
                            match (
                                predictor.predict(t),
                                field.slot_ty,
                                field.tolerance.as_ref(),
                                dec_numeric(final_value).as_ref(),
                            ) {
                                (Some(guess), Some(slot_ty), Some(tolerance), Some(number)) => {
                                    within_tol(
                                        number.value,
                                        deliver(guess, field.quant.as_ref(), slot_ty),
                                        tolerance,
                                    )
                                }
                                _ => false,
                            }
                        };
                        if !matches {
                            *field_state = FieldState::ReSync;
                            resynced = true;
                        }
                    }
                    if field.kind.is_opaque() {
                        apply_staged_opaque(
                            predictor,
                            *final_value,
                            &state.staging_words,
                            &state.staging_bytes,
                            &mut state.opaque_words,
                            &mut state.opaque_bytes,
                        )?;
                    } else {
                        let n = dec_numeric(final_value).ok_or(DecodeError::Malformed)?;
                        predictor
                            .update(t, n.value)
                            .map_err(|_| DecodeError::Malformed)?;
                    }
                    out.push(FieldOut {
                        validity: Validity::Valid,
                        value: staged_to_value(
                            *final_value,
                            &spec.ty,
                            &state.staging_words,
                            &state.staging_bytes,
                        ),
                    });
                }
                Presence::Reset => {
                    let final_value = final_value.ok_or(DecodeError::Malformed)?;
                    predictor.reset();
                    if field.kind.is_opaque() {
                        apply_staged_opaque(
                            predictor,
                            *final_value,
                            &state.staging_words,
                            &state.staging_bytes,
                            &mut state.opaque_words,
                            &mut state.opaque_bytes,
                        )?;
                    } else {
                        let n = dec_numeric(final_value).ok_or(DecodeError::Malformed)?;
                        predictor
                            .update(t, n.value)
                            .map_err(|_| DecodeError::Malformed)?;
                    }
                    *field_state = FieldState::Trusted;
                    out.push(FieldOut {
                        validity: Validity::Valid,
                        value: staged_to_value(
                            *final_value,
                            &spec.ty,
                            &state.staging_words,
                            &state.staging_bytes,
                        ),
                    });
                }
            }
        }

        state.last_wire_ticks = Some(parsed.wire_ticks);
        state.last_t = Some(t);
        state.expected_seq = parsed.seq.wrapping_add(1);
        Ok(Decoded {
            message_index: parsed.message_index,
            fields: out,
            missed,
            resynced,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn read_final(
    frame: &[u8],
    bit_pos: &mut usize,
    message: &MessageSchema,
    field: &FieldInfo,
    spec: &FieldSchema,
    limit_bits: usize,
    staging_words: &mut [u64],
    staging_bytes: &mut [u8],
    word_cur: &mut usize,
    byte_cur: &mut usize,
) -> Result<StagedFinal, DecodeError> {
    match field.kind {
        FieldKind::Str => {
            let length = read_length(frame, bit_pos, spec.max_len.unwrap_or(0), 8, limit_bits)?;
            let off = *byte_cur;
            let end = off.checked_add(length).ok_or(DecodeError::Malformed)?;
            if end > staging_bytes.len() {
                return Err(DecodeError::Malformed);
            }
            for i in 0..length {
                staging_bytes[off + i] =
                    read_bits(frame, *bit_pos, 8).map_err(|_| DecodeError::Malformed)? as u8;
                *bit_pos += 8;
            }
            let _ = core::str::from_utf8(&staging_bytes[off..end])
                .map_err(|_| DecodeError::Malformed)?;
            *byte_cur = end;
            Ok(StagedFinal::Str { off, len: length })
        }
        FieldKind::List => {
            let child = field.element.ok_or(DecodeError::Malformed)?;
            let length = read_length(
                frame,
                bit_pos,
                spec.max_len.unwrap_or(0),
                usize::from(child.width),
                limit_bits,
            )?;
            let off = *word_cur;
            let end = off.checked_add(length).ok_or(DecodeError::Malformed)?;
            if end > staging_words.len() {
                return Err(DecodeError::Malformed);
            }
            for i in 0..length {
                let d = read_scalar_desc(
                    frame,
                    bit_pos,
                    &child,
                    limit_bits,
                    staging_words,
                    staging_bytes,
                    word_cur,
                    byte_cur,
                )?;
                staging_words[off + i] = scalar_staged_to_slot(d, &child)?;
            }
            *word_cur = end;
            Ok(StagedFinal::List { off, len: length })
        }
        _ => read_scalar(frame, bit_pos, message, field, limit_bits),
    }
}

fn read_length(
    frame: &[u8],
    bit_pos: &mut usize,
    max_len: u16,
    bits_per_item: usize,
    limit_bits: usize,
) -> Result<usize, DecodeError> {
    if *bit_pos + 16 > limit_bits {
        return Err(DecodeError::Malformed);
    }
    let length = read_bits(frame, *bit_pos, 16).map_err(|_| DecodeError::Malformed)? as usize;
    *bit_pos += 16;
    if length > usize::from(max_len) {
        return Err(DecodeError::Malformed);
    }
    let needed = length
        .checked_mul(bits_per_item)
        .ok_or(DecodeError::Malformed)?;
    if *bit_pos + needed > limit_bits {
        return Err(DecodeError::Malformed);
    }
    Ok(length)
}

fn read_scalar(
    frame: &[u8],
    bit_pos: &mut usize,
    _message: &MessageSchema,
    field: &FieldInfo,
    limit_bits: usize,
) -> Result<StagedFinal, DecodeError> {
    read_scalar_raw(
        frame,
        bit_pos,
        field.kind,
        field.width,
        field.quant.as_ref(),
        field.slot_ty,
        field.enum_variants,
        limit_bits,
    )
}
#[allow(clippy::too_many_arguments)]
fn read_scalar_desc(
    frame: &[u8],
    bit_pos: &mut usize,
    field: &crate::encoder::ScalarDesc,
    limit_bits: usize,
    _staging_words: &mut [u64],
    _staging_bytes: &mut [u8],
    _word_cur: &mut usize,
    _byte_cur: &mut usize,
) -> Result<StagedFinal, DecodeError> {
    read_scalar_raw(
        frame,
        bit_pos,
        field.kind,
        field.width,
        field.quant.as_ref(),
        field.slot_ty,
        field.enum_variants,
        limit_bits,
    )
}
#[allow(clippy::too_many_arguments)]
fn read_scalar_raw(
    frame: &[u8],
    bit_pos: &mut usize,
    kind: FieldKind,
    width: u8,
    quant: Option<&crate::quant::QuantSpec>,
    slot_ty: Option<SlotScalar>,
    enum_variants_count: u16,
    limit_bits: usize,
) -> Result<StagedFinal, DecodeError> {
    if width > 64 || *bit_pos + usize::from(width) > limit_bits {
        return Err(DecodeError::Malformed);
    }
    let raw = read_bits(frame, *bit_pos, width).map_err(|_| DecodeError::Malformed)?;
    *bit_pos += usize::from(width);
    match kind {
        FieldKind::Bool => Ok(StagedFinal::Bool(raw == 1)),
        FieldKind::Enum => {
            if raw as usize >= enum_variants_count as usize {
                return Err(DecodeError::Malformed);
            }
            Ok(StagedFinal::Enum(raw))
        }
        FieldKind::Numeric => {
            let slot_ty = slot_ty.ok_or(DecodeError::Malformed)?;
            if let Some(quantisation) = quant {
                let q = if quantisation.range.is_some() {
                    let (low, _) = quant_bounds(quantisation).ok_or(DecodeError::Malformed)?;
                    low.checked_add(raw as i64).ok_or(DecodeError::Malformed)?
                } else {
                    sign_extend(raw, width)
                };
                return Ok(StagedFinal::Numeric(NumericFinal {
                    value: quantised_value(q, quantisation, slot_ty),
                    q: Some(q),
                    saturated: false,
                }));
            }
            let value = match slot_ty {
                SlotScalar::F32 => {
                    finalise_value(f32::from_bits(raw as u32) as f64, SlotScalar::F32)
                }
                SlotScalar::F64 => finalise_value(f64::from_bits(raw), SlotScalar::F64),
                SlotScalar::I8 | SlotScalar::I16 | SlotScalar::I32 | SlotScalar::I64 => {
                    finalise_value(sign_extend(raw, width) as f64, slot_ty)
                }
                _ => finalise_value(raw as f64, slot_ty),
            };
            Ok(StagedFinal::Numeric(NumericFinal {
                value,
                q: None,
                saturated: false,
            }))
        }
        FieldKind::Str | FieldKind::List => Err(DecodeError::Malformed),
    }
}

fn sign_extend(raw: u64, width: u8) -> i64 {
    if width >= 64 {
        return raw as i64;
    }
    let mask = (1u64 << width) - 1;
    if raw & (1u64 << (width - 1)) != 0 {
        (raw | !mask) as i64
    } else {
        raw as i64
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use crate::{
        DecodeError, Decoded, Decoder, DecoderConfig, Encoder, EncoderConfig, FieldOut, Presence,
        Slot, Validity, Value,
        bits::write_bits,
        crc::crc16,
        encoder::tests::{Json, json, schema, schema_set, value_for, values_for, vector_paths},
    };
    use alloc::{format, vec, vec::Vec};
    use predsync_schema::SchemaSet;
    use std::fs;

    const RESYNC_N: u8 = 3;

    fn cfg() -> DecoderConfig {
        DecoderConfig { resync_n: RESYNC_N }
    }

    fn decoder(set: &SchemaSet) -> Decoder<'_> {
        Decoder::new(set, cfg()).unwrap()
    }

    fn one_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ])
    }

    fn two_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
        ])
    }

    fn build_frame(
        id: Option<u8>,
        seq: u8,
        ticks: u16,
        presence: &[Presence],
        payload: &[u8],
    ) -> Vec<u8> {
        let mut frame = Vec::new();
        if let Some(id) = id {
            frame.push(id);
        }
        frame.push(seq);
        frame.extend_from_slice(&ticks.to_le_bytes());
        let presence_bytes = (2 * presence.len()).div_ceil(8);
        let mut codes = vec![0u8; presence_bytes];
        for (slot, code) in presence.iter().enumerate() {
            write_bits(&mut codes, slot * 2, 2, *code as u64).unwrap();
        }
        frame.extend_from_slice(&codes);
        frame.extend_from_slice(payload);
        let crc = crc16(&frame);
        frame.extend_from_slice(&crc.to_le_bytes());
        frame
    }

    fn rewrite(frame: &[u8], id_present: bool, seq: u8, ticks: u16) -> Vec<u8> {
        let mut out = frame.to_vec();
        let offset = usize::from(id_present);
        out[offset] = seq;
        out[offset + 1..offset + 3].copy_from_slice(&ticks.to_le_bytes());
        let crc_at = out.len() - 2;
        let crc = crc16(&out[..crc_at]);
        out[crc_at..].copy_from_slice(&crc.to_le_bytes());
        out
    }

    fn corrupt_crc(frame: &[u8]) -> Vec<u8> {
        let mut out = frame.to_vec();
        let last = out.len() - 1;
        out[last] ^= 0xFF;
        out
    }

    fn f64_bytes(value: f64) -> [u8; 8] {
        value.to_bits().to_le_bytes()
    }

    fn str_bytes(text: &str) -> Vec<u8> {
        let mut out = (text.len() as u16).to_le_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn list_bytes(items: &[u16]) -> Vec<u8> {
        let mut out = (items.len() as u16).to_le_bytes().to_vec();
        for item in items {
            out.extend_from_slice(&item.to_le_bytes());
        }
        out
    }

    fn number(field: &FieldOut) -> f64 {
        match field.value {
            Value::Scalar(slot) => slot.as_f64(),
            _ => panic!("expected numeric field"),
        }
    }

    fn text(field: &FieldOut) -> &str {
        match &field.value {
            Value::Str(value) => value,
            _ => panic!("expected string field"),
        }
    }

    fn hashes(decoder: &Decoder, message_index: usize) -> Vec<u64> {
        decoder.state_hashes(message_index).collect()
    }

    #[test]
    fn field_trust_tracks_reset_and_gap() {
        let set = one_f64("field_trust");
        let mut decoder = decoder(&set);
        assert_eq!(decoder.field_trust(0).collect::<Vec<_>>(), vec![false]);

        let reset = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        decoder.feed(&reset).unwrap();
        assert_eq!(decoder.field_trust(0).collect::<Vec<_>>(), vec![true]);

        let gap = build_frame(None, 2, 3, &[Presence::Included], &f64_bytes(2.0));
        decoder.feed(&gap).unwrap();
        assert_eq!(decoder.field_trust(0).collect::<Vec<_>>(), vec![false]);
    }

    fn encode_series(
        set: &SchemaSet,
        cfg: EncoderConfig,
        samples: &[(u64, Vec<Value>)],
    ) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(set, 0, cfg).unwrap();
        let mut out = vec![0u8; 4096];
        samples
            .iter()
            .map(|(ns, values)| {
                let info = encoder.encode(values, *ns, &mut out).unwrap();
                out[..info.len].to_vec()
            })
            .collect()
    }

    #[test]
    fn too_short() {
        let set = one_f64("too_short");
        let mut decoder = decoder(&set);
        assert_eq!(decoder.feed(&[]), Err(DecodeError::TooShort));
        assert_eq!(decoder.feed(&[1, 2, 3]), Err(DecodeError::TooShort));
        assert_eq!(decoder.feed(&[0, 0, 0, 0]), Err(DecodeError::TooShort));
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn crc_mismatch_state_unchanged() {
        let set = one_f64("crc_state");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(
            decoder.feed(&corrupt_crc(&frame)),
            Err(DecodeError::CrcMismatch)
        );
        assert_eq!(hashes(&decoder, 0), before);
        assert_eq!(decoder.crc_fail_streak(), 1);
    }

    #[test]
    fn crc_fail_streak_counts_and_clears() {
        let set = one_f64("crc_streak");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        let bad = corrupt_crc(&frame);
        assert_eq!(decoder.feed(&bad), Err(DecodeError::CrcMismatch));
        assert_eq!(decoder.feed(&bad), Err(DecodeError::CrcMismatch));
        assert_eq!(decoder.crc_fail_streak(), 2);
        decoder.feed(&frame).unwrap();
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn unknown_message_id() {
        let set = schema_set(
            "messages:\n  - name: one\n    id: 10\n    fields:\n      - name: a\n        type: u8\n  - name: two\n    id: 20\n    fields:\n      - name: b\n        type: u8\n",
        );
        let mut decoder = decoder(&set);
        let frame = build_frame(Some(99), 0, 1, &[], &[7]);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::UnknownMessage));
        assert!(hashes(&decoder, 0).is_empty());
        let valid = build_frame(Some(set.messages[0].id), 0, 1, &[], &[7]);
        assert_eq!(decoder.feed(&valid).unwrap().message_index, 0);
    }

    #[test]
    fn malformed_payload_length() {
        let set = one_f64("bad_length");
        let mut decoder = decoder(&set);
        let before = hashes(&decoder, 0);
        let short = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0)[..7]);
        assert_eq!(decoder.feed(&short), Err(DecodeError::Malformed));
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn malformed_out_of_range_value() {
        let set = schema(&[
            "name: bad_enum",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: state",
            "    type: Status",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        let before = hashes(&decoder, 0);
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &[3]);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::Malformed));
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn stale_frame_rejected_state_unchanged_except_counters() {
        let set = one_f64("stale_state");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let before = hashes(&decoder, 0);
        let stale = rewrite(&frames[1], false, 254, 3);
        assert_eq!(decoder.feed(&stale), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        let stale_again = rewrite(&frames[1], false, 255, 4);
        assert_eq!(decoder.feed(&stale_again), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        let resync = rewrite(&frames[1], false, 0, 5);
        assert_eq!(decoder.feed(&resync).unwrap().missed, 0);
    }

    #[test]
    fn duplicate_frame_rejected() {
        let set = one_f64("duplicate");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(2.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(decoder.feed(&frame), Err(DecodeError::StaleFrame));
        assert_eq!(hashes(&decoder, 0), before);
        assert_eq!(decoder.crc_fail_streak(), 0);
    }

    #[test]
    fn dt_zero_rejected_state_unchanged() {
        let set = one_f64("dt_zero");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let before = hashes(&decoder, 0);
        let zero_dt = rewrite(&frames[1], false, 1, 1);
        assert_eq!(decoder.feed(&zero_dt), Err(DecodeError::Malformed));
        assert_eq!(hashes(&decoder, 0), before);
        let decoded = decoder.feed(&frames[1]).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(number(&decoded.fields[0]), 1.0);
    }

    #[test]
    fn gap_1_to_127_accepted_as_missed() {
        let set = one_f64("gap_small");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        let gap = rewrite(&frames[1], false, 2, 3);
        let decoded = decoder.feed(&gap).unwrap();
        assert_eq!(decoded.missed, 1);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn gap_128_to_255_resyncs_after_resync_n() {
        let set = one_f64("gap_large");
        let frame = build_frame(None, 0, 1, &[Presence::Reset], &f64_bytes(1.0));
        let mut decoder = decoder(&set);
        decoder.feed(&frame).unwrap();
        assert_eq!(
            decoder.feed(&rewrite(&frame, false, 254, 2)),
            Err(DecodeError::StaleFrame)
        );
        assert_eq!(
            decoder.feed(&rewrite(&frame, false, 255, 3)),
            Err(DecodeError::StaleFrame)
        );
        let decoded = decoder.feed(&rewrite(&frame, false, 0, 4)).unwrap();
        assert!(!decoded.resynced);
        assert_eq!(decoded.missed, 0);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
    }

    #[test]
    fn gap_256_blind_spot_documented() {
        let set = one_f64("blind_spot");
        let samples = vec![
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
        ];
        let frames = encode_series(&set, EncoderConfig::default(), &samples);
        let mut decoder = decoder(&set);
        decoder.feed(&frames[0]).unwrap();
        // Exactly 256 lost frames wrap the sequence number back to the expected
        // value. The gap is invisible; this is the documented blind spot.
        let blind = rewrite(&frames[1], false, 1, 2);
        let decoded = decoder.feed(&blind).unwrap();
        assert_eq!(decoded.missed, 0);
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
    }

    #[test]
    fn silence_beyond_tick_wrap_marks_unknown_and_reset_recovers() {
        let set = one_f64("tick_wrap");
        let mut decoder = decoder(&set);
        let first = build_frame(None, 0, u16::MAX, &[Presence::Reset], &f64_bytes(1.0));
        decoder.feed(&first).unwrap();
        let gap = build_frame(None, 10, 0, &[Presence::Predicted], &[]);
        let decoded = decoder.feed(&gap).unwrap();
        assert_eq!(decoded.missed, 9);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let recovered = build_frame(None, 11, 1, &[Presence::Reset], &f64_bytes(3.0));
        let decoded = decoder.feed(&recovered).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 3.0);
    }

    #[test]
    fn first_frame_all_unknown_then_reset_makes_trusted() {
        let set = one_f64("unknown_first");
        let mut decoder = decoder(&set);
        let predicted = build_frame(None, 0, 1, &[Presence::Predicted], &[]);
        let decoded = decoder.feed(&predicted).unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Reset],
                &f64_bytes(4.0),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(number(&decoded.fields[0]), 4.0);
    }

    #[test]
    fn gap_marks_all_fields_unknown() {
        let set = two_f64("gap_all_unknown");
        let mut decoder = decoder(&set);
        let mut payload = f64_bytes(1.0).to_vec();
        payload.extend_from_slice(&f64_bytes(2.0));
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset, Presence::Reset],
                &payload,
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                2,
                2,
                &[Presence::Predicted, Presence::Predicted],
                &[],
            ))
            .unwrap();
        assert_eq!(decoded.missed, 1);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(decoded.fields[1].validity, Validity::Unknown);
    }

    #[test]
    fn predicted_never_emitted_from_untrusted_field() {
        let set = one_f64("no_untrusted_prediction");
        let mut decoder = decoder(&set);
        let predicted = build_frame(None, 0, 1, &[Presence::Predicted], &[]);
        assert_eq!(
            decoder.feed(&predicted).unwrap().fields[0].validity,
            Validity::Unknown
        );
        let predicted = build_frame(None, 1, 2, &[Presence::Predicted], &[]);
        assert_eq!(
            decoder.feed(&predicted).unwrap().fields[0].validity,
            Validity::Unknown
        );
    }

    #[test]
    fn refresh_mismatch_marks_resync() {
        let set = one_f64("refresh_resync");
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &f64_bytes(1.0),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Refresh],
                &f64_bytes(5.0),
            ))
            .unwrap();
        assert!(decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 5.0);
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert!(!decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                3,
                4,
                &[Presence::Reset],
                &f64_bytes(6.0),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
    }

    #[test]
    fn reset_restores_equal_state_hash() {
        let set = schema(&[
            "name: reset_hash",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.25",
            "    predictor: {kind: linear, window: 3}",
            "    tolerance: {abs: 0.5}",
        ]);
        let mut decoder = decoder(&set);
        let mut encoder = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
        let mut out = vec![0u8; 64];
        let info = encoder
            .encode(&[Value::Scalar(Slot::from_f64(2.0))], 7_000_000, &mut out)
            .unwrap();
        decoder.feed(&out[..info.len]).unwrap();
        assert_eq!(
            hashes(&decoder, 0),
            encoder.state_hashes().collect::<Vec<_>>()
        );
        let bad_refresh = build_frame(None, 1, 8, &[Presence::Refresh], &36u64.to_le_bytes());
        decoder.feed(&bad_refresh).unwrap();
        assert_ne!(
            hashes(&decoder, 0),
            encoder.state_hashes().collect::<Vec<_>>()
        );
        decoder
            .feed(&build_frame(
                None,
                2,
                9,
                &[Presence::Reset],
                &8u64.to_le_bytes(),
            ))
            .unwrap();
        let mut fresh = Encoder::new(&set, 0, EncoderConfig::default()).unwrap();
        fresh
            .encode(&[Value::Scalar(Slot::from_f64(2.0))], 9_000_000, &mut out)
            .unwrap();
        assert_eq!(
            hashes(&decoder, 0),
            fresh.state_hashes().collect::<Vec<_>>()
        );
    }

    #[test]
    fn included_after_gap_delivers_value_but_stays_unknown() {
        let set = one_f64("included_after_gap");
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &f64_bytes(1.0),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                2,
                2,
                &[Presence::Included],
                &f64_bytes(7.0),
            ))
            .unwrap();
        assert_eq!(decoded.missed, 1);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(number(&decoded.fields[0]), 7.0);
        let decoded = decoder
            .feed(&build_frame(None, 3, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn transition_table_covers_every_presence_and_prior_state() {
        #[derive(Debug, Clone, Copy)]
        enum Prior {
            Trusted,
            Unknown,
            ReSync,
        }

        let set = one_f64("transition_table");
        for prior in [Prior::Trusted, Prior::Unknown, Prior::ReSync] {
            for presence in [
                Presence::Predicted,
                Presence::Included,
                Presence::Refresh,
                Presence::Reset,
            ] {
                let mut decoder = decoder(&set);
                let (seq, ticks);
                match prior {
                    Prior::Trusted => {
                        decoder
                            .feed(&build_frame(
                                None,
                                0,
                                1,
                                &[Presence::Reset],
                                &f64_bytes(1.0),
                            ))
                            .unwrap();
                        seq = 1;
                        ticks = 2;
                    }
                    Prior::Unknown => {
                        decoder
                            .feed(&build_frame(None, 0, 1, &[Presence::Predicted], &[]))
                            .unwrap();
                        seq = 1;
                        ticks = 2;
                    }
                    Prior::ReSync => {
                        decoder
                            .feed(&build_frame(
                                None,
                                0,
                                1,
                                &[Presence::Reset],
                                &f64_bytes(1.0),
                            ))
                            .unwrap();
                        decoder
                            .feed(&build_frame(
                                None,
                                1,
                                2,
                                &[Presence::Refresh],
                                &f64_bytes(8.0),
                            ))
                            .unwrap();
                        seq = 2;
                        ticks = 3;
                    }
                }
                let payload = if presence == Presence::Predicted {
                    &[][..]
                } else {
                    &f64_bytes(2.0)[..]
                };
                let decoded = decoder
                    .feed(&build_frame(None, seq, ticks, &[presence], payload))
                    .unwrap();
                let expected_resync =
                    matches!(prior, Prior::Trusted) && presence == Presence::Refresh;
                assert_eq!(decoded.resynced, expected_resync, "{presence:?} {prior:?}");
                let expected_validity = match presence {
                    Presence::Predicted => {
                        if matches!(prior, Prior::Trusted) {
                            Validity::Predicted
                        } else {
                            Validity::Unknown
                        }
                    }
                    _ => Validity::Valid,
                };
                assert_eq!(
                    decoded.fields[0].validity, expected_validity,
                    "{presence:?} {prior:?}"
                );
                let probe = decoder
                    .feed(&build_frame(
                        None,
                        seq + 1,
                        ticks + 1,
                        &[Presence::Predicted],
                        &[],
                    ))
                    .unwrap();
                let state_is_trusted = matches!(presence, Presence::Reset)
                    || (matches!(prior, Prior::Trusted)
                        && matches!(presence, Presence::Included | Presence::Predicted));
                let expected_probe = if state_is_trusted {
                    Validity::Predicted
                } else {
                    Validity::Unknown
                };
                assert_eq!(
                    probe.fields[0].validity, expected_probe,
                    "{presence:?} {prior:?}"
                );
            }
        }
    }

    #[test]
    fn multi_message_dispatch_by_id() {
        let set = schema_set(
            "messages:\n  - name: one\n    id: 10\n    fields:\n      - name: a\n        type: u8\n  - name: two\n    id: 20\n    fields:\n      - name: b\n        type: u8\n",
        );
        let mut decoder = decoder(&set);
        let first = build_frame(Some(10), 0, 1, &[], &[7]);
        let decoded = decoder.feed(&first).unwrap();
        assert_eq!(decoded.message_index, 0);
        assert_eq!(decoded.fields[0].value, Value::Scalar(Slot::from_u8(7)));
        let second = build_frame(Some(20), 0, 1, &[], &[9]);
        let decoded = decoder.feed(&second).unwrap();
        assert_eq!(decoded.message_index, 1);
        assert_eq!(decoded.fields[0].value, Value::Scalar(Slot::from_u8(9)));
        let third = build_frame(Some(10), 1, 2, &[], &[8]);
        let decoded = decoder.feed(&third).unwrap();
        assert_eq!(decoded.message_index, 0);
        assert_eq!(decoded.fields[0].value, Value::Scalar(Slot::from_u8(8)));
    }

    #[test]
    fn fields_without_predictor_always_valid() {
        let set = schema(&[
            "name: mixed_fields",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: raw",
            "    type: u16",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = f64_bytes(1.0).to_vec();
        payload.extend_from_slice(&42u16.to_le_bytes());
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &payload))
            .unwrap();
        let payload = 43u16.to_le_bytes().to_vec();
        let decoded = decoder
            .feed(&build_frame(None, 2, 2, &[Presence::Predicted], &payload))
            .unwrap();
        assert_eq!(decoded.missed, 1);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(decoded.fields[1].validity, Validity::Valid);
        assert_eq!(decoded.fields[1].value, Value::Scalar(Slot::from_u16(43)));
    }

    #[test]
    fn output_independent_of_encoder_tick_ns() {
        let set = schema(&[
            "name: tick_scale",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    quantise: 0.25",
            "    predictor: {kind: linear, window: 3}",
            "    tolerance: {abs: 0.25}",
        ]);
        let inputs = [
            (1_000_000, vec![Value::Scalar(Slot::from_f64(1.0))]),
            (2_000_000, vec![Value::Scalar(Slot::from_f64(2.0))]),
            (3_000_000, vec![Value::Scalar(Slot::from_f64(3.0))]),
            (4_000_000, vec![Value::Scalar(Slot::from_f64(4.0))]),
        ];
        let slow = EncoderConfig {
            tick_ns: 1_000_000,
            max_resets_per_frame: None,
        };
        let fast = EncoderConfig {
            tick_ns: 1_000,
            max_resets_per_frame: None,
        };
        let slow_frames = encode_series(&set, slow, &inputs);
        let fast_frames = encode_series(&set, fast, &inputs);
        let mut slow_decoder = decoder(&set);
        let mut fast_decoder = decoder(&set);
        for (slow_frame, fast_frame) in slow_frames.iter().zip(&fast_frames) {
            let a = slow_decoder.feed(slow_frame).unwrap();
            let b = fast_decoder.feed(fast_frame).unwrap();
            assert_eq!(a.fields, b.fields);
            assert_eq!(a.missed, b.missed);
            assert_eq!(a.resynced, b.resynced);
        }
    }

    fn decode_error_kind(error: &DecodeError) -> &'static str {
        match error {
            DecodeError::TooShort => "TooShort",
            DecodeError::CrcMismatch => "CrcMismatch",
            DecodeError::UnknownMessage => "UnknownMessage",
            DecodeError::Malformed => "Malformed",
            DecodeError::StaleFrame => "StaleFrame",
        }
    }

    fn hex_bytes(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }

    fn check_vector_field(
        message: &predsync_schema::MessageSchema,
        expected: &Json,
        actual: &FieldOut,
        index: usize,
    ) {
        let validity = match expected.get("validity").unwrap() {
            Json::Str(text) => text.as_str(),
            _ => panic!("invalid validity"),
        };
        assert_eq!(
            actual.validity,
            match validity {
                "Valid" => Validity::Valid,
                "Predicted" => Validity::Predicted,
                "Unknown" => Validity::Unknown,
                "ReSync" => Validity::ReSync,
                other => panic!("unknown validity {other}"),
            },
            "field {index}"
        );
        let expected_value = expected.get("value").unwrap();
        if matches!(expected_value, Json::Null) {
            assert_eq!(actual.value, Value::Scalar(Slot(0)));
            return;
        }
        let wanted = value_for(message, index, expected_value);
        assert_eq!(actual.value, wanted, "field {index}");
    }

    #[test]
    fn decoded_values_match_reference_vectors() {
        for path in vector_paths() {
            let name = path.file_name().unwrap().to_string_lossy();
            if name.starts_with("predictor_") || name == "message_ids.json" {
                continue;
            }
            let vector = json(&fs::read_to_string(&path).unwrap());
            let yaml = vector.get("schema_yaml").unwrap().as_str();
            let set = schema_set(yaml);
            let encoder_cfg = {
                let cfg = vector.get("encoder").unwrap();
                let max_resets = match cfg.get("max_resets_per_frame").unwrap() {
                    Json::Null => None,
                    value => Some(value.as_u64() as u8),
                };
                EncoderConfig {
                    tick_ns: cfg.get("tick_ns").unwrap().as_u64(),
                    max_resets_per_frame: max_resets,
                }
            };
            let decoder_cfg = DecoderConfig {
                resync_n: vector
                    .get("decoder")
                    .unwrap()
                    .get("resync_n")
                    .unwrap()
                    .as_u64() as u8,
            };
            let mut encoder = Encoder::new(&set, 0, encoder_cfg).unwrap();
            let mut decoder = Decoder::new(&set, decoder_cfg).unwrap();
            let mut frames: Vec<Option<Vec<u8>>> =
                vec![None; vector.get("steps").unwrap().as_array().len()];
            let mut last_decoded: Option<Decoded> = None;
            let mut last_error: Option<DecodeError> = None;
            let mut out = vec![0u8; 4096];

            for (step_index, step) in vector.get("steps").unwrap().as_array().iter().enumerate() {
                let op = step.get("op").unwrap().as_str();
                let expect = step.get("expect");
                match op {
                    "encode" => {
                        last_decoded = None;
                        last_error = None;
                        let values =
                            values_for(&set.messages[0], step.get("values").unwrap().as_array());
                        let result =
                            encoder.encode(&values, step.get("now_ns").unwrap().as_u64(), &mut out);
                        match result {
                            Ok(info) => {
                                frames[step_index] = Some(out[..info.len].to_vec());
                            }
                            Err(_) => frames[step_index] = None,
                        }
                        if let Some(wanted) = expect.and_then(|e| e.get("error")) {
                            assert!(
                                frames[step_index].is_none(),
                                "{name} step {step_index}: expected encode error {}",
                                wanted.as_str()
                            );
                        }
                    }
                    "deliver" | "feed_hex" => {
                        last_decoded = None;
                        last_error = None;
                        let frame = if op == "deliver" {
                            let from = step.get("from_step").unwrap().as_u64() as usize;
                            frames[from].clone().unwrap()
                        } else {
                            hex_bytes(step.get("hex").unwrap().as_str())
                        };
                        match decoder.feed(&frame) {
                            Ok(decoded) => last_decoded = Some(decoded),
                            Err(error) => last_error = Some(error),
                        }
                        if let Some(wanted) = expect.and_then(|e| e.get("error")) {
                            let actual = last_error.as_ref().unwrap_or_else(|| {
                                panic!(
                                    "{name} step {step_index}: expected error {}",
                                    wanted.as_str()
                                )
                            });
                            assert_eq!(
                                decode_error_kind(actual),
                                wanted.as_str(),
                                "{name} step {step_index}"
                            );
                        }
                    }
                    "expect_decoded" => {
                        assert!(
                            last_error.is_none(),
                            "{name} step {step_index}: decoded after error {:?}",
                            last_error
                        );
                        let decoded = last_decoded.as_ref().unwrap_or_else(|| {
                            panic!("{name} step {step_index}: no decoded result")
                        });
                        let message = &set.messages[decoded.message_index];
                        let step_expect = expect.unwrap_or(step);
                        for (index, expected) in step_expect
                            .get("fields")
                            .unwrap()
                            .as_array()
                            .iter()
                            .enumerate()
                        {
                            check_vector_field(message, expected, &decoded.fields[index], index);
                        }
                        if let Some(missed) = step_expect.get("missed") {
                            assert_eq!(
                                i128::from(decoded.missed),
                                missed.as_f64() as i128,
                                "{name} step {step_index}"
                            );
                        }
                        if let Some(resynced) = step_expect.get("resynced") {
                            assert_eq!(
                                decoded.resynced,
                                resynced.as_bool(),
                                "{name} step {step_index}"
                            );
                        }
                    }
                    "drop" => {}
                    other => panic!("unknown vector op {other}"),
                }
            }
        }
    }

    #[test]
    fn length_above_max_len_rejected_before_allocation() {
        let set = schema(&[
            "name: long_string",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 2",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = 3u16.to_le_bytes().to_vec();
        payload.extend_from_slice(b"abc");
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &payload)),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn length_exceeding_remaining_bits_rejected() {
        let set = schema(&[
            "name: short_string",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = 5u16.to_le_bytes().to_vec();
        payload.extend_from_slice(b"ab");
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &payload)),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn trailing_or_missing_payload_bits_rejected() {
        let set = schema(&[
            "name: payload_length",
            "fields:",
            "  - name: raw",
            "    type: u8",
        ]);
        let mut decoder = decoder(&set);
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &[])),
            Err(DecodeError::Malformed)
        );
        assert_eq!(
            decoder.feed(&build_frame(None, 0, 1, &[], &[7, 8])),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn invalid_utf8_rejected_state_unchanged() {
        let set = schema(&[
            "name: bad_utf8",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut valid = f64_bytes(1.0).to_vec();
        valid.extend_from_slice(&str_bytes("ok"));
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &valid))
            .unwrap();
        let before = hashes(&decoder, 0);
        let mut bad = 1u16.to_le_bytes().to_vec();
        bad.push(0xFF);
        assert_eq!(
            decoder.feed(&build_frame(None, 1, 2, &[Presence::Predicted], &bad,)),
            Err(DecodeError::Malformed)
        );
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn enum_index_out_of_range_rejected_state_unchanged() {
        let set = schema(&[
            "name: bad_enum_after_reset",
            "enums:",
            "  - name: Status",
            "    variants: [Idle, Moving, Fault]",
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {kind: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: state",
            "    type: Status",
        ]);
        let mut decoder = decoder(&set);
        let mut valid = f64_bytes(1.0).to_vec();
        valid.push(1);
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &valid))
            .unwrap();
        let before = hashes(&decoder, 0);
        assert_eq!(
            decoder.feed(&build_frame(None, 1, 2, &[Presence::Predicted], &[3],)),
            Err(DecodeError::Malformed)
        );
        assert_eq!(hashes(&decoder, 0), before);
    }

    #[test]
    fn opaque_predicted_emits_last_value() {
        let set = schema(&[
            "name: opaque_predicted",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(None, 1, 2, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Predicted);
        assert_eq!(text(&decoded.fields[0]), "alpha");
    }

    #[test]
    fn opaque_refresh_mismatch_marks_resync() {
        let set = schema(&[
            "name: opaque_refresh",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(
                None,
                1,
                2,
                &[Presence::Refresh],
                &str_bytes("beta"),
            ))
            .unwrap();
        assert!(decoded.resynced);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(text(&decoded.fields[0]), "beta");
        let decoded = decoder
            .feed(&build_frame(None, 2, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
    }

    #[test]
    fn opaque_unknown_after_gap_until_reset() {
        let set = schema(&[
            "name: opaque_gap",
            "fields:",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
            "    predictor: {kind: hold_last}",
        ]);
        let mut decoder = decoder(&set);
        decoder
            .feed(&build_frame(
                None,
                0,
                1,
                &[Presence::Reset],
                &str_bytes("alpha"),
            ))
            .unwrap();
        let decoded = decoder
            .feed(&build_frame(None, 2, 2, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.missed, 1);
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(None, 3, 3, &[Presence::Predicted], &[]))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        let decoded = decoder
            .feed(&build_frame(
                None,
                4,
                4,
                &[Presence::Reset],
                &str_bytes("beta"),
            ))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        assert_eq!(text(&decoded.fields[0]), "beta");
    }

    #[test]
    fn list_and_string_roundtrip_through_loss() {
        let set = schema(&[
            "name: list_roundtrip",
            "fields:",
            "  - name: ids",
            "    type: list[u16]",
            "    max_len: 4",
            "    predictor: {kind: hold_last}",
            "  - name: label",
            "    type: string",
            "    max_len: 8",
        ]);
        let mut decoder = decoder(&set);
        let mut payload = list_bytes(&[1, 2, 3]);
        payload.extend_from_slice(&str_bytes("first"));
        decoder
            .feed(&build_frame(None, 0, 1, &[Presence::Reset], &payload))
            .unwrap();
        let mut payload = list_bytes(&[4, 5]);
        payload.extend_from_slice(&str_bytes("second"));
        let decoded = decoder
            .feed(&build_frame(None, 3, 2, &[Presence::Included], &payload))
            .unwrap();
        assert_eq!(decoded.missed, 2);
        assert_eq!(decoded.fields[0].validity, Validity::Valid);
        match &decoded.fields[0].value {
            Value::List(items) => assert_eq!(items, &vec![Slot::from_u16(4), Slot::from_u16(5)]),
            _ => panic!("expected list"),
        }
        assert_eq!(text(&decoded.fields[1]), "second");
        let payload = str_bytes("third");
        let decoded = decoder
            .feed(&build_frame(None, 4, 3, &[Presence::Predicted], &payload))
            .unwrap();
        assert_eq!(decoded.fields[0].validity, Validity::Unknown);
        assert_eq!(text(&decoded.fields[1]), "third");
    }
}
