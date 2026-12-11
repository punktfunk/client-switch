//! Pictures sampled where NVDEC wrote them. A decoder surface is imported once
//! (`VK_EXT_external_memory_host`) as a buffer, with an R8 view of its luma plane and an RG8 view
//! of its `CbCr` plane, and the tiled CSC pass detiles the 16Bx2 block-linear layout as it samples.
//! No VIC transfer, no copy, no upload: a picture is published once NVDEC is done with it.
//!
//! Where the driver lays an image out in NVDEC's blocks, the planes are also two images over the
//! same memory ([`Textures`]), and the sampler detiles and filters them: the sampled CSC pass.
//!
//! NVDEC cycles through a few surfaces, so imports are kept, by address, while the lane lives.
//! [`InPlace::check`] reads one picture's surface back through the GPU, at the addresses the tiled
//! pass samples and through the images, and compares each with the VIC's copy of the same
//! picture: a layout or an import the console does not honour shows there, before any picture
//! goes out that way.

use std::any::Any;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{ensure, Context, Result};
use ash::vk;
use pf_client_video::video_color::ColorDesc;
use pf_console_app::platform::StreamSpec;

use crate::device::GpuDevice;
use crate::picture::{Picture, Planes, VideoSlot};

/// Surfaces kept imported: NVDEC's references and the pictures in flight, a dozen at the deepest
/// smoothing budget.
const MAX_IMPORTS: usize = 32;
/// A check samples this many rows by this many 16-byte atoms in each plane.
const CHECK_GRID: u32 = 16;
/// A byte read back within this of the VIC's copy is the same sample.
const CHECK_TOLERANCE: u8 = 2;
/// Luma samples spread less than this cannot tell one layout from another.
const CHECK_MIN_SPREAD: u8 = 32;
/// A check's atoms, 16 bytes each, from both planes.
const CHECK_BYTES: u64 = 2 * (CHECK_GRID * CHECK_GRID) as u64 * 16;
/// A host import starts and ends on a 4 KiB page.
const HOST_PAGE: u64 = 4096;
/// A block of NVDEC's layout: 64 bytes by 16 rows. NVK caps an image's block at the alignment
/// asked for and takes any power of two, this one below the 4 KiB it lists.
const BLOCK_BYTES: u32 = 1024;
const HOST_HANDLE: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;

/// A decoder surface as the lane hands it over: NV12, both planes 16Bx2 block-linear.
#[derive(Clone, Copy, Debug)]
pub struct TiledSurface {
    /// The surface's memory, 4 KiB aligned, and its length, a 4 KiB multiple.
    pub base: *const u8,
    pub size: usize,
    /// Bytes a row of either plane, a multiple of 64.
    pub pitch: u32,
    pub chroma_offset: u32,
    pub width: u32,
    pub height: u32,
    /// The decoder's surface pool. A new one may reuse an older one's freed addresses.
    pub pool: u32,
}

/// The byte at column `x`, row `y` of a 16Bx2 block-linear plane `pitch` bytes wide with two
/// GOBs (16 rows) to a block. `shaders/nv12_tiled.frag` sums the same terms, its row and column
/// parts apart.
pub fn block_linear(x: u32, y: u32, pitch: u32) -> u32 {
    (y >> 4) * (pitch << 4)
        + (x >> 6) * 1024
        + ((y >> 3) & 1) * 512
        + ((x >> 5) & 1) * 256
        + ((y >> 1) & 3) * 64
        + ((x >> 4) & 1) * 32
        + (y & 1) * 16
        + (x & 15)
}

/// What a check found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The GPU read the sampled atoms as the VIC wrote them, but for `differ` of `atoms`.
    Match { atoms: usize, differ: usize },
    /// Too many of the sampled atoms came back otherwise: not a layout to sample in place.
    Differ { atoms: usize, differ: usize },
    /// Too little detail to tell layouts apart; a later picture decides.
    Flat,
}

/// One surface's import: the buffer over its memory and the plane views the shader reads.
struct Import {
    dev: Arc<GpuDevice>,
    base: usize,
    size: usize,
    pool: u32,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    views: [vk::BufferView; 2],
    textures: Option<Textures>,
}

impl Drop for Import {
    fn drop(&mut self) {
        // The Y image goes before the memory under it.
        self.textures = None;
        // SAFETY: pictures hold an import until the frame that sampled it has finished, and a
        // check waits its copy, so nothing in flight reads it; null handles are no-ops.
        unsafe {
            for view in self.views {
                self.dev.device.destroy_buffer_view(view, None);
            }
            self.dev.device.destroy_buffer(self.buffer, None);
            self.dev.device.free_memory(self.memory, None);
        }
    }
}

