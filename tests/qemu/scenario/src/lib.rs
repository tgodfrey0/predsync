//! Shared no-alloc determinism scenario for the QEMU Cortex-M4 stage.
//!
//! The same source is built into the host hash test and the bare-metal
//! firmware, so the only variable under test is the target toolchain.

#![no_std]

use predsync_core::{
    Decoder, DecoderConfig, Encoder, EncoderConfig, Presence, Slot, Validity, ValueRef,
    decoder::{
        DecodedBuf, DecodedBufStorage, DecodedField, DecodedValue, DecoderMessageStorage,
        DecoderStorage, FieldState, ParsedBuf,
    },
    encoder::{EncoderStorage, FieldInfo, PlanBuf, PredictorState},
    hash::{FNV1A64_OFFSET, fnv1a64_update},
    managed::ManagedSlice,
    schema::{
        ScalarType, SyncDefaults, ToleranceMode,
        ref_::{
            FieldRef, FieldTypeRef, MessageRef, PredictorKindRef, PredictorRef, RefList, SchemaRef,
        },
    },
    storage::try_required_storage,
};

const FIELD_COUNT: usize = 4;
const PREDICTOR_COUNT: usize = 3;
const OPAQUE_WORDS: usize = 1;
const OPAQUE_BYTES: usize = 16;
const STAGING_WORDS: usize = 8;
const STAGING_BYTES: usize = 32;
const FRAME_CAPACITY: usize = 128;
const TICK_COUNT: usize = 24;

const FIELD_X: FieldRef<'static> = FieldRef {
    name: "x",
    ty: FieldTypeRef::Scalar(ScalarType::F64),
    quantise: Some(0.01),
    range: Some((-100.0, 100.0)),
    predictor: Some(PredictorRef {
        kind: PredictorKindRef::Linear,
        window: Some(4),
        alpha: None,
    }),
    tolerance_abs: Some(0.01),
    tolerance_rel: Some(0.01),
    tolerance_mode: ToleranceMode::All,
    refresh: None,
    reset: None,
    max_len: None,
};

const FIELD_MODE: FieldRef<'static> = FieldRef {
    name: "mode",
    ty: FieldTypeRef::Enum { variant_count: 3 },
    quantise: None,
    range: None,
    predictor: Some(PredictorRef {
        kind: PredictorKindRef::HoldLast,
        window: None,
        alpha: None,
    }),
    tolerance_abs: None,
    tolerance_rel: None,
    tolerance_mode: ToleranceMode::All,
    refresh: None,
    reset: None,
    max_len: None,
};

const FIELD_LABEL: FieldRef<'static> = FieldRef {
    name: "label",
    ty: FieldTypeRef::String,
    quantise: None,
    range: None,
    predictor: Some(PredictorRef {
        kind: PredictorKindRef::HoldLast,
        window: None,
        alpha: None,
    }),
    tolerance_abs: None,
    tolerance_rel: None,
    tolerance_mode: ToleranceMode::All,
    refresh: None,
    reset: None,
    max_len: Some(16),
};

const FIELD_SAMPLES: FieldRef<'static> = FieldRef {
    name: "samples",
    ty: FieldTypeRef::List(ScalarType::U16),
    quantise: None,
    range: None,
    predictor: None,
    tolerance_abs: None,
    tolerance_rel: None,
    tolerance_mode: ToleranceMode::All,
    refresh: None,
    reset: None,
    max_len: Some(4),
};

pub const SCHEMA: SchemaRef<'static> = SchemaRef {
    messages: RefList::Borrowed(&[MessageRef {
        name: "qemu_telemetry",
        id: 230,
        sync: Some(SyncDefaults {
            refresh: Some(8),
            reset: Some(32),
            max_resets_per_frame: Some(4),
        }),
        fields: RefList::Borrowed(&[FIELD_X, FIELD_MODE, FIELD_LABEL, FIELD_SAMPLES]),
    }]),
};

/// Hashes collected from one full scenario run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digests {
    /// FNV-1a64 over every emitted frame, in order.
    pub frames: u64,
    /// FNV-1a64 over the encoder predictor state hashes after the last frame.
    pub encoder_state: u64,
    /// FNV-1a64 over the decoder predictor state hashes after the last frame.
    pub decoder_state: u64,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    x: f64,
    mode: u64,
    label: &'static str,
    samples: &'static [u16],
}

static SAMPLES_A: &[u16] = &[1, 2, 3];
static SAMPLES_B: &[u16] = &[4, 5];
static SAMPLES_C: &[u16] = &[6, 7, 8, 9];
static SAMPLES_D: &[u16] = &[10];

