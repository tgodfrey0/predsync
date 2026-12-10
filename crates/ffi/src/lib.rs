//! C ABI for the predsync engine.
//!
//! All entry points use opaque handles, caller-provided buffers and explicit
//! lengths. No function allocates a string or list on the caller's behalf, and
//! every entry point converts a panic into a status code.

use std::{
    ffi::{CStr, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice, str,
};

use predsync_core::{Decoder, DecoderConfig, Encoder, EncoderConfig, Slot, Validity, Value};
use predsync_schema::SchemaSet;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

/// Status returned by every C entry point.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredsyncStatus {
    /// The operation succeeded.
    Ok = 0,
    /// A required pointer was null.
    NullPointer = 1,
    /// The supplied schema text was not valid.
    InvalidSchema = 2,
    /// A handle was not usable.
    InvalidHandle = 3,
    /// A caller-provided buffer was too small.
    BufferTooSmall = 4,
    /// A value did not match its schema type.
    InvalidValue = 5,
    /// Encoding failed; see the error code output.
    EncodeError = 6,
    /// Decoding failed; see the error code output.
    DecodeError = 7,
    /// A panic was caught at the C boundary.
    Panic = 8,
}

/// Which representation a `PredsyncValue` carries.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredsyncValueKind {
    /// An eight-byte scalar in `scalar`.
    Scalar = 0,
    /// UTF-8 bytes at `ptr` with length `len`.
    Str = 1,
    /// Slot bits at `ptr` with element count `len`.
    List = 2,
}

/// The schema scalar carried by a `PredsyncValue`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredsyncScalarKind {
    /// No scalar type (used when the value is not scalar).
    None = 0,
    /// Boolean.
    Bool = 1,
    /// Unsigned 8-bit integer.
    U8 = 2,
    /// Unsigned 16-bit integer.
    U16 = 3,
    /// Unsigned 32-bit integer.
    U32 = 4,
    /// Unsigned 64-bit integer.
    U64 = 5,
    /// Signed 8-bit integer.
    I8 = 6,
    /// Signed 16-bit integer.
    I16 = 7,
    /// Signed 32-bit integer.
    I32 = 8,
    /// Signed 64-bit integer.
    I64 = 9,
    /// 32-bit float.
    F32 = 10,
    /// 64-bit float.
    F64 = 11,
    /// A schema enum variant index.
    Enum = 12,
}

/// The trust state of a decoded field.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredsyncValidity {
    /// Received or checked this frame.
    Valid = 0,
    /// Supplied by the receiver's predictor.
    Predicted = 1,
    /// No trustworthy value is available.
    Unknown = 2,
    /// A refresh disagreed with the receiver's prediction.
    ReSync = 3,
}

/// The named decoder failure behind `PredsyncStatus::DecodeError`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PredsyncDecodeErrorKind {
    /// No error.
    None = 0,
    /// Frame too short.
    TooShort = 1,
    /// CRC mismatch.
    CrcMismatch = 2,
    /// Unknown message ID.
    UnknownMessage = 3,
    /// Structurally invalid field.
    Malformed = 4,
    /// Late frame.
    StaleFrame = 5,
}

/// One value crossing the C boundary.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PredsyncValue {
    /// Which representation is present.
    pub kind: PredsyncValueKind,
    /// The scalar or list-element type.
    pub element: PredsyncScalarKind,
    /// Slot bits for a scalar value.
    pub scalar: u64,
    /// Borrowed bytes for strings, or slot bits for lists.
    pub ptr: *const c_void,
    /// Byte count for strings, element count for lists.
    pub len: usize,
    /// Caller-provided capacity in bytes.
    pub cap: usize,
}

/// Counts from one successful encode.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PredsyncEncodeInfo {
    /// Number of bytes written.
    pub len: usize,
    /// Fields sent as resets.
    pub n_reset: u8,
    /// Fields sent verbatim.
    pub n_included: u8,
    /// Fields omitted because the receiver can predict them.
    pub n_predicted: u8,
    /// Fields sent as refreshes.
    pub n_refresh: u8,
}