/// A surface's planes as images in the block layout NVDEC wrote, which the GPU's sampler detiles
/// and filters itself. Y lies over the import. `CbCr` lies over a second import, of the surface's
/// tail ([`tail`]): the driver binds an image only in steps of the image's alignment.
struct Textures {
    dev: Arc<GpuDevice>,
    images: [vk::Image; 2],
    views: [vk::ImageView; 2],
    tail: vk::DeviceMemory,
    /// One over each image's size in texels: Y's width and height, then `CbCr`'s.
    texel: [f32; 4],
    /// The `CbCr` image's row the plane starts at.
    chroma_row: u32,
}

impl Drop for Textures {
    fn drop(&mut self) {
        // SAFETY: as the import's drop, which runs this first; null handles are no-ops.
        unsafe {
            for view in self.views {
                self.dev.device.destroy_image_view(view, None);
            }
            for image in self.images {
                self.dev.device.destroy_image(image, None);
            }
            self.dev.device.free_memory(self.tail, None);
        }
    }
}

/// Whether surfaces go out as images the sampler reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sampling {
    /// No check has read a surface through its images yet.
    Untried,
    On,
    Off,
}

/// The check's copy out of a surface into memory the CPU reads.
struct Readback {
    dev: Arc<GpuDevice>,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *const u8,
}

impl Drop for Readback {
    fn drop(&mut self) {
        // SAFETY: every check waits its fence, so the copy is done; the handles are this one's.
        unsafe {
            self.dev.device.destroy_fence(self.fence, None);
            self.dev.device.destroy_command_pool(self.pool, None);
            self.dev.device.destroy_buffer(self.buffer, None);
            self.dev.device.free_memory(self.memory, None);
        }
    }
}

impl Readback {
    /// Records with `record`, submits and waits for the GPU.
    fn run(&self, record: impl FnOnce(vk::CommandBuffer)) -> Result<()> {
        let dev = &self.dev;
        // SAFETY: the command buffer and fence are this read-back's and idle, since every run
        // waits them; `record` gets the buffer while it is recording.
        unsafe {
            dev.device
                .reset_command_buffer(self.cmd, vk::CommandBufferResetFlags::empty())?;
            dev.device.begin_command_buffer(
                self.cmd,
                &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;
            record(self.cmd);
            dev.device.end_command_buffer(self.cmd)?;
            let cmds = [self.cmd];
            {
                let _q = dev.vkd.queue_lock.guard();
                dev.device.queue_submit(
                    dev.queue,
                    &[vk::SubmitInfo::default().command_buffers(&cmds)],
                    self.fence,
                )?;
            }
            let waited = dev.device.wait_for_fences(&[self.fence], true, 1_000_000_000);
            dev.device.reset_fences(&[self.fence])?;
            waited.context("wait for the read-back's commands")
        }
    }

    /// The first `atoms` atoms a run copied out.
    fn atoms(&self, atoms: usize) -> &[u8] {
        assert!(atoms as u64 * 16 <= CHECK_BYTES);
        // SAFETY: `ptr` maps `CHECK_BYTES` of host-coherent memory, and no run is in flight.
        unsafe { std::slice::from_raw_parts(self.ptr, atoms * 16) }
    }
}

/// Decoder surfaces published to the presenter's slot as they are.
pub struct InPlace {
    dev: Arc<GpuDevice>,
    slot: Arc<VideoSlot>,
    color: ColorDesc,
    hud: Arc<punktfunk_core::hud::Stats>,
    e2e: pf_console_app::platform::VideoE2e,
    host: ash::ext::external_memory_host::Device,
    /// Oldest first.
    imports: Vec<Arc<Import>>,
    readback: Readback,
    sampling: Sampling,
}

// SAFETY: the read-back pointer maps memory this value owns, read only by `check` under
// `&mut self`; the rest is handles and `Arc`s that are `Send`.
unsafe impl Send for InPlace {}

impl InPlace {
    /// For `spec`'s stream on `dev`, publishing to `slot`. Fails where the device cannot import
    /// host memory or read the planes as texel buffers, or for an HDR stream.
    pub fn new(dev: Arc<GpuDevice>, slot: Arc<VideoSlot>, spec: &StreamSpec) -> Result<Self> {
        ensure!(dev.host_import, "the device cannot import host memory");
        let color = crate::picture::color_of(spec);
        ensure!(
            !color.is_pq(),
            "an HDR stream needs the tonemap, which the tiled pass leaves out"
        );
        for format in [vk::Format::R8_UNORM, vk::Format::R8G8_UNORM] {
            // SAFETY: read-only query on a live physical device.
            let props = unsafe { dev.instance.get_physical_device_format_properties(dev.pdev, format) };
            ensure!(
                props
                    .buffer_features
                    .contains(vk::FormatFeatureFlags::UNIFORM_TEXEL_BUFFER),
                "the device has no {format:?} texel buffers"
            );
        }
        let host = ash::ext::external_memory_host::Device::new(&dev.instance, &dev.device);
        Ok(Self {
            readback: readback(&dev)?,
            sampling: Sampling::Untried,
            dev,
            slot,
            color,
            hud: spec.hud.clone(),
            e2e: spec.video_e2e.clone(),
            host,
            imports: Vec::new(),
        })
    }

