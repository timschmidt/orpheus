//! The FM capture's front end (AU-13b): the ADC's gains for the tuner's
//! input chosen from the tuner's volume, so that a recording of the radio
//! sits at the same level whatever the listening volume.
//!
//! The tuner's analogue output feeds both the headphone amplifier (the
//! bypass) and the ADC's AUX1 input, and its own volume (register 05h,
//! 0–15, paired with the amplifier gain by `orpheus_fm::volume`) scales
//! both. The vendor's FM preset (AUX1 6 kΩ, preamp index 10, digital step
//! 25 — the line-in's, the FM one is not in its table) is ≈ 17 dB too hot
//! at the default volume: 59–74 % of the samples at full scale, the ADC's
//! own words saturated (`0x7FFFC000`), at every tuner volume from 1 up
//! (measured on the player 2026-11-29; 01-hardware §9).
//!
//! The gains are the ATJ2157 ADC's codes (datasheet §8.2.6.15/18):
//! AUX1 input resistor (`AUX_CTL[9:8]`: 0 120 kΩ, 1 60 kΩ, 2 30 kΩ, 3
//! 6 kΩ), preamp feedback index (`CTL[11:8]`, 0–15) and digital fine gain
//! (`CHn_DIGCTL[6:0]`, 0.526 dB a step, 0–59).

/// A fully modulated station's peak (dBFS × 10) at the ADC with the
/// reference front end (AUX1 60 kΩ, preamp index 0, digital 0), by tuner
/// volume 0–15. Measured on the player 2026-11-29 (92.9 MHz, rssi 70,
/// stereo; 4 s per UI volume step, the peak over each): FM broadcast is
/// peak-limited, so the peak over a few seconds is the station's 100 %
/// modulation. Volume 10 is not in the vendor's volume table
/// (interpolated); 0 is the tuner muted (taken as 1).
pub const PEAK_REF_DB10: [i16; 16] =
    [-382, -382, -300, -287, -278, -254, -243, -226, -215, -199, -196, -192, -183, -180, -173, -170];

/// Gain of each AUX1 input resistor code against 60 kΩ (dB × 10), measured
/// with the preamp at index 0 (the datasheet's columns say −6 / 0 / +6 /
/// +20 dB: the 6 kΩ input loads the tuner's output, +10 dB measured).
pub const IRS_DB10: [i16; 4] = [-56, 0, 50, 150];

/// Preamp gain of each feedback index against index 0 (dB × 10), the same
/// in every input-resistor column of the datasheet's table (§8.2.6.18);
/// index 8 measured +12.8 dB at 30 kΩ.
pub const PG_DB10: [i16; 16] = [0, 30, 60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190];

/// The digital gain's step (dB × 1000).
pub const DIGITAL_STEP_MDB: i32 = 526;
/// The digital gain's largest step.
pub const DIGITAL_MAX: u8 = 59;

/// Where a fully modulated station's peaks are put (dBFS × 10, by the
/// tables): ≈ 6 dB of headroom on the player (the first build, aimed at
/// −6.0, measured −4.2…−6.2 over all 30 volume steps) for a station that
/// modulates harder; music then at about −16 dBFS RMS (the 92.9 MHz
/// programme's crest factor is ≈ 10 dB).
pub const TARGET_PEAK_DB10: i16 = -70;

/// The AUX1 input resistor used whenever the gain allows: 30 kΩ, the
/// line input's (the vendor's 6 kΩ loads the tuner).
pub const IRS_30K: u8 = 2;

/// The ADC front end for the tuner's input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrontEnd {
    /// AUX1 input resistor code (`AUX_CTL[9:8]`).
    pub irs: u8,
    /// Preamp feedback index (`CTL[11:8]`).
    pub analog: u8,
    /// Digital fine gain step (`CHn_DIGCTL[6:0]`).
    pub digital: u8,
}

/// The three tables in one 72-byte static, read at run time: as arrays of
/// 32 and 8 bytes the compiler puts them in the mergeable constant pools
/// (`.rodata.cst32`, `.cst8`), which the firmware keeps resident (+72 B
/// resident, a 256-B step of the stack margin; 02 §3.4).
struct Tables {
    peak: [i16; 16],
    irs: [i16; 4],
    pg: [i16; 16],
}

static TABLES: Tables = Tables { peak: PEAK_REF_DB10, irs: IRS_DB10, pg: PG_DB10 };

fn irs_db10(code: u8) -> i32 {
    TABLES.irs.get(usize::from(code)).map_or(0, |&v| i32::from(v))
}

fn pg_db10(index: u8) -> i32 {
    TABLES.pg.get(usize::from(index)).map_or(0, |&v| i32::from(v))
}

impl FrontEnd {
    /// The vendor's FM preset (the front end before AU-13b).
    pub const VENDOR: FrontEnd = FrontEnd { irs: 3, analog: 10, digital: 25 };

