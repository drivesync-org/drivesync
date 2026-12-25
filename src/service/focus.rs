//! Passes the focus of the application that activated a file on to the one that opens it.
//!
//! The desktop keeps a window that nobody asked for in the background and announces it as ready
//! instead. An activation token proves the request, but the service has no window or display to
//! use it, and GIO reads it only from a launch context of a toolkit.
use adw::{
    gtk::{gio, glib},
    prelude::*,
    subclass::prelude::*,
};
use gio::ffi;
use glib::translate::{from_glib_none, ToGlibPtr};
use std::cell::RefCell;

mod application {
    use super::*;

    #[derive(Default)]
    pub struct ServiceApplication {
        pub(super) token: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ServiceApplication {
        const NAME: &'static str = "DriveSyncServiceApplication";
        type Type = super::ServiceApplication;
        type ParentType = gio::Application;
    }

    impl ObjectImpl for ServiceApplication {}

    impl ApplicationImpl for ServiceApplication {
        fn before_emit(&self, platform_data: &glib::Variant) {
            let data = glib::VariantDict::new(Some(platform_data));
            self.token.replace(
                ["activation-token", "desktop-startup-id"]
                    .iter()
                    .find_map(|key| data.lookup::<String>(key).ok().flatten())
                    .filter(|token| !token.is_empty()),
            );
            self.parent_before_emit(platform_data);
        }

        fn after_emit(&self, platform_data: &glib::Variant) {
            self.parent_after_emit(platform_data);
            self.token.take();
        }
    }
}

glib::wrapper! {
    /// The application of the service, which knows the token of the request being handled.
    pub struct ServiceApplication(ObjectSubclass<application::ServiceApplication>)
        @extends gio::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl ServiceApplication {
    pub(super) fn new(id: &str, flags: gio::ApplicationFlags) -> Self {
        glib::Object::builder()
            .property("application-id", id)
            .property("flags", flags)
            .build()
    }
}

/// Token of the request that `app` is handling now.
pub(super) fn token(app: &gio::Application) -> Option<String> {
    app.downcast_ref::<ServiceApplication>()
        .and_then(|app| app.imp().token.borrow().clone())
}

/// Launch context for the files of the request that `app` is handling now.
pub(super) fn context(app: &gio::Application) -> gio::AppLaunchContext {
    let context: LaunchContext = glib::Object::new();
    context.imp().token.replace(token(app));
    context.upcast()
}

mod launch {
    use super::*;

    #[derive(Default)]
    pub struct LaunchContext {
        pub(super) token: RefCell<Option<String>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LaunchContext {
        const NAME: &'static str = "DriveSyncLaunchContext";
        type Type = super::LaunchContext;
        type ParentType = gio::AppLaunchContext;
    }

    impl ObjectImpl for LaunchContext {}
}

glib::wrapper! {
    pub struct LaunchContext(ObjectSubclass<launch::LaunchContext>)
        @extends gio::AppLaunchContext;
}

// SAFETY: the class structure of the parent is the one GIO declares, and the only function
// replaced has its signature. The bindings offer no safe way to replace it.
unsafe impl IsSubclassable<launch::LaunchContext> for gio::AppLaunchContext {
    fn class_init(class: &mut glib::Class<Self>) {
        Self::parent_class_init::<launch::LaunchContext>(class);
        class.as_mut().get_startup_notify_id = Some(startup_notify_id);
    }
}

/// The caller frees the returned text.
unsafe extern "C" fn startup_notify_id(
    context: *mut ffi::GAppLaunchContext,
    _: *mut ffi::GAppInfo,
    _: *mut glib::ffi::GList,
) -> *mut std::ffi::c_char {
    let context: gio::AppLaunchContext = from_glib_none(context);
    context
        .downcast_ref::<LaunchContext>()
        .and_then(|context| context.imp().token.borrow().clone())
        .to_glib_full()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_carries_the_token_of_its_own_request() {
        let app = ServiceApplication::new("com.example.Focus", gio::ApplicationFlags::HANDLES_OPEN);
        let opened =
            gio::AppInfo::create_from_commandline("true", None, gio::AppInfoCreateFlags::NONE)
                .unwrap();
        let token = |context: &gio::AppLaunchContext| {
            context
                .startup_notify_id(Some(&opened), &[])
                .map(String::from)
        };
        let request = |key: &str, value: &str| {
            let data = glib::VariantDict::new(None);
            data.insert(key, value);
            data.end()
        };
        assert_eq!(token(&context(app.upcast_ref())), None);
        for key in ["activation-token", "desktop-startup-id"] {
            let data = request(key, "token-1");
            app.imp().before_emit(&data);
            let held = context(app.upcast_ref());
            app.imp().after_emit(&data);
            assert_eq!(token(&held).as_deref(), Some("token-1"), "{key}");
            assert_eq!(token(&context(app.upcast_ref())), None);
            assert_eq!(super::token(app.upcast_ref()), None);
        }
        let empty = request("activation-token", "");
        app.imp().before_emit(&empty);
        assert_eq!(token(&context(app.upcast_ref())), None);
    }
}
