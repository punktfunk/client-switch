punktfunk for the Nintendo Switch: stream games from your PC to a Switch 1 running Atmosphère.

## What's new in 1.4.0

- **No more stutter that comes and goes.** A picture that arrived just after the app took one
  was replaced by the next before it was shown, so one refresh repeated and one picture was
  lost. For minutes at a time that was up to one picture in four. Pictures are now shown in
  order, each on its own refresh. In a session on an OLED console at most 1 picture in 600 went
  unshown.
- **30 fps games keep an even pace.** A game running at 30 fps now shows each picture for two
  refreshes. Before, a picture that arrived late stayed for three or four and the next for
  only one.
- **Smoothness keeps its spare picture.** Smoothness skipped a waiting picture every half
  second, and the next late arrival then repeated a refresh. It now keeps that picture for a
  minute. *Low latency* still skips after half a second, and waits twice as long each time
  the picture is back at once.
- **Frames taken closer to the screen.** The GPU now reads the decoder's picture directly.
  Drawing a 720p frame handheld takes about 1 ms where it took 4.7 ms, so the app takes the
  newest picture about 4 ms later, closer to the refresh that shows it.
- **A game's own Switch rumble.** When the PC shows the controller as a Switch Pro, the
  console's pads now play the rumble a game sends, at the game's own strength and pitch. This
  needs Punktfunk 0.49.0 on the PC.
- **One card per PC.** Pairing a PC at a second address, such as its Tailscale one, made a
  second card that could not be selected, and Edit, Forget and Wake on it changed the first.
  A PC now has one card, and the app finds it at whichever address answers. Cards an older
  version saved merge into one.
- **Ready for the PC's new pairing key.** Punktfunk 1.0.0 will stop accepting the key older
  versions of this app pair with. This version moves the console to the new key on its own,
  so your pairings carry over. A console still on an older version will have to pair again
  then.

Earlier versions: [1.3.1](https://github.com/punktfunk/client-switch/releases/tag/v1.3.1),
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
