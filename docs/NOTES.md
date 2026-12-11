# Console notes

Facts about the console and what is proven, each citing a bundle id. Nothing yet.

## Toolchain

What builds, and how; nothing here has run on a console.

- `scripts/docker.sh` runs a command in the image on a copy of the tree in the `pf-nx-src`
  volume (no bind mount); `target/` and cargo's registry live in volumes, `dist/` comes back out.
- `scripts/cargo-nx.sh check|build -p pf-nx-probe` cross-builds; `scripts/package-nro.sh
  pf-nx-probe` writes `dist/pf-nx-probe.nro`. Checks 1–2 build with `--no-default-features`.
- Check 3 (`quic`) needs punktfunk-core's Horizon arm for `if-addrs` (monorepo #2180, in the pin).
- aws-lc builds with its CC builder: no BIO sockets, CPU features from `-march`, getentropy for
  entropy and no CPU jitter entropy (`scripts/cargo-nx.sh`). rustls's provider is aws-lc-rs; ring is not linked.
- quinn-udp runs its fallback (no ECN) until the console shows `sendmsg`. Its receive takes up
  to 32 datagrams per bsd call through libnx's `recvmmsg`, and drops to one per call if the first
  batch is refused: unproven on the console.
- tokio's I/O driver wakes through a loopback UDP socket (the mio leg): unproven on the console.
- devkitPro's `switch-ffmpeg` in the image carries the `nvtegra` hwaccel (`libavutil/
  hwcontext_nvtegra.h`; the symbols are in `libavcodec.a`), so plan D6 needs no FFmpeg fork.
  The portlibs also hold `libopus.a`, `libEGL.a` and `libdrm_nouveau.a`.
- `pf-nx-sys` cross-clippies clean for the console without features; with `av` the C shim
  compiles against the image's libavcodec headers.
- The whole title type-checks and links for the console: `scripts/cargo-nx.sh build -p pf-nx`
  then `scripts/package-nro.sh pf-nx punktfunk` writes `dist/punktfunk.nro` (78 MB: the image's
  full libavcodec with its dav1d and swresample closure, Skia, NVK, line tables).
- `scripts/build-nvk.sh` builds NVK cold, both images included, in about four minutes on the Mac
  (arm64, `JOBS=12`); a rerun reuses the tree and the patched checkout. The bevy-horizon
  Containerfile names rustup's x86_64 directory; the script swaps in the host's.
- The probe links NVK with `--features vulkan`: a 15.8 MB NRO whose relocations are all
  `R_AARCH64_RELATIVE`. The only undefined symbols left are the dispatch tables' weak driver
  entry points, which resolve to null. NAK's and NIL's Linux std references (`fork`, `dlsym`,
  `posix_spawnp`) sit in sections the link discards.
- `nouveau_horizon_region_{alloc,free,stats}` are defined in the archive, not needed from the
  title: unused, the link drops them. NVK still takes GPU backing from the top of the heap
  (patch 0001; `NOUVEAU_HORIZON_TOP_DOWN=false` turns it off).
- Ryujinx does not run NVK builds (plan D15): check 4 runs on the console only.
- `scripts/build-skia.sh [raster|vulkan]` (`task skia`) compiles Skia with devkitA64's G++
  through skia-bindings' offline build and writes the archive cargo-nx.sh's `SKIA_BINARIES_URL`
  names (docs/pins.md). `check -p skia-safe` takes the `vulkan` one: a `-p` outside the workspace
  unifies pf-nx-platform's `skia-vulkan` in. `check -p pf-nx-app` takes `raster`.
- devkitA64 defines no `__unix__`, so Skia took its Mac branch; `toolchain/skia/horizon.patch`
  names the platform in gn, where skia-bindings reads its defines. It also gives the console
  Skia's stdio log port, and zlib its portable C path: zlib's gn asserts on an unknown ARM OS.
- Under `-std=c++20` newlib hides POSIX (`fileno`): the compiler wrappers add `_GNU_SOURCE`, as
  g++ does on Linux. newlib has no `sys/mman.h`: Skia and ICU get a header, and `libskia.a` gets
  weak `mmap` (a heap copy), `munmap`, `pread` and `posix_madvise` (`toolchain/skia/compat.c`).
- bindgen parses as aarch64 Linux: clang 14, and libclang 18 too, reject libstdc++ 16's
  `__normal_iterator`. Off an arm64 box that needs Debian's arm64 cross libstdc++ in the image
  (CI's x86_64 runner had no `cassert`). `toolchain/skia/layout-check.py` holds G++'s sizes and alignments to
  bindings.rs on every build: none differ (raster 352 of 383 types, vulkan 390 of 426; the rest
  are private or anonymous).
- On a box that is not Linux the dev box runs in `docker/host.Dockerfile` (`task docker:host-test`;
  `PF_NX_IMAGE=$HOST_IMAGE scripts/docker.sh …` for anything else). `pf_av.c` builds there against
  the system's libavcodec and decodes in software, so `pf-nx-host` streams H.264/HEVC through the
  console's video lane into the presenter on lavapipe. docker.sh drops ignored files from the
  source volume each run: the dev box's data dir lives under `target/` (`--data-dir /w/target/devbox`).
  mDNS does not reach the container, so a test run names the host and its management port
  (`mgmt_port`), which a host can move off 47990.
- `task cross-check` type-checks the title and the probe; the title takes the Vulkan Skia
  archive (`task skia -- vulkan`). CI keeps that archive in its cache, as it does NVK's.
- Either archive leaves one symbol to the title, `sysconf` (pf-nx-sys has it), and needs
  `-lstdc++`, which pf-nx-sys links only with `nvk`. `kN32` is RGBA: Linux's BGRA comes from
  `is_linux` alone. `FontMgr::new()` is the empty manager; the title's fonts load from data:
  Geist from the kit, Han, kana and Hangul from pl:u's shared fonts (`pf_nx_sys::pl`).

## Proven on the console

Runs on the tester's Switch 1 (Atmosphère, from hbmenu). No bundles yet: each item cites the
probe build's commit and the run's date.

The tester's console runs an overclock profile: the CPU at 1785 MHz is above stock, the GPU at
307 MHz and EMC at 1600 MHz are what the profile left. The runs before 2026-10-29 12:30 do not
record their clocks; the numbers below are under that profile unless an item says otherwise.

- Check 1 (`std`) passes: four threads with their own `thread_local!`, `HashMap`, a 10 ms sleep,
  the wall clock, a file on `sdmc:` and `read_dir` (probe at `5222fb9`, 2026-10-28).
- `socketInitialize` takes 4 MiB UDP buffers, but every UDP socket then fails with ENOBUFS
  (`os error 105`); `getaddrinfo` still answers (probe at `5222fb9`, 2026-10-28). The UDP sizes
  are each new socket's reservation, so the probe starts sockets on libnx's defaults and check 2
  measures how far `SO_RCVBUF` grows instead.
- On libnx's default UDP sizes (42240 rx, 9216 tx) UDP send and receive, `sendmsg`/`recvmsg`, the
  mDNS group join and `getaddrinfo` all work. `SO_RCVBUF` takes 1 MiB at most: 4 MiB and 2 MiB
  fail with ENOBUFS, and `getsockopt` reads 1048576 back (probe at `4b0bd19`, 2026-10-28).
- With check 3 linked, checks 1 and 2 read as before, then the probe dies in check 3 before its
  line: a data abort reading address 0 on the main thread, with tokio's two workers already up.
  Resolved against `2e66719`'s ELF (the same code but for check 3's log lines), the abort is
  `mrs x0, cntvct_el0` in aws-lc's `jent_get_nstime`, under `EVP_PKEY_keygen`'s first random
  bytes: Horizon does not let EL0 read the virtual counter (libnx reads CNTPCT_EL0). The console
  build sets `AWS_LC_SYS_NO_JITTER_ENTROPY`, so aws-lc seeds from getentropy (probe at `528c0ee`,
  2026-10-28; Atmosphère report `01793228241_05446530aca7e000`).
- Without jitter entropy, check 3 passes: tokio on two workers, an EC identity through aws-lc-rs
  (542-byte certificate) and punktfunk-core's client endpoint bound on the shared UDP socket. No
  host was dialled yet (probe at `d90d956`, 2026-10-28).
- Check 3 against a real host on the LAN (Wi-Fi): PIN pairing, then a session at 720p60 that
  negotiated HEVC (`codec=2`), and the first video frame received, reassembled and decrypted
  3061 ms after the connect returned. The pairing was kept on the SD card and reused on the next
  run (probe at `3a07655`, 2026-10-28).
- Check 4 (`vulkan`) passes with NVK linked: loader 1.4.354 with `VK_NN_vi_surface` among 15
  instance extensions, no layers, one GPU `NVIDIA Tegra X1 (GM20B) (NVK GM20B)` (10de:0fe0,
  driver 26.2.4) with one graphics/compute/transfer queue and a 2391 MiB heap, a device on
  family 0, and a 16 MiB host-visible buffer written in 1.8 ms and read back in 38.8 ms (probe
  at `f0b53c0`, 2026-10-29).
- In the same run check 3 paired from the saved fingerprint and negotiated HEVC, but no frame
  came in 15 s (probe at `f0b53c0`, 2026-10-29). The next run had its first frame 2429 ms after
  the connect, without the keyframe request, and check 4 passed again (probe at `6ba89b2`, 2026-10-29).
- Check 6 (`nvdec`) passes: 1080p60 H.264 and HEVC from `sdmc:` (no B-frames, one IDR, ten
  seconds each, `scripts/nvdec-streams.sh`) through `nvtegra`, one AU at a time. Every AU came
  out as a picture with one in flight; the decoder opened in 1 ms and the first picture took
  8 ms. Send to picture out averaged 7.7 ms for H.264 (8.7 ms worst) and 7.2 ms for HEVC
  (8.3 ms), the VIC transfer to NV12 2.7 ms (3.2 ms), and the whole loop with the copy into the
  caller's planes ran 87.9 and 92.0 fps. The first pictures' mean luma is 126, so they are not
  blank. 10-bit HEVC opens, but receiving its first picture fails with `EINVAL` (-22); the shim
  asks the transfer for NV12 (probe at `d69e5a4`, 2026-10-29).
- The probe stays on its last screen until it is closed from HOME: a run that ends looks the
  same as one that hangs. Only the `probe end` line tells them apart.
- Check 4's swapchain half passes: `VK_NN_vi_surface` on libnx's default window (1280x720 in
  handheld, the current extent, 3 images exactly), a FIFO `B8G8R8A8_UNORM` swapchain, a 256x256
  texture uploaded through a staging buffer in 4.8 ms, and the presenter's committed SPIR-V
  (`fullscreen.vert`, `overlay.frag`) building on NVK. 600 frames of a clear plus a textured quad
  presented at 60.30 fps: present-to-present median 16.67 ms, 99th percentile 16.84 ms, worst
  18.56 ms, 596 of 599 intervals within 14–19 ms and none over 19 ms; 55 ms from surface to the
  first frame. The tester saw the animation smooth. Clocks before and after: GPU 307 MHz, CPU
  1785 MHz, EMC 1600 MHz (probe at `73f3ca8`, 2026-10-29).
- In that run the text console, opened again after the swapchain was destroyed, printed check 6's
  lines, then libnx aborted the title at the next line: `framebufferBegin` →
  `LibnxError_BadGfxDequeueBuffer` (2345-0021) from `nwindowDequeueBuffer` (Atmosphère report
  `01793287821_05446530aca7e000`). The probe now runs check 4 last and leaves the console closed.
- At stock clocks (GPU 307 MHz, CPU 1020 MHz, EMC 1331 MHz before and after check 4) the probe
  runs to `probe end` with check 2 the only failure, and no crash on HOME. Check 3's first frame
  took 2457 ms. Check 6 ran 78.8 fps for H.264 (decode 8.0 ms, 10.5 ms worst; transfer 3.4 ms,
  4.2 ms) and 82.7 fps for HEVC (7.4 ms, 9.1 ms; 3.4 ms, 3.8 ms), every AU a picture. Check 4
  presented 600 frames at 60.23 fps: median 16.67 ms, 99th percentile 16.85 ms, worst 17.04 ms,
  596 of 599 intervals within 14–19 ms; 41 ms from surface to the first frame. The tester saw
  the animation smooth (probe at `70a80e5`, 2026-10-29).
- The title's first launch logs its start line (Erista, firmware 22.5.0, NVK on the GM20B, Skia on
  Vulkan at 1280x720) and stamps `settings.json`, then dies building the console UI: a data abort
  reading address 0 in `SkSL::Pool::AllocMemory`, under the backdrop's `SkRuntimeEffect::
  MakeForShader`. Skia's `-fPIC` makes its thread-locals global-dynamic, and devkitA64's GCC 16
  under `-mtp=soft` compiles that to a load from tp + tp with no TLS relocation; the SkSL pool,
  the strike cache, `AtlasTextOp` and libjpeg-turbo's SIMD flags all had it. The Skia wrappers now
  pass `-ftls-model=local-exec`, and `scripts/build-skia.sh` refuses an archive that still has the
  pattern (title at `d484d57`, 2026-10-30; Atmosphère report `01793372003_05446530aca7e000`).
- With that archive the title boots on NVK to the console UI: the tabs warm in 647 ms, mDNS
  resolves the PC's host on the LAN, and the menu drew 586 frames in 10 s at a CPU p50 of 2.8 ms
  (p99 5.4 ms). Quitting from the menu then faulted hbl, not the title: a user break while it
  loaded the next NRO (2001-0106), the title's threads all gone. Closing from HOME did not
  (title at `5b7dfa2`, 2026-10-30; Atmosphère report `01793385393_05446530aca7e000`).
- The title paired with the host by PIN (its identity is its own, not the probe's), streamed
  720p60 HEVC through NVDEC, came back to the menu, and quit: hbl faulted the same way, so
  dropping the display, the decoders and the pads before `Lifecycle::exit` was not enough. The
  settings writer failed every save after the first: `rename` onto an existing file is EEXIST
  on Horizon (title at `a29f5d6`, 2026-10-30; Atmosphère report `01793390067_05446530aca7e000`).
- libnx 4.12 leaves `pthread_detach`'s back end undefined, so a detached std thread that ended
  kept its stack mapped and its heap pages locked; bevy-horizon names that as one cause of the
  same hbl fault. `pf-nx-sys::rt` now closes them, `rename` replaces, and the exit writes
  `exit.log` with what still holds the heap and leaves through AM to HOME if anything does.
- With that, quitting from the menu returns to hbmenu, three times in a row, the test run's
  included: `exit.log` reads one detached thread closed and the heap clean at once. The test
  run (`menu`) drew the Hosts screen, moved right and back, and wrote its verdict with three
  frames. The host started unpaired and paired again by PIN; then a 720p60 HEVC stream through
  NVDEC, back to the menu, a renamed host, the client's name and a setting changed, and all
  three still there on the next launch, with no failed save. Of 23 ten-second windows in the
  menu, 14 drew 595–601 frames; the other 9 drew 567–593, mostly with a frame of 65–213 ms
  (title at `927533b`, 2026-10-30; bundle `verdict/1793400050`).
- Docking mid-stream re-sizes without a redial, both ways: message 30 arrives, the window goes
  to 1920x1080 (`nwindowSetDimensions` takes it once the old swapchain is gone), a 1920x1080
  swapchain follows, the stream asks for 1920x1080@60, and the host delivers it in 1.2 s with
  NVDEC reopened; undocking does the same at 1280x720. One loss froze 159 ms at the dock. Docked
  at 1080p NVDEC decoded in 7.6 ms mean (10.7 ms worst) and the copy out took 3.7 ms, against
  4.0 ms and 1.7 ms at 720p; 30 s docked so far, not the ten minutes WP3 asks
  (title at `b8e2986`, 2026-10-31).
- Under the smoothness intent with one frame and the bitrate pinned at 20 Mb/s (16–17 Mb/s
  delivered), five minutes handheld presented 59–60 pictures a second, with 0–3 a window dropped
  unseen and none trimmed outside the two mode changes; decode to present ran 15–23 ms p50 and
  end to end 32 ms p50, 49 ms in the windows a refresh later. No one-way-delay cut fired. The
  latency intent on the same Wi-Fi presented 47–58 a second at 5–6 ms decode to present, and in
  the earlier runs the automatic bitrate's climbs to 22–25 Mb/s preceded every 60–110 ms delay
  spike (title at `b8e2986` and `517083f`, 2026-10-31).
- Sleep mid-stream crashes the title on wake. Nothing reached the log between the last stats
  line and the wake 40 s later, so the title went to sleep without a word from the applet. On
  wake the stream ended on a present error, and the teardown's first wake of tokio's I/O
  driver failed: the loopback waker's send errs after sleep, tokio's `expect` panicked, the
  panic hook's backtrace aborted (the title builds without unwind tables, so it never logged
  the panic), and the logger thread wrote to `sdmc:` after `__appExit` had unmounted it: a data
  abort at 0x20, `_write_r` through a null devoptab. The host saw the session drop and gave the
  PC its display back (title at `b8e2986`, 2026-10-31; Atmosphère report
  `01793482713_05446530aca7e000`). The hook now flushes the message before the walk, and the
  waker leg treats a failed send as a wake that reached no one.
- Launched from the album (hbloader in applet mode) the title died the same way, a data abort
  at 0x20 in `_write_r` from the logger thread after `__appExit`, so something panicked first;
  the title log was lost to the next launch, which truncates it. The console needed a reboot
  into the CFW afterwards. A second sleep mid-stream on the same build ended as the first
  (title at `b8e2986`, 2026-10-31; Atmosphère reports `01793488062_010000000000100d` and
  `01793488512_05446530aca7e000`). Applet mode is left untested until a build that logs its
  panics runs there.
- On the WP4 build two sleeps mid-stream (37 s and 28 s) no longer crash the title. Again no
  applet message or hook arrived before sleep; on wake the session's socket read failed with
  "Network interface is not configured" (os error 115), the session ended as lost, and the
  stream redialled the host and was back in 0.3 s, so the player lands in the game, not on
  Hosts (plan D12 expected Hosts). The touch screen drives the host's desktop as touch, the
  host's rumble reaches the Joy-Cons, and the gyro turns a game's camera the right way on the
  pitch and yaw axes. hid's accelerometer reads gravity's pull, [0, 0, -1] g lying still,
  which the first build sent upside down as [0, -1, 0]. audout reports volume 1.0; the host's
  audio peaked at -4 to -12 dBFS in play, so the level arrives near full scale. Audio
  underruns reached 47 in the first session's three minutes and 38 in the last one's twenty
  (title at `be98e16`, 2026-10-31).
- With the accelerometer's sign flipped, a pad lying still reads [0, 1, 0] g on the wire, as
  SDL's frame has it (title at `8a18316`, 2026-10-31).
- The latency round, handheld on Wi-Fi, six sessions of six minutes with the clocks set
  through sys-clk (title at `95a8cd3`, 2026-11-29; the logs are on PR 38). End to end below
  ends at the present call, as that build measured it.
  - The GPU's room for the late take was 8.45 ms at 307 MHz (composition 5.2 ms), 10.1 ms at
    460.8 MHz (3.54 ms) and 11.4 ms at 768 MHz (2.21 ms). At 768 MHz the limit walked from 10
    to 11.25 ms; at the lower two the room holds the take under the limit. About 58,000 frames
    had 3.0 to 3.3 ms left after the GPU's work, at 307 and 460.8 MHz, and no stream's frame
    was found queued at the next present past the first seconds of a session.
  - `nivel-gpu` 460 was granted: configuration `0x92220008` from `0x00020003`, and the GPU read
    460.8 MHz.
  - Moving the take before the arrivals cost a refresh. At CPU 1785 MHz the band was 5 ms wide
    and wholly before a 10 ms take when the take moved to 0.7 ms: the loop's wait for the next
    vblank went from 5.5 to 14.8 ms, end to end rose 7.7 ms to the present and a whole refresh
    to the vblank, and unseen pictures fell from about 5 to 1 in 600. At CPU 1020 and GPU 768 MHz the
    steered session against `espera-fixa`: 23 against 54 unseen in 600, 56 against 54
    presented a second, end to end 28.1 against 26.0 ms p50 to the present, about 39 against
    33 ms to the vblank.
  - At CPU 1020 MHz the arrivals' band was 6 to 7 ms wide and the round trip 7 to 8 ms below
    12 Mb/s delivered, and 11 to 12 ms wide with a round trip of 15 to 17 ms from 12 Mb/s up.
    At 1785 MHz both stayed near 5 to 6 ms at every rate. Unsteered, the band walked through
    the refresh at about 2 ms a minute. Automatic delivered 17.0 Mb/s at most under its 20
    Mb/s ceiling. At about 16 Mb/s, some 1,930 datagrams a second, the receive call was busy
    73% of the time at 1020 MHz, 380 microseconds a datagram, and 45% at 1785 MHz, 235
    microseconds. At 1020 MHz that cost held at every rate, 390 to 510 microseconds a
    datagram from 300 to 2,000 datagrams a second, whatever the host's pacing, and a call's
    time was a straight line through zero in the datagrams it returned (164 windows). Before
    a stream, the connect's speed test drained 166 datagrams in 38 to 48 ms, 230 to 290
    microseconds each.
  - Smoothness at one frame presented 59 to 60 a second. Decode to present ran 21.6 ms p50 at
    stock clocks, 13.7 ms at CPU 1785 MHz and 15.9 ms at GPU 460.8 MHz.
  - Audio: no silent underrun, and 0 to 16 audible ones a session against 38 to 47 before,
    with 3,000 to 6,800 frames concealed. After one CPU clock change a/v sat at +56 to +78 ms
    for 90 seconds and came back at about 0.4 ms a second.
  - The uplink: the sensor ran at 200 Hz and motion left at 88 datagrams a second in the
    median, 113 at most; the pad at 46, 100 at most.
  - Opening the sys-clk overlay mid-stream stalled the stream for 2 to 6 s each time (round
    trip up to 760 ms), and Automatic restarted at 5 to 10 Mb/s.
- The second latency round, handheld on Wi-Fi at GPU 307 MHz with the clocks set before the
  launch: three streams at CPU 1020 MHz, one at 1785 MHz with `teto-mbps` 40, and the probe at
  stock clocks (title at `0477ac2`, 2026-12-01; the logs are on PR 38).
  - The margin went from 3.00 to 1.00 ms in 80 to 90 s in three sessions and the take from 8.5
    to 10.5 ms, with no miss and no frame found queued over about 60,000 frames at 1.00 ms.
    The display stage's median stayed where `espera-fixa` has it, 14.7 against 14.4 ms: the
    wait for the vblank fell from 7.3 to 5.3 ms and the wait for the take rose by as much. A
    later take gains a refresh only for a picture that arrives in the 2 ms it adds.
  - Probe check 7, over loopback: a read of an empty socket 24 microseconds and a poll 36; a
    datagram of 64, 1454 and 8000 bytes sent in 82, 69 and 94 and read in 62, 70 and 105; 32
    datagrams of 1454 bytes in one `recvmmsg` 2,207 a call, 69 a datagram; a mebibyte of TCP
    in 8.2 ms through 29 reads, or 24.5 ms through 722 reads of 1454 bytes, 34 a read.
  - In a stream at 1020 MHz a receive call took 154 microseconds and 284 more a datagram (114
    windows, 4 to 14 datagrams a call), and about 165 a datagram at 1785 MHz. The network
    stage is that cost times the datagrams a frame: 9.1 ms against 10.0 ms measured at 16 Mb/s,
    7.7 against 7.5 ms at 11 Mb/s.
  - A `sendto` took 1.1 to 2.8 ms, 0.71 of the receive call's time at every rate, on a line
    through zero. The uplink was 202 sends a second: motion 103, the pad 40, core's own 71.
  - The title's threads used 17% of one core between them: main 7%, a tokio worker 6%, the
    video pump 2%, the demux and the audio writer 1% each. The graphics driver service took
    598 requests a second at 77 microseconds, 4.6% of the window, and every other service 729
    at 78, 5.7%. The split by device read zero: the service's descriptors are not small
    numbers.
  - One start of ten ran slow. The bring-up ramp's first step delivered nothing, and core fell
    back to its burst at the 320 Mb/s this title asked for: 27,356 datagrams in 800 ms, 1,447
    of them arriving over 1,467 ms. Core set a wall at 7.9 Mb/s and lifted it an eighth at
    each re-probe, eight minutes to 12.7 Mb/s.
  - With `teto-mbps` 40 at CPU 1785 MHz Automatic ran at 29 to 34 Mb/s. End to end p50 was 26
    ms under 22 Mb/s, 30 to 31 ms from 22 to 30 and 37 ms above it; the round trip went from
    5.8 to 9.5 ms.
  - Audio: no silent underrun and 13 audible ones over the four sessions.
- The third latency round, at stock clocks (title at `12ddc89`, 2026-12-03; the logs are on PR
  38): handheld on Wi-Fi with the receive batch at 32 and at 4, and docked with an Ethernet
  adapter wired straight to the router, at 720p and then 1080p.
  - A datagram cost 266 microseconds wired at 720p against 294 on Wi-Fi at the same 1,900 a
    second, and a send waited 2.6 ms against 2.5.
  - A batch of 4 took 3.6 datagrams a call against 11.5. A send waited 1.3 ms against 2.5, a
    datagram cost 362 microseconds against 294, and the bring-up ramp proved 24 to 35 Mb/s
    against 53, so Automatic ran at 14 Mb/s against 17. The unseen pictures followed the
    arrivals' band, not the batch: 7 or 8 a window while the band sat 3 ms or more past the
    take, 112 to 177 while it crossed it.
  - Wired, 48 frames were lost in 9.3 minutes, 4.9 a minute at 720p and 5.7 at 1080p, with none
    on Wi-Fi. Each lost 3 to 15 shards with 2 to recover them. The rate held while the host sent
    each frame at line rate, before the link was measured, and after it paced them at 59 to 77
    Mb/s. The losses came 0.3 to 45 seconds apart with no period. Each froze the picture for 0
    to 46 ms.
  - Docked, composition took 6.3 ms for a 720p picture scaled to the 1080p panel and 5.0 ms for
    a 1080p picture at GPU 768 MHz. At 1080p Automatic delivered 16.7 Mb/s under its 20 Mb/s
    ceiling, and the arrivals' band ran 11 to 15 ms wide, so it nearly always crossed the take:
    60 unseen a window, end to end 34.8 ms p50 and 39.5 p95.
  - With the title no longer asking for a 320 Mb/s burst, every session opened at 8.3 Mb/s and
    climbed; the ramps proved 52 to 77 Mb/s.
  - The graphics driver service took 120 GPU requests a second, 59 to NVDEC and 419 event
    waits, 0.5%, 3.0% and 1.7% of the window.
- The three rounds' logs read for pictures never shown (2026-12-09; the logs are on PR 38).
  Under Lowest latency 20,625 of 257,785 decoded pictures were replaced unseen, 8.0%: 1.9% to
  13.9% by session. A window lost 2 to 8 of 600 while the arrivals' band centre sat 5 ms or
  more from the take, and up to 190 while it sat within 1 ms, a quarter of them, with as many
  refreshes showing the old picture again. No take missed its vblank in any session. The
  Smoothness session lost 1.1%. A due time held 35 of its 17,291 takes: a picture left the
  decoder 0.6 ms before its due time in the median window, so its slot did little but show
  pictures in order with one waiting.
- The first run on an OLED console (2026-12-09; Mariko OLED, firmware 23.0.1, handheld at stock
  clocks, a Windows host, Smoothness at one frame; a reporter's two logs of PR 51's build at
  `e099010`).
  - The panel ran at 60.000 Hz, 59.999 in one window. NVDEC decoded 720p in 2.4 ms and 1080p in
    4.6 ms at 460.8 MHz. Composition took 4.7 to 5.1 ms at 720p and 6.3 ms for 1080p scaled to the
    panel, at GPU 307.2 MHz.
  - No due time held a picture in any window: a 720p picture left the decoder within 0.5 ms of
    its due time in the mean. Smoothness ran as pictures in order with one waiting.
  - At 720p three windows had no skip and no repeat while 44% to 70% of the takes left
    a picture waiting. The next 110 seconds had 66 skips and 63 repeats, 3 to 9 skips a
    window, with up to 85% of the takes leaving one: a picture stood 30 takes, was skipped,
    and the next late arrival repeated a refresh.
  - A model of those arrivals gives 30 skips and repeats a minute with a skip after 30 takes
    and 0.1 with one after 3,600, both about 25 ms from arrival to the glass.
- The same console on a 30 fps game over a VPN path (2026-12-09; two more logs of `e099010`,
  720p at 60, Smoothness at one frame, round trip 32 to 41 ms where the first run had 7).
  - About 300 pictures to 600 refreshes. No due time held one, and no picture stood behind
    another for longer than the next take: at half the panel's rate nothing arrives in that
    refresh, so the slot kept no cushion under either intent.
  - End to end at p95 sat a refresh or two above p50 in 11 of one session's 14 windows and 2 of
    the other's 10: one picture in twenty or more was shown that much later than its neighbours.
    Audio packets came up to 40 to 61 ms apart in every window, 17 to 26 on the first run.
  - A window with the pictures' wait in the slot at 3 ms p50 and 17 ms p95 has the arrivals on
    both sides of the take: each one after it is shown three refreshes after the last, and the
    next one before it after one.
  - A model of a 30 fps stream with arrivals in an 8 ms band, drifting 30 ppm against the
    panel, has 330 such steps a minute. With a lone picture waiting a take for its place in
    the stream's cadence it has 3 under Lowest latency and 0.2 under Smoothness, about 4 ms
    later to the glass. With a picture 10 to 40 ms late every 2 s: 375 before, 58 and 42 after,
    7 and 13 ms later. Streams at 60, 59.94, 57 and 40 fps come out the same refresh for
    refresh, and one at 31 fps keeps its one short step in fifteen with no picture dropped.
- The same console on PR 52's build at `204b2c1`, the planes read as textures (2026-12-09;
  three logs, one with no stream; 720p at 60, a 60 fps game, Smoothness at one frame).
  - The surface's images read back as the VIC wrote them in every stream, 0 of 512 atoms off.
    Composition took 1.10 ms, 1.11 the longest of a window, where the texel buffers took 4.73.
    The take moved to 12.6 ms after the vblank at the starting margin.
  - On the LAN the arrivals sat on the take, centred 12.7 ms after the vblank in an 11 to
    13 ms band. Past the first two windows each showed 597 to 601 pictures in 600 refreshes
    with 0 or 1 unseen.
  - Two streams shrank the margin from 3.00 to 1.25 ms in 70 seconds. From there 145 to 288 of
    a window's 600 frames came over a period and a half after the last, with `0 missed` in
    `present[10s]`: the vblank wait read 1.0 ms p50 and 15.5 ms p95. A wait under a
    millisecond counted as a vblank that fell before it, so that frame took its picture at
    once and the next waited a whole refresh. End to end ran 6 to 11 ms longer. The waiting
    picture kept the pictures shown at 593 to 600. The wait now counts from 0.2 ms.
- The same console on the build at `378092e`, a 30 fps game on the LAN (2026-12-09; one log of
  four and a half minutes, 720p at 60, Smoothness at one frame).
  - Past the first three windows, 295 to 301 pictures were shown to each 600 refreshes, with
    none unseen in 21 of 22 windows. End to end at p95 sat within 1.2 ms of p50 in 20 of them:
    25 to 31 ms.
  - For two minutes 260 to 295 of a window's 300 pictures waited a take for their place, and
    end to end read 28 to 30 ms. In the last window 30 waited and it read 15.6 ms. The
    arrivals sat 2 to 3 ms ahead of the take in both.
  - The margin shrank to its 1.00 ms floor with the vblank wait at 1.3 ms. One wait began past
    its vblank there, the margin went to 1.25 ms and stayed, and no other frame of the session
    missed a vblank after the first window.
  - Composition took 0.76 ms.
- The audio ring on the same console, read from v1.4.0's two logs on the LAN (2026-12-10; six
  sessions, 360 windows of `audio[10s]`) and the two logs of `e099010` over the VPN path
  (2026-12-09; 19 windows).
  - On the LAN 200 packets a second arrived with none missing, and the longest gap of a window
    was 25 to 28 ms in the median. A window concealed 12 to 14 frames and shed 5 to 7. The
    target stood at 0 or 10 ms in 250 windows, and every one of them concealed.
  - Over the VPN path the longest gap was 46 to 56 ms in the median. A window concealed 19 to
    39 frames, shed 7 to 10 and underran audibly about once.
  - One VPN session's target went 40, 30, 20 ms while its windows concealed 2 to 4, 6 to 11
    and 18 to 23 frames. A window at 70 ms concealed none.
  - The host's audio peaked at -11 dBFS and ran -31 dBFS RMS in the median window, and one
    window reached full scale. audout reported volume 1.0 at every open.
- The same console on the build at `2665b6d`, docked on the dock's wired port (2026-12-11; two
  logs, 48 minutes of stream at 1080p and 60, a Windows host on the LAN, the CPU at 1785 MHz).
  - In the 34-minute session FEC repaired nothing in any of 204 windows, and frames were lost
    20 times: 16 times across 5 to 16 frames, with the picture frozen 180 to 530 ms, and 4
    times a single frame.
  - The 16 came 110 to 148 s apart. Counted in batches of lines the log wrote to the SD card,
    12 of 14 intervals were 111 to 118 batches. The bytes and the seconds between them vary
    more.
  - 18 of the 20 followed a logged line by at most 160 ms; 11% of the session lies that close
    after a line. Of the 15 silences of 100 ms or more, 12 began within 10 ms of a line, where
    0.9% of the session lies. In 8 no datagram reached the socket
    for 106 to 244 ms while the receive thread asked every 8 ms. In 7 the receive thread did
    not come back from a call for 90 to 122 ms.
  - The first read after each silence returned 11 to 26 datagrams of the 32 a call takes:
    about 17 ms of a 15 Mb/s stream.
  - In each of the 15 windows that held such a silence the title's calls to services other
    than sockets and graphics took 280 to 515 ms more than the 404 ms of the median window,
    and its `sendto` calls 300 to 650 ms more. One of 186 other windows reached that.
  - Handheld on Wi-Fi the same console shows receive gaps of 100 to 160 ms after a line at
    the same spacing, 110 to 119 batches (v1.4.0's logs, 2026-12-10), with no frame lost.
    Most of the gaps on Wi-Fi follow no line.
  - Not measured: which system service waits on the card, and what a write of more than a
    batch costs.