/// Opaque handle to a validated schema set.
pub struct PredsyncSet {
    set: SchemaSet,
}

/// Opaque handle to an explicit runtime predictor registry.
pub struct PredsyncRegistry {
    registry: predsync_core::PredictorRegistry,
}

/// Opaque handle to one message encoder.
pub struct PredsyncEncoder {
    encoder: Encoder<'static>,
}

/// Opaque handle to one incoming stream decoder.
pub struct PredsyncDecoder {
    decoder: Decoder<'static>,
}

/// Opaque handle to one fully decoded frame.
pub struct PredsyncDecoded {
    decoded: predsync_core::Decoded,
}

/// Return an error status from a fallible helper inside a generated glue function.
#[macro_export]
macro_rules! ffi_try {
    ($expression:expr) => {
        match $expression {
            Ok(value) => value,
            Err(status) => return status,
        }
    };
}

fn guard<F: FnOnce() -> PredsyncStatus>(call: F) -> PredsyncStatus {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(status) => status,
        Err(_) => PredsyncStatus::Panic,
    }
}

/// Build a scalar value from slot bits.
pub fn value_scalar(bits: u64, element: PredsyncScalarKind) -> PredsyncValue {
    PredsyncValue {
        kind: PredsyncValueKind::Scalar,
        element,
        scalar: bits,
        ptr: ptr::null(),
        len: 0,
        cap: 0,
    }
}

/// C callback signature for a runtime custom predictor model.
///
/// `reset`, `update`, `predict` and `state_hash` must all be non-null. `ctx` is
/// passed through unchanged on every call. The callback is outside predsync's
/// cross-platform bit-exactness guarantees.
pub type PredsyncModelReset = unsafe extern "C" fn(ctx: *mut c_void);
pub type PredsyncModelUpdate = unsafe extern "C" fn(ctx: *mut c_void, t: u64, x: f64) -> i32;
pub type PredsyncModelPredict =
    unsafe extern "C" fn(ctx: *mut c_void, t: u64, out: *mut f64) -> i32;
pub type PredsyncModelStateHash = unsafe extern "C" fn(ctx: *mut c_void) -> u64;

struct CCallbackPredictor {
    ctx: usize,
    reset: PredsyncModelReset,
    update: PredsyncModelUpdate,
    predict: PredsyncModelPredict,
    state_hash: PredsyncModelStateHash,
}
unsafe impl Send for CCallbackPredictor {}
unsafe impl Sync for CCallbackPredictor {}
impl std::fmt::Debug for CCallbackPredictor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CCallbackPredictor")
    }
}
impl predsync_core::predictor::Predictor for CCallbackPredictor {
    fn reset(&mut self) {
        unsafe { (self.reset)(self.ctx as *mut c_void) }
    }
    fn update(&mut self, t: u64, x: f64) -> Result<(), predsync_core::predictor::PredictorError> {
        let rc = unsafe { (self.update)(self.ctx as *mut c_void, t, x) };
        if rc == 0 {
            Ok(())
        } else {
            Err(predsync_core::predictor::PredictorError::NonMonotonic)
        }
    }
    fn predict(&self, t: u64) -> Option<f64> {
        let mut out = 0.0f64;
        let ok = unsafe { (self.predict)(self.ctx as *mut c_void, t, &mut out as *mut f64) };
        if ok != 0 { Some(out) } else { None }
    }
    fn state_hash(&self) -> u64 {
        unsafe { (self.state_hash)(self.ctx as *mut c_void) }
    }
}

/// Create an empty explicit predictor registry.
#[unsafe(no_mangle)]
pub extern "C" fn predsync_registry_new() -> *mut PredsyncRegistry {
    match catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(PredsyncRegistry {
            registry: predsync_core::PredictorRegistry::new(),
        }))
    })) {
        Ok(p) => p,
        Err(_) => ptr::null_mut(),
    }
}

