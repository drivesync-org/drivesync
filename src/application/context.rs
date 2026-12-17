//! GTK-owned shared application state.
use crate::client::EngineClient;
use drivesync_engine::GoogleSignInId;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
/// GTK-owned handles, containing no authorization material.
#[derive(Clone, Default)]
pub(crate) struct Context {
    pub initializing: Rc<Cell<bool>>,
    pub engine: Rc<RefCell<Option<EngineClient>>>,
    pub navigation_generation: Rc<Cell<u64>>,
    pub pending: Rc<RefCell<Option<GoogleSignInId>>>,
    pub desktop: crate::services::desktop_integration::Slot,
}
