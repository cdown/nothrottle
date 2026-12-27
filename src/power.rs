//! Windows stores separate plugged-in (AC) and battery (DC) values. We set both
//! and reactivate the plan for the changes to take effect.

#![expect(
    unsafe_code,
    reason = "Windows power plan APIs take GUID and output pointers"
)]

use windows::Win32::Foundation::{E_POINTER, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::System::Power::{
    PowerGetActiveScheme, PowerReadACDefaultIndex, PowerReadACValueIndex, PowerReadDCValueIndex,
    PowerSetActiveScheme, PowerWriteACValueIndex, PowerWriteDCValueIndex,
};
use windows::Win32::System::SystemServices::{
    GUID_MAX_POWER_SAVINGS, GUID_MIN_POWER_SAVINGS, GUID_POWERSCHEME_PERSONALITY,
    GUID_PROCESSOR_FREQUENCY_LIMIT, GUID_PROCESSOR_FREQUENCY_LIMIT_1,
    GUID_PROCESSOR_PERF_BOOST_MODE, GUID_PROCESSOR_SETTINGS_SUBGROUP,
    GUID_PROCESSOR_SHORT_THREAD_SCHEDULING_POLICY, GUID_PROCESSOR_THREAD_SCHEDULING_POLICY,
    GUID_TYPICAL_POWER_SAVINGS, NO_SUBGROUP_GUID,
};
use windows::core::{Error, GUID, Result};

const SUBGROUP: GUID = GUID_PROCESSOR_SETTINGS_SUBGROUP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Processor performance boost mode. 0 turns turbo off.
    Boost,
    /// Maximum processor frequency of efficiency class 0, in MHz, or 0 for none.
    MaxMhz0,
    /// Maximum processor frequency of efficiency class 1.
    MaxMhz1,
    /// Which cores long-running threads go to.
    Scheduling,
    /// Which cores short-running threads go to.
    ShortScheduling,
}