/// Free a predictor registry.
///
/// # Safety
/// `registry` must be null or a live handle returned by `predsync_registry_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_registry_free(registry: *mut PredsyncRegistry) {
    let _ = guard(|| {
        if !registry.is_null() {
            unsafe {
                drop(Box::from_raw(registry));
            }
        }
        PredsyncStatus::Ok
    });
}

/// Register a C callback custom predictor model in an explicit registry.
///
/// # Safety
/// `registry` must be live, `name` must be a valid C string, and callbacks must remain valid for registry use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_registry_register_model(
    registry: *mut PredsyncRegistry,
    name: *const c_char,
    ctx: *mut c_void,
    reset: PredsyncModelReset,
    update: PredsyncModelUpdate,
    predict: PredsyncModelPredict,
    state_hash: PredsyncModelStateHash,
) -> PredsyncStatus {
    guard(|| {
        let Some(registry) = (unsafe { registry.as_mut() }) else {
            return PredsyncStatus::NullPointer;
        };
        if name.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let name = unsafe { CStr::from_ptr(name) }
            .to_str()
            .map_err(|_| ())
            .ok();
        let Some(name) = name else {
            return PredsyncStatus::InvalidValue;
        };
        let ctx = ctx as usize;
        registry
            .registry
            .register_model(name, move |_spec, _field| {
                Box::new(CCallbackPredictor {
                    ctx,
                    reset,
                    update,
                    predict,
                    state_hash,
                })
            });
        PredsyncStatus::Ok
    })
}

/// Construct an encoder using an explicit runtime registry.
///
/// # Safety
/// Handles must be live and `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encoder_new_with_registry(
    set: *const PredsyncSet,
    registry: *const PredsyncRegistry,
    message_index: usize,
    tick_ns: u64,
    max_resets_per_frame: u8,
    has_max_resets_per_frame: bool,
    out: *mut *mut PredsyncEncoder,
) -> PredsyncStatus {
    guard(|| {
        let Some(set) = (unsafe { set.as_ref() }) else {
            return PredsyncStatus::NullPointer;
        };
        let Some(registry) = (unsafe { registry.as_ref() }) else {
            return PredsyncStatus::NullPointer;
        };
        let Some(out) = (unsafe { out.as_mut() }) else {
            return PredsyncStatus::NullPointer;
        };
        let cfg = EncoderConfig {
            tick_ns,
            max_resets_per_frame: if has_max_resets_per_frame {
                Some(max_resets_per_frame)
            } else {
                None
            },
        };
        let encoder = match Encoder::with_registry(&set.set, message_index, cfg, &registry.registry)
        {
            Ok(v) => v,
            Err(_) => return PredsyncStatus::InvalidSchema,
        };
        *out = Box::into_raw(Box::new(PredsyncEncoder { encoder }));
        PredsyncStatus::Ok
    })
}

/// Construct a decoder using an explicit runtime registry.
///
/// # Safety
/// Handles must be live and `out` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoder_new_with_registry(
    set: *const PredsyncSet,
    registry: *const PredsyncRegistry,
    resync_n: u8,
    out: *mut *mut PredsyncDecoder,
) -> PredsyncStatus {
    guard(|| {
        let Some(set) = (unsafe { set.as_ref() }) else {
            return PredsyncStatus::NullPointer;
        };
        let Some(registry) = (unsafe { registry.as_ref() }) else {
            return PredsyncStatus::NullPointer;
        };
        let Some(out) = (unsafe { out.as_mut() }) else {
            return PredsyncStatus::NullPointer;
        };
        let decoder = match Decoder::with_registry(
            &set.set,
            DecoderConfig { resync_n },
            &registry.registry,
        ) {
            Ok(v) => v,
            Err(_) => return PredsyncStatus::InvalidSchema,
        };
        *out = Box::into_raw(Box::new(PredsyncDecoder { decoder }));
        PredsyncStatus::Ok
    })
}

