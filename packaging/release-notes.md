punktfunk for the Nintendo Switch: stream games from your PC to a Switch 1 running Atmosphère.

Works with Punktfunk 0.49.0 and newer hosts. Built on Punktfunk 1.0.0.

## Before you update

- **The host needs 0.49.0 or newer.** A host older than that no longer answers this app. Update
  the host first.
- **You may have to pair again.** If this console last streamed with version 1.3.1 or older, or
  while the host was older than 0.49.0, pair it once more with the host's PIN.
- **Request access needs a 1.0.0 host.** With a 0.49 host, pair with the PIN.

## What's new in 1.6.0

- **A new controller interface.** **Home** shows your games in rows: what you played last, what
  you haven't played yet, what was added recently. **Games** has a search and filters, and every
  game and every host has a page of its own.
- **A menu over the stream.** The middle of the quick actions opens every action, sorted into
  tabs, with resolution, bitrate and latency at the top.
- **Louder in handheld.** A stream plays at twice its level on the console's speakers and on
  headphones. Docked it stays as the host sends it.
- **Sharpening.** An advanced setting under **Display** that sharpens the picture. Docked, a
  stream smaller than the TV's picture is also upscaled first. It starts off, and uses more power
  when on.
- **Render scale.** Above 1× the host draws a larger picture and scales it down before it sends
  it, which is sharper on the 720p screen and costs the host's graphics card, not your Wi-Fi.
- **Battery in the statistics.** A full-screen stream covers the console's own battery icon. The
  detailed statistics now show the charge, charts of the last minute and how busy the host is.
- **Menus you can feel and hear.** A Joy-Con or Pro Controller answers each action with its own
  vibration. **Menu sounds** adds **Click** and seven sets from **Tape** to **Signal**.
  **Controller rumble** turns vibration off, in a stream and in the menus.
- **How to leave a stream.** The first seconds of a stream name the buttons for the quick actions
  and for leaving. **Exit hint** turns that off.
- **Take over a profile in use.** Pick a profile that another device is streaming, and the app
  asks whether to play here instead. The game keeps running and moves to the Switch. Needs a
  1.0.0 host.

This build passed its automated tests. We have not run it on a console ourselves. If something
is wrong, [1.5.0](https://github.com/punktfunk/client-switch/releases/tag/v1.5.0) is still there;
please [open an issue](https://github.com/punktfunk/client-switch/issues).

Earlier versions: [1.5.0](https://github.com/punktfunk/client-switch/releases/tag/v1.5.0),
[1.4.0](https://github.com/punktfunk/client-switch/releases/tag/v1.4.0),
[1.3.1](https://github.com/punktfunk/client-switch/releases/tag/v1.3.1),
[1.3.0](https://github.com/punktfunk/client-switch/releases/tag/v1.3.0),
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
