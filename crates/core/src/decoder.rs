//! Decoder engine: parse validates into staging buffers; apply mutates state.

#[cfg(feature = "alloc")]
use alloc::{vec, vec::Vec};
use predsync_schema::ref_::SchemaRef;

#[cfg(feature = "alloc")]
use crate::FieldOut;
use crate::managed::ManagedSlice;
use crate::opaque::OpaqueRef;
use crate::{
    ConfigError, Validity,
    bits::read_bits,
    crc::crc16,
    encoder::{
        FieldInfo, FieldKind, NumericFinal, PredictorBuilder, PredictorState, Presence,
        build_message_descriptors, quant_bounds,
    },
    quant::{deliver, final_value as finalise_value, quantised_value},
    slot::{ScalarType as SlotScalar, Slot},
    tol::within_tol,
};

#[cfg(feature = "alloc")]
use crate::Value;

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

/// A fully validated output frame (allocator-backed convenience form).
#[cfg(feature = "alloc")]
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

/// A borrowed decoded value view. Strings and lists borrow decoder staging or
/// persistent opaque pools; they remain valid until the next accepted frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodedValue<'a> {
    /// A scalar value (numeric, bool or enum).
    Scalar(Slot),
    /// UTF-8 bytes validated during the full parse.
    Str(&'a [u8]),
    /// Canonical list words in the same form used by opaque state hashing.
    ListWords(&'a [u64]),
}

/// One decoded field in borrowed form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedField<'a> {
    /// The trust state of the field.
    pub validity: Validity,
    /// The borrowed value.
    pub value: DecodedValue<'a>,
}

/// A fully validated decoded frame borrowing only caller/engine storage.
#[derive(Debug, Clone, Copy)]
pub struct DecodedBuf<'d> {
    /// Which message in the schema set this frame carried.
    pub message_index: usize,
    /// Borrowed outputs in schema order.
    pub fields: &'d [DecodedField<'d>],
    /// Number of sequence numbers skipped since the last accepted frame.
    pub missed: u32,
    /// True when a `Refresh` disagreed with the receiver's prediction.
    pub resynced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldState {
    Trusted,
    Unknown,
    ReSync,
}

/// Borrowed-or-owned storage for one message decoder.
pub struct DecoderMessageStorage<'a, P> {
    /// Per-field wire descriptors.
    pub fields: ManagedSlice<'a, FieldInfo>,
    /// Schema field indices for predictor fields, in predictor order.
    pub pred_indices: ManagedSlice<'a, usize>,
    /// Predictor slot for each schema field.
    pub field_to_pred: ManagedSlice<'a, Option<usize>>,
    /// Predictor state slots.
    pub predictors: ManagedSlice<'a, Option<P>>,
    /// Trust state per predictor slot.
    pub states: ManagedSlice<'a, FieldState>,
    /// Persistent canonical opaque state words.
    pub opaque_words: ManagedSlice<'a, u64>,
    /// Persistent canonical opaque state bytes.
    pub opaque_bytes: ManagedSlice<'a, u8>,
    /// Staging words for every delivered list field.
    pub staging_words: ManagedSlice<'a, u64>,
    /// Staging bytes for every delivered string field.
    pub staging_bytes: ManagedSlice<'a, u8>,
    /// Next expected sequence number.
    pub expected_seq: u8,
    /// Previous wire tick value.
    pub last_wire_ticks: Option<u16>,
    /// Previous unwrapped tick.
    pub last_t: Option<u64>,
    /// Consecutive late-frame counter.
    pub stale_run: u8,
    /// Sequence number of the previous late frame.
    pub last_stale_seq: u8,
    /// Message ID used to dispatch this frame.
    pub message_id: u8,
}

impl<'a, P> DecoderMessageStorage<'a, P> {
    /// Build storage from caller-provided slices.
    #[allow(clippy::too_many_arguments)]
    pub fn borrowed(
        fields: &'a mut [FieldInfo],
        pred_indices: &'a mut [usize],
        field_to_pred: &'a mut [Option<usize>],
        predictors: &'a mut [Option<P>],
        states: &'a mut [FieldState],
        opaque_words: &'a mut [u64],
        opaque_bytes: &'a mut [u8],
        staging_words: &'a mut [u64],
        staging_bytes: &'a mut [u8],
    ) -> Self {
        Self {
            fields: ManagedSlice::borrowed(fields),
            pred_indices: ManagedSlice::borrowed(pred_indices),
            field_to_pred: ManagedSlice::borrowed(field_to_pred),
            predictors: ManagedSlice::borrowed(predictors),
            states: ManagedSlice::borrowed(states),
            opaque_words: ManagedSlice::borrowed(opaque_words),
            opaque_bytes: ManagedSlice::borrowed(opaque_bytes),
            staging_words: ManagedSlice::borrowed(staging_words),
            staging_bytes: ManagedSlice::borrowed(staging_bytes),
            expected_seq: 0,
            last_wire_ticks: None,
            last_t: None,
            stale_run: 0,
            last_stale_seq: 0,
            message_id: 0,
        }
    }
}

/// Borrowed-or-owned storage for a whole decoder stream.
pub struct DecoderStorage<'a, P> {
    /// One storage block per schema message.
    pub messages: ManagedSlice<'a, DecoderMessageStorage<'a, P>>,
}

