//! Main window geometry and last dashboard page, kept apart from user choices.
use adw::gtk::glib;
use std::path::PathBuf;

const GROUP: &str = "Window";

/// Last observed main window state. Absolute position is not stored: Wayland
/// compositors own window placement.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowState {
    /// Unmaximized size; `None` until a valid size has been recorded.
    pub size: Option<(i32, i32)>,
    pub maximized: bool,
    /// Account identifier of the last dashboard page; `None` is Home.
    pub last_page: Option<String>,
}

impl WindowState {
    fn path() -> PathBuf {
        glib::user_config_dir()
            .join("drivesync")
            .join("window-state.ini")
    }

    /// Reads the stored state; a missing or invalid file yields no restoration.
    pub(crate) fn load() -> Self {
        let file = glib::KeyFile::new();
        match file.load_from_file(Self::path(), glib::KeyFileFlags::NONE) {
            Ok(_) => Self::from_key_file(&file),
            Err(_) => Self::default(),
        }
    }

    /// Writes the state atomically (temporary file and rename).
    pub(crate) fn save(&self) -> Result<(), glib::Error> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| glib::Error::new(glib::FileError::Failed, &e.to_string()))?;
        }
        glib::file_set_contents(path, self.to_key_file().to_data().as_bytes())
    }

    /// Updates one field from the current file so other fields are preserved.
    pub(crate) fn update(change: impl FnOnce(&mut Self)) {
        let mut state = Self::load();
        change(&mut state);
        if let Err(error) = state.save() {
            glib::g_warning!("DriveSync", "Cannot save window state: {error}");
        }
    }

    pub(crate) fn from_key_file(file: &glib::KeyFile) -> Self {
        let size = match (file.integer(GROUP, "width"), file.integer(GROUP, "height")) {
            (Ok(width), Ok(height)) if width > 0 && height > 0 => Some((width, height)),
            _ => None,
        };
        Self {
            size,
            maximized: file.boolean(GROUP, "maximized").unwrap_or(false),
            last_page: file
                .string(GROUP, "last-page")
                .ok()
                .map(String::from)
                .filter(|page| !page.is_empty()),
        }
    }

    pub(crate) fn to_key_file(&self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        if let Some((width, height)) = self.size {
            file.set_integer(GROUP, "width", width);
            file.set_integer(GROUP, "height", height);
        }
        file.set_boolean(GROUP, "maximized", self.maximized);
        file.set_string(GROUP, "last-page", self.last_page.as_deref().unwrap_or(""));
        file
    }
}
