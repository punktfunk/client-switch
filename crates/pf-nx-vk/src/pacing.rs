//! How the presenter meets the vblank, and the figures that show how deep the queue runs.
//!
//! NVK's vi swapchain has three images, and the acquire returns once the panel frees any. Paced
//! by the acquire, the loop keeps every free image queued, so a picture can wait behind another
//! frame for a second refresh. Paced on the vblank, the vsync event is cleared after each present
//! and the next acquire follows the next vblank: the frame queued before it has latched, so at
//! most one waits. A present that still finds one queued (libnx's consumer-running-behind) makes
//! the next frame wait two vblanks. A wait that times out paces that frame on the acquire; a run
//! of them, every frame after.
//!
//! [`Pacing::Late`] also sleeps into the refresh before the picture is taken, until the GPU's
//! slowest recent frame plus a margin remain before the vblank. The margin starts at `MARGIN` and
//! the stream finds how short it can be (`Margin`). The take never moves earlier: every frame
//! latches at the vblank after its take, so an earlier one shows no picture sooner and sends
//! those it would have caught a refresh later.
//!
//! Only a stream paces on the vblank. The menu paces on the acquire: its frames carry no picture
//! whose lateness counts, and the two frames queued hide the slow ones a tab change draws, which
//! with one queued each repeat a refresh.
//!
//! `present[10s]` logs the waits, acquires and presents, the frames found queued, where the
//! picture was taken, the margin, the arrivals, the quick acquires after a stall, and the
//! refresh rate the vblanks met came at.

use std::time::{Duration, Instant};

use crate::arrivals::Arrivals;
use crate::device::Vsync;

/// How the loop meets the vblank. Without a vsync event every mode paces on the acquire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pacing {
    /// The acquire blocks until the panel frees an image.
    Acquire,
    /// One present after each vblank, the picture taken at once.
    Vblank,
    /// One present after each vblank, the picture taken as late as the stream proves safe.
    Late,
    /// As [`Pacing::Late`] with the margin kept at `MARGIN` and the take at most `FIXED_CAP` into
    /// the refresh: the A/B baseline for the margin the stream finds.
    Fixed,
}

/// Where the margin starts, and where [`Pacing::Fixed`] keeps it: room past the GPU's slowest
/// recent frame for recording, the submit, the present's IPC and a GPU that starts behind a
/// decode lane's copy. A picture past the vblank waits a whole refresh. A present further than
/// this past its take stalled, and tells nothing about the margin.
const MARGIN: Duration = Duration::from_millis(3);
/// The shortest the margin gets. Recording, the submit and the present take most of a
/// millisecond.
const FLOOR: Duration = Duration::from_millis(1);
/// The latest [`Pacing::Fixed`] takes its picture.
const FIXED_CAP: Duration = Duration::from_millis(10);
/// How far the margin moves at a time: wider than the take's own jitter of about 0.1 ms, so a
/// miss names one margin.
const STEP: Duration = Duration::from_micros(250);
/// Clean presents at the margin before it shrinks, about ten seconds at 60 Hz: a margin that
/// misses one present in 200 shows a miss within a run 19 times in 20.
const RUN: u32 = 600;
/// GPU readings the budget looks back over, about half a second; it sleeps only once it has all.
const GPU_FRAMES: usize = 32;
/// An acquire shorter than this did not block.
const QUICK: Duration = Duration::from_millis(1);
/// A vsync wait shorter than this found the event set: the vblank fell before the wait. One that
/// blocks runs the margin less about 0.3 ms, 0.7 ms at [`FLOOR`]. Read at a millisecond, a wait
/// that short skips the late take, and every second frame is then taken at its vblank.
const MET: Duration = Duration::from_micros(200);
/// A vsync wait gives up after this many refreshes, so sleep or a dead event never hangs a frame.
const WAIT_PERIODS: u32 = 3;
/// Timed-out waits in a row after which every frame paces on the acquire.
const QUIET_WAITS: u32 = 8;
const WINDOW: Duration = Duration::from_secs(10);
/// Samples a window keeps of each figure; ten seconds at 60 Hz is 600.
const SAMPLES: usize = 1024;
/// Runs of quick acquires after a stall are counted up to this, the last bucket holding the rest.
const BURST_MAX: usize = 4;

