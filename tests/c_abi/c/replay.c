/* Replays every committed scenario vector through the C ABI. */

#include <stdio.h>
#include <string.h>

#include "vectors.h"

static int failures = 0;

#define CHECK(condition, message)                                                   \
    do {                                                                            \
        if (!(condition)) {                                                         \
            fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, (message));     \
            failures++;                                                             \
        }                                                                           \
    } while (0)

static void literal_to_value(const CLiteral *literal, PredsyncValue *value)
{
    memset(value, 0, sizeof(*value));
    value->kind = (PredsyncValueKind)literal->kind;
    value->element = (PredsyncScalarKind)literal->element;
    value->scalar = literal->scalar;
    value->len = literal->len;
    if (literal->kind == CLITERAL_STR) {
        value->ptr = literal->text;
        value->cap = literal->len + 1;
    } else if (literal->kind == CLITERAL_LIST) {
        value->ptr = literal->items;
        value->cap = literal->len * sizeof(uint64_t);
    }
}

static int value_matches(const CLiteral *expected, const PredsyncValue *actual)
{
    if (actual->kind != (PredsyncValueKind)expected->kind) {
        return 0;
    }
    if (expected->kind == CLITERAL_SCALAR) {
        return actual->scalar == expected->scalar;
    }
    if (actual->len != expected->len) {
        return 0;
    }
    if (expected->kind == CLITERAL_STR) {
        return memcmp(actual->ptr, expected->text, expected->len) == 0;
    }
    return memcmp(actual->ptr, expected->items, expected->len * sizeof(uint64_t)) == 0;
}

