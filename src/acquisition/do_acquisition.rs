use crate::acquisition::doppler_shift::{DopplerShiftTable, apply_doppler_shift};
use crate::constants::gps_property_constants::{
    GPS_L1_CA_CODE_LENGTH_CHIPS, GPS_L1_CA_CODE_RATE_CHIPS_PER_S,
};
use crate::data::acquisition_data::AcquisitionData;
use crate::tracking::do_tracking::TrackingMessage;
use crate::utilities::ca_code::generate_ca_code_samples_blocks;
use crate::utilities::multicast_ring_buffer::MulticastRingBuffer;
use crossbeam_channel::{Receiver, Sender};
use num_complex::Complex32;
use rayon::prelude::*;
use rustfft::{Fft, FftDirection, FftPlanner, algorithm::Radix4};
use std::collections::HashSet;
use std::error::Error;
use std::f32::consts::PI;
use std::simd::f32x8;
use std::simd::num::SimdFloat;
use std::sync::{Arc, PoisonError};
use std::fmt;

// const FFT_LENGTH_MS: u8 = 1;
const FREQ_SEARCH_ACQUISITION_HZ: f32 = 200e3; // Hz
const FREQ_SEARCH_STEP_HZ: u16 = 500; // Hz
pub const PRN_SEARCH_ACQUISITION_TOTAL: u8 = 32; // 32 PRN codes to search
pub const LONG_SAMPLES_LENGTH: usize = 5; // ms
pub const ACQUISITION_MAG_THRESHOLD: f32 = 10.0; // Threshold for acquisition detection

#[derive(Debug, Clone, PartialEq)]
pub enum ChannelState {
    Idle,
    Acquiring,
    Tracking(u8),
    Lost,
}

pub enum SearchMode {
    ColdStart,   // No prior information, search all PRNs
    WarmStart,   // Use last known active PRNs to prioritize search
    SteadyState, // After a fix, search rarely for new satellites
}

pub struct AcquisitionManager {
    mode: SearchMode,
}

impl AcquisitionManager {
    pub fn new() -> Self {
        Self {
            mode: SearchMode::ColdStart,
        }
    }

    pub fn update_mode(&mut self, trked_acount: usize) {
        self.mode = match trked_acount {
            0 => SearchMode::ColdStart,
            1..=4 => SearchMode::WarmStart,
            _ => SearchMode::SteadyState,
        };
    }

    pub fn get_pacing_and_list(&self, active_prns: &HashSet<u8>) -> (u64, u32) {
        let (interval, search_size) = match self.mode {
            SearchMode::ColdStart => (500, PRN_SEARCH_ACQUISITION_TOTAL),
            SearchMode::WarmStart => (1000, 8),
            SearchMode::SteadyState => (2000, 5),
        };

        let mut candidates = (1..=PRN_SEARCH_ACQUISITION_TOTAL)
            .filter(|prn| !active_prns.contains(prn))
            .collect::<Vec<u8>>();
        candidates.truncate(search_size as usize);

        let mask: u32 = candidates.iter().fold(0, |acc, x| acc | (1 << (x - 1)));

        (interval, mask)
    }
}

#[derive(Debug, Clone)]
pub struct AcqError(pub String);

impl fmt::Display for AcqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Acquisition Error: {}!", self.0)
    }
}

impl Error for AcqError {}

impl<T> From<PoisonError<T>> for AcqError {
    fn from(_: PoisonError<T>) -> Self {
        AcqError("Poison error".to_string())
    }
}

#[derive(Debug, Clone)]
pub struct AcquisitionResult {
    pub prn: u8,
    pub code_phase_samples: usize,
    pub code_phase_chips: f32,
    pub carrier_freq: f32,
    pub fs: f32,
    pub mag_relative: f32,
    pub sample_global_index: usize,
    pub fft_power: Vec<f32>,
    pub fll_mode: bool,
}

impl AcquisitionResult {
    pub fn new(prn: u8) -> Self {
        Self {
            prn,
            code_phase_samples: 0,
            code_phase_chips: 0.0,
            carrier_freq: 0.0,
            fs: 0.0,
            mag_relative: 0.0,
            sample_global_index: 0,
            fft_power: Vec::new(),
            fll_mode: false,
        }
    }
}