pub(crate) struct Pace {
    pacing: Pacing,
    /// A stream shows: `pacing` applies. Without one every frame paces on the acquire.
    streaming: bool,
    /// `None` paces on the acquire: no event, or one that went quiet.
    vsync: Option<Vsync>,
    queued: Option<fn() -> bool>,
    announced: bool,
    /// Why the platform has no vsync event, for the announcement.
    refused: Option<String>,
    /// The last [`GPU_FRAMES`] command buffers' GPU time, µs.
    gpu: [u32; GPU_FRAMES],
    gpu_n: usize,
    /// The last present found another frame queued: the next frame waits two vblanks.
    drain: bool,
    /// This frame waited two; a present that still finds one queued stops the draining.
    drained: bool,
    drains: bool,
    quiet: u32,
    /// Quick acquires since a stall emptied the queue, while the run lasts.
    burst: Option<usize>,
    /// The room the late take leaves before the vblank, found since the stream last changed.
    margin: Margin,
    /// The GPU's room at the last take, for the report.
    last_room: Option<Duration>,
    /// This frame's take, when it was a late one.
    this: Option<Taken>,
    /// The last frame's, judged at this frame's present.
    prev: Option<Taken>,
    /// Where in the refresh the pictures arrive, for the report.
    arrivals: Arrivals,
    window: Window,
}

/// The room the late take leaves between the GPU's slowest recent frame and the vblank, found in
/// the stream. It starts at [`MARGIN`]. A run of [`RUN`] clean presents taken at it shrinks it by
/// [`STEP`], never under [`FLOOR`]. A miss widens it past the margin that missed, never over
/// [`MARGIN`], and it does not shrink to that margin again. A miss is a frame found queued at the
/// next present, or a present that returned past the vblank it was taken for: that one leaves no
/// frame queued, and the next wait loses a vblank. So is a wait that finds that vblank already
/// past: the frame after it has no vblank to take late from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Margin {
    at: Duration,
    /// The widest margin that missed.
    missed: Option<Duration>,
    /// Clean presents at `at` since the run last ended.
    clean: u32,
}

impl Margin {
    const fn new() -> Self {
        Self {
            at: MARGIN,
            missed: None,
            clean: 0,
        }
    }

    /// A present taken at the margin latched in time. `true` when that ends a run and the margin
    /// shrinks.
    fn clean(&mut self) -> bool {
        self.clean += 1;
        if self.clean < RUN {
            return false;
        }
        self.clean = 0;
        let next = self.at.saturating_sub(STEP);
        if next < FLOOR || self.missed.is_some_and(|m| next <= m) {
            return false;
        }
        self.at = next;
        true
    }

    /// A present taken with `margin` left missed its vblank.
    fn miss(&mut self, margin: Duration) {
        self.missed = Some(self.missed.map_or(margin, |m| m.max(margin)));
        self.at = self.at.max(margin + STEP).min(MARGIN);
        self.clean = 0;
    }
}

/// A late take, judged by the next present.
#[derive(Clone, Copy)]
struct Taken {
    /// The margin the take left.
    margin: Duration,
    /// When the take was due.
    target: Instant,
    /// The vblank the frame was taken for.
    latch: Instant,
    /// Its present came more than [`MARGIN`] after `target`.
    stalled: bool,
}

#[derive(Default)]
struct Window {
    since: Option<Instant>,
    frames: u32,
    /// µs each.
    wait: Vec<u32>,
    acquire: Vec<u32>,
    present: Vec<u32>,
    /// From the vblank to the picture's take.
    taken: Vec<u32>,
    quick: u32,
    behind: u32,
    drained: u32,
    timeouts: u32,
    bursts: [u32; BURST_MAX + 1],
    /// The margin's steps shorter, its misses, and the frames queued after a stall.
    shorter: u32,
    missed: u32,
    /// Of `missed`, the presents that returned past their vblank, and the waits that began past
    /// it.
    past: u32,
    overran: u32,
    stalled: u32,
    /// The first and the last vblank met, and the refreshes between them.
    vblanks: Option<(Instant, Instant, u32)>,
}

impl Window {
    /// Notes a vblank met at `at`. The nominal `period` only counts the refreshes since the
    /// last one met, so a panel off its nominal rate still counts right.
    fn note_vblank(&mut self, at: Instant, period: Duration) {
        self.vblanks = Some(match self.vblanks {
            Some((first, last, n)) => {
                let p = period.as_nanos().max(1);
                let steps = ((at - last).as_nanos() + p / 2) / p;
                (first, at, n + u32::try_from(steps).unwrap_or(0))
            }
            None => (at, at, 0),
        });
    }

    /// The refresh rate the vblanks met came at, in Hz. Only the two end wakes add error:
    /// 0.5 ms between them over a 10 s window is 0.003 Hz.
    fn measured_hz(&self) -> Option<f64> {
        let (first, last, n) = self.vblanks.filter(|v| v.2 > 0)?;
        Some(f64::from(n) / (last - first).as_secs_f64())
    }
}

