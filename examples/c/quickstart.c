/* Minimal C quickstart for the predsync ABI.
 *
 * Build with -I crates/ffi/include and link against libpredsync_ffi.a. The
 * checked-in C ABI harness compiles this file with -Wall -Wextra -Werror and
 * calls predsync_c_quickstart() from a Rust test.
 */

#include "predsync.h"

#include <stdint.h>
#include <stdio.h>
#include <string.h>

static const char SCHEMA[] =
    "namespace: demo\n"
    "name: telemetry\n"
    "sync: { refresh: 8, reset: 32, max_resets_per_frame: 4 }\n"
    "enums:\n"
    "  - name: Mode\n"
    "    variants: [Idle, Active, Fault]\n"
    "fields:\n"
    "  - name: x\n"
    "    type: f64\n"
    "    quantise: 0.01\n"
    "    range: [-100.0, 100.0]\n"
    "    predictor: { kind: linear, window: 4 }\n"
    "    tolerance: { abs: 0.01, rel: 0.01, mode: all }\n"
    "  - name: mode\n"
    "    type: Mode\n"
    "    predictor: { kind: hold_last }\n"
    "  - name: label\n"
    "    type: string\n"
    "    max_len: 16\n"
    "    predictor: { kind: hold_last }\n"
    "  - name: samples\n"
    "    type: \"list[u16]\"\n"
    "    max_len: 4\n";

/* Return 0 on success, 1 on any rejected operation. */
int predsync_c_quickstart(void)
{
    PredsyncSet *set = NULL;
    PredsyncEncoder *encoder = NULL;
    PredsyncDecoder *decoder = NULL;
    PredsyncDecoded *decoded = NULL;
    uint64_t x_bits = 0;
    const double x = 1.25;
    const uint64_t samples[] = {7u, 8u, 9u};
    uint8_t frame[256];
    uintptr_t frame_len = 0;
    uintptr_t message_index = 0;
    uintptr_t field_count = 0;
    uint32_t missed = 0;
    uint32_t encode_error = 0;
    uint32_t decode_error = 0;
    PredsyncStatus status = Ok;
    uint8_t resynced = 0;
    PredsyncEncodeInfo info;
    PredsyncValidity validity = Unknown;
    PredsyncValue value;
    int result = 1;

    memcpy(&x_bits, &x, sizeof(x_bits));
    const PredsyncValue values[4] = {
        {Scalar, F64, x_bits, NULL, 0u, 0u},
        {Scalar, Enum, 1u, NULL, 0u, 0u},
        {Str, None, 0u, "nominal", (uintptr_t)strlen("nominal"), 0u},
        {List, U16, 0u, samples, 3u, 0u},
    };

    if ((status = predsync_set_from_yaml(SCHEMA, sizeof(SCHEMA) - 1u, &set)) != Ok) {
        fprintf(stderr, "set_from_yaml failed: %u\n", status);
        goto done;
    }
    /* 0xffff selects the library default for max_resets_per_frame. */
    if ((status = predsync_encoder_new(set, 0u, 1000000ULL, 0xffffu, &encoder)) != Ok) {
        fprintf(stderr, "encoder_new failed: %u\n", status);
        goto done;
    }
    if ((status = predsync_decoder_new(set, 1u, &decoder)) != Ok) {
        fprintf(stderr, "decoder_new failed: %u\n", status);
        goto done;
    }
    if ((status = predsync_encode(encoder, values, 4u, 0ULL, frame, sizeof(frame),
                                  &frame_len, &info, &encode_error)) != Ok) {
        fprintf(stderr, "encode failed: %u (error %u)\n", status, encode_error);
        goto done;
    }
    if (frame_len == 0u) {
        goto done;
    }
    if ((status = predsync_decode_feed(decoder, frame, frame_len, &decoded,
                                       &decode_error)) != Ok) {
        fprintf(stderr, "decode_feed failed: %u (error %u)\n", status, decode_error);
        goto done;
    }
    if (predsync_decoded_info(decoded, &message_index, &missed, &resynced) != Ok) {
        goto done;
    }
    if (predsync_decoded_field_count(decoded, &field_count) != Ok) {
        goto done;
    }
    if (message_index != 0u || field_count != 4u || missed != 0u || resynced != 0u) {
        goto done;
    }
    if (predsync_decoded_field(decoded, 0u, &validity, &value) != Ok) {
        goto done;
    }
    if (validity != Valid || value.kind != Scalar || value.scalar != x_bits) {
        goto done;
    }

    result = 0;

done:
    if (decoded != NULL) {
        (void)predsync_decoded_free(decoded);
    }
    if (decoder != NULL) {
        (void)predsync_decoder_free(decoder);
    }
    if (encoder != NULL) {
        (void)predsync_encoder_free(encoder);
    }
    if (set != NULL) {
        (void)predsync_set_free(set);
    }
    return result;
}