/// Decoder for one incoming stream; message IDs dispatch within that stream.
pub struct Decoder<'a, P: PredictorBuilder = PredictorState> {
    message_ids: crate::encoder::MessageInfo,
    message_states: ManagedSlice<'a, DecoderMessageStorage<'a, P>>,
    resync_n: u8,
    crc_fail_streak: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StagedFinal {
    Numeric(NumericFinal),
    Bool(bool),
    Enum(u64),
    Str { off: usize, len: usize },
    List { off: usize, len: usize },
}

/// Fixed-size staging for one validated parse.
pub struct ParsedBuf<'p> {
    /// Message selected by the frame ID byte.
    pub message_index: usize,
    /// Sequence number from the frame.
    pub seq: u8,
    /// Raw tick pair from the frame.
    pub wire_ticks: u16,
    /// Presence code per predictor field.
    pub presence: &'p mut [Presence],
    /// Staged final value per schema field.
    pub finals: &'p mut [Option<StagedFinal>],
}

/// Output scratch for one borrowed decode.
pub struct DecodedBufStorage<'d> {
    /// Decoded fields in schema order.
    pub fields: &'d mut [DecodedField<'d>],
}

impl Decoder<'static, PredictorState> {
    /// Construct a decoder for every message in `set`.
    #[cfg(feature = "alloc")]
    pub fn new(set: &predsync_schema::SchemaSet, cfg: DecoderConfig) -> Result<Self, ConfigError> {
        Self::with_predictors(set, cfg)
    }
}

impl Decoder<'static> {
    /// Construct a decoder using an explicit runtime registry for custom models.
    #[cfg(feature = "alloc")]
    pub fn with_registry(
        set: &predsync_schema::SchemaSet,
        cfg: DecoderConfig,
        registry: &crate::registry::PredictorRegistry,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, cfg, Some(registry))
    }
}