    /// Queues the picture in `s` on the slot, due on glass at `due`. `hold` keeps the surface
    /// from being decoded into again; the picture keeps it until its last frame has sampled it.
    pub fn publish(
        &mut self,
        s: &TiledSurface,
        pts_ns: u64,
        due: Option<Instant>,
        hold: Box<dyn Any + Send + Sync>,
    ) -> Result<()> {
        let import = self.import(s)?;
        let (planes, layout) = match (&import.textures, self.sampling) {
            (Some(t), Sampling::On) => (
                Planes::Sampled {
                    views: t.views,
                    texel: t.texel,
                    chroma_row: t.chroma_row,
                },
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            _ => (
                Planes::Tiled {
                    views: import.views,
                    pitch: s.pitch,
                },
                vk::ImageLayout::UNDEFINED,
            ),
        };
        self.slot.publish(Picture {
            planes,
            layout,
            width: s.width,
            height: s.height,
            color: self.color,
            depth: 8,
            msb_packed: false,
            uv_scale: [1.0, 1.0],
            decoded_at: Instant::now(),
            due,
            pts_ns,
            decoded_ns: u64::try_from(punktfunk_core::client::now_realtime_ns()).unwrap_or(0),
            turn: None,
            hud: Some(self.hud.clone()),
            e2e: Some(self.e2e.clone()),
            // The import drops first: the GPU's mapping ends before NVDEC may reuse the surface.
            hold: Box::new((import, hold)),
        });
        Ok(())
    }

    /// Reads `s` back through the GPU and compares it with the same picture as the VIC wrote it,
    /// pitch-linear, into `y` and `uv`: at the addresses the tiled pass samples, and through the
    /// surface's images until one such read has settled whether the sampler reads the planes.
    /// A match through the images is a match.
    pub fn check(&mut self, s: &TiledSurface, y: &[u8], y_stride: usize, uv: &[u8], uv_stride: usize) -> Result<Check> {
        ensure!(
            s.width >= 32 && s.height >= 2,
            "a {}x{} picture is too small to check",
            s.width,
            s.height
        );
        let atoms = atoms(s, y_stride, uv_stride);
        let import = self.import(s)?;
        let regions: Vec<vk::BufferCopy> = atoms
            .iter()
            .enumerate()
            .map(|(i, a)| {
                vk::BufferCopy::default()
                    .src_offset(a.surface)
                    .dst_offset(i as u64 * 16)
                    .size(16)
            })
            .collect();
        let (dev, rb) = (&self.dev, &self.readback);
        rb.run(|cmd| {
            // SAFETY: `cmd` is recording; the copy reads the import, which stays alive in the
            // cache, into the read-back.
            unsafe {
                from_decoder(dev, cmd);
                dev.device.cmd_copy_buffer(cmd, import.buffer, rb.buffer, &regions);
                to_host(dev, cmd);
            }
        })?;
        let buffers = verdict(rb.atoms(atoms.len()), &atoms, y, uv)?;
        let Some(t) = import.textures.as_ref().filter(|_| self.sampling == Sampling::Untried) else {
            return Ok(buffers);
        };
        let images = read_textures(dev, rb, t, &atoms).and_then(|()| verdict(rb.atoms(atoms.len()), &atoms, y, uv));
        match images {
            Ok(Check::Flat) => {}
            Ok(Check::Match { atoms, differ }) => {
                tracing::info!(
                    "in place: the surface's images read back as the VIC wrote it ({differ} of {atoms} atoms off); the sampler reads the planes"
                );
                self.sampling = Sampling::On;
                return images;
            }
            Ok(Check::Differ { atoms, differ }) => {
                tracing::warn!(
                    "in place: {differ} of {atoms} atoms read back otherwise through the surface's images; the planes stay texel buffers"
                );
                self.sampling = Sampling::Off;
            }
            Err(e) => {
                tracing::warn!(
                    "in place: no read-back through the surface's images, the planes stay texel buffers: {e:#}"
                );
                self.sampling = Sampling::Off;
            }
        }
        Ok(buffers)
    }

    /// The import of `s`, made on first sight, with its images unless a check found them wrong.
    /// Imports of an older pool go, those still on screen with their pictures; past
    /// [`MAX_IMPORTS`] the oldest that no picture holds goes.
    fn import(&mut self, s: &TiledSurface) -> Result<Arc<Import>> {
        self.imports.retain(|i| i.pool == s.pool);
        let base = s.base as usize;
        if let Some(import) = self.imports.iter().find(|i| i.base == base && i.size == s.size) {
            return Ok(import.clone());
        }
        if self.imports.len() >= MAX_IMPORTS {
            if let Some(at) = self.imports.iter().position(|i| Arc::strong_count(i) == 1) {
                self.imports.remove(at);
            }
        }
        let mut import = make_import(&self.dev, &self.host, s)?;
        if self.sampling != Sampling::Off {
            match make_textures(&self.dev, &self.host, &self.readback, s, import.memory) {
                Ok(t) => import.textures = Some(t),
                Err(e) if self.sampling == Sampling::On => return Err(e.context("images over the surface")),
                Err(e) => {
                    tracing::warn!("in place: no images over the surface, the planes stay texel buffers: {e:#}");
                    self.sampling = Sampling::Off;
                }
            }
        }
        let import = Arc::new(import);
        self.imports.push(import.clone());
        Ok(import)
    }
}

/// Imports `s`'s memory as a buffer with its two plane views.
fn make_import(
    dev: &Arc<GpuDevice>,
    host: &ash::ext::external_memory_host::Device,
    s: &TiledSurface,
) -> Result<Import> {
    // SAFETY: read-only query on a live physical device.
    let limits = unsafe { dev.instance.get_physical_device_properties(dev.pdev) }.limits;
    let (size, chroma) = (s.size as u64, u64::from(s.chroma_offset));
    ensure!(
        chroma > 0 && chroma < size && chroma % limits.min_texel_buffer_offset_alignment.max(1) == 0,
        "the CbCr plane at {chroma} of {size} bytes cannot start a texel buffer"
    );
    ensure!(
        size <= u64::from(limits.max_texel_buffer_elements),
        "a {size}-byte surface outgrows the device's texel buffers"
    );
    // Handles are filled in place: a failed step drops the import, which destroys what was made.
    let mut import = Import {
        dev: dev.clone(),
        base: s.base as usize,
        size: s.size,
        pool: s.pool,
        buffer: vk::Buffer::null(),
        memory: vk::DeviceMemory::null(),
        views: [vk::BufferView::null(); 2],
        textures: None,
    };
    let mut external = vk::ExternalMemoryBufferCreateInfo::default().handle_types(HOST_HANDLE);
    // SAFETY: the builders are locals that outlive the calls; `s.base` is 4 KiB aligned host
    // memory the decoder keeps for longer than the import, which the picture holds before it.
    unsafe {
        import.buffer = dev.device.create_buffer(
            &vk::BufferCreateInfo::default()
                .size(size)
                .usage(vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .push_next(&mut external),
            None,
        )?;
        let req = dev.device.get_buffer_memory_requirements(import.buffer);
        ensure!(
            req.size <= size,
            "the buffer wants {} bytes of a {size}-byte surface",
            req.size
        );
        import.memory =
            import_host(dev, host, s.base, size, req.memory_type_bits).context("import the decoder's surface")?;
        dev.device.bind_buffer_memory(import.buffer, import.memory, 0)?;
        for (i, (format, offset, range)) in [
            (vk::Format::R8_UNORM, 0, chroma),
            (vk::Format::R8G8_UNORM, chroma, (size - chroma) & !1),
        ]
        .into_iter()
        .enumerate()
        {
            import.views[i] = dev.device.create_buffer_view(
                &vk::BufferViewCreateInfo::default()
                    .buffer(import.buffer)
                    .format(format)
                    .offset(offset)
                    .range(range),
                None,
            )?;
        }
    }
    Ok(import)
}

/// `size` bytes of host memory at `ptr`, imported for an object that takes the memory types in
/// `bits`.
///
/// # Safety
/// `ptr` and `size` are 4 KiB multiples, and the memory stays mapped for as long as the import.
unsafe fn import_host(
    dev: &GpuDevice,
    host: &ash::ext::external_memory_host::Device,
    ptr: *const u8,
    size: u64,
    bits: u32,
) -> Result<vk::DeviceMemory> {
    let mut props = vk::MemoryHostPointerPropertiesEXT::default();
    // SAFETY: the builders are locals that outlive the calls; the caller vouches for the memory.
    unsafe {
        (host.fp().get_memory_host_pointer_properties_ext)(dev.device.handle(), HOST_HANDLE, ptr.cast(), &mut props)
            .result()
            .context("host pointer properties")?;
        let bits = props.memory_type_bits & bits;
        // Cached keeps the decoder's pages as they are; a coherent import would make them uncached.
        let ty = dev
            .memory_type(bits, vk::MemoryPropertyFlags::HOST_CACHED)
            .or_else(|| dev.memory_type(bits, vk::MemoryPropertyFlags::empty()))
            .context("no memory type takes the decoder's surface")?;
        let mut from_host = vk::ImportMemoryHostPointerInfoEXT::default()
            .handle_type(HOST_HANDLE)
            .host_pointer(ptr.cast_mut().cast());
        Ok(dev.device.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(size)
                .memory_type_index(ty)
                .push_next(&mut from_host),
            None,
        )?)
    }
}

/// `VkImageAlignmentControlCreateInfoMESA`, which ash 0.38 does not carry.
#[repr(C)]
struct AlignmentControl {
    s_type: vk::StructureType,
    p_next: *const c_void,
    maximum_requested_alignment: u32,
}

// SAFETY: the struct is the C one, which extends `VkImageCreateInfo`.
unsafe impl vk::ExtendsImageCreateInfo for AlignmentControl {}

/// A sampled 2D image for host memory, its block capped at NVDEC's where the driver takes a cap.
/// The caller destroys it.
fn plane_image(dev: &GpuDevice, format: vk::Format, width: u32, height: u32) -> Result<vk::Image> {
    let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(HOST_HANDLE);
    let mut cap = AlignmentControl {
        s_type: vk::StructureType::from_raw(1_000_575_002),
        p_next: std::ptr::null(),
        maximum_requested_alignment: BLOCK_BYTES,
    };
    let mut ci = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
        .initial_layout(vk::ImageLayout::PREINITIALIZED)
        .push_next(&mut external);
    if dev.alignment_control {
        ci = ci.push_next(&mut cap);
    }
    // SAFETY: `ci` and its chain are locals that outlive the call.
    Ok(unsafe { dev.device.create_image(&ci, None) }?)
}

/// Where a surface's `CbCr` image starts and how far it reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tail {
    /// The image's and its import's offset in the surface.
    start: u64,
    /// Bytes from there to the surface's end.
    len: u64,
    /// The image's rows, whole blocks of 16.
    rows: u32,
    /// The image's row the `CbCr` plane starts at.
    chroma_row: u32,
}

/// The latest start for a `CbCr` image the driver can bind: on a host page, whole block rows
/// before the plane, and a multiple of `align`, the image's alignment, before the surface's end.
/// The driver maps an image in steps of `align` and not past its memory, and a surface's size is
/// seldom such a multiple, so the image ends with the surface and starts where that leaves it.
/// `None` when no start fits, or the picture's chroma would run past the image.
fn tail(s: &TiledSurface, align: u64) -> Option<Tail> {
    let block_row = u64::from(s.pitch) * 16;
    let (size, chroma) = (s.size as u64, u64::from(s.chroma_offset));
    let start = (0..=chroma / block_row)
        .map(|k| chroma - k * block_row)
        .find(|start| start % HOST_PAGE == 0 && (size - start) % align.max(1) == 0)?;
    let len = size - start;
    let rows = u32::try_from(len / block_row * 16).ok()?;
    let chroma_row = u32::try_from((chroma - start) / u64::from(s.pitch)).ok()?;
    (rows >= chroma_row + s.height.div_ceil(2)).then_some(Tail {
        start,
        len,
        rows,
        chroma_row,
    })
}

/// The images over `s`, whose import is `whole`, left for the sampler to read; `rb` runs their
/// one layout change.
fn make_textures(
    dev: &Arc<GpuDevice>,
    host: &ash::ext::external_memory_host::Device,
    rb: &Readback,
    s: &TiledSurface,
    whole: vk::DeviceMemory,
) -> Result<Textures> {
    let pitch = u64::from(s.pitch);
    let (size, chroma) = (s.size as u64, u64::from(s.chroma_offset));
    ensure!(
        chroma % (pitch * 16) == 0,
        "the CbCr plane at {chroma} starts inside a block row"
    );
    let y_rows = u32::try_from(chroma / pitch)?;
    // Handles are filled in place: a failed step drops the images, which destroys what was made.
    let mut t = Textures {
        dev: dev.clone(),
        images: [vk::Image::null(); 2],
        views: [vk::ImageView::null(); 2],
        tail: vk::DeviceMemory::null(),
        texel: [0.0; 4],
        chroma_row: 0,
    };
    let (y, c) = (vk::Format::R8_UNORM, vk::Format::R8G8_UNORM);
    // SAFETY: the images bind memory imported from `s`, which the decoder keeps for longer than
    // the import that holds these; the tail is whole pages inside the surface.
    let at = unsafe {
        t.images[0] = plane_image(dev, y, s.pitch, y_rows)?;
        let req = dev.device.get_image_memory_requirements(t.images[0]);
        ensure!(
            req.size <= size,
            "the Y image wants {} bytes of a {size}-byte surface",
            req.size
        );
        dev.device
            .bind_image_memory(t.images[0], whole, 0)
            .context("bind the Y image")?;
        let at = tail(s, req.alignment).context("no CbCr image fits the surface's tail")?;
        t.images[1] = plane_image(dev, c, s.pitch / 2, at.rows)?;
        let req = dev.device.get_image_memory_requirements(t.images[1]);
        ensure!(
            req.size <= at.len,
            "the CbCr image wants {} bytes of a {}-byte tail",
            req.size,
            at.len
        );
        t.tail = import_host(
            dev,
            host,
            s.base.add(usize::try_from(at.start)?),
            at.len,
            req.memory_type_bits,
        )
        .context("import the surface's tail")?;
        dev.device
            .bind_image_memory(t.images[1], t.tail, 0)
            .context("bind the CbCr image")?;
        at
    };
    t.views[0] = crate::util::view(dev, t.images[0], y)?;
    t.views[1] = crate::util::view(dev, t.images[1], c)?;
    rb.run(|cmd| {
        for image in t.images {
            // SAFETY: `cmd` is recording and the image is live.
            unsafe {
                crate::util::barrier(
                    dev,
                    cmd,
                    image,
                    vk::ImageLayout::PREINITIALIZED,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    (vk::PipelineStageFlags2::NONE, vk::AccessFlags2::NONE),
                    SAMPLER_READ,
                );
            }
        }
    })?;
    t.texel = [
        1.0 / s.pitch as f32,
        1.0 / y_rows as f32,
        2.0 / s.pitch as f32,
        1.0 / at.rows as f32,
    ];
    t.chroma_row = at.chroma_row;
    Ok(t)
}

const SAMPLER_READ: (vk::PipelineStageFlags2, vk::AccessFlags2) =
    (vk::PipelineStageFlags2::FRAGMENT_SHADER, vk::AccessFlags2::SHADER_READ);
const COPY_READ: (vk::PipelineStageFlags2, vk::AccessFlags2) =
    (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_READ);

/// Orders the decoder's writes before a copy out of its surface.
///
/// # Safety
/// `cmd` is recording on `dev`.
unsafe fn from_decoder(dev: &GpuDevice, cmd: vk::CommandBuffer) {
    // SAFETY: forwarded from the caller.
    unsafe {
        crate::util::memory_barrier(
            dev,
            cmd,
            (
                vk::PipelineStageFlags2::HOST | vk::PipelineStageFlags2::ALL_COMMANDS,
                vk::AccessFlags2::HOST_WRITE | vk::AccessFlags2::MEMORY_WRITE,
            ),
            COPY_READ,
        );
    }
}

/// Orders a copy into the read-back before the CPU's read of it.
///
/// # Safety
/// `cmd` is recording on `dev`.
unsafe fn to_host(dev: &GpuDevice, cmd: vk::CommandBuffer) {
    // SAFETY: forwarded from the caller.
    unsafe {
        crate::util::memory_barrier(
            dev,
            cmd,
            (vk::PipelineStageFlags2::COPY, vk::AccessFlags2::TRANSFER_WRITE),
            (vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_READ),
        );
    }
}

/// Copies `atoms` out of a surface's images into the read-back, each where the buffer copy puts it.
fn read_textures(dev: &GpuDevice, rb: &Readback, t: &Textures, atoms: &[Atom]) -> Result<()> {
    let mut regions = [Vec::new(), Vec::new()];
    for (i, a) in atoms.iter().enumerate() {
        // An atom is 16 luma texels or 8 `CbCr` pairs.
        let (plane, x, y, width) = if a.luma {
            (0, a.x, a.y, 16)
        } else {
            (1, a.x / 2, a.y + t.chroma_row, 8)
        };
        regions[plane].push(
            vk::BufferImageCopy::default()
                .buffer_offset(i as u64 * 16)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_offset(vk::Offset3D {
                    x: i32::try_from(x)?,
                    y: i32::try_from(y)?,
                    z: 0,
                })
                .image_extent(vk::Extent3D {
                    width,
                    height: 1,
                    depth: 1,
                }),
        );
    }
    let (sampled, source) = (
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
    );
    rb.run(|cmd| {
        // SAFETY: `cmd` is recording; the images are live, held by the import the caller holds.
        unsafe {
            from_decoder(dev, cmd);
            for (&image, regions) in t.images.iter().zip(&regions) {
                crate::util::barrier(dev, cmd, image, sampled, source, SAMPLER_READ, COPY_READ);
                dev.device
                    .cmd_copy_image_to_buffer(cmd, image, source, rb.buffer, regions);
                crate::util::barrier(dev, cmd, image, source, sampled, COPY_READ, SAMPLER_READ);
            }
            to_host(dev, cmd);
        }
    })
}

/// What the atoms read back into `got` say against the VIC's planes `y` and `uv`.
fn verdict(got: &[u8], atoms: &[Atom], y: &[u8], uv: &[u8]) -> Result<Check> {
    let mut differ = 0;
    let (mut lo, mut hi) = (u8::MAX, u8::MIN);
    for (i, a) in atoms.iter().enumerate() {
        let plane = if a.luma { y } else { uv };
        let want = plane
            .get(a.linear..a.linear + 16)
            .context("the VIC's copy is smaller than the picture")?;
        if a.luma {
            lo = want.iter().fold(lo, |m, &b| m.min(b));
            hi = want.iter().fold(hi, |m, &b| m.max(b));
        }
        let read = &got[i * 16..i * 16 + 16];
        differ += usize::from(read.iter().zip(want).any(|(g, w)| g.abs_diff(*w) > CHECK_TOLERANCE));
    }
    if hi.saturating_sub(lo) < CHECK_MIN_SPREAD {
        return Ok(Check::Flat);
    }
    // A wrong layout or import reads back nearly every atom wrong; the VIC may round a few.
    let atoms = atoms.len();
    Ok(if differ * 32 <= atoms {
        Check::Match { atoms, differ }
    } else {
        Check::Differ { atoms, differ }
    })
}

/// The read-back for a check's atoms, with its command buffer and fence.
fn readback(dev: &Arc<GpuDevice>) -> Result<Readback> {
    let (buffer, memory, ptr) = crate::util::host_buffer(dev, CHECK_BYTES, vk::BufferUsageFlags::TRANSFER_DST)?;
    // Filled in place: a failed step drops the read-back, which destroys what was made.
    let mut rb = Readback {
        dev: dev.clone(),
        pool: vk::CommandPool::null(),
        cmd: vk::CommandBuffer::null(),
        fence: vk::Fence::null(),
        buffer,
        memory,
        ptr: ptr.cast_const(),
    };
    // SAFETY: the builders are locals; the objects are the read-back's, destroyed in its Drop.
    unsafe {
        rb.pool = dev.device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(dev.qf)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )?;
        rb.cmd = dev.device.allocate_command_buffers(
            &vk::CommandBufferAllocateInfo::default()
                .command_pool(rb.pool)
                .level(vk::CommandBufferLevel::PRIMARY)
                .command_buffer_count(1),
        )?[0];
        rb.fence = dev.device.create_fence(&vk::FenceCreateInfo::default(), None)?;
    }
    Ok(rb)
}

