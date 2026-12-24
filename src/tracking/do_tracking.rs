use crate::acquisition::do_acquisition::{AcquisitionResult, ChannelState};
use crate::constants::gps_ca_constants::GPS_CA_CODE_32_PRN;
use crate::constants::gps_property_constants::{
    GPS_L1_CA_CODE_LENGTH_CHIPS, GPS_L1_CA_CODE_PERIOD_S, GPS_L1_CA_CODE_RATE_CHIPS_PER_S,
};
use crate::constants::gnss::{GnssSignal, SatelliteId};
use crate::utilities::multicast_ring_buffer::MulticastRingBuffer;
use crossbeam_channel::{Receiver, Sender};
use num_complex::Complex32;
use rayon::iter::{IntoParallelRefMutIterator, ParallelIterator};
use std::collections::VecDeque;
use std::error::Error;
use std::f32::consts::PI;
use std::sync::Arc;
use std::sync::PoisonError;

const LOCK_WINDOW_EPOCHS: usize = 20;
const CN0_MIN_DB_HZ: f32 = 25.0;
const CARRIER_LOCK_THRESHOLD: f32 = 0.7;
const MAX_CODE_LOCK_FAIL: u32 = 50;
const MAX_CARRIER_LOCK_FAIL: u32 = 5000;
const NUM_OF_CHANNELS: usize = 15;
static DLL_DUMPING_RATIO: f32 = 0.7;
static PLL_DUMPING_RATIO: f32 = 0.7;
// static FLL_DUMPING_RATIO: f32 = 0.7;
static DLL_NOISE_BANDWIDTH: f32 = 2.0;
static PLL_NOISE_BANDWIDTH: f32 = 25.0;
// static FLL_NOISE_BANDWIDTH: f32 = 50.0;
static PLL_GAIN: f32 = 0.25;
static DLL_GAIN: f32 = 1.0;
static FLL_GAIN: f32 = 0.05;
// Summation interval
static PLL_SUM_CARR: f32 = 0.001;
static DLL_SUM_CODE: f32 = 0.001;
static FLL_SUM_CARR: f32 = 0.001;
// static FLL_DURATION: usize = 200; // ms
static EARLY_LATE_SPACE: f32 = 0.5;
pub static LOOP_MS: usize = 10;

#[inline]
fn costas_phase_error(i: f32, q: f32) -> f32 {
    (2.0 * i * q).atan2(i * i - q * q) * 0.5
}

#[inline]
fn dll_discriminator(i_e: f32, q_e: f32, i_l: f32, q_l: f32) -> f32 {
    let early = (i_e * i_e + q_e * q_e).sqrt();
    let late = (i_l * i_l + q_l * q_l).sqrt();
    if early + late > 0.0 {
        (early - late) / (early + late)
    } else {
        0.0
    }
}

#[derive(Clone, Copy)]
struct LockObservation {
    i: f32,
    q: f32,
    valid: bool,
}

struct LockMetrics {
    cn0_db_hz: f32,
    carrier_lock: f32,
}

struct LockDetector {
    window: VecDeque<LockObservation>,
}

impl LockDetector {
    fn new() -> Self {
        Self {
            window: VecDeque::with_capacity(LOCK_WINDOW_EPOCHS),
        }
    }

    fn reset(&mut self) {
        self.window.clear();
    }

    fn update(&mut self, i_prompt: f32, q_prompt: f32) -> Option<LockMetrics> {
        let valid = i_prompt.is_finite() && q_prompt.is_finite();
        if self.window.len() == LOCK_WINDOW_EPOCHS {
            self.window.pop_front();
        }
        self.window.push_back(LockObservation {
            i: i_prompt,
            q: q_prompt,
            valid,
        });

        self.metrics()
    }

    fn metrics(&self) -> Option<LockMetrics> {
        if self.window.len() < LOCK_WINDOW_EPOCHS {
            return None;
        }

        let valid_observations: Vec<_> = self.window.iter().filter(|sample| sample.valid).collect();
        if valid_observations.is_empty() {
            return Some(LockMetrics {
                cn0_db_hz: -100.0,
                carrier_lock: 0.0,
            });
        }

        let count = valid_observations.len() as f64;
        let mut sum_i = 0.0_f64;
        let mut sum_q = 0.0_f64;
        let mut psig = 0.0_f64;
        let mut m2 = 0.0_f64;
        let mut m4 = 0.0_f64;

        for sample in &valid_observations {
            let i = sample.i as f64;
            let q = sample.q as f64;
            let power = i * i + q * q;
            sum_i += i;
            sum_q += q;
            psig += i.abs();
            m2 += power;
            m4 += power * power;
        }

        psig = (psig / count).powi(2);
        m2 /= count;
        m4 /= count;

        let aux = (2.0 * m2 * m2 - m4).sqrt();
        let snr = if aux.is_finite() && aux > 0.0 && m2 > aux {
            aux / (m2 - aux)
        } else if m2 > psig {
            psig / (m2 - psig)
        } else {
            0.0
        };

        let cn0_db_hz = if snr > 0.0 {
            (10.0 * snr.log10() - 10.0 * (GPS_L1_CA_CODE_PERIOD_S as f64).log10()) as f32
        } else {
            -100.0
        };

        let nbd = sum_i * sum_i - sum_q * sum_q;
        let nbp = sum_i * sum_i + sum_q * sum_q;
        let carrier_lock = if nbp > 0.0 { (nbd / nbp) as f32 } else { 0.0 };

        Some(LockMetrics {
            cn0_db_hz,
            carrier_lock,
        })
    }
}