impl<'a, P: PredictorBuilder + 'static> Decoder<'a, P> {
    /// Construct a decoder from a borrowed schema and caller-provided storage.
    ///
    /// The engine only uses the schema during construction. Afterward all wire
    /// metadata lives in the supplied `FieldInfo` storage, so the decoder never
    /// borrows the schema and can be `'static` in allocator-backed builds.
    #[allow(clippy::too_many_arguments)]
    pub fn with_storage(
        schema: &SchemaRef<'_>,
        cfg: DecoderConfig,
        #[cfg(feature = "alloc")] registry: Option<&crate::registry::PredictorRegistry>,
        mut storage: DecoderStorage<'a, P>,
    ) -> Result<Self, ConfigError> {
        let messages = schema.messages.as_slice();
        if storage.messages.len() < messages.len() {
            return Err(crate::encoder::schema_error("message storage too small"));
        }
        for (message_index, message) in messages.iter().enumerate() {
            let state = &mut storage.messages.as_mut_slice()[message_index];
            let specs = message.fields.as_slice();
            if state.fields.len() < specs.len()
                || state.pred_indices.len() < specs.len()
                || state.field_to_pred.len() < specs.len()
            {
                return Err(crate::encoder::schema_error("field storage too small"));
            }
            let n_pred = build_message_descriptors(
                message,
                state.fields.as_mut_slice(),
                state.pred_indices.as_mut_slice(),
                state.field_to_pred.as_mut_slice(),
            )?;
            if state.predictors.len() < n_pred || state.states.len() < n_pred {
                return Err(crate::encoder::schema_error("predictor storage too small"));
            }

            let mut staging_words_len = 0usize;
            let mut staging_bytes_len = 0usize;
            for spec in specs {
                let cap = match &spec.ty {
                    predsync_schema::ref_::FieldTypeRef::String
                    | predsync_schema::ref_::FieldTypeRef::List(_) => usize::from(
                        spec.max_len
                            .ok_or_else(|| crate::encoder::schema_error("missing max_len"))?,
                    ),
                    _ => 0,
                };
                match &spec.ty {
                    predsync_schema::ref_::FieldTypeRef::String => {
                        staging_bytes_len = staging_bytes_len.saturating_add(cap);
                    }
                    predsync_schema::ref_::FieldTypeRef::List(_) => {
                        staging_words_len = staging_words_len.saturating_add(cap);
                    }
                    _ => {}
                }
            }
            let needed_words = staging_words_len
                .checked_mul(2)
                .ok_or_else(|| crate::encoder::schema_error("staging storage too large"))?;
            let needed_bytes = staging_bytes_len
                .checked_mul(2)
                .ok_or_else(|| crate::encoder::schema_error("staging storage too large"))?;
            if state.staging_words.len() < needed_words || state.staging_bytes.len() < needed_bytes
            {
                return Err(crate::encoder::schema_error("staging storage too small"));
            }

            let mut opaque_words_len = 0usize;
            let mut opaque_bytes_len = 0usize;
            for slot in 0..n_pred {
                let field_index = state.pred_indices[slot];
                let spec = &specs[field_index];
                let ctx = crate::encoder::BuildCtx {
                    #[cfg(feature = "alloc")]
                    registry,
                    #[cfg(not(feature = "alloc"))]
                    _marker: core::marker::PhantomData,
                };
                let mut predictor = P::build(spec, &state.fields[field_index], &ctx)?;
                match &spec.ty {
                    predsync_schema::ref_::FieldTypeRef::String => {
                        predictor.configure_opaque_pool(0, opaque_bytes_len);
                        let cap = usize::from(
                            spec.max_len
                                .ok_or_else(|| crate::encoder::schema_error("missing max_len"))?,
                        );
                        if opaque_bytes_len.saturating_add(cap) > state.opaque_bytes.len() {
                            return Err(crate::encoder::schema_error("opaque byte pool too small"));
                        }
                        opaque_bytes_len += cap;
                    }
                    predsync_schema::ref_::FieldTypeRef::List(_) => {
                        predictor.configure_opaque_pool(opaque_words_len, 0);
                        let cap = usize::from(
                            spec.max_len
                                .ok_or_else(|| crate::encoder::schema_error("missing max_len"))?,
                        );
                        if opaque_words_len.saturating_add(cap) > state.opaque_words.len() {
                            return Err(crate::encoder::schema_error("opaque word pool too small"));
                        }
                        opaque_words_len += cap;
                    }
                    predsync_schema::ref_::FieldTypeRef::Enum { .. }
                    | predsync_schema::ref_::FieldTypeRef::EnumNamed(_)
                    | predsync_schema::ref_::FieldTypeRef::Scalar(
                        predsync_schema::ScalarType::Bool,
                    ) => {
                        predictor.configure_opaque_pool(opaque_words_len, 0);
                        if opaque_words_len >= state.opaque_words.len() {
                            return Err(crate::encoder::schema_error("opaque word pool too small"));
                        }
                        opaque_words_len += 1;
                    }
                    _ => {}
                }
                state.predictors[slot] = Some(predictor);
                state.states[slot] = FieldState::Unknown;
            }
            state.pred_indices.truncate(n_pred);
            state.predictors.truncate(n_pred);
            state.states.truncate(n_pred);
            state.message_id = message.id;
            state.expected_seq = 0;
            state.last_wire_ticks = None;
            state.last_t = None;
            state.stale_run = 0;
            state.last_stale_seq = 0;
        }
        let id = messages.first().map(|message| message.id).unwrap_or(0);
        Ok(Self {
            message_ids: crate::encoder::MessageInfo {
                id,
                id_byte_present: messages.len() > 1,
            },
            message_states: storage.messages.into_sliced(messages.len()),
            resync_n: cfg.resync_n.max(1),
            crc_fail_streak: 0,
        })
    }

    /// Parse one frame into caller-provided staging buffers without changing
    /// any predictor or sequence state.
    pub fn parse_into(&mut self, frame: &[u8], out: &mut ParsedBuf<'_>) -> Result<(), DecodeError> {
        let Self {
            message_ids,
            message_states,
            crc_fail_streak,
            ..
        } = self;
        let id_bytes = usize::from(message_ids.id_byte_present);
        if frame.len() < id_bytes + 5 {
            return Err(DecodeError::TooShort);
        }
        let crc_at = frame.len() - 2;
        let declared = u16::from_le_bytes([frame[crc_at], frame[crc_at + 1]]);
        if crc16(&frame[..crc_at]) != declared {
            *crc_fail_streak = crc_fail_streak.saturating_add(1);
            return Err(DecodeError::CrcMismatch);
        }
        *crc_fail_streak = 0;

        let (message_index, mut offset) = if message_ids.id_byte_present {
            let Some(index) = message_states
                .as_slice()
                .iter()
                .position(|state| state.message_id == frame[0])
            else {
                return Err(DecodeError::UnknownMessage);
            };
            (index, 1usize)
        } else {
            (0usize, 0usize)
        };
        let state = &mut message_states[message_index];
        let seq = frame[offset];
        let wire_ticks = u16::from_le_bytes([frame[offset + 1], frame[offset + 2]]);
        offset += 3;

        let n_pred = state.pred_indices.len();
        if out.presence.len() < n_pred || out.finals.len() < state.fields.len() {
            return Err(DecodeError::Malformed);
        }
        let presence_bytes = (2usize * n_pred).div_ceil(8);
        if frame.len() < offset + presence_bytes + 2 {
            return Err(DecodeError::TooShort);
        }
        for (slot, entry) in out.presence.iter_mut().enumerate().take(n_pred) {
            let code =
                read_bits(frame, offset * 8 + slot * 2, 2).map_err(|_| DecodeError::Malformed)?;
            *entry = match code {
                0 => Presence::Predicted,
                1 => Presence::Included,
                2 => Presence::Refresh,
                3 => Presence::Reset,
                _ => return Err(DecodeError::Malformed),
            };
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
        for (field_index, field) in state.fields.as_slice().iter().enumerate() {
            let predicted = state.field_to_pred[field_index]
                .is_some_and(|slot| out.presence[slot] == Presence::Predicted);
            if predicted {
                out.finals[field_index] = None;
                continue;
            }
            let mut cursors = (word_cur, byte_cur);
            out.finals[field_index] = Some(read_final(
                frame,
                &mut bit_pos,
                field,
                limit_bits,
                state.staging_words.as_mut_slice(),
                state.staging_bytes.as_mut_slice(),
                &mut cursors.0,
                &mut cursors.1,
            )?);
            word_cur = cursors.0;
            byte_cur = cursors.1;
        }
        let consumed_bytes = (bit_pos - offset * 8).div_ceil(8);
        if offset + consumed_bytes != crc_at {
            return Err(DecodeError::Malformed);
        }
        // UTF-8 is checked only after the whole frame has been validated.
        for staged in out.finals.iter().flatten() {
            if let StagedFinal::Str { off, len } = staged {
                let end = off + len;
                let bytes = state
                    .staging_bytes
                    .as_slice()
                    .get(*off..end)
                    .ok_or(DecodeError::Malformed)?;
                let _ = core::str::from_utf8(bytes).map_err(|_| DecodeError::Malformed)?;
            }
        }
        out.message_index = message_index;
        out.seq = seq;
        out.wire_ticks = wire_ticks;
        Ok(())
    }

    /// Validate and apply one parsed frame, borrowing decoded values from the
    /// decoder's staging and persistent opaque pools.
    pub fn apply_into<'d>(
        &'d mut self,
        parsed: &mut ParsedBuf<'_>,
        out: &'d mut DecodedBufStorage<'d>,
    ) -> Result<DecodedBuf<'d>, DecodeError> {
        let state = &mut self.message_states[parsed.message_index];
        let DecoderMessageStorage {
            fields,
            pred_indices: _,
            field_to_pred,
            predictors,
            states,
            opaque_words,
            opaque_bytes,
            staging_words,
            staging_bytes,
            expected_seq,
            last_wire_ticks,
            last_t,
            stale_run,
            last_stale_seq,
            message_id: _,
        } = state;

        let mut first = last_t.is_none();
        let mut missed = 0u32;
        let mut late_counters = None;
        if !first {
            let distance = parsed.seq.wrapping_sub(*expected_seq);
            if distance >= SEQ_HALF {
                let consecutive = *stale_run > 0 && parsed.seq == last_stale_seq.wrapping_add(1);
                let run = if consecutive {
                    stale_run.saturating_add(1)
                } else {
                    1
                };
                late_counters = Some((run, parsed.seq));
                if run < self.resync_n {
                    *stale_run = run;
                    *last_stale_seq = parsed.seq;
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
            let previous_ticks = (*last_wire_ticks).ok_or(DecodeError::Malformed)?;
            let dt = parsed.wire_ticks.wrapping_sub(previous_ticks);
            if dt == 0 {
                return Err(DecodeError::Malformed);
            }
            (*last_t)
                .ok_or(DecodeError::Malformed)?
                .checked_add(u64::from(dt))
                .ok_or(DecodeError::Malformed)?
        };
        if let Some((run, seq)) = late_counters {
            *stale_run = run;
            *last_stale_seq = seq;
        }
        *stale_run = 0;
        if first {
            for predictor in predictors.as_mut_slice().iter_mut().flatten() {
                predictor.reset();
            }
        }
        if first || missed > 0 {
            states.as_mut_slice().fill(FieldState::Unknown);
        }
        // A gap invalidates trust for this frame. A delivered value is still
        // reported Valid, but only a Reset can restore predictor trust.
        let gap_untrusted = missed > 0;

        let n_fields = fields.len();
        if out.fields.len() < n_fields {
            return Err(DecodeError::Malformed);
        }
        let outputs = &mut out.fields[..n_fields];

        // Copy every predicted opaque view into the output half of staging
        // before any persistent opaque pool is mutated. This keeps all borrowed
        // decoded values tied to staging rather than to mutable predictor state.
        let mut parse_words_len = 0usize;
        let mut parse_bytes_len = 0usize;
        for field in fields.as_slice() {
            let cap = usize::from(field.max_len.unwrap_or(0));
            match field.kind {
                FieldKind::List => parse_words_len = parse_words_len.saturating_add(cap),
                FieldKind::Str => parse_bytes_len = parse_bytes_len.saturating_add(cap),
                _ => {}
            }
        }
        let mut output_word_cur = parse_words_len;
        let mut output_byte_cur = parse_bytes_len;
        for (field_index, field) in fields.as_slice().iter().enumerate() {
            let cap = usize::from(field.max_len.unwrap_or(0));
            let next_word = output_word_cur
                + if field.kind == FieldKind::List {
                    cap
                } else {
                    0
                };
            let next_byte = output_byte_cur + if field.kind == FieldKind::Str { cap } else { 0 };
            let pred_slot = field_to_pred[field_index];
            let predicted =
                pred_slot.is_some_and(|slot| parsed.presence[slot] == Presence::Predicted);
            let trusted = pred_slot.is_some_and(|slot| states[slot] == FieldState::Trusted);
            if predicted && trusted && field.kind.is_opaque() {
                let slot = pred_slot.ok_or(DecodeError::Malformed)?;
                let predictor = predictors[slot].as_ref().ok_or(DecodeError::Malformed)?;
                let view =
                    predictor.predict_opaque_ref(opaque_words.as_slice(), opaque_bytes.as_slice());
                match (field.kind, view) {
                    (FieldKind::Str, Some(OpaqueRef::Str(bytes))) => {
                        if bytes.len() > cap {
                            return Err(DecodeError::Malformed);
                        }
                        let end = output_byte_cur
                            .checked_add(bytes.len())
                            .ok_or(DecodeError::Malformed)?;
                        if end > staging_bytes.len() {
                            return Err(DecodeError::Malformed);
                        }
                        staging_bytes.as_mut_slice()[output_byte_cur..end].copy_from_slice(bytes);
                        parsed.finals[field_index] = Some(StagedFinal::Str {
                            off: output_byte_cur,
                            len: bytes.len(),
                        });
                    }
                    (FieldKind::List, Some(OpaqueRef::ListWords(words))) => {
                        if words.len() > cap {
                            return Err(DecodeError::Malformed);
                        }
                        let end = output_word_cur
                            .checked_add(words.len())
                            .ok_or(DecodeError::Malformed)?;
                        if end > staging_words.len() {
                            return Err(DecodeError::Malformed);
                        }
                        staging_words.as_mut_slice()[output_word_cur..end].copy_from_slice(words);
                        parsed.finals[field_index] = Some(StagedFinal::List {
                            off: output_word_cur,
                            len: words.len(),
                        });
                    }
                    (FieldKind::Bool, Some(OpaqueRef::Scalar(word))) => {
                        if word > 1 {
                            return Err(DecodeError::Malformed);
                        }
                        parsed.finals[field_index] = Some(StagedFinal::Bool(word == 1));
                    }
                    (FieldKind::Enum, Some(OpaqueRef::Scalar(word))) => {
                        if word >= u64::from(field.enum_variants) {
                            return Err(DecodeError::Malformed);
                        }
                        parsed.finals[field_index] = Some(StagedFinal::Enum(word));
                    }
                    _ => return Err(DecodeError::Malformed),
                }
            }
            output_word_cur = next_word;
            output_byte_cur = next_byte;
        }

        let mut resynced = false;
        for (field_index, field) in fields.as_slice().iter().enumerate() {
            let staged = parsed.finals[field_index].as_ref();
            if let Some(pred_slot) = field_to_pred[field_index] {
                let predictor = predictors[pred_slot]
                    .as_mut()
                    .ok_or(DecodeError::Malformed)?;
                let field_state = &mut states[pred_slot];
                let was_trusted = *field_state == FieldState::Trusted;
                match parsed.presence[pred_slot] {
                    Presence::Predicted => {
                        if *field_state != FieldState::Trusted {
                            *field_state = FieldState::Unknown;
                            outputs[field_index] = DecodedField {
                                validity: Validity::Unknown,
                                value: DecodedValue::Scalar(Slot(0)),
                            };
                            continue;
                        }
                        if field.kind.is_opaque() {
                            let staged = staged.ok_or(DecodeError::Malformed)?;
                            outputs[field_index] = DecodedField {
                                validity: Validity::Predicted,
                                value: staged_value(
                                    *staged,
                                    field,
                                    staging_words.as_slice(),
                                    staging_bytes.as_slice(),
                                )?,
                            };
                            continue;
                        }
                        let guess = if false {
                            None
                        } else {
                            let slot_ty = field.slot_ty.ok_or(DecodeError::Malformed)?;
                            predictor.predict(t).map(|guess| {
                                DecodedValue::Scalar(numeric_slot(
                                    deliver(guess, field.quant.as_ref(), slot_ty),
                                    slot_ty,
                                ))
                            })
                        };
                        match guess {
                            Some(value) => {
                                outputs[field_index] = DecodedField {
                                    validity: Validity::Predicted,
                                    value,
                                };
                            }
                            None => {
                                *field_state = FieldState::Unknown;
                                outputs[field_index] = DecodedField {
                                    validity: Validity::Unknown,
                                    value: DecodedValue::Scalar(Slot(0)),
                                };
                            }
                        }
                        continue;
                    }
                    Presence::Included => {
                        let staged = staged.ok_or(DecodeError::Malformed)?;
                        if field.kind.is_opaque() {
                            apply_staged_opaque(
                                predictor,
                                *staged,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                                opaque_words.as_mut_slice(),
                                opaque_bytes.as_mut_slice(),
                            )?;
                        } else {
                            let number = dec_numeric(staged).ok_or(DecodeError::Malformed)?;
                            predictor
                                .update(t, number.value)
                                .map_err(|_| DecodeError::Malformed)?;
                        }
                        *field_state = if was_trusted && !gap_untrusted {
                            FieldState::Trusted
                        } else {
                            FieldState::Unknown
                        };
                        outputs[field_index] = DecodedField {
                            validity: Validity::Valid,
                            value: staged_value(
                                *staged,
                                field,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                            )?,
                        };
                        continue;
                    }
                    Presence::Refresh => {
                        let staged = staged.ok_or(DecodeError::Malformed)?;
                        if was_trusted && !gap_untrusted {
                            let matches = if field.kind.is_opaque() {
                                matches_staged_opaque(
                                    predictor,
                                    *staged,
                                    staging_words.as_slice(),
                                    staging_bytes.as_slice(),
                                    opaque_words.as_slice(),
                                    opaque_bytes.as_slice(),
                                )
                            } else {
                                match (
                                    predictor.predict(t),
                                    field.slot_ty,
                                    field.tolerance.as_ref(),
                                    dec_numeric(staged).as_ref(),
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
                                *staged,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                                opaque_words.as_mut_slice(),
                                opaque_bytes.as_mut_slice(),
                            )?;
                        } else {
                            let number = dec_numeric(staged).ok_or(DecodeError::Malformed)?;
                            predictor
                                .update(t, number.value)
                                .map_err(|_| DecodeError::Malformed)?;
                        }
                        if gap_untrusted {
                            *field_state = FieldState::Unknown;
                        }
                        outputs[field_index] = DecodedField {
                            validity: Validity::Valid,
                            value: staged_value(
                                *staged,
                                field,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                            )?,
                        };
                        continue;
                    }
                    Presence::Reset => {
                        let staged = staged.ok_or(DecodeError::Malformed)?;
                        predictor.reset();
                        if field.kind.is_opaque() {
                            apply_staged_opaque(
                                predictor,
                                *staged,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                                opaque_words.as_mut_slice(),
                                opaque_bytes.as_mut_slice(),
                            )?;
                        } else {
                            let number = dec_numeric(staged).ok_or(DecodeError::Malformed)?;
                            predictor
                                .update(t, number.value)
                                .map_err(|_| DecodeError::Malformed)?;
                        }
                        *field_state = FieldState::Trusted;
                        outputs[field_index] = DecodedField {
                            validity: Validity::Valid,
                            value: staged_value(
                                *staged,
                                field,
                                staging_words.as_slice(),
                                staging_bytes.as_slice(),
                            )?,
                        };
                        continue;
                    }
                }
            };
            let staged = staged.ok_or(DecodeError::Malformed)?;
            outputs[field_index] = DecodedField {
                validity: Validity::Valid,
                value: staged_value(
                    *staged,
                    field,
                    staging_words.as_slice(),
                    staging_bytes.as_slice(),
                )?,
            };
        }

        *last_wire_ticks = Some(parsed.wire_ticks);
        *last_t = Some(t);
        *expected_seq = parsed.seq.wrapping_add(1);
        Ok(DecodedBuf {
            message_index: parsed.message_index,
            fields: outputs,
            missed,
            resynced,
        })
    }

    /// Parse, validate and apply one frame using borrowed output storage.
    pub fn decode_into<'d>(
        &'d mut self,
        frame: &[u8],
        parsed: &'d mut ParsedBuf<'_>,
        out: &'d mut DecodedBufStorage<'d>,
    ) -> Result<DecodedBuf<'d>, DecodeError> {
        self.parse_into(frame, parsed)?;
        self.apply_into(parsed, out)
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
                state.predictors.as_slice().iter().map(move |predictor| {
                    predictor
                        .as_ref()
                        .map(|predictor| {
                            predictor.opaque_state_hash(
                                state.opaque_words.as_slice(),
                                state.opaque_bytes.as_slice(),
                            )
                        })
                        .unwrap_or(0)
                })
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
                    .as_slice()
                    .iter()
                    .map(|field_state| *field_state == FieldState::Trusted)
            })
    }
}