impl Setting {
    const fn guid(self) -> GUID {
        match self {
            Self::Boost => GUID_PROCESSOR_PERF_BOOST_MODE,
            Self::MaxMhz0 => GUID_PROCESSOR_FREQUENCY_LIMIT,
            Self::MaxMhz1 => GUID_PROCESSOR_FREQUENCY_LIMIT_1,
            Self::Scheduling => GUID_PROCESSOR_THREAD_SCHEDULING_POLICY,
            Self::ShortScheduling => GUID_PROCESSOR_SHORT_THREAD_SCHEDULING_POLICY,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan(GUID);

impl Plan {
    pub fn active() -> Result<Self> {
        let mut guid = std::ptr::null_mut();
        // SAFETY: Windows writes an allocated GUID pointer on success.
        unsafe { PowerGetActiveScheme(None, &raw mut guid) }.ok()?;
        // SAFETY: The GUID belongs to us until LocalFree. Copy it before freeing it.
        let plan = unsafe { guid.as_ref() }
            .copied()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        // SAFETY: PowerGetActiveScheme allocated this buffer with LocalAlloc.
        unsafe { LocalFree(Some(HLOCAL(guid.cast()))) };
        Ok(Self(plan))
    }

    fn read_ac(&self, subgroup: &GUID, setting: &GUID) -> Result<u32> {
        let mut value = 0;
        // SAFETY: All GUIDs live through the call and value is a writable DWORD.
        unsafe {
            PowerReadACValueIndex(
                None,
                Some(&raw const self.0),
                Some(subgroup),
                Some(setting),
                &raw mut value,
            )
        }
        .ok()?;
        Ok(value)
    }

    pub fn ac_value(&self, setting: Setting) -> Result<u32> {
        self.read_ac(&SUBGROUP, &setting.guid())
    }

    fn read(&self, setting: Setting) -> Result<(u32, u32)> {
        let guid = setting.guid();
        let ac = self.read_ac(&SUBGROUP, &guid)?;
        let mut dc = 0;
        // SAFETY: The scheme, subgroup and setting live through the call. dc holds one DWORD.
        let status = unsafe {
            PowerReadDCValueIndex(
                None,
                Some(&raw const self.0),
                Some(&SUBGROUP),
                Some(&raw const guid),
                &raw mut dc,
            )
        };
        WIN32_ERROR(status).ok()?;
        Ok((ac, dc))
    }

    pub fn default(&self, setting: Setting) -> Result<u32> {
        // A customised plan has its own GUID. Its personality identifies the built-in
        // plan whose defaults it inherits.
        let kind = self.read_ac(&NO_SUBGROUP_GUID, &GUID_POWERSCHEME_PERSONALITY)?;
        let mut value = 0;
        // SAFETY: The temporary GUIDs last through the call and value holds one DWORD.
        let status = unsafe {
            PowerReadACDefaultIndex(
                None,
                &personality(kind),
                Some(&SUBGROUP),
                &setting.guid(),
                &raw mut value,
            )
        };
        WIN32_ERROR(status).ok()?;
        Ok(value)
    }

    fn write(&self, setting: Setting, ac: u32, dc: u32) -> Result<()> {
        let guid = setting.guid();
        let scheme = &raw const self.0;
        // SAFETY: All three GUIDs remain valid until the call returns.
        unsafe { PowerWriteACValueIndex(None, scheme, Some(&SUBGROUP), Some(&raw const guid), ac) }
            .ok()?;
        // SAFETY: The same GUIDs are still live and Windows copies the value.
        let status = unsafe {
            PowerWriteDCValueIndex(None, scheme, Some(&SUBGROUP), Some(&raw const guid), dc)
        };
        WIN32_ERROR(status).ok()
    }

    fn activate(&self) -> Result<()> {
        // SAFETY: The plan owns the GUID for the duration of the call.
        unsafe { PowerSetActiveScheme(None, Some(&raw const self.0)) }.ok()
    }

    pub fn apply(&self, want: &[(Setting, u32)]) -> Result<usize> {
        let have = want
            .iter()
            .map(|&(setting, _)| self.read(setting))
            .collect::<Result<Vec<_>>>()?;
        let changes = differing(&have, want);
        for &(setting, value) in &changes {
            self.write(setting, value, value)?;
        }
        if !changes.is_empty() {
            self.activate()?;
        }
        Ok(changes.len())
    }
}

const fn personality(kind: u32) -> GUID {
    match kind {
        0 => GUID_MAX_POWER_SAVINGS,
        1 => GUID_MIN_POWER_SAVINGS,
        _ => GUID_TYPICAL_POWER_SAVINGS,
    }
}

fn differing(have: &[(u32, u32)], want: &[(Setting, u32)]) -> Vec<(Setting, u32)> {
    want.iter()
        .zip(have)
        .filter(|&(&(_, value), &(ac, dc))| ac != value || dc != value)
        .map(|(&wanted, _)| wanted)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_differing_values_are_written() {
        let want = [
            (Setting::Boost, 0),
            (Setting::MaxMhz0, 3000),
            (Setting::MaxMhz1, 0),
        ];
        // Boost differs on AC, MaxMhz0 only on battery, MaxMhz1 already matches.
        let have = [(2, 0), (3000, 0), (0, 0)];
        assert_eq!(
            differing(&have, &want),
            [(Setting::Boost, 0), (Setting::MaxMhz0, 3000)]
        );
        assert_eq!(differing(&[(0, 0), (3000, 3000), (0, 0)], &want), []);
    }

    #[test]
    fn plan_personality_selects_the_builtin_defaults() {
        assert_eq!(personality(0), GUID_MAX_POWER_SAVINGS);
        assert_eq!(personality(1), GUID_MIN_POWER_SAVINGS);
        assert_eq!(personality(2), GUID_TYPICAL_POWER_SAVINGS);
    }

    #[test]
    #[ignore = "changes the active power plan, then puts it back"]
    fn round_trip_on_the_active_plan() -> Result<()> {
        let plan = Plan::active()?;
        let before = plan.read(Setting::Boost)?;
        let probe = u32::from(before.0 == 0);

        // Defer the assertions until after restoring both values, even on a read error.
        let result = (|| -> Result<_> {
            let first = plan.apply(&[(Setting::Boost, probe)])?;
            let observed = plan.read(Setting::Boost)?;
            let second = plan.apply(&[(Setting::Boost, probe)])?;
            Ok((first, observed, second))
        })();
        plan.write(Setting::Boost, before.0, before.1)?;
        plan.activate()?;
        assert_eq!(plan.read(Setting::Boost)?, before);
        assert_eq!(result?, (1, (probe, probe), 0));
        Ok(())
    }
}
