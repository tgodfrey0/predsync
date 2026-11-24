use predsync_compiler::parse_schema;
use predsync_core::{
    DecodeError, Decoded, Decoder, DecoderConfig, Encoder, EncoderConfig, Presence, Validity,
    Value,
    tol::{Tolerance, ToleranceMode, within_tol},
};
use predsync_schema::{FieldType, ScalarType, SchemaSet, ToleranceMode as SchemaToleranceMode};
use predsync_testkit::{
    channel::{Channel, ChannelConfig},
    signals::{guarantee_schema, guarantee_signal},
};

const SEEDS: u64 = 200;
const FRAMES: usize = 192;
const TICK_NS: u64 = 1_000_000;
const RESET_PERIOD: usize = 32;
const PREDICTOR_FIELDS: u8 = 8;

struct Commit {
    index: usize,
    presence: Vec<Presence>,
    values: Vec<Value>,
    frame: Vec<u8>,
    hashes: Vec<u64>,
}

struct Delivery {
    source: usize,
    decoded: Result<Decoded, DecodeError>,
    before_hashes: Vec<u64>,
    after_hashes: Vec<u64>,
    before_trust: Vec<bool>,
}

struct Simulation {
    commits: Vec<Commit>,
    deliveries: Vec<Delivery>,
}

fn profiles(seed: u64) -> Vec<(&'static str, ChannelConfig)> {
    vec![
        ("clean", ChannelConfig::clean(seed)),
        (
            "loss-5",
            ChannelConfig::bernoulli(seed ^ 0x9E37_79B9_7F4A_7C15, 0.05),
        ),
        (
            "loss-25",
            ChannelConfig::bernoulli(seed ^ 0xBF58_476D_1CE4_E5B9, 0.25),
        ),
        ("burst", ChannelConfig::burst(seed ^ 0x94D0_49BB_1331_11EB)),
    ]
}

fn schema_set() -> SchemaSet {
    parse_schema(guarantee_schema()).unwrap().set
}

fn simulate(seed: u64, cfg: ChannelConfig, frames: usize, decoder_from: usize) -> Simulation {
    let set = schema_set();
    let mut encoder = Encoder::new(
        &set,
        0,
        EncoderConfig {
            tick_ns: TICK_NS,
            max_resets_per_frame: Some(PREDICTOR_FIELDS),
        },
    )
    .unwrap();
    let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 }).unwrap();
    let mut signal = guarantee_signal(seed);
    let mut channel = Channel::new(cfg);
    let mut commits = Vec::with_capacity(frames);
    let mut deliveries = Vec::new();

    for index in 0..frames {
        let values = signal.values(index as u64);
        let plan = encoder.plan(&values, index as u64 * TICK_NS).unwrap();
        let presence = plan.presence.clone();
        let mut out = vec![0u8; plan.len];
        let info = encoder.commit(plan, &mut out).unwrap();
        let frame = out[..info.len].to_vec();
        commits.push(Commit {
            index,
            presence,
            values,
            frame: frame.clone(),
            hashes: encoder.state_hashes().collect(),
        });

        for (source, bytes) in channel.send(index, &frame) {
            if source < decoder_from {
                continue;
            }
            let before_hashes = decoder.state_hashes(0).collect();
            let before_trust = decoder.field_trust(0).collect();
            let decoded = decoder.feed(&bytes);
            let after_hashes = decoder.state_hashes(0).collect();
            deliveries.push(Delivery {
                source,
                decoded,
                before_hashes,
                after_hashes,
                before_trust,
            });
        }
    }
    for (source, bytes) in channel.flush() {
        if source < decoder_from {
            continue;
        }
        let before_hashes = decoder.state_hashes(0).collect();
        let before_trust = decoder.field_trust(0).collect();
        let decoded = decoder.feed(&bytes);
        let after_hashes = decoder.state_hashes(0).collect();
        deliveries.push(Delivery {
            source,
            decoded,
            before_hashes,
            after_hashes,
            before_trust,
        });
    }

    Simulation {
        commits,
        deliveries,
    }
}

fn predictor_fields(set: &SchemaSet) -> Vec<usize> {
    set.messages[0]
        .fields
        .iter()
        .enumerate()
        .filter_map(|(index, spec)| spec.predictor.as_ref().map(|_| index))
        .collect()
}

