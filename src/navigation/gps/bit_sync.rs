use std::collections::VecDeque;

use crate::constants::gps_property_constants::{
    GPS_CA_PREAMBLE, GPS_CA_PREAMBLE_LENGTH_SYMBOLS, GPS_CA_TELEMETRY_SYMBOLS_PER_BIT,
};

const PREAMBLE_LEN_MS: usize = GPS_CA_PREAMBLE_LENGTH_SYMBOLS as usize;
const MS_PER_BIT: usize = GPS_CA_TELEMETRY_SYMBOLS_PER_BIT as usize;
const PREAMBLE_THRESHOLD: f32 = 0.72;

#[derive(Debug, Clone, Copy)]
pub struct PromptSample {
    pub i_prompt: f32,
    pub sample_index: u64,
}


#[derive(Debug)]
pub struct GpsBitSync {
    history: VecDeque<(f32, u64)>,
    acquired: bool,
    ms_in_bit: usize,
    bit_sum: f64,
    first_preamble_sample: Option<u64>,
}

impl Default for GpsBitSync {
    fn default() -> Self {
        Self::new()
    }
}

impl GpsBitSync {
    pub fn new() -> Self {
        Self {
            history: VecDeque::with_capacity(PREAMBLE_LEN_MS),
            acquired: false,
            ms_in_bit: 0,
            bit_sum: 0.0,
            first_preamble_sample: None,
        }
    }

    pub fn is_acquired(&self) -> bool {
        self.acquired
    }

    /// Returns zero or more hard navigation bits. Carrier polarity and the
    /// LNAV D30* inversion are left for parity validation.
    pub fn push(&mut self, sample: PromptSample) -> Vec<u8> {
        if !sample.i_prompt.is_finite() {
            return Vec::new();
        }

        if !self.acquired {
            self.history
                .push_back((sample.i_prompt, sample.sample_index));
            if self.history.len() > PREAMBLE_LEN_MS {
                self.history.pop_front();
            }

            if self.history.len() == PREAMBLE_LEN_MS
                && self.detect_preamble().is_some_and(|score| score >= PREAMBLE_THRESHOLD)
            {
                self.acquired = true;
                self.first_preamble_sample = self.history.front().map(|(_, index)| *index);
                self.ms_in_bit = 0;
                self.bit_sum = 0.0;
                return self.preamble_bits();
            }
            return Vec::new();
        }

        self.bit_sum += sample.i_prompt as f64;
        self.ms_in_bit += 1;
        if self.ms_in_bit < MS_PER_BIT {
            return Vec::new();
        }

        let bit = u8::from(self.bit_sum >= 0.0);
        self.ms_in_bit = 0;
        self.bit_sum = 0.0;
        vec![bit]
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    fn preamble_bits(&self) -> Vec<u8> {
        let samples: Vec<f32> = self.history.iter().map(|(value, _)| *value).collect();
        samples
            .chunks_exact(MS_PER_BIT)
            .map(|chunk| {
                let sum: f64 = chunk.iter().map(|&value| value as f64).sum();
                u8::from(sum >= 0.0)
            })
            .collect()
    }

    fn detect_preamble(&self) -> Option<f32> {
        let mut dot = 0.0_f64;
        let mut energy = 0.0_f64;
        for (index, (sample, _)) in self.history.iter().enumerate() {
            let bit_index = index / MS_PER_BIT;
            let expected = GPS_CA_PREAMBLE[bit_index] as f64;
            dot += *sample as f64 * expected;
            energy += (*sample as f64).abs();
        }
        if energy <= f64::EPSILON {
            return None;
        }
        Some((dot.abs() / energy) as f32)
    }

    pub fn preamble_start_sample(&self) -> Option<u64> {
        self.first_preamble_sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquires_preamble_and_outputs_hard_bits() {
        let mut sync = GpsBitSync::new();
        let mut index = 0_u64;
        let mut bits = Vec::new();
        for &symbol in &GPS_CA_PREAMBLE {
            for _ in 0..MS_PER_BIT {
                bits.extend(sync.push(PromptSample {
                    i_prompt: symbol as f32 * 10.0,
                    sample_index: index,
                }));
                index += 16_368;
            }
        }
        assert!(sync.is_acquired());
        assert_eq!(bits, vec![1, 0, 0, 0, 1, 0, 1, 1]);
        for _ in 0..MS_PER_BIT {
            bits.extend(sync.push(PromptSample {
                i_prompt: -10.0,
                sample_index: index,
            }));
            index += 16_368;
        }
        assert_eq!(bits.last(), Some(&0));
        assert_eq!(sync.preamble_start_sample(), Some(0));
    }

    #[test]
    fn does_not_normalize_global_polarity() {
        let mut sync = GpsBitSync::new();
        let mut index = 0_u64;
        let mut bits = Vec::new();
        for &symbol in &GPS_CA_PREAMBLE {
            for _ in 0..MS_PER_BIT {
                bits.extend(sync.push(PromptSample {
                    i_prompt: -(symbol as f32) * 4.0,
                    sample_index: index,
                }));
                index += 16_368;
            }
        }
        assert!(sync.is_acquired());
        assert_eq!(bits, vec![0, 1, 1, 1, 0, 1, 0, 0]);
    }
}