pub struct AcquisitionWorker {
    prn: u8,
    mag_relative: f32,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    fft_size: usize,
    scratch_buf: Vec<Complex32>,
    freq_sampling_hz: f32,
    // doppler_table: &DopplerShiftTable,
    ca_code_samples: Vec<i8>,
    ca_code_samples_fft: Vec<Complex32>,
    result_buf: Vec<Complex32>,
}

impl AcquisitionWorker {
    pub fn new(prn: u8, fft_size: usize, freq_sampling_hz: f32) -> Self {
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(fft_size);
        let ifft = planner.plan_fft_inverse(fft_size);
        let ca_code_samples = generate_ca_code_samples_blocks(
            prn,
            GPS_L1_CA_CODE_RATE_CHIPS_PER_S,
            freq_sampling_hz,
            LONG_SAMPLES_LENGTH,
        );
        let mut ca_code_samples_fft: Vec<Complex32> = ca_code_samples
            .clone()
            .into_iter()
            .map(|x| Complex32::new(x as f32, 0.0))
            .collect();
        for chunk in ca_code_samples_fft.chunks_exact_mut(fft_size) {
            fft.process(chunk);
        }

        let fft_scratch_len = fft.get_inplace_scratch_len();
        let ifft_scratch_len = ifft.get_inplace_scratch_len();
        let scratch_len = fft_scratch_len.max(ifft_scratch_len);

        Self {
            prn: prn,
            mag_relative: 0.0,
            fft: fft,
            ifft: ifft,
            fft_size: fft_size,
            scratch_buf: vec![Complex32::new(0.0, 0.0); scratch_len],
            freq_sampling_hz: freq_sampling_hz,
            // doppler_table: doppler_table.as_slice(),
            ca_code_samples: ca_code_samples,
            ca_code_samples_fft: ca_code_samples_fft,
            result_buf: vec![Complex32::new(0.0, 0.0); fft_size],
        }
    }

    pub fn search_satellite(
        &mut self,
        samples_chunk: &[Complex32],
        doppler_table: &[DopplerShiftTable],
        local_tail: usize,
        num_integrations: usize,
    ) -> Option<AcquisitionResult> {
        let mut global_max_val: f32 = 0.0;
        let mut best_code_phase: usize = 0;
        let mut best_coarse_doppler: f32 = 0.0;
        let mut accumulated_power = vec![0.0; self.fft_size];
        let mut best_power_results = vec![0.0; self.fft_size];

        for doppler in doppler_table.iter() {
            accumulated_power.fill(0.0);

            for c in 0..num_integrations {
                let chunk = &samples_chunk[c * self.fft_size..c * self.fft_size + self.fft_size];
                apply_doppler_shift(chunk, doppler, &mut self.result_buf);
                self.fft
                    .process_with_scratch(&mut self.result_buf, &mut self.scratch_buf);

                for (res, code) in self.result_buf.iter_mut().zip(
                    &self.ca_code_samples_fft[c * self.fft_size..c * self.fft_size + self.fft_size],
                ) {
                    *res *= code.conj();
                }

                self.ifft
                    .process_with_scratch(&mut self.result_buf, &mut self.scratch_buf);

                for (acc, val) in accumulated_power.iter_mut().zip(&self.result_buf) {
                    *acc += val.norm_sqr();
                }
            }

            let (local_best_phase, local_max) =
                accumulated_power
                    .iter()
                    .enumerate()
                    .max_by(|(_, a), (_, b)| {
                        a.partial_cmp(b)
                            .expect("Error in finding local max in acquisiton.")
                    })?;
            if *local_max > global_max_val {
                global_max_val = *local_max;
                best_code_phase = local_best_phase;
                best_coarse_doppler = doppler.carr_freq_hz;
                best_power_results.copy_from_slice(&accumulated_power);
            }
        }

        if self.is_good_satellite(&best_power_results, global_max_val) {
            let mut res = AcquisitionResult {
                prn: self.prn,
                code_phase_samples: best_code_phase,
                code_phase_chips: best_code_phase as f32 * GPS_L1_CA_CODE_RATE_CHIPS_PER_S
                    / self.freq_sampling_hz,
                carrier_freq: best_coarse_doppler,
                fs: self.freq_sampling_hz,
                mag_relative: self.mag_relative,
                sample_global_index: local_tail + best_code_phase,
                fft_power: Vec::new(),
                fll_mode: false,
            }; 

            if let Some(carr_freq) = self.finer_doppler(
                samples_chunk,
                best_code_phase,
                best_coarse_doppler,
                &mut res.fft_power) 
            {
                res.carrier_freq = carr_freq;
            } else {
                res.fll_mode = true;
            }


            return Some(res);
        }

        return None;
    }