    /// The front end's gain against the reference (dB × 10).
    #[must_use]
    pub fn gain_db10(self) -> i32 {
        irs_db10(self.irs) + pg_db10(self.analog) + (i32::from(self.digital) * DIGITAL_STEP_MDB + 50) / 100
    }

    /// A fully modulated station's peak with this front end at tuner
    /// volume `vol` (dBFS × 10; above 0 is clipping).
    #[must_use]
    pub fn peak_db10(self, vol: u8) -> i32 {
        i32::from(ref_peak(vol)) + self.gain_db10()
    }
}

fn ref_peak(vol: u8) -> i16 {
    TABLES.peak[usize::from(vol.clamp(1, 15))]
}

/// The front end for tuner volume `vol` (0–15; 0, muted, as 1) with the
/// user's gain offset `offset_db` (the recorder's input gain, 0 for the
/// radio's tape): a fully modulated station's peaks at
/// [`TARGET_PEAK_DB10`] + the offset, as far as the gains reach.
#[must_use]
pub fn front_end(vol: u8, offset_db: i8) -> FrontEnd {
    let want = i32::from(TARGET_PEAK_DB10) + i32::from(offset_db) * 10 - i32::from(ref_peak(vol));
    // The largest input resistor gain that does not overshoot, 30 kΩ at
    // most (the 6 kΩ input is not needed: the preamp and digital gains
    // reach +50 dB above 30 kΩ).
    let irs = (0..=IRS_30K).rev().find(|&c| irs_db10(c) <= want).unwrap_or(0);
    let left = want - irs_db10(irs);
    let analog = (0..16u8).rev().find(|&i| pg_db10(i) <= left).unwrap_or(0);
    let left = left - pg_db10(analog);
    let digital = ((left * 100 + DIGITAL_STEP_MDB / 2) / DIGITAL_STEP_MDB).clamp(0, i32::from(DIGITAL_MAX));
    FrontEnd { irs, analog, digital: digital as u8 }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression (AU-13b, 2026-11-29): FM recordings clipped — the radio
    /// tape's songs and a plain `rec start fm wav` had 59–74 % of their
    /// samples at full scale (RMS −1 dBFS) at every tuner volume. The
    /// capture used the vendor's preset, AUX1 6 kΩ, preamp index 10,
    /// digital 25: a fully modulated station's peak at +16.8 dBFS at the
    /// default volume (UI 12, tuner 5). The front end now follows the
    /// tuner's volume and keeps the peaks 6 dB below full scale.
    #[test]
    fn regress_fm_capture_peaks_below_full_scale_at_every_tuner_volume() {
        // The old preset clipped at every audible volume.
        for vol in 1..=15 {
            assert!(FrontEnd::VENDOR.peak_db10(vol) > 0, "vendor preset at volume {vol}");
        }
        assert_eq!(FrontEnd::VENDOR.peak_db10(5), 168);
        for vol in 0..=15 {
            let fe = front_end(vol, 0);
            let p = fe.peak_db10(vol);
            assert!((-76..=-64).contains(&p), "volume {vol}: {fe:?} peak {p}");
            assert!(fe.irs <= IRS_30K, "the 6 kΩ input is not used");
        }
    }

    #[test]
    fn default_volume_front_end() {
        // UI volume 12 → tuner 5: 30 kΩ, preamp index 9, one digital step.
        assert_eq!(front_end(5, 0), FrontEnd { irs: 2, analog: 9, digital: 1 });
        // The quietest and loudest volumes still reach the target.
        assert_eq!(front_end(1, 0), FrontEnd { irs: 2, analog: 15, digital: 14 });
        assert_eq!(front_end(15, 0), FrontEnd { irs: 2, analog: 1, digital: 4 });
    }

    #[test]
    fn offset_moves_the_level() {
        for vol in 1..=15 {
            let base = front_end(vol, 0).peak_db10(vol);
            let up = front_end(vol, 6).peak_db10(vol);
            assert!((up - base - 60).abs() <= 6, "volume {vol}: +6 dB gave {}", up - base);
            let down = front_end(vol, -10).peak_db10(vol);
            assert!(down < base - 80, "volume {vol}: −10 dB gave {}", down - base);
        }
        // Far below the gains' reach: the lowest front end.
        assert_eq!(front_end(15, -60), FrontEnd { irs: 0, analog: 0, digital: 0 });
        assert_eq!(front_end(1, 60).digital, DIGITAL_MAX);
    }

    #[test]
    fn tables_are_ordered() {
        assert!(PEAK_REF_DB10[1..].windows(2).all(|w| w[0] <= w[1]));
        assert!(IRS_DB10.windows(2).all(|w| w[0] < w[1]));
        assert!(PG_DB10.windows(2).all(|w| w[0] < w[1]));
    }
}
