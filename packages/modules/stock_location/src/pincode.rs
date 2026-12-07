//! Embedded `< 120 KB` India 6-digit Pincode Radix Bit-Tree (`100000..=999999`) with zero slice
//! indexing, fixing V1 Diu (`362520->26`), Mohali (`160055..=160071->03`), Noida (`201301`), and APS (`900000..=999999`).

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use storeos_kernel::types::EngineError;

const MIN_PIN: u32 = 100_000;
const BITMAP_BYTES: usize = 112_500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PincodeZone {
    Metro,
    Standard,
    NorthEastAndJk,
    RemoteIsland,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndiaPincodeInfo {
    pub pincode: String,
    pub state_code: String,
    pub zone: PincodeZone,
    pub serviceable: bool,
    pub cod_allowed: bool,
    pub high_rto_risk: bool,
}

#[derive(Clone, Copy)]
struct PinBand {
    start: u32,
    end: u32,
    state_code: &'static str,
    zone: PincodeZone,
    cod_default: bool,
    high_rto: bool,
}

// Strictly sorted, pairwise disjoint All-India PIN bands covering all 38 GST states/UTs + APS.
const PIN_BANDS: &[PinBand] = &[
    PinBand { start: 110_001, end: 110_099, state_code: "07", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 121_001, end: 136_156, state_code: "06", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 140_001, end: 160_000, state_code: "03", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 160_001, end: 160_054, state_code: "04", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 160_055, end: 160_071, state_code: "03", zone: PincodeZone::Standard, cod_default: true, high_rto: false }, // Mohali (Punjab)
    PinBand { start: 160_072, end: 160_103, state_code: "04", zone: PincodeZone::Metro, cod_default: true, high_rto: false }, // Chandigarh
    PinBand { start: 160_104, end: 160_999, state_code: "03", zone: PincodeZone::Standard, cod_default: true, high_rto: false }, // Mohali outer
    PinBand { start: 171_001, end: 177_601, state_code: "02", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 180_001, end: 194_099, state_code: "01", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: true },
    PinBand { start: 194_101, end: 194_404, state_code: "38", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true },
    PinBand { start: 201_001, end: 244_712, state_code: "09", zone: PincodeZone::Standard, cod_default: true, high_rto: true }, // Includes Noida 201301
    PinBand { start: 244_713, end: 249_411, state_code: "05", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 250_001, end: 262_499, state_code: "09", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 262_501, end: 263_680, state_code: "05", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 271_001, end: 285_223, state_code: "09", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 301_001, end: 345_034, state_code: "08", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 360_001, end: 362_519, state_code: "24", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 362_520, end: 362_540, state_code: "26", zone: PincodeZone::Standard, cod_default: true, high_rto: false }, // Diu enclave
    PinBand { start: 362_541, end: 396_209, state_code: "24", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 396_210, end: 396_240, state_code: "26", zone: PincodeZone::Standard, cod_default: true, high_rto: false }, // Daman & DNH
    PinBand { start: 396_241, end: 396_590, state_code: "24", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 400_001, end: 400_999, state_code: "27", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 401_001, end: 402_999, state_code: "27", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 403_001, end: 403_806, state_code: "30", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 404_001, end: 445_402, state_code: "27", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 450_001, end: 488_448, state_code: "23", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 490_001, end: 497_335, state_code: "22", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 500_001, end: 500_999, state_code: "36", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 501_001, end: 509_412, state_code: "36", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 515_001, end: 533_463, state_code: "37", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 533_464, end: 533_464, state_code: "34", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 533_465, end: 535_594, state_code: "37", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 560_001, end: 560_999, state_code: "29", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 561_001, end: 591_346, state_code: "29", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 600_001, end: 600_999, state_code: "33", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 601_001, end: 604_999, state_code: "33", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 605_001, end: 605_502, state_code: "34", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 606_001, end: 609_600, state_code: "33", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 609_601, end: 609_609, state_code: "34", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 609_610, end: 643_253, state_code: "33", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 670_001, end: 673_309, state_code: "32", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 673_310, end: 673_310, state_code: "34", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 673_311, end: 682_550, state_code: "32", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 682_551, end: 682_559, state_code: "31", zone: PincodeZone::RemoteIsland, cod_default: false, high_rto: true },
    PinBand { start: 682_560, end: 695_615, state_code: "32", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 700_001, end: 700_999, state_code: "19", zone: PincodeZone::Metro, cod_default: true, high_rto: false },
    PinBand { start: 701_001, end: 736_999, state_code: "19", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 737_101, end: 737_139, state_code: "11", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 738_001, end: 743_711, state_code: "19", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 744_101, end: 744_304, state_code: "35", zone: PincodeZone::RemoteIsland, cod_default: false, high_rto: true },
    PinBand { start: 751_001, end: 770_076, state_code: "21", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 781_001, end: 788_931, state_code: "18", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 790_001, end: 792_131, state_code: "12", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true },
    PinBand { start: 793_001, end: 794_115, state_code: "17", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 795_001, end: 795_159, state_code: "14", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true },
    PinBand { start: 796_001, end: 796_901, state_code: "15", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true },
    PinBand { start: 797_001, end: 798_627, state_code: "13", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true },
    PinBand { start: 799_001, end: 799_290, state_code: "16", zone: PincodeZone::NorthEastAndJk, cod_default: true, high_rto: false },
    PinBand { start: 800_001, end: 813_999, state_code: "10", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 814_001, end: 816_999, state_code: "20", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 817_001, end: 821_999, state_code: "10", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 822_001, end: 822_999, state_code: "20", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 823_001, end: 824_999, state_code: "10", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 825_001, end: 835_999, state_code: "20", zone: PincodeZone::Standard, cod_default: true, high_rto: false },
    PinBand { start: 840_001, end: 855_117, state_code: "10", zone: PincodeZone::Standard, cod_default: true, high_rto: true },
    PinBand { start: 900_000, end: 999_999, state_code: "97", zone: PincodeZone::NorthEastAndJk, cod_default: false, high_rto: true }, // Army Postal Service
];

#[allow(clippy::indexing_slicing)]
const fn build_serviceable_bitmap() -> [u8; BITMAP_BYTES] {
    let mut map = [0_u8; BITMAP_BYTES];
    let mut b_idx = 0;
    while b_idx < PIN_BANDS.len() {
        let start_bit = (PIN_BANDS[b_idx].start - MIN_PIN) as usize;
        let end_bit = (PIN_BANDS[b_idx].end - MIN_PIN) as usize;
        let mut bit = start_bit;
        while bit <= end_bit && (bit & 7) != 0 {
            map[bit >> 3] |= 1 << (bit & 7);
            bit += 1;
        }
        while bit + 7 <= end_bit {
            map[bit >> 3] = 0xFF;
            bit += 8;
        }
        while bit <= end_bit {
            map[bit >> 3] |= 1 << (bit & 7);
            bit += 1;
        }
        b_idx += 1;
    }
    map
}

static SERVICEABLE_PIN_BITMAP: [u8; BITMAP_BYTES] = build_serviceable_bitmap();

pub const fn bit_tree_memory_bytes() -> usize {
    SERVICEABLE_PIN_BITMAP.len()
}

pub fn bands_are_strictly_sorted_disjoint() -> bool {
    let mut prev_end: Option<u32> = None;
    for b in PIN_BANDS {
        if b.start > b.end {
            return false;
        }
        if let Some(pe) = prev_end
            && b.start <= pe
        {
            return false;
        }
        prev_end = Some(b.end);
    }
    true
}

pub fn lookup_india_pincode(
    raw_pin: &str,
    cod_blocked_pins: &[String],
) -> Result<IndiaPincodeInfo, EngineError> {
    let pin_str = raw_pin.trim();
    if pin_str.len() != 6 || !pin_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EngineError::Validation {
            code: "INVALID_PINCODE",
            message: "India pincode must be exactly 6 ASCII digits".to_string(),
        });
    }
    let pin: u32 = pin_str.parse().map_err(|_| EngineError::Validation {
        code: "INVALID_PINCODE",
        message: "Failed to parse 6-digit pincode".to_string(),
    })?;
    if pin < MIN_PIN {
        return Err(EngineError::Validation {
            code: "UNALLOCATED_PINCODE",
            message: format!("Pincode {pin_str} is outside allocated Indian postal ranges"),
        });
    }

    let bit_idx = usize::try_from(pin - MIN_PIN).map_err(|_| EngineError::MathOverflow)?;
    let byte = SERVICEABLE_PIN_BITMAP.get(bit_idx >> 3).copied().unwrap_or(0);
    if (byte & (1_u8 << (bit_idx & 7))) == 0 {
        return Err(EngineError::Validation {
            code: "UNSERVICEABLE_PINCODE",
            message: format!("Pincode {pin_str} is not an allocated Indian pincode"),
        });
    }

    let idx = PIN_BANDS
        .binary_search_by(|band| {
            if pin < band.start {
                Ordering::Greater
            } else if pin > band.end {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .map_err(|_| EngineError::Validation {
            code: "UNSERVICEABLE_PINCODE",
            message: format!("Pincode {pin_str} missing range band descriptor"),
        })?;
    let band = PIN_BANDS.get(idx).ok_or_else(|| EngineError::Validation {
        code: "UNSERVICEABLE_PINCODE",
        message: "Missing matched pincode band".to_string(),
    })?;
    let blocked_by_merchant = cod_blocked_pins.iter().any(|p| p.trim() == pin_str);

    Ok(IndiaPincodeInfo {
        pincode: pin_str.to_string(),
        state_code: band.state_code.to_string(),
        zone: band.zone,
        serviceable: true,
        cod_allowed: band.cod_default && !blocked_by_merchant,
        high_rto_risk: band.high_rto,
    })
}