impl Pace {
    /// Pacing on `vsync` where the target has one, and reading `queued` after each present.
    pub fn new(vsync: Option<Vsync>, queued: Option<fn() -> bool>) -> Self {
        let samples = || Vec::with_capacity(SAMPLES);
        Self {
            pacing: Pacing::Late,
            streaming: false,
            vsync,
            queued,
            announced: false,
            refused: None,
            gpu: [0; GPU_FRAMES],
            gpu_n: 0,
            drain: false,
            drained: false,
            drains: true,
            quiet: 0,
            burst: None,
            margin: Margin::new(),
            last_room: None,
            this: None,
            prev: None,
            arrivals: Arrivals::new(),
            window: Window {
                wait: samples(),
                acquire: samples(),
                present: samples(),
                taken: samples(),
                ..Window::default()
            },
        }
    }

    pub fn set(&mut self, pacing: Pacing) {
        self.pacing = pacing;
    }

    /// Paces on `pacing` while a stream shows, on the acquire otherwise. A stream starts with no
    /// stale vblank and no drain left from the menu's frames.
    pub fn set_streaming(&mut self, on: bool) {
        if on && !self.streaming {
            self.drain = false;
            self.drained = false;
            self.burst = None;
            if let Some(v) = self.vsync.filter(|_| self.pacing != Pacing::Acquire) {
                (v.clear)();
            }
        }
        self.streaming = on;
    }

    /// Why the platform could hand over no vsync event.
    pub fn set_refused(&mut self, why: String) {
        self.refused = Some(why);
    }

    fn vsync(&self) -> Option<Vsync> {
        self.vsync.filter(|_| self.streaming && self.pacing != Pacing::Acquire)
    }

    /// Logs the mode the loop runs in, once.
    pub fn announce(&mut self) {
        if std::mem::replace(&mut self.announced, true) {
            return;
        }
        let how = match (self.pacing, self.vsync.is_some()) {
            (Pacing::Acquire, _) => "paced by the acquire, as asked",
            (_, false) => "paced by the acquire: the display gave no vsync event",
            (Pacing::Vblank, true) => "a stream paced on the vblank, one frame queued at most; the menu by the acquire",
            (Pacing::Late, true) => {
                "a stream paced on the vblank, one frame queued at most, the picture taken late; the menu by the acquire"
            }
            (Pacing::Fixed, true) => {
                "a stream paced on the vblank, one frame queued at most, the picture taken late at the fixed \
                 margin; the menu by the acquire"
            }
        };
        match &self.refused {
            Some(why) if self.vsync.is_none() => tracing::warn!("presenter: {how}: {why}"),
            _ => tracing::info!("presenter: {how}"),
        }
    }

    /// One command buffer's GPU time, for the late take's budget.
    pub fn note_gpu(&mut self, us: u32) {
        self.gpu[self.gpu_n % GPU_FRAMES] = us;
        self.gpu_n += 1;
    }

    /// Forgets the GPU readings: the frames compose something else, and the readings say nothing
    /// of its cost. The picture is taken at the vblank until they fill again.
    pub fn reset_gpu(&mut self) {
        self.gpu_n = 0;
    }

    /// Forgets what the late take learned: the GPU readings, the margin and the arrivals. The
    /// stream, or the size the frames are drawn at, changed.
    pub fn reset_take(&mut self) {
        self.gpu_n = 0;
        self.margin = Margin::new();
        self.this = None;
        self.prev = None;
        self.arrivals.reset();
    }

    /// Waits for the next vblank when the loop paces on it: the instant it came, where the wait
    /// blocked long enough to say. `None` paces this frame on the acquire, or the vblank fell
    /// before the wait and its time is unknown.
    pub fn wait(&mut self, period: Duration) -> Option<Instant> {
        let v = self.vsync()?;
        let timeout = u64::try_from((period * WAIT_PERIODS).as_nanos()).unwrap_or(u64::MAX);
        let start = Instant::now();
        let mut came = (v.wait)(timeout);
        self.drained = came && std::mem::take(&mut self.drain);
        if self.drained {
            self.window.drained += 1;
            came = (v.wait)(timeout);
        }
        let woke = Instant::now();
        push(&mut self.window.wait, woke - start);
        if !came {
            self.window.timeouts += 1;
            self.quiet += 1;
            if self.quiet == QUIET_WAITS {
                self.vsync = None;
                tracing::warn!("presenter: no vblank in {QUIET_WAITS} waits running, paced by the acquire from here");
            }
            return None;
        }
        self.quiet = 0;
        let met = (woke - start >= MET).then_some(woke);
        match met {
            Some(at) => self.window.note_vblank(at, period),
            None => self.overran(start),
        }
        met
    }

