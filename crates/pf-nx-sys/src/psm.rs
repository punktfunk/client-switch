//! The console's battery. Externs from `services/psm.h`, libnx 4.12.0. Each read opens psm and
//! closes it again; libnx counts the opens.

/// `PsmChargerType`: the two that power the console. 0 is no charger, and 3 is a charger with no
/// power mode the console supports.
pub const ENOUGH_POWER: u32 = 1;
pub const LOW_POWER: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charge {
    /// 0 to 100.
    pub percent: u8,
    /// On external power.
    pub powered: bool,
}

impl Charge {
    /// psm's percentage and `PsmChargerType`. A percentage past 100 reads 100, and one past a
    /// byte is no answer.
    pub fn of(percent: u32, charger: u32) -> Option<Self> {
        Some(Self {
            percent: u8::try_from(percent).ok()?.min(100),
            powered: matches!(charger, ENOUGH_POWER | LOW_POWER),
        })
    }
}

#[cfg(target_os = "horizon")]
mod ffi {
    extern "C" {
        pub fn psmInitialize() -> u32;
        pub fn psmExit();
        pub fn psmGetBatteryChargePercentage(out: *mut u32) -> u32;
        /// `out` is a `PsmChargerType`.
        pub fn psmGetChargerType(out: *mut u32) -> u32;
    }
}

/// The battery now, or `None` where psm does not answer.
#[cfg(target_os = "horizon")]
pub fn charge() -> Option<Charge> {
    // SAFETY: no arguments; balanced by psmExit.
    if unsafe { ffi::psmInitialize() } != 0 {
        return None;
    }
    let (mut percent, mut charger) = (0u32, 0u32);
    // SAFETY: psm is open; `percent` is a local that receives the percentage.
    let percent_rc = unsafe { ffi::psmGetBatteryChargePercentage(&mut percent) };
    // SAFETY: psm is open; `charger` is a local as wide as the C enum the call fills.
    let charger_rc = unsafe { ffi::psmGetChargerType(&mut charger) };
    // SAFETY: balances the psmInitialize above.
    unsafe { ffi::psmExit() };
    if percent_rc != 0 || charger_rc != 0 {
        return None;
    }
    Charge::of(percent, charger)
}

#[cfg(test)]
mod tests {
    use super::Charge;

    #[test]
    fn only_a_charger_that_powers_the_console_counts() {
        let on = |percent, powered| Some(Charge { percent, powered });
        for (percent, charger, want) in [
            (18, 0, on(18, false)),
            (64, 1, on(64, true)),
            (64, 2, on(64, true)),
            (18, 3, on(18, false)),
            (0, 0, on(0, false)),
            (101, 0, on(100, false)),
            (u32::MAX, 0, None),
        ] {
            assert_eq!(Charge::of(percent, charger), want, "{percent} on charger {charger}");
        }
    }
}
