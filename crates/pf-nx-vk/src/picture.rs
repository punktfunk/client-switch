//! A decoded picture on its way from a decode lane to the presenter, the slot between them, and
//! the NV12 upload that turns a CPU picture into one.
//!
//! The slot shows pictures in order and lets one wait: two that land in one refresh are shown on
//! two, where the newer replacing the older leaves a refresh without a picture and a picture
//! unseen. Under the latency intent a picture is shown as soon as a take finds it, and a third
//! replaces the oldest. Under smoothness each waits for its due time first. The picture that
//! waits is what a late arrival falls back on, so it is skipped only once none has needed it for
//! a while. A stream slower than the panel leaves none waiting, so there a picture waits a
//! refresh for its place in the stream's cadence instead. A picture keeps its planes alive
//! through `hold` until the last frame that sampled it has finished on the GPU.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use ash::vk;
use pf_client_video::video_color::ColorDesc;
use pf_client_video::video_vk::PresentTurn;
use pf_console_app::platform::StreamSpec;

use crate::device::GpuDevice;
use crate::timer::GpuTimer;

/// Plane views in the layout the lane leaves them (`layout`).
#[derive(Clone, Copy, Debug)]
pub enum Planes {
    /// Y, Cb, Cr: `PyroWave`.
    Three([vk::ImageView; 3]),
    /// Y and interleaved `CbCr`: the NV12 upload.
    Two([vk::ImageView; 2]),
    /// Y and `CbCr` texel buffers over a decoder's block-linear surface, `pitch` bytes a row:
    /// NV12 sampled in place (`in_place`).
    Tiled { views: [vk::BufferView; 2], pitch: u32 },
    /// Y and `CbCr` images over a decoder's surface, in the block layout it was written in
    /// (`in_place`). `texel` is one over each image's size: Y's width and height, then `CbCr`'s.
    /// The picture is the Y image's top left; its chroma starts `chroma_row` rows down the other.
    Sampled {
        views: [vk::ImageView; 2],
        texel: [f32; 4],
        chroma_row: u32,
    },
}

pub struct Picture {
    pub planes: Planes,
    pub layout: vk::ImageLayout,
    pub width: u32,
    pub height: u32,
    pub color: ColorDesc,
    /// 8 or 10.
    pub depth: u8,
    /// 10-bit codes in the MSBs of 16-bit samples.
    pub msb_packed: bool,
    /// Visible fraction of the plane images (a picture smaller than its pool); `[1.0, 1.0]` when exact.
    pub uv_scale: [f32; 2],
    pub decoded_at: Instant,
    /// When the session's pacing wants it on glass. Only a smoothing slot reads it; `None` is due
    /// at once.
    pub due: Option<Instant>,
    /// Host capture PTS and the realtime decode stamp, for the overlay's display stage.
    pub pts_ns: u64,
    pub decoded_ns: u64,
    /// The stream's present turn and this picture's number in it, where the lane offers one
    /// (`QueueLock::offer_present_turn`).
    pub turn: Option<(Arc<PresentTurn>, u64)>,
    /// The session's overlay figures, where the display stage is noted.
    pub hud: Option<Arc<punktfunk_core::hud::Stats>>,
    /// Where the presenter leaves the capture-to-glass time for the audio's A/V sync.
    pub e2e: Option<pf_console_app::platform::VideoE2e>,
    /// Keeps the planes' images and memory alive.
    pub hold: Box<dyn std::any::Any + Send + Sync>,
}

/// The pictures between a lane and the presenter.
#[derive(Default)]
pub struct VideoSlot {
    queue: Mutex<Queue<Arc<Picture>>>,
}

impl VideoSlot {
    /// `0` is the latency intent; `1..=3` is the smoothness budget in frames.
    pub fn set_smoothing(&self, frames: usize) {
        self.lock().set_smoothing(frames);
    }

    /// Queues `picture`; under the latency intent it replaces the oldest of two not taken yet.
    pub fn publish(&self, picture: Picture) {
        let due = picture.due;
        let mut q = self.lock();
        if q.arrivals.len() < MAX_ARRIVALS {
            q.arrivals.push(Instant::now());
        }
        q.push_at(due, picture.pts_ns, Arc::new(picture));
    }

    /// Moves into `out` when each picture since the last call reached the slot.
    pub fn drain_arrivals(&self, out: &mut Vec<Instant>) {
        out.clear();
        out.append(&mut self.lock().arrivals);
    }

    /// The picture for the vblank at `latch`, if a new one is due by then; `period` is the
    /// refresh the vblanks come at.
    pub fn take(&self, latch: Instant, period: Duration) -> Option<Arc<Picture>> {
        let mut q = self.lock();
        q.period = period;
        let picture = q.take(latch);
        if let Some(w) = q.window.close(latch) {
            tracing::info!("{}, a waiting picture skipped after {} takes", w.line(), q.patience);
        }
        picture
    }

