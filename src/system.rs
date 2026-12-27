//! UI tests supply their own power plan, settings file, startup entry and clock.

use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::power::{Plan, Setting};
use crate::settings::Settings;
use crate::startup;

pub trait System {
    fn is_hybrid(&self) -> bool;
    fn current(&self) -> Result<Settings, String>;
    fn defaults(&self) -> Result<Settings, String>;
    /// Returns true if any AC or DC value changed.
    fn apply(&self, settings: Settings) -> Result<bool, String>;
    /// Missing or invalid entries inherit the active plan's values.
    fn saved(&self, base: Settings) -> Option<Settings>;
    fn save(&self, settings: Settings) -> Result<(), String>;
    fn starts_with_windows(&self) -> bool;
    fn set_startup(&self, enabled: bool) -> Result<(), String>;
    fn uptime_ms(&self) -> u64;
}

pub struct Machine {
    hybrid: bool,
}

impl Machine {
    pub fn new() -> Self {
        let hybrid = corelayout::cpu_sets()
            .is_ok_and(|sets| has_two_classes(sets.into_iter().map(|set| set.efficiency_class)));
        Self { hybrid }
    }
}

// The power plan only has separate clock limits for two classes. Count parked and
// reserved CPUs too, since the limits apply to the whole machine.
fn has_two_classes(mut classes: impl Iterator<Item = u8>) -> bool {
    let Some(first) = classes.next() else {
        return false;
    };
    let Some(second) = classes.find(|&class| class != first) else {
        return false;
    };
    classes.all(|class| class == first || class == second)
}

impl System for Machine {
    fn is_hybrid(&self) -> bool {
        self.hybrid
    }

    fn current(&self) -> Result<Settings, String> {
        // The window shows the plugged-in values if AC and DC differ.
        Plan::active()
            .and_then(|plan| Settings::read(self.hybrid, |setting| plan.ac_value(setting)))
            .map_err(|e| e.message())
    }

    fn defaults(&self) -> Result<Settings, String> {
        Plan::active()
            .and_then(|plan| Settings::read(self.hybrid, |setting| plan.default(setting)))
            .map_err(|e| e.message())
    }

    fn apply(&self, settings: Settings) -> Result<bool, String> {
        Plan::active()
            .and_then(|plan| {
                let boost = plan.ac_value(Setting::Boost)?;
                let values =
                    settings.plan_values(self.hybrid, boost, || plan.default(Setting::Boost))?;
                plan.apply(&values)
            })
            .map(|changed| changed > 0)
            .map_err(|e| e.message())
    }

    fn saved(&self, base: Settings) -> Option<Settings> {
        Settings::load(base)
    }

    fn save(&self, settings: Settings) -> Result<(), String> {
        settings.save().map_err(|e| e.to_string())
    }

    fn starts_with_windows(&self) -> bool {
        startup::is_enabled()
    }

    fn set_startup(&self, enabled: bool) -> Result<(), String> {
        startup::set_enabled(enabled).map_err(|e| e.message())
    }

    #[expect(unsafe_code, reason = "Windows monotonic clock")]
    fn uptime_ms(&self) -> u64 {
        // SAFETY: GetTickCount64 takes no arguments and has no preconditions.
        unsafe { GetTickCount64() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_clock_limits_require_exactly_two_classes() {
        assert!(has_two_classes([1, 1, 0, 0, 1].into_iter()));
        assert!(has_two_classes([0, 1].into_iter()));
        assert!(!has_two_classes([0, 0].into_iter()));
        assert!(!has_two_classes([0, 1, 2, 0].into_iter()));
        assert!(!has_two_classes([].into_iter()));
    }
}