    // SIMD sum
    fn is_good_satellite(&mut self, power_results: &[f32], max_val: f32) -> bool {
        let sum_power = power_results
            .chunks_exact(8)
            .map(|chunk| f32x8::from_slice(chunk))
            .fold(f32x8::splat(0.0), |acc, x| acc + x)
            .reduce_sum();
        let avg_power: f32 = (sum_power - max_val) / (self.fft_size - 1) as f32;
        self.mag_relative = max_val / avg_power;
        self.mag_relative > ACQUISITION_MAG_THRESHOLD
    }

    fn finer_doppler(
        &self,
        samples_iq: &[Complex32],
        code_phase: usize,
        coarse_doppler: f32,
        fft_power: &mut Vec<f32>,
    ) -> Option<f32> {
        let mean = samples_iq.iter().sum::<Complex32>() / samples_iq.len() as f32;
        let samples_iq: Vec<Complex32> = samples_iq.iter().map(|x| x - mean).collect();
        let num_ca_code_samples = (self.freq_sampling_hz
            / (GPS_L1_CA_CODE_RATE_CHIPS_PER_S / GPS_L1_CA_CODE_LENGTH_CHIPS))
            .round() as usize;
        let size_signal_use = (LONG_SAMPLES_LENGTH - 1) as usize * num_ca_code_samples;

        let fft_size: usize = 2 * size_signal_use.next_power_of_two();
        let mut fft_input = vec![Complex32::new(0.0, 0.0); fft_size];

        for i in 0..size_signal_use {
            fft_input[i] = samples_iq[code_phase + i] * self.ca_code_samples[i] as f32;
        }

        let c_fft = Radix4::new(fft_size, FftDirection::Forward);

        c_fft.process(&mut fft_input);
        let signed_frequency = |idx: usize| {
            let signed_bin = if idx <= fft_size / 2 {
                idx as isize
            } else {
                idx as isize - fft_size as isize
            };

            signed_bin as f32 * self.freq_sampling_hz / fft_size as f32
        };

        let best_idx = (0..fft_size)
            .filter(|&idx| {
                (signed_frequency(idx) - coarse_doppler).abs() <= 2.0 * FREQ_SEARCH_STEP_HZ as f32
            })
            .max_by(|&a, &b| {
                fft_input[a]
                    .norm_sqr()
                    .partial_cmp(&fft_input[b].norm_sqr())
                    .expect("Error in finding local max in acquisition.")
            })?;

        let frequency = signed_frequency(best_idx);
        *fft_power = fft_input.iter().map(|x| x.norm_sqr()).collect();

        Some(frequency)
    }

