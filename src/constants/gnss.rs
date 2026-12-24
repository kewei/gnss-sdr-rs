#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GnssSystem {
    Gps,
    Galileo,
    BeiDou,
    Glonass,
    QZSS,
    IRNSS,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SatelliteId {
    Gps(u8),
    Galileo(u8),
    BeiDou(u8),
    Glonass(u8),
}

impl SatelliteId {
    pub fn prn(&self) -> u8 {
        match self {
            Self::Gps(id)
            | Self::Galileo(id)
            | Self::BeiDou(id)
            | Self::Glonass(id) => *id,
        }
    }

    pub fn system(&self) -> GnssSystem {
        match self {
            Self::Gps(_) => GnssSystem::Gps,
            Self::Galileo(_) => GnssSystem::Galileo,
            Self::BeiDou(_) => GnssSystem::BeiDou,
            Self::Glonass(_) => GnssSystem::Glonass,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GnssSignal {
    // GPS
    GpsL1Ca,
    GpsL2C,
    GpsL5,

    // Galileo
    GalileoE1,
    GalileoE5a,
    GalileoE5b,

    // BeiDou
    BeiDouB1I,
    BeiDouB1C,
    BeiDouB2a,
    BeiDouB2b,

    // GLONASS
    GlonassL1Ca,
    GlonassL2Ca,
}

#[derive(Debug, Clone, Copy)]
pub struct GnssTime {
    pub system: GnssSystem,
    pub week_number: Option<u16>,
    pub tow_seconds: f64,
}