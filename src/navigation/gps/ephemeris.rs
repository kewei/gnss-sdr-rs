use super::lnav::{get_bits, get_signed_bits, GpsSubframe};

#[derive(Debug, Clone, PartialEq)]
pub struct GpsClockParameters {
    pub prn: u8,
    pub week_number_10bit: u16,
    pub l2_code: u8,
    pub l2_p_data_flag: bool,
    pub ura_index: u8,
    pub sv_health: u8,
    pub iodc: u16,
    pub tgd_seconds: f64,
    pub toc_seconds: f64,
    pub af0_seconds: f64,
    pub af1_seconds_per_second: f64,
    pub af2_seconds_per_second2: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpsEphemerisPart2 {
    pub prn: u8,
    pub iode: u8,
    pub crs_m: f64,
    pub delta_n_semicircles_per_second: f64,
    pub m0_semicircles: f64,
    pub cuc_radians: f64,
    pub eccentricity: f64,
    pub cus_radians: f64,
    pub sqrt_a_sqrt_m: f64,
    pub toe_seconds: f64,
    pub fit_interval_flag: bool,
    pub aodo_seconds: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpsEphemerisPart3 {
    pub prn: u8,
    pub iode: u8,
    pub cic_radians: f64,
    pub omega0_semicircles: f64,
    pub cis_radians: f64,
    pub i0_semicircles: f64,
    pub crc_m: f64,
    pub omega_semicircles: f64,
    pub omega_dot_semicircles_per_second: f64,
    pub idot_semicircles_per_second: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GpsEphemeris {
    pub prn: u8,
    pub week_number_10bit: u16,
    pub iodc: u16,
    pub iode: u8,
    pub sv_health: u8,
    pub ura_index: u8,
    pub crs_m: f64,
    pub delta_n_semicircles_per_second: f64,
    pub m0_semicircles: f64,
    pub cuc_radians: f64,
    pub eccentricity: f64,
    pub cus_radians: f64,
    pub sqrt_a_sqrt_m: f64,
    pub toe_seconds: f64,
    pub fit_interval_flag: bool,
    pub aodo_seconds: u16,
    pub cic_radians: f64,
    pub omega0_semicircles: f64,
    pub cis_radians: f64,
    pub i0_semicircles: f64,
    pub crc_m: f64,
    pub omega_semicircles: f64,
    pub omega_dot_semicircles_per_second: f64,
    pub idot_semicircles_per_second: f64,
}

pub fn decode_clock(subframe: &GpsSubframe) -> Option<GpsClockParameters> {
    if subframe.subframe_id != 1 { return None; }
    let w = &subframe.data_words;
    let iodc = ((get_bits(w, 70, 2) << 8) | get_bits(w, 168, 8)) as u16;
    Some(GpsClockParameters {
        prn: subframe.prn,
        week_number_10bit: get_bits(w, 48, 10) as u16,
        l2_code: get_bits(w, 58, 2) as u8,
        ura_index: get_bits(w, 60, 4) as u8,
        sv_health: get_bits(w, 64, 6) as u8,
        iodc,
        l2_p_data_flag: get_bits(w, 72, 1) != 0,
        tgd_seconds: get_signed_bits(w, 160, 8) as f64 * 2_f64.powi(-31),
        toc_seconds: get_bits(w, 176, 16) as f64 * 2_f64.powi(4),
        af2_seconds_per_second2: get_signed_bits(w, 192, 8) as f64 * 2_f64.powi(-55),
        af1_seconds_per_second: get_signed_bits(w, 200, 16) as f64 * 2_f64.powi(-43),
        af0_seconds: get_signed_bits(w, 216, 22) as f64 * 2_f64.powi(-31),
    })
}

pub fn decode_ephemeris_part2(subframe: &GpsSubframe) -> Option<GpsEphemerisPart2> {
    if subframe.subframe_id != 2 { return None; }
    let w = &subframe.data_words;
    Some(GpsEphemerisPart2 {
        prn: subframe.prn,
        iode: get_bits(w, 48, 8) as u8,
        crs_m: get_signed_bits(w, 56, 16) as f64 * 2_f64.powi(-5),
        delta_n_semicircles_per_second: get_signed_bits(w, 72, 16) as f64 * 2_f64.powi(-43),
        m0_semicircles: get_signed_bits(w, 88, 32) as f64 * 2_f64.powi(-31),
        cuc_radians: get_signed_bits(w, 120, 16) as f64 * 2_f64.powi(-29),
        eccentricity: get_bits(w, 136, 32) as f64 * 2_f64.powi(-33),
        cus_radians: get_signed_bits(w, 168, 16) as f64 * 2_f64.powi(-29),
        sqrt_a_sqrt_m: get_bits(w, 184, 32) as f64 * 2_f64.powi(-19),
        toe_seconds: get_bits(w, 216, 16) as f64 * 2_f64.powi(4),
        fit_interval_flag: get_bits(w, 232, 1) != 0,
        aodo_seconds: (get_bits(w, 233, 5) * 900) as u16,
    })
}

pub fn decode_ephemeris_part3(subframe: &GpsSubframe) -> Option<GpsEphemerisPart3> {
    if subframe.subframe_id != 3 { return None; }
    let w = &subframe.data_words;
    Some(GpsEphemerisPart3 {
        prn: subframe.prn,
        cic_radians: get_signed_bits(w, 48, 16) as f64 * 2_f64.powi(-29),
        omega0_semicircles: get_signed_bits(w, 64, 32) as f64 * 2_f64.powi(-31),
        cis_radians: get_signed_bits(w, 96, 16) as f64 * 2_f64.powi(-29),
        i0_semicircles: get_signed_bits(w, 112, 32) as f64 * 2_f64.powi(-31),
        crc_m: get_signed_bits(w, 144, 16) as f64 * 2_f64.powi(-5),
        omega_semicircles: get_signed_bits(w, 160, 32) as f64 * 2_f64.powi(-31),
        omega_dot_semicircles_per_second: get_signed_bits(w, 192, 24) as f64 * 2_f64.powi(-43),
        idot_semicircles_per_second: get_signed_bits(w, 216, 14) as f64 * 2_f64.powi(-43),
        iode: get_bits(w, 230, 8) as u8,
    })
}

pub fn combine_ephemeris(
    clock: &GpsClockParameters,
    part2: &GpsEphemerisPart2,
    part3: &GpsEphemerisPart3,
) -> Option<GpsEphemeris> {
    if clock.prn != part2.prn || clock.prn != part3.prn
        || part2.iode != part3.iode
        || part2.iode != (clock.iodc as u8)
    {
        return None;
    }
    Some(GpsEphemeris {
        prn: clock.prn,
        week_number_10bit: clock.week_number_10bit,
        iodc: clock.iodc,
        iode: part2.iode,
        sv_health: clock.sv_health,
        ura_index: clock.ura_index,
        crs_m: part2.crs_m,
        delta_n_semicircles_per_second: part2.delta_n_semicircles_per_second,
        m0_semicircles: part2.m0_semicircles,
        cuc_radians: part2.cuc_radians,
        eccentricity: part2.eccentricity,
        cus_radians: part2.cus_radians,
        sqrt_a_sqrt_m: part2.sqrt_a_sqrt_m,
        toe_seconds: part2.toe_seconds,
        fit_interval_flag: part2.fit_interval_flag,
        aodo_seconds: part2.aodo_seconds,
        cic_radians: part3.cic_radians,
        omega0_semicircles: part3.omega0_semicircles,
        cis_radians: part3.cis_radians,
        i0_semicircles: part3.i0_semicircles,
        crc_m: part3.crc_m,
        omega_semicircles: part3.omega_semicircles,
        omega_dot_semicircles_per_second: part3.omega_dot_semicircles_per_second,
        idot_semicircles_per_second: part3.idot_semicircles_per_second,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subframe(id: u8, words: [u32; 10]) -> GpsSubframe {
        GpsSubframe { prn: 3, subframe_id: id, tow_count: 100, data_words: words }
    }

    #[test]
    fn decodes_clock_fields_and_signed_scales() {
        let mut words = [0_u32; 10];
        // week=512, l2=2, ura=3, health=4, IODC=0x155
        words[2] = (512 << 14) | (2 << 12) | (3 << 8) | (4 << 2) | 1;
        words[6] = 0x0000_0080; // TGD = -128 in two's complement byte
        words[7] = (0x55 << 16) | 0x1234;
        words[8] = (0xFE << 16) | 0x8001;
        words[9] = 0x20_0000;
        let clock = decode_clock(&subframe(1, words)).unwrap();
        assert_eq!(clock.week_number_10bit, 512);
        assert_eq!(clock.iodc, 0x155);
        assert_eq!(clock.sv_health, 4);
        assert!(clock.tgd_seconds < 0.0);
        assert!(clock.af2_seconds_per_second2 < 0.0);
    }

    #[test]
    fn rejects_mismatched_issue_of_data() {
        let clock = GpsClockParameters {
            prn: 1, week_number_10bit: 1, l2_code: 0, l2_p_data_flag: false,
            ura_index: 0, sv_health: 0, iodc: 7, tgd_seconds: 0.0,
            toc_seconds: 0.0, af0_seconds: 0.0, af1_seconds_per_second: 0.0,
            af2_seconds_per_second2: 0.0,
        };
        let part2 = GpsEphemerisPart2 {
            prn: 1, iode: 6, crs_m: 0.0, delta_n_semicircles_per_second: 0.0,
            m0_semicircles: 0.0, cuc_radians: 0.0, eccentricity: 0.0,
            cus_radians: 0.0, sqrt_a_sqrt_m: 0.0, toe_seconds: 0.0,
            fit_interval_flag: false, aodo_seconds: 0,
        };
        let part3 = GpsEphemerisPart3 {
            prn: 1, iode: 6, cic_radians: 0.0, omega0_semicircles: 0.0,
            cis_radians: 0.0, i0_semicircles: 0.0, crc_m: 0.0,
            omega_semicircles: 0.0, omega_dot_semicircles_per_second: 0.0,
            idot_semicircles_per_second: 0.0,
        };
        assert!(combine_ephemeris(&clock, &part2, &part3).is_none());
    }
}