    #[allow(dead_code)]
    fn fine_doppler_search(
        &self,
        data_samples: &[Complex32],
        coarse_carr_freq: f32,
        code_phase: usize,
    ) -> f32 {
        let mut prompts = Vec::with_capacity(LONG_SAMPLES_LENGTH - 1);
        let num_samples_per_ms = (self.freq_sampling_hz / 1000.0).round() as usize;
        let mut t_carrer = 0.0_f32;

        for n in 0..LONG_SAMPLES_LENGTH - 1 {
            let mut i_sum = 0.0_f32;
            let mut q_sum = 0.0_f32;

            for i in 0..num_samples_per_ms {
                let idx = code_phase + n * num_samples_per_ms + i;
                let sample = data_samples[idx];
                let phase = 2.0 * PI * coarse_carr_freq * t_carrer;
                let cos_p = phase.cos();
                let sin_p = -phase.sin();

                let i_bb = sample.re * cos_p - sample.im * sin_p;
                let q_bb = sample.re * sin_p + sample.im * cos_p;

                let chip_idx = n * num_samples_per_ms + i;
                let prn_val = self.ca_code_samples[chip_idx];

                i_sum += i_bb * prn_val as f32;
                q_sum += q_bb * prn_val as f32;

                t_carrer += 1.0 / self.freq_sampling_hz;
            }
            prompts.push(Complex32::new(i_sum, q_sum));
        }

        let mut best_f_offset = 0.0_f32;
        let mut max_mag = 0.0_f32;

        for f in (-300..=300).step_by(10) {
            let f_test_f = f as f32;
            let mut sweep_i = 0.0_f32;
            let mut sweep_q = 0.0_f32;

            for m in 0..LONG_SAMPLES_LENGTH - 1 {
                let t = m as f32 * 0.001;
                let c = prompts[m];

                let c_sq_re = c.re * c.re - c.im * c.im;
                let c_sq_im = 2.0 * c.re * c.im;

                let phase = 2.0 * PI * f_test_f * t;
                let cos_p = phase.cos();
                let sin_p = -phase.sin();

                sweep_i += c_sq_re * cos_p - c_sq_im * sin_p;
                sweep_q += c_sq_re * sin_p + c_sq_im * cos_p;
            }

            let mag = sweep_i.hypot(sweep_q);
            if mag > max_mag {
                max_mag = mag;
                best_f_offset = f_test_f;
            }
        }

        coarse_carr_freq + best_f_offset / 2.0
    }
}