/// Build a borrowed string value.
pub fn value_str(text: *const c_char, len: usize) -> PredsyncValue {
    PredsyncValue {
        kind: PredsyncValueKind::Str,
        element: PredsyncScalarKind::None,
        scalar: 0,
        ptr: text.cast(),
        len,
        cap: len + 1,
    }
}

/// Write list slot bits into a caller-provided scratch buffer and describe them
/// with `out`. The library never allocates a buffer for generated wrappers.
///
/// # Safety
/// `scratch` must be writable for `scratch_cap` `u64` elements.
pub unsafe fn value_list_into(
    out: &mut PredsyncValue,
    items: &[u64],
    scratch: *mut u64,
    scratch_cap: usize,
    element: PredsyncScalarKind,
) -> Result<(), PredsyncStatus> {
    if scratch.is_null() {
        return Err(PredsyncStatus::NullPointer);
    }
    if scratch_cap < items.len() {
        return Err(PredsyncStatus::BufferTooSmall);
    }
    unsafe { ptr::copy_nonoverlapping(items.as_ptr(), scratch, items.len()) };
    *out = PredsyncValue {
        kind: PredsyncValueKind::List,
        element,
        scalar: 0,
        ptr: scratch.cast(),
        len: items.len(),
        cap: scratch_cap * size_of::<u64>(),
    };
    Ok(())
}

/// Borrow the slot bits of a scalar value.
pub fn read_bits(value: &PredsyncValue) -> Result<u64, PredsyncStatus> {
    if value.kind != PredsyncValueKind::Scalar {
        return Err(PredsyncStatus::InvalidValue);
    }
    Ok(value.scalar)
}

/// Borrow the UTF-8 bytes of a string value.
pub fn read_str(value: &PredsyncValue) -> Result<&[u8], PredsyncStatus> {
    if value.kind != PredsyncValueKind::Str {
        return Err(PredsyncStatus::InvalidValue);
    }
    if value.ptr.is_null() {
        return Err(PredsyncStatus::NullPointer);
    }
    Ok(unsafe { slice::from_raw_parts(value.ptr.cast::<u8>(), value.len) })
}

/// Borrow the slot bits of a list value.
pub fn read_list(value: &PredsyncValue) -> Result<&[u64], PredsyncStatus> {
    if value.kind != PredsyncValueKind::List {
        return Err(PredsyncStatus::InvalidValue);
    }
    if value.ptr.is_null() {
        return Err(PredsyncStatus::NullPointer);
    }
    Ok(unsafe { slice::from_raw_parts(value.ptr.cast::<u64>(), value.len) })
}

fn value_from_ffi(value: &PredsyncValue) -> Result<Value, PredsyncStatus> {
    match value.kind {
        PredsyncValueKind::Scalar => Ok(Value::Scalar(Slot(value.scalar))),
        PredsyncValueKind::Str => {
            let bytes = read_str(value)?;
            let text = str::from_utf8(bytes).map_err(|_| PredsyncStatus::InvalidValue)?;
            Ok(Value::Str(text.into()))
        }
        PredsyncValueKind::List => {
            let items = read_list(value)?;
            Ok(Value::List(items.iter().copied().map(Slot).collect()))
        }
    }
}

