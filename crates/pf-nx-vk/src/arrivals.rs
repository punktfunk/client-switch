//! Where in the refresh the latency intent's pictures arrive, for `present[10s]`.
//!
//! A picture that lands just after the take waits a whole refresh, and the one after it lands
//! before the next take: the slot then holds two and shows them a refresh apart. The host's frame
//! clock and the panel's drift apart, so the arrivals walk through the refresh. While their band
//! straddles the take, a second picture often waits and each is shown a refresh late.
//!
//! The band is reported and nothing steers by it: the log shows a crossing beside what the slot
//! made of it.

use std::time::{Duration, Instant};

/// Arrivals the band is read over: about two seconds at 60 pictures a second.
const ARRIVALS: usize = 128;
/// Arrivals between looks at the band: about a second.
const EVERY: usize = 60;
/// Arrivals the band holds, in percent of the window; the rest are a late burst it lets go.
const BAND_PCT: usize = 98;

pub(crate) struct Arrivals {
    /// Each arrival's place in the refresh, µs after the vblank, the last [`ARRIVALS`].
    phases: [u32; ARRIVALS],
    n: usize,
    /// Arrivals since the last look.
    since: usize,
    /// The band at the last look.
    band: Option<Band>,
}

/// A band of arrivals, in µs: its centre and how wide it runs.
#[derive(Clone, Copy, Debug)]
struct Band {
    centre: u64,
    width: u64,
}

impl Arrivals {
    pub fn new() -> Self {
        Self {
            phases: [0; ARRIVALS],
            n: 0,
            since: 0,
            band: None,
        }
    }

    /// Forgets the arrivals: a new stream, a new host clock.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Notes `arrivals` against the vblank at `vblank`, `period` apart, and reads the band again
    /// every [`EVERY`] of them.
    pub fn note(&mut self, vblank: Instant, period: Duration, arrivals: &[Instant]) {
        let p = period.as_micros() as u64;
        if p == 0 {
            return;
        }
        for &a in arrivals {
            let off = if a >= vblank {
                (a - vblank).as_micros() as i64
            } else {
                -((vblank - a).as_micros() as i64)
            };
            self.phases[self.n % ARRIVALS] = off.rem_euclid(p as i64) as u32;
            self.n += 1;
            self.since += 1;
        }
        if self.since >= EVERY {
            self.since = 0;
            self.band = band(&self.phases[..self.n.min(ARRIVALS)], p);
        }
    }

    /// `arrivals at … ms in a … ms band`; `None` before the first look.
    pub fn summary(&self) -> Option<String> {
        let b = self.band?;
        let ms = |us: u64| us as f64 / 1000.0;
        Some(format!(
            "arrivals at {:.1} ms in a {:.1} ms band",
            ms(b.centre),
            ms(b.width)
        ))
    }
}

/// The band the arrivals' `phases` (µs into a `p` µs refresh) make: its centre by the circular
/// mean, then the spread around it that holds [`BAND_PCT`] of them.
fn band(phases: &[u32], p: u64) -> Option<Band> {
    if phases.is_empty() || p == 0 {
        return None;
    }
    let tau = std::f64::consts::TAU;
    let (mut s, mut c) = (0.0, 0.0);
    for &ph in phases {
        let a = f64::from(ph) / p as f64 * tau;
        s += a.sin();
        c += a.cos();
    }
    let centre = (s.atan2(c).rem_euclid(tau) / tau * p as f64) as i64;
    let half = (p / 2) as i64;
    let mut devs: Vec<i64> = phases
        .iter()
        .map(|&ph| (i64::from(ph) - centre + half).rem_euclid(p as i64) - half)
        .collect();
    devs.sort_unstable();
    let cut = |pct: usize| devs[((devs.len() - 1) * pct) / 100];
    Some(Band {
        centre: centre.rem_euclid(p as i64) as u64,
        width: (cut(BAND_PCT) - cut(100 - BAND_PCT)) as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Arrivals spread ±300 µs around 10 ms read as a band there, about that wide.
    #[test]
    fn the_band_follows_the_arrivals() {
        let period = Duration::from_nanos(16_666_667);
        let mut a = Arrivals::new();
        assert!(a.summary().is_none());
        let vblank = Instant::now() + Duration::from_secs(1);
        let arrivals: Vec<Instant> = (0..EVERY as u64)
            .map(|i| vblank + Duration::from_micros(9_700 + (i * 7919) % 601))
            .collect();
        a.note(vblank, period, &arrivals);
        let b = a.band.unwrap();
        assert!((9_900..=10_100).contains(&b.centre), "{}", b.centre);
        assert!((400..=600).contains(&b.width), "{}", b.width);
        assert_eq!(a.summary().unwrap(), "arrivals at 10.0 ms in a 0.6 ms band");
    }

    /// A band across the vblank reads as one band, not two halves.
    #[test]
    fn a_band_across_the_vblank_is_one_band() {
        let b = band(&[16_500, 16_600, 100, 200], 16_667).unwrap();
        assert!(b.width < 1_000, "{}", b.width);
        assert!(b.centre < 200 || b.centre > 16_467, "{}", b.centre);
    }
}