#[cfg(feature = "alloc")]
impl Decoder<'static> {
    /// Construct a decoder with an explicit runtime registry for custom models.
    pub fn with_predictors_and_registry_public(
        set: &predsync_schema::SchemaSet,
        cfg: DecoderConfig,
        registry: &crate::registry::PredictorRegistry,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, cfg, Some(registry))
    }
}

#[cfg(feature = "alloc")]
impl<P: PredictorBuilder + 'static> Decoder<'static, P> {
    /// Construct a decoder with a custom predictor builder/set.
    pub fn with_predictors(
        set: &predsync_schema::SchemaSet,
        cfg: DecoderConfig,
    ) -> Result<Self, ConfigError> {
        Self::with_predictors_and_registry(set, cfg, None)
    }

    fn with_predictors_and_registry(
        set: &predsync_schema::SchemaSet,
        cfg: DecoderConfig,
        registry: Option<&crate::registry::PredictorRegistry>,
    ) -> Result<Self, ConfigError> {
        let schema = set.as_schema_ref();
        let mut messages = Vec::new();
        for message_index in 0..schema.messages.as_slice().len() {
            let layout = crate::storage::try_required_storage(&schema, message_index)
                .map_err(|_| crate::encoder::schema_error("invalid storage layout"))?;
            messages.push(DecoderMessageStorage {
                fields: ManagedSlice::owned(vec![FieldInfo::default(); layout.field_count]),
                pred_indices: ManagedSlice::owned(vec![0usize; layout.field_count]),
                field_to_pred: ManagedSlice::owned(vec![None; layout.field_count]),
                predictors: ManagedSlice::owned(
                    (0..layout.predictor_count).map(|_| None).collect(),
                ),
                states: ManagedSlice::owned(vec![FieldState::Unknown; layout.predictor_count]),
                opaque_words: ManagedSlice::owned(vec![0u64; layout.opaque_words_per_state]),
                opaque_bytes: ManagedSlice::owned(vec![0u8; layout.opaque_bytes_per_state]),
                staging_words: ManagedSlice::owned(vec![0u64; layout.staging_words]),
                staging_bytes: ManagedSlice::owned(vec![0u8; layout.staging_bytes]),
                expected_seq: 0,
                last_wire_ticks: None,
                last_t: None,
                stale_run: 0,
                last_stale_seq: 0,
                message_id: schema.messages.as_slice()[message_index].id,
            });
        }
        Self::with_storage(
            &schema,
            cfg,
            registry,
            DecoderStorage {
                messages: ManagedSlice::owned(messages),
            },
        )
    }
}

