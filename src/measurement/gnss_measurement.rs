use crate::constants::gnss::{GnssSignal, SatelliteId};

#[derive(Debug, Clone)]
pub struct GnssMeasurement {
    pub satellite_id: SatelliteId,
    pub signal: GnssSignal,

    pub pseudorange_m: Option<f64>,
    pub carrier_phase_cycles: Option<f64>,
    pub doppler_hz: Option<f64>,

    pub receiver_time_s: Option<f64>,
    pub satellite_time_s: Option<f64>,

    pub cn0_db_hz: f32,
    pub valid: bool,
}