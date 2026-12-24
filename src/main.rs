use crossbeam_channel;
use gnss_sdr_rs::acquisition::do_acquisition;
use gnss_sdr_rs::acquisition::do_acquisition::AcquisitionResult;
use gnss_sdr_rs::config::app_config::{APP_CONFIG_FILE, AppConfig};
use gnss_sdr_rs::data::acquisition_data::AcquisitionData;
use gnss_sdr_rs::input::app_input::app_input;
use gnss_sdr_rs::rf::rf_thread::rf_thread;
use gnss_sdr_rs::tracking::do_tracking;
use gnss_sdr_rs::tracking::do_tracking::TrackToNav;
use gnss_sdr_rs::tracking::do_tracking::TrackingMessage;
use gnss_sdr_rs::tracking::do_tracking::TrackToMeasurement;
use gnss_sdr_rs::navigation::do_navigation;
use gnss_sdr_rs::navigation::do_navigation::NavToPvt;
use gnss_sdr_rs::measurement::gnss_measurement::GnssMeasurement;
use gnss_sdr_rs::pvt::pvt_solution::PvtSolution;
use gnss_sdr_rs::utilities::multicast_ring_buffer::MulticastRingBuffer;
use gnss_sdr_rs::visualization::acquisition_gui::AcquisitionGui;
use gnss_sdr_rs::visualization::app_gui::GnssSdrRsGui;
use std::sync::{Arc, OnceLock};
use std::thread;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("----------- GNSS-SDR-RS started -------------");

    // Load the application configuration
    let app_config = AppConfig::from_toml_file(APP_CONFIG_FILE)?;
    println!("------- Starting input: {:?}", app_config.device);

    let (mut raw_ring_buffer_consumer, _) = app_input(&app_config)?;

    // We use a large buffer to store the samples. RF thread wrties to it, and the acquisition and tracking threads
    // read from it.
    let multicast_buffer: Arc<MulticastRingBuffer> = Arc::new(MulticastRingBuffer::new(1 << 20)); // 1M Complex32 samples, 8MB
    let (tx_acq, rx_acq) = crossbeam_channel::unbounded::<AcquisitionResult>();
    let (tx_trk, rx_trk) = crossbeam_channel::unbounded::<TrackingMessage>();
    let (tx_trk_nav, rx_trk_nav) = crossbeam_channel::bounded::<TrackToNav>(4096);
    let (tx_trk_meas, rx_trk_meas) = crossbeam_channel::bounded::<TrackToMeasurement>(4096);
    let (tx_nav_pvt, rx_nav_pvt) = crossbeam_channel::bounded::<NavToPvt>(128);
    let (tx_meas_pvt, rx_meas_pvt) = crossbeam_channel::bounded::<GnssMeasurement>(1024);
    let (tx_pvt_gui, rx_pvt_gui) = crossbeam_channel::bounded::<PvtSolution>(32);
    let (tx_acq_gui, rx_acq_gui) = std::sync::mpsc::channel::<AcquisitionData>();
    let repaint_context = Arc::new(OnceLock::<eframe::egui::Context>::new());
    let context_for_repaint = Arc::clone(&repaint_context);
    let request_gui_repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Some(context) = context_for_repaint.get() {
            context.request_repaint();
        }
    });

    let sample_rate_hz = app_config.sdr.sample_rate_hz;
    let rf_config = app_config.rf;
    let rf_multicast_buffer_clone = Arc::clone(&multicast_buffer);
    thread::spawn(move || {
        if let Err(error) = rf_thread(
            &rf_config,
            sample_rate_hz,
            &mut raw_ring_buffer_consumer,
            rf_multicast_buffer_clone,
        ) {
            eprintln!("RF thread failed: {error}");
        }
    });

    let acquisition_multicast_buffer_clone = Arc::clone(&multicast_buffer);
    let acquisition_repaint = Arc::clone(&request_gui_repaint);
    thread::spawn(move || {
        if let Err(error) = do_acquisition::run(
            acquisition_multicast_buffer_clone,
            sample_rate_hz,
            tx_acq,
            rx_trk,
            tx_acq_gui,
            acquisition_repaint,
        ) {
            eprintln!("Acquisition thread failed: {error}");
        }
    });

    let trk_multicast_buffer_clone = Arc::clone(&multicast_buffer);
    thread::spawn(move || {
        if let Err(error) = do_tracking::run(
            trk_multicast_buffer_clone,
            rx_acq,
            tx_trk,
            tx_trk_nav,
            tx_trk_meas,
            sample_rate_hz,
        ) {
            eprintln!("Tracking thread failed: {error}");
        }
    });

    // Navigation decoding
    thread::spawn(move || {
        if let Err(error) = do_navigation::run(
            rx_trk_nav,
            tx_nav_pvt,
        ) {
            eprintln!("Navigation thread failed: {error}");
        }
    });

    // // Measurement generation
    // thread::spawn(move || {
    //     if let Err(error) = measurement::run(
    //         rx_trk_meas,
    //         tx_meas_pvt,
    //     ) {
    //         eprintln!("Measurement thread failed: {error}");
    //     }
    // });

    // thread::spawn(move || {
    // if let Err(error) = pvt::run(
    //     rx_nav_pvt,
    //     rx_meas_pvt,
    //     tx_pvt_gui,
    // ) {
    //     eprintln!("PVT thread failed: {error}");
    // }
    // });

    let acq_gui = AcquisitionGui::new(rx_acq_gui, repaint_context);
    let app = GnssSdrRsGui::new(acq_gui);
    eframe::run_native(
        "GNSS-SDR-RS",
        eframe::NativeOptions::default(),
        Box::new(|_cc| Ok(Box::new(app))),
    )?;

    Ok(())
}