fn single_field_schema(field_index: usize) -> String {
    let full = guarantee_schema();
    let before_fields = full.split("fields:\n").next().unwrap_or_default();
    let fields_text = full.split("fields:\n").nth(1).unwrap_or_default();
    let mut blocks = fields_text.split("\n  - name:");
    let first = blocks.next().unwrap_or_default();
    let block = if field_index == 0 {
        first.to_owned()
    } else {
        format!(
            "  - name:{}",
            blocks.nth(field_index - 1).unwrap_or_default()
        )
    };

    let mut out = String::from("name: measure\n");
    for line in before_fields.lines().skip_while(|line| *line != "enums:") {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("fields:\n");
    out.push_str(&block);
    out
}

/// Payload bytes saved by omitting one predictor field: reset frame length
/// minus the first all-predicted frame length for a constant signal.
fn field_payload_bytes() -> Vec<usize> {
    let set = schema_set();
    let field_indices = predictor_fields(&set);
    let sample = guarantee_signal(0).values(0);
    let mut out = Vec::with_capacity(field_indices.len());
    for &field_index in &field_indices {
        let yaml = single_field_schema(field_index);
        let single = parse_schema(&yaml).unwrap_or_else(|error| {
            panic!("single-field schema for field {field_index} failed: {error:?}")
        });
        let mut encoder = Encoder::new(
            &single.set,
            0,
            EncoderConfig {
                tick_ns: TICK_NS,
                max_resets_per_frame: None,
            },
        )
        .unwrap();
        let value = vec![sample[field_index].clone()];
        let mut buffer = vec![0u8; 256];
        let reset = encoder.plan(&value, 0).unwrap();
        let reset_len = reset.len;
        encoder.commit(reset, &mut buffer).unwrap();

        let mut predicted_len = None;
        for tick in 1..=16 {
            let plan = encoder.plan(&value, tick * TICK_NS).unwrap();
            if plan.presence[0] == Presence::Predicted {
                predicted_len = Some(plan.len);
                break;
            }
            encoder.commit(plan, &mut buffer).unwrap();
        }
        let predicted_len = predicted_len.unwrap_or_else(|| {
            panic!("field {field_index} never became predictable for a constant signal")
        });
        assert!(
            reset_len > predicted_len,
            "field {field_index} has no payload cost"
        );
        out.push(reset_len - predicted_len);
    }
    out
}

fn gap_rule_costs() -> Vec<(&'static str, f64)> {
    let costs = field_payload_bytes();
    let mut totals = [0usize; 4];
    for seed in 0..SEEDS {
        for (profile, (_, cfg)) in profiles(seed).into_iter().enumerate() {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            for delivery in &simulation.deliveries {
                let Ok(_) = &delivery.decoded else {
                    continue;
                };
                let commit = &simulation.commits[delivery.source];
                for (slot, presence) in commit.presence.iter().enumerate() {
                    if !delivery.before_trust[slot] && *presence == Presence::Predicted {
                        totals[profile] += costs[slot];
                    }
                }
            }
        }
    }
    let denominator = (SEEDS as usize * FRAMES) as f64;
    vec![
        ("0%", totals[0] as f64 / denominator),
        ("5%", totals[1] as f64 / denominator),
        ("25%", totals[2] as f64 / denominator),
        ("burst", totals[3] as f64 / denominator),
    ]
}

fn core_tolerance(spec: &predsync_schema::ToleranceSpec) -> Tolerance {
    Tolerance {
        abs: spec.abs,
        rel: spec.rel,
        mode: match spec.mode {
            SchemaToleranceMode::All => ToleranceMode::All,
            SchemaToleranceMode::Any => ToleranceMode::Any,
        },
    }
}

fn check_bound(set: &SchemaSet, commit: &Commit, decoded: &Decoded, label: &str) {
    assert_eq!(decoded.fields.len(), commit.values.len(), "{label}");
    for (index, (field, truth)) in decoded.fields.iter().zip(&commit.values).enumerate() {
        if field.validity != Validity::Predicted {
            continue;
        }
        let spec = &set.messages[0].fields[index];
        let ok = match &spec.ty {
            FieldType::Scalar(ScalarType::F64) => {
                let tolerance = spec
                    .tolerance
                    .as_ref()
                    .unwrap_or_else(|| panic!("{label}: predicted field {index} has no tolerance"));
                let (Value::Scalar(truth), Value::Scalar(got)) = (truth, &field.value) else {
                    panic!("{label}: field {index} is not a scalar");
                };
                within_tol(truth.as_f64(), got.as_f64(), &core_tolerance(tolerance))
            }
            _ => *truth == field.value,
        };
        assert!(
            ok,
            "{label}: frame {} field {index} predicted {:?} for truth {truth:?}",
            commit.index, field.value
        );
    }
}

#[test]
fn g1_bound_holds_for_every_predicted_value() {
    let set = schema_set();
    let mut checked = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            for delivery in &simulation.deliveries {
                let Ok(decoded) = &delivery.decoded else {
                    continue;
                };
                check_bound(
                    &set,
                    &simulation.commits[delivery.source],
                    decoded,
                    &format!("seed {seed} {name}"),
                );
                checked += 1;
            }
        }
    }
    assert!(
        checked > SEEDS as usize * 4,
        "no decoded frames were checked"
    );
}