pub struct TrackToNav {
    pub satellite_id: SatelliteId,
    pub carrier_freq: Vec<f32>,
    pub code_phase: Vec<f32>,
    pub i_prompt: Vec<f32>,
    pub q_prompt: Vec<f32>,

    pub sample_idx: Vec<u64>,

    pub cn0_db_hz: f32,
    pub tracking_locked: bool,
}

#[derive(Debug, Clone)]
pub struct TrackToMeasurement {
    pub satellite_id: SatelliteId,
    pub signal: GnssSignal,

    pub pseudorange: Option<f64>,
    pub carrier_phase_cycles: f64,
    pub doppler_hz: f64,

    pub sample_counter: u64,
    pub integration_time_ms: u32,

    pub cn0_db_hz: f32,
    pub tracking_locked: bool,
}

#[derive(Debug, Clone)]
pub struct TrackingError;
impl std::fmt::Display for TrackingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TrackingError")
    }
}

impl Error for TrackingError {}

impl<T> From<PoisonError<T>> for TrackingError {
    fn from(_: PoisonError<T>) -> Self {
        TrackingError
    }
}

#[derive(Debug)]
pub enum TrackingMessage {
    SatelliteLost(u8),
    SatelliteLocked(u8),
}

pub struct LoopFilter {
    pub tau1: f32,
    pub tau2: f32,
}

impl LoopFilter {
    /// PLL Bandwidth: Usually 15Hz to 25Hz,  can't track movement/vibration <-narrow----wide-> track noise and lose lock
    /// DLL Bandwidth: Usually 0.5Hz to 2Hz, much slower than the phase loop
    pub fn new(noise_bw: f32, dumping_ratio: f32, gain: f32) -> Self {
        let w = noise_bw * 8.0 * dumping_ratio / (4.0 * dumping_ratio.powf(2.0) + 1.0);
        let tau1 = gain / (w * w);
        let tau2 = (2.0 * dumping_ratio) / w;
        Self { tau1, tau2 }
    }

    #[inline(always)]
    pub fn update(&mut self, d_err: f32, err: f32, dt: f32) -> f32 {
        d_err * (dt / self.tau1) + (d_err - err) * (self.tau2 / self.tau1)
    }
}

pub struct TrackingChannel {
    pub id: u8,
    pub prn: u8,
    pub ca_code_ed_lt: Vec<i8>,
    pub state: ChannelState,
    pub lost_counter: u32,
    carrier_lock_fail_counter: u32,
    code_lock_fail_counter: u32,
    pub fs: f32,
    pub next_sample_index: usize,
    pub num_samples_per_code: usize,
    pub ca_code_samples: Vec<i8>,
    pub data_samples: Vec<Complex32>,

    pub carrier_freq: f32,
    pub acq_carrier_freq: f32,
    pub carrier_phase: f32,
    pub carrier_error: f32,
    pub carrier_nco: f32,
    pub rem_code_phase: f32,
    pub code_error: f32,
    pub code_phase_step: f32,
    pub code_nco: f32,
    pub code_rate: f32,
    pub cos_p: Vec<f32>,
    pub sin_p: Vec<f32>,

    pub i_prompt: f32,
    pub q_prompt: f32,
    pub i_prompt_prev: f32,
    pub q_prompt_prev: f32,

    pub pll_filter: LoopFilter,
    pub dll_filter: LoopFilter,
    lock_detector: LockDetector,
    // pub fll_filter: LoopFilter,
    fll_mode: bool, // true: FLL for the first 100-500ms, false: PLL
    smoothed_freq_error: f32,
    fll_counter: u32,
}

impl TrackingChannel {
    pub fn new(id: u8, fs: f32) -> Self {
        let num_ca_samples =
            (fs / (GPS_L1_CA_CODE_RATE_CHIPS_PER_S / GPS_L1_CA_CODE_LENGTH_CHIPS)).round() as usize;
        Self {
            id,
            prn: 0,
            ca_code_ed_lt: Vec::with_capacity(GPS_L1_CA_CODE_LENGTH_CHIPS as usize + 2),
            state: ChannelState::Idle,
            lost_counter: 0,
            carrier_lock_fail_counter: 0,
            code_lock_fail_counter: 0,
            next_sample_index: 0,
            num_samples_per_code: num_ca_samples,
            ca_code_samples: Vec::with_capacity((1.5 * num_ca_samples as f32).round() as usize), // pre-allocate more samples to avoid frequent resizing during tracking
            data_samples: vec![
                Complex32::new(0.0, 0.0);
                (1.5 * num_ca_samples as f32).round() as usize
            ],
            fs: fs,
            carrier_freq: 0.0,
            acq_carrier_freq: 0.0,
            carrier_phase: 0.0,
            carrier_error: 0.0,
            carrier_nco: 0.0,
            code_phase_step: GPS_L1_CA_CODE_RATE_CHIPS_PER_S / fs,
            rem_code_phase: 0.0,
            code_error: 0.0,
            code_nco: 0.0,
            code_rate: GPS_L1_CA_CODE_RATE_CHIPS_PER_S,
            cos_p: Vec::with_capacity((1.5 * num_ca_samples as f32).round() as usize),
            sin_p: Vec::with_capacity((1.5 * num_ca_samples as f32).round() as usize),
            i_prompt: 0.0,
            q_prompt: 0.0,
            i_prompt_prev: 0.0,
            q_prompt_prev: 0.0,
            pll_filter: LoopFilter::new(PLL_NOISE_BANDWIDTH, PLL_DUMPING_RATIO, PLL_GAIN),
            dll_filter: LoopFilter::new(DLL_NOISE_BANDWIDTH, DLL_DUMPING_RATIO, DLL_GAIN),
            lock_detector: LockDetector::new(),
            // fll_filter: LoopFilter::new(FLL_NOISE_BANDWIDTH, FLL_DUMPING_RATIO, FLL_GAIN),
            fll_mode: false, // Not implemented yet
            smoothed_freq_error: 0.0,
            fll_counter: 0,
        }
    }