#[cfg(feature = "alloc")]
fn owned_value(value: DecodedValue<'_>) -> Value {
    match value {
        DecodedValue::Scalar(slot) => Value::Scalar(slot),
        DecodedValue::Str(bytes) => {
            Value::Str(alloc::string::String::from_utf8_lossy(bytes).into_owned())
        }
        DecodedValue::ListWords(words) => {
            Value::List(words.iter().map(|&word| Slot(word)).collect())
        }
    }
}

#[cfg(feature = "alloc")]
impl<'a, P: PredictorBuilder + 'static> Decoder<'a, P> {
    /// Parse and apply one frame (allocator-backed output convenience).
    pub fn feed(&mut self, frame: &[u8]) -> Result<Decoded, DecodeError> {
        let n_fields = self
            .message_states
            .as_slice()
            .iter()
            .map(|state| state.fields.len())
            .max()
            .unwrap_or(0);
        let n_pred = self
            .message_states
            .as_slice()
            .iter()
            .map(|state| state.pred_indices.len())
            .max()
            .unwrap_or(0);
        let mut presence = vec![Presence::Predicted; n_pred];
        let mut finals = vec![None; n_fields];
        let mut parsed = ParsedBuf {
            message_index: 0,
            seq: 0,
            wire_ticks: 0,
            presence: &mut presence,
            finals: &mut finals,
        };
        let mut outputs = vec![
            DecodedField {
                validity: Validity::Unknown,
                value: DecodedValue::Scalar(Slot(0)),
            };
            n_fields
        ];
        let mut out = DecodedBufStorage {
            fields: &mut outputs,
        };
        let decoded = self.decode_into(frame, &mut parsed, &mut out)?;
        Ok(Decoded {
            message_index: decoded.message_index,
            fields: decoded
                .fields
                .iter()
                .map(|field| FieldOut {
                    validity: field.validity,
                    value: owned_value(field.value),
                })
                .collect(),
            missed: decoded.missed,
            resynced: decoded.resynced,
        })
    }
}

