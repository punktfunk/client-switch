//! The title's life on the applet service: focus, sleep and dock changes as [`SystemEvent`]s,
//! and the way out.
//!
//! The exit lock is held from the start, so HOME's close reaches [`Lifecycle::poll_events`]:
//! the session gets one `Suspend` to end cleanly, and the next poll leaves.

use std::cell::OnceCell;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pf_console_app::platform::{Clocks, Lifecycle, SocketCalls, SystemCalls, SystemEvent};
use pf_nx_sys::applet::{self, FocusState, HookEvent};
use pf_nx_sys::{apm, clk, mem, pl, rt, set, socket, swkbd};

pub struct NxLifecycle {
    events: mpsc::Receiver<HookEvent>,
    _hook: applet::Hook,
    /// The system asked the title to close; the next poll leaves.
    closing: bool,
    /// The first poll logs the applet type and mode: the logger starts after `new`.
    reported: bool,
    /// The shared fonts, read at the first ask.
    fonts: OnceCell<Vec<&'static [u8]>>,
    /// The handheld GPU level the marker asked for, put back at exit.
    level: Option<apm::HandheldLevel>,
}

impl NxLifecycle {
    /// Hooks the applet's status changes. Call on the main thread, which pumps them.
    pub fn new() -> Self {
        let (tx, events) = mpsc::channel();
        let hook = applet::hook(move |e| {
            let _ = tx.send(e);
        });
        applet::lock_exit();
        Self {
            events,
            _hook: hook,
            closing: false,
            reported: false,
            fonts: OnceCell::new(),
            level: None,
        }
    }

    /// Asks the system for the handheld GPU level the marker names. Called at the first poll,
    /// when the logger is up, so the answer sits in the log above the clocks.
    fn ask_gpu_level(&mut self) {
        let path = format!("{}/{}", super::DATA_DIR, super::GPU_LEVEL_MARKER);
        let Ok(content) = std::fs::read_to_string(path) else {
            return;
        };
        let content = content.trim();
        let Some(configuration) = content.parse::<u32>().ok().and_then(apm::handheld_configuration) else {
            tracing::warn!(
                marker = super::GPU_LEVEL_MARKER,
                content,
                accepts = "384 or 460",
                "gpu level marker ignored"
            );
            return;
        };
        let asked = format!("{configuration:#010x}");
        match apm::HandheldLevel::ask(configuration) {
            Ok(level) => {
                let before = level
                    .before()
                    .map_or_else(|| "unread".to_string(), |b| format!("{b:#010x}"));
                tracing::info!(gpu_mhz = content, configuration = %asked, %before, "handheld gpu level set");
                self.level = Some(level);
            }
            Err(rc) => tracing::warn!(
                gpu_mhz = content,
                configuration = %asked,
                result = %pf_nx_sys::result_code(rc),
                "handheld gpu level refused"
            ),
        }
    }
}

impl Lifecycle for NxLifecycle {
    /// libnx shows no splash of its own.
    fn hide_splash(&self) {}

    fn poll_events(&mut self, out: &mut Vec<SystemEvent>) {
        if self.closing {
            self.exit();
        }
        if !std::mem::replace(&mut self.reported, true) {
            self.ask_gpu_level();
            tracing::info!(
                "lifecycle: {:?}, {:?}, clocks {}",
                applet::applet_type(),
                applet::operation_mode(),
                self.clocks()
                    .map_or_else(|| "unreadable".to_string(), |c| c.to_string())
            );
        }
        // `appletMainLoop` in its halves, so every message is logged: no hook event and no
        // operation-mode change has reached a log yet, the dock change included.
        if let Some(msg) = applet::take_message() {
            tracing::info!("lifecycle: applet message {msg} ({})", applet::message_name(msg));
            if !applet::process_message(msg) {
                tracing::info!("lifecycle: the system asked the title to close");
                self.closing = true;
                out.push(SystemEvent::Suspend);
                return;
            }
        }
        for event in self.events.try_iter() {
            match event {
                HookEvent::FocusState => out.push(match applet::focus_state() {
                    FocusState::InFocus => SystemEvent::FocusGained,
                    FocusState::OutOfFocus => SystemEvent::FocusLost,
                    FocusState::Background => SystemEvent::Suspend,
                }),
                HookEvent::Resume => out.push(SystemEvent::Resume),
                HookEvent::OperationMode => out.push(SystemEvent::OperationMode(super::operation_mode())),
                // The system moved the title to another clock configuration (WP5's question).
                HookEvent::PerformanceMode => tracing::info!(
                    "lifecycle: performance mode changed, clocks {}",
                    self.clocks()
                        .map_or_else(|| "unreadable".to_string(), |c| c.to_string())
                ),
                HookEvent::Exit => {}
            }
        }
    }

    fn clocks(&self) -> Option<Clocks> {
        clk::clocks().map(|c| Clocks {
            cpu_hz: c.cpu_hz,
            gpu_hz: c.gpu_hz,
            emc_hz: c.emc_hz,
        })
    }

