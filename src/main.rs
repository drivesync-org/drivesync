//! Native DriveSync desktop application entry point.
mod application;
mod client;
mod core;
mod service;
mod services;
mod ui;
fn main() -> adw::gtk::glib::ExitCode {
    if std::env::args().nth(1).as_deref() == Some(service::SERVICE_ARGUMENT) {
        service::run()
    } else {
        application::run()
    }
}

#[cfg(test)]
mod screenshots;
