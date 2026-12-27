#![forbid(unsafe_code)]

use std::fmt;
use std::ops::{Add, Sub};
use std::str::FromStr;

use lunette::{
    App, Button, CheckBox, ComboBox, Form, Icon, Instance, LayoutNode, NumberBox, NumberBoxValue,
    TrayIcon, Ui, Window, WindowBuilder, column, row, spacer,
};

use crate::settings::{self, Settings};
use crate::system::System;

pub const SHOW: u32 = 1;
pub const EXIT: u32 = 2;

const PLAN_CONFLICT: &str = "The power plan keeps changing. nothrottle has stopped applying \
                             nothrottle.ini. Choose Apply to try again.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    Edited,
    Defaults,
    Apply,
    Startup,
    PlanChanged,
    Show,
    Hide,
    Exit,
}

pub fn window(instance: Instance) -> WindowBuilder<Msg> {
    Window::builder("nothrottle")
        .icon(Icon::from_resource(1))
        .single_instance(instance, |code| match code {
            EXIT => Msg::Exit,
            _ => Msg::Show,
        })
        .on_close_request(Msg::Hide)
        .on_minimise(Msg::Hide)
        .tray_icon(
            TrayIcon::new("nothrottle")
                .on_click(Msg::Show)
                .menu_item("E&xit", Msg::Exit),
        )
        .on_power_plan_change(Msg::PlanChanged)
        .trim_memory_when_hidden()
}

pub struct SettingsWindow<S> {
    system: S,
    turbo: CheckBox,
    p_clock: Option<Limit>,
    // The same control sets the only limit on a CPU with one class.
    e_clock: Limit,
    threads: Option<ComboBox<u32>>,
    startup: CheckBox,
    defaults: Button,
    apply: Button,
    applied: Option<Settings>,
    // A plan notification after a failed save mustn't undo Apply with the old file.
    unsaved: Option<Settings>,
    restores: Restores,
}

impl<S: System> SettingsWindow<S> {
    pub fn new(ui: &Ui<Msg>, system: S) -> Self {
        let hybrid = system.is_hybrid();
        let mut app = Self {
            turbo: ui.check_box("T&urbo boost").on_change(Msg::Edited),
            p_clock: hybrid.then(|| Limit::new(ui, "Limit &P-cores to")),
            e_clock: Limit::new(
                ui,
                if hybrid {
                    "Limit &E-cores to"
                } else {
                    "Limit the &clock to"
                },
            ),
            threads: hybrid.then(|| ui.combo_box().on_change(Msg::Edited)),
            startup: ui.check_box("&Start with Windows").on_change(Msg::Startup),
            defaults: ui.button("&Defaults").on_click(Msg::Defaults),
            apply: ui.button("Apply").activate_on_enter().on_click(Msg::Apply),
            system,
            applied: None,
            unsaved: None,
            restores: Restores::default(),
        };

        app.apply.set_enabled(false);
        app.reload(ui.window());
        app
    }

    fn reload(&mut self, window: &Window<Msg>) {
        self.startup.set_checked(self.system.starts_with_windows());
        match self.system.current() {
            Ok(current) => {
                self.applied = Some(current);
                let hybrid = self.system.is_hybrid();
                let saved = self.unsaved.or_else(|| self.system.saved(current));
                self.show(&saved.map_or(current, |s| s.for_cpu(hybrid)));
            }
            Err(e) => warn(window, &format!("Can't read the power plan. {e}")),
        }
    }

    // An enabled limit with an empty or invalid field disables Apply.
    fn controls(&self) -> Option<Settings> {
        let e_max = self.e_clock.mhz()?;
        Some(Settings {
            turbo: self.turbo.is_checked(),
            p_max_mhz: match &self.p_clock {
                Some(p_clock) => p_clock.mhz()?,
                None => e_max,
            },
            e_max_mhz: e_max,
            threads: self
                .threads
                .as_ref()
                .and_then(ComboBox::value)
                .unwrap_or(settings::AUTOMATIC),
        })
    }

    fn show(&self, settings: &Settings) {
        self.turbo.set_checked(settings.turbo);
        if let Some(p_clock) = &self.p_clock {
            p_clock.show(settings.p_max_mhz);
        }
        self.e_clock.show(settings.e_max_mhz);
        if let Some(threads) = &self.threads {
            let choices = settings::thread_choices(settings.threads)
                .into_iter()
                .map(|t| (t, settings::thread_label(t)));
            threads.set_items(choices);
            threads.select(&settings.threads);
        }
        self.refresh();
    }