#[test]
fn g2_no_prediction_from_untrusted_state() {
    let set = schema_set();
    let mut predictor_fields = Vec::new();
    for (index, spec) in set.messages[0].fields.iter().enumerate() {
        if spec.predictor.is_some() {
            let slot = predictor_fields.len();
            predictor_fields.push((index, slot));
        }
    }
    let mut untrusted = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            for delivery in &simulation.deliveries {
                let Ok(decoded) = &delivery.decoded else {
                    continue;
                };
                for &(field_index, slot) in &predictor_fields {
                    if !delivery.before_trust[slot] {
                        assert_ne!(
                            decoded.fields[field_index].validity,
                            Validity::Predicted,
                            "seed {seed} {name}: predicted from untrusted state at frame {}",
                            delivery.source
                        );
                        untrusted += 1;
                    }
                }
            }
        }
    }
    assert!(
        untrusted > 0,
        "loss profiles never produced untrusted frames"
    );
}

#[test]
fn g2_blind_spot_gap_of_256_is_the_only_exception() {
    let yaml = "name: blind_spot\nfields:\n  - name: v\n    type: f64\n    quantise: 1.0\n    range: [0.0, 4.0]\n    predictor: {type: hold_last}\n    tolerance: {abs: 1.0}\n";
    let set = parse_schema(yaml).unwrap().set;
    for seed in 0..SEEDS {
        for (gap, expected) in [
            (1u64, false),
            (127, false),
            (128, false),
            (255, false),
            (256, true),
            (512, true),
        ] {
            let mut encoder = Encoder::new(
                &set,
                0,
                EncoderConfig {
                    tick_ns: TICK_NS,
                    max_resets_per_frame: None,
                },
            )
            .unwrap();
            let mut decoder = Decoder::new(&set, DecoderConfig { resync_n: 1 }).unwrap();
            let mut out = vec![0u8; 64];
            let value = vec![Value::Scalar(predsync_core::Slot::from_f64(
                1.0 + (seed % 3) as f64,
            ))];

            let first = encoder.plan(&value, 0).unwrap();
            let info = encoder.commit(first, &mut out).unwrap();
            assert_eq!(
                decoder.feed(&out[..info.len]).unwrap().fields[0].validity,
                Validity::Valid
            );

            for index in 1..=gap {
                let plan = encoder.plan(&value, index * TICK_NS).unwrap();
                let info = encoder.commit(plan, &mut out).unwrap();
                assert!(info.len <= out.len());
            }
            let last = gap + 1;
            let plan = encoder.plan(&value, last * TICK_NS).unwrap();
            let info = encoder.commit(plan, &mut out).unwrap();
            let decoded = decoder.feed(&out[..info.len]).unwrap();
            assert_eq!(
                decoded.fields[0].validity == Validity::Predicted,
                expected,
                "seed {seed} gap {gap}: unexpected validity {:?}",
                decoded.fields[0].validity
            );
        }
    }
}

#[test]
fn g3_reset_makes_state_hashes_equal_from_any_decoder_state() {
    let set = schema_set();
    let slots = predictor_fields(&set).len();
    let mut checks = vec![0usize; slots];
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            for delivery in &simulation.deliveries {
                let Ok(decoded) = &delivery.decoded else {
                    continue;
                };
                assert_eq!(decoded.fields.len(), set.messages[0].fields.len());
                let commit = &simulation.commits[delivery.source];
                for (slot, presence) in commit.presence.iter().enumerate() {
                    if *presence == Presence::Reset {
                        assert_eq!(
                            delivery.after_hashes[slot], commit.hashes[slot],
                            "seed {seed} {name}: reset slot {slot} at frame {} did not converge",
                            commit.index
                        );
                        checks[slot] += 1;
                    }
                }
            }
        }
    }
    for (slot, count) in checks.iter().enumerate() {
        assert!(
            *count > 0,
            "predictor slot {slot} never had a delivered Reset"
        );
    }
}

