//! M13c proof tests for the single borrowed-storage engine.
//!
//! The allocator-backed constructors are thin wrappers around `with_storage`.
//! These tests enter through `with_storage`, `plan_into`/`commit_into` and
//! `decode_into` so the fixed-storage engine is exercised directly.

#![cfg(feature = "alloc")]

use std::alloc::{GlobalAlloc, Layout as AllocLayout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use predsync_compiler::parse_schema;
use predsync_core::managed::ManagedSlice;
use predsync_core::storage::try_required_storage;
use predsync_core::{
    Decoder, DecoderConfig, Encoder, EncoderConfig, Presence, Slot, Validity, Value, ValueRef,
    decoder::{
        DecodedBufStorage, DecodedField, DecodedValue, DecoderMessageStorage, DecoderStorage,
        FieldState, ParsedBuf, StagedFinal,
    },
    encoder::{EncoderStorage, FieldInfo, FinalValue, PlanBuf},
};
use predsync_schema::SchemaSet;

struct CountingAllocator;

thread_local! {
    // Count allocations on the calling thread only. Other test threads and the
    // harness can allocate while a test is running, so a process-wide counter
    // makes the steady-state assertion flaky under parallel execution.
    static THREAD_ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn thread_allocations() -> usize {
    THREAD_ALLOCATIONS.with(Cell::get)
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: AllocLayout) -> *mut u8 {
        let _ = THREAD_ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocLayout) {
        DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: AllocLayout, new_size: usize) -> *mut u8 {
        let _ = THREAD_ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const SCHEMA: &str = r#"
name: bounded
enums:
  - name: E
    variants: [A, B, C]
fields:
  - name: x
    type: f64
    predictor: {type: hold_last}
    tolerance: {abs: 0.1}
    refresh: 4
    reset: 8
  - name: flag
    type: bool
    predictor: {type: hold_last}
  - name: mode
    type: E
    predictor: {type: hold_last}
  - name: label
    type: string
    max_len: 16
    predictor: {type: hold_last}
  - name: samples
    type: [u8]
    max_len: 4
    predictor: {type: hold_last}
  - name: raw
    type: u32
"#;

fn schema_set() -> SchemaSet {
    parse_schema(SCHEMA).unwrap().set
}

fn encoder_config() -> EncoderConfig {
    EncoderConfig {
        tick_ns: 1_000_000,
        max_resets_per_frame: None,
    }
}

fn decoder_config() -> DecoderConfig {
    DecoderConfig { resync_n: 1 }
}

fn fixed_encoder(set: &SchemaSet) -> Encoder<'static> {
    let schema = set.as_schema_ref();
    let layout = try_required_storage(&schema, 0).unwrap();
    let storage = EncoderStorage {
        fields: ManagedSlice::owned(vec![FieldInfo::default(); layout.field_count]),
        pred_indices: ManagedSlice::owned(vec![0usize; layout.field_count]),
        field_to_pred: ManagedSlice::owned(vec![None; layout.field_count]),
        predictors: ManagedSlice::owned((0..layout.predictor_count).map(|_| None).collect()),
        predictor_fields: ManagedSlice::owned(vec![0usize; layout.predictor_count]),
        since_refresh: ManagedSlice::owned(vec![0u64; layout.predictor_count]),
        since_reset: ManagedSlice::owned(vec![0u64; layout.predictor_count]),
        opaque_words: ManagedSlice::owned(vec![0u64; layout.opaque_words_per_state]),
        opaque_bytes: ManagedSlice::owned(vec![0u8; layout.opaque_bytes_per_state]),
    };
    Encoder::with_storage(&schema, 0, encoder_config(), None, storage).unwrap()
}

fn fixed_decoder(set: &SchemaSet) -> Decoder<'static> {
    let schema = set.as_schema_ref();
    let layout = try_required_storage(&schema, 0).unwrap();
    let message = DecoderMessageStorage {
        fields: ManagedSlice::owned(vec![FieldInfo::default(); layout.field_count]),
        pred_indices: ManagedSlice::owned(vec![0usize; layout.field_count]),
        field_to_pred: ManagedSlice::owned(vec![None; layout.field_count]),
        predictors: ManagedSlice::owned((0..layout.predictor_count).map(|_| None).collect()),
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
        message_id: schema.messages.as_slice()[0].id,
    };
    let storage = DecoderStorage {
        messages: ManagedSlice::owned(vec![message]),
    };
    Decoder::with_storage(&schema, decoder_config(), None, storage).unwrap()
}

fn values(tick: usize) -> Vec<Value> {
    let label = if tick.is_multiple_of(3) {
        "alpha"
    } else {
        "beta"
    };
    vec![
        Value::Scalar(Slot::from_f64(1.0 + tick as f64 * 0.05)),
        Value::Scalar(Slot::from_bool(tick.is_multiple_of(2))),
        Value::Scalar(Slot::from_u64((tick % 3) as u64)),
        Value::Str(label.into()),
        Value::List(vec![
            Slot::from_u8(tick as u8),
            Slot::from_u8((tick + 1) as u8),
        ]),
        Value::Scalar(Slot::from_u32(0xA5A5_A5A5)),
    ]
}

#[test]
fn alloc_and_bounded_frames_are_byte_identical() {
    let _guard = TEST_LOCK.lock().unwrap();
    let set = schema_set();
    let mut alloc_encoder = Encoder::new(&set, 0, encoder_config()).unwrap();
    let mut bounded_encoder = fixed_encoder(&set);
    let mut alloc_decoder = Decoder::new(&set, decoder_config()).unwrap();
    let mut bounded_decoder = fixed_decoder(&set);

    let field_count = set.messages[0].fields.len();
    let pred_count = try_required_storage(&set.as_schema_ref(), 0)
        .unwrap()
        .predictor_count;
    let mut bounded_frame = vec![0u8; 512];

    for tick in 0..24usize {
        let owned = values(tick);
        let refs: Vec<ValueRef<'_>> = owned.iter().map(Value::as_ref).collect();
        let now_ns = tick as u64 * 1_000_000;

        let alloc_plan = alloc_encoder.plan_ref(&refs, now_ns).unwrap();
        let mut alloc_frame = vec![0u8; 512];
        let alloc_info = alloc_encoder.commit(alloc_plan, &mut alloc_frame).unwrap();

        let mut bounded_presence = vec![Presence::Predicted; pred_count];
        let mut bounded_finals: Vec<Option<FinalValue<'_>>> = vec![None; field_count];
        let mut plan = PlanBuf {
            presence: &mut bounded_presence,
            finals: &mut bounded_finals,
            len: 0,
            t: 0,
            generation: 0,
        };
        bounded_encoder.plan_into(&refs, now_ns, &mut plan).unwrap();
        let bounded_info = bounded_encoder
            .commit_into(&plan, &mut bounded_frame)
            .unwrap();

        assert_eq!(alloc_info.len, bounded_info.len, "tick {tick}");
        assert_eq!(
            &alloc_frame[..alloc_info.len],
            &bounded_frame[..bounded_info.len],
            "tick {tick}"
        );
        assert_eq!(alloc_info.n_predicted, bounded_info.n_predicted);
        assert_eq!(alloc_info.n_included, bounded_info.n_included);
        assert_eq!(alloc_info.n_refresh, bounded_info.n_refresh);
        assert_eq!(alloc_info.n_reset, bounded_info.n_reset);
        assert_eq!(
            alloc_info.bound_applies_bits,
            bounded_info.bound_applies_bits
        );

        let alloc_decoded = alloc_decoder.feed(&alloc_frame[..alloc_info.len]).unwrap();

        let mut presence = vec![Presence::Predicted; pred_count];
        let mut finals: Vec<Option<StagedFinal>> = vec![None; field_count];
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
            field_count
        ];
        let mut out_storage = DecodedBufStorage {
            fields: &mut outputs,
        };
        let bounded_decoded = bounded_decoder
            .decode_into(
                &bounded_frame[..bounded_info.len],
                &mut parsed,
                &mut out_storage,
            )
            .unwrap();

        assert_eq!(bounded_decoded.message_index, alloc_decoded.message_index);
        assert_eq!(bounded_decoded.missed, alloc_decoded.missed);
        assert_eq!(bounded_decoded.resynced, alloc_decoded.resynced);
        assert_eq!(bounded_decoded.fields.len(), alloc_decoded.fields.len());
        for (field_index, (bounded, alloc)) in bounded_decoded
            .fields
            .iter()
            .zip(alloc_decoded.fields.iter())
            .enumerate()
        {
            assert_eq!(bounded.validity, alloc.validity, "field {field_index}");
            let owned_value = match bounded.value {
                DecodedValue::Scalar(slot) => Value::Scalar(slot),
                DecodedValue::Str(bytes) => Value::Str(String::from_utf8(bytes.to_vec()).unwrap()),
                DecodedValue::ListWords(words) => {
                    Value::List(words.iter().copied().map(Slot).collect())
                }
            };
            assert_eq!(owned_value, alloc.value, "field {field_index}");
        }

        let alloc_hashes: Vec<_> = alloc_encoder.state_hashes().collect();
        let bounded_hashes: Vec<_> = bounded_encoder.state_hashes().collect();
        assert_eq!(alloc_hashes, bounded_hashes, "tick {tick}");
        let alloc_decoder_hashes: Vec<_> = alloc_decoder.state_hashes(0).collect();
        let bounded_decoder_hashes: Vec<_> = bounded_decoder.state_hashes(0).collect();
        assert_eq!(alloc_decoder_hashes, bounded_decoder_hashes, "tick {tick}");
    }
}