    fn refresh(&self) {
        for limit in self.p_clock.iter().chain([&self.e_clock]) {
            limit.ghz.set_enabled(limit.on.is_checked());
        }
        let can_apply = self.controls().is_some_and(|settings| {
            self.restores.paused || self.unsaved.is_some() || self.applied != Some(settings)
        });
        self.apply.set_enabled(can_apply);
    }

    fn defaults(&self, window: &Window<Msg>) {
        match self.system.defaults() {
            Ok(settings) => self.show(&settings),
            Err(e) => warn(window, &format!("Can't read the plan defaults. {e}")),
        }
    }

    fn update_startup(&self, window: &Window<Msg>) {
        if let Err(e) = self.system.set_startup(self.startup.is_checked()) {
            warn(
                window,
                &format!("Can't update the Windows startup entry. {e}"),
            );
        }
        self.startup.set_checked(self.system.starts_with_windows());
    }

    fn reapply(&mut self, window: &Window<Msg>) {
        if self.unsaved.is_some() {
            return;
        }
        if self.restores.paused {
            if window.is_visible() {
                self.reload(window);
            }
            return;
        }
        let current = match self.system.current() {
            Ok(current) => current,
            Err(err) => {
                warn(window, &format!("Can't read the power plan. {err}"));
                return;
            }
        };
        let saved = self.system.saved(current);
        let want = saved.map_or(current, |s| s.for_cpu(self.system.is_hybrid()));
        if want == current {
            // Windows can notify us about our own writes. Don't discard edits in progress.
            let editing = self.controls() != self.applied;
            self.applied = Some(current);
            if editing {
                self.refresh();
            } else {
                self.show(&current);
            }
            return;
        }
        match self.system.apply(want) {
            Ok(false) => self.reload(window),
            Ok(true) => {
                self.restores.record(self.system.uptime_ms());
                if self.restores.paused {
                    self.refresh();
                    warn(window, PLAN_CONFLICT);
                } else if window.is_visible() {
                    self.reload(window);
                }
            }
            Err(e) => warn(window, &format!("Can't apply nothrottle.ini. {e}")),
        }
    }

    fn apply(&mut self, window: &Window<Msg>) {
        let Some(want) = self.controls() else {
            return;
        };

        if let Err(err) = self.system.apply(want) {
            warn(window, &format!("Can't update the power plan. {err}"));
            return;
        }
        self.restores = Restores::default();
        self.applied = Some(want);
        self.unsaved = None;
        if let Err(err) = self.system.save(want) {
            self.unsaved = Some(want);
            warn(
                window,
                &format!(
                    "Settings applied. Couldn't save nothrottle.ini. {err}\n\n\
                     Choose Apply to retry."
                ),
            );
        }
        self.refresh();
    }
}

impl<S: System> App for SettingsWindow<S> {
    type Message = Msg;

    fn layout(&self) -> LayoutNode {
        let ghz = |limit: &Limit| row![&limit.ghz, "GHz"];
        column![
            &self.turbo,
            Form::new()
                .field(
                    self.p_clock.as_ref().map(|p_clock| &p_clock.on),
                    self.p_clock.as_ref().map(ghz),
                )
                .field(&self.e_clock.on, ghz(&self.e_clock))
                .field("&Threads", &self.threads),
            &self.startup,
            row![spacer(), &self.defaults, &self.apply],
        ]
    }

    fn handle_message(&mut self, message: Msg, window: &Window<Msg>) {
        match message {
            Msg::Edited => self.refresh(),
            Msg::Defaults => self.defaults(window),
            Msg::Apply => self.apply(window),
            Msg::Startup => self.update_startup(window),
            Msg::PlanChanged => self.reapply(window),
            Msg::Show => {
                self.reload(window);
                window.show();
            }
            Msg::Hide => window.hide(),
            Msg::Exit => window.destroy(),
        }
    }
}

fn warn(window: &Window<Msg>, text: &str) {
    window.alert(text).warning().show();
}

struct Limit {
    on: CheckBox,
    ghz: NumberBox<Clock>,
}

impl Limit {
    fn new(ui: &Ui<Msg>, text: &str) -> Self {
        Self {
            on: ui.check_box(text).on_change(Msg::Edited),
            ghz: ui
                .spin_box(Clock(800)..=Clock(6500), Clock(100))
                .on_change(Msg::Edited),
        }
    }

