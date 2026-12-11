# Improvements

What is left after v1.0.0, sorted by who can do it:

1. [**Needs a change in the punktfunk monorepo**](#1-needs-a-change-in-the-punktfunk-monorepo):
   a maintainer of the main repository has to write it. This client cannot do it alone.
2. [**Client only, not done yet**](#2-client-only-not-done-yet): this repository can do it, but
   each item needs a console test first, or the maintainer's yes because it changes what a
   player sees.
3. [**Already done in this client**](#3-already-done-in-this-client): kept here so the monorepo
   side knows what exists.

Facts about the console cite `docs/NOTES.md` by date.

## How this client uses the monorepo

The monorepo is `unom/punktfunk` (<https://git.unom.io/unom/punktfunk>). This client takes four
of its crates, `punktfunk-core`, `pf-client-core`, `pf-console-ui` and `pf-client-video`, at **one
git rev**, set in `Cargo.toml` and `scripts/pins.env` (`PUNKTFUNK_REV`).

The usual round trip for section 1:

1. A monorepo PR lands the change. The monorepo's `docs/writing.md` has the rules for commits,
   comments and error text; read the monorepo from `origin/main`, never from a local checkout.
2. This client bumps the rev (`docs/pins.md`, row "punktfunk": one bump moves all four crates)
   and deletes the workaround named in each item below.
3. A console round checks it, and the release notes say so.

## 1. Needs a change in the punktfunk monorepo

- **A Switch platform in the shared shell.** The shell has no Switch, so this client presents
  itself as the PS5. The Stream controls page then tells players to press DualSense buttons, and
  this client patches A and B (confirm and back) on its own. The shell should know the Switch,
  its two chords (Minus + A, and L + R + Plus + Minus) and A as confirm.
- **The Nintendo controller types in the shared lists.** Settings cannot save "Joy-Con pair" or
  "Switch Pro", and the dial shows their internal ids. The shared lists and labels should include
  them. Open: can every host build a Switch Pro?
- **A dead connection leaves a thread spinning.** Unplugging the dock mid-stream leaves the old
  receive thread running until the app exits, wasting CPU (`punktfunk-core` transport). A fatal
  socket error should end it.
- **A download page row,** once the repository is public.

## 2. Client only, not done yet

None of these need the monorepo. Each needs a console test or the maintainer's yes first.

### Performance mode: raise the CPU clock

**Decided 2026-11-26: not built.** The title sets no clock (PR 15, closed). A console that wants
its clocks raised has sys-clk or Horizon OC, with a profile for this title. The title warns in
the log when the CPU runs below stock. What follows is the measurement behind the question.

**Why.** At stock clocks the CPU, not the GPU, is the limit. A handheld sweep with sys-clk
(NOTES, 2026-11-02): CPU 1785 MHz took the round trip from 19 ms to 7 ms and end to end from
about 49 ms to 43 ms, and the menu's long frames went away. GPU and memory alone changed little.
The reason is in the next item: the busy core is the system's, not the app's.
A 27-minute session at CPU 1785 MHz reached 30 ms end to end.

**The idea.** An opt-in setting, off by default: a small CPU raise in the menu, and CPU 1785 MHz
(maybe memory 1600) while streaming. Only after it can Automatic's 20 Mb/s ceiling go up to about
25 Mb/s.

**Test first** (AGENTS.md: no workaround without a probe line):

- whether `clkrstSetClockRate` works from an NRO under hbloader;
- whether sys-clk overrides it;
- whether the clocks come back on exit, on sleep (`FocusState::Background`) and on a dock change.

**Constraints.** Do not use `appletSetCpuBoostMode`: it drops the GPU to 76.8 MHz, which would
hurt composition and the UI. Stay within the official top clocks (CPU 1785, memory 1600). Restore
before `Lifecycle::exit`. The cost is battery and heat. **Needs the maintainer's yes**, because it
adds a player-facing setting (`docs/settings.md`).

### Take the picture late in the refresh

Built, with vblank pacing under it, and waiting for its console round: see [Present
path](#present-path-what-changed-and-how-to-test).

**Why.** `Presenter::frame` takes the picture right after `acquire` returns, which the code expects
just after a vblank. A picture decoded moments later misses that take and waits a whole refresh,
even with about 15 ms left before the next vblank. Composing takes about 2 ms, so most of that
wait buys nothing.

**The idea.** While streaming, sleep a few milliseconds after `acquire`, then take the picture. The
same vblank then carries a newer picture, so a picture should reach the panel about that many
milliseconds sooner on average, with no extra dropped pictures. The saving does not depend on how
many images wait in the swapchain. An estimate of 5 to 10 ms, not measured. The idea came from
reading moonlight-vplus's `precise-sync` pacing, which aims each picture at the next vsync using
the display's deadline.

**The test.** A marker file in `/switch/punktfunk/` holding the milliseconds, read at start, with
rounds at none, 4, 8 and 11 ms, handheld, the same game, stock clocks and Smooth 1. `latch` must
become the time `acquire` returned plus a refresh, or the sleep will count as lateness. Then
`slot[10s]`'s late mean shows the gain in the log. It runs about 35 ms today, and a full refresh of
that is the `latch` estimate, not time in the queue.

**Risks.** The console's real deadline is unknown. Past it a picture slips a refresh, a loss the log
may not show, so go up in steps and let the tester's feel count too. That `acquire` returns just
after a vblank is the code's assumption, not a measurement. Filming the screen is ruled out: too
much work for the tester. If the log shows no gain, drop the idea. Needs no monorepo change and no
maintainer's yes for the test.

**Also open.** The stats' display stage and end to end stop when `queue_present` returns, not at
the panel. With three FIFO images, a picture may wait behind one already queued, a hidden refresh
`presenter.rs` does not count. Reasoned from the code, not measured.

### Fewer socket calls per packet: tested, not worth it

**Why it was tried.** At stock clocks the system's core 3 runs at 73 to 90 percent during a stream,
while the app's threads on cores 0 to 2 sit nearly idle (thread probe, 2026-11-03; PR 11, closed).
Every socket call is an IPC served there. Placing or pinning threads cannot help, and the
forwarder option "4 CPU cores" would only add load to core 3 and stays off.

**The test.** Five rounds on 2026-11-04, handheld, CPU 1020 MHz during the stream, Smooth 1, bitrate
Automatic. A build counted every socket call, with two cuts behind marker files: a lighter tokio
wake, and a 1 ms wait before each batch read. Medians over windows at 55 or more pictures a second:

| Round | Calls a second | Datagrams a read | Round trip | End to end |
| --- | --- | --- | --- | --- |
| No cut, first game | 1485 | 12.6 | 10.9 ms | 35.4 ms |
| Lighter wake | 1248 | 12.7 | 11.8 ms | 37.8 ms |
| Read wait | 1404 | 15.6 | 14.7 ms | 34.3 ms |
| Both | 1164 | 15.5 | 14.6 ms | 44.1 ms |
| No cut, second game | 1452 | 13.7 | 13.2 ms | 35.8 ms |

**The result.** The best cut removed 20 percent of the calls, against a target of 50, and the round
trip did not fall. A read costs about 330 microseconds per datagram at every batch size, so the
reader spends about 60 percent of its time in `recvmmsg` whatever the call count. The cost follows
datagrams, about 1870 a second, not calls. That points to a ceiling near 3000 a second, measured as
wall time rather than CPU time. Neither cut shipped. Each setting ran once and no Status Monitor
photo came back, so core 3's load in these rounds is unknown. The code is on the branch
`fewer-socket-calls` (PR 12, closed).

### Pictures in place: the console run

**What.** NVDEC's surfaces go to the presenter as they lie: imported once each through
`VK_EXT_external_memory_host` and detiled (16Bx2 block-linear) by the tiled CSC pass, with no
VIC transfer, no copy and no staging upload (`pf-nx-vk/src/in_place.rs`). Each decoder starts on
the VIC; its first detailed picture is read back through the GPU and compared with the VIC's
copy, and only a match moves the lane in place. A mismatch or a failed import keeps the VIC.

**Test first.** A docked 1080p session: the log's `in place: picture … read back as the VIC
wrote it` line, then `nvdec[10s]` with `route in place`, transfer and copy at 0, and the picture
right. A file `vic-copia` in `/switch/punktfunk/` keeps the VIC route for the A/B.

### The planes as textures: the console run

**What.** The tiled pass works each texel's address out in the shader and filters by hand: 4.7
to 5.2 ms a 720p picture at 307 MHz, most of a frame's GPU time (NOTES, 2026-12-09). The GPU's
sampler reads NVDEC's layout itself once an image has NVDEC's block. NVK gives a 2D image blocks
of 16 GOBs, and `VK_MESA_image_alignment_control` caps them at the two GOBs NVDEC writes. Each
surface gets two such images over its memory, Y and `CbCr`, and the sampled pass
(`shaders/nv12_sampled.frag`) reads each once a pixel through the linear sampler.

The driver binds an image only in 64 KiB steps and not past its memory, and a surface is not a
multiple of that. The Y image lies at the surface's start. The `CbCr` image ends with the
surface and starts where that leaves it, some block rows above the plane (`in_place::tail`),
over an import of its own.

lavapipe lays an image out in rows, so only the console shows whether the driver's blocks are
NVDEC's. The lane's first check therefore reads the surface through the images too, and
pictures go out sampled only on a match. Otherwise the planes stay texel buffers.

**Test first.** Handheld at 720p, stock clocks. The log has either `in place: the surface's
images read back as the VIC wrote it … the sampler reads the planes`, or a `the planes stay
texel buffers` line with the reason. On the first: `compose on the gpu` in `stats:` against the
5.2 ms of the earlier logs, `GPU room` and `picture taken` in `present[10s]` later by the
difference, and the picture right, handheld and docked at 1080p.

**The first run** (NOTES, 2026-12-09; a Mariko OLED handheld at 720p, GPU 307.2 MHz). The images
read back as the VIC wrote them in each of three streams, 0 of 512 atoms off. Composition took
1.10 ms where the texel buffers took 4.73, and the take moved from about 9 ms after the vblank
to 12.6 at the starting margin. Docked at 1080p is not run yet.

### NVDEC's top clock in handheld

nvtegra rescales NVDEC every 20 pictures so that one takes about a frame interval
(`av_nvtegra_dfs_update`, floor 180 MHz up to 1080p). Docked, this client holds the top clock;
handheld keeps the scaling, at about 4 ms a 720p picture (NOTES, 2026-10-31). The maintainer
keeps it off by default in handheld (2026-11-05); an opt-in could go with Performance mode.

### The smoothness buffer's Automatic on the Switch

The shared setting resolves Automatic to two frames on every client
(`pf-client-core::trust::PresentPriority::resolve`). This client counts core's adaptive cushion as
the first frame and adds a stream period for each further one (`session/timeline.rs`). On the
console, one frame presented 59 to 60 pictures a second at 15 to 23 ms decode to present; two
frames presented the same at 31 to 40 ms (NOTES, 2026-10-31).

**Built** as an override here (`NxSettings::nx_present_priority`), waiting for its console round:
see [Latency and load round](#latency-and-load-round-what-changed-and-how-to-test). A buffer the
player picks stands. **Open:** two networks so far; a busier one may want the second frame back.

### Other later work

- **PyroWave on NVK.** The lane is lifted but off. A 256-core Maxwell GPU at 307 to 460 MHz has
  to be measured against the wavelet decode before it is advertised (plan D14).
- **USB keyboard and mouse on the dock** (`hidKeyboard*` and `hidMouse*` into the keymap
  contract).
- **The console's `hwopus` service** as an audio lane.
- **Longer tests:** a second pad, ten minutes docked at 1080p, an hour of play.
- **Applet mode.** A launch from the Album crashes before the first menu. Not investigated; the
  manual says to hold R over a game.
- **Audio** plays 20 to 55 ms behind the picture, steady.
- **The Homebrew App Store listing** and the **Switch 2** (plan §9).

### Socket path: three cuts to test

Each cut removes work from the bsd service on core 3. None has run on the console yet.

- **A wake with no socket call.** While tokio's driver has nothing but its waker registered, as
  during a stream, it sleeps on a condvar. A wake then costs no `send`, `recv` or `poll`, which
  came to about 330, 560 and 320 calls a second of a stream's 1650 (`toolchain/patches/mio`).
  With a socket registered, the loopback datagram still wakes it. **Test:** the count during a
  stream, then the menu, a reconnect and a wake from sleep.
- **Smaller read slots.** Each `recvmmsg` slot offers 2048 bytes rather than the whole 9217-byte
  buffer, and a 28-byte address rather than 128. libnx stages about 66 KB a call rather than
  300 KB. The first datagram that fills a slot is dropped and turns full slots back on for that
  socket. A file `recv-cheio` in `/switch/punktfunk/` keeps full slots, for the A/B. **Test:** a
  read's cost per datagram, against 330 microseconds on 2026-11-04.
- **No spin on a dead socket.** A hard read error waits 10 ms, as core's reader would otherwise
  poll and read again at once. **Test:** a wake from sleep mid-stream.

### Present path: what changed and how to test

None of this has run on the console yet.

- **Pacing on the vblank.** NVK's vi swapchain has three images and its acquire returns as soon
  as the panel frees any, so a loop paced by the acquire keeps two presented frames queued: a
  picture taken after vblank N reaches the panel at N + 2, a refresh no stat counts. That is
  reasoned from Mesa's `wsi_common_switch.c`, not measured. The presenter now takes the display's
  vsync event (`viGetDisplayVsyncEvent`, on the default display `pf-nx-sys` opens), clears it
  after each present and acquires only after the next vblank, so at most one frame waits. A
  present that still finds one queued (libnx's `consumer_running_behind`) makes the next frame
  wait two vblanks; if one is still queued after that, the drains stop and the log says so. A
  wait gives up after three refreshes and that frame paces on the acquire; eight in a row pace
  every frame on the acquire. The menu paces on the acquire, two frames queued as in v1.0.0:
  with one queued, a frame a tab change draws past the refresh repeated one. The dev box's offscreen target is
  unchanged.
- **The late take.** While streaming, the presenter sleeps after the vblank until the GPU's
  slowest of its last 32 frames plus a margin remain, then takes the picture. The margin is
  3 ms, or what the stream finds: see [Latency and load
  round](#latency-and-load-round-what-changed-and-how-to-test). `latch` is the vblank after the one waited for, so `slot[10s]` counts the sleep
  as time saved, not as lateness. No sleep until 32 GPU readings exist after a stream starts,
  the swapchain changes, or the frames compose something else: another kind or size of
  picture, the UI layer on or off.
- **Luma read once at one to one.** A picture the size of the output reads one luma texel a
  pixel in the tiled pass, five fetches instead of eight; chroma keeps its filter. Both paths
  work out the block-linear offset as a row part plus a column part, two of each per 2x2
  footprint. Where both map one to one, the lavapipe test `one_to_one_reads_what_the_filter_reads`
  holds the two paths within 1 of 255; on lavapipe 7 of 96000 bytes differ, from the filter's
  float rounding of the interpolated coordinate.

**The probe line**, every 10 s: `present[10s]: N frames on the vblank, taken late; vblank wait
…; acquire …, N under 1 ms; present …; N found a frame queued, N drained; picture taken … after
the vblank; quick acquires after a stall 0:… 4+:…`.

- `found a frame queued` reads the queue depth directly: nearly every frame if two wait, about
  none if one does.
- `quick acquires after a stall` counts only when paced by the acquire. After a gap of over two
  refreshes the queue is empty, so the acquires that return in under 1 ms before one blocks are
  the free images: two or three if the panel holds one image, one or two if it holds two.
- Paced on the vblank, `acquire` stays under 1 ms; a p50 near a refresh means the queue filled
  anyway. `picture taken` says how far into the refresh the take lands.

**Markers** in `/switch/punktfunk/`: `fila-antiga` paces by the acquire, as v1.0.0 did;
`sem-espera` paces on the vblank without the late sleep; `espera-fixa` keeps the late take's
margin at 3 ms and the take at most 10 ms into the refresh. The first `presenter: paced …` line
in the log names the mode, and when vi gave no vsync event says so with vi's result.

**The test.** Handheld at stock clocks, the same game, Smooth 1: one round each with
`fila-antiga`, with `sem-espera` and with no marker, then the three again docked at 1080p.
Compare `found a frame queued`, the missed vblanks and decode to present in `stats:`,
`slot[10s]`'s late mean, end to end, `compose on the gpu` and the tester's feel. Then a sleep
and a dock change mid-stream with no marker: the picture must come back, with no `paced by the
acquire from here` line.

**Unknown until then:** whether vi hands out the vsync event to a second display handle;
whether docked it follows the TV; whether 3 ms covers the CPU and the present's IPC; and when
the compositor takes its frame for the next vblank. If it takes it soon after the event, a late
present waits a refresh more and the late take loses one. No stat shows that, as decode to
present and end to end stop at the present: only the tester's feel tells `sem-espera` from no
marker there.

### Latency and load round: what changed and how to test

It ran on the console on 2026-11-29 (PR 38; NOTES has what the round showed). Two facts shape
it. A picture that lands after the take waits a whole refresh, so the take should sit as late as
the console allows. And the load is the system's socket service on core 3, at about 330
microseconds a datagram, so what counts is how many datagrams cross it.

- **The late take finds its margin.** The take sits where the GPU's slowest recent frame plus a
  margin remain before the vblank. The margin was 3 ms, with the take at most 10 ms into the
  refresh. The round ran about 58,000 frames with 3.0 to 3.3 ms left, at 307 and 460 MHz, and
  none was found queued (NOTES, 2026-11-29), so 3 ms is where the margin starts. It shrinks
  0.25 ms after 600 presents in a row with no frame found queued, down to 1 ms. A frame found
  queued after such a take is a miss: the margin widens past the one that missed, never over
  3 ms, and does not shrink to it again in the stream. It starts over with the stream and the
  swapchain. A queued frame after a stalled present, a drained wait or stopped drains is no
  miss. **Where it helps:** at every clock, by up to 2 ms: each step puts the take 0.25 ms
  later. **What it costs:** unless the 1 ms floor holds, the search ends in a miss, which
  shows one picture a refresh late and holds the next frame for two vblanks. What the console
  finds decides the margin a release carries. A GPU clock changed mid-stream brings misses
  the margin is charged for: set the clocks before the launch.
- **The take does not move for the arrivals.** The host's frame clock and the panel's drift
  apart, so the arrivals walk through the refresh. While their band sits on the take, some
  pictures show a refresh late and, until the slot showed them in order
  ([below](#pictures-in-order-what-changed-and-how-to-test)), others never. The round's build
  moved the take before the
  band then. Every frame latches at the vblank after its take, so the move showed no picture
  sooner and sent each one the take would have caught a refresh later: at 1785 MHz, 16.7 ms
  more to the glass for 4 pictures in 600 no longer replaced (NOTES, 2026-11-29). The take
  stays as late as the margin allows. `present[10s]` still reports the band, by PR 15's estimate
  (`pf-nx-vk/src/arrivals.rs`).
- **End to end runs to the vblank.** The figure and the display stage ended at the present
  call, so a take early in the refresh read as less delay than the glass showed. Both now end
  at the vblank the frame latches at, and `display` splits into `pace`, decoded to present, and
  `latch`, present to vblank. A figure from before the change is short by the refresh less the
  take: 6.7 ms at a 10 ms take, 16 ms at 0.7 ms.
- **Automatic smoothness is one frame.**
- **The uplink is counted.** `stats:` adds `uplink a second: pad N, motion N of M new samples,
  touch N, other N`: what the input thread hands core. Core's own sends are not in it; the
  `socket calls` line beside it shows the rest.
- **Motion goes out on a new sensor sample.** The router already held a moving pad to every
  other tick, so this saves datagrams only if the sensor runs between 125 and 250 Hz. `M new
  samples` shows its rate.
- **A ceiling for the bitrate A/B.** A file `teto-mbps` in `/switch/punktfunk/` holding a whole
  number from 5 to 40 sets Automatic's ceiling for that run. Without it the ceiling stays 20.
  Past 20 is for a CPU above stock: at 16 Mb/s the receive call was busy 73% of the time at
  1020 MHz, 380 microseconds a datagram, and 45% at 1785 MHz, 235 microseconds (NOTES,
  2026-11-29), which puts the same load near 32 Mb/s.
- **A GPU level for the A/B.** A file `nivel-gpu` holding `384` or `460` asks the system for
  that handheld configuration, with the CPU and the memory where the default has them (1020 and
  1331 MHz). Unasked, a title runs the GPU at 307 MHz. This is the request a retail game makes
  of the system, not a clock write, and the system may refuse it: the log says which. Without
  the file nothing is asked, and docked is untouched.
- **A warning when the CPU runs below stock:** `cpu clock below stock cpu_mhz=…`, at stream
  start and each time it drops mid-stream. The clock is only read.
- **Audio conceals a quiet wire.** The audio pump wakes every 5 ms and conceals on core's
  thresholds while no packet comes, so a Wi-Fi stall no longer drains the ring into underruns
  and leaves it deeper. `audio[10s]` adds `N concealed`.

**The test.** Handheld, the same game, 15 minutes each.

| Run | Read | Pass |
| --- | --- | --- |
| Lowest latency, no marker, clocks set before the launch, ten minutes | `present[10s]`: `margin … ms, N shorter, N missed, N queued after a stall, GPU room …`, `picture taken`, then `arrivals at … ms in a … ms band`; `unseen (replaced)` and end to end in `stats:` | the margin settles with a few misses at most and none after; end to end lower than with `espera-fixa` |
| The same with `espera-fixa` | the same lines, `margin fixed at 3.00 ms, take at most 10.00 ms` | the baseline |
| Smoothness, Automatic | `video presentation priority=Smooth { buffer: 1 }`; `decode to present` per window | 59 or 60 presented; decode to present 14 to 22 ms by the clocks |
| `teto-mbps` at 20, 15, 12, 10 | `automatic bitrate ceiling max_mbps=… from_marker=true`; round trip, end to end, skipped pictures, core 3 in Status Monitor, and the eye | the lowest rate whose picture is still good |
| `teto-mbps` at 25, 30, 35 with the CPU at 1785 MHz, set before the launch | the same lines, and `socket calls`: `… us a datagram, N% of the window in recvmmsg` | the highest rate whose round trip stays where it is at 20 |
| `nivel-gpu` at 384, then 460, no overclock tool | `handheld gpu level set gpu_mhz=… configuration=… before=…` or `… refused`; the GPU in `lifecycle:` and `stats:`; `compose on the gpu`, `GPU room`, `picture taken`, end to end; the battery's drain if at hand | the GPU reads the level asked; composition shorter and the take later than without the file |
| Any stream, the pad moving | `uplink a second: …` beside `socket calls` | M is the sensor's rate; N at or below M |
| Any stream on Wi-Fi | `audio[10s]`: underruns, `concealed`, target, depth, a/v | far fewer underruns than 38 to 47 a session; the target near 10 ms; a/v back to its value after a stall |

A round at stock clocks matters most: every number in issue 30 at 1785 MHz hides what fewer
datagrams buy.

### Pictures in order: what changed and how to test

Under Lowest latency the slot kept one picture, and a newer one replaced it. A picture that
landed just after the take was then replaced by the next, which landed before the following
take: one refresh showed the old picture again and one picture was never shown. In the three
rounds' twelve Lowest latency sessions that was 8% of all pictures, 2 to 8 in 600 while the
arrivals' band sat clear of the take and up to 190 in 600 while it crossed it (NOTES,
2026-12-09). The band walks through the refresh as the host's frame clock and the panel's
drift, so the stutter comes and goes with a period the two clocks set: about nine minutes on
the tester's host.

- **The slot shows pictures in order and lets one wait.** Two that land in one refresh are
  shown on two. A third replaces the oldest. A second picture left waiting 30 takes running is
  skipped, as under Smoothness, so a late picture costs a refresh of latency for half a second
  at most. No due time is read. **What it costs:** while the band crosses the take a picture
  that would have made its own vblank is shown a refresh later, about 4 ms more to the glass in
  the mean over such a session by a model of the logged arrivals. With the band clear nothing
  changes.
- **`slot[10s]` is logged under both intents**: `left behind 0:… 1:… 2+:…` counts the takes
  that left a picture waiting, and `caught up` the skips.
- **NVDEC's top clock is asked again after the picture is out.** nvtegra rescales NVDEC every
  20 pictures with a request that blocks until the clock is set. Docked, the title asks the top
  clock back with the same request, and did so before it handed the picture on. Docked decode
  ran 1.9 ms in the mean with 3.6 to 7 ms the longest of a window (round 3's log on PR 38), which
  bounds a request at a few ms. `nvdec[10s]` adds `the top clock asked again N times max … ms`.
- **A picture that fills the output is drawn without a clear before it** (`pass_cover`). A
  letterboxed picture and the menu keep the clear.
- **At one to one the chroma is read by the pixel's parity.** An even column sits on a chroma
  column, whose neighbour had weight zero and was fetched all the same: four fetches a pixel in
  the mean where there were five. The scaled path is unchanged.
- **The stream's 10 s summary reads the clocks once**, not twice.
- **A waiting picture is skipped only once no late arrival has needed it for a while.** The
  first run on an OLED console (NOTES, 2026-12-09) had the picture skipped every half second
  while most arrivals beat the take: each skip took away what the next late arrival would have
  been shown, so a refresh repeated, and half a second later the slot skipped again.
  - Smoothness lets it stand a minute (`STANDING_MAX`).
  - Lowest latency starts at half a second. A backlog back within half a second of a skip
    doubles the wait, up to that minute; one back later puts it at half a second again.
  - `slot[10s]` ends with `a waiting picture skipped after N takes`.
- **A picture of a stream slower than the panel waits a refresh for its place.** A 30 fps game
  leaves no picture waiting behind another, so a late one had nothing to fall back on and the
  next was shown a refresh after it (NOTES, 2026-12-09, the second OLED run). A lone picture
  that would go on glass a refresh sooner than its capture stamp has it now waits one take, and
  that wait ends by the same count as a waiting picture's: under Lowest latency one goes out a
  refresh early, nothing is skipped. A 60 fps stream never meets the rule. `slot[10s]` counts
  the waits as `N for a place`.
- **A vblank wait under a millisecond still meets its vblank.** With composition near 1 ms the
  margin shrinks until the loop is back about a millisecond before the vblank, and a wait that
  short read as a vblank already past: every second frame took its picture at the vblank
  (NOTES, 2026-12-09, PR 52's build). The wait counts from 0.2 ms.
- **A wait that begins just past its vblank is a miss of the margin.** The margin's judge read
  only the queue and the present, so a loop that came back late never widened it.
  `present[10s]` reads `N missed (N past the vblank, N past the wait)`.
- **`present[10s]` gives `arrivals at … ms in a … ms band` under both intents.** The OLED run
  was under Smoothness and had none.
- **`present[10s]` ends with `refresh measured … Hz`**, from the vblanks the loop met. Every log
  so far is from one Erista. A panel further off the host's frame clock crosses the take more
  often. The model loses the same share of pictures there, in bursts seconds apart where the
  Erista had minutes.

**The test.** Handheld, Lowest latency, no marker, stock clocks, fifteen minutes of one game.

| Read | Pass |
| --- | --- |
| `stats:` `N unseen (N replaced, …)` per window, beside `arrivals at … ms` and `picture taken` in `present[10s]` | a few unseen a window at most while the arrivals cross the take, where the earlier logs have 50 to 190 |
| `slot[10s]`: `caught up`, `left behind` | `caught up` 0 or 1 in most windows; `left behind 2+` 0 outside a stall |
| Smoothness, `slot[10s]`: `taken`, `caught up` | `taken` as many as the frames of `present[10s]` and `caught up` 0, whatever `left behind 1` reads |
| Lowest latency, `slot[10s]`: `skipped after N takes` | 30 while `caught up` stays low; a larger N where `left behind 1` is most of the window |
| A 30 fps game, `slot[10s]`: `for a place`; `stats:` end to end | `for a place` above 0 after a late picture, and p95 within a few ms of p50 in most windows, where the second OLED run had it a refresh or two above |
| `stats:` `missed vblanks`, beside `margin` and `vblank wait` in `present[10s]` | 0 or 1 a window at any margin, with the wait's p95 within a millisecond of its p50; PR 52's first run had 145 to 288 at 1.25 ms |
| end to end in `stats:` | within a few ms of an earlier session at the same clocks and rate |
| the eye, on a slow pan | no stretch of judder that comes and goes over minutes |
| `compose on the gpu` in `stats:` and `GPU room` in `present[10s]`, handheld at 720p | composition shorter than the 5.2 ms of the earlier logs at 307 MHz, the room wider by as much |
| Docked: `nvdec[10s]` `the top clock asked again N times max … ms` | about 30 asks a window; the longest says what each 20th picture waited before |
| The eye, handheld and docked with black bars (a 4:3 game) | the picture's colours as before; the bars black |
| `present[10s]` `refresh measured … Hz`, handheld and docked | the panel's own rate. Beside `arrivals at … ms` it says how fast the arrivals walk through the refresh: 0.06 Hz off the stream's 60 is one cycle every 17 s |

### Audio on a link that delivers in clumps: what changed and how to test

Not run on a console yet. The pin moved for it: core gained `DroughtConceal::arrived_late` and
`JitterPolicy::note_late_packets` (monorepo PR 2898).

**Why.** The wire holds audio back and then delivers it together: 25 ms of it at least once in
a window on the LAN, 46 to 56 ms over a VPN path, with none lost (NOTES, 2026-12-10). The ring
played at the policy's 10 ms floor, which is the depth core's concealment starts at. So each
hold was concealed, its packets came after all, and the surplus was shed again: 12 to 14 frames
concealed and 5 to 7 shed a window on the LAN, 19 to 39 and 7 to 10 over the VPN path, heard as
crackle. Concealment also kept the ring off the underruns and near-misses that grow its target,
so the target stayed at the floor and stepped back to it half a minute after every stall.

- **A quiet whose packets come after all grows the target.** The stage tells the sink, and the
  policy takes it as a near-miss: one 10 ms step in five seconds, held while such quiets keep
  coming, given back after half a minute without one. The late packets stay in the ring as the
  depth that covers the next hold. A quiet whose packets are lost changes nothing: depth does
  not play a packet that never comes.
- **The base target is the policy's floor**, 10 ms where it was 0 under the same floor, so the
  first step of growth already deepens the ring.
- `audio[10s]` adds `N quiets late`.

**What it costs.** Audio plays later by about what the link holds back. A model of the LAN's
holds settles at a 30 ms target and of the VPN path's at 60 ms, where both sat at the floor. A
link that holds nothing back stays at the floor.

**The test.** Fifteen minutes of one game on the LAN, then over the VPN path.

| Read | Pass |
| --- | --- |
| `audio[10s]` on the LAN: `concealed`, `sheds`, `quiets late`, the target | past the first minute `concealed` and `sheds` 0 in most windows, a few in the window of a shrink; the target 20 to 40 ms |
| The same over the VPN path | `concealed` in single figures in a window with no pause over 100 ms; the target 50 to 70 ms |
| `a/v` in `audio[10s]` and `stats:` | its earlier value plus what the target grew, steady |
| The ear, on steady music | no crackle on the LAN; over the VPN path only at a stall |

This replaces the audio row's pass mark in the latency round above: the target is no longer
expected near 10 ms on Wi-Fi.

### No log writes in a stream: what changed and how to test

Not run on a console yet.

**Why.** Docked on the wired port a stream lost frames about every two minutes: 5 to 16 of
them, with the picture frozen 180 to 530 ms, while FEC repaired nothing in between (NOTES,
2026-12-11). Each loss followed a line the log wrote to the SD card, and the long ones came
every 111 to 118 writes. At those the system delivers no datagram for 100 to 250 ms and
keeps about 26 of the ones that arrive. Wi-Fi delivers the rest late; the wired port drops
them. The log wrote each batch of lines as it came, about 50 writes a minute.

- **The file takes no write while a stream runs.** The lines wait in memory and go to the card
  when the stream ends, on the way out of the title, and from the panic hook. The menu writes
  each batch as before.
- **HOME's close writes the log out too.** It left through the console's exit without the run
  loop's flush, so the last lines of a launch could miss the card.
- **Past 4 MiB the waiting lines are written after all**, about three hours of a stream.
- A test run writes each batch as before: it copies the log into its bundle mid-stream.
- **A write of 20 ms or longer is reported**, `log file: wrote … bytes in … ms`: in the menu
  one batch at a time as before, after a stream everything the stream held.

**What it costs.** A stream that dies without a panic, in the decoder or the GPU driver or by
the system's hand, leaves a log that ends where the stream began. The connect lines are in
it; the stream's reports are not. A file can pass 960 KiB by what one stream held.

**The test.** Thirty minutes of one game, docked on the wired port. Then the same handheld.

| Read | Pass |
| --- | --- |
| `loss` and `receive gap` lines, docked | none on a two-minute beat; a loss in half an hour is the link's own |
| `wire ingress`: `frames_dropped`, `max_gap_ms` | 0 dropped in nearly every window; the gap under 100 ms |
| `audio[10s]`: `longest gap` | read it beside the 25 to 28 ms of the earlier logs: lower says the short writes held audio too |
| The log file after the stream ends | every `stats:` window of the stream is in it |
| `log file: wrote` lines | none says the card took every write fast; each one is a write that would have cost a stream its datagrams |
| The log file after the title is closed from the HOME menu mid-stream | the same |

### What a datagram costs: the instruments

**Known** (NOTES, 2026-11-29 to 2026-12-03). A received datagram costs the system 284
microseconds at 1020 MHz and about 165 at 1785 MHz. The socket service's read is 70 of it, the
same over loopback; the rest is the system's path from the network to the socket, whatever the
link: 266 microseconds wired through the dock against 294 on Wi-Fi. Over loopback it is a cost
for each datagram, not each byte: 62 microseconds for 64 bytes, 105 for 8,000. One call for 32
saves nothing. A megabyte through a stream socket costs 8 ms where datagrams cost 100.

The title is not the cost. Its threads use 17% of one core, and the graphics driver with every
other service takes 10% of the window.

The network stage is the datagrams a frame times the datagram's cost: 32 datagrams and 9 to 10
ms at 16 Mb/s. Fewer datagrams a frame is the one lever on it, and a faster CPU clock on the
cost.

The socket service serves one request at a time, so a send waits for the receive call in
flight: 1.1 to 2.8 ms a send, 0.71 of the call's time. A batch of 4 instead of 32 halved that
wait and cost more than it saved: 362 microseconds a datagram against 294, and a bring-up ramp
that proved 24 to 35 Mb/s against 53. The batch stays at 32.

**Not known:** whether the system's path costs one datagram's worth for a datagram the network
carries in several IP fragments, or one for each fragment. Over loopback no datagram is
fragmented.

**The instruments**, all log only:

- **`probe 7 socket-cost`**, in the probe NRO, no stream and no network: over loopback, a read
  and a poll of an empty socket, datagrams of 64, 1454 and 8000 bytes read one a call, 32 of
  1454 in one `recvmmsg`, and a megabyte over TCP in 64 KiB and in 1454-byte reads.
- **`system calls`**, every ten seconds in a stream: every request the title sent a system
  service, as calls a second and the share of the window its threads spent in them, split
  into the socket calls, the graphics driver service by device (GPU, NVDEC, VIC, the events
  both wait on, memory maps) and the rest. The shares pass 100% when threads wait at once.
- **`threads`**, beside it: the CPU time of the main thread and each hot thread, as shares of
  a core.

**How to read them.**

| Reading | Means |
| --- | --- |
| A loopback datagram near 390 microseconds | the socket service itself; the network is not the cost |
| The same at 64, 1454 and 8000 bytes | a cost for each datagram, not each byte: fewer, larger datagrams or a stream socket carry more |
| Rising with the size | a cost for each byte, which only fewer bytes lower |
| A loopback datagram far under 390 | the Wi-Fi path, or the wait for core 3; `system calls` says how much the GPU, NVDEC and the rest ask of that core |
| `empty` near the datagram's cost | the request itself is dear, whatever it carries |
| A thread near 100% in `threads` | the title's own code is a limit, apart from the system's |

**Still open: the slow way back after a hitch** (issue 30, item 4). Read from the code, not
built. A standing `2+` in `slot[10s]` means pictures held for a due time not yet reached. The due
times come from core's cadence loop, which after a jump in the host's stamps takes seconds to
settle, with its cushion at one period. Capping a due time at the arrival plus the buffer fixes
it in a simulation and drops more pictures on a very jittery link. **The log that decides:** a
file `launch.json` holding `{"telemetry_level":"debug"}`, Smoothness 1, play until a hitch, then
the `pacing[2.0s]` lines around it. `cushion=16.7ms` with `stamp_slack` over 17 ms through the
slow windows confirms the cause; a small `stamp_slack` while `2+` is high refutes it.

## 3. Already done in this client

- **A 20 Mb/s ceiling for Automatic bitrate.** Where only NVDEC decodes, this client sets the
  environment variable `PUNKTFUNK_ABR_MAX_MBPS` that `punktfunk-core::abr` reads
  (`core/model.rs`, `runtime/mod.rs`). On the tester's Wi-Fi each climb to 22 to 25 Mb/s at 720p60
  preceded a delay spike of 60 to 110 ms with no loss, and a pinned 20 Mb/s ran clean (NOTES,
  2026-10-31). Automatic still cuts below the ceiling on congestion.
- **A recvmmsg batch** of up to 32 datagrams per receive call, which moved the console's UDP
  ceiling from about 25 to 33 Mb/s to about 47 to 49 Mb/s.
- **The smoothing slot** skips a standing one-picture backlog.
