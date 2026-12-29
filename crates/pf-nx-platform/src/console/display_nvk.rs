//! The `Display` on NVK: the presenter on libnx's default window, resized to the operation
//! mode's size when the console docks or undocks. Each frame of a stream also keeps the console's
//! battery in the session's statistics.

use std::time::{Duration, Instant};

use anyhow::Result;
use pf_console_app::platform::{Display, Fit, FrameReport, OperationMode, Refresh, Rgba};
use pf_nx_sys::psm;
use pf_nx_vk::Presenter;
use punktfunk_core::hud::Battery;

/// Time between two reads of the battery. A charge that lasts an hour falls by under one percent in it.
const BATTERY_EVERY: Duration = Duration::from_secs(30);

pub struct NvkDisplay {
    presenter: Presenter,
    /// The mode the presenter's size was last asked for.
    mode: OperationMode,
    /// The stream's last read of the battery.
    battery_read: Option<Instant>,
}

impl NvkDisplay {
    pub fn new(presenter: Presenter, mode: OperationMode) -> Self {
        Self {
            presenter,
            mode,
            battery_read: None,
        }
    }

    /// Gives the session's statistics the console's charge: with a stream's first picture, then
    /// every [`BATTERY_EVERY`]. The statistics show no battery while psm does not answer.
    fn tell_battery(&mut self) {
        let Some(hud) = self.presenter.hud() else { return };
        if self.battery_read.is_some_and(|at| at.elapsed() < BATTERY_EVERY) {
            return;
        }
        self.battery_read = Some(Instant::now());
        hud.set_battery(psm::charge().map(|c| Battery {
            percent: c.percent,
            charging: c.powered,
        }));
    }
}

impl Display for NvkDisplay {
    fn size(&self) -> (u32, u32) {
        self.presenter.size()
    }

    fn ui_size(&self) -> (u32, u32) {
        self.presenter.ui_size()
    }

    fn refresh(&self) -> Refresh {
        self.presenter.refresh()
    }

    fn mode(&self) -> OperationMode {
        super::operation_mode()
    }

    fn frame(&mut self, ui: &mut dyn FnMut(&skia_safe::Canvas)) -> Result<FrameReport> {
        let mode = super::operation_mode();
        if mode != self.mode {
            self.mode = mode;
            let size = super::mode_size(mode);
            tracing::info!("display: {mode:?}, asking for {}x{}", size.0, size.1);
            self.presenter.resize(size);
        }
        let report = self.presenter.frame(ui)?;
        self.tell_battery();
        Ok(report)
    }

    fn set_stream(&mut self, on: bool, fit: Fit) {
        self.battery_read = None;
        self.presenter.set_stream(on, fit);
    }

    fn set_ui_layer(&mut self, on: bool) {
        self.presenter.set_ui_layer(on);
    }

    fn set_sharpen(&mut self, on: bool) {
        self.presenter.set_sharpen(on);
    }

    fn read_back(&mut self) -> Result<Option<Rgba>> {
        self.presenter.read_back()
    }
}
