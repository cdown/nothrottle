use std::io;
use std::path::PathBuf;

use windows::core::Result;

use crate::power::Setting;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub turbo: bool,
    // Clock limits are in MHz. Zero means unlimited.
    pub p_max_mhz: u32,
    // On a CPU with one efficiency class this applies to every core.
    pub e_max_mhz: u32,
    pub threads: u32,
}

// Values of SCHEDPOLICY and SHORTSCHEDPOLICY.
pub const AUTOMATIC: u32 = 5;
const ANY_CORE: u32 = 0;
const P_ONLY: u32 = 1;
const PREFER_P: u32 = 2;
const E_ONLY: u32 = 3;
const PREFER_E: u32 = 4;

const THREAD_NAMES: [(u32, &str); 6] = [
    (AUTOMATIC, "automatic"),
    (P_ONLY, "p-only"),
    (E_ONLY, "e-only"),
    (PREFER_P, "prefer-p"),
    (PREFER_E, "prefer-e"),
    (ANY_CORE, "any"),
];

impl Settings {
    pub fn read(hybrid: bool, read: impl Fn(Setting) -> Result<u32>) -> Result<Self> {
        let e_max_mhz = read(Setting::MaxMhz0)?;
        let (p_max_mhz, threads) = if hybrid {
            (read(Setting::MaxMhz1)?, read(Setting::Scheduling)?)
        } else {
            (e_max_mhz, AUTOMATIC)
        };
        Ok(Self {
            turbo: read(Setting::Boost)? != 0,
            p_max_mhz,
            e_max_mhz,
            threads,
        })
    }

    pub const fn for_cpu(mut self, hybrid: bool) -> Self {
        if !hybrid {
            self.p_max_mhz = self.e_max_mhz;
            self.threads = AUTOMATIC;
        }
        self
    }

    pub fn load(base: Self) -> Option<Self> {
        let text = std::fs::read_to_string(ini_path().ok()?).ok()?;
        Some(Self::from_ini(&text, base))
    }