    /// Drops the waiting pictures: the stream ended.
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Pictures dropped unseen since the last call — see [`Drops`].
    pub fn take_drops(&self) -> Drops {
        std::mem::take(&mut self.lock().drops)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Queue<Arc<Picture>>> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The largest smoothness budget, `PresentPriority`'s clamp.
const MAX_SMOOTHING: usize = 3;
/// Pictures a smoothing queue holds past its budget: the pacing's own cushion, up to a period,
/// and one picture of slack before the oldest is dropped.
const SMOOTHING_SLACK: usize = 2;
/// Pictures the latency intent keeps: the next one shown, and one waiting behind it.
const LATENCY_QUEUED: usize = 2;
/// Takes in a row with a second due picture waiting before the latency intent skips one: half a
/// second at 60 Hz. A burst on the wire then costs a refresh of latency no longer than that.
const STANDING_TAKES: u32 = 30;
/// The most takes that wait grows to, and what smoothness waits from the start: a minute at
/// 60 Hz. Arrivals that mostly beat the take leave a picture standing for seconds on end, and
/// every late one shows it where a skipped one leaves the refresh to repeat.
const STANDING_MAX: u32 = 3600;
/// The most pictures the slot ever holds.
const MAX_QUEUED: usize = MAX_SMOOTHING + SMOOTHING_SLACK;
/// Arrival times the slot keeps between takes; a stall past this many keeps the first.
const MAX_ARRIVALS: usize = 64;

/// Pictures the slot dropped without showing them, the figure the smoothness intent exists to
/// keep at zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drops {
    /// Passed over for a newer one: a third arrived, or a backlog caught up.
    pub replaced: u32,
    /// Pushed out of a full smoothing queue.
    pub overflow: u32,
}

/// How often the slot reports how its pictures met their due times.
const WINDOW: Duration = Duration::from_secs(10);

/// One window of the slot's takes: whether a due time ever held a picture back, how late the ones
/// taken were against it, and how many waited behind each. A standing picture behind every take
/// is a refresh of latency, and what a late arrival is shown in place of a repeat.
#[derive(Default)]
struct Window {
    since: Option<Instant>,
    taken: u32,
    /// Vblanks with a picture waiting that was not due yet.
    held: u32,
    /// Vblanks a lone picture waited for its place in the stream's cadence.
    placed: u32,
    /// Taken with no due time.
    undue: u32,
    /// Taken before their due time, to keep the queue inside the budget.
    early: u32,
    /// Standing backlogs skipped, one picture each.
    caught_up: u32,
    /// Latch less due over the pictures taken at or past it, µs.
    late_us: u64,
    late_max_us: u64,
    late_n: u32,
    /// Pictures left waiting after each take: none, one, two or more.
    left: [u32; 3],
}

impl Window {
    fn note_take(&mut self, latch: Instant, due: Option<Instant>, left: usize) {
        self.taken += 1;
        self.left[left.min(2)] += 1;
        match due {
            None => self.undue += 1,
            Some(d) if d > latch => self.early += 1,
            Some(d) => {
                let us = u64::try_from((latch - d).as_micros()).unwrap_or(u64::MAX);
                self.late_us += us;
                self.late_max_us = self.late_max_us.max(us);
                self.late_n += 1;
            }
        }
    }

    /// The finished window at `now`, arming the next; `None` until one has run its length.
    fn close(&mut self, now: Instant) -> Option<Self> {
        let since = *self.since.get_or_insert(now);
        (now.duration_since(since) >= WINDOW).then(|| {
            std::mem::replace(
                self,
                Self {
                    since: Some(now),
                    ..Self::default()
                },
            )
        })
    }

    fn line(&self) -> String {
        let ms = |us: u64| us as f64 / 1000.0;
        format!(
            "slot[{}s]: {} taken, {} vblanks held for a due, {} for a place, {} without a due, {} early, {} caught up; late mean {:.1}ms max {:.1}ms; left behind 0:{} 1:{} 2+:{}",
            WINDOW.as_secs(),
            self.taken,
            self.held,
            self.placed,
            self.undue,
            self.early,
            self.caught_up,
            ms(self.late_us.checked_div(u64::from(self.late_n)).unwrap_or(0)),
            ms(self.late_max_us),
            self.left[0],
            self.left[1],
            self.left[2],
        )
    }
}

/// The slot's rule, apart from the pictures, so the tests drive it with plain values.
struct Queue<T> {
    /// Each with its due time and the host's capture stamp, ns.
    items: VecDeque<(Option<Instant>, u64, T)>,
    /// `0`: the latency intent, which reads no due time.
    smoothing: usize,
    drops: Drops,
    /// The refresh the takes come at.
    period: Duration,
    /// The vblank and capture stamp the stream's cadence is counted from: the last picture
    /// shown half a period or more off the place the one before gave it.
    anchor: Option<(Instant, u64)>,
    /// The same of the last picture shown.
    last: Option<(Instant, u64)>,
    /// The last take left a picture in the queue, and whether it held that one for its place.
    left: bool,
    placed: bool,
    /// Takes in a row that left a due picture waiting.
    standing: u32,
    /// How many of those in a row end in a skip.
    patience: u32,
    /// Takes since the last skip, until the next backlog has judged it.
    skipped: Option<u32>,
    /// The takes since the last report.
    window: Window,
    /// When each picture since the presenter last looked reached the slot.
    arrivals: Vec<Instant>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            arrivals: Vec::with_capacity(MAX_ARRIVALS),
            items: VecDeque::with_capacity(MAX_QUEUED + 1),
            smoothing: 0,
            drops: Drops::default(),
            period: Duration::from_nanos(16_666_667),
            anchor: None,
            last: None,
            left: false,
            placed: false,
            standing: 0,
            patience: STANDING_TAKES,
            skipped: None,
            window: Window::default(),
        }
    }
}

