use std::collections::HashMap;
use std::fmt;

use crossbeam_channel::{Receiver, SendError, Sender};

use crate::navigation::gps::{
    combine_ephemeris, decode_clock, decode_ephemeris_part2, decode_ephemeris_part3,
    GpsBitSync, GpsClockParameters, GpsEphemeris, GpsEphemerisPart2,
    GpsEphemerisPart3, GpsLnavDecoder, GpsSubframe, PromptSample,
};
use crate::tracking::do_tracking::TrackToNav;
use crate::constants::gnss::SatelliteId;

#[derive(Debug, Clone)]
pub enum NavToPvt {
    SubframeDecoded { subframe: GpsSubframe },
    ClockUpdated { satellite_id: SatelliteId, clock: GpsClockParameters },
    EphemerisUpdated { satellite_id: SatelliteId, ephemeris: GpsEphemeris },
    TimeUpdated { satellite_id: SatelliteId, tow_seconds: u32 },
}


#[derive(Debug)]
pub struct NavigationError;

impl fmt::Display for NavigationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GPS navigation decoder channel closed")
    }
}

impl std::error::Error for NavigationError {}

impl<T> From<SendError<T>> for NavigationError {
    fn from(_: SendError<T>) -> Self {
        Self
    }
}

#[derive(Debug, Default)]
struct PendingEphemeris {
    clock: Option<GpsClockParameters>,
    part2: Option<GpsEphemerisPart2>,
    part3: Option<GpsEphemerisPart3>,
    last_emitted_key: Option<(u8, u32, u16)>,
}

impl PendingEphemeris {
    fn update(&mut self, subframe: &GpsSubframe) -> Vec<NavToPvt> {
        let mut events = vec![NavToPvt::SubframeDecoded {
            subframe: subframe.clone(),
        }];

        events.push(NavToPvt::TimeUpdated {
            satellite_id: SatelliteId::Gps(subframe.prn),
            tow_seconds: subframe.tow_count * 6,
        });

        match subframe.subframe_id {
            1 => {
                if let Some(clock) = decode_clock(subframe) {
                    events.push(NavToPvt::ClockUpdated {
                        satellite_id: SatelliteId::Gps(subframe.prn),
                        clock: clock.clone(),
                    });
                    self.clock = Some(clock);
                }
            }
            2 => self.part2 = decode_ephemeris_part2(subframe),
            3 => self.part3 = decode_ephemeris_part3(subframe),
            _ => {}
        }

        if let (Some(clock), Some(part2), Some(part3)) =
            (&self.clock, &self.part2, &self.part3)
        {
            if let Some(ephemeris) = combine_ephemeris(clock, part2, part3) {
                let key = (ephemeris.iode, ephemeris.toe_seconds as u32, ephemeris.iodc);
                if self.last_emitted_key != Some(key) {
                    self.last_emitted_key = Some(key);
                    events.push(NavToPvt::EphemerisUpdated {
                        satellite_id: SatelliteId::Gps(subframe.prn),
                        ephemeris,
                    });
                }
            }
        }
        events
    }
}

#[derive(Debug)]
pub struct NavigationChannel {
    pub prn: u8,
    pub bit_sync: GpsBitSync,
    pub lnav: GpsLnavDecoder,
    pending: PendingEphemeris,
}

impl NavigationChannel {
    pub fn new(prn: u8) -> Self {
        Self {
            prn,
            bit_sync: GpsBitSync::new(),
            lnav: GpsLnavDecoder::new(),
            pending: PendingEphemeris::default(),
        }
    }

    pub fn reset(&mut self) {
        self.bit_sync.reset();
        self.lnav.reset();
        self.pending = PendingEphemeris::default();
    }

    fn push_prompt(&mut self, prompt: PromptSample) -> Vec<NavToPvt> {
        let bits = self.bit_sync.push(prompt);
        let mut events = Vec::new();
        for bit in bits {
            if let Some(Ok(subframe)) = self.lnav.push_bit(bit, self.prn) {
                events.extend(self.pending.update(&subframe));
            }
        }
        events
    }
}

pub fn run(
    trk_to_nav: Receiver<TrackToNav>,
    nav_to_pvt: Sender<NavToPvt>,
) -> Result<(), NavigationError> {
    let mut channels: HashMap<u8, NavigationChannel> = HashMap::new();

    while let Ok(message) = trk_to_nav.recv() {
        let channel = channels
            .entry(message.satellite_id.prn())
            .or_insert_with(|| NavigationChannel::new(message.satellite_id.prn()));

        if !message.tracking_locked {
            channel.reset();
            continue;
        }

        let count = message
            .i_prompt
            .len()
            .min(message.sample_idx.len())
            .min(message.q_prompt.len());
        for index in 0..count {
            let prompt = PromptSample {
                i_prompt: message.i_prompt[index],
                sample_index: message.sample_idx[index],
            };
            for event in channel.push_prompt(prompt) {
                nav_to_pvt.send(event)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_independent_per_prn() {
        let mut first = NavigationChannel::new(1);
        let second = NavigationChannel::new(2);
        assert_eq!(first.prn, 1);
        assert_eq!(second.prn, 2);
        first.reset();
        assert_eq!(first.prn, 1);
    }
}