    // A failed write must leave the previous file intact.
    pub fn save(self) -> io::Result<()> {
        let path = ini_path()?;
        let temporary = path.with_extension("ini.tmp");
        std::fs::write(&temporary, self.to_ini())?;
        std::fs::rename(&temporary, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
    }

    fn to_ini(self) -> String {
        let threads = THREAD_NAMES
            .iter()
            .find(|&&(policy, _)| policy == self.threads)
            .map_or_else(|| self.threads.to_string(), |(_, name)| name.to_string());
        let turbo = if self.turbo { "on" } else { "off" };
        format!(
            "; nothrottle applies these settings when the active power plan changes.\r\n\
             ; Clock limits are in MHz. Use 0 for no limit.\r\n\
             [nothrottle]\r\n\
             turbo = {turbo}\r\n\
             p_max_mhz = {}\r\n\
             e_max_mhz = {}\r\n\
             threads = {threads}\r\n",
            self.p_max_mhz, self.e_max_mhz,
        )
    }

    fn from_ini(text: &str, base: Self) -> Self {
        let mut settings = base;
        for line in text.lines().map(str::trim) {
            if line.starts_with([';', '#']) {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().to_ascii_lowercase();
            match key.trim().to_ascii_lowercase().as_str() {
                "turbo" => match value.as_str() {
                    "on" => settings.turbo = true,
                    "off" => settings.turbo = false,
                    _ => {}
                },
                "p_max_mhz" => settings.p_max_mhz = value.parse().unwrap_or(settings.p_max_mhz),
                "e_max_mhz" => settings.e_max_mhz = value.parse().unwrap_or(settings.e_max_mhz),
                "threads" => {
                    let named = THREAD_NAMES.iter().find(|(_, name)| *name == value);
                    let policy = named
                        .map(|&(policy, _)| policy)
                        .or_else(|| value.parse().ok());
                    if let Some(policy @ ANY_CORE..=AUTOMATIC) = policy {
                        settings.threads = policy;
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn plan_values(
        self,
        hybrid: bool,
        current_boost: u32,
        default_boost: impl FnOnce() -> Result<u32>,
    ) -> Result<Vec<(Setting, u32)>> {
        let mut values = vec![
            (
                Setting::Boost,
                boost_mode(self.turbo, current_boost, default_boost)?,
            ),
            (Setting::MaxMhz0, self.e_max_mhz),
        ];
        if hybrid {
            values.push((Setting::MaxMhz1, self.p_max_mhz));
            values.push((Setting::Scheduling, self.threads));
            values.push((Setting::ShortScheduling, self.threads));
        }
        Ok(values)
    }
}

fn ini_path() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("nothrottle.ini"))
}

fn boost_mode(turbo: bool, current: u32, default: impl FnOnce() -> Result<u32>) -> Result<u32> {
    match (turbo, current) {
        (false, _) => Ok(0),
        // If the default is Disabled too, use Enabled.
        (true, 0) => Ok(default()?.max(1)),
        (true, mode) => Ok(mode),
    }
}

// Keep an existing policy selectable even when the window doesn't normally offer it.
pub fn thread_choices(current: u32) -> Vec<u32> {
    let mut choices = vec![AUTOMATIC, P_ONLY, E_ONLY];
    if !choices.contains(&current) {
        choices.push(current);
    }
    choices
}

pub fn thread_label(policy: u32) -> String {
    match policy {
        AUTOMATIC => "Automatic".to_owned(),
        P_ONLY => "P-cores only".to_owned(),
        E_ONLY => "E-cores only".to_owned(),
        PREFER_P => "Prefer P-cores".to_owned(),
        PREFER_E => "Prefer E-cores".to_owned(),
        ANY_CORE => "Any core".to_owned(),
        other => format!("Policy {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn missing_default() -> Result<u32> {
        Err(windows::core::Error::from(
            windows::Win32::Foundation::E_FAIL,
        ))
    }

    #[test]
    fn turbo_off_does_not_need_the_default() -> Result<()> {
        assert_eq!(boost_mode(false, 2, missing_default)?, 0);
        assert_eq!(boost_mode(false, 0, missing_default)?, 0);
        Ok(())
    }

    #[test]
    fn turbo_uses_the_default_only_when_reenabling_boost() -> Result<()> {
        assert_eq!(boost_mode(true, 2, missing_default)?, 2);
        assert!(boost_mode(true, 0, missing_default).is_err());
        assert_eq!(boost_mode(true, 0, || Ok(2))?, 2);
        assert_eq!(boost_mode(true, 0, || Ok(0))?, 1);
        Ok(())
    }

    #[test]
    fn thread_choices_include_the_current_policy() {
        assert_eq!(thread_choices(AUTOMATIC), [AUTOMATIC, P_ONLY, E_ONLY]);
        assert_eq!(thread_choices(P_ONLY), [AUTOMATIC, P_ONLY, E_ONLY]);
        assert_eq!(
            thread_choices(PREFER_E),
            [AUTOMATIC, P_ONLY, E_ONLY, PREFER_E]
        );
        assert_eq!(thread_label(PREFER_E), "Prefer E-cores");
        assert_eq!(thread_label(9), "Policy 9");
    }

    const PLAN: Settings = Settings {
        turbo: true,
        p_max_mhz: 0,
        e_max_mhz: 0,
        threads: AUTOMATIC,
    };

    #[test]
    fn only_hybrid_plans_get_a_second_limit_and_scheduling_policy() -> Result<()> {
        let settings = Settings {
            turbo: false,
            p_max_mhz: 3600,
            e_max_mhz: 2500,
            threads: E_ONLY,
        };
        assert_eq!(
            settings.plan_values(false, 2, || Ok(2))?,
            [(Setting::Boost, 0), (Setting::MaxMhz0, 2500)]
        );
        assert_eq!(
            settings.plan_values(true, 2, || Ok(2))?,
            [
                (Setting::Boost, 0),
                (Setting::MaxMhz0, 2500),
                (Setting::MaxMhz1, 3600),
                (Setting::Scheduling, E_ONLY),
                (Setting::ShortScheduling, E_ONLY),
            ]
        );
        Ok(())
    }

    #[test]
    fn ini_round_trip() {
        let settings = Settings {
            turbo: false,
            p_max_mhz: 3600,
            e_max_mhz: 2500,
            threads: E_ONLY,
        };
        let ini = settings.to_ini();
        assert!(ini.lines().any(|line| line == "[nothrottle]"));
        assert!(ini.contains("threads = e-only"));
        assert_eq!(Settings::from_ini(&ini, PLAN), settings);
        let preferred = Settings {
            threads: PREFER_P,
            ..settings
        };
        assert_eq!(Settings::from_ini(&preferred.to_ini(), PLAN), preferred);
    }

    #[test]
    fn missing_and_invalid_entries_preserve_plan_values() {
        let ini = "[nothrottle]\n  E_MAX_MHZ=2000 \n; turbo = off\nturbo = maybe\nthreads = 9\n";
        assert_eq!(
            Settings::from_ini(ini, PLAN),
            Settings {
                e_max_mhz: 2000,
                ..PLAN
            }
        );
        assert_eq!(
            Settings::from_ini("threads = 1\np_max_mhz = fast", PLAN).threads,
            P_ONLY
        );
        assert_eq!(Settings::from_ini("", PLAN), PLAN);
    }

    #[test]
    fn single_class_reads_only_the_common_settings() -> Result<()> {
        let settings = Settings::read(false, |setting| match setting {
            Setting::Boost => Ok(0),
            Setting::MaxMhz0 => Ok(3000),
            other => panic!("unexpected query for {other:?} on a single-class CPU"),
        })?;
        assert_eq!(
            settings,
            Settings {
                turbo: false,
                p_max_mhz: 3000,
                e_max_mhz: 3000,
                threads: AUTOMATIC,
            }
        );
        Ok(())
    }

    #[test]
    fn hybrid_settings_keep_separate_clock_limits() -> Result<()> {
        let settings = Settings::read(true, |setting| match setting {
            Setting::Boost => Ok(2),
            Setting::MaxMhz0 => Ok(2400),
            Setting::MaxMhz1 => Ok(3100),
            Setting::Scheduling => Ok(PREFER_E),
            Setting::ShortScheduling => panic!("the window shows the long-running thread policy"),
        })?;
        assert_eq!(
            settings,
            Settings {
                turbo: true,
                p_max_mhz: 3100,
                e_max_mhz: 2400,
                threads: PREFER_E,
            }
        );
        Ok(())
    }

    #[test]
    fn one_kind_of_core_has_one_limit() {
        let ini = Settings {
            p_max_mhz: 3000,
            e_max_mhz: 2000,
            threads: P_ONLY,
            ..PLAN
        };
        let fitted = ini.for_cpu(false);
        assert_eq!((fitted.p_max_mhz, fitted.e_max_mhz), (2000, 2000));
        assert_eq!(fitted.threads, AUTOMATIC);
        assert_eq!(ini.for_cpu(true), ini);
    }
}