impl<T> Queue<T> {
    fn set_smoothing(&mut self, frames: usize) {
        self.smoothing = frames.min(MAX_SMOOTHING);
        self.patience = self.first_patience();
        self.skipped = None;
        self.trim();
    }

    #[cfg(test)]
    fn push(&mut self, due: Option<Instant>, item: T) {
        self.push_at(due, 0, item);
    }

    fn push_at(&mut self, due: Option<Instant>, pts_ns: u64, item: T) {
        self.items.push_back((due, pts_ns, item));
        self.trim();
    }

    /// Whether `latch` shows the oldest picture a refresh sooner than the stream has it: over
    /// half a period before the place its stamp gives it from `anchor`, and over three quarters
    /// nearer the last picture shown than their stamps are apart. The first alone holds a
    /// picture of a 57 fps stream ahead of the repeat that stream has coming. The second alone
    /// holds every picture of a 31 fps stream, until the queue drops one.
    fn ahead(&self, latch: Instant) -> bool {
        let (Some(anchor), Some(last), Some(&(_, pts, _))) = (self.anchor, self.last, self.items.front()) else {
            return false;
        };
        let period = self.period.as_nanos() as i64;
        early(anchor, latch, pts) > period / 2 && early(last, latch, pts) > period / 4 * 3
    }

    /// Shows the oldest picture due and lets one more due wait for the next vblank: two that
    /// straddle a vblank then take one refresh each. The latency intent reads every picture as
    /// due; smoothing reads `due` against `latch`. A third due is a backlog, and its oldest are
    /// dropped so latency stays the budget. A lone picture [`ahead`](Self::ahead) of the stream's
    /// cadence waits one take for its place: the same refresh of cushion, for a stream slower
    /// than the panel. A wait of either kind running `patience` takes is ended: the second due
    /// is skipped, the lone one goes out early. A backlog back within [`STANDING_TAKES`] of that
    /// says the cushion was in use: the next waits twice as long. More waiting than a smoothing
    /// budget holds means the due times run ahead of the arrivals, and the oldest goes out early.
    fn take(&mut self, latch: Instant) -> Option<T> {
        if let Some(since) = &mut self.skipped {
            *since = since.saturating_add(1);
        }
        let due = if self.smoothing == 0 {
            self.items.len()
        } else {
            let due = self
                .items
                .iter()
                .take_while(|(due, ..)| due.is_none_or(|d| d <= latch))
                .count();
            // After a network stall the pacing can re-anchor late, putting every due time past
            // what the queue holds: waiting for them trims each picture unseen while the screen
            // stands still for seconds.
            due.max(self.items.len().saturating_sub(self.smoothing + 1))
        };
        if due == 0 {
            self.window.held += u32::from(!self.items.is_empty());
            return None;
        }
        let (left, placed) = (std::mem::take(&mut self.left), std::mem::take(&mut self.placed));
        // One that waited a take already, behind another or for its place, waits no second.
        let mut wait = !left && self.items.len() == 1 && self.ahead(latch);
        let mut behind = due.saturating_sub(2);
        if due >= 2 || wait || placed {
            if let Some(since) = self.skipped.take() {
                self.patience = if since <= STANDING_TAKES {
                    (self.patience * 2).min(STANDING_MAX)
                } else {
                    self.first_patience()
                };
            }
            self.standing += 1;
        } else {
            self.standing = 0;
        }
        // The picture that waited for its place goes on glass: the one behind it then takes the
        // next refresh, and the cushion is gone with nothing skipped.
        if self.standing >= self.patience && (wait || (due >= 2 && !placed)) {
            behind = due - 1;
            wait = false;
            self.standing = 0;
            self.skipped = Some(0);
            self.window.caught_up += 1;
        }
        if wait {
            (self.left, self.placed) = (true, true);
            self.window.placed += 1;
            return None;
        }
        self.drops.replaced += behind as u32;
        self.items.drain(..behind);
        let (at, pts, item) = self.items.pop_front()?;
        self.left = !self.items.is_empty();
        let half = self.period.as_nanos() as u64 / 2;
        if self.anchor.is_none_or(|a| early(a, latch, pts).unsigned_abs() >= half) {
            self.anchor = Some((latch, pts));
        }
        self.last = Some((latch, pts));
        self.window.note_take(latch, at, self.items.len());
        Some(item)
    }

    fn clear(&mut self) {
        self.items.clear();
        self.arrivals.clear();
        self.standing = 0;
        (self.anchor, self.last) = (None, None);
        (self.left, self.placed) = (false, false);
    }

    /// The takes a second picture stands before a skip, until skips say otherwise. Smoothness
    /// keeps it the longest: the player picked a frame of latency over a repeated refresh.
    fn first_patience(&self) -> u32 {
        if self.smoothing == 0 {
            STANDING_TAKES
        } else {
            STANDING_MAX
        }
    }

