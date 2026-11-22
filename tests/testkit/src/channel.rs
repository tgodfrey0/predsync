//! Deterministic lossy-channel model for the guarantee tests.
//!
//! The RNG is xorshift64*, implemented locally so the crate needs no dependency
//! and every trace is reproducible from its seed.

/// How frames are lost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LossModel {
    /// Each frame is dropped independently with the given probability.
    Bernoulli { probability: f64 },
    /// A two-state loss model that produces bursts.
    GilbertElliott {
        good_to_bad: f64,
        bad_to_good: f64,
        bad_loss: f64,
    },
}

/// Complete channel behaviour, including corruption and reordering.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelConfig {
    pub seed: u64,
    pub loss: LossModel,
    pub duplicate_probability: f64,
    pub reorder_probability: f64,
    pub corruption_probability: f64,
}

impl ChannelConfig {
    /// A perfect, in-order channel.
    pub fn clean(seed: u64) -> Self {
        Self {
            seed,
            loss: LossModel::Bernoulli { probability: 0.0 },
            duplicate_probability: 0.0,
            reorder_probability: 0.0,
            corruption_probability: 0.0,
        }
    }

    /// Independent loss at `probability`, with small amounts of reordering,
    /// duplication and single-bit corruption.
    pub fn bernoulli(seed: u64, probability: f64) -> Self {
        Self {
            seed,
            loss: LossModel::Bernoulli { probability },
            duplicate_probability: 0.05,
            reorder_probability: 0.05,
            corruption_probability: 0.02,
        }
    }

    /// Bursty loss from a Gilbert-Elliott model.
    pub fn burst(seed: u64) -> Self {
        Self {
            seed,
            loss: LossModel::GilbertElliott {
                good_to_bad: 0.06,
                bad_to_good: 0.20,
                bad_loss: 0.80,
            },
            duplicate_probability: 0.08,
            reorder_probability: 0.10,
            corruption_probability: 0.02,
        }
    }
}

/// Small deterministic xorshift64* generator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x0254_5491_4F6C_DD1D)
    }

    pub fn chance(&mut self, probability: f64) -> bool {
        let bounded = probability.clamp(0.0, 1.0);
        (self.next_u64() as f64) < bounded * 18_446_744_073_709_551_616.0
    }

    pub fn below(&mut self, upper: u32) -> u32 {
        if upper == 0 {
            return 0;
        }
        (self.next_u64() % u64::from(upper)) as u32
    }
}

/// One-way deterministic channel with loss, duplication, adjacent reordering
/// and single-bit payload corruption.
#[derive(Debug, Clone)]
pub struct Channel {
    rng: Rng,
    config: ChannelConfig,
    in_bad_state: bool,
    pending: Option<(usize, Vec<u8>)>,
}

impl Channel {
    pub fn new(config: ChannelConfig) -> Self {
        Self {
            rng: Rng::new(config.seed),
            config,
            in_bad_state: false,
            pending: None,
        }
    }

    /// Offer one committed frame. Returns zero or more frames to feed, with
    /// their source frame indices. Reordering holds at most one frame back, so
    /// call [`Channel::flush`] after the final frame.
    pub fn send(&mut self, index: usize, frame: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let mut out = Vec::new();
        if let Some(pending) = self.pending.take() {
            out.push(pending);
        }
        if self.is_lost() {
            return out;
        }

        let mut current = (index, frame.to_vec());
        if self.rng.chance(self.config.corruption_probability) {
            Self::flip_one_bit(&mut current.1, &mut self.rng);
        }

        let insert_at = if self.rng.chance(self.config.reorder_probability) {
            if out.is_empty() {
                self.pending = Some(current);
                return out;
            }
            0
        } else {
            out.len()
        };
        out.insert(insert_at, current.clone());
        if self.rng.chance(self.config.duplicate_probability) {
            out.insert(insert_at + 1, current);
        }
        out
    }

    /// Release a frame held back by adjacent reordering.
    pub fn flush(&mut self) -> Vec<(usize, Vec<u8>)> {
        self.pending.take().into_iter().collect()
    }

    fn is_lost(&mut self) -> bool {
        match self.config.loss {
            LossModel::Bernoulli { probability } => self.rng.chance(probability),
            LossModel::GilbertElliott {
                good_to_bad,
                bad_to_good,
                bad_loss,
            } => {
                if self.in_bad_state {
                    if self.rng.chance(bad_to_good) {
                        self.in_bad_state = false;
                    }
                } else if self.rng.chance(good_to_bad) {
                    self.in_bad_state = true;
                }
                self.in_bad_state && self.rng.chance(bad_loss)
            }
        }
    }

    fn flip_one_bit(frame: &mut [u8], rng: &mut Rng) {
        if frame.len() < 4 {
            return;
        }
        let last = frame.len() - 3;
        let offset = 1 + rng.below(last as u32) as usize;
        frame[offset] ^= 1 << rng.below(8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_nonzero() {
        let mut left = Rng::new(7);
        let mut right = Rng::new(7);
        let sequence = (0..16).map(|_| left.next_u64()).collect::<Vec<_>>();
        assert!(sequence.iter().all(|value| *value != 0));
        assert_eq!(
            sequence,
            (0..16).map(|_| right.next_u64()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn clean_channel_preserves_frames() {
        let mut channel = Channel::new(ChannelConfig::clean(1));
        let frame = vec![1, 2, 3, 4, 5];
        assert_eq!(channel.send(0, &frame), vec![(0, frame.clone())]);
        assert!(channel.flush().is_empty());
    }

    #[test]
    fn corruption_flips_exactly_one_bit_outside_crc() {
        let frame = vec![0xAA; 12];
        let mut corrupted = frame.clone();
        Channel::flip_one_bit(&mut corrupted, &mut Rng::new(3));
        let differing = frame.iter().zip(&corrupted).filter(|(a, b)| a != b).count();
        assert_eq!(differing, 1);
    }
}
