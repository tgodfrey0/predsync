#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = predsync_fuzz::yaml_to_schema(data);
});