fn matches_staged_opaque<P: PredictorBuilder>(
    predictor: &P,
    staged: StagedFinal,
    sw: &[u64],
    sb: &[u8],
    ow: &[u64],
    ob: &[u8],
) -> bool {
    match staged {
        StagedFinal::Str { off, len } => {
            predictor.matches_opaque_ref(OpaqueRef::Str(&sb[off..off + len]), ow, ob)
        }
        StagedFinal::List { off, len } => {
            predictor.matches_opaque_ref(OpaqueRef::ListWords(&sw[off..off + len]), ow, ob)
        }
        StagedFinal::Bool(flag) => {
            predictor.matches_opaque_ref(OpaqueRef::Scalar(u64::from(flag)), ow, ob)
        }
        StagedFinal::Enum(index) => predictor.matches_opaque_ref(OpaqueRef::Scalar(index), ow, ob),
        _ => false,
    }
}

fn apply_staged_opaque<P: PredictorBuilder>(
    predictor: &mut P,
    staged: StagedFinal,
    sw: &[u64],
    sb: &[u8],
    ow: &mut [u64],
    ob: &mut [u8],
) -> Result<(), DecodeError> {
    let value = match staged {
        StagedFinal::Str { off, len } => OpaqueRef::Str(&sb[off..off + len]),
        StagedFinal::List { off, len } => OpaqueRef::ListWords(&sw[off..off + len]),
        StagedFinal::Bool(flag) => OpaqueRef::Scalar(u64::from(flag)),
        StagedFinal::Enum(index) => OpaqueRef::Scalar(index),
        _ => return Err(DecodeError::Malformed),
    };
    if predictor.update_opaque_ref(value, ow, ob) {
        Ok(())
    } else {
        Err(DecodeError::Malformed)
    }
}