    /// Drops the oldest past what the intent keeps. The latency intent counts it replaced: the
    /// newer picture is shown in its place.
    fn trim(&mut self) {
        let (cap, drops) = if self.smoothing == 0 {
            (LATENCY_QUEUED, &mut self.drops.replaced)
        } else {
            (self.smoothing + SMOOTHING_SLACK, &mut self.drops.overflow)
        };
        while self.items.len() > cap {
            self.items.pop_front();
            *drops += 1;
        }
    }
}

/// How far ahead of its place `latch` shows the picture stamped `pts`, ns: the place is as long
/// after `from`'s vblank as the two capture stamps are apart.
fn early((at, from): (Instant, u64), latch: Instant, pts: u64) -> i64 {
    let glass = latch.saturating_duration_since(at).as_nanos() as i64;
    (pts.wrapping_sub(from) as i64).saturating_sub(glass)
}

/// The stream's colour, as the CSC passes read it.
pub(crate) fn color_of(spec: &StreamSpec) -> ColorDesc {
    ColorDesc {
        primaries: spec.color.primaries,
        transfer: spec.color.transfer,
        matrix: spec.color.matrix,
        full_range: spec.color.full_range != 0,
    }
}

/// Rows in a staging buffer start this many bytes apart, at least.
const ROW_ALIGN: usize = 256;
/// Staging buffers: the decoder fills one while the GPU copies out of the other.
const COPIES: usize = 2;
/// Device-local plane sets: one per frame in flight, the most the slot queues, one being written.
/// Made as needed, so the latency intent never makes more than it did with one waiting.
const PLANE_SETS: usize = crate::ui::FRAMES + MAX_QUEUED + 1;

/// Where the decoder writes the next picture: NV12, `y_stride` and `uv_stride` bytes a row.
pub struct StagingPlanes<'a> {
    pub y: &'a mut [u8],
    pub y_stride: usize,
    pub uv: &'a mut [u8],
    pub uv_stride: usize,
}

/// The device-local planes one picture is copied into.
struct PlaneSet {
    dev: Arc<GpuDevice>,
    images: [vk::Image; 2],
    memory: [vk::DeviceMemory; 2],
    views: [vk::ImageView; 2],
}

impl Drop for PlaneSet {
    fn drop(&mut self) {
        // SAFETY: the last holder drops this after its sampling frame finished, and the upload
        // that writes it idles the device before letting go of it. Null views are no-ops.
        unsafe {
            for i in 0..2 {
                self.dev.device.destroy_image_view(self.views[i], None);
                self.dev.device.destroy_image(self.images[i], None);
                self.dev.device.free_memory(self.memory[i], None);
            }
        }
    }
}

/// One staging buffer, mapped for its life, and the copy out of it.
struct Staging {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    in_flight: bool,
}

/// NV12 pictures from the CPU into device-local planes, published to the presenter's slot.
///
/// [`Self::stage`] hands out the next staging buffer, [`Self::commit`] records its copy into a
/// free plane set and publishes the picture. The copy is not waited: the presenter samples on
/// the same queue after it, and a staging buffer is waited only when it comes round again.
/// Every plane set still on screen skips the picture: a dropped frame, never a reason to ask
/// for a keyframe.
pub struct Nv12Upload {
    dev: Arc<GpuDevice>,
    slot: Arc<VideoSlot>,
    /// The plane images' luma extent; pictures up to this size fit.
    extent: vk::Extent2D,
    stride: usize,
    color: ColorDesc,
    hud: Arc<punktfunk_core::hud::Stats>,
    e2e: pf_console_app::platform::VideoE2e,
    planes: Vec<Arc<PlaneSet>>,
    pool: vk::CommandPool,
    staging: Vec<Staging>,
    next: usize,
    /// Each staging buffer's copy on the GPU; `None` where the queue has no timestamps.
    timer: Option<GpuTimer>,
    /// The last copy's GPU time that [`Self::stage`] read back.
    copy_gpu_us: Option<u32>,
}

// SAFETY: the mapped pointers address memory this upload owns for its whole life and only
// `&mut self` writes through them; the command pool is used by whichever single thread holds it.
unsafe impl Send for Nv12Upload {}

