//! Coalesced background permission requests with native portal transport.
mod portal;
use adw::gtk::glib;
pub(crate) use portal::publish_status;
use portal::request_portal;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Grant {
    pub background: bool,
    pub autostart: bool,
}
/// Session-start registration requested from the portal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Startup {
    pub autostart: bool,
    /// Starts without presenting the window; only meaningful with `autostart`.
    pub hidden: bool,
}
impl Startup {
    pub(crate) fn stored() -> Self {
        let preferences = crate::services::preferences::Preferences::load();
        Self {
            autostart: preferences.autostart,
            hidden: preferences.start_in_background,
        }
    }
}
type Reply = Rc<Cell<Option<Grant>>>;
thread_local! { static WAITERS: RefCell<Option<Vec<Reply>>> = const { RefCell::new(None) }; }

pub(crate) async fn request() -> Grant {
    let reply = Rc::new(Cell::new(None));
    let leader = WAITERS.with(|waiters| {
        let mut waiters = waiters.borrow_mut();
        if let Some(waiters) = waiters.as_mut() {
            waiters.push(reply.clone());
            false
        } else {
            *waiters = Some(vec![reply.clone()]);
            true
        }
    });
    if leader {
        // A preference changed while a request was in flight must still reach
        // the portal; repeat until the answered request matches the stored choice.
        let mut startup = Startup::stored();
        let mut grant = request_portal(startup).await;
        while Startup::stored() != startup {
            startup = Startup::stored();
            grant = request_portal(startup).await;
        }
        WAITERS.with(|waiters| {
            for reply in waiters.borrow_mut().take().unwrap_or_default() {
                reply.set(Some(grant));
            }
        });
    }
    loop {
        if let Some(grant) = reply.get() {
            return grant;
        }
        glib::timeout_future(Duration::from_millis(50)).await;
    }
}

#[cfg(test)]
mod tests;