    pub fn start(&mut self, result: AcquisitionResult) {
        self.prn = result.prn;
        self.lost_counter = 0;
        self.carrier_lock_fail_counter = 0;
        self.code_lock_fail_counter = 0;
        self.lock_detector.reset();
        self.ca_code_ed_lt.clear();
        self.ca_code_ed_lt
            .push(GPS_CA_CODE_32_PRN[self.prn as usize - 1][1022]);
        self.ca_code_ed_lt
            .extend_from_slice(&GPS_CA_CODE_32_PRN[self.prn as usize - 1]);
        self.ca_code_ed_lt
            .push(GPS_CA_CODE_32_PRN[self.prn as usize - 1][0]);
        self.carrier_freq = result.carrier_freq;
        self.acq_carrier_freq = result.carrier_freq;
        // self.fll_mode = result.fll_mode;  // Not implemented yet
        self.next_sample_index = result.sample_global_index;
        self.state = ChannelState::Tracking(result.prn);
    }

    pub fn is_active(&self) -> bool {
        self.state == ChannelState::Tracking(self.prn)
    }

    // This update takes the buffer data per channel and tracks the processed sample index.
    // What about another design?: TrackingManager takes the buffer data for all channels, and
    // tracks the buffer head index. Each new ms data most likely does not align with any CA code,
    // then each channel needs to store the leftover sampels from the previous ms data, and combine
    // with the new ms data to form a complete CA code for correlation.
    pub fn update(&mut self, buff: Arc<MulticastRingBuffer>) -> Option<TrackingMessage> {
        if self.state != ChannelState::Tracking(self.prn) {
            return None;
        }

        let head = buff.get_head();

        if (head.wrapping_sub(self.next_sample_index + self.num_samples_per_code) as isize) < 0 {
            return None;
        }

        buff.copy_to_slice(
            self.next_sample_index,
            &mut self.data_samples[0..self.num_samples_per_code],
        );

        self.do_work()
    }

    #[inline(always)]
    fn do_work(&mut self) -> Option<TrackingMessage> {
        let (i_p, q_p, i_e, q_e, i_l, q_l) = self.early_late_correlation();

        let prompt_power = i_p * i_p + q_p * q_p;
        let early_power = i_e * i_e + q_e * q_e;
        let late_power = i_l * i_l + q_l * q_l;
        let side_power = (early_power + late_power) * 0.5;
        let can_update_loops = prompt_power.is_finite()
            && side_power.is_finite()
            && i_e.is_finite()
            && q_e.is_finite()
            && i_l.is_finite()
            && q_l.is_finite();
        let lock_metrics = self.lock_detector.update(i_p, q_p);

        if can_update_loops {
            self.run_loop_filters(i_p, q_p, i_e, q_e, i_l, q_l);
        }

        if let Some(metrics) = lock_metrics {
            if metrics.cn0_db_hz < CN0_MIN_DB_HZ {
                self.code_lock_fail_counter = self.code_lock_fail_counter.saturating_add(1);
            } else if self.code_lock_fail_counter > 0 {
                self.code_lock_fail_counter -= 1;
            }

            if metrics.carrier_lock < CARRIER_LOCK_THRESHOLD {
                self.carrier_lock_fail_counter = self.carrier_lock_fail_counter.saturating_add(1);
            } else if self.carrier_lock_fail_counter > 0 {
                self.carrier_lock_fail_counter -= 1;
            }

            self.lost_counter = self.code_lock_fail_counter;
        }

        if self.code_lock_fail_counter > MAX_CODE_LOCK_FAIL
            || self.carrier_lock_fail_counter > MAX_CARRIER_LOCK_FAIL
        {
            let prn = self.prn;
            self.reset();
            return Some(TrackingMessage::SatelliteLost(prn));
        }

        self.next_sample_index += self.num_samples_per_code;
        self.code_phase_step = self.code_rate / self.fs;
        self.num_samples_per_code = ((GPS_L1_CA_CODE_LENGTH_CHIPS - self.rem_code_phase)
            / self.code_phase_step)
            .ceil() as usize;
        None
    }

    // pub fn get_phases_lut(&mut self) {
    //     for i in 0..self.num_samples_per_code {
    //         let phase = self.carrier_phase + (2.0 * PI * self.carrier_freq * (i as f32) / self.fs);
    //         self.cos_p[i] = phase.cos();
    //         self.sin_p[i] = -phase.sin();
    //     }
    // }

    // pub fn get_ca_code_lut(&self) -> Vec<f32> {

    // }