fn staged_slot(
    staged: StagedFinal,
    child: &crate::encoder::ScalarDesc,
) -> Result<u64, DecodeError> {
    Ok(match staged {
        StagedFinal::Bool(flag) => u64::from(flag),
        StagedFinal::Enum(index) => index,
        StagedFinal::Numeric(number) => {
            let slot_ty = child.slot_ty.ok_or(DecodeError::Malformed)?;
            numeric_slot(number.value, slot_ty).0
        }
        _ => return Err(DecodeError::Malformed),
    })
}

fn dec_numeric(value: &StagedFinal) -> Option<NumericFinal> {
    match value {
        StagedFinal::Numeric(number) => Some(*number),
        _ => None,
    }
}

fn numeric_slot(value: f64, slot_ty: SlotScalar) -> Slot {
    match slot_ty {
        SlotScalar::F64 => Slot::from_f64(value),
        SlotScalar::F32 => Slot::from_f32(value as f32),
        SlotScalar::U8 => Slot::from_u8(value as u8),
        SlotScalar::U16 => Slot::from_u16(value as u16),
        SlotScalar::U32 => Slot::from_u32(value as u32),
        SlotScalar::U64 => Slot::from_u64(value as u64),
        SlotScalar::I8 => Slot::from_i8(value as i8),
        SlotScalar::I16 => Slot::from_i16(value as i16),
        SlotScalar::I32 => Slot::from_i32(value as i32),
        SlotScalar::I64 => Slot::from_i64(value as i64),
        SlotScalar::Bool => Slot::from_bool(value >= 0.5),
    }
}

