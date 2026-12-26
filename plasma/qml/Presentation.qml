// SPDX-License-Identifier: GPL-3.0-only
pragma Singleton

import QtQuick
import org.kde.ki18n
import org.kde.coreaddons as KCoreAddons
import com.rtosta.DriveSync.Plasma

/// Wording, icons and tones for the service's states. The service reports facts;
/// this interface decides how a Plasma user reads them.
QtObject {
    /// Tones map to Kirigami.MessageType and theme colors.
    readonly property string positive: "positive"
    readonly property string neutral: "neutral"
    readonly property string warning: "warning"
    readonly property string negative: "negative"

    /// The name of a service other than the one the texts were written for.
    readonly property var otherServices: ({ dropbox: "Dropbox", onedrive: "OneDrive" })

    /// `text`, already translated, for an account of `provider`. The texts are written for
    /// Google Drive and every translation keeps that name, so it can be replaced afterwards;
    /// for Google accounts nothing changes. Never pass a text that already contains user data.
    function named(text, provider) {
        const name = otherServices[provider];
        return name ? text.replace(/Google Workspace|Google Drive|Google|\bDrive\b/g, name) : text;
    }

    /// Name of the folder proposed for an account under ~/DriveSync. The same address can
    /// have an account in another service, whose folder must never be proposed here.
    function folderLabel(account) {
        const label = account?.email ?? account?.display_name ?? account?.provider_user_id ?? "";
        const name = otherServices[account?.provider];
        return name ? label + " (" + name + ")" : label;
    }

    /// The web address of the folder an account synchronizes.
    function remoteFolderUrl(configuration, provider) {
        if (provider === "dropbox") {
            // The saved path starts at the root; the GTK interface puts spaces around its separators.
            const path = configuration.remote_path.split("/").slice(1).map(name => name.trim());
            return ["https://www.dropbox.com/home"].concat(path.map(encodeURIComponent)).join("/");
        }
        return "https://drive.google.com/drive/folders/" + configuration.remote_id;
    }

    /// The choices were saved, but the user has to solve `cause`, already translated.
    function startBlocked(cause) {
        return KI18n.i18nc("@info", "Your choices were saved, but synchronization has not started. %1", cause);
    }

    function startRetrying() {
        return KI18n.i18nc("@info", "Synchronization has not started yet. DriveSync will try again automatically.");
    }

    function pauseReason(reason) {
        switch (reason) {
        case "MeteredNetwork":
            return KI18n.i18nc("@info", "Paused while the network connection is metered.");
        case "Battery":
            return KI18n.i18nc("@info", "Paused while the computer runs on battery.");
        case "PowerSaver":
            return KI18n.i18nc("@info", "Paused while power saving is on.");
        }
        return KI18n.i18nc("@info", "Paused.");
    }

    function attentionText(attention) {
        const parts = [];
        if (attention.conflicts > 0) {
            parts.push(KI18n.i18ncp("@info", "%1 conflict needs a decision.", "%1 conflicts need a decision.", attention.conflicts));
        }
        if (attention.failures > 0) {
            parts.push(KI18n.i18ncp("@info", "%1 item could not be synchronized.", "%1 items could not be synchronized.", attention.failures));
        }
        if (attention.intervention) {
            parts.push(KI18n.i18nc("@info", "An action is required to continue."));
        }
        if (attention.stalled) {
            parts.push(KI18n.i18nc("@info", "The verification did not finish."));
        }
        if (parts.length === 0 && attention.pending > 0) {
            parts.push(KI18n.i18ncp("@info", "%1 change is waiting to be confirmed.", "%1 changes are waiting to be confirmed.", attention.pending));
        }
        return parts.join(" ");
    }

    /// `{title, description, icon, tone}` for a State. `provider` is Store.severalProviders
    /// when the state covers accounts of more than one service.
    function status(state, provider) {
        const several = provider === Store.severalProviders;
        if (!state) {
            return { title: KI18n.i18nc("@info:status", "Connecting to DriveSync"), description: "", icon: "state-sync", tone: neutral };
        }
        switch (state.summary) {
        case "Synchronized":
            return { title: KI18n.i18nc("@info:status", "Synchronized"), description: several ? KI18n.i18nc("@info", "Files on this computer and in the cloud match.") : named(KI18n.i18nc("@info", "Files on this computer and in Drive match."), provider), icon: "state-ok", tone: positive };
        case "Synchronizing":
            return { title: KI18n.i18nc("@info:status", "Synchronizing"), description: KI18n.i18nc("@info", "Changes are being copied."), icon: "state-sync", tone: neutral };
        case "Checking":
            return { title: KI18n.i18nc("@info:status", "Checking for Changes"), description: several ? KI18n.i18nc("@info", "Comparing this computer with the cloud.") : named(KI18n.i18nc("@info", "Comparing this computer with Drive."), provider), icon: "state-sync", tone: neutral };
        case "Starting":
            return { title: KI18n.i18nc("@info:status", "Starting"), description: "", icon: "state-sync", tone: neutral };
        case "Waiting":
            return { title: KI18n.i18nc("@info:status", "Waiting"), description: KI18n.i18nc("@info", "Synchronization continues when the next check runs."), icon: "state-sync", tone: neutral };
        case "Paused":
            return { title: KI18n.i18nc("@info:status", "Paused"), description: pauseReason(state.paused), icon: "state-pause", tone: neutral };
        case "NeedsAttention":
            return { title: KI18n.i18nc("@info:status", "Attention Required"), description: attentionText(state.attention), icon: "state-warning", tone: warning };
        case "Unverified":
            return { title: KI18n.i18nc("@info:status", "Not Yet Verified"), description: KI18n.i18nc("@info", "Synchronization could not be confirmed yet."), icon: "state-information", tone: neutral };
        case "Stopping":
            return { title: KI18n.i18nc("@info:status", "Stopping"), description: "", icon: "state-sync", tone: neutral };
        case "Stopped":
        case "NotStarted":
            return { title: KI18n.i18nc("@info:status", "Not Synchronizing"), description: KI18n.i18nc("@info", "Synchronization is stopped."), icon: "state-offline", tone: neutral };
        case "Unavailable":
            return { title: KI18n.i18nc("@info:status", "Unavailable"), description: KI18n.i18nc("@info", "The account cannot synchronize right now."), icon: "state-error", tone: negative };
        }
        return { title: state.summary, description: "", icon: "state-information", tone: neutral };
    }

    function actionTitle(action, provider) {
        switch (action.kind) {
        case "Download":
            return KI18n.i18nc("@info:status", "Downloading");
        case "Upload":
            return KI18n.i18nc("@info:status", "Uploading");
        case "Materialize":
            return KI18n.i18nc("@info:status", "Downloading on Demand");
        case "CreateFolder":
            return KI18n.i18nc("@info:status", "Creating Folder");
        case "Move":
            return KI18n.i18nc("@info:status", "Moving");
        case "Rename":
            return KI18n.i18nc("@info:status", "Renaming");
        case "Trash":
            return KI18n.i18nc("@info:status", "Moving to Trash");
        case "CheckLocal":
            return KI18n.i18nc("@info:status", "Checking This Computer");
        case "CheckRemote":
            return provider === Store.severalProviders
                ? KI18n.i18nc("@info:status", "Checking the Cloud")
                : named(KI18n.i18nc("@info:status", "Checking Drive"), provider);
        case "Verify":
            return KI18n.i18nc("@info:status", "Verifying");
        case "Recover":
            return KI18n.i18nc("@info:status", "Recovering");
        }
        return KI18n.i18nc("@info:status", "Preparing");
    }

    function actionIcon(action) {
        switch (action.kind) {
        case "Download":
        case "Materialize":
            return "cloud-download";
        case "Upload":
            return "cloud-upload";
        case "CreateFolder":
            return "folder-new";
        case "Move":
        case "Rename":
            return "edit-rename";
        case "Trash":
            return "user-trash";
        }
        return "view-refresh";
    }

    function itemName(item) {
        if (!item) {
            return "";
        }
        if (item.display_name) {
            return item.display_name;
        }
        if (item.local_path) {
            return item.local_path.split("/").pop();
        }
        return "";
    }

    function quantityText(quantity) {
        if (!quantity) {
            return "";
        }
        const bytes = quantity.unit.startsWith("Bytes");
        const done = bytes ? KCoreAddons.Format.formatByteSize(quantity.processed) : quantity.processed.toLocaleString(Qt.locale());
        if (quantity.total === null || quantity.total === undefined) {
            return done;
        }
        const total = bytes ? KCoreAddons.Format.formatByteSize(quantity.total) : quantity.total.toLocaleString(Qt.locale());
        return KI18n.i18nc("@info progress, %1 done of %2 total", "%1 of %2", done, total);
    }

    /// 0–1, or -1 when the action has no known total.
    function fraction(progress) {
        if (!progress || !progress.primary || !progress.primary.total) {
            return -1;
        }
        return Math.min(1, progress.primary.processed / progress.primary.total);
    }

    function directionText(direction) {
        switch (direction) {
        case "DownloadOnly":
            return KI18n.i18nc("@item:inlistbox synchronization direction", "Download Only");
        case "UploadOnly":
            return KI18n.i18nc("@item:inlistbox synchronization direction", "Upload Only");
        }
        return KI18n.i18nc("@item:inlistbox synchronization direction", "Both Directions");
    }

    function activityText(activity) {
        switch (activity.kind) {
        case "Download":
        case "Materialize":
            return KI18n.i18nc("@info", "Downloaded");
        case "Upload":
            return KI18n.i18nc("@info", "Uploaded");
        case "Update":
            return KI18n.i18nc("@info", "Updated");
        case "Rename":
            return KI18n.i18nc("@info", "Renamed");
        case "Move":
            return KI18n.i18nc("@info", "Moved");
        case "Trash":
            return KI18n.i18nc("@info", "Moved to trash");
        case "CreateFolder":
            return KI18n.i18nc("@info", "Folder created");
        }
        return KI18n.i18nc("@info", "Synchronized");
    }

    function dateText(timestamp) {
        if (!timestamp) {
            return "";
        }
        return KCoreAddons.Format.formatRelativeDateTime(new Date(timestamp.unix_millis), Locale.ShortFormat);
    }

    /// The name of a problem kind that may carry a detail, and that detail.
    function problemKind(kind) {
        return typeof kind === "string" ? [kind, null] : (Object.entries(kind ?? {})[0] ?? ["", null]);
    }

    /// Waits end by themselves, conflicts and deletions have their own pages, and a declined
    /// deletion is a choice.
    function isProblem(kind) {
        return !["Deferred", "DeferredFor", "PreconditionFailed", "Conflict", "DeletionConfirmation", "DeletionDeclined"].includes(problemKind(kind)[0]);
    }

    /// Whether another attempt can help; what is never synchronized by design cannot change.
    function canRetry(kind) {
        const [name, detail] = problemKind(kind);
        return name !== "Unsupported" || !["SpecialLocalFile", "DriveShortcut", "UnsupportedDriveType"].includes(detail);
    }

    /// Whether the item has to be changed in the cloud, where DriveSync cannot do it.
    function solvedRemotely(kind) {
        const [name, detail] = problemKind(kind);
        return name === "Unsupported" && ["InvalidRemoteName", "DriveShortcut", "UnsupportedDriveType", "MissingRemoteContentEvidence"].includes(detail);
    }

    function problemText(kind, provider) {
        const [name, detail] = problemKind(kind);
        switch (name) {
        case "Unsupported":
            switch (detail) {
            case "SpecialLocalFile":
                return KI18n.i18nc("@info", "This kind of file cannot be synchronized. It stays only on this computer.");
            case "InvalidLocalName":
                return KI18n.i18nc("@info", "Rename the item on this computer so DriveSync can try again.");
            case "InvalidRemoteName":
                return named(KI18n.i18nc("@info", "Rename the item on Drive so it can be saved on this computer."), provider);
            case "NameCollision":
            case "OccupiedWorkspacePath":
                return KI18n.i18nc("@info", "Another item uses the same name. Rename one of them.");
            case "DriveShortcut":
            case "UnsupportedDriveType":
                return named(KI18n.i18nc("@info", "This kind of item cannot be saved on this computer. It stays only in Drive."), provider);
            }
            return KI18n.i18nc("@info", "The item could not be synchronized.");
        case "AdoptionRequired":
            return KI18n.i18nc("@info", "Matching copies need confirmation.");
        case "InvalidInput":
            return KI18n.i18nc("@info", "The information about the file does not match.");
        case "OperationFailed":
            return KI18n.i18nc("@info", "A change could not be synchronized.");
        case "WorkerFailed":
            return KI18n.i18nc("@info", "Synchronization was interrupted.");
        case "RecoveryRequired":
            return KI18n.i18nc("@info", "An interrupted change needs checking.");
        case "TrashRefused":
            return KI18n.i18nc("@info", "The item could not be moved to the trash.");
        case "TrashRecoveryRequired":
            return KI18n.i18nc("@info", "A move to the trash needs checking.");
        }
        // A kind that this interface does not know has the same ways out as any other.
        return KI18n.i18nc("@info", "The item is not synchronized, and DriveSync could not tell why.");
    }

    function errorText(error, provider) {
        if (!error) {
            return "";
        }
        const kind = typeof error.kind === "string" ? error.kind : Object.keys(error.kind ?? {})[0];
        switch (kind) {
        case "InvalidOAuthCredentials":
            return KI18n.i18nc("@info", "The selected file is not a Google “Desktop app” credentials file.");
        case "AuthorizationDenied":
            return named(KI18n.i18nc("@info", "Google did not authorize DriveSync. Try signing in again."), provider);
        case "TimedOut":
            return KI18n.i18nc("@info", "The sign-in took too long. Try again.");
        case "Cancelled":
            return "";
        case "OAuthAccountMismatch":
            return named(KI18n.i18nc("@info", "Sign in with the same Google account to reauthorize it."), provider);
        case "ProviderUnavailable":
            return named(KI18n.i18nc("@info", "Google Drive cannot be reached. Check the network connection."), provider);
        case "RemoteFolder":
            if (otherServices[provider]) {
                return KI18n.i18nc("@info", "The folder cannot be read. Check the connection and the authorization of the account.");
            }
            return KI18n.i18nc("@info", "The Drive folder cannot be read. Check that the Drive API is enabled for the credentials.");
        case "Accounts":
            if (error.kind.Accounts === "AlreadyExists") {
                return KI18n.i18nc("@info", "This account is already connected.");
            }
            if (error.kind.Accounts === "SecureStorageUnavailable") {
                return KI18n.i18nc("@info", "The password storage of this session is unavailable.");
            }
            break;
        }
        return KI18n.i18nc("@info", "Something went wrong. Try again.");
    }
}
