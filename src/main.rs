//! Control CPU clocks, turbo boost and thread scheduling through Windows power plans.

#![windows_subsystem = "windows"]

mod hooks;
mod power;
mod settings;
mod startup;
mod system;
mod ui;

use lunette::{Instance, InstanceClaim};

use crate::system::Machine;
use crate::ui::SettingsWindow;

const INSTANCE: &str = "nothrottle-4f8a1c2e";

fn main() -> lunette::Result<()> {
    hooks::disable_global_hooks();
    let has_arg = |name: &str| {
        std::env::args_os()
            .skip(1)
            .any(|arg| arg.eq_ignore_ascii_case(name))
    };
    let hidden = has_arg("--tray");
    let exit = has_arg("--exit");

    match Instance::claim(INSTANCE) {
        InstanceClaim::Unavailable(running) => {
            if exit {
                running.post_request(ui::EXIT);
            } else if !hidden {
                running.post_request(ui::SHOW);
            }
            Ok(())
        }
        InstanceClaim::Acquired(_) if exit => Ok(()),
        InstanceClaim::Acquired(instance) => ui::window(instance)
            .visible(!hidden)
            .run(|ui| SettingsWindow::new(ui, Machine::new()))
            .map(drop),
    }
}