fn write_decoded_value(value: &Value, out: &mut PredsyncValue) -> Result<(), PredsyncStatus> {
    match value {
        Value::Scalar(slot) => {
            *out = value_scalar(slot.0, PredsyncScalarKind::None);
            Ok(())
        }
        Value::Str(text) => {
            let bytes = text.as_bytes();
            if out.ptr.is_null() || out.cap < bytes.len() + 1 {
                return Err(PredsyncStatus::BufferTooSmall);
            }
            let destination = out.ptr.cast_mut().cast::<u8>();
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), destination, bytes.len());
                destination.add(bytes.len()).write(0);
            }
            *out = PredsyncValue {
                kind: PredsyncValueKind::Str,
                element: PredsyncScalarKind::None,
                scalar: 0,
                ptr: out.ptr,
                len: bytes.len(),
                cap: out.cap,
            };
            Ok(())
        }
        Value::List(items) => {
            let required = items.len() * size_of::<u64>();
            if out.ptr.is_null() || out.cap < required {
                return Err(PredsyncStatus::BufferTooSmall);
            }
            let bits = items.iter().map(|slot| slot.0).collect::<Vec<_>>();
            unsafe {
                ptr::copy_nonoverlapping(
                    bits.as_ptr(),
                    out.ptr.cast_mut().cast::<u64>(),
                    items.len(),
                );
            }
            *out = PredsyncValue {
                kind: PredsyncValueKind::List,
                element: PredsyncScalarKind::None,
                scalar: 0,
                ptr: out.ptr,
                len: items.len(),
                cap: out.cap,
            };
            Ok(())
        }
    }
}

fn validity_code(validity: Validity) -> PredsyncValidity {
    match validity {
        Validity::Valid => PredsyncValidity::Valid,
        Validity::Predicted => PredsyncValidity::Predicted,
        Validity::Unknown => PredsyncValidity::Unknown,
        Validity::ReSync => PredsyncValidity::ReSync,
    }
}

fn decode_error_code(error: &predsync_core::DecodeError) -> u32 {
    match error {
        predsync_core::DecodeError::TooShort => 1,
        predsync_core::DecodeError::CrcMismatch => 2,
        predsync_core::DecodeError::UnknownMessage => 3,
        predsync_core::DecodeError::Malformed => 4,
        predsync_core::DecodeError::StaleFrame => 5,
    }
}

fn encode_error_code(error: &predsync_core::EncodeError) -> u32 {
    match error {
        predsync_core::EncodeError::TooLarge => 1,
        predsync_core::EncodeError::StalePlan => 2,
        predsync_core::EncodeError::TimeNotAdvancing => 3,
        predsync_core::EncodeError::WrongValueCount => 4,
        predsync_core::EncodeError::NonFinite(_) => 5,
        predsync_core::EncodeError::TooLong(_) => 6,
        predsync_core::EncodeError::InvalidValue(_) => 7,
    }
}

/// Parse a schema set from UTF-8 YAML and return an owned opaque handle.
///
/// # Safety
/// `yaml` must point to `len` readable bytes and `out` to a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_set_from_yaml(
    yaml: *const c_char,
    len: usize,
    out: *mut *mut PredsyncSet,
) -> PredsyncStatus {
    guard(|| {
        if yaml.is_null() || out.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let bytes = unsafe { slice::from_raw_parts(yaml.cast::<u8>(), len) };
        let text = ffi_try!(str::from_utf8(bytes).map_err(|_| PredsyncStatus::InvalidSchema));
        let set = ffi_try!(
            predsync_compiler::parse_schema(text).map_err(|_| PredsyncStatus::InvalidSchema)
        )
        .set;
        unsafe { *out = Box::into_raw(Box::new(PredsyncSet { set })) };
        PredsyncStatus::Ok
    })
}

/// Free a schema-set handle.
///
/// # Safety
/// `set` must be a live handle returned by `predsync_set_from_yaml`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_set_free(set: *mut PredsyncSet) -> PredsyncStatus {
    guard(|| {
        if set.is_null() {
            return PredsyncStatus::NullPointer;
        }
        drop(unsafe { Box::from_raw(set) });
        PredsyncStatus::Ok
    })
}

/// Construct an encoder for one message in a schema set.
///
/// # Safety
/// `set` must be a live handle and `out` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encoder_new(
    set: *const PredsyncSet,
    message_index: usize,
    tick_ns: u64,
    max_resets: u16,
    out: *mut *mut PredsyncEncoder,
) -> PredsyncStatus {
    guard(|| {
        if set.is_null() || out.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let set = unsafe { &*set };
        let config = EncoderConfig {
            tick_ns,
            max_resets_per_frame: (max_resets != 0xffff).then_some(max_resets as u8),
        };
        match Encoder::new(&set.set, message_index, config) {
            Ok(encoder) => {
                unsafe { *out = Box::into_raw(Box::new(PredsyncEncoder { encoder })) };
                PredsyncStatus::Ok
            }
            Err(_) => PredsyncStatus::InvalidValue,
        }
    })
}