pub fn run(
    multi_buffer: Arc<MulticastRingBuffer>,
    freq_sampling_hz: f32,
    to_tracking: Sender<AcquisitionResult>,
    from_tracking: Receiver<TrackingMessage>,
    to_gui: std::sync::mpsc::Sender<AcquisitionData>,
    request_gui_repaint: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), AcqError> {
    let capacity = (FREQ_SEARCH_ACQUISITION_HZ as u16 / FREQ_SEARCH_STEP_HZ) as usize + 1;
    let fft_size = (freq_sampling_hz
        / (GPS_L1_CA_CODE_RATE_CHIPS_PER_S / GPS_L1_CA_CODE_LENGTH_CHIPS))
        .round() as usize;
    let mut doppler_table = Vec::with_capacity(capacity);
    for i in 0..capacity {
        let doppler_freq =
            -FREQ_SEARCH_ACQUISITION_HZ / 2.0 + i as f32 * FREQ_SEARCH_STEP_HZ as f32;
        doppler_table.push(DopplerShiftTable::new(
            // f_if,
            0.0,
            doppler_freq,
            freq_sampling_hz,
            fft_size,
        ));
    }

    let mut active_prns = HashSet::new();

    let mut acq_manager = AcquisitionManager::new();

    let mut workers = (1..=PRN_SEARCH_ACQUISITION_TOTAL)
        .into_par_iter()
        .filter_map(|prn| {
            Some(AcquisitionWorker::new(
                prn,
                fft_size,
                freq_sampling_hz,
            ))
        })
        .collect::<Vec<AcquisitionWorker>>();

    let samples_integration_size = fft_size * LONG_SAMPLES_LENGTH;
    let mut chunk_samples = vec![Complex32::new(0.0, 0.0); samples_integration_size];
    let mut last_run = std::time::Instant::now();

    loop {
        while let Ok(msg) = from_tracking.try_recv() {
            match msg {
                TrackingMessage::SatelliteLost(prn) => {
                    active_prns.remove(&prn);
                }
                TrackingMessage::SatelliteLocked(prn) => {
                    active_prns.insert(prn);
                }
            }
        }

        acq_manager.update_mode(active_prns.len());
        let (interval_ms, mask) = acq_manager.get_pacing_and_list(&active_prns);

        if last_run.elapsed().as_millis() < interval_ms as u128 {

            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        }

        let head = multi_buffer.get_head();

        if (head.wrapping_sub(samples_integration_size) as isize) >= 0 {
            let local_tail = head.wrapping_sub(samples_integration_size);
            multi_buffer.copy_to_slice(local_tail, &mut chunk_samples);
            let search_results = workers
                .par_iter_mut()
                .enumerate()
                .filter_map(|(i, worker)| {
                    let prn = i as u8 + 1;
                    if (mask >> (prn - 1)) & 1 == 1 {
                        let result = worker.search_satellite(
                            &chunk_samples,
                            &doppler_table,
                            local_tail,
                            LONG_SAMPLES_LENGTH,
                        );
                        Some((prn, worker.mag_relative, result))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();


            for (prn, mag_relative, result) in search_results {
                let gui_data = if let Some(res) = &result {
                    AcquisitionData {
                        prn,
                        fft_power: res.fft_power.clone(),
                        doppler_hz: res.carrier_freq,
                        code_phase: res.code_phase_samples,
                        mag_relative,
                    }
                } else {
                    AcquisitionData {
                        prn,
                        fft_power: Vec::new(),
                        doppler_hz: 0.0,
                        code_phase: 0,
                        mag_relative,
                    }
                };
                to_gui
                    .send(gui_data)
                    .map_err(|_| AcqError("Error in sending AquisitionData to GUI".to_string()))?;
                request_gui_repaint();

                if let Some(res) = result {
                    if to_tracking.send(res).is_ok() {
                        active_prns.insert(prn);
                    }
                }
            }

            last_run = std::time::Instant::now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_complex::Complex32;
    use std::collections::HashSet;
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::FileExt;
    use std::path::Path;
    use std::time::Instant;

    const FS: f32 = 16_367_600.0;
    const IF: f32 = 4_130_400.0;
    const NUM_INTEGRATIONS: usize = LONG_SAMPLES_LENGTH;
    const MS_SAMPLES: usize = NUM_INTEGRATIONS * 16368;

    #[test]
    fn test_acquisition_manager_initialization() {
        let manager = AcquisitionManager::new();
        // Verifies the manager starts in ColdStart as expected
        assert!(matches!(manager.mode, SearchMode::ColdStart));
    }

    #[test]
    fn test_update_mode_transitions() {
        let mut manager = AcquisitionManager::new();

        // 1 to 4 satellites should trigger WarmStart
        manager.update_mode(3);
        assert!(matches!(manager.mode, SearchMode::WarmStart));

        // 5 or more satellites should trigger SteadyState
        manager.update_mode(5);
        assert!(matches!(manager.mode, SearchMode::SteadyState));

        // Losing all satellites should revert to ColdStart
        manager.update_mode(0);
        assert!(matches!(manager.mode, SearchMode::ColdStart));
    }

    #[test]
    fn test_get_pacing_and_list_cold_start() {
        let manager = AcquisitionManager::new();
        let active_prns = HashSet::new();

        let (interval, mask) = manager.get_pacing_and_list(&active_prns);

        // Cold start interval is 500ms
        assert_eq!(interval, 500);

        // All 32 bits should be set for PRN 1-32 (0xFFFFFFFF)
        assert_eq!(mask, 0xFFFFFFFF);
    }

    #[test]
    fn test_get_pacing_and_list_filtering_warm_start() {
        let mut manager = AcquisitionManager::new();
        manager.update_mode(3); // Sets to WarmStart (interval: 1000, size: 8)

        let mut active_prns = HashSet::new();
        active_prns.insert(1); // Exclude PRN 1
        active_prns.insert(2); // Exclude PRN 2
        active_prns.insert(3); // Exclude PRN 3

        let (interval, mask) = manager.get_pacing_and_list(&active_prns);

        assert_eq!(interval, 1000);

        // Candidates should be 4, 5, 6, 7, 8, 9, 10, 11 (8 items)
        // Bitmask calculation: 1<<3 + 1<<4 + 1<<5 + 1<<6 + 1<<7 + 1<<8 + 1<<9 + 1<<10
        // 8 + 16 + 32 + 64 + 128 + 256 + 512 + 1024 = 2040
        assert_eq!(mask, 2040);
    }

    fn get_raw_samples() -> Option<Vec<Complex32>> {
        let root = env!("CARGO_MANIFEST_DIR");
        let file_path = Path::new(root)
            .join("src")
            .join("test_data")
            .join("GPS_recordings")
            .join("gioveAandB_short.bin");

        let mut file = match File::open(file_path) {
            Ok(f) => f,
            Err(_) => {
                println!("Raw data file not found. Skipping real-data test.");
                return None;
            }
        };

        let mut raw_bytes = vec![0u8; MS_SAMPLES];
        file.read_exact(&mut raw_bytes)
            .expect("Failed to read 1ms of samples");
        let mut raw_samples = vec![Complex32::new(0.0, 0.0); MS_SAMPLES];
        raw_samples = raw_bytes
            .iter()
            .map(|x| Complex32::new((*x as i8) as f32, 0.0))
            .collect();

        return Some(raw_samples);
    }

    fn get_doppler_table() -> Vec<DopplerShiftTable> {
        let doppler_start = -7000.0;
        let doppler_end = 7000.0;
        let step = 500.0;

        let mut doppler_tables = Vec::new();
        let mut current_doppler = doppler_start;

        while current_doppler <= doppler_end {
            doppler_tables.push(DopplerShiftTable::new(
                IF,
                current_doppler,
                FS,
                MS_SAMPLES / NUM_INTEGRATIONS,
            ));
            current_doppler += step;
        }
        doppler_tables
    }

    // Checking elapsed time should use "cargo test --release" to get more realistic performance numbers
    #[test]
    fn test_acquisition_with_real_data() {
        let raw_samples = get_raw_samples().unwrap();
        let doppler_tables = get_doppler_table();

        let true_satellites = vec![1, 2, 3, 6, 9, 11, 14, 18, 19, 22, 28, 32];
        let mut test_prn = 1;
        while test_prn < 33 {
            let mut worker = AcquisitionWorker::new(test_prn, MS_SAMPLES / NUM_INTEGRATIONS, FS);

            let now = Instant::now();
            let result =
                worker.search_satellite(&raw_samples, &doppler_tables, 0, NUM_INTEGRATIONS);
            print!(
                "Elapsed time for PRN {}: {:.2?} - ",
                test_prn,
                now.elapsed()
            );
            match result {
                Some(acq) => {
                    println!("SUCCESS: Acquired PRN {}!", acq.prn);
                    println!("  Doppler Shift:  {} Hz", acq.carrier_freq);
                    println!("  Code Phase:     {} samples", acq.code_phase_samples);
                    println!("  Code Phase:     {} chips", acq.code_phase_chips);

                    assert!(
                        &true_satellites.contains(&test_prn),
                        "Acquired PRN {} which is not in the true satellite list!",
                        test_prn
                    );
                }
                None => {
                    println!(
                        "PRN {} not found in this {}ms chunk (satellite likely not visible).",
                        test_prn, NUM_INTEGRATIONS
                    );
                }
            }
            test_prn += 1;
        }
    }

    #[test]
    fn test_correlation_peak() {
        let root = env!("CARGO_MANIFEST_DIR");
        let file_path = Path::new(root)
            .join("src")
            .join("test_data")
            .join("GPS_recordings")
            .join("gioveAandB_short.bin");

        let file = match File::open(file_path) {
            Ok(f) => f,
            Err(_) => {
                println!("Raw data file not found. Skipping real-data test.");
                return;
            }
        };

        let doppler_tables = get_doppler_table();

        let test_prn = 3;
        let mut offset = 0;
        let mut raw_samples = vec![Complex32::new(0.0, 0.0); MS_SAMPLES];
        for i in 0..10 {
            let mut raw_bytes = vec![0u8; MS_SAMPLES];
            file.read_exact_at(&mut raw_bytes, offset as u64)
                .expect("Failed to read raw data file");
            raw_samples = raw_bytes
                .iter()
                .map(|x| Complex32::new((*x as i16) as f32, 0.0))
                .collect();
            offset += MS_SAMPLES;

            let mut worker = AcquisitionWorker::new(test_prn, MS_SAMPLES / NUM_INTEGRATIONS, FS);

            let result =
                worker.search_satellite(&raw_samples, &doppler_tables, 0, NUM_INTEGRATIONS);
            match result {
                Some(acq) => {
                    println!("At loop {} --------------", i);
                    println!("  Code Phase:     {} samples", acq.code_phase_samples);
                }
                None => {
                    println!("At loop {} --------------", i);
                    println!(
                        "PRN {} not found in this {}ms chunk (satellite likely not visible).",
                        test_prn, NUM_INTEGRATIONS
                    );
                }
            }
        }
    }
}
