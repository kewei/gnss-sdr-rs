const WORD_BITS: usize = 30;
const SUBFRAME_BITS: usize = 300;
const PREAMBLE: u8 = 0x8B;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LnavWord {
    /// The 24 de-whitened data bits D1..D24, MSB first.
    pub data: u32,
    /// The transmitted parity bits D25..D30.
    pub parity: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpsSubframe {
    pub prn: u8,
    pub subframe_id: u8,
    /// HOW time-of-week count, in units of 6 seconds.
    pub tow_count: u32,
    /// The ten decoded words. Each value contains D1..D24 in its low 24 bits.
    pub data_words: [u32; 10],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LnavError {
    InvalidSubframeId,
    InvalidTowCount,
    ParityFailure,
}

#[derive(Debug, Clone)]
pub struct GpsLnavDecoder {
    bits: Vec<u8>,
    previous_d29: Option<u8>,
    previous_d30: Option<u8>,
}

impl Default for GpsLnavDecoder {
    fn default() -> Self { Self::new() }
}

impl GpsLnavDecoder {
    pub fn new() -> Self {
        Self { bits: Vec::with_capacity(SUBFRAME_BITS), previous_d29: None, previous_d30: None }
    }

    pub fn reset(&mut self) {
        self.bits.clear();
        self.previous_d29 = None;
        self.previous_d30 = None;
    }

    /// Push one hard navigation bit. A decoded subframe is returned when a
    /// complete, parity-valid 300-bit frame has been received.
    pub fn push_bit(&mut self, bit: u8, prn: u8) -> Option<Result<GpsSubframe, LnavError>> {
        self.bits.push(bit & 1);
        if self.bits.len() < SUBFRAME_BITS { return None; }

        // The stream is kept aligned. If parity fails, slide by one bit and 
        // reacquire the TLM preamble rather than losing 6 seconds.
        let preamble = bits_to_u8(&self.bits[0..8]);
        if preamble != PREAMBLE && preamble != (!PREAMBLE) {
            self.bits.remove(0);
            return None;
        }

        let frame: Vec<u8> = self.bits[..SUBFRAME_BITS].to_vec();
        match self.decode_frame(&frame, prn) {
            Ok(subframe) => {
                self.bits.drain(..SUBFRAME_BITS);
                Some(Ok(subframe))
            }
            Err(LnavError::ParityFailure) => {
                self.bits.remove(0);
                // The ending D29*/D30* state of a failed frame is not
                // trustworthy. Reacquire the state at the next valid frame.
                self.previous_d29 = None;
                self.previous_d30 = None;
                Some(Err(LnavError::ParityFailure))
            }
            Err(error) => {
                self.bits.drain(..SUBFRAME_BITS);
                Some(Err(error))
            }
        }
    }

    fn decode_frame(&mut self, bits: &[u8], prn: u8) -> Result<GpsSubframe, LnavError> {
        // At cold start the previous word's D29*/D30* are unknown. Try all
        // four legal states for word 1; parity then determines the chain.
        let starts: Vec<(u8, u8)> = match (self.previous_d29, self.previous_d30) {
            (Some(a), Some(b)) => vec![(a, b)],
            _ => vec![(0, 0), (0, 1), (1, 0), (1, 1)],
        };
        let mut decoded = None;
        // The receiver's carrier phase may be 180 degrees from the nominal
        // convention. Test both bit polarities; parity selects the valid one.
        for invert_stream in [false, true] {
            for (d29, d30) in starts.iter().copied() {
                let mut candidate = [0_u32; 10];
                let mut state = (d29, d30);
                let mut valid = true;
                for i in 0..10 {
                    let mut word_bits = bits[i * WORD_BITS..(i + 1) * WORD_BITS].to_vec();
                    if invert_stream {
                        for bit in &mut word_bits { *bit ^= 1; }
                    }
                    match decode_word(&word_bits, state.0, state.1) {
                        Some((data, next_state)) => {
                            candidate[i] = data;
                            state = next_state;
                        }
                        None => { valid = false; break; }
                    }
                }
                if valid {
                    decoded = Some((candidate, state));
                    break;
                }
            }
            if decoded.is_some() { break; }
        }
        let Some((candidate, state)) = decoded else { return Err(LnavError::ParityFailure); };
        let words = candidate;
        self.previous_d29 = Some(state.0);
        self.previous_d30 = Some(state.1);

        let how = words[1];
        let tow_count = (how >> 7) & 0x1_FFFF;
        let subframe_id = ((how >> 2) & 0x7) as u8;
        if !(1..=5).contains(&subframe_id) { return Err(LnavError::InvalidSubframeId); }
        if tow_count >= 100_800 { return Err(LnavError::InvalidTowCount); }
        Ok(GpsSubframe { prn, subframe_id, tow_count, data_words: words })
    }
}

/// Validate and decode one transmitted 30-bit LNAV word. The D1..D24 data
/// field is inverted when the previous word's D30* is one.
pub fn decode_word(bits: &[u8], previous_d29: u8, previous_d30: u8) -> Option<(u32, (u8, u8))> {
    if bits.len() != WORD_BITS { return None; }
    let mut raw = 0_u32;
    for &bit in bits { raw = (raw << 1) | u32::from(bit & 1); }
    let transmitted_data = raw >> 6;
    let parity = (raw & 0x3F) as u8;
    let data = if previous_d30 != 0 { transmitted_data ^ 0xFF_FFFF } else { transmitted_data };
    let expected = compute_parity(data, previous_d29, previous_d30);
    if expected != parity { return None; }
    Some((data, (((parity >> 1) & 1), (parity & 1))))
}

/// GPS LNAV parity equations. `data` is D1..D24 with D1 in bit 23.
pub fn compute_parity(data: u32, d29_star: u8, d30_star: u8) -> u8 {
    let d = |n: u8| -> u8 { ((data >> (24 - n)) & 1) as u8 };
    let p25 = d29_star ^ d(1)^d(2)^d(3)^d(5)^d(6)^d(10)^d(11)^d(12)^d(13)^d(14)^d(17)^d(18)^d(20)^d(23);
    let p26 = d30_star ^ d(2)^d(3)^d(4)^d(6)^d(7)^d(11)^d(12)^d(13)^d(14)^d(15)^d(18)^d(19)^d(21)^d(24);
    let p27 = d29_star ^ d(1)^d(3)^d(4)^d(5)^d(7)^d(8)^d(12)^d(13)^d(14)^d(15)^d(16)^d(19)^d(20)^d(22);
    let p28 = d30_star ^ d(2)^d(4)^d(5)^d(6)^d(8)^d(9)^d(13)^d(14)^d(15)^d(16)^d(17)^d(20)^d(21)^d(23);
    let p29 = d30_star ^ d(1)^d(3)^d(5)^d(6)^d(7)^d(9)^d(10)^d(14)^d(15)^d(16)^d(17)^d(18)^d(21)^d(22)^d(24);
    let p30 = d29_star ^ d(3)^d(5)^d(6)^d(8)^d(9)^d(10)^d(11)^d(13)^d(15)^d(19)^d(22)^d(23)^d(24);
    (p25 << 5) | (p26 << 4) | (p27 << 3) | (p28 << 2) | (p29 << 1) | p30
}

fn bits_to_u8(bits: &[u8]) -> u8 { bits.iter().fold(0, |v, b| (v << 1) | (b & 1)) }

/// `start` is a zero-based bit offset from the beginning of the concatenated 240 data bits.
pub fn get_bits(words: &[u32; 10], start: usize, len: usize) -> u64 {
    assert!(len <= 64 && start + len <= 240);
    let mut value = 0_u64;
    for offset in start..start + len {
        let word = words[offset / 24];
        let bit = (word >> (23 - (offset % 24))) & 1;
        value = (value << 1) | u64::from(bit);
    }
    value
}

/// Sign-extend a two's-complement field of at most 64 bits.
pub fn get_signed_bits(words: &[u32; 10], start: usize, len: usize) -> i64 {
    let value = get_bits(words, start, len);
    if len == 64 { value as i64 }
    else if value & (1_u64 << (len - 1)) != 0 { (value as i64) - (1_i64 << len) }
    else { value as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_extraction_crosses_word_boundary() {
        let words = [0xA5A5A5; 10];
        assert_eq!(get_bits(&words, 0, 8), 0xA5);
        assert_eq!(get_signed_bits(&words, 0, 8), -91);
    }

    #[test]
    fn parity_changes_with_previous_word_state() {
        let data = 0x8B00_00;
        assert_ne!(compute_parity(data, 0, 0), compute_parity(data, 1, 0));
        assert_ne!(compute_parity(data, 0, 0), compute_parity(data, 0, 1));
    }
    fn encode_word(data: u32, previous_d29: u8, previous_d30: u8) -> (Vec<u8>, (u8, u8)) {
        let parity = compute_parity(data, previous_d29, previous_d30);
        let transmitted_data = if previous_d30 != 0 { data ^ 0xFF_FFFF } else { data };
        let raw = (transmitted_data << 6) | parity as u32;
        let bits = (0..30).rev().map(|shift| ((raw >> shift) & 1) as u8).collect();
        (bits, ((parity >> 1) & 1, parity & 1))
    }

    fn make_test_subframe(invert_stream: bool, initial_d29: u8, initial_d30: u8) -> Vec<u8> {
        let mut words = [0_u32; 10];
        words[0] = 0x8B00_00;
        // HOW: TOW count 12345 and subframe ID 1.
        words[1] = (12_345 << 7) | (1 << 2);
        for (index, word) in words.iter_mut().enumerate().skip(2) {
            *word = (0x123456_u32 ^ (index as u32 * 0x010101)) & 0xFF_FFFF;
        }
        let mut bits = Vec::with_capacity(300);
        let mut state = (initial_d29, initial_d30);
        for data in words {
            let (mut word_bits, next_state) = encode_word(data, state.0, state.1);
            bits.append(&mut word_bits);
            state = next_state;
        }
        if invert_stream {
            for bit in &mut bits { *bit ^= 1; }
        }
        bits
    }

    #[test]
    fn decodes_parity_valid_subframe() {
        let mut decoder = GpsLnavDecoder::new();
        let mut decoded = None;
        for bit in make_test_subframe(false, 0, 0) {
            if let Some(result) = decoder.push_bit(bit, 7) { decoded = Some(result); }
        }
        let subframe = decoded.unwrap().unwrap();
        assert_eq!(subframe.prn, 7);
        assert_eq!(subframe.subframe_id, 1);
        assert_eq!(subframe.tow_count, 12_345);
    }

    #[test]
    fn resolves_inverted_carrier_polarity_using_parity() {
        let mut decoder = GpsLnavDecoder::new();
        let mut decoded = None;
        for bit in make_test_subframe(true, 1, 1) {
            if let Some(result) = decoder.push_bit(bit, 11) { decoded = Some(result); }
        }
        let subframe = decoded.unwrap().unwrap();
        assert_eq!(subframe.prn, 11);
        assert_eq!(subframe.subframe_id, 1);
    }

}