/// Free an encoder handle.
///
/// # Safety
/// `encoder` must be a live handle returned by `predsync_encoder_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encoder_free(encoder: *mut PredsyncEncoder) -> PredsyncStatus {
    guard(|| {
        if encoder.is_null() {
            return PredsyncStatus::NullPointer;
        }
        drop(unsafe { Box::from_raw(encoder) });
        PredsyncStatus::Ok
    })
}

/// Encode one frame into a caller-provided buffer.
///
/// # Safety
/// All pointers must be valid for the declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encode(
    encoder: *mut PredsyncEncoder,
    values: *const PredsyncValue,
    value_count: usize,
    now_ns: u64,
    out: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
    info: *mut PredsyncEncodeInfo,
    error: *mut u32,
) -> PredsyncStatus {
    guard(|| {
        if encoder.is_null()
            || (value_count > 0 && values.is_null())
            || out.is_null()
            || out_len.is_null()
        {
            return PredsyncStatus::NullPointer;
        }
        let encoder = unsafe { &mut *encoder };
        let inputs = if value_count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(values, value_count) }
        };
        let mut decoded_values = Vec::with_capacity(value_count);
        for input in inputs {
            decoded_values.push(ffi_try!(value_from_ffi(input)));
        }
        let buffer = unsafe { slice::from_raw_parts_mut(out, out_cap) };
        match encoder.encoder.encode(&decoded_values, now_ns, buffer) {
            Ok(result) => {
                unsafe {
                    *out_len = result.len;
                    if !info.is_null() {
                        *info = PredsyncEncodeInfo {
                            len: result.len,
                            n_reset: result.n_reset,
                            n_included: result.n_included,
                            n_predicted: result.n_predicted,
                            n_refresh: result.n_refresh,
                        };
                    }
                    if !error.is_null() {
                        *error = 0;
                    }
                }
                PredsyncStatus::Ok
            }
            Err(failure) => {
                if !error.is_null() {
                    unsafe { *error = encode_error_code(&failure) };
                }
                PredsyncStatus::EncodeError
            }
        }
    })
}

/// Encode one frame at a tick index (uses the encoder tick_ns).
///
/// # Safety
/// All pointers must be valid for the declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encode_tick(
    encoder: *mut PredsyncEncoder,
    values: *const PredsyncValue,
    value_count: usize,
    tick: u64,
    out: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
    info: *mut PredsyncEncodeInfo,
    error: *mut u32,
) -> PredsyncStatus {
    guard(|| {
        if encoder.is_null()
            || (value_count > 0 && values.is_null())
            || out.is_null()
            || out_len.is_null()
        {
            return PredsyncStatus::NullPointer;
        }
        let encoder = unsafe { &mut *encoder };
        let inputs = if value_count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(values, value_count) }
        };
        let mut decoded_values = Vec::with_capacity(value_count);
        for input in inputs {
            decoded_values.push(ffi_try!(value_from_ffi(input)));
        }
        let buffer = unsafe { slice::from_raw_parts_mut(out, out_cap) };
        match encoder.encoder.encode_tick(&decoded_values, tick, buffer) {
            Ok(result) => {
                unsafe {
                    *out_len = result.len;
                    if !info.is_null() {
                        *info = PredsyncEncodeInfo {
                            len: result.len,
                            n_reset: result.n_reset,
                            n_included: result.n_included,
                            n_predicted: result.n_predicted,
                            n_refresh: result.n_refresh,
                        };
                    }
                    if !error.is_null() {
                        *error = 0;
                    }
                }
                PredsyncStatus::Ok
            }
            Err(failure) => {
                if !error.is_null() {
                    unsafe { *error = encode_error_code(&failure) };
                }
                PredsyncStatus::EncodeError
            }
        }
    })
}