    // pub fn early_late_correlation_simd(&mut self) {
    //     for (samples_chunk, cos_chunk, sin_chunk, ca_chunk) in self.data_samples.chunks(8).zip(self.cos_p.chunks(8)).zip(self.sin_p.chunks(8)).zip(self.ca_code_samples.chunks(8)) {
    //         let chunk_real = f32x8::from_slice(&samples_chunk.iter().map(|c| c.re).collect::<Vec<_>>());
    //         let chunk_img = f32x8::from_slice(&samples_chunk.iter().map(|c| c.im).collect::<Vec<_>>());
    //     }
    // }

    pub fn early_late_correlation(&mut self) -> (f32, f32, f32, f32, f32, f32) {
        let phase_step = 2.0 * PI * self.carrier_freq / self.fs;
        for i in 0..self.num_samples_per_code {
            let phase = self.carrier_phase + phase_step * (i as f32);
            let cos_p = phase.cos();
            let sin_p = -phase.sin();

            self.data_samples[i] = self.data_samples[i] * Complex32::new(cos_p, sin_p);
        }
        self.carrier_phase = (self.carrier_phase + self.num_samples_per_code as f32 * phase_step)
            .rem_euclid(2.0 * PI);

        let mut i_p = 0.0_f32;
        let mut q_p = 0.0_f32;
        let mut i_e = 0.0_f32;
        let mut q_e = 0.0_f32;
        let mut i_l = 0.0_f32;
        let mut q_l = 0.0_f32;

        for i in 0..self.num_samples_per_code {
            let chip_idx = self.rem_code_phase + i as f32 * self.code_phase_step;
            let p_chip = self.get_ca_chip(chip_idx);
            let e_chip = self.get_ca_chip(chip_idx - EARLY_LATE_SPACE);
            let l_chip = self.get_ca_chip(chip_idx + EARLY_LATE_SPACE);
            let i_signal = self.data_samples[i].re;
            let q_signal = self.data_samples[i].im;
            i_p += i_signal * p_chip;
            q_p += q_signal * p_chip;
            i_e += i_signal * e_chip;
            q_e += q_signal * e_chip;
            i_l += i_signal * l_chip;
            q_l += q_signal * l_chip;
        }

        self.rem_code_phase = (self.rem_code_phase
            + self.code_phase_step * self.num_samples_per_code as f32)
            - GPS_L1_CA_CODE_LENGTH_CHIPS;

        self.i_prompt = i_p;
        self.q_prompt = q_p;
        (i_p, q_p, i_e, q_e, i_l, q_l)
    }

    // Nearest chip lookup introdces quantization noise. Linear interpolation can be better
    pub fn get_ca_chip(&self, phase: f32) -> f32 {
        let idx = phase.ceil() as usize;
        self.ca_code_ed_lt[idx] as f32
    }

    pub fn run_loop_filters(&mut self, i_p: f32, q_p: f32, i_e: f32, q_e: f32, i_l: f32, q_l: f32) {
        if self.fll_mode {
            if self.i_prompt_prev == 0.0 && self.q_prompt_prev == 0.0 {
                self.i_prompt_prev = i_p;
                self.q_prompt_prev = q_p;
            } else {
                let cross_mult = self.i_prompt_prev * q_p - self.q_prompt_prev * i_p;
                let dot_mult = self.i_prompt_prev * i_p + self.q_prompt_prev * q_p;
                let raw_fll_err = if cross_mult.abs() > 1e-6 {
                    dot_mult.atan2(cross_mult) / (2.0 * PI * FLL_SUM_CARR)
                } else {
                    0.0
                };
                // Moving average to smooth the frequency error, and a counter to determine when to switch from FLL to PLL
                self.smoothed_freq_error =
                    0.05 * raw_fll_err.abs() + 0.95 * self.smoothed_freq_error;

                if self.smoothed_freq_error < 30.0 {
                    self.fll_counter += 1;
                } else {
                    self.fll_counter = 0;
                }

                if self.fll_counter >= 20 {
                    self.fll_mode = false;
                    self.carrier_error = 0.0; // Reset carrier error when switching to PLL
                } else {
                    self.carrier_error = raw_fll_err;
                    self.carrier_freq += raw_fll_err * FLL_GAIN;
                    self.i_prompt_prev = i_p;
                    self.q_prompt_prev = q_p;
                }
            }
        } else {
            let pll_err = costas_phase_error(i_p, q_p) / (2.0 * PI);
            self.carrier_nco += self
                .pll_filter
                .update(pll_err, self.carrier_error, PLL_SUM_CARR);
            self.carrier_error = pll_err;
            self.carrier_freq = self.acq_carrier_freq + self.carrier_nco;
        }

        let dll_err = dll_discriminator(i_e, q_e, i_l, q_l);

        self.code_nco += self
            .dll_filter
            .update(dll_err, self.code_error, DLL_SUM_CODE);
        self.code_error = dll_err;
        self.code_rate = GPS_L1_CA_CODE_RATE_CHIPS_PER_S - self.code_nco;
    }

