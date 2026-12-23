punktfunk for the Nintendo Switch: stream games from your PC to a Switch 1 running Atmosphère.

## What's new in 1.5.0

- **No log writes during a stream.** The app wrote its log to the SD card while it streamed. In
  docked play over the dock's LAN port, pictures were lost and the stream froze for up to half a
  second about every two minutes, right after those writes. The log is now written when the
  stream ends.
- **Less crackling.** When a network delivers sound late and in clumps, the app now keeps more of
  it in reserve instead of patching the gaps. On such a network sound plays a little later.
- **Shortcuts reach the game.** An F-key or Shift + Tab from Quick Actions, or from a controller
  shortcut, now stays down for 50 ms. A game that reads its keys once a frame never saw it before.
- **One pairing for every address.** Add a paired PC by a second address, such as its VPN one, and
  it joins the card you have, with no second PIN. The card's Edit page lists its addresses, and
  you can add or remove one there.
- **Back to your game.** A game this console left running leads the library in a Running row, and
  opening it resumes it. The Running badge now goes away when the game has closed.
- **A game's own settings apply.** Starting a game now uses the settings you gave that game.
- **No phantom controller.** Unplugging a controller right after a shortcut could leave the PC with
  a controller nobody holds.
- **Tidier menus.** Buttons and sliders are easier to hit by touch, long texts wrap inside the
  screen, and the keyboard's prompt is in your language.

Earlier versions: [1.4.0](https://github.com/punktfunk/client-switch/releases/tag/v1.4.0),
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
