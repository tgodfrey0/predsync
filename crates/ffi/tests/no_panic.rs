//! Every C entry point must report an error rather than panic on bad input.

use std::{
    ffi::c_char,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
};

use predsync_ffi::{
    PredsyncStatus, predsync_decode_feed, predsync_decoded_field, predsync_decoded_field_count,
    predsync_decoded_free, predsync_decoded_info, predsync_decoder_free, predsync_decoder_new,
    predsync_encode, predsync_encoder_free, predsync_encoder_new, predsync_set_free,
    predsync_set_from_yaml,
};

fn guarded<F: FnOnce() -> PredsyncStatus>(call: F) -> PredsyncStatus {
    catch_unwind(AssertUnwindSafe(call)).expect("C entry point unwound")
}

#[test]
fn ffi_no_panic_across_boundary() {
    let results = [
        guarded(|| unsafe { predsync_set_from_yaml(ptr::null(), 0, ptr::null_mut()) }),
        guarded(|| unsafe { predsync_set_free(ptr::null_mut()) }),
        guarded(|| unsafe { predsync_encoder_new(ptr::null(), 0, 0, 0, ptr::null_mut()) }),
        guarded(|| unsafe { predsync_encoder_free(ptr::null_mut()) }),
        guarded(|| unsafe {
            predsync_encode(
                ptr::null_mut(),
                ptr::null(),
                0,
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        }),
        guarded(|| unsafe { predsync_decoder_new(ptr::null(), 0, ptr::null_mut()) }),
        guarded(|| unsafe { predsync_decoder_free(ptr::null_mut()) }),
        guarded(|| unsafe {
            predsync_decode_feed(
                ptr::null_mut(),
                ptr::null(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        }),
        guarded(|| unsafe {
            predsync_decoded_info(
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        }),
        guarded(|| unsafe { predsync_decoded_field_count(ptr::null(), ptr::null_mut()) }),
        guarded(|| unsafe {
            predsync_decoded_field(ptr::null(), 0, ptr::null_mut(), ptr::null_mut())
        }),
        guarded(|| unsafe { predsync_decoded_free(ptr::null_mut()) }),
    ];
    for status in results {
        assert_eq!(status, PredsyncStatus::NullPointer);
    }
}

#[test]
fn invalid_schema_returns_error_without_panicking() {
    let yaml = b"name: [unterminated\n";
    let status = guarded(|| unsafe {
        predsync_set_from_yaml(yaml.as_ptr().cast::<c_char>(), yaml.len(), ptr::null_mut())
    });
    assert_eq!(status, PredsyncStatus::NullPointer);

    let mut handle = ptr::null_mut();
    let status = guarded(|| unsafe {
        predsync_set_from_yaml(yaml.as_ptr().cast::<c_char>(), yaml.len(), &mut handle)
    });
    assert_eq!(status, PredsyncStatus::InvalidSchema);
    assert!(handle.is_null());
}
