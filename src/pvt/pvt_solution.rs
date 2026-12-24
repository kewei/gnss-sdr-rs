use crate::constants::gnss::SatelliteId;

pub struct PvtSolution {
    pub satellite_id: SatelliteId,
    pub position_ecef_m: [f64; 3],
    pub velocity_ecef_mps: [f64; 3],
    pub clock_bias_s: f64,
    pub clock_drift_sps: f64,
    pub tow_seconds: u32,
}