impl Nv12Upload {
    /// Staging and planes for `spec`'s picture size, publishing to `slot`.
    pub fn new(dev: Arc<GpuDevice>, slot: Arc<VideoSlot>, spec: &StreamSpec) -> Result<Self> {
        let extent = vk::Extent2D {
            width: spec.width.next_multiple_of(2),
            height: spec.height.next_multiple_of(2),
        };
        let stride = (extent.width as usize).next_multiple_of(ROW_ALIGN);
        let bytes = stride * extent.height as usize * 3 / 2;
        // SAFETY: builders are locals; the pool is owned here and destroyed in `Drop`.
        let pool = unsafe {
            dev.device.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(dev.qf)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }?;
        let mut upload = Self {
            dev,
            slot,
            extent,
            stride,
            color: color_of(spec),
            hud: spec.hud.clone(),
            e2e: spec.video_e2e.clone(),
            planes: Vec::new(),
            pool,
            staging: Vec::with_capacity(COPIES),
            next: 0,
            timer: None,
            copy_gpu_us: None,
        };
        let dev = &upload.dev;
        // SAFETY: the pool is live; the buffers are freed with it.
        let cmds = unsafe {
            dev.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(COPIES as u32),
            )
        }?;
        for cmd in cmds {
            let (buffer, memory, ptr) =
                crate::util::host_buffer(dev, bytes as u64, vk::BufferUsageFlags::TRANSFER_SRC)?;
            // SAFETY: the create-info is a local; the fence is destroyed in `Drop`.
            let fence = unsafe { dev.device.create_fence(&vk::FenceCreateInfo::default(), None) };
            upload.staging.push(Staging {
                buffer,
                memory,
                ptr,
                cmd,
                fence: fence.inspect_err(|_| {
                    // SAFETY: the buffer was never submitted.
                    unsafe {
                        dev.device.destroy_buffer(buffer, None);
                        dev.device.free_memory(memory, None);
                    }
                })?,
                in_flight: false,
            });
        }
        upload.timer = GpuTimer::new(&upload.dev, COPIES);
        tracing::info!(
            "upload: NV12 {}x{} through {COPIES} staging buffers of {bytes} bytes, row {stride}, at {:p}",
            extent.width,
            extent.height,
            upload.staging[0].ptr,
        );
        upload.slot.set_smoothing(spec.smoothing);
        if spec.smoothing == 0 {
            tracing::info!("presenter: newest picture wins at each vblank");
        } else {
            tracing::info!(
                "presenter: pictures in order at their due time, smoothing {} frames",
                spec.smoothing.min(MAX_SMOOTHING)
            );
        }
        Ok(upload)
    }

    /// The staging buffer the next picture is written into. Waits out that buffer's last copy.
    pub fn stage(&mut self) -> Result<StagingPlanes<'_>> {
        let i = self.next;
        self.wait(i)?;
        let y_len = self.stride * self.extent.height as usize;
        let len = y_len * 3 / 2;
        // SAFETY: `ptr` maps `len` bytes of host-coherent memory this upload owns; the copy that
        // last read it has finished (waited above), and the borrow of `self` keeps every other
        // access out until the planes are dropped.
        let all = unsafe { std::slice::from_raw_parts_mut(self.staging[i].ptr, len) };
        let (y, uv) = all.split_at_mut(y_len);
        Ok(StagingPlanes {
            y,
            y_stride: self.stride,
            uv,
            uv_stride: self.stride,
        })
    }

    /// Copies the staged `width`×`height` picture into a free plane set and publishes it, due on
    /// glass at `due`. `false` when every set is still on screen and the picture was dropped.
    pub fn commit(&mut self, width: u32, height: u32, pts_ns: u64, due: Option<Instant>) -> Result<bool> {
        ensure!(
            width <= self.extent.width && height <= self.extent.height,
            "a {width}x{height} picture outgrows the {}x{} upload",
            self.extent.width,
            self.extent.height
        );
        let Some(planes) = self.free_planes()? else {
            tracing::warn!("upload: every plane set is still on screen — dropping this picture");
            return Ok(false);
        };
        let i = self.next;
        self.next = (i + 1) % COPIES;
        let s = &self.staging[i];
        let dev = &self.dev;
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            layer_count: 1,
            ..Default::default()
        };
        let y = [vk::BufferImageCopy::default()
            .buffer_row_length(self.stride as u32)
            .image_subresource(layers)
            .image_extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })];
        let uv = [vk::BufferImageCopy::default()
            .buffer_offset((self.stride * self.extent.height as usize) as u64)
            .buffer_row_length(self.stride as u32 / 2)
            .image_subresource(layers)
            .image_extent(vk::Extent3D {
                width: width.div_ceil(2),
                height: height.div_ceil(2),
                depth: 1,
            })];
        // SAFETY: the command buffer and fence are this upload's and idle (`stage` waited them);
        // the images belong to the plane set, which only this upload writes while it is free.
        unsafe {
            dev.device
                .reset_command_buffer(s.cmd, vk::CommandBufferResetFlags::empty())?;
            dev.device.begin_command_buffer(
                s.cmd,
                &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            if let Some(t) = &mut self.timer {
                t.begin(dev, s.cmd, i);
            }
            for image in planes.images {
                // After the presenter's last read and any earlier copy into this set, which a
                // replaced picture can leave in flight.
                crate::util::barrier(
                    dev,
                    s.cmd,
                    image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    (
                        vk::PipelineStageFlags2::FRAGMENT_SHADER | vk::PipelineStageFlags2::COPY,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    ),
                    (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
                );
            }
            dev.device.cmd_copy_buffer_to_image(
                s.cmd,
                s.buffer,
                planes.images[0],
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &y,
            );
            dev.device.cmd_copy_buffer_to_image(
                s.cmd,
                s.buffer,
                planes.images[1],
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &uv,
            );
            for image in planes.images {
                crate::util::barrier(
                    dev,
                    s.cmd,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
                    (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_READ),
                );
            }
            if let Some(t) = &self.timer {
                t.end(dev, s.cmd, i);
            }
            dev.device.end_command_buffer(s.cmd)?;
            let cmds = [s.cmd];
            let _q = dev.vkd.queue_lock.guard();
            dev.device
                .queue_submit(dev.queue, &[vk::SubmitInfo::default().command_buffers(&cmds)], s.fence)?;
        }
        self.staging[i].in_flight = true;
        self.slot.publish(Picture {
            planes: Planes::Two(planes.views),
            layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            width,
            height,
            color: self.color,
            depth: 8,
            msb_packed: false,
            uv_scale: [
                width as f32 / self.extent.width as f32,
                height as f32 / self.extent.height as f32,
            ],
            decoded_at: Instant::now(),
            due,
            pts_ns,
            decoded_ns: u64::try_from(punktfunk_core::client::now_realtime_ns()).unwrap_or(0),
            turn: None,
            hud: Some(self.hud.clone()),
            e2e: Some(self.e2e.clone()),
            hold: Box::new(planes),
        });
        Ok(true)
    }

    /// Waits for staging buffer `i`'s copy to finish, if it is in flight.
    fn wait(&mut self, i: usize) -> Result<()> {
        let s = &mut self.staging[i];
        if std::mem::take(&mut s.in_flight) {
            // SAFETY: the fence is this upload's and was submitted with buffer `i`'s copy.
            unsafe {
                self.dev
                    .device
                    .wait_for_fences(&[s.fence], true, 1_000_000_000)
                    .context("staging copy")?;
                self.dev.device.reset_fences(&[s.fence])?;
            }
            self.copy_gpu_us = self.timer.as_ref().and_then(|t| t.read(&self.dev, i));
        }
        Ok(())
    }

    /// The GPU time of the last staging copy that has finished, where the GPU can time it.
    pub fn copy_gpu_us(&self) -> Option<u32> {
        self.copy_gpu_us
    }

    /// A plane set nothing else holds, or a new one while there are fewer than [`PLANE_SETS`].
    fn free_planes(&mut self) -> Result<Option<Arc<PlaneSet>>> {
        if let Some(p) = self.planes.iter().find(|p| Arc::strong_count(p) == 1) {
            return Ok(Some(p.clone()));
        }
        if self.planes.len() >= PLANE_SETS {
            return Ok(None);
        }
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
        let local = vk::MemoryPropertyFlags::DEVICE_LOCAL;
        let chroma = vk::Extent2D {
            width: self.extent.width / 2,
            height: self.extent.height / 2,
        };
        let (yi, ym) = crate::util::image(&self.dev, self.extent, vk::Format::R8_UNORM, usage, local)?;
        let (ci, cm) =
            crate::util::image(&self.dev, chroma, vk::Format::R8G8_UNORM, usage, local).inspect_err(|_| {
                // SAFETY: the luma image was never used.
                unsafe {
                    self.dev.device.destroy_image(yi, None);
                    self.dev.device.free_memory(ym, None);
                }
            })?;
        // Views are filled in place: a failed one drops the set, which destroys what was made.
        let mut set = PlaneSet {
            dev: self.dev.clone(),
            images: [yi, ci],
            memory: [ym, cm],
            views: [vk::ImageView::null(); 2],
        };
        set.views[0] = crate::util::view(&self.dev, yi, vk::Format::R8_UNORM)?;
        set.views[1] = crate::util::view(&self.dev, ci, vk::Format::R8G8_UNORM)?;
        let set = Arc::new(set);
        self.planes.push(set.clone());
        Ok(Some(set))
    }
}