#[test]
fn g3_recovery_within_reset_period_on_one_way_link() {
    let set = schema_set();
    let slots = predictor_fields(&set).len();
    let mut recoveries = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            let mut reset_frames = vec![Vec::new(); slots];
            for commit in &simulation.commits {
                for (slot, presence) in commit.presence.iter().enumerate() {
                    if *presence == Presence::Reset {
                        reset_frames[slot].push(commit.index);
                    }
                }
            }
            for indices in &reset_frames {
                for pair in indices.windows(2) {
                    assert!(
                        pair[1] - pair[0] <= RESET_PERIOD,
                        "seed {seed} {name}: reset gap was {} frames",
                        pair[1] - pair[0]
                    );
                }
            }

            let mut diverged = vec![None; slots];
            let mut last_delivered_reset = vec![None; slots];
            let mut last_source = None;
            for delivery in &simulation.deliveries {
                let Ok(_) = &delivery.decoded else {
                    continue;
                };
                let fresh = last_source.is_none_or(|previous| delivery.source > previous);
                last_source = Some(delivery.source);
                let commit = &simulation.commits[delivery.source];
                for (slot, presence) in commit.presence.iter().enumerate() {
                    if *presence == Presence::Reset {
                        if let Some(start) = diverged[slot]
                            && commit.index > start
                        {
                            let elapsed = commit.index - start;
                            let opportunities = reset_frames[slot]
                                .iter()
                                .filter(|index| **index > start && **index <= commit.index)
                                .count();
                            assert!(opportunities > 0);
                            assert!(
                                elapsed <= opportunities * RESET_PERIOD,
                                "seed {seed} {name}: slot {slot} recovered after {elapsed} frames"
                            );
                            assert_eq!(
                                delivery.after_hashes[slot], commit.hashes[slot],
                                "seed {seed} {name}: slot {slot} did not recover on Reset"
                            );
                            diverged[slot] = None;
                            recoveries += 1;
                        }
                        last_delivered_reset[slot] = Some(commit.index);
                    } else if fresh && delivery.after_hashes[slot] != commit.hashes[slot] {
                        diverged[slot].get_or_insert(commit.index);
                    }
                }
            }
            for (slot, start) in diverged.iter().enumerate() {
                if let (Some(start), Some(last)) = (*start, last_delivered_reset[slot]) {
                    assert!(
                        start >= last,
                        "seed {seed} {name}: slot {slot} never recovered from frame {start}"
                    );
                }
            }
        }
    }
    assert!(recoveries > 0, "no loss profile exercised recovery");
}

#[test]
fn g4_identical_inputs_identical_bytes() {
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let left = simulate(seed, cfg.clone(), FRAMES, 0);
            let right = simulate(seed, cfg, FRAMES, 0);
            assert_eq!(
                left.commits.len(),
                right.commits.len(),
                "seed {seed} {name}"
            );
            for (a, b) in left.commits.iter().zip(&right.commits) {
                assert_eq!(a.frame, b.frame, "seed {seed} {name} frame {}", a.index);
                assert_eq!(a.hashes, b.hashes, "seed {seed} {name} hashes {}", a.index);
            }
            assert_eq!(
                left.deliveries.len(),
                right.deliveries.len(),
                "seed {seed} {name} delivery count"
            );
            for (a, b) in left.deliveries.iter().zip(&right.deliveries) {
                assert_eq!(a.decoded, b.decoded, "seed {seed} {name} decoded output");
            }
        }
    }
}

#[test]
fn g5_rejected_frames_leave_state_hashes_unchanged() {
    let mut rejected = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            let mut local = 0usize;
            for delivery in &simulation.deliveries {
                if delivery.decoded.is_err() {
                    assert_eq!(
                        delivery.before_hashes, delivery.after_hashes,
                        "seed {seed} {name}: rejected frame changed state at frame {}",
                        delivery.source
                    );
                    local += 1;
                }
            }
            if name == "clean" {
                assert_eq!(local, 0, "clean channel rejected a frame");
            }
            rejected += local;
        }
    }
    assert!(rejected > 0, "no frames were rejected");
}

#[test]
fn late_joiner_converges_within_reset_period() {
    let join_at = 12;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, join_at);
            let mut converged = false;
            for delivery in &simulation.deliveries {
                let Ok(decoded) = &delivery.decoded else {
                    continue;
                };
                let commit = &simulation.commits[delivery.source];
                if delivery.after_hashes != commit.hashes {
                    continue;
                }
                let elapsed = commit.index.saturating_sub(join_at);
                assert!(
                    elapsed <= RESET_PERIOD * 3,
                    "seed {seed} {name}: late joiner took {elapsed} frames"
                );
                if commit
                    .presence
                    .iter()
                    .all(|presence| *presence == Presence::Reset)
                {
                    assert!(
                        decoded
                            .fields
                            .iter()
                            .all(|field| field.validity == Validity::Valid),
                        "seed {seed} {name}: late joiner reset did not make fields valid"
                    );
                }
                converged = true;
                break;
            }
            assert!(converged, "seed {seed} {name}: late joiner never converged");
        }
    }
}

#[test]
fn conservative_gap_rule_extra_bytes_report() {
    eprintln!("field_payload_bytes={:?}", field_payload_bytes());
    let rows = gap_rule_costs();
    for (loss, extra) in &rows {
        eprintln!("loss={loss} extra_bytes_per_frame={extra:.3}");
    }
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].1, 0.0, "a clean link has no untrusted window");
}