    /// A wait that began at `start` found its vblank past: the loop came back from a late take
    /// after the vblank that take was for. It is a miss of the take's margin where the starting
    /// margin would have made the wait. Further past the vblank the loop stalled, which no margin
    /// answers.
    fn overran(&mut self, start: Instant) {
        let Some(prev) = self.prev.filter(|p| !p.stalled) else {
            return;
        };
        if (prev.latch..prev.latch + MARGIN.saturating_sub(prev.margin)).contains(&start) {
            self.window.missed += 1;
            self.window.overran += 1;
            if self.pacing == Pacing::Late {
                self.margin.miss(prev.margin);
            }
        }
    }

    /// Notes an acquire that blocked for `blocked`, `since_present` after the last present. Paced
    /// by the acquire, a gap over two refreshes starts a run of quick acquires. `false` when the
    /// acquire blocked.
    pub fn acquired(&mut self, blocked: Duration, since_present: Option<Duration>, period: Duration) -> bool {
        push(&mut self.window.acquire, blocked);
        let quick = blocked < QUICK;
        self.window.quick += u32::from(quick);
        if self.vsync().is_some() {
            self.burst = None;
            return quick;
        }
        if since_present.is_none_or(|gap| gap > period * 2) {
            self.burst = Some(0);
        }
        if let Some(n) = self.burst {
            let n = n + usize::from(quick);
            if quick && n < BURST_MAX {
                self.burst = Some(n);
            } else {
                self.window.bursts[n] += 1;
                self.burst = None;
            }
        }
        quick
    }

    /// The pictures that reached the slot since the last take, against the vblank at `vblank`.
    pub fn arrived(&mut self, vblank: Instant, period: Duration, arrivals: &[Instant]) {
        self.arrivals.note(vblank, period, arrivals);
    }

    /// Late pacing: sleeps after `vblank` until the GPU's room ends. Notes where in the refresh
    /// the picture is taken either way.
    pub fn take(&mut self, vblank: Instant, period: Duration) {
        let margin = match self.pacing {
            Pacing::Late => Some(self.margin.at),
            Pacing::Fixed => Some(MARGIN),
            Pacing::Acquire | Pacing::Vblank => None,
        };
        self.last_room = margin.and_then(|m| self.room(period, m));
        if let (Some(margin), Some(room)) = (margin, self.last_room) {
            let at = if self.pacing == Pacing::Fixed {
                room.min(FIXED_CAP)
            } else {
                room
            };
            let target = vblank + at;
            if let Some(rest) = target.checked_duration_since(Instant::now()) {
                std::thread::sleep(rest);
            }
            self.this = Some(Taken {
                margin,
                target,
                latch: vblank + period,
                stalled: false,
            });
        }
        push(&mut self.window.taken, vblank.elapsed());
    }

    /// The latest the take can sit for the GPU: the period less the slowest recent GPU frame and
    /// `margin`. `None` until the readings fill, or with no room left.
    fn room(&self, period: Duration, margin: Duration) -> Option<Duration> {
        if self.gpu_n < GPU_FRAMES {
            return None;
        }
        let worst = Duration::from_micros(u64::from(self.gpu.iter().copied().max()?));
        period.checked_sub(worst + margin)
    }

    /// Call right after the present returns, `took` after it began: reads whether it found a
    /// frame queued, judges the last frame's take by it, and clears the vsync event so the next
    /// wait is for a vblank after it.
    pub fn presented(&mut self, took: Duration) {
        let behind = self.queued.is_some_and(|queued| queued());
        if let Some(v) = self.vsync() {
            (v.clear)();
            if behind && self.drains {
                if self.drained {
                    self.drains = false;
                    tracing::warn!("presenter: a frame still queued after a drained vblank, so no more drains");
                } else {
                    self.drain = true;
                }
            }
        }
        self.judge(behind);
        self.window.frames += 1;
        self.window.behind += u32::from(behind);
        push(&mut self.window.present, took);
    }