fn staged_value<'d>(
    staged: StagedFinal,
    field: &FieldInfo,
    staging_words: &'d [u64],
    staging_bytes: &'d [u8],
) -> Result<DecodedValue<'d>, DecodeError> {
    Ok(match staged {
        StagedFinal::Str { off, len } => {
            let end = off.checked_add(len).ok_or(DecodeError::Malformed)?;
            DecodedValue::Str(staging_bytes.get(off..end).ok_or(DecodeError::Malformed)?)
        }
        StagedFinal::List { off, len } => {
            let end = off.checked_add(len).ok_or(DecodeError::Malformed)?;
            DecodedValue::ListWords(staging_words.get(off..end).ok_or(DecodeError::Malformed)?)
        }
        StagedFinal::Enum(index) => DecodedValue::Scalar(Slot(index)),
        StagedFinal::Bool(flag) => DecodedValue::Scalar(Slot::from_bool(flag)),
        StagedFinal::Numeric(number) => {
            let slot_ty = field.slot_ty.ok_or(DecodeError::Malformed)?;
            DecodedValue::Scalar(numeric_slot(number.value, slot_ty))
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn read_final(
    frame: &[u8],
    bit_pos: &mut usize,
    field: &FieldInfo,
    limit_bits: usize,
    staging_words: &mut [u64],
    staging_bytes: &mut [u8],
    word_cur: &mut usize,
    byte_cur: &mut usize,
) -> Result<StagedFinal, DecodeError> {
    match field.kind {
        FieldKind::Str => {
            let length = read_length(frame, bit_pos, field.max_len.unwrap_or(0), 8, limit_bits)?;
            let off = *byte_cur;
            let end = off.checked_add(length).ok_or(DecodeError::Malformed)?;
            if end > staging_bytes.len() {
                return Err(DecodeError::Malformed);
            }
            for index in 0..length {
                staging_bytes[off + index] =
                    read_bits(frame, *bit_pos, 8).map_err(|_| DecodeError::Malformed)? as u8;
                *bit_pos += 8;
            }
            *byte_cur = end;
            Ok(StagedFinal::Str { off, len: length })
        }
        FieldKind::List => {
            let child = field.element.ok_or(DecodeError::Malformed)?;
            let length = read_length(
                frame,
                bit_pos,
                field.max_len.unwrap_or(0),
                usize::from(child.width),
                limit_bits,
            )?;
            let off = *word_cur;
            let end = off.checked_add(length).ok_or(DecodeError::Malformed)?;
            if end > staging_words.len() {
                return Err(DecodeError::Malformed);
            }
            for index in 0..length {
                let staged = read_scalar_desc(frame, bit_pos, &child, limit_bits)?;
                staging_words[off + index] = staged_slot(staged, &child)?;
            }
            *word_cur = end;
            Ok(StagedFinal::List { off, len: length })
        }
        _ => read_scalar(frame, bit_pos, field, limit_bits),
    }
}

fn read_length(
    frame: &[u8],
    bit_pos: &mut usize,
    max_len: u16,
    bits_per_item: usize,
    limit_bits: usize,
) -> Result<usize, DecodeError> {
    if bit_pos.checked_add(16).is_none_or(|end| end > limit_bits) {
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
    if bit_pos
        .checked_add(needed)
        .is_none_or(|end| end > limit_bits)
    {
        return Err(DecodeError::Malformed);
    }
    Ok(length)
}

fn read_scalar(
    frame: &[u8],
    bit_pos: &mut usize,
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

fn read_scalar_desc(
    frame: &[u8],
    bit_pos: &mut usize,
    field: &crate::encoder::ScalarDesc,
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
    if width > 64
        || bit_pos
            .checked_add(usize::from(width))
            .is_none_or(|end| end > limit_bits)
    {
        return Err(DecodeError::Malformed);
    }
    let raw = read_bits(frame, *bit_pos, width).map_err(|_| DecodeError::Malformed)?;
    *bit_pos += usize::from(width);
    match kind {
        FieldKind::Bool => {
            if raw > 1 {
                return Err(DecodeError::Malformed);
            }
            Ok(StagedFinal::Bool(raw == 1))
        }
        FieldKind::Enum => {
            if raw >= u64::from(enum_variants_count) {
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

    fn decoder(set: &SchemaSet) -> Decoder<'static> {
        Decoder::new(set, cfg()).unwrap()
    }

    fn one_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
        ])
    }

    fn two_f64(name: &str) -> SchemaSet {
        schema(&[
            &format!("name: {name}"),
            "fields:",
            "  - name: x",
            "    type: f64",
            "    predictor: {type: hold_last}",
            "    tolerance: {abs: 0.1}",
            "  - name: y",
            "    type: f64",
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: linear, window: 3}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: linear, window: 3}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: hold_last}",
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
            "    predictor: {type: hold_last}",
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
            "    type: [u16]",
            "    max_len: 4",
            "    predictor: {type: hold_last}",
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