const SAMPLES: [Sample; TICK_COUNT] = [
    Sample {
        x: 0.0,
        mode: 0,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 0.1,
        mode: 1,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 0.2,
        mode: 2,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 0.35,
        mode: 0,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 0.5,
        mode: 1,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 0.75,
        mode: 2,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 1.0,
        mode: 0,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 1.25,
        mode: 1,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 1.5,
        mode: 2,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 1.75,
        mode: 0,
        label: "alpha",
        samples: SAMPLES_D,
    },
    Sample {
        x: 2.0,
        mode: 1,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 2.25,
        mode: 2,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 2.5,
        mode: 0,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 2.75,
        mode: 1,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 3.0,
        mode: 2,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 3.25,
        mode: 0,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 3.5,
        mode: 1,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 3.75,
        mode: 2,
        label: "gamma",
        samples: SAMPLES_C,
    },
    Sample {
        x: 4.0,
        mode: 0,
        label: "alpha",
        samples: SAMPLES_D,
    },
    Sample {
        x: 4.25,
        mode: 1,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 4.5,
        mode: 2,
        label: "alpha",
        samples: SAMPLES_A,
    },
    Sample {
        x: 4.75,
        mode: 0,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 5.0,
        mode: 1,
        label: "beta",
        samples: SAMPLES_B,
    },
    Sample {
        x: 5.25,
        mode: 2,
        label: "beta",
        samples: SAMPLES_B,
    },
];

fn hash_u64(hash: u64, value: u64) -> u64 {
    fnv1a64_update(hash, &value.to_be_bytes())
}

fn hash_validity(hash: u64, validity: Validity) -> u64 {
    let code = match validity {
        Validity::Valid => 0u8,
        Validity::Predicted => 1,
        Validity::Unknown => 2,
        Validity::ReSync => 3,
    };
    fnv1a64_update(hash, &[code])
}

fn hash_decoded(mut hash: u64, decoded: &DecodedBuf<'_>) -> u64 {
    hash = hash_u64(hash, decoded.missed as u64);
    hash = hash_validity(
        hash,
        if decoded.resynced {
            Validity::ReSync
        } else {
            Validity::Valid
        },
    );
    for field in decoded.fields {
        hash = hash_validity(hash, field.validity);
        match field.value {
            DecodedValue::Scalar(slot) => hash = hash_u64(hash, slot.0),
            DecodedValue::Str(bytes) => {
                hash = hash_u64(hash, bytes.len() as u64);
                hash = fnv1a64_update(hash, bytes);
            }
            DecodedValue::ListWords(words) => {
                hash = hash_u64(hash, words.len() as u64);
                for word in words {
                    hash = hash_u64(hash, *word);
                }
            }
        }
    }
    hash
}