impl Drop for Nv12Upload {
    fn drop(&mut self) {
        {
            let _q = self.dev.vkd.queue_lock.guard();
            // SAFETY: idling the shared device under the queue lock before the buffers go.
            let _ = unsafe { self.dev.device.device_wait_idle() };
        }
        // SAFETY: the device is idle and every handle below is this upload's.
        unsafe {
            if let Some(t) = &self.timer {
                t.destroy(&self.dev);
            }
            for s in self.staging.drain(..) {
                self.dev.device.destroy_fence(s.fence, None);
                self.dev.device.destroy_buffer(s.buffer, None);
                self.dev.device.free_memory(s.memory, None);
            }
            self.dev.device.destroy_command_pool(self.pool, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    const PERIOD: Duration = Duration::from_nanos(16_666_667);

    /// Feeds `q` pictures captured `spacing` apart, picture `i` reaching the slot `delay(i)`
    /// after its capture, and returns the takes that showed one.
    fn run(q: &mut Queue<u32>, n: u32, spacing: Duration, delay: impl Fn(u32) -> Duration) -> Vec<u32> {
        let t0 = Instant::now();
        let (mut shown, mut next) = (Vec::new(), 0);
        for take in 0.. {
            while next < n && spacing * next + delay(next) <= PERIOD * take {
                q.push_at(None, (spacing * next).as_nanos() as u64, next);
                next += 1;
            }
            shown.extend(q.take(t0 + PERIOD * (take + 1)).map(|_| take));
            if next == n && q.items.is_empty() {
                break;
            }
        }
        shown
    }

    fn steps(shown: &[u32]) -> Vec<u32> {
        shown.windows(2).map(|w| w[1] - w[0]).collect()
    }

    /// A stream at half the panel's rate, every third picture a refresh late: each is shown two
    /// refreshes after the last, where the first take to find one gives three, one and two.
    #[test]
    fn a_half_rate_stream_keeps_its_cadence() {
        for smoothing in [0, 1] {
            let mut q = Queue::default();
            q.set_smoothing(smoothing);
            let late = |i| PERIOD * (if i % 3 == 0 { 3 } else { 1 }) / 2;
            let shown = run(&mut q, 300, PERIOD * 2, late);
            assert!(steps(&shown).iter().all(|&s| s == 2), "{:?}", steps(&shown));
            assert_eq!((q.window.caught_up, q.drops), (0, Drops::default()));
        }
    }

    /// With no late picture after the first, the latency intent ends the wait by showing one a
    /// refresh early, once. Smoothness keeps it.
    #[test]
    fn a_wait_for_a_place_ends_like_a_backlog() {
        let late = |i| PERIOD * (if i == 0 { 3 } else { 1 }) / 2;
        let mut q = Queue::default();
        let s = steps(&run(&mut q, 300, PERIOD * 2, late));
        assert_eq!(s.iter().filter(|&&s| s == 1).count(), 1, "{s:?}");
        assert!(s.iter().all(|&s| s <= 2));
        assert_eq!((q.window.caught_up, q.drops), (1, Drops::default()));
        q = Queue::default();
        q.set_smoothing(1);
        assert!(steps(&run(&mut q, 300, PERIOD * 2, late)).iter().all(|&s| s == 2));
    }

    /// Streams at the panel's rate and a little under it never wait for a place. One a little
    /// over half the rate waits, and falls no further behind for it.
    #[test]
    fn other_rates_keep_the_first_take() {
        let jitter = |i| PERIOD * (1 + i % 2) / 4;
        for fps in [60, 57, 45, 40] {
            let mut q = Queue::default();
            run(&mut q, 600, Duration::from_secs(1) / fps, jitter);
            assert_eq!(q.window.placed, 0, "{fps} fps");
        }
        let mut q = Queue::default();
        let shown = run(&mut q, 620, Duration::from_secs(1) / 31, |i| {
            PERIOD * (if i == 0 { 3 } else { 1 }) / 2
        });
        assert_eq!((shown.len(), q.drops), (620, Drops::default()));
        assert!(shown[619] - shown[0] <= 20 * 60 + 2, "{}", shown[619] - shown[0]);
    }

    /// The latency intent reads no due time, shows two pictures of one refresh on two, and
    /// lets a third replace the oldest.
    #[test]
    fn the_latency_intent_shows_in_order_and_lets_one_wait() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.push(Some(ms(t0, 500)), 1);
        q.push(Some(ms(t0, 500)), 2);
        assert_eq!(q.take(t0), Some(1), "the due time is not read");
        assert_eq!(q.take(t0), Some(2));
        assert_eq!(q.take(t0), None);
        assert_eq!(q.drops, Drops::default());
        for i in 3..=5 {
            q.push(None, i);
        }
        assert_eq!(q.take(t0), Some(4), "a third replaced the oldest");
        assert_eq!((q.drops.replaced, q.drops.overflow), (1, 0));
    }

    /// Arrivals straddling the take: every other picture lands just after it, with the next.
    /// Each is shown, where the newer replacing the older lost one picture in two.
    #[test]
    fn arrivals_straddling_the_take_lose_no_picture() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        let mut shown = Vec::new();
        for i in 0..200_u64 {
            if i % 2 == 1 {
                q.push(None, i - 1);
                q.push(None, i);
            }
            shown.extend(q.take(t0));
        }
        shown.extend(q.take(t0));
        assert_eq!(shown, (0..200).collect::<Vec<_>>());
        assert_eq!(q.drops, Drops::default());
    }

    /// One late picture leaves the next waiting behind every take: the slot skips one to end
    /// the refresh of latency that is.
    #[test]
    fn the_latency_intent_skips_a_standing_backlog() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.push(None, 0);
        let mut shown = Vec::new();
        for i in 1..=u64::from(STANDING_TAKES) + 2 {
            q.push(None, i);
            shown.extend(q.take(t0));
        }
        let skip = STANDING_TAKES as usize - 1;
        assert_eq!(shown[skip - 1], skip as u64 - 1);
        assert_eq!(shown[skip], skip as u64 + 1, "one picture skipped");
        assert_eq!(q.items.len(), 0, "nothing stands behind the take after it");
        assert_eq!((q.drops.replaced, q.window.caught_up), (1, 1));
    }

