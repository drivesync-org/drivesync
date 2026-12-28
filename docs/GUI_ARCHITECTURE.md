# GUI architecture

## Purpose

The desktop interface provides account configuration, synchronization monitoring and user interaction with DriveSync. The Engine owns synchronization decisions and execution.

## Technologies

Rust, GTK4, Libadwaita and GLib. Follow the GNOME Human Interface Guidelines, accessibility and internationalization requirements.

## Responsibilities and boundaries

- Application composition owns interface startup, shutdown and the connection to the background service.
- Navigation owns page selection and account context.
- Pages compose components, subscribe to public Engine views and route user actions.
- Autonomous components own their widgets, presentation state and visual lifecycle. They receive explicit input data and expose actions or callbacks; they do not independently access providers, persistence or private Engine internals.
- Shared presentation adapters translate public contracts into visual models without implementing synchronization policy.
- Keep reusable components independent of their consumers. Keep page-specific elements private to their owner and avoid speculative abstractions.

## Themes

One interface serves every desktop. A theme changes colors, shapes and icons, never the layout or the components: GNOME is Libadwaita unchanged, and each other one (KDE Plasma, Xfce, Linux Mint and macOS Style) is a stylesheet over it, in light and dark, with the accent color of the desktop. KDE Plasma also takes the colors, icons and font of the session from the Settings portal. By default the theme follows the desktop, with GNOME for the ones without a theme; the user can fix any of them in the preferences. macOS Style is only a choice.

## Processes

DriveSync runs as two processes. The background synchronization service (`drivesync --service`) owns the application identity and its D-Bus activation, opens the Engine without initializing GTK, restores saved scopes, publishes desktop integration, applies system conditions and opens managed files. Login autostart starts only this service. The windowed interface runs under its own `<application-id>.Gui` identity, so a second launch presents the open window, and reaches the Engine only through the `Engine1` session-bus interface described in the [D-Bus API](DBUS_API.md); it starts the service when it is not running. Closing the window ends the interface process; the service keeps synchronizing when the user allows background execution, and quitting stops both.

## Google account authorization

Production accounts use user-provided Desktop OAuth credentials created through Google Personal Mode. Shared bootstrap credentials are available only in the development application profile and are never included in release artifacts. The GUI opens the system browser and selects the JSON through the file portal; it does not interpret credentials or handle tokens. Import automatically starts authorization. A session-only acknowledgement of the linked setup guide gates personal credential actions. When a user-initiated folder read detects a disabled API, the application opens the fixed-origin recovery page provided by the Engine; enabling services and accepting Google terms remain user actions.

The GUI presents only progress, safe errors and opaque authorization handles. Account identity and credential replacement remain in account management; the GUI does not infer identity from the JSON or inspect Google browser pages.

## Synchronization presentation

Home represents all accounts; account pages represent the selected account. Functional synchronization health is distinct from ongoing activities. Idle workers do not establish convergence. Present confirmed results, pending problems and uncertainty according to public Engine evidence.

An account with selected folders is still one account everywhere: Home, account pages, notifications and desktop integration use the joined view of the Engine. Only the account preferences and the folder shortcuts list its folders, each with its own state.

User decisions about conflicts are routed through public Engine contracts. The GUI does not independently resolve conflicts or infer destructive actions.

Remote file-name collisions are resolved by the Engine and do not offer a manual choice in the diagnostic page. The page reports operational failures and continues to expose explicit review for content conflicts.

## Technical references

Use Rustdoc and source modules for component contracts and implementation details. See [public synchronization views](SYNCHRONIZATION_API.md) and [desktop integration](DESKTOP_INTEGRATION.md) for consumer contracts.

Update this document only when architectural responsibilities, technologies or principles change.