/// One 16-byte atom of a check: its offset in the surface, its first byte's column and row in
/// its plane, and where the same bytes sit in the pitch-linear copy's luma or `CbCr` plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Atom {
    surface: u64,
    x: u32,
    y: u32,
    luma: bool,
    linear: usize,
}

/// A [`CHECK_GRID`]-square grid of atoms over each plane, its rows and columns spread from edge
/// to edge, so every bit of the block-linear address takes both values.
fn atoms(s: &TiledSurface, y_stride: usize, uv_stride: usize) -> Vec<Atom> {
    let mut out = Vec::with_capacity(2 * (CHECK_GRID * CHECK_GRID) as usize);
    let planes = [
        (true, s.width, s.height, 0, y_stride),
        (
            false,
            s.width.next_multiple_of(2),
            s.height.div_ceil(2),
            s.chroma_offset,
            uv_stride,
        ),
    ];
    for (luma, row_bytes, rows, base, stride) in planes {
        for i in 0..CHECK_GRID {
            let y = i * (rows - 1) / (CHECK_GRID - 1);
            for j in 0..CHECK_GRID {
                let x = (j * (row_bytes - 16) / (CHECK_GRID - 1)) & !15;
                out.push(Atom {
                    surface: u64::from(base + block_linear(x, y, s.pitch)),
                    x,
                    y,
                    luma,
                    linear: y as usize * stride + x as usize,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout's own rules, apart from the formula: a block is 64 bytes by 16 rows, 1 KiB,
    /// its first GOB the top 8 rows; inside a GOB a 16-byte row segment is contiguous, two rows
    /// interleave per 16 bytes, and 32-byte halves follow the row pairs.
    #[test]
    fn block_linear_follows_the_16bx2_gob() {
        let pitch = 256;
        assert_eq!(block_linear(0, 0, pitch), 0);
        assert_eq!(block_linear(15, 0, pitch), 15);
        assert_eq!(block_linear(0, 1, pitch), 16);
        assert_eq!(block_linear(16, 0, pitch), 32);
        assert_eq!(block_linear(0, 2, pitch), 64);
        assert_eq!(block_linear(32, 0, pitch), 256);
        assert_eq!(block_linear(0, 8, pitch), 512);
        assert_eq!(block_linear(64, 0, pitch), 1024);
        assert_eq!(block_linear(0, 16, pitch), 16 * pitch);
        assert_eq!(block_linear(255, 15, pitch), 4 * 1024 - 1);
    }

    #[test]
    fn block_linear_is_a_permutation_of_each_block_row() {
        let (pitch, rows) = (192, 32);
        let mut seen = vec![false; (pitch * rows) as usize];
        for y in 0..rows {
            for x in 0..pitch {
                let a = block_linear(x, y, pitch) as usize;
                assert!(!seen[a], "{x},{y} lands on a taken byte");
                seen[a] = true;
            }
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn check_atoms_stay_inside_both_layouts() {
        let s = TiledSurface {
            base: std::ptr::null(),
            size: 0,
            pitch: 1920,
            chroma_offset: 1920 * 1088,
            width: 1920,
            height: 1080,
            pool: 0,
        };
        let atoms = atoms(&s, 2048, 2048);
        assert_eq!(atoms.len(), 2 * 16 * 16);
        for a in &atoms {
            assert_eq!(a.surface % 16, 0, "an atom starts a 16-byte segment");
            if a.luma {
                assert!(a.surface + 16 <= u64::from(s.chroma_offset));
                assert!(a.linear + 16 <= 2048 * 1079 + 1920);
            } else {
                assert!(a.surface + 16 <= u64::from(s.chroma_offset) + 1920 * 544);
                assert!(a.linear + 16 <= 2048 * 539 + 1920);
            }
        }
        let rows: std::collections::BTreeSet<u64> = atoms.iter().map(|a| a.linear as u64 / 2048).collect();
        assert!(rows.contains(&0) && rows.contains(&1079), "edge rows are sampled");
    }

    /// nvtegra's surfaces at 720p and 1080p, their planes 32-row aligned, under the console's
    /// 64 KiB image alignment: the tail ends with the surface and holds every chroma row.
    #[test]
    fn the_tail_ends_with_the_surface() {
        let surface = |pitch: u32, rows: u32, height: u32| TiledSurface {
            base: std::ptr::null(),
            size: (pitch * rows * 3 / 2) as usize,
            pitch,
            chroma_offset: pitch * rows,
            width: pitch,
            height,
            pool: 0,
        };
        let hd = tail(&surface(1280, 736, 720), 65536).expect("720p");
        assert_eq!((hd.start, hd.len, hd.rows, hd.chroma_row), (757_760, 655_360, 512, 144));
        let full = tail(&surface(1920, 1088, 1080), 65536).expect("1080p");
        assert_eq!(
            (full.start, full.len, full.rows, full.chroma_row),
            (1_167_360, 1_966_080, 1024, 480)
        );
        // A driver that binds anywhere starts the image at the plane.
        assert_eq!(tail(&surface(1280, 736, 720), 1).expect("free").chroma_row, 0);
        // No 64 KiB step from this surface's end lands on a block row of it.
        assert_eq!(tail(&surface(64, 32, 32), 65536), None);
    }
}