    #[test]
    fn two_in_one_refresh_take_one_each() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        q.push(Some(ms(t0, 10)), 1);
        q.push(Some(ms(t0, 15)), 2);
        assert_eq!(q.take(ms(t0, 16)), Some(1));
        assert_eq!(q.take(ms(t0, 33)), Some(2), "the second waits for the next vblank");
        assert_eq!(q.take(ms(t0, 50)), None);
        assert_eq!(q.drops, Drops::default(), "nothing was lost");
    }

    #[test]
    fn a_picture_waits_for_its_due_time() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(2);
        q.push(Some(ms(t0, 40)), 1);
        assert_eq!(q.take(ms(t0, 16)), None);
        assert_eq!(q.take(ms(t0, 33)), None);
        assert_eq!(q.take(ms(t0, 50)), Some(1));
    }

    #[test]
    fn a_backlog_drops_its_oldest_to_keep_the_budget() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        for i in 0..3 {
            q.push(Some(ms(t0, i * 16)), i);
        }
        assert_eq!(q.take(ms(t0, 100)), Some(1), "three due: the oldest goes, one waits");
        assert_eq!(q.take(ms(t0, 116)), Some(2));
        assert_eq!((q.drops.replaced, q.drops.overflow), (1, 0));
    }

    #[test]
    fn the_queue_is_bounded_past_its_budget() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        for i in 0..10 {
            q.push(Some(ms(t0, 1_000)), i);
        }
        assert_eq!(q.items.len(), 1 + SMOOTHING_SLACK);
        assert_eq!(q.items.front().map(|(.., i)| *i), Some(7));
        assert_eq!((q.drops.replaced, q.drops.overflow), (0, 7));
    }

    #[test]
    fn a_queue_ahead_of_its_due_times_still_moves() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        q.push(Some(ms(t0, 1_000)), 0);
        q.push(Some(ms(t0, 1_016)), 1);
        assert_eq!(q.take(t0), None, "two within the budget wait");
        q.push(Some(ms(t0, 1_033)), 2);
        assert_eq!(q.take(ms(t0, 16)), Some(0), "a third goes out early, not trimmed");
        q.push(Some(ms(t0, 1_050)), 3);
        assert_eq!(q.take(ms(t0, 33)), Some(1));
        assert_eq!(q.drops, Drops::default());
    }

    #[test]
    fn no_due_time_is_due_at_once() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(3);
        q.push(None, 1);
        assert_eq!(q.take(t0), Some(1));
    }

    /// A backlog back within half a second of a skip says the picture skipped was in use: the
    /// next stands twice as long. One that comes back later than that puts the wait back.
    #[test]
    fn a_skip_undone_at_once_doubles_the_wait() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        // Takes until a standing backlog is skipped, a picture landing ahead of each.
        let stand = |q: &mut Queue<u64>| {
            q.push(None, 0);
            let (skips, mut takes) = (q.window.caught_up, 0);
            while q.window.caught_up == skips {
                q.push(None, 0);
                q.take(t0);
                takes += 1;
            }
            takes
        };
        assert_eq!(stand(&mut q), STANDING_TAKES);
        assert_eq!(stand(&mut q), STANDING_TAKES * 2, "back at once");
        for _ in 0..=STANDING_TAKES {
            q.push(None, 0);
            q.take(t0);
        }
        assert_eq!(stand(&mut q), STANDING_TAKES, "back after a clear half second");
    }

    #[test]
    fn smoothness_lets_a_picture_stand_a_minute() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        q.push(Some(t0), 0);
        let mut shown = Vec::new();
        for i in 1..=u64::from(STANDING_MAX) + 2 {
            q.push(Some(ms(t0, i * 16)), i);
            shown.extend(q.take(ms(t0, i * 16 + 1)));
        }
        let skip = STANDING_MAX as usize - 1;
        assert_eq!(shown[skip - 1], skip as u64 - 1);
        assert_eq!(shown[skip], skip as u64 + 1, "one picture skipped");
        assert_eq!(q.items.len(), 0, "nothing stands behind the take after it");
        assert_eq!((q.drops.replaced, q.window.caught_up), (1, 1));
    }

    #[test]
    fn a_backlog_that_drains_is_not_skipped() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        for i in 0..200_u64 {
            match i % 10 {
                // One picture arrives late with the next; the host later skips one, which drains it.
                2 | 6 => {}
                3 => {
                    q.push(Some(ms(t0, (i - 1) * 16)), i - 1);
                    q.push(Some(ms(t0, i * 16)), i);
                }
                _ => q.push(Some(ms(t0, i * 16)), i),
            }
            q.take(ms(t0, i * 16 + 1));
        }
        assert_eq!(q.drops, Drops::default());
        assert_eq!(q.window.caught_up, 0);
    }

    /// The window says whether a due time held anything, how late the takes ran and what
    /// stood behind each: the figures that tell a binding budget from a plain queue.
    #[test]
    fn the_window_counts_holds_lateness_and_what_waits() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.set_smoothing(1);
        q.push(Some(ms(t0, 40)), 1);
        assert_eq!(q.take(ms(t0, 16)), None, "not due: held");
        q.push(Some(ms(t0, 45)), 2);
        assert_eq!(q.take(ms(t0, 50)), Some(1), "10 ms late, one behind it");
        q.push(None, 3);
        assert_eq!(q.take(ms(t0, 66)), Some(2));
        assert_eq!(q.take(ms(t0, 83)), Some(3));
        let w = &q.window;
        assert_eq!((w.taken, w.held, w.undue, w.early), (3, 1, 1, 0));
        assert_eq!((w.late_n, w.late_max_us), (2, 21_000));
        assert_eq!(w.left, [1, 2, 0]);
        assert!(q.window.close(ms(t0, 0)).is_none(), "the first close arms the window");
        assert!(q.window.close(ms(t0, 10_000)).is_some());
        assert_eq!(q.window.taken, 0, "the next window starts empty");
    }
}