    /// A frame taken late and still queued at the next present, also taken late, missed its
    /// vblank. Nothing is judged where no queue can be read, across a drained wait or once drains
    /// stop, and a frame whose present stalled is no miss. [`Pacing::Fixed`] counts misses and
    /// keeps its margin.
    fn judge(&mut self, behind: bool) {
        let now = Instant::now();
        let this = self.this.take().map(|t| Taken {
            stalled: now > t.target + MARGIN,
            ..t
        });
        // Past its vblank, the frame missed it whatever the queue says: work after the take that
        // its room did not count.
        if let Some(t) = this.filter(|t| now > t.latch) {
            self.window.missed += 1;
            self.window.past += 1;
            if self.pacing == Pacing::Late {
                self.margin.miss(t.margin);
            }
        }
        let prev = std::mem::replace(&mut self.prev, this);
        let (Some(prev), Some(this)) = (prev, this) else {
            return;
        };
        if self.queued.is_none() || this.stalled || self.drained || !self.drains {
            return;
        }
        let late = self.pacing == Pacing::Late;
        match (behind, prev.stalled) {
            (false, false) => {
                if late && self.margin.clean() {
                    self.window.shorter += 1;
                }
            }
            (false, true) => {}
            (true, true) => self.window.stalled += 1,
            (true, false) => {
                self.window.missed += 1;
                if late {
                    self.margin.miss(prev.margin);
                }
            }
        }
    }

    /// The window's line once it has run [`WINDOW`], and a fresh window.
    pub fn close(&mut self, now: Instant) -> Option<String> {
        let since = *self.window.since.get_or_insert(now);
        if now.duration_since(since) < WINDOW {
            return None;
        }
        let vblank = self.vsync().is_some();
        let mode = match (vblank, self.pacing) {
            (false, _) => "on the acquire",
            (true, Pacing::Late | Pacing::Fixed) => "on the vblank, taken late",
            (true, _) => "on the vblank",
        };
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        let w = &self.window;
        let room = self
            .last_room
            .map_or_else(|| "-".into(), |r| format!("{:.2} ms", ms(r)));
        let judged = format!(
            "{} missed ({} past the vblank, {} past the wait), {} queued after a stall, GPU room {room}",
            w.missed, w.past, w.overran, w.stalled
        );
        let margin = match (vblank, self.pacing) {
            (true, Pacing::Late) => format!("; margin {:.2} ms, {} shorter, {judged}", ms(self.margin.at), w.shorter),
            (true, Pacing::Fixed) => format!(
                "; margin fixed at {:.2} ms, take at most {:.2} ms, {judged}",
                ms(MARGIN),
                ms(FIXED_CAP)
            ),
            _ => String::new(),
        };
        let arrivals = self
            .arrivals
            .summary()
            .filter(|_| vblank)
            .map_or_else(String::new, |s| format!("; {s}"));
        let measured = self
            .window
            .measured_hz()
            .map_or_else(String::new, |hz| format!("; refresh measured {hz:.3} Hz"));
        let w = &mut self.window;
        let b = w.bursts;
        let line = format!(
            "present[{}s]: {} frames {mode}; vblank wait {}, {} timed out; acquire {}, {} under 1 ms; present {}; \
             {} found a frame queued, {} drained; picture taken {} after the vblank; quick acquires after a stall \
             0:{} 1:{} 2:{} 3:{} {}+:{}{margin}{arrivals}{measured}",
            WINDOW.as_secs(),
            w.frames,
            spread(&mut w.wait),
            w.timeouts,
            spread(&mut w.acquire),
            w.quick,
            spread(&mut w.present),
            w.behind,
            w.drained,
            spread(&mut w.taken),
            b[0],
            b[1],
            b[2],
            b[3],
            BURST_MAX,
            b[4],
        );
        let keep = |v: &mut Vec<u32>| {
            v.clear();
            std::mem::take(v)
        };
        *w = Window {
            since: Some(now),
            wait: keep(&mut w.wait),
            acquire: keep(&mut w.acquire),
            present: keep(&mut w.present),
            taken: keep(&mut w.taken),
            ..Window::default()
        };
        Some(line)
    }
}

/// Keeps `d` in µs while the window has room: the capacity is reserved once, so no frame allocates.
fn push(v: &mut Vec<u32>, d: Duration) {
    if v.len() < SAMPLES {
        v.push(u32::try_from(d.as_micros()).unwrap_or(u32::MAX));
    }
}