    fn mhz(&self) -> Option<u32> {
        if !self.on.is_checked() {
            return Some(0);
        }
        self.ghz.value().map(|ghz| ghz.0).filter(|&mhz| mhz > 0)
    }

    fn show(&self, mhz: u32) {
        self.on.set_checked(mhz != 0);
        if mhz != 0 {
            self.ghz.set_value(Clock(mhz));
        }
    }
}

// Store MHz as an integer so typing and stepping in GHz agree to the last MHz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Clock(u32);

impl Add for Clock {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Sub for Clock {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

impl NumberBoxValue for Clock {
    const DIGITS_ONLY: bool = false;
}

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mhz = format!("{:03}", self.0 % 1000);
        let (tenths, rest) = mhz.split_at(1);
        write!(
            f,
            "{}.{tenths}{}",
            self.0 / 1000,
            rest.trim_end_matches('0')
        )
    }
}

impl FromStr for Clock {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (whole, mhz) = text.split_once('.').unwrap_or((text, ""));
        if mhz.len() > 3 || !mhz.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        let whole: u32 = whole.parse().map_err(drop)?;
        let mhz: u32 = format!("{mhz:0<3}").parse().map_err(drop)?;
        (whole.checked_mul(1000))
            .and_then(|whole| whole.checked_add(mhz))
            .map(Clock)
            .ok_or(())
    }
}

// Another program may be undoing our changes. Stop on the fourth restore
// in ten seconds and let the user decide when to resume.
#[derive(Default)]
struct Restores {
    previous_ms: [Option<u64>; 3],
    paused: bool,
}