    fn system_calls(&self) -> Option<SystemCalls> {
        let c = rt::system_calls();
        Some(SystemCalls {
            calls: c.calls,
            ns: c.ns,
            nv: c.nv,
            nv_opens: c.nv_opens,
            poll_ns: c.poll_ns,
            send_to_ns: c.send_to_ns,
        })
    }

    fn thread_cpu(&self) -> Vec<(String, u64)> {
        pf_nx_sys::thread::cpu_times()
    }

    fn socket_calls(&self) -> Option<SocketCalls> {
        let c = rt::socket_calls();
        Some(SocketCalls {
            polls: c.polls,
            batch_reads: c.batch_reads,
            batch_datagrams: c.batch_datagrams,
            batch_read_ns: c.batch_read_ns,
            recvs: c.recvs,
            recv_froms: c.recv_froms,
            sends: c.sends,
            send_tos: c.send_tos,
        })
    }

    fn has_keyboard(&self) -> bool {
        true
    }

    fn keyboard(&mut self) -> Option<String> {
        match swkbd::ask(
            &pf_l10n::console::console_keyboard_prompt(),
            &pf_l10n::common::common_send(),
        ) {
            Ok(text) => Some(text),
            Err(rc) => {
                tracing::info!("keyboard: closed without text ({})", pf_nx_sys::result_code(rc));
                None
            }
        }
    }

    /// pl:u's faces, ordered for the system's language. The console kit copies each face.
    fn fallback_fonts(&self) -> &[&'static [u8]] {
        self.fonts.get_or_init(|| {
            let language = set::system_languages().into_iter().next().unwrap_or_default();
            let faces = pl::shared_fonts(&language);
            let bytes: usize = faces.iter().map(|f| f.len()).sum();
            tracing::info!(
                "fonts: {} shared faces, {:.1} MiB, for {language:?}",
                faces.len(),
                bytes as f64 / MIB
            );
            faces
        })
    }

    /// Writes out the log, puts back a GPU level the marker asked for, returns the socket
    /// driver's lent heap, closes the detached threads' stacks, and leaves through libnx's
    /// `__appExit`: back to hbl when the heap is clean, else through AM to HOME. HOME's close
    /// comes here from [`Lifecycle::poll_events`], not past the run loop's own flush.
    fn exit(&self) -> ! {
        pf_console_app::logger::flush();
        if let Some(level) = &self.level {
            level.restore();
        }
        applet::unlock_exit();
        socket::exit();
        release_heap();
        std::process::exit(0)
    }
}

/// How long the exit waits for detached threads to end, and again for services to unmap their
/// transfer memory (`socketExit` does not wait for it).
const RELEASE_WAIT: Duration = Duration::from_secs(1);
const MIB: f64 = 1_048_576.0;

/// hbl reads the next NRO into this heap in one read and faults (2001-0106) on any page still
/// locked: a thread stack, transfer memory, an nvmap object. Closes what the title can, then
/// exits through AM if anything is still held, so the worst case is HOME instead of a crash.
/// The logger is gone by now: the report goes to `exit.log` beside the title and to nxlink.
fn release_heap() {
    let mut report = String::new();
    match rt::close_detached_threads(RELEASE_WAIT) {
        Some(t) => {
            report += &format!(
                "detached threads: closed {}, {} still running, {} close failures and {} untracked since launch\n",
                t.closed, t.running, t.close_failed, t.untracked
            )
        }
        None => report += "detached threads: another thread held the closer\n",
    }
    let started = Instant::now();
    let held = loop {
        match mem::held_heap() {
            Ok(held) if !held.is_empty() && started.elapsed() < RELEASE_WAIT => {
                std::thread::sleep(Duration::from_millis(1));
            }
            other => break other,
        }
    };
    match held {
        Ok(held) if held.is_empty() => {
            report += &format!("heap: clean after {} ms; back to hbl\n", started.elapsed().as_millis())
        }
        Ok(held) => {
            let bytes: u64 = held.iter().map(|b| b.end - b.start).sum();
            report += &format!(
                "heap: {} blocks, {:.2} MiB, still held after {} ms; exiting through AM to HOME\n",
                held.len(),
                bytes as f64 / MIB,
                RELEASE_WAIT.as_millis()
            );
            for b in held.iter().take(16) {
                let why = match b.attr {
                    a if a & mem::ATTRS_NVMAP != 0 => " (nvmap: GPU memory)",
                    a if a & mem::ATTR_LOCKED != 0 => " (locked: a thread stack or transfer memory)",
                    _ => "",
                };
                report += &format!(
                    "  {:#x}-{:#x} {:.2} MiB type {:#x} perm {:#x} attr {:#x}{why}\n",
                    b.start,
                    b.end,
                    (b.end - b.start) as f64 / MIB,
                    b.kind,
                    b.perm,
                    b.attr
                );
            }
            mem::exit_through_am();
        }
        Err((addr, rc)) => {
            report += &format!(
                "heap: query at {addr:#x} failed ({}); exiting through AM to HOME\n",
                pf_nx_sys::result_code(rc)
            );
            mem::exit_through_am();
        }
    }
    print!("{report}");
    let _ = std::fs::write(format!("{}/exit.log", super::DATA_DIR), report);
}
