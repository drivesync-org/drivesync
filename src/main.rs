//! Native DriveSync desktop application entry point.
mod application;
mod client;
mod core;
mod service;
mod services;
mod ui;
fn main() -> adw::gtk::glib::ExitCode {
    // Session startup used `--background` before the service existed; both start
    // only the service. Every other launch is the windowed interface.
    match std::env::args().nth(1).as_deref() {
        Some(service::SERVICE_ARGUMENT | "--background") => service::run(),
        _ => {
            let mut arguments: Vec<String> = std::env::args().collect();
            if service::demo_requested(&mut arguments) {
                service::enter_demo();
                return service::run_demo();
            }
            application::run(arguments)
        }
    }
}

#[cfg(test)]
mod screenshots;
