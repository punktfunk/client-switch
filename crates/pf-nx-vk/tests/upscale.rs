//! The upscaler on lavapipe, against the same picture through the sampler: a flat picture comes
//! out the same, bars included, and an edge differs only at the edge.
#![cfg(target_os = "linux")]

use std::sync::atomic::AtomicI64;
use std::sync::Arc;

use pf_console_app::platform::{Display, Fit, StreamSpec, VideoE2e};
use pf_nx_vk::{GpuDevice, Nv12Upload, Presenter, Target, Upscale, VideoSlot};
use punktfunk_core::quic;

const W: u32 = 160;
const H: u32 = 90;
/// Twice the picture, with a 20-row bar above and below it.
const OUT: (u32, u32) = (W * 2, H * 2 + 40);

fn spec() -> StreamSpec {
    StreamSpec {
        codec: quic::Codec::H265,
        width: W,
        height: H,
        refresh_hz: 60,
        color: quic::ColorInfo {
            primaries: 1,
            transfer: 1,
            matrix: 1,
            full_range: 0,
        },
        bit_depth: 8,
        chroma444: false,
        shard_payload: 1200,
        smoothing: 0,
        hud: Arc::new(punktfunk_core::hud::Stats::new(Arc::new(AtomicI64::new(0)))),
        video_e2e: VideoE2e::default(),
    }
}

/// A flat picture and one of luma `edge.0` left of its middle column and `edge.1` from it
/// on, drawn onto an output of `out` with `upscale`. `None` (said) on a box without Vulkan.
fn draw(upscale: Option<Upscale>, out: (u32, u32), edge: (u8, u8)) -> Option<[Vec<u8>; 2]> {
    // SAFETY: loads the system's Vulkan loader; nothing else in the test holds it.
    let entry = unsafe { ash::Entry::load() }
        .inspect_err(|e| eprintln!("no Vulkan loader: skipped ({e})"))
        .ok()?;
    let target = Target::Offscreen {
        width: out.0,
        height: out.1,
    };
    let dev = GpuDevice::new(entry, target)
        .inspect_err(|e| eprintln!("no Vulkan device: skipped ({e:#})"))
        .ok()?;
    let dev = Arc::new(dev);
    let slot = Arc::new(VideoSlot::default());
    let mut presenter = Presenter::new(dev.clone(), slot.clone()).expect("presenter");
    presenter.set_stream(true, Fit::Contain);
    presenter.set_upscale(upscale);
    let mut upload = Nv12Upload::new(dev, slot, &spec()).expect("upload");
    let pictures: [&dyn Fn(u32) -> u8; 2] = [&|_| 126, &|x| if x < W / 2 { edge.0 } else { edge.1 }];
    let drawn = pictures.map(|luma| {
        let planes = upload.stage().expect("stage");
        for row in planes.y.chunks_mut(planes.y_stride).take(H as usize) {
            for (x, y) in row.iter_mut().take(W as usize).enumerate() {
                *y = luma(x as u32);
            }
        }
        planes.uv.fill(128);
        assert!(upload.commit(W, H, 0, None).expect("commit"));
        presenter.frame(&mut |_| {}).expect("frame");
        presenter.read_back().expect("read back").expect("an image").pixels
    });
    presenter.set_stream(false, Fit::Contain);
    drop(presenter);
    drop(upload);
    Some(drawn)
}

/// The largest difference between two renders `width` wide, over the output columns `keep`
/// picks.
fn max_diff(a: &[u8], b: &[u8], width: u32, keep: impl Fn(u32) -> bool) -> u8 {
    assert_eq!(a.len(), b.len());
    let columns = (0..a.len()).filter(|i| keep((*i as u32 / 4) % width));
    columns.map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0)
}

#[test]
fn the_upscaler_keeps_a_flat_picture_and_redraws_only_an_edge() {
    let hard = (16, 235);
    let Some([flat, edge]) = draw(None, OUT, hard) else {
        return;
    };
    // The picture's middle column lands on output column `W`.
    let near = |x: u32| x.abs_diff(W) <= 6;
    for sharpen in [false, true] {
        let [up_flat, up_edge] = draw(Some(Upscale { sharpen }), OUT, hard).expect("the device a moment ago");
        let differ = max_diff(&flat, &up_flat, OUT.0, |_| true);
        assert!(differ <= 2, "sharpen {sharpen}: a flat picture differs by {differ}");
        let away = max_diff(&edge, &up_edge, OUT.0, |x| !near(x));
        assert!(away <= 2, "sharpen {sharpen}: differs by {away} away from the edge");
        let at = max_diff(&edge, &up_edge, OUT.0, near);
        eprintln!("sharpen {sharpen}: differs by {at} at the edge");
        assert!(at > 8, "sharpen {sharpen}: the edge is the sampler's, differs by {at}");
    }
}

/// A picture the size of the output goes through the sharpen pass alone. The edge is between
/// two greys: the pass leaves one between black and white as it is.
#[test]
fn a_picture_the_size_of_the_output_is_sharpened_and_not_upscaled() {
    let (out, greys) = ((W, H), (90, 160));
    let Some([flat, edge]) = draw(None, out, greys) else {
        return;
    };
    let near = |x: u32| x.abs_diff(W / 2) <= 2;
    let draw = |sharpen| draw(Some(Upscale { sharpen }), out, greys).expect("the device a moment ago");
    let [up_flat, up_edge] = draw(true);
    let differ = max_diff(&flat, &up_flat, W, |_| true);
    assert!(differ <= 2, "a flat picture differs by {differ}");
    let away = max_diff(&edge, &up_edge, W, |x| !near(x));
    assert!(away <= 2, "differs by {away} away from the edge");
    let at = max_diff(&edge, &up_edge, W, near);
    eprintln!("sharpened at its own size: differs by {at} at the edge");
    assert!(at > 4, "the edge is the sampler's, differs by {at}");
    let [_, plain] = draw(false);
    assert_eq!(
        max_diff(&edge, &plain, W, |_| true),
        0,
        "no sharpen pass: the sampler's"
    );
}
