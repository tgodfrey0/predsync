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
const FRAMES: usize = 64;
const TICK_NS: u64 = 1_000_000;
const RESET_PERIOD: usize = 32;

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
            max_resets_per_frame: None,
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
            let decoded = decoder.feed(&bytes);
            let after_hashes = decoder.state_hashes(0).collect();
            deliveries.push(Delivery {
                source,
                decoded,
                before_hashes,
                after_hashes,
            });
        }
    }
    for (source, bytes) in channel.flush() {
        if source < decoder_from {
            continue;
        }
        let before_hashes = decoder.state_hashes(0).collect();
        let decoded = decoder.feed(&bytes);
        let after_hashes = decoder.state_hashes(0).collect();
        deliveries.push(Delivery {
            source,
            decoded,
            before_hashes,
            after_hashes,
        });
    }

    Simulation {
        commits,
        deliveries,
    }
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
        let tolerance = spec
            .tolerance
            .as_ref()
            .unwrap_or_else(|| panic!("{label}: predicted field {index} has no tolerance"));
        let ok = match &spec.ty {
            FieldType::Scalar(ScalarType::F64) => {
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
    let predictor_fields = set.messages[0]
        .fields
        .iter()
        .enumerate()
        .filter_map(|(index, spec)| spec.predictor.as_ref().map(|_| index))
        .collect::<Vec<_>>();
    let mut untrusted = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            let mut tainted = false;
            for delivery in &simulation.deliveries {
                let Ok(decoded) = &delivery.decoded else {
                    tainted = true;
                    continue;
                };
                if decoded.missed > 0 || decoded.resynced || tainted {
                    for &index in &predictor_fields {
                        assert_ne!(
                            decoded.fields[index].validity,
                            Validity::Predicted,
                            "seed {seed} {name}: predicted from untrusted state at frame {}",
                            delivery.source
                        );
                    }
                    untrusted += 1;
                }
                tainted = decoded.resynced;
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
    let yaml = "name: blind_spot\nfields:\n  - name: v\n    type: f64\n    quantise: 1.0\n    range: [0.0, 4.0]\n    predictor: {kind: hold_last}\n    tolerance: {abs: 0.0}\n";
    let set = parse_schema(yaml).unwrap().set;
    for seed in 0..SEEDS {
        for (gap, expected) in [
            (1u64, false),
            (127, false),
            (128, false),
            (255, false),
            (256, true),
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
            let len = first.len;
            let info = encoder.commit(first, &mut out).unwrap();
            assert_eq!(
                decoder.feed(&out[..info.len]).unwrap().fields[0].validity,
                Validity::Valid
            );

            for index in 1..=gap {
                let plan = encoder.plan(&value, index * TICK_NS).unwrap();
                let info = encoder.commit(plan, &mut out).unwrap();
                assert!(info.len <= len);
                if index == gap {
                    let decoded = decoder.feed(&out[..info.len]).unwrap();
                    assert_eq!(
                        decoded.fields[0].validity == Validity::Predicted,
                        expected,
                        "seed {seed} gap {gap}: unexpected validity {:?}",
                        decoded.fields[0].validity
                    );
                    assert_eq!(decoded.missed == 0, expected, "seed {seed} gap {gap}");
                }
            }
        }
    }
}

#[test]
fn g3_reset_makes_state_hashes_equal_from_any_decoder_state() {
    let mut converged_runs = 0usize;
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            let mut converged = false;
            for delivery in &simulation.deliveries {
                let Ok(_) = &delivery.decoded else {
                    continue;
                };
                let commit = &simulation.commits[delivery.source];
                let all_reset = commit
                    .presence
                    .iter()
                    .all(|presence| *presence == Presence::Reset);
                if all_reset && delivery.after_hashes == commit.hashes {
                    converged = true;
                }
            }
            assert!(converged, "seed {seed} {name}: no reset converged state");
            converged_runs += 1;
        }
    }
    assert_eq!(converged_runs, SEEDS as usize * 4);
}

#[test]
fn g3_recovery_within_reset_period_on_one_way_link() {
    for seed in 0..SEEDS {
        for (name, cfg) in profiles(seed) {
            let simulation = simulate(seed, cfg, FRAMES, 0);
            let mut diverged_at: Option<usize> = None;
            let mut recovered = false;
            for delivery in &simulation.deliveries {
                if delivery.decoded.is_err() {
                    continue;
                }
                let commit = &simulation.commits[delivery.source];
                if delivery.after_hashes != commit.hashes && diverged_at.is_none() {
                    diverged_at = Some(commit.index);
                }
                if let Some(start) = diverged_at
                    && delivery.after_hashes == commit.hashes
                {
                    assert!(
                        commit.index - start <= RESET_PERIOD,
                        "seed {seed} {name}: recovery took {} frames",
                        commit.index - start
                    );
                    recovered = true;
                    break;
                }
            }
            if diverged_at.is_some() {
                assert!(recovered, "seed {seed} {name}: never recovered");
            }
        }
    }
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
            let start_hash = simulation.commits[join_at].hashes.clone();
            let start_index = join_at;
            let mut converged = false;
            for delivery in &simulation.deliveries {
                if delivery.decoded.is_err() {
                    continue;
                }
                let commit = &simulation.commits[delivery.source];
                if delivery.after_hashes == start_hash || delivery.after_hashes == commit.hashes {
                    assert!(
                        commit.index - start_index <= RESET_PERIOD,
                        "seed {seed} {name}: late joiner took {} frames",
                        commit.index - start_index
                    );
                    converged = true;
                    break;
                }
            }
            assert!(converged, "seed {seed} {name}: late joiner never converged");
        }
    }
}
