//! Host half of the QEMU determinism stage.
//!
//! `tools/qemu_determinism.py` runs this test to obtain the host hashes, then
//! compares them with the values printed by the bare-metal firmware.

const EXPECTED_FRAMES: u64 = 0x2c0f_4e17_e316_a89f;
const EXPECTED_ENCODER_STATE: u64 = 0x357d_1abf_414d_017b;
const EXPECTED_DECODER_STATE: u64 = 0x357d_1abf_414d_017b;

#[test]
fn qemu_host_hash_matches_expected() {
    let digests = predsync_qemu_scenario::run(|_| {}).expect("scenario must run");

    println!("HOST_FRAMES {:016x}", digests.frames);
    println!("HOST_ENCODER_STATE {:016x}", digests.encoder_state);
    println!("HOST_DECODER_STATE {:016x}", digests.decoder_state);

    assert_eq!(digests.frames, EXPECTED_FRAMES, "frame digest changed");
    assert_eq!(
        digests.encoder_state, EXPECTED_ENCODER_STATE,
        "encoder state digest changed"
    );
    assert_eq!(
        digests.decoder_state, EXPECTED_DECODER_STATE,
        "decoder state digest changed"
    );
}