    pub fn reset(&mut self) {
        self.prn = 0;
        self.state = ChannelState::Idle;
        self.lost_counter = 0;
        self.carrier_lock_fail_counter = 0;
        self.code_lock_fail_counter = 0;
        self.next_sample_index = 0;
        self.lock_detector.reset();
        self.ca_code_ed_lt.clear();
        self.carrier_freq = 0.0;
        self.carrier_phase = 0.0;
        self.carrier_error = 0.0;
        self.carrier_nco = 0.0;
        self.rem_code_phase = 0.0;
        self.code_error = 0.0;
        self.code_nco = 0.0;
        self.code_rate = GPS_L1_CA_CODE_RATE_CHIPS_PER_S;
        self.i_prompt = 0.0;
        self.q_prompt = 0.0;
        self.i_prompt_prev = 0.0;
        self.q_prompt_prev = 0.0;
        self.pll_filter = LoopFilter::new(PLL_NOISE_BANDWIDTH, PLL_DUMPING_RATIO, PLL_GAIN);
        self.dll_filter = LoopFilter::new(DLL_NOISE_BANDWIDTH, DLL_DUMPING_RATIO, DLL_GAIN);
        // self.fll_filter = LoopFilter::new(FLL_NOISE_BANDWIDTH, FLL_DUMPING_RATIO, FLL_GAIN);
        self.fll_mode = true;
        self.smoothed_freq_error = 0.0;
        self.fll_counter = 0;
    }
}

pub struct TrackingManager {
    pub channels: Vec<TrackingChannel>,
    pub acq_to_trk: Receiver<AcquisitionResult>,
    pub trk_to_acq: Sender<TrackingMessage>,
}

impl TrackingManager {
    pub fn new(
        acq_to_trk: Receiver<AcquisitionResult>,
        trk_to_acq: Sender<TrackingMessage>,
        fs: f32,
    ) -> Self {
        Self {
            channels: (0..NUM_OF_CHANNELS)
                .map(|id| TrackingChannel::new(id as u8, fs))
                .collect(),
            acq_to_trk,
            trk_to_acq,
        }
    }

    pub fn process_channels(&mut self, multi_ring_buf: Arc<MulticastRingBuffer>) {
        self.receive_acquisition_results();

        self.channels
            .par_iter_mut()
            .filter(|c| c.is_active())
            .for_each(|chnl| {
                if let Some(msg) = chnl.update(multi_ring_buf.clone()) {
                    let _ = self.trk_to_acq.send(msg);
                }
            });
    }

    fn receive_acquisition_results(&mut self) {
        while let Ok(msg) = self.acq_to_trk.try_recv() {
            if let Some(channel) = self
                .channels
                .iter_mut()
                .find(|c| c.state == ChannelState::Idle)
            {
                let _ = self
                    .trk_to_acq
                    .send(TrackingMessage::SatelliteLocked(msg.prn));
                channel.start(msg);
            }
        }
    }

    // As long as the buffer data is avaliable for one channel (the earilest channel), it will be processed.
    fn next_tracking_index(&self) -> usize {
        self.channels
            .iter()
            .filter(|c| c.is_active())
            .map(|c| c.next_sample_index + c.num_samples_per_code)
            .min()
            .unwrap_or(0)
    }
}

