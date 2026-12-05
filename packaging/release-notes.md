punktfunk for the Nintendo Switch: stream games from your PC to a Switch 1 running Atmosphère.

## What's new in 1.3.1

- **Smooth again with the statistics open.** In 1.3.0 the stream could skip about 15 refreshes
  every 10 seconds while the statistics or the dial stayed open, so motion looked less smooth
  than in 1.2.0. The app now finishes drawing them before it takes the picture, and a frame
  that reaches the screen late now counts against the timing. With the statistics open, a
  session on the console skipped none. Opening or closing them can still skip a few.

Earlier versions: [1.3.0](https://github.com/punktfunk/client-switch/releases/tag/v1.3.0),
[1.2.0](https://github.com/punktfunk/client-switch/releases/tag/v1.2.0),
[1.1.0](https://github.com/punktfunk/client-switch/releases/tag/v1.1.0),
[1.0.0](https://github.com/punktfunk/client-switch/releases/tag/v1.0.0).

## Install

Copy `punktfunk.nro` to `/switch/punktfunk/` on the SD card, then open it by **holding R
while launching any installed game** (or from Sphaira). Applet mode, for example launching
from the Album, does not work.

See the [manual](https://github.com/punktfunk/client-switch/blob/main/docs/tester.md) for
pairing, controls and reporting a problem.

## What works

- **720p at 60 fps handheld**, tested extensively, with good performance and low latency.
- **H.264 and HEVC**, decoded by the console's hardware decoder, and **PyroWave**
  (experimental), decoded on the GPU.
- **Joy-Cons and the Pro Controller**, with HD rumble, gyro and the touch screen.
- **Stereo audio.**
- **Handheld gyro** from the console's own sensor, or the Joy-Con's if you prefer.
- **Automatic bitrate**, capped at 20 Mb/s because the Switch's Wi-Fi is modest. You can set
  a fixed bitrate in the settings.
- **Two presentation modes.** *Smoothness* gives a very smooth stream at an acceptable
  latency. *Low latency* lowers the delay further, at the cost of some smoothness.

## Known limits

- Docked play has been tested less than handheld.
- At stock clocks it works, but raising the CPU clock makes the menu smoother and lowers the
  stream's latency.
- No launching from the Album (applet mode).
- No USB keyboard or mouse yet.

## Licence

The source is MIT OR Apache-2.0. `punktfunk.nro` is GPL-3.0-or-later because it links
FFmpeg's `nvtegra` NVDEC driver. Its corresponding source is this repository at this tag,
plus the FFmpeg recipe named in `THIRD-PARTY-NOTICES.txt`. `punktfunk.elf` is the unstripped
build, for resolving crash offsets.