/// Encode one frame using an automatically advancing tick.
///
/// # Safety
/// All pointers must be valid for the declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_encode_auto(
    encoder: *mut PredsyncEncoder,
    values: *const PredsyncValue,
    value_count: usize,
    out: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
    info: *mut PredsyncEncodeInfo,
    error: *mut u32,
) -> PredsyncStatus {
    guard(|| {
        if encoder.is_null()
            || (value_count > 0 && values.is_null())
            || out.is_null()
            || out_len.is_null()
        {
            return PredsyncStatus::NullPointer;
        }
        let encoder = unsafe { &mut *encoder };
        let inputs = if value_count == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(values, value_count) }
        };
        let mut decoded_values = Vec::with_capacity(value_count);
        for input in inputs {
            decoded_values.push(ffi_try!(value_from_ffi(input)));
        }
        let buffer = unsafe { slice::from_raw_parts_mut(out, out_cap) };
        match encoder.encoder.encode_auto(&decoded_values, buffer) {
            Ok(result) => {
                unsafe {
                    *out_len = result.len;
                    if !info.is_null() {
                        *info = PredsyncEncodeInfo {
                            len: result.len,
                            n_reset: result.n_reset,
                            n_included: result.n_included,
                            n_predicted: result.n_predicted,
                            n_refresh: result.n_refresh,
                        };
                    }
                    if !error.is_null() {
                        *error = 0;
                    }
                }
                PredsyncStatus::Ok
            }
            Err(failure) => {
                if !error.is_null() {
                    unsafe { *error = encode_error_code(&failure) };
                }
                PredsyncStatus::EncodeError
            }
        }
    })
}

/// Create an encoder/decoder pair for one message.
///
/// # Safety
/// `set` must be a live handle and output pointers writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_codec_pair_new(
    set: *const PredsyncSet,
    message_index: usize,
    tick_ns: u64,
    max_resets: u16,
    resync_n: u8,
    out_encoder: *mut *mut PredsyncEncoder,
    out_decoder: *mut *mut PredsyncDecoder,
) -> PredsyncStatus {
    guard(|| {
        if set.is_null() || out_encoder.is_null() || out_decoder.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let set = unsafe { &*set };
        let config = EncoderConfig {
            tick_ns,
            max_resets_per_frame: (max_resets != 0xffff).then_some(max_resets as u8),
        };
        let encoder = match Encoder::new(&set.set, message_index, config) {
            Ok(encoder) => encoder,
            Err(_) => return PredsyncStatus::InvalidValue,
        };
        let decoder = match Decoder::new(&set.set, DecoderConfig { resync_n }) {
            Ok(decoder) => decoder,
            Err(_) => return PredsyncStatus::InvalidValue,
        };
        unsafe {
            *out_encoder = Box::into_raw(Box::new(PredsyncEncoder { encoder }));
            *out_decoder = Box::into_raw(Box::new(PredsyncDecoder { decoder }));
        }
        PredsyncStatus::Ok
    })
}

/// Construct a decoder for one incoming stream.
///
/// # Safety
/// `set` must be a live handle and `out` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoder_new(
    set: *const PredsyncSet,
    resync_n: u8,
    out: *mut *mut PredsyncDecoder,
) -> PredsyncStatus {
    guard(|| {
        if set.is_null() || out.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let set = unsafe { &*set };
        match Decoder::new(&set.set, DecoderConfig { resync_n }) {
            Ok(decoder) => {
                unsafe { *out = Box::into_raw(Box::new(PredsyncDecoder { decoder })) };
                PredsyncStatus::Ok
            }
            Err(_) => PredsyncStatus::InvalidValue,
        }
    })
}