/// Run the deterministic scenario through the borrowed-storage engine.
///
/// `on_frame` receives every emitted frame so callers can mirror the host hash
/// or print progress. The returned digests cover frames, decoded views and
/// both predictor state sets.
pub fn run<F: FnMut(&[u8])>(mut on_frame: F) -> Result<Digests, &'static str> {
    check_layout()?;

    let mut encoder_fields = [FieldInfo::default(); FIELD_COUNT];
    let mut encoder_pred_indices = [0usize; FIELD_COUNT];
    let mut encoder_field_to_pred = [None; FIELD_COUNT];
    let mut encoder_predictors: [Option<PredictorState>; PREDICTOR_COUNT] =
        [const { None }; PREDICTOR_COUNT];
    let mut encoder_predictor_fields = [0usize; PREDICTOR_COUNT];
    let mut encoder_since_refresh = [0u64; PREDICTOR_COUNT];
    let mut encoder_since_reset = [0u64; PREDICTOR_COUNT];
    let mut encoder_opaque_words = [0u64; OPAQUE_WORDS];
    let mut encoder_opaque_bytes = [0u8; OPAQUE_BYTES];

    let encoder_storage = EncoderStorage::borrowed(
        &mut encoder_fields,
        &mut encoder_pred_indices,
        &mut encoder_field_to_pred,
        &mut encoder_predictors,
        &mut encoder_predictor_fields,
        &mut encoder_since_refresh,
        &mut encoder_since_reset,
        &mut encoder_opaque_words,
        &mut encoder_opaque_bytes,
    );
    let cfg = EncoderConfig {
        tick_ns: 1_000_000,
        max_resets_per_frame: None,
    };
    #[cfg(feature = "alloc")]
    let mut encoder = Encoder::with_storage(&SCHEMA, 0, cfg, None, encoder_storage)
        .map_err(|_| "encoder construction failed")?;
    #[cfg(not(feature = "alloc"))]
    let mut encoder = Encoder::with_storage(&SCHEMA, 0, cfg, encoder_storage)
        .map_err(|_| "encoder construction failed")?;

    let mut decoder_fields = [FieldInfo::default(); FIELD_COUNT];
    let mut decoder_pred_indices = [0usize; FIELD_COUNT];
    let mut decoder_field_to_pred = [None; FIELD_COUNT];
    let mut decoder_predictors: [Option<PredictorState>; PREDICTOR_COUNT] =
        [const { None }; PREDICTOR_COUNT];
    let mut decoder_states = [FieldState::Unknown; PREDICTOR_COUNT];
    let mut decoder_opaque_words = [0u64; OPAQUE_WORDS];
    let mut decoder_opaque_bytes = [0u8; OPAQUE_BYTES];
    let mut decoder_staging_words = [0u64; STAGING_WORDS];
    let mut decoder_staging_bytes = [0u8; STAGING_BYTES];
    let mut decoder_message = DecoderMessageStorage::borrowed(
        &mut decoder_fields,
        &mut decoder_pred_indices,
        &mut decoder_field_to_pred,
        &mut decoder_predictors,
        &mut decoder_states,
        &mut decoder_opaque_words,
        &mut decoder_opaque_bytes,
        &mut decoder_staging_words,
        &mut decoder_staging_bytes,
    );
    let decoder_storage = DecoderStorage {
        messages: ManagedSlice::borrowed(core::slice::from_mut(&mut decoder_message)),
    };
    #[cfg(feature = "alloc")]
    let mut decoder = Decoder::with_storage(
        &SCHEMA,
        DecoderConfig { resync_n: 3 },
        None,
        decoder_storage,
    )
    .map_err(|_| "decoder construction failed")?;
    #[cfg(not(feature = "alloc"))]
    let mut decoder =
        Decoder::with_storage(&SCHEMA, DecoderConfig { resync_n: 3 }, decoder_storage)
            .map_err(|_| "decoder construction failed")?;

    let mut frames = FNV1A64_OFFSET;
    let mut decoded_hash = FNV1A64_OFFSET;
    let mut frame = [0u8; FRAME_CAPACITY];

    for (tick, sample) in SAMPLES.iter().enumerate() {
        let mut presence = [Presence::Predicted; PREDICTOR_COUNT];
        let mut finals = [None; FIELD_COUNT];
        let mut decoded_fields = [DecodedField {
            validity: Validity::Unknown,
            value: DecodedValue::Scalar(Slot(0)),
        }; FIELD_COUNT];
        let mut list_slots = [Slot(0); 4];
        for (slot, value) in list_slots.iter_mut().zip(sample.samples.iter().copied()) {
            *slot = Slot::from_u16(value);
        }
        let list_len = sample.samples.len();
        let values = [
            ValueRef::Scalar(Slot::from_f64(sample.x)),
            ValueRef::Scalar(Slot::from_u64(sample.mode)),
            ValueRef::Str(sample.label),
            ValueRef::List(&list_slots[..list_len]),
        ];

        let mut plan = PlanBuf {
            presence: &mut presence,
            finals: &mut finals,
            len: 0,
            t: 0,
            generation: 0,
        };
        encoder
            .plan_into(&values, tick as u64 * 1_000_000, &mut plan)
            .map_err(|_| "planning failed")?;
        let info = encoder
            .commit_into(&plan, &mut frame)
            .map_err(|_| "commit failed")?;
        let frame = &frame[..info.len];
        frames = fnv1a64_update(frames, frame);
        on_frame(frame);

        let mut parse_presence = [Presence::Predicted; PREDICTOR_COUNT];
        let mut parse_finals = [None; FIELD_COUNT];
        let mut parsed = ParsedBuf {
            message_index: usize::MAX,
            seq: 0,
            wire_ticks: 0,
            presence: &mut parse_presence,
            finals: &mut parse_finals,
        };
        let mut decoded_buf = DecodedBufStorage {
            fields: &mut decoded_fields,
        };
        {
            let decoded = decoder
                .decode_into(frame, &mut parsed, &mut decoded_buf)
                .map_err(|_| "decode failed")?;
            decoded_hash = hash_decoded(decoded_hash, &decoded);
        }
    }

    let mut encoder_state = FNV1A64_OFFSET;
    for value in encoder.state_hashes() {
        encoder_state = hash_u64(encoder_state, value);
    }
    let mut decoder_state = FNV1A64_OFFSET;
    for value in decoder.state_hashes(0) {
        decoder_state = hash_u64(decoder_state, value);
    }

    Ok(Digests {
        frames: hash_u64(frames, decoded_hash),
        encoder_state,
        decoder_state,
    })
}

fn check_layout() -> Result<(), &'static str> {
    let layout = try_required_storage(&SCHEMA, 0).map_err(|_| "storage layout failed")?;
    if layout.field_count != FIELD_COUNT
        || layout.predictor_count != PREDICTOR_COUNT
        || layout.opaque_words_per_state > OPAQUE_WORDS
        || layout.opaque_bytes_per_state > OPAQUE_BYTES
        || layout.staging_words > STAGING_WORDS
        || layout.staging_bytes > STAGING_BYTES
    {
        return Err("fixed storage constants do not match the schema layout");
    }
    Ok(())
}
