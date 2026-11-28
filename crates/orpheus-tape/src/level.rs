//! Short-term level: the RMS of 20 ms windows (05 §7.3.1 "the quietest
//! point (short-term RMS minimum over 20 ms windows)"), as one byte per
//! window in half-decibel steps above −120 dBFS.

/// Window length.
pub const WINDOW_MS: u32 = 20;

/// A window's level: half-dB steps above −120 dBFS (0: −120 dBFS or
/// less, 240: 0 dBFS, a full-scale square wave).
pub type Level = u8;

/// Level of `db` dBFS.
#[must_use]
pub const fn of_db(db: i32) -> Level {
    let v = (db + 120) * 2;
    if v < 0 {
        0
    } else if v > 240 {
        240
    } else {
        v as u8
    }
}

/// dBFS of a level (rounded down to the half-dB step).
#[must_use]
pub const fn db_of(l: Level) -> i32 {
    l as i32 / 2 - 120
}

/// log₂(x) in Q8 for `x ≥ 1` (a mantissa curve fit good to ±0.01).
fn log2_q8(x: u64) -> i64 {
    if x == 0 {
        return 0;
    }
    let msb = 63 - i64::from(x.leading_zeros());
    let m = if msb >= 16 { x >> (msb - 16) } else { x << (16 - msb) } as i64;
    let f = m - 65_536;
    let corr = f * (65_536 - f) / 65_536 * 22_282 / 65_536;
    msb * 256 + (f + corr) / 256
}

/// Level of a mean square of 16-bit samples: 10·log₁₀(ms / 32768²) dB.
#[must_use]
pub fn of_mean_square(ms: u64) -> Level {
    if ms == 0 {
        return 0;
    }
    // 10·log10(ms) − 10·log10(2^30) = 3.0103 · (log2 ms − 30); in half dB
    // steps: 6.0206 · (log2 ms − 30) + 240.
    let l = log2_q8(ms) - 30 * 256;
    let half_db = l * 60_206 / 2_560_000;
    (half_db + 240).clamp(0, 240) as Level
}

/// Windows of interleaved 16-bit samples → one [`Level`] per window.
#[derive(Clone, Copy, Debug)]
pub struct Meter {
    /// Samples per window (frames × channels).
    per: u32,
    acc: u64,
    n: u32,
}

impl Meter {
    #[must_use]
    pub fn new(rate: u32, channels: u8) -> Meter {
        Meter { per: rate / (1000 / WINDOW_MS) * u32::from(channels.max(1)), acc: 0, n: 0 }
    }

    /// Frames per window at `rate`.
    #[must_use]
    pub const fn window_frames(rate: u32) -> u32 {
        rate / (1000 / WINDOW_MS)
    }

    /// Take `pcm`; `out` gets each window that completes.
    pub fn push(&mut self, pcm: &[i16], mut out: impl FnMut(Level)) {
        for &s in pcm {
            let v = i64::from(s);
            self.acc += (v * v) as u64;
            self.n += 1;
            if self.n == self.per {
                out(of_mean_square(self.acc / u64::from(self.per)));
                self.acc = 0;
                self.n = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn levels_of_known_signals() {
        // Full-scale square wave: 0 dBFS.
        assert_eq!(of_mean_square(32_768 * 32_768), 240);
        // Half amplitude: −6.02 dB → 228 (half-dB steps, rounded down).
        let l = of_mean_square(16_384 * 16_384);
        assert!((227..=228).contains(&l), "{l}");
        // A sine of amplitude A has RMS A/√2: −3 dB below the square.
        let mut m = Meter::new(48_000, 1);
        let mut got = std::vec::Vec::new();
        let pcm: std::vec::Vec<i16> =
            (0..960).map(|i| (10_000.0 * (f64::from(i) * 0.1).sin()) as i16).collect();
        m.push(&pcm, |l| got.push(l));
        assert_eq!(got.len(), 1);
        let want = (20.0 * (10_000.0 / 2f64.sqrt() / 32_768.0).log10() + 120.0) * 2.0;
        assert!((f64::from(got[0]) - want).abs() <= 1.5, "{} vs {want}", got[0]);
        assert_eq!(of_mean_square(0), 0);
        assert_eq!(of_db(-45), 150);
        assert_eq!(db_of(of_db(-45)), -45);
    }
}