pub fn run(
    multi_ring_buf: Arc<MulticastRingBuffer>,
    acq_to_trk: Receiver<AcquisitionResult>,
    trk_to_acq: Sender<TrackingMessage>,
    tx_trk_to_nav: Sender<TrackToNav>,
    tx_trk_to_meas: Sender<TrackToMeasurement>,
    fs: f32,
) -> Result<(), TrackingError> {
    let mut manager = TrackingManager::new(acq_to_trk, trk_to_acq, fs);
    loop {
        let mut curr_head = multi_ring_buf.get_head();
        let mut required_idx = manager.next_tracking_index();
        if (curr_head.wrapping_sub(required_idx) as isize) < 0 {
            let mut head_guard = multi_ring_buf.notifier.lock()?;
            while (multi_ring_buf
                .get_head()
                .wrapping_sub(manager.next_tracking_index()) as isize)
                < 0
            {
                head_guard = multi_ring_buf.condvar.wait(head_guard)?;
            }

            curr_head = multi_ring_buf.get_head();
            drop(head_guard);
        }

        while (curr_head.wrapping_sub(required_idx) as isize) >= 0 {
            manager.process_channels(multi_ring_buf.clone());

            required_idx = manager.next_tracking_index();
            curr_head = multi_ring_buf.get_head();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acquisition::do_acquisition::{AcquisitionResult, LONG_SAMPLES_LENGTH};
    use crate::acquisition::{do_acquisition, doppler_shift::DopplerShiftTable};
    use crate::constants::gps_property_constants;
    use crate::tracking::do_tracking::TrackingChannel;
    use crate::utilities::ca_code;
    use num_complex::Complex32;
    use std::f32::consts::PI;
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::FileExt;
    use std::path::Path;
    use std::time::Instant;

    const FS: f32 = 16_367_600.0;
    const IF: f32 = 4_130_400.0;
    const NUM_INTEGRATIONS: usize = LONG_SAMPLES_LENGTH;
    const MS_SAMPLES: usize = NUM_INTEGRATIONS * 16368;

    /// Helper to generate 1ms of synthetic GPS L1 data
    fn generate_synthetic_signal(
        ca_code: &[i8],
        doppler: f32,
        starting_carrier_phase: f32,
        starting_code_phase: f32,
        f_sampling: f32,
    ) -> Vec<Complex32> {
        let samples_per_ms = (f_sampling / 1000.0) as usize;
        let mut samples = Vec::with_capacity(samples_per_ms);
        let code_phase_step = gps_property_constants::GPS_L1_CA_CODE_RATE_CHIPS_PER_S / f_sampling;

        for i in 0..samples_per_ms {
            // 1. Calculate continuous carrier phase
            let carrier_phase =
                starting_carrier_phase + (2.0 * PI * doppler / f_sampling * i as f32);

            // 2. Calculate code phase and lookup chip
            let current_code_phase = starting_code_phase + (code_phase_step * i as f32);
            let chip_idx = (current_code_phase.floor() as usize) % 1023;
            let code_val = ca_code[chip_idx] as f32;

            // 3. Synthesize the complex sample (Code * Carrier)
            samples.push(Complex32::new(
                code_val * carrier_phase.cos(),
                code_val * carrier_phase.sin(),
            ));
        }
        samples
    }

    #[test]
    fn test_pll_frequency_pull_in() {
        let prn = 2;
        let f_sampling = 4_096_000.0;
        let mock_ca_code = &GPS_CA_CODE_32_PRN[prn as usize - 1];

        let true_doppler = 3000.0;
        let signal_samples =
            generate_synthetic_signal(mock_ca_code, true_doppler, 0.0, 0.0, f_sampling);

        let buf = Arc::new(MulticastRingBuffer::new(8 * signal_samples.len()));
        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), signal_samples.len());

        let mut trk_chl = TrackingChannel::new(0, f_sampling);
        trk_chl.start(AcquisitionResult {
            prn: prn,
            carrier_freq: 2950.0, // We start with a local carrier that is 50 Hz slower than the true signal
            code_phase_samples: 0,
            code_phase_chips: 0.0,
            mag_relative: 0.0,
            fs: f_sampling,
            sample_global_index: 0,
            fft_power: Vec::new(),
            fll_mode: false,
        });

        let now = Instant::now();
        let num_samples = trk_chl.num_samples_per_code;
        trk_chl.update(buf.clone());
        println!("Time for first update: {:?}", now.elapsed());

        let err1 = trk_chl.carrier_error;
        // let nco1 = trk_chl.carrier_nco;
        // let freq1 = trk_chl.carrier_freq;

        // println!("Carrier error after first update: {}", err1);
        // println!("Carrier NCO after first update: {}", nco1);
        // println!("Carrier frequency after first update: {}", freq1);

        assert!(
            trk_chl.carrier_error > 0.0,
            "Discriminator failed: Expected a positive phase error, got {}",
            trk_chl.carrier_error
        );

        assert!(
            trk_chl.carrier_nco > 0.0,
            "Filter failed: Expected positive NCO push to speed up the local carrier, got {}",
            trk_chl.carrier_nco
        );

        assert!(
            trk_chl.carrier_freq > 2950.0,
            "State update failed: Frequency did not adjust upward. New freq: {}",
            trk_chl.carrier_freq
        );

        let _ = buf.write_samples(&signal_samples);
        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), 3 * signal_samples.len());
        assert_eq!(trk_chl.next_sample_index, num_samples);

        let samplers_per_code = trk_chl.num_samples_per_code;

        let now = Instant::now();
        trk_chl.update(buf.clone());
        println!("Time for second update: {:?}", now.elapsed());

        let err2 = trk_chl.carrier_error;
        // let nco2 = trk_chl.carrier_nco;
        // let freq2 = trk_chl.carrier_freq;

        // println!("Carrier error after second update: {}", err2);
        // println!("Carrier NCO after second update: {}", nco2);
        // println!("Carrier frequency after second update: {}", freq2);
        // println!("Samples per code: {}", trk_chl.num_samples_per_code);

        assert!((true_doppler - err2).abs() < (true_doppler - err1).abs());

        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), 4 * signal_samples.len());
        assert_eq!(
            trk_chl.next_sample_index,
            samplers_per_code + trk_chl.num_samples_per_code
        );

        let samplers_per_code = trk_chl.next_sample_index;

        trk_chl.update(buf.clone());

        let err3 = trk_chl.carrier_error;
        // let nco3 = trk_chl.carrier_nco;
        // let freq3 = trk_chl.carrier_freq;

        // println!("Carrier error after third update: {}", err3);
        // println!("Carrier NCO after third update: {}", nco3);
        // println!("Carrier frequency after third update: {}", freq3);
        // println!("Samples per code: {}", trk_chl.num_samples_per_code);

        assert_eq!(
            trk_chl.next_sample_index,
            samplers_per_code + trk_chl.num_samples_per_code
        );
        assert!((true_doppler - err3).abs() < (true_doppler - err2).abs());
    }

    #[test]
    fn test_dll_code_phase_tracking() {
        let f_sampling = 4_096_000.0;
        let prn = 3;
        let mock_ca_code =
            ca_code::generate_ca_code_samples(prn, GPS_L1_CA_CODE_RATE_CHIPS_PER_S, f_sampling);

        let signal_samples = generate_synthetic_signal(&mock_ca_code, 0.0, 0.0, 0.25, f_sampling);

        let buf = Arc::new(MulticastRingBuffer::new(2 * signal_samples.len()));
        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), signal_samples.len());

        let mut trk_chl = TrackingChannel::new(prn, f_sampling);
        trk_chl.start(AcquisitionResult {
            prn: prn,
            carrier_freq: 0.0,
            code_phase_samples: 0,
            code_phase_chips: 0.0, // Our local code starts perfectly aligned, but the real signal is early
            fs: f_sampling,
            sample_global_index: 0,
            fft_power: Vec::new(),
            fll_mode: false,
            mag_relative: 0.0,
        });

        let now = Instant::now();
        let num_samples = trk_chl.num_samples_per_code;
        trk_chl.update(buf.clone());
        println!("Time for first update: {:?}", now.elapsed());

        // let err1 = trk_chl.code_error;
        // let nco1 = trk_chl.code_nco;
        // let freq1 = trk_chl.code_rate;

        // println!("Code error after first update: {}", err1);
        // println!("Code NCO after first update: {}", nco1);
        // println!("Code rate after first update: {}", freq1);

        let _ = buf.write_samples(&signal_samples);
        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), 3 * signal_samples.len());
        assert_eq!(trk_chl.next_sample_index, num_samples);

        let samplers_per_code = trk_chl.num_samples_per_code;

        let now = Instant::now();
        trk_chl.update(buf.clone());
        println!("Time for second update: {:?}", now.elapsed());

        // let err2 = trk_chl.code_error;
        // let nco2 = trk_chl.code_nco;
        // let freq2 = trk_chl.code_rate;

        // println!("Code error after second update: {}", err2);
        // println!("Code NCO after second update: {}", nco2);
        // println!("Code rate after second update: {}", freq2);
        // println!("Samples per code: {}", trk_chl.num_samples_per_code);

        let _ = buf.write_samples(&signal_samples);

        assert_eq!(buf.get_head(), 4 * signal_samples.len());
        assert_eq!(
            trk_chl.next_sample_index,
            samplers_per_code + trk_chl.num_samples_per_code
        );

        let samplers_per_code = trk_chl.next_sample_index;

        trk_chl.update(buf.clone());

        // let err3 = trk_chl.code_error;
        // let nco3 = trk_chl.code_nco;
        // let freq3 = trk_chl.code_rate;

        // println!("Code error after third update: {}", err3);
        // println!("Code NCO after third update: {}", nco3);
        // println!("Code rate after third update: {}", freq3);
        // println!("Samples per code: {}", trk_chl.num_samples_per_code);

        assert_eq!(
            trk_chl.next_sample_index,
            samplers_per_code + trk_chl.num_samples_per_code
        );
    }

    #[test]
    fn test_lock_detector_tracks_signal_and_reports_loss() {
        let fs = 4_096_000.0;
        let prn = 3;
        let ca_code = &GPS_CA_CODE_32_PRN[prn as usize - 1];
        let signal = generate_synthetic_signal(ca_code, 0.0, 0.0, 0.0, fs);
        let mut channel = TrackingChannel::new(0, fs);
        channel.start(AcquisitionResult {
            prn,
            carrier_freq: 0.0,
            code_phase_samples: 0,
            code_phase_chips: 0.0,
            mag_relative: 0.0,
            fs,
            sample_global_index: 0,
            fft_power: Vec::new(),
            fll_mode: false,
        });

        for epoch in 0..(LOCK_WINDOW_EPOCHS + 5) {
            let sample_count = channel.num_samples_per_code;
            channel.data_samples[..sample_count].copy_from_slice(&signal[..sample_count]);
            if epoch % 2 == 1 {
                for sample in &mut channel.data_samples[..sample_count] {
                    *sample = -*sample;
                }
            }
            assert!(channel.do_work().is_none());
            assert!(channel.state == ChannelState::Tracking(prn));
            assert!(channel.carrier_error.abs() < 0.01);
        }

        let mut lost = false;
        for epoch in 0..100 {
            channel.data_samples.fill(Complex32::new(0.0, 0.0));
            let message = channel.do_work();
            if matches!(message, Some(TrackingMessage::SatelliteLost(lost_prn)) if lost_prn == prn)
            {
                lost = true;
                break;
            }
            assert!(message.is_none(), "unexpected result at epoch {epoch}");
        }

        assert!(lost, "channel did not report loss after zero-signal epochs");
        assert_eq!(channel.state, ChannelState::Idle);
        assert!(channel.data_samples.len() >= channel.num_samples_per_code);
        assert!(channel.ca_code_ed_lt.is_empty());
    }

    #[test]
    fn test_lock_detector_estimates_cn0_and_carrier_lock() {
        let mut detector = LockDetector::new();
        let mut metrics = None;

        for i in 0..LOCK_WINDOW_EPOCHS {
            let i_prompt = if i % 2 == 0 { 2.0 } else { 1.0 };
            metrics = detector.update(i_prompt, 0.1);
        }

        let metrics = metrics.expect("A full lock window should produce metrics");
        assert!(metrics.cn0_db_hz.is_finite());
        assert!(metrics.carrier_lock >= CARRIER_LOCK_THRESHOLD);

        let mut no_signal_detector = LockDetector::new();
        let mut no_signal_metrics = None;
        for _ in 0..LOCK_WINDOW_EPOCHS {
            no_signal_metrics = no_signal_detector.update(0.0, 0.0);
        }
        let no_signal_metrics =
            no_signal_metrics.expect("A full noise window should produce metrics");
        assert_eq!(no_signal_metrics.cn0_db_hz, -100.0);
        assert_eq!(no_signal_metrics.carrier_lock, 0.0);
    }

    #[test]
    fn test_lock_detector_excludes_invalid_samples_from_metrics() {
        let mut detector = LockDetector::new();
        for _ in 0..LOCK_WINDOW_EPOCHS - 1 {
            detector.update(10.0, 0.1);
        }

        let metrics = detector
            .update(f32::NAN, 0.1)
            .expect("A full lock window should produce metrics");

        assert!(metrics.cn0_db_hz.is_finite());
        assert!(metrics.carrier_lock >= CARRIER_LOCK_THRESHOLD);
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

    #[test]
    fn test_tracking_with_real_data() {
        let root = env!("CARGO_MANIFEST_DIR");
        let file_path = Path::new(root)
            .join("src")
            .join("test_data")
            .join("GPS_recordings")
            .join("gioveAandB_short.bin");

        let mut file = match File::open(file_path.clone()) {
            Ok(f) => f,
            Err(_) => {
                println!("Raw data file not found. Skipping real-data test.");
                return;
            }
        };

        let mut bytes = vec![0u8; MS_SAMPLES * NUM_INTEGRATIONS];
        file.read_exact(&mut bytes)
            .expect("Failed to read raw data file");

        let buffer = bytes
            .iter()
            .map(|b| Complex32::new((*b as i8) as f32, 0.0))
            .collect::<Vec<Complex32>>();

        let doppler_tables = get_doppler_table();
        let prn = 3;
        let mut acq_worker =
            do_acquisition::AcquisitionWorker::new(prn, MS_SAMPLES / NUM_INTEGRATIONS, FS);
        let aqc_result = acq_worker
            .search_satellite(&buffer, &doppler_tables, 0, NUM_INTEGRATIONS)
            .expect("Failed to acquire satellite");

        println!("SUCCESS: Acquired PRN {}!", aqc_result.prn);
        println!("  Doppler Shift:  {} Hz", aqc_result.carrier_freq);
        println!(
            "  Code Phase:     {} samples",
            aqc_result.code_phase_samples
        );
        println!("  Code Phase:     {} chips", aqc_result.code_phase_chips);

        // aqc_result.carrier_freq = -4127190.0;
        // aqc_result.carrier_freq += 200.0;

        let mut trk_channel = TrackingChannel::new(0, FS);
        let mut offset = aqc_result.code_phase_samples;
        trk_channel.start(aqc_result);

        let mut prompt_i = Vec::new();
        let mut prompt_q = Vec::new();
        // let mut doppler_history = Vec::new();
        let mut code_rate_history = Vec::new();
        let mut code_error = Vec::new();
        let mut code_nco = Vec::new();
        let mut rem_code_phase = Vec::new();
        let mut carr_error = Vec::new();
        let mut carr_nco = Vec::new();
        let mut rem_carr_phase = Vec::new();

        // trk_channel.ca_code_samples =
        //     generate_ca_code_samples(trk_channel.prn, trk_channel.code_rate, trk_channel.fs);
        let file = match File::open(file_path.clone()) {
            Ok(f) => f,
            Err(_) => {
                println!("Raw data file not found. Skipping real-data test.");
                return;
            }
        };
        for i in 0..200 {
            let mut bytes = vec![0u8; trk_channel.num_samples_per_code];
            file.read_exact_at(&mut bytes, offset as u64)
                .expect("Failed to read raw data file");

            trk_channel.data_samples = bytes
                .iter()
                .map(|b| Complex32::new((*b as i8) as f32, 0.0))
                .collect::<Vec<Complex32>>();

            offset += trk_channel.num_samples_per_code;
            trk_channel.do_work();

            assert!(trk_channel.is_active(), "Tracking lost unexpectedly");
            if i >= 80 && i < 100 {
                prompt_i.push(trk_channel.i_prompt);
                prompt_q.push(trk_channel.q_prompt);
                // doppler_history.push(trk_channel.carrier_freq);
                code_rate_history.push(trk_channel.code_rate);
                carr_error.push(trk_channel.carrier_error);
                code_error.push(trk_channel.code_error);
                carr_nco.push(trk_channel.carrier_nco);
                code_nco.push(trk_channel.code_nco);
                rem_carr_phase.push(trk_channel.carrier_phase);
                rem_code_phase.push(trk_channel.rem_code_phase);
            }
        }

        let lock_metrics = trk_channel
            .lock_detector
            .metrics()
            .expect("Real-data tracking should fill the lock-quality window");
        assert!(
            lock_metrics.cn0_db_hz >= CN0_MIN_DB_HZ
                && lock_metrics.carrier_lock >= CARRIER_LOCK_THRESHOLD,
            "Real signal failed lock checks: C/N0={:.1} dB-Hz, carrier lock={:.2}",
            lock_metrics.cn0_db_hz,
            lock_metrics.carrier_lock,
        );

        println!("prompt I: {:?}", prompt_i);
        println!("prompt Q: {:?}", prompt_q);
        // println!(
        //     "carrier frequency (should be close to IF): {:?}",
        //     doppler_history
        // );

        println!("carrier error : {:?}", carr_error);
        println!("carrier NCO : {:?}", carr_nco);
        println!("remaining carrier phase : {:?}", rem_carr_phase);
        println!(
            "code rate (should be close to {}MHz): {:?}MHz",
            GPS_L1_CA_CODE_RATE_CHIPS_PER_S / 1_000_000.0,
            code_rate_history
                .iter()
                .map(|r| r / 1_000_000.0)
                .collect::<Vec<f32>>()
        );
        println!("code NCO : {:?}", code_nco);
        println!("remaining code phase : {:?}", rem_code_phase);
        println!("code error: {:?}", code_error);
    }
}