static int replay_vector(const CVector *vector)
{
    PredsyncSet *set = NULL;
    PredsyncEncoder *encoder = NULL;
    PredsyncDecoder *decoder = NULL;
    PredsyncDecoded *decoded = NULL;
    uint8_t frames[64][4096];
    size_t frame_lengths[64] = {0};
    int before = failures;

    if (predsync_set_from_yaml(vector->yaml, strlen(vector->yaml), &set) != CSTATUS_OK) {
        CHECK(0, "set_from_yaml failed");
        return failures > before;
    }
    if (predsync_encoder_new(set, 0, vector->tick_ns, vector->max_resets, &encoder)
        != CSTATUS_OK) {
        CHECK(0, "encoder_new failed");
    }
    if (predsync_decoder_new(set, vector->resync_n, &decoder) != CSTATUS_OK) {
        CHECK(0, "decoder_new failed");
    }
    if (encoder == NULL || decoder == NULL) {
        if (encoder != NULL) {
            predsync_encoder_free(encoder);
        }
        if (decoder != NULL) {
            predsync_decoder_free(decoder);
        }
        predsync_set_free(set);
        return failures > before;
    }

    for (size_t step_index = 0; step_index < vector->step_count; step_index++) {
        const CStep *step = &vector->steps[step_index];
        if (step->op == COP_ENCODE) {
            PredsyncValue values[64];
            for (size_t index = 0; index < step->value_count; index++) {
                literal_to_value(&step->values[index], &values[index]);
            }
            uint8_t out[4096];
            size_t out_len = 0;
            PredsyncEncodeInfo info;
            memset(&info, 0, sizeof(info));
            uint32_t error = 0;
            PredsyncStatus status = predsync_encode(encoder, values, step->value_count,
                                                    step->now_ns, out, sizeof(out), &out_len,
                                                    &info, &error);
            if (status != CSTATUS_OK) {
                CHECK(0, "encode failed");
                continue;
            }
            CHECK(out_len == step->expect_frame_len, "encoded frame length mismatch");
            if (out_len == step->expect_frame_len && step->expect_frame_len != 0) {
                CHECK(memcmp(out, step->expect_frame, out_len) == 0, "encoded frame bytes differ");
            }
            if (step->has_counts) {
                CHECK(info.n_reset == step->expect_n_reset, "n_reset mismatch");
                CHECK(info.n_included == step->expect_n_included, "n_included mismatch");
                CHECK(info.n_predicted == step->expect_n_predicted, "n_predicted mismatch");
                CHECK(info.n_refresh == step->expect_n_refresh, "n_refresh mismatch");
            }
            if (step_index < 64) {
                memcpy(frames[step_index], out, out_len);
                frame_lengths[step_index] = out_len;
            }
        } else if (step->op == COP_DELIVER || step->op == COP_FEED_HEX) {
            if (decoded != NULL) {
                predsync_decoded_free(decoded);
                decoded = NULL;
            }
            const uint8_t *frame = step->frame;
            size_t frame_len = step->frame_len;
            if (step->op == COP_DELIVER && step->from_step < 64) {
                frame = frames[step->from_step];
                frame_len = frame_lengths[step->from_step];
            }
            uint32_t error = 0;
            PredsyncStatus status = predsync_decode_feed(decoder, frame, frame_len, &decoded,
                                                         &error);
            if (step->expect_error != 0) {
                CHECK(status == CSTATUS_DECODE_ERROR, "expected a decode error");
                CHECK(error == step->expect_error, "decode error kind mismatch");
            } else {
                CHECK(status == CSTATUS_OK, "unexpected decode error");
            }
        } else if (step->op == COP_EXPECT_DECODED) {
            CHECK(decoded != NULL, "no decoded frame to check");
            if (decoded == NULL) {
                continue;
            }
            size_t message_index = 0;
            size_t field_count = 0;
            uint32_t missed = 0;
            uint8_t resynced = 0;
            predsync_decoded_info(decoded, &message_index, &missed, &resynced);
            predsync_decoded_field_count(decoded, &field_count);
            CHECK(message_index == 0, "unexpected message index");
            CHECK(field_count == step->field_count, "decoded field count mismatch");
            CHECK(missed == step->expect_missed, "missed mismatch");
            CHECK(resynced == step->expect_resynced, "resynced mismatch");
            for (size_t index = 0; index < field_count && index < step->field_count; index++) {
                uint32_t validity = 99;
                union {
                    char text[4096];
                    uint64_t slots[512];
                } buffer;
                PredsyncValue value;
                memset(&value, 0, sizeof(value));
                value.ptr = &buffer;
                value.cap = sizeof(buffer);
                if (predsync_decoded_field(decoded, index, &validity, &value) != CSTATUS_OK) {
                    CHECK(0, "decoded_field failed");
                    continue;
                }
                CHECK(validity == step->field_validities[index], "validity mismatch");
                if (!value_matches(&step->field_values[index], &value)) {
                    CHECK(0, "decoded value mismatch");
                }
            }
        }
    }

    if (decoded != NULL) {
        predsync_decoded_free(decoded);
    }
    predsync_encoder_free(encoder);
    predsync_decoder_free(decoder);
    predsync_set_free(set);
    return failures > before;
}

static void my_reset(void *ctx) { (void)ctx; }
static int32_t my_update(void *ctx, uint64_t t, double x) { (void)ctx; (void)t; *(double*)(((void**)ctx)[0]) = x; return 0; }
static int32_t my_predict(void *ctx, uint64_t t, double *out) { (void)t; *out = *(double*)(((void**)ctx)[0]); return *(int*)(((void**)ctx)[1]); }
static uint64_t my_state_hash(void *ctx) { double v = *(double*)(((void**)ctx)[0]); uint64_t u; memcpy(&u, &v, sizeof(u)); return u; }

