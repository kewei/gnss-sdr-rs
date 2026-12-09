use std::fmt::{Display, Formatter};
use serde::Deserialize;
use crate::sdr_store::sdr_wrapper::SdrConfig;
use crate::constants::gps_property_constants::GPS_L1_FREQ_HZ;
use crate::input::file_input::FileInputConfig;

pub static APP_CONFIG_FILE: &str = "src/config/app_config.toml";

#[derive(Deserialize, Debug)]
pub struct AppConfig {
    pub device: String,
    #[serde(default)]
    pub file_input: Option<FileInputConfig>,
    #[serde(default)]
    pub capture: CaptureConfig,
    pub sdr: SdrConfig,
    pub rf: RfConfig,
    pub pvt: PvtConfig,
    pub visualization: VisualizationConfig,
    pub output: OutputConfig,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    pub enabled: bool,
    pub duration_seconds: f64,
    pub output_directory: String,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            duration_seconds: 1.0,
            output_directory: "captures".to_string(),
        }
    }
}

#[derive(Clone, Copy, Deserialize, Debug)]
pub struct RfConfig {
    pub freq_if_hz: Option<f32>,
    pub output_sample_rate_hz: f32,
    pub enable_agc: bool,
    pub complex_signal: bool,
}

#[derive(Deserialize, Debug)]
pub struct PvtConfig {
    pub enable: bool,
}

#[derive(Deserialize, Debug)]
pub struct VisualizationConfig {
    pub enable: bool,
}

#[derive(Deserialize, Debug)]
pub struct OutputConfig {
    pub file_type: String,
}

#[derive(Debug)]
pub struct AppConfigError(String);
impl Display for AppConfigError {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result<(), std::fmt::Error> {
        write!(f, "AppConfigError: {}", self.0)
    }
}

impl std::error::Error for AppConfigError {}

impl AppConfig {
    pub fn from_toml_file(file_path: &str) -> Result<Self, AppConfigError> {
        let config_str = std::fs::read_to_string(file_path).map_err(|e| AppConfigError(format!("Failed to read config file: {}", e)))?;
        let mut config: AppConfig = toml::from_str(config_str.as_str()).map_err(|e| AppConfigError(format!("Failed to parse toml file: {}", e)))?;
        let f_if: f32 = config.sdr.center_frequency_hz - GPS_L1_FREQ_HZ;
        config.rf.freq_if_hz = Some(f_if);
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static APP_CONFIG_FILE_TEST: &str = "src/config/app_config_sdr_test.toml";

    #[test]
    fn current_config_still_loads_without_file_input() {
        let config = AppConfig::from_toml_file(APP_CONFIG_FILE_TEST).unwrap();
        assert!(config.file_input.is_none());
        assert!(!config.capture.enabled);
        assert_eq!(config.sdr.center_frequency_hz, 1579550400.0);
    }
}