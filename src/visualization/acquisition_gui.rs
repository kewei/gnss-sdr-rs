use crate::acquisition::do_acquisition::{ACQUISITION_MAG_THRESHOLD, PRN_SEARCH_ACQUISITION_TOTAL};
use crate::data::acquisition_data::AcquisitionData;
use eframe::egui;
use egui_plot::{Bar, BarChart, Plot};
use std::collections::HashMap;

pub struct AcquisitionGui {
    data: std::sync::mpsc::Receiver<AcquisitionData>,
    satellites: HashMap<u8, AcquisitionData>,
}

impl AcquisitionGui {
    pub fn new(rx_gui: std::sync::mpsc::Receiver<AcquisitionData>) -> Self {
        Self {
            data: rx_gui,
            satellites: HashMap::new(),
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.heading("GPS Acquisition");
        ui.separator();
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
        self.update_data();

        self.show_data(ui);
    }

    fn update_data(&mut self) {
        for data in self.data.try_iter() {
            self.satellites.insert(data.prn, data);
        }
    }

    fn show_data(&self, ui: &mut egui::Ui) {
        ui.heading("Acquired satellites");
        let acquired_count = self
            .satellites
            .values()
            .filter(|data| data.mag_relative > ACQUISITION_MAG_THRESHOLD)
            .count();

        if acquired_count == 0 {
            ui.label("No satellites acquired yet.");
        } else {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    egui::Grid::new("acquired_satellites")
                        .striped(true)
                        .show(ui, |ui| {
                            ui.strong("PRN");
                            ui.strong("Doppler (Hz)");
                            ui.strong("Code phase (samples)");
                            ui.end_row();

                            for prn in 1..=PRN_SEARCH_ACQUISITION_TOTAL {
                                let Some(data) = self.satellites.get(&prn) else {
                                    continue;
                                };
                                if !(data.mag_relative > ACQUISITION_MAG_THRESHOLD) {
                                    continue;
                                }

                                ui.label(prn.to_string());
                                ui.label(format!("{:.1}", data.doppler_hz));
                                ui.label(data.code_phase.to_string());
                                ui.end_row();
                            }
                        });
                });
        }

        ui.separator();
        ui.heading("Acquisition magnitude by PRN");
        ui.label(format!(
            "Green: above {:.1} | Gray: at or below threshold",
            ACQUISITION_MAG_THRESHOLD
        ));

        let bars = (1..=PRN_SEARCH_ACQUISITION_TOTAL)
            .map(|prn| {
                let magnitude = self
                    .satellites
                    .get(&prn)
                    .map_or(0.0, |data| data.mag_relative);
                let color = if magnitude > ACQUISITION_MAG_THRESHOLD {
                    egui::Color32::from_rgb(46, 160, 90)
                } else {
                    egui::Color32::GRAY
                };

                Bar::new(f64::from(prn), f64::from(magnitude))
                    .name(format!("PRN {prn}"))
                    .fill(color)
            })
            .collect();

        Plot::new("acquisition_magnitude_by_prn")
            .height(240.0)
            .include_y(0.0)
            .show(ui, |plot_ui| {
                plot_ui.bar_chart(BarChart::new("PRN magnitude", bars));
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_magnitude_data_for_each_satellite() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut gui = AcquisitionGui::new(receiver);
        for (prn, mag_relative) in [(7, 15.0), (12, 4.0)] {
            sender
                .send(AcquisitionData {
                    prn,
                    fft_power: Vec::new(),
                    doppler_hz: 125.0,
                    code_phase: 42,
                    mag_relative,
                })
                .unwrap();
        }
        gui.update_data();
        gui.update_data();

        assert_eq!(gui.satellites.len(), 2);
        assert_eq!(gui.satellites.get(&7).unwrap().mag_relative, 15.0);
        assert_eq!(gui.satellites.get(&12).unwrap().mag_relative, 4.0);
    }
}