/// `p50 … p95 … max … ms`, or `-` for none; sorts `v`.
fn spread(v: &mut [u32]) -> String {
    if v.is_empty() {
        return "-".into();
    }
    v.sort_unstable();
    let ms = |us: u32| f64::from(us) / 1000.0;
    format!(
        "p50 {:.1} p95 {:.1} max {:.1} ms",
        ms(v[v.len() / 2]),
        ms(v[v.len() * 95 / 100]),
        ms(v[v.len() - 1])
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    const PERIOD: Duration = Duration::from_nanos(16_666_667);

    static WAITS: AtomicU32 = AtomicU32::new(0);
    static BEHIND: AtomicU32 = AtomicU32::new(0);

    fn clear() {}
    fn wait(_: u64) -> bool {
        WAITS.fetch_add(1, Ordering::Relaxed);
        true
    }
    fn behind() -> bool {
        BEHIND.load(Ordering::Relaxed) != 0
    }

    static MENU_WAITS: AtomicU32 = AtomicU32::new(0);
    fn short_wait(_: u64) -> bool {
        std::thread::sleep(Duration::from_micros(700));
        true
    }

    /// The wait the shortest margin leaves still met its vblank; one that returns at once did not.
    #[test]
    fn a_short_wait_still_meets_its_vblank() {
        let mut pace = Pace::new(
            Some(Vsync {
                clear,
                wait: short_wait,
            }),
            None,
        );
        pace.set_streaming(true);
        assert!(pace.wait(PERIOD).is_some());
        let mut pace = Pace::new(Some(Vsync { clear, wait: at_once }), None);
        pace.set_streaming(true);
        assert_eq!(pace.wait(PERIOD), None);
    }

    fn menu_wait(_: u64) -> bool {
        MENU_WAITS.fetch_add(1, Ordering::Relaxed);
        true
    }
    fn menu_behind() -> bool {
        true
    }

    /// The GPU's room leaves the slowest of the last readings plus the margin, and is none until
    /// the readings fill or with no room left. Forgetting the readings keeps the margin.
    #[test]
    fn the_measured_refresh_is_the_panels_not_the_nominal() {
        let (nominal, real) = (Duration::from_nanos(16_666_667), Duration::from_nanos(16_683_350));
        let (start, mut w) = (Instant::now(), Window::default());
        // 600 refreshes at 59.94 Hz, every seventh vblank not met.
        for i in (0..=600).filter(|i| i % 7 != 3) {
            w.note_vblank(start + real * i, nominal);
        }
        let hz = w.measured_hz().expect("vblanks met");
        assert!((hz - 59.94).abs() < 0.001, "{hz}");
    }

    #[test]
    fn room_leaves_the_slowest_frame_and_the_margin() {
        let mut pace = Pace::new(None, None);
        assert_eq!(pace.room(PERIOD, MARGIN), None);
        for _ in 0..GPU_FRAMES {
            pace.note_gpu(6_000);
        }
        pace.note_gpu(6_700);
        let slowest = Duration::from_micros(6_700);
        assert_eq!(pace.room(PERIOD, MARGIN), Some(PERIOD - slowest - MARGIN));
        assert_eq!(pace.room(PERIOD, FLOOR), Some(PERIOD - slowest - FLOOR));
        pace.margin.at = FLOOR;
        pace.reset_gpu();
        assert_eq!((pace.room(PERIOD, FLOOR), pace.margin.at), (None, FLOOR));
        pace.reset_take();
        assert_eq!(pace.margin, Margin::new());
        for _ in 0..GPU_FRAMES {
            pace.note_gpu(15_000);
        }
        assert_eq!(pace.room(PERIOD, MARGIN), None);
    }

    /// A run of clean presents shrinks the margin one step; one short of a run does not.
    #[test]
    fn the_margin_shrinks_on_clean_presents() {
        let mut margin = Margin::new();
        for _ in 1..RUN {
            assert!(!margin.clean());
        }
        assert!(margin.clean());
        assert_eq!(margin.at, MARGIN - STEP);
    }

    /// A miss widens the margin past the one that missed, and no run shrinks it to that again.
    /// It never grows past where it starts.
    #[test]
    fn a_miss_widens_for_good() {
        let mut margin = Margin::new();
        for _ in 0..RUN * 2 {
            margin.clean();
        }
        assert_eq!(margin.at, MARGIN - STEP * 2);
        margin.miss(margin.at);
        assert_eq!(margin.at, MARGIN - STEP);
        for _ in 0..RUN * 20 {
            margin.clean();
        }
        assert_eq!(margin.at, MARGIN - STEP);
        margin.miss(MARGIN);
        assert_eq!(margin.at, MARGIN);
        for _ in 0..RUN * 20 {
            margin.clean();
        }
        assert_eq!(margin.at, MARGIN);
    }

    /// The margin never shrinks under the floor.
    #[test]
    fn the_margin_stops_at_the_floor() {
        let mut margin = Margin::new();
        for _ in 0..RUN * 40 {
            margin.clean();
        }
        assert_eq!(margin.at, FLOOR);
    }

    thread_local! {
        static QUEUED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    fn queued() -> bool {
        QUEUED.with(std::cell::Cell::get)
    }
    fn at_once(_: u64) -> bool {
        true
    }

    /// GPU readings of 1 ms: at the starting margin the room is 12.7 ms.
    const SLOWEST: Duration = Duration::from_millis(1);

    /// A stream paced on the vblank, `pacing`, reading its queue through `queued`.
    fn streaming(pacing: Pacing, queued: Option<fn() -> bool>) -> Pace {
        let mut pace = Pace::new(Some(Vsync { clear, wait: at_once }), queued);
        pace.set(pacing);
        pace.set_streaming(true);
        for _ in 0..GPU_FRAMES {
            pace.note_gpu(1_000);
        }
        pace
    }

    /// One frame taken where its pacing puts it, its present `late` past the take, finding a
    /// frame queued when `found`. Its present judges the frame before it.
    fn frame(pace: &mut Pace, late: Duration, found: bool) {
        pace.wait(PERIOD);
        let at = if pace.pacing == Pacing::Fixed {
            FIXED_CAP
        } else {
            PERIOD - SLOWEST - pace.margin.at
        };
        pace.take(Instant::now() - at - late, PERIOD);
        QUEUED.with(|q| q.set(found));
        pace.presented(Duration::ZERO);
    }

    /// Clean presents shrink the margin; a frame taken at it and still queued at the next
    /// present widens it again; a new stream starts it over.
    #[test]
    fn a_frame_queued_after_a_late_take_is_a_miss() {
        let mut pace = streaming(Pacing::Late, Some(queued));
        for _ in 0..=RUN {
            frame(&mut pace, Duration::ZERO, false);
        }
        assert_eq!((pace.margin.at, pace.window.shorter), (MARGIN - STEP, 1));
        frame(&mut pace, Duration::ZERO, false);
        frame(&mut pace, Duration::ZERO, true);
        assert_eq!((pace.margin.at, pace.window.missed), (MARGIN, 1));
        assert_eq!(pace.margin.missed, Some(MARGIN - STEP));
        pace.reset_take();
        assert_eq!(pace.margin, Margin::new());
    }

    /// A wait that begins just past the vblank of a late take widens that take's margin. One
    /// before the vblank, or further past it than the starting margin reaches, does not.
    #[test]
    fn a_wait_past_its_vblank_is_a_miss() {
        let mut pace = streaming(Pacing::Late, None);
        let taken = |margin| Taken {
            margin,
            target: Instant::now(),
            latch: Instant::now(),
            stalled: false,
        };
        let at = MARGIN - STEP * 4;
        pace.margin.at = at;
        pace.prev = Some(taken(at));
        pace.overran(Instant::now() + STEP * 5);
        pace.overran(Instant::now() - STEP);
        assert_eq!((pace.margin.at, pace.window.missed), (at, 0));
        pace.overran(Instant::now() + STEP);
        assert_eq!((pace.margin.at, pace.margin.missed), (at + STEP, Some(at)));
        assert_eq!((pace.window.missed, pace.window.overran), (1, 1));
    }

    /// Where no queue can be read a miss would go unseen, so the margin stays.
    #[test]
    fn no_queue_to_read_keeps_the_margin() {
        let mut pace = streaming(Pacing::Late, None);
        for _ in 0..=RUN * 2 {
            frame(&mut pace, Duration::ZERO, false);
        }
        assert_eq!(pace.margin, Margin::new());
    }

    /// The frame after a miss waits two vblanks: queued or not, it judges nothing, and once the
    /// drains stop nothing is judged at all.
    #[test]
    fn a_drained_wait_judges_nothing() {
        let mut pace = streaming(Pacing::Late, Some(queued));
        frame(&mut pace, Duration::ZERO, false);
        frame(&mut pace, Duration::ZERO, true);
        assert_eq!((pace.margin.missed, pace.window.missed), (Some(MARGIN), 1));
        frame(&mut pace, Duration::ZERO, true);
        assert!(!pace.drains);
        frame(&mut pace, Duration::ZERO, true);
        frame(&mut pace, Duration::ZERO, false);
        assert_eq!((pace.margin.at, pace.margin.clean, pace.window.missed), (MARGIN, 0, 1));
    }

    /// A frame whose present came more than the starting margin after its take is no miss, and a
    /// present that stalled judges nothing.
    #[test]
    fn a_stalled_present_is_no_miss() {
        let mut pace = streaming(Pacing::Late, Some(queued));
        // Short of the vblank: SLOWEST is left between it and a take at the starting margin.
        let stall = MARGIN + SLOWEST / 2;
        frame(&mut pace, stall, false);
        frame(&mut pace, Duration::ZERO, true);
        assert_eq!((pace.window.missed, pace.window.stalled), (0, 1));
        frame(&mut pace, Duration::ZERO, false);
        frame(&mut pace, stall, true);
        assert_eq!((pace.margin, pace.window.missed), (Margin::new(), 0));
    }

    /// A present that returns past the vblank it was taken for is a miss though nothing is found
    /// queued: the margin widens past it. The fixed take counts it and keeps its margin.
    #[test]
    fn a_present_past_its_vblank_is_a_miss() {
        let mut pace = streaming(Pacing::Late, Some(queued));
        for _ in 0..=RUN {
            frame(&mut pace, Duration::ZERO, false);
        }
        assert_eq!(pace.margin.at, MARGIN - STEP);
        frame(&mut pace, MARGIN + SLOWEST * 2, false);
        assert_eq!((pace.window.missed, pace.window.past), (1, 1));
        assert_eq!((pace.margin.at, pace.margin.missed), (MARGIN, Some(MARGIN - STEP)));

        let mut fixed = streaming(Pacing::Fixed, Some(queued));
        frame(&mut fixed, PERIOD, false);
        assert_eq!((fixed.margin, fixed.window.past), (Margin::new(), 1));
    }

    /// The fixed take counts its misses and keeps its margin, through clean runs too.
    #[test]
    fn fixed_pacing_counts_misses_but_keeps_its_margin() {
        let mut pace = streaming(Pacing::Fixed, Some(queued));
        for _ in 0..=RUN {
            frame(&mut pace, Duration::ZERO, false);
        }
        frame(&mut pace, Duration::ZERO, true);
        assert_eq!((pace.margin, pace.window.missed), (Margin::new(), 1));
    }

    /// Paced by the acquire, a stall starts a run that ends at the first blocked acquire.
    #[test]
    fn a_stall_counts_the_quick_acquires_after_it() {
        let mut pace = Pace::new(None, None);
        let (quick, blocked) = (Duration::ZERO, Duration::from_millis(12));
        pace.acquired(quick, Some(PERIOD * 3), PERIOD);
        pace.acquired(quick, Some(Duration::from_millis(4)), PERIOD);
        pace.acquired(blocked, Some(Duration::from_millis(4)), PERIOD);
        pace.acquired(blocked, Some(Duration::from_millis(4)), PERIOD);
        assert_eq!(pace.window.bursts, [0, 0, 1, 0, 0]);
        pace.acquired(quick, None, PERIOD);
        for _ in 0..6 {
            pace.acquired(quick, Some(Duration::from_millis(4)), PERIOD);
        }
        assert_eq!(pace.window.bursts, [0, 0, 1, 0, 1]);
    }

    /// The menu paces on the acquire: no vblank waits, no drain. A stream paces on the vblank,
    /// and after it the menu is back on the acquire.
    #[test]
    fn only_a_stream_paces_on_the_vblank() {
        let vsync = Vsync { clear, wait: menu_wait };
        let mut pace = Pace::new(Some(vsync), Some(menu_behind));
        assert_eq!(pace.wait(PERIOD), None);
        pace.presented(Duration::ZERO);
        assert!(!pace.drain);
        assert_eq!(MENU_WAITS.load(Ordering::Relaxed), 0);
        pace.set_streaming(true);
        pace.wait(PERIOD);
        assert_eq!(MENU_WAITS.load(Ordering::Relaxed), 1);
        pace.set_streaming(false);
        assert_eq!(pace.wait(PERIOD), None);
        assert_eq!(MENU_WAITS.load(Ordering::Relaxed), 1);
    }

    /// A present that finds a frame queued makes the next frame wait two vblanks; one that still
    /// does after that stops the draining.
    #[test]
    fn a_queued_frame_drains_once_then_stops_if_it_stays() {
        let vsync = Vsync { clear, wait };
        let mut pace = Pace::new(Some(vsync), Some(behind));
        pace.set_streaming(true);
        BEHIND.store(1, Ordering::Relaxed);
        WAITS.store(0, Ordering::Relaxed);
        pace.wait(PERIOD);
        pace.presented(Duration::ZERO);
        assert!(pace.drain);
        pace.wait(PERIOD);
        assert_eq!(WAITS.load(Ordering::Relaxed), 3, "the drained frame waits twice");
        pace.presented(Duration::ZERO);
        assert!(!pace.drains && !pace.drain);
        BEHIND.store(0, Ordering::Relaxed);
    }
}