/// Free a decoder handle.
///
/// # Safety
/// `decoder` must be a live handle returned by `predsync_decoder_new`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoder_free(decoder: *mut PredsyncDecoder) -> PredsyncStatus {
    guard(|| {
        if decoder.is_null() {
            return PredsyncStatus::NullPointer;
        }
        drop(unsafe { Box::from_raw(decoder) });
        PredsyncStatus::Ok
    })
}

/// Feed one frame to a decoder and return an owned decoded-frame handle.
///
/// # Safety
/// `frame` must be valid for `frame_len` bytes and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decode_feed(
    decoder: *mut PredsyncDecoder,
    frame: *const u8,
    frame_len: usize,
    out: *mut *mut PredsyncDecoded,
    error: *mut u32,
) -> PredsyncStatus {
    guard(|| {
        if decoder.is_null() || out.is_null() || (frame.is_null() && frame_len > 0) {
            return PredsyncStatus::NullPointer;
        }
        let decoder = unsafe { &mut *decoder };
        let bytes = if frame_len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(frame, frame_len) }
        };
        match decoder.decoder.feed(bytes) {
            Ok(decoded) => {
                unsafe {
                    *out = Box::into_raw(Box::new(PredsyncDecoded { decoded }));
                    if !error.is_null() {
                        *error = 0;
                    }
                }
                PredsyncStatus::Ok
            }
            Err(failure) => {
                unsafe {
                    *out = ptr::null_mut();
                    if !error.is_null() {
                        *error = decode_error_code(&failure);
                    }
                }
                PredsyncStatus::DecodeError
            }
        }
    })
}

/// Read the message index, missed-frame count and resync flag from a decoded frame.
///
/// # Safety
/// `decoded` must be a live handle and the output pointers writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoded_info(
    decoded: *const PredsyncDecoded,
    message_index: *mut usize,
    missed: *mut u32,
    resynced: *mut u8,
) -> PredsyncStatus {
    guard(|| {
        if decoded.is_null() || message_index.is_null() || missed.is_null() || resynced.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let decoded = unsafe { &*decoded };
        unsafe {
            *message_index = decoded.decoded.message_index;
            *missed = decoded.decoded.missed;
            *resynced = u8::from(decoded.decoded.resynced);
        }
        PredsyncStatus::Ok
    })
}

/// Return the number of decoded fields.
///
/// # Safety
/// `decoded` must be a live handle and `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoded_field_count(
    decoded: *const PredsyncDecoded,
    out: *mut usize,
) -> PredsyncStatus {
    guard(|| {
        if decoded.is_null() || out.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let decoded = unsafe { &*decoded };
        unsafe { *out = decoded.decoded.fields.len() };
        PredsyncStatus::Ok
    })
}

/// Copy one decoded field into a caller-provided value buffer.
///
/// # Safety
/// `decoded` must be a live handle; `validity` and `value` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoded_field(
    decoded: *const PredsyncDecoded,
    index: usize,
    validity: *mut PredsyncValidity,
    value: *mut PredsyncValue,
) -> PredsyncStatus {
    guard(|| {
        if decoded.is_null() || validity.is_null() || value.is_null() {
            return PredsyncStatus::NullPointer;
        }
        let decoded = unsafe { &*decoded };
        let Some(field) = decoded.decoded.fields.get(index) else {
            return PredsyncStatus::InvalidValue;
        };
        let value = unsafe { &mut *value };
        ffi_try!(write_decoded_value(&field.value, value));
        unsafe { *validity = validity_code(field.validity) };
        PredsyncStatus::Ok
    })
}

/// Free a decoded-frame handle.
///
/// # Safety
/// `decoded` must be a live handle returned by `predsync_decode_feed`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn predsync_decoded_free(decoded: *mut PredsyncDecoded) -> PredsyncStatus {
    guard(|| {
        if decoded.is_null() {
            return PredsyncStatus::NullPointer;
        }
        drop(unsafe { Box::from_raw(decoded) });
        PredsyncStatus::Ok
    })
}