impl Restores {
    fn record(&mut self, now_ms: u64) {
        let [oldest, second, third] = self.previous_ms;
        self.previous_ms = [second, third, Some(now_ms)];
        self.paused = oldest.is_some_and(|then| now_ms - then < 10_000);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use lunette::InstanceClaim;
    use lunette::testing::{Harness, Key};

    use super::*;

    #[derive(Clone)]
    struct TestSystem(Rc<RefCell<State>>);

    struct State {
        hybrid: bool,
        plan: Settings,
        defaults: Settings,
        ini: Option<Settings>,
        starts_with_windows: bool,
        uptime_ms: u64,
        applied: Vec<Settings>,
        broken: Option<&'static str>,
        save_error: Option<&'static str>,
    }

    const BALANCED: Settings = Settings {
        turbo: true,
        p_max_mhz: 0,
        e_max_mhz: 0,
        threads: settings::AUTOMATIC,
    };

    const COOL: Settings = Settings {
        turbo: false,
        p_max_mhz: 3600,
        e_max_mhz: 2500,
        threads: settings::AUTOMATIC,
    };

    impl TestSystem {
        fn new(ini: Option<Settings>) -> Self {
            Self(Rc::new(RefCell::new(State {
                hybrid: true,
                plan: BALANCED,
                defaults: BALANCED,
                ini,
                starts_with_windows: false,
                uptime_ms: 60_000,
                applied: Vec::new(),
                broken: None,
                save_error: None,
            })))
        }

        fn with(&self, change: impl FnOnce(&mut State)) {
            change(&mut self.0.borrow_mut());
        }

        fn get<T>(&self, look: impl FnOnce(&State) -> T) -> T {
            look(&self.0.borrow())
        }

        fn working(&self) -> Result<(), String> {
            self.get(|machine| machine.broken.map_or(Ok(()), |why| Err(why.to_owned())))
        }
    }

    impl System for TestSystem {
        fn is_hybrid(&self) -> bool {
            self.get(|machine| machine.hybrid)
        }

        fn current(&self) -> Result<Settings, String> {
            self.working()?;
            Ok(self.get(|machine| machine.plan))
        }

        fn defaults(&self) -> Result<Settings, String> {
            self.working()?;
            Ok(self.get(|machine| machine.defaults))
        }

        fn apply(&self, settings: Settings) -> Result<bool, String> {
            self.working()?;
            let mut machine = self.0.borrow_mut();
            machine.applied.push(settings);
            Ok(std::mem::replace(&mut machine.plan, settings) != settings)
        }

        fn saved(&self, _: Settings) -> Option<Settings> {
            self.get(|machine| machine.ini)
        }

        fn save(&self, settings: Settings) -> Result<(), String> {
            if let Some(err) = self.get(|machine| machine.save_error) {
                return Err(err.to_owned());
            }
            self.with(|machine| machine.ini = Some(settings));
            Ok(())
        }

        fn starts_with_windows(&self) -> bool {
            self.get(|machine| machine.starts_with_windows)
        }

        fn set_startup(&self, enabled: bool) -> Result<(), String> {
            self.with(|machine| machine.starts_with_windows = enabled);
            Ok(())
        }

        fn uptime_ms(&self) -> u64 {
            self.get(|machine| machine.uptime_ms)
        }
    }

    fn claim_instance() -> (String, Instance) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "nothrottle-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let InstanceClaim::Acquired(instance) = Instance::claim(&name) else {
            panic!("couldn't claim test instance {name}");
        };
        (name, instance)
    }

    fn start(system: &TestSystem) -> Harness<SettingsWindow<TestSystem>> {
        let system = system.clone();
        Harness::start(window(claim_instance().1), |ui| {
            SettingsWindow::new(ui, system)
        })
    }

    #[track_caller]
    fn controls(harness: &Harness<SettingsWindow<TestSystem>>) -> Settings {
        harness
            .app()
            .controls()
            .expect("BUG: expected valid clock limits in the test window")
    }

    #[test]
    fn startup_applies_and_shows_saved_settings() {
        let system = TestSystem::new(Some(COOL));
        let harness = start(&system);
        assert_eq!(system.get(|machine| machine.applied.clone()), [COOL]);
        assert_eq!(controls(&harness), COOL);
        assert!(!harness.is_checked("Turbo boost"));
        assert!(harness.is_checked("Limit P-cores to"));
        assert!(!harness.is_enabled("Apply"), "nothing left to apply");
    }

    #[test]
    fn startup_without_an_ini_preserves_the_plan() {
        let system = TestSystem::new(None);
        let harness = start(&system);
        assert!(system.get(|machine| machine.applied.is_empty()));
        assert_eq!(controls(&harness), BALANCED);
        assert!(harness.is_checked("Turbo boost"));
        assert!(!harness.is_checked("Limit E-cores to"));
    }

    #[test]
    fn apply_requires_a_valid_change() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        assert!(!harness.is_enabled("Apply"));
        harness.click("Limit E-cores to");
        assert!(!harness.is_enabled("Apply"), "no clock typed yet");
        harness.type_text("Limit E-cores to", "2.5");
        assert!(harness.is_enabled("Apply"));
        harness.click("Limit E-cores to");
        assert!(!harness.is_enabled("Apply"), "reverted to the active limit");

        harness.click("Turbo boost");
        harness.click("Limit P-cores to");
        harness.type_text("Limit P-cores to", "3.6");
        harness.click("Limit E-cores to");
        harness.click("Apply");
        assert_eq!(system.get(|machine| machine.plan), COOL);
        assert_eq!(system.get(|machine| machine.ini), Some(COOL), "saved");
        assert!(!harness.is_enabled("Apply"));
    }

    #[test]
    fn enter_applies_the_selected_policy() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        harness.select_option("Threads", "E-cores only");
        harness.press(Key::Enter);
        assert_eq!(system.get(|machine| machine.plan.threads), 3);
    }

    #[test]
    fn defaults_wait_for_apply() {
        let system = TestSystem::new(Some(COOL));
        let mut harness = start(&system);
        harness.click("Defaults");
        assert_eq!(controls(&harness), BALANCED);
        assert_eq!(system.get(|machine| machine.plan), COOL);
        assert!(harness.is_enabled("Apply"));
    }

    #[test]
    fn start_with_windows_takes_effect_at_once() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        harness.click("Start with Windows");
        assert!(system.get(|machine| machine.starts_with_windows));
        assert!(
            !harness.is_enabled("Apply"),
            "startup is independent of the plan"
        );
        harness.click("Start with Windows");
        assert!(!system.get(|machine| machine.starts_with_windows));
    }

    #[test]
    fn close_minimise_and_escape_hide_the_window() {
        let mut harness = start(&TestSystem::new(None));
        harness.window().request_close();
        harness.run_until_idle();
        assert!(!harness.window().is_visible());
        harness.click_tray_icon();
        assert!(harness.window().is_visible());
        harness.minimise();
        assert!(!harness.window().is_visible());
        harness.click_tray_icon();
        harness.press(Key::Escape);
        assert!(!harness.window().is_visible());
        assert!(harness.window().is_open());
    }

    #[test]
    fn reopening_discards_unapplied_edits() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        harness.click("Limit E-cores to");
        harness.type_text("Limit E-cores to", "2.5");
        harness.press(Key::Escape);
        system.with(|machine| machine.plan.turbo = false);
        harness.click_tray_icon();
        assert_eq!(
            controls(&harness),
            Settings {
                turbo: false,
                ..BALANCED
            },
            "the window should reflect the active plan"
        );
    }

    #[test]
    fn tray_exit_destroys_the_window() {
        let mut harness = start(&TestSystem::new(None));
        harness.select_tray_item("Exit");
        assert!(!harness.window().is_open());
    }

    #[test]
    fn second_instance_can_show_or_quit_the_first() {
        let system = TestSystem::new(None);
        let (name, instance) = claim_instance();
        let mut harness = Harness::start(window(instance).visible(false), |ui| {
            SettingsWindow::new(ui, system)
        });
        let InstanceClaim::Unavailable(second) = Instance::claim(&name) else {
            panic!("second instance acquired {name} while the first was open");
        };
        assert!(second.post_request(SHOW));
        harness.run_until_idle();
        assert!(harness.window().is_visible());
        assert!(second.post_request(EXIT));
        harness.run_until_idle();
        assert!(!harness.window().is_open());
    }

    fn switch_to_balanced(
        system: &TestSystem,
        harness: &mut Harness<SettingsWindow<TestSystem>>,
        seconds: u64,
    ) {
        system.with(|machine| {
            machine.plan = BALANCED;
            machine.uptime_ms += seconds * 1000;
        });
        harness.window().post_message(Msg::PlanChanged);
        harness.run_until_idle();
    }

    #[test]
    fn switching_plans_without_an_ini_refreshes_the_window() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        system.with(|state| state.plan = COOL);
        harness.window().post_message(Msg::PlanChanged);
        harness.run_until_idle();
        assert_eq!(controls(&harness), COOL);
        assert!(!harness.is_enabled("Apply"));

        harness.click("Turbo boost");
        harness.window().post_message(Msg::PlanChanged);
        harness.run_until_idle();
        assert!(harness.is_checked("Turbo boost"));
        assert!(harness.is_enabled("Apply"));
        assert_eq!(system.get(|state| state.applied.clone()), []);
    }

    #[test]
    fn plan_changes_restore_saved_settings() {
        let system = TestSystem::new(Some(COOL));
        let mut harness = start(&system);
        for _ in 0..5 {
            switch_to_balanced(&system, &mut harness, 30);
        }
        assert_eq!(system.get(|machine| machine.applied.len()), 6);
        assert_eq!(system.get(|machine| machine.plan), COOL);
        assert_eq!(harness.prompts(), []);
    }

    #[test]
    fn repeated_plan_changes_pause_restores_until_apply() {
        let system = TestSystem::new(Some(COOL));
        let mut harness = start(&system);
        harness.answer_prompts(|_| Some("OK".to_owned()));

        for _ in 0..3 {
            switch_to_balanced(&system, &mut harness, 1);
        }
        let prompts = harness.prompts();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].text, PLAN_CONFLICT);
        assert_eq!(prompts[0].title, "nothrottle");
        assert!(harness.is_enabled("Apply"), "the warning offers a retry");

        switch_to_balanced(&system, &mut harness, 1);
        assert_eq!(
            system.get(|machine| machine.applied.len()),
            4,
            "automatic updates should be paused"
        );
        assert_eq!(system.get(|machine| machine.plan), BALANCED);
        assert!(
            harness.is_enabled("Apply"),
            "the active plan differs from nothrottle.ini"
        );

        harness.click("Apply");
        switch_to_balanced(&system, &mut harness, 1);
        assert_eq!(system.get(|machine| machine.plan), COOL);
        assert_eq!(system.get(|machine| machine.applied.len()), 6);
    }

    #[test]
    fn failed_retry_keeps_automatic_updates_paused() {
        let system = TestSystem::new(Some(COOL));
        let mut harness = start(&system);
        harness.answer_prompts(|_| Some("OK".to_owned()));
        for _ in 0..3 {
            switch_to_balanced(&system, &mut harness, 1);
        }
        harness.press(Key::Escape);
        harness.click_tray_icon();
        assert!(harness.is_enabled("Apply"));
        system.with(|machine| machine.broken = Some("Access denied."));
        harness.click("Apply");
        system.with(|machine| machine.broken = None);
        switch_to_balanced(&system, &mut harness, 1);
        assert_eq!(system.get(|machine| machine.plan), BALANCED);
        harness.click("Apply");
        assert_eq!(system.get(|machine| machine.plan), COOL);
        assert!(!harness.is_enabled("Apply"));
    }

    #[test]
    fn a_failed_save_does_not_undo_apply() {
        let system = TestSystem::new(Some(BALANCED));
        let mut harness = start(&system);
        harness.answer_prompts(|_| Some("OK".to_owned()));
        system.with(|machine| machine.save_error = Some("Access denied."));
        harness.click("Turbo boost");
        harness.click("Apply");
        assert!(harness.prompts()[0].text.contains("nothrottle.ini"));
        harness.window().post_message(Msg::PlanChanged);
        harness.run_until_idle();
        assert!(!system.get(|machine| machine.plan.turbo));
        assert_eq!(system.get(|machine| machine.ini), Some(BALANCED));
        harness.press(Key::Escape);
        harness.click_tray_icon();
        assert!(!harness.is_checked("Turbo boost"));
        assert!(harness.is_enabled("Apply"));
        system.with(|machine| machine.save_error = None);
        harness.click("Apply");
        assert_eq!(system.get(|machine| machine.ini), Some(controls(&harness)));
        assert!(!harness.is_enabled("Apply"));
    }

    #[test]
    fn plan_errors_identify_the_failed_operation() {
        let system = TestSystem::new(None);
        let mut harness = start(&system);
        harness.answer_prompts(|_| Some("OK".to_owned()));
        system.with(|machine| machine.broken = Some("Access is denied."));
        harness.click("Defaults");
        harness.click("Turbo boost");
        harness.click("Apply");
        let errors: Vec<String> = harness
            .prompts()
            .into_iter()
            .map(|prompt| prompt.text)
            .collect();
        assert_eq!(
            errors,
            [
                "Can't read the plan defaults. Access is denied.",
                "Can't update the power plan. Access is denied.",
            ]
        );
        assert!(harness.is_enabled("Apply"));
    }

    #[test]
    fn one_class_uses_a_single_clock_limit() {
        let system = TestSystem::new(None);
        system.with(|machine| machine.hybrid = false);
        let mut harness = start(&system);
        harness.click("Limit the clock to");
        harness.type_text("Limit the clock to", "3");
        harness.click("Apply");
        assert_eq!(
            system.get(|machine| machine.plan),
            Settings {
                p_max_mhz: 3000,
                e_max_mhz: 3000,
                ..BALANCED
            }
        );
    }

    #[test]
    fn arrow_keys_change_the_limit_by_100_mhz() {
        let system = TestSystem::new(Some(COOL));
        let mut harness = start(&system);

        harness.type_text("Limit E-cores to", "");
        harness.press(Key::Up);
        assert_eq!(controls(&harness).e_max_mhz, 2600);
        harness.press(Key::Down);
        harness.press(Key::Down);
        assert_eq!(controls(&harness).e_max_mhz, 2400);
        assert!(harness.is_enabled("Apply"));
    }

    #[test]
    fn clocks_are_written_and_read_in_ghz() {
        assert_eq!(Clock(3600).to_string(), "3.6");
        assert_eq!(Clock(3550).to_string(), "3.55");
        assert_eq!(Clock(3000).to_string(), "3.0");
        assert_eq!(Clock(3005).to_string(), "3.005");
        assert_eq!(Clock(800).to_string(), "0.8");
        assert_eq!("3.6".parse(), Ok(Clock(3600)));
        assert_eq!("3.125".parse(), Ok(Clock(3125)));
        assert_eq!("4".parse(), Ok(Clock(4000)));
        for text in ["", "x", ".5", "3.1234", "3.x", "-1", "5000000"] {
            assert_eq!(text.parse::<Clock>(), Err(()), "{text:?}");
        }
    }

    #[test]
    fn both_layouts_fit_at_96_to_192_dpi() {
        for hybrid in [true, false] {
            let system = TestSystem::new(None);
            system.with(|machine| machine.hybrid = hybrid);
            let mut harness = start(&system);
            for dpi in [120, 144, 192, 96] {
                harness.set_dpi(dpi);
            }
        }
    }

    #[test]
    fn four_restores_in_ten_seconds_pause_updates() {
        let mut restores = Restores::default();
        for now in [0, 2_000, 3_000] {
            restores.record(now);
            assert!(!restores.paused);
        }
        restores.record(9_999);
        assert!(restores.paused);
    }

    #[test]
    fn infrequent_restores_keep_updates_enabled() {
        let mut restores = Restores::default();
        for now in [0, 1_000, 2_000, 10_000, 11_000] {
            restores.record(now);
            assert!(!restores.paused);
        }
    }
}
