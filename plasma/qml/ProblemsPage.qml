// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.ki18n
import org.kde.kirigamiaddons.formcard as FormCard
import com.rtosta.DriveSync.Plasma

/// What keeps an account from being synchronized, always with a way out: conflicts to
/// decide, items that failed and verifications that stopped. Trying again is always safe.
/// Comparing the copies again is offered once that failed, because an item deleted on one
/// side can come back, and dismissing the notice once that failed too.
FormCard.FormCardPage {
    id: page

    required property string accountId
    readonly property string provider: Store.provider(accountId)
    property var conflicts: []
    /// Items with a problem, as the service publishes them.
    readonly property var root: Store.view(accountId)?.root ?? null
    readonly property var problems: (root?.pending ?? []).filter(entry => Presentation.isProblem(entry.issue.kind))
    readonly property int deletions: (root?.pending ?? []).filter(entry => entry.issue.kind === "DeletionConfirmation").length
    /// Why the synchronization of the account did not start, or its last reading failed.
    property var stopped: null
    property var unread: null
    /// Outcome of what was tried, by the key of the problem.
    property var attempts: ({})
    property string unfinished: ""
    property string earlier: ""
    readonly property var attention: Store.view(accountId)?.state.attention ?? null
    readonly property bool listed: conflicts.length > 0 || problems.length > 0 || deletions > 0 || stopped !== null || unread !== null || unfinished !== ""
    /// Problems that are counted but have no details to show.
    readonly property bool unexplained: loaded && !listed && ((attention?.failures ?? 0) > 0 || (attention?.intervention ?? false))
    property bool loaded: false

    title: KI18n.i18nc("@title:window", "Problems")

    function refresh() {
        Engine.call("ListConflicts", [accountId], (result, error) => {
            page.conflicts = !error && result.Ok ? result.Ok : [];
        });
        Engine.call("SynchronizationFailureDetails", [accountId], (result, error) => {
            const details = !error && Array.isArray(result) ? result : [];
            const messages = code => details.filter(detail => detail.code === code).map(detail => detail.message).join("\n\n");
            page.stopped = page.root === null ? (details[0] ?? null) : null;
            page.unread = details.find(detail => detail.code === "RemoteReadFailed") ?? null;
            page.unfinished = messages("VerificationUnfinished");
            page.earlier = messages("VerificationRepeated");
            page.loaded = true;
        });
    }

    /// The account, or the item, whatever record it has now.
    function key(item) {
        return item ? (item.local_path ?? item.remote_id ?? item.item_id ?? "") : "";
    }

    function setAttempt(key, attempt) {
        const values = Object.assign({}, attempts);
        values[key] = attempt;
        attempts = values;
    }

    /// Asks the service for `method`, then waits until the account rests to tell the outcome.
    function attempt(key, method, parameters, message, comparing) {
        setAttempt(key, { stage: "working", message: message, comparing: comparing, quiet: 0, samples: 0 });
        Engine.call(method, parameters, (result, error) => {
            const failure = error ? KI18n.i18nc("@info", "Something went wrong. Try again.")
                : result?.Err !== undefined ? Presentation.errorText(result.Err, provider) : "";
            if (failure !== "") {
                setAttempt(key, { stage: comparing ? "exhausted" : "failed", message: failure });
            }
        });
    }

    function retry(key) {
        attempt(key, "RetryVerification", [accountId], KI18n.i18nc("@info:status", "Trying again…"), false);
    }

    function compare(item) {
        attempt(key(item), "CompareAgain", [accountId, item], KI18n.i18nc("@info:status", "Comparing the copies again…"), true);
    }

    function dismiss(item) {
        Engine.call("DismissProblem", [accountId, item], (result, error) => {
            if (error || result?.Err !== undefined) {
                setAttempt(key(item), { stage: "exhausted", message: KI18n.i18nc("@info", "Something went wrong. Try again.") });
            } else {
                setAttempt(key(item), null);
            }
            Store.refreshAccount(accountId);
        });
    }

    /// Starts the synchronization of the account again from its saved choices.
    function restart() {
        const fail = text => setAttempt("start", { stage: "failed", message: text });
        const broken = KI18n.i18nc("@info", "Something went wrong. Try again.");
        const working = { stage: "working", message: KI18n.i18nc("@info:status", "Starting synchronization…"), quiet: 0, samples: 0 };
        setAttempt("start", working);
        Engine.call("SavedConfiguration", [accountId], (saved, error) => {
            if (error || !saved?.Ok) {
                fail(broken);
                return;
            }
            Engine.call("StopSynchronization", [accountId], (stopped, error) => {
                if (error || stopped?.Err !== undefined) {
                    fail(Presentation.errorText(stopped?.Err, provider) || broken);
                    return;
                }
                Engine.call("SaveConfiguration", [saved.Ok, null], (result, error) => {
                    if (error || result?.Err !== undefined) {
                        fail(typeof result?.Err === "string" ? result.Err : broken);
                    } else if (result.Ok.start?.Blocked !== undefined) {
                        fail(result.Ok.start.Blocked);
                    } else if (result.Ok.start === "Retrying") {
                        fail(Presentation.startRetrying());
                    }
                });
            });
        });
    }

    /// Ends the attempts whose problem is still there once the account rested. One that was
    /// solved has left the list.
    function review() {
        const view = Store.view(accountId);
        const busy = !view || (view.root?.actions ?? []).length > 0
            || ["Starting", "Synchronizing", "Checking", "Stopping"].includes(view.state.summary);
        const values = {};
        for (const key of Object.keys(attempts)) {
            const known = attempts[key];
            if (known?.stage !== "working") {
                values[key] = known;
                continue;
            }
            const quiet = busy ? 0 : known.quiet + 1;
            const samples = known.samples + 1;
            if (quiet < 4 && samples < 300) {
                values[key] = Object.assign({}, known, { quiet: quiet, samples: samples });
                continue;
            }
            const item = page.problems.some(entry => page.key(entry.item) === key);
            values[key] = quiet < 4
                ? { stage: "failed", message: KI18n.i18nc("@info", "DriveSync is still working on it. You can close this page.") }
                : !item
                ? { stage: "failed", message: KI18n.i18nc("@info", "It did not work. Try again later.") }
                : known.comparing
                ? { stage: "exhausted", message: KI18n.i18nc("@info", "It did not work either. You can dismiss this notice. The item stays unsynchronized, and the notice returns if something changes or DriveSync starts again.") }
                : { stage: "failed", message: KI18n.i18nc("@info", "It did not work. DriveSync can forget what it recorded about this item and compare both copies as if they were new. No version is discarded, but an item deleted on one side can come back.") };
            if (!item && !["start", "unread", "unfinished", "unexplained"].includes(key)) {
                values[key] = page.conflicts.some(conflict => "conflict:" + conflict.id === key) ? values[key] : null;
            }
        }
        attempts = values;
        refresh();
    }

    /// Items are named inside the synchronized folder.
    function folderOf(path) {
        const parent = path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
        const encoded = parent.split("/").map(encodeURIComponent).join("/");
        const base = Store.configurations[accountId]?.local_uri ?? "";
        return path.startsWith("/") ? "file://" + encoded : base.replace(/\/$/, "") + "/" + encoded;
    }

    function openCloud() {
        Qt.openUrlExternally(Presentation.remoteFolderUrl(Store.configurations[accountId], provider));
    }

    readonly property string cloudName: Presentation.named(KI18n.i18nc("@action:button", "Open Google Drive"), provider)

    function copy(text) {
        clipboard.text = text;
        clipboard.selectAll();
        clipboard.copy();
    }

    Component.onCompleted: refresh()

    /// Carries details to the clipboard; never shown.
    TextEdit {
        id: clipboard
        visible: false
    }

    Connections {
        target: Engine
        function onViewChanged(scope) {
            if (scope === page.accountId) {
                refreshLater.restart();
            }
        }
    }
    Timer {
        id: refreshLater
        interval: 1000
        onTriggered: page.refresh()
    }
    Timer {
        interval: 1000
        repeat: true
        running: Object.values(page.attempts).some(attempt => attempt?.stage === "working")
        onTriggered: page.review()
    }

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.topMargin: Kirigami.Units.gridUnit * 4
        visible: page.loaded && !page.listed && !page.unexplained && page.earlier === ""
        icon.name: "state-ok"
        text: KI18n.i18nc("@info:placeholder", "No Problems")
    }

    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.largeSpacing
        visible: page.stopped !== null || page.unread !== null || page.unexplained || page.deletions > 0
        ProblemDelegate {
            visible: page.stopped !== null
            iconName: "data-error"
            title: KI18n.i18nc("@info:status", "Synchronization did not start")
            explanation: KI18n.i18nc("@info", "Nothing is synchronized until it starts. Your files are kept as they are.")
            attempt: page.attempts["start"] ?? null
            retryText: KI18n.i18nc("@action:button", "Restart Synchronization")
            onRetry: page.restart()
        }
        FormCard.FormButtonDelegate {
            visible: page.stopped !== null
            icon.name: "edit-copy"
            text: KI18n.i18nc("@action:button", "Copy Details")
            onClicked: page.copy(page.stopped.code + "\n" + page.stopped.message)
        }
        ProblemDelegate {
            visible: page.unread !== null
            title: Presentation.named(KI18n.i18nc("@info:status", "Google Drive could not be read"), page.provider)
            explanation: KI18n.i18nc("@info", "DriveSync will try again automatically.")
            attempt: page.attempts["unread"] ?? null
            onRetry: page.retry("unread")
        }
        ProblemDelegate {
            visible: page.unexplained
            title: KI18n.i18nc("@info:status", "Something is not synchronized")
            explanation: KI18n.i18nc("@info", "The details are not available yet.")
            attempt: page.attempts["unexplained"] ?? null
            onRetry: page.retry("unexplained")
        }
        FormCard.FormButtonDelegate {
            visible: page.deletions > 0
            icon.name: "user-trash"
            text: KI18n.i18nc("@action:button", "Review Deletions")
            description: KI18n.i18ncp("@info", "%1 deletion is waiting for approval.", "%1 deletions are waiting for approval.", page.deletions)
            onClicked: applicationWindow().pageStack.push(Qt.resolvedUrl("DeletionsPage.qml"), { accountId: page.accountId })
        }
    }

    FormCard.FormHeader {
        visible: page.unfinished !== "" || page.earlier !== ""
        title: KI18n.i18nc("@title:group", "Verification")
    }
    FormCard.FormCard {
        visible: page.unfinished !== "" || page.earlier !== ""
        ProblemDelegate {
            visible: page.unfinished !== ""
            iconName: "state-warning"
            title: KI18n.i18nc("@info:status", "Verification did not finish")
            explanation: KI18n.i18nc("@info", "DriveSync read the account again and still could not confirm it. No file was changed because of this.")
            attempt: page.attempts["unfinished"] ?? null
            onRetry: page.retry("unfinished")
        }
        FormCard.FormTextDelegate {
            visible: page.earlier !== ""
            icon.name: "state-information"
            text: KI18n.i18nc("@info:status", "The verification stopped and was started again")
            description: KI18n.i18nc("@info", "DriveSync read the account again. The details help to find the cause.")
        }
        FormCard.FormButtonDelegate {
            icon.name: "edit-copy"
            text: KI18n.i18nc("@action:button", "Copy Details")
            onClicked: page.copy([page.unfinished, page.earlier].filter(text => text !== "").join("\n\n"))
        }
    }

    FormCard.FormHeader {
        visible: page.conflicts.length > 0
        title: KI18n.i18nc("@title:group", "Conflicts")
    }
    FormCard.FormSectionText {
        visible: page.conflicts.length > 0
        text: Presentation.named(KI18n.i18nc("@info", "The file changed on this computer and in Drive. Choose which version to keep; the other one is saved for recovery."), page.provider)
    }
    FormCard.FormCard {
        visible: page.conflicts.length > 0
        Repeater {
            model: page.conflicts
            delegate: ColumnLayout {
                id: conflict
                required property var modelData
                readonly property string name: modelData.local_path ? modelData.local_path.split("/").pop() : KI18n.i18nc("@info", "Unknown file")
                spacing: 0
                FormCard.FormButtonDelegate {
                    visible: conflict.modelData.can_resolve
                    icon.name: "vcs-conflicting"
                    text: conflict.name
                    description: conflict.modelData.resolution_pending ? KI18n.i18nc("@info:status", "Applying the choice…") : (conflict.modelData.local_path ?? "")
                    enabled: !conflict.modelData.resolution_pending
                    onClicked: applicationWindow().pageStack.push(Qt.resolvedUrl("ConflictPage.qml"), { accountId: page.accountId, conflict: conflict.modelData })
                }
                ProblemDelegate {
                    readonly property string key: "conflict:" + conflict.modelData.id
                    visible: !conflict.modelData.can_resolve
                    iconName: "vcs-conflicting"
                    title: conflict.name
                    location: conflict.modelData.local_path ?? ""
                    explanation: KI18n.i18nc("@info", "DriveSync cannot replace one version with the other. Rename or move one of them, and both are kept.")
                    attempt: page.attempts[key] ?? null
                    canShow: Boolean(conflict.modelData.local_path)
                    cloudText: page.cloudName
                    onRetry: page.retry(key)
                    onShow: Qt.openUrlExternally(page.folderOf(conflict.modelData.local_path))
                    onOpenCloud: page.openCloud()
                }
            }
        }
    }

    FormCard.FormHeader {
        visible: page.problems.length > 0
        title: KI18n.i18nc("@title:group", "Not Synchronized")
    }
    FormCard.FormCard {
        visible: page.problems.length > 0
        Repeater {
            model: page.problems
            delegate: ProblemDelegate {
                required property var modelData
                readonly property var kind: modelData.issue.kind
                iconName: "data-error"
                title: Presentation.itemName(modelData.item) || KI18n.i18nc("@info", "Unknown item")
                location: modelData.item?.local_path ?? ""
                explanation: Presentation.problemText(kind, page.provider)
                attempt: page.attempts[page.key(modelData.item)] ?? (kind === "WorkerFailed" ? page.attempts["start"] : null) ?? null
                item: kind !== "WorkerFailed"
                canRetry: Presentation.canRetry(kind)
                retryText: kind === "WorkerFailed" ? KI18n.i18nc("@action:button", "Restart Synchronization") : KI18n.i18nc("@action:button", "Try Again")
                canShow: Boolean(modelData.item?.local_path)
                cloudText: Presentation.solvedRemotely(kind) ? page.cloudName : ""
                onRetry: kind === "WorkerFailed" ? page.restart() : page.retry(page.key(modelData.item))
                onCompare: page.compare(modelData.item)
                onDismiss: page.dismiss(modelData.item)
                onShow: Qt.openUrlExternally(page.folderOf(modelData.item.local_path))
                onOpenCloud: page.openCloud()
            }
        }
    }
}