static int check_registry(void)
{
    const char yaml[] =
        "name: custom\n"
        "fields:\n"
        "  - name: x\n"
        "    type: f64\n"
        "    predictor: { kind: my_model, window: 4 }\n"
        "    tolerance: { abs: 0.1 }\n"
        "    refresh: 4\n"
        "    reset: 8\n";
    PredsyncSet *set = NULL;
    CHECK(predsync_set_from_yaml(yaml, strlen(yaml), &set) == CSTATUS_OK, "custom schema parse failed");
    if (set == NULL) return 1;

    PredsyncRegistry *reg = predsync_registry_new();
    CHECK(reg != NULL, "registry_new failed");
    PredsyncEncoder *enc = NULL;
    PredsyncStatus st = predsync_encoder_new_with_registry(set, reg, 0, 1, 0, false, &enc);
    CHECK(st == InvalidSchema, "unknown registry name should fail at construction");
    if (enc != NULL) { predsync_encoder_free(enc); enc = NULL; }

    double last = 0.0; int has = 0; void* ctxv[2] = {&last, &has};
    CHECK(predsync_registry_register_model(reg, "my_model", ctxv, my_reset, my_update, my_predict, my_state_hash) == CSTATUS_OK, "register_model failed");
    has = 1;
    st = predsync_encoder_new_with_registry(set, reg, 0, 1, 0, false, &enc);
    CHECK(st == CSTATUS_OK, "registered model should construct");
    PredsyncDecoder *dec = NULL;
    CHECK(predsync_decoder_new_with_registry(set, reg, 3, &dec) == CSTATUS_OK, "decoder with registry failed");
    PredsyncValue vals[1];
    memset(vals, 0, sizeof(vals));
    vals[0].kind = 0; /* Scalar */
    vals[0].element = 11; /* F64 */
    vals[0].scalar = 0x3ff0000000000000ULL; /* 1.0 */
    uint8_t buf[256]; size_t written = 0; PredsyncEncodeInfo info; uint32_t err = 0;
    CHECK(predsync_encode(enc, vals, 1, 1, buf, sizeof(buf), &written, &info, &err) == CSTATUS_OK, "encode with registry failed");
    PredsyncDecoded *decoded = NULL; uint32_t derr = 0;
    CHECK(predsync_decode_feed(dec, buf, written, &decoded, &derr) == CSTATUS_OK, "decode with registry failed");
    if (decoded) predsync_decoded_free(decoded);
    predsync_decoder_free(dec);
    predsync_encoder_free(enc);
    predsync_registry_free(reg);
    predsync_set_free(set);
    return 0;
}

static int check_generated_helpers(void)
{
    DemoTelemetry message;
    memset(&message, 0, sizeof(message));
    message.field_x = 1.25;
    message.field_mode = (DemoTelemetryMode)1;
    const char label[] = "nominal";
    memcpy(message.field_label, label, sizeof(label));
    message.field_label_len = sizeof(label) - 1;
    const uint16_t samples[] = {7, 8, 9};
    memcpy(message.field_samples, samples, sizeof(samples));
    message.field_samples_len = 3;

    PredsyncValue values[4];
    uint64_t scratch[16];
    size_t count = 0;
    PredsyncStatus status = demo_telemetry_pack(&message, values, 4, &count, scratch, 16);
    CHECK(status == CSTATUS_OK, "generated pack failed");
    CHECK(count == 4, "generated pack wrote the wrong number of values");
    if (status != CSTATUS_OK || count != 4) {
        return 1;
    }

    DemoTelemetry recovered;
    memset(&recovered, 0, sizeof(recovered));
    status = demo_telemetry_unpack(values, count, &recovered);
    CHECK(status == CSTATUS_OK, "generated unpack failed");
    CHECK(recovered.field_x == message.field_x, "generated float roundtrip failed");
    CHECK(recovered.field_mode == message.field_mode, "generated enum roundtrip failed");
    CHECK(recovered.field_label_len == message.field_label_len, "generated string length differs");
    CHECK(memcmp(recovered.field_label, message.field_label, message.field_label_len) == 0,
          "generated string roundtrip failed");
    CHECK(recovered.field_samples_len == 3, "generated list length differs");
    CHECK(memcmp(recovered.field_samples, samples, sizeof(samples)) == 0,
          "generated list roundtrip failed");
    return 0;
}

int predsync_c_replay_vectors(void)
{
    failures = 0;
    CHECK(PREDSYNC_C_VECTOR_COUNT == 21, "not every scenario vector was generated");
    for (size_t index = 0; index < PREDSYNC_C_VECTOR_COUNT; index++) {
        if (replay_vector(&PREDSYNC_C_VECTORS[index])) {
            fprintf(stderr, "vector %s failed\n", PREDSYNC_C_VECTORS[index].name);
        }
    }
    check_generated_helpers();
    check_registry();
    if (failures != 0) {
        fprintf(stderr, "%d C ABI checks failed\n", failures);
        return 1;
    }
    printf("C ABI replayed %zu golden vectors\n", PREDSYNC_C_VECTOR_COUNT);
    return 0;
}