#[test]
fn bounded_engine_steady_state_does_not_allocate() {
    let _guard = TEST_LOCK.lock().unwrap();
    let set = schema_set();
    let mut encoder = fixed_encoder(&set);
    let mut decoder = fixed_decoder(&set);

    let field_count = set.messages[0].fields.len();
    let pred_count = try_required_storage(&set.as_schema_ref(), 0)
        .unwrap()
        .predictor_count;
    let mut frame = vec![0u8; 512];
    let mut delivered = vec![0u8; 512];

    let sample = values(0);
    let refs: Vec<ValueRef<'_>> = sample.iter().map(Value::as_ref).collect();

    // Warm every lazy path before measuring the steady state. Scratch buffers
    // are rebuilt outside each measured section; only engine calls are counted.
    for tick in 0..4u64 {
        let mut presence = vec![Presence::Predicted; pred_count];
        let mut finals: Vec<Option<FinalValue<'_>>> = vec![None; field_count];
        let mut parse_presence = vec![Presence::Predicted; pred_count];
        let mut parse_finals: Vec<Option<StagedFinal>> = vec![None; field_count];
        let mut outputs = vec![
            DecodedField {
                validity: Validity::Unknown,
                value: DecodedValue::Scalar(Slot(0)),
            };
            field_count
        ];

        let mut plan = PlanBuf {
            presence: &mut presence,
            finals: &mut finals,
            len: 0,
            t: 0,
            generation: 0,
        };
        encoder
            .plan_into(&refs, tick * 1_000_000, &mut plan)
            .unwrap();
        let info = encoder.commit_into(&plan, &mut frame).unwrap();
        delivered[..info.len].copy_from_slice(&frame[..info.len]);

        let mut parsed = ParsedBuf {
            message_index: 0,
            seq: 0,
            wire_ticks: 0,
            presence: &mut parse_presence,
            finals: &mut parse_finals,
        };
        let mut out_storage = DecodedBufStorage {
            fields: &mut outputs,
        };
        decoder
            .decode_into(&delivered[..info.len], &mut parsed, &mut out_storage)
            .unwrap();
    }

    let mut steady_allocations = 0usize;
    for tick in 4..68u64 {
        let mut presence = vec![Presence::Predicted; pred_count];
        let mut finals: Vec<Option<FinalValue<'_>>> = vec![None; field_count];
        let mut parse_presence = vec![Presence::Predicted; pred_count];
        let mut parse_finals: Vec<Option<StagedFinal>> = vec![None; field_count];
        let mut outputs = vec![
            DecodedField {
                validity: Validity::Unknown,
                value: DecodedValue::Scalar(Slot(0)),
            };
            field_count
        ];

        let before = thread_allocations();
        let mut plan = PlanBuf {
            presence: &mut presence,
            finals: &mut finals,
            len: 0,
            t: 0,
            generation: 0,
        };
        encoder
            .plan_into(&refs, tick * 1_000_000, &mut plan)
            .unwrap();
        let info = encoder.commit_into(&plan, &mut frame).unwrap();
        assert!(info.len <= delivered.len());
        delivered[..info.len].copy_from_slice(&frame[..info.len]);

        let mut parsed = ParsedBuf {
            message_index: 0,
            seq: 0,
            wire_ticks: 0,
            presence: &mut parse_presence,
            finals: &mut parse_finals,
        };
        let mut out_storage = DecodedBufStorage {
            fields: &mut outputs,
        };
        match decoder.decode_into(&delivered[..info.len], &mut parsed, &mut out_storage) {
            Ok(_) => {}
            Err(error) => panic!("unexpected steady-state decode error: {error:?}"),
        }
        steady_allocations += thread_allocations() - before;
    }
    assert_eq!(steady_allocations, 0, "steady-state engine allocated");
}
