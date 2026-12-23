// SPDX-License-Identifier: GPL-3.0-only
pragma Singleton

import QtQuick
import com.rtosta.DriveSync.Plasma

/// State read from the service. Views are not pushed: a change names its scope and the
/// store reads it again, coalescing bursts so a busy synchronization stays cheap.
QtObject {
    id: store

    /// Accounts in stable id order.
    property var accounts: []
    property bool accountsLoaded: false
    /// The Engine view: overall state, counters and current actions.
    property var engineView: null
    /// Account id → AccountView.
    property var accountViews: ({})
    /// Account id → saved Configuration, or null when setup is incomplete.
    property var configurations: ({})
    /// Stored preferences; changed only through setPreferences().
    property var preferences: null
    /// Published version that replaces the running one, or null.
    property var availableVersion: null
    /// False when the running service serves another interface contract.
    property bool compatible: true

    readonly property bool working: engineView !== null && engineView.working_accounts > 0

    function account(id) {
        return accounts.find(account => account.id === id) ?? null;
    }

    /// What commonProvider() answers for accounts of more than one service.
    readonly property string severalProviders: "several"

    /// The service of an account, or "" when it is not known.
    function provider(id) {
        return account(id)?.provider ?? "";
    }

    /// The service every account uses.
    function commonProvider() {
        const providers = new Set(accounts.map(account => account.provider));
        return providers.size > 1 ? severalProviders : (accounts[0]?.provider ?? "");
    }

    function accountName(account) {
        return account ? (account.display_name || account.email) : "";
    }

    function view(id) {
        return accountViews[id] ?? null;
    }

    function refreshAccounts() {
        Engine.call("ListAccounts", [{ provider: null }], (result, error) => {
            if (error || !result.Ok) {
                return;
            }
            accounts = result.Ok.accounts;
            accountsLoaded = true;
            for (const account of accounts) {
                refreshAccount(account.id);
                refreshConfiguration(account.id);
            }
        });
    }

    function refreshEngine() {
        Engine.call("SynchronizationView", null, (result, error) => {
            if (!error) {
                engineView = result;
            }
        });
    }

    function refreshAccount(id) {
        Engine.call("AccountSynchronizationView", [id], (result, error) => {
            if (error) {
                return;
            }
            const views = Object.assign({}, accountViews);
            if (result === null) {
                delete views[id];
            } else {
                views[id] = result;
            }
            accountViews = views;
        });
    }

    function refreshConfiguration(id) {
        Engine.call("SavedConfiguration", [id], (result, error) => {
            if (error || result.Ok === undefined) {
                return;
            }
            const values = Object.assign({}, configurations);
            values[id] = result.Ok;
            configurations = values;
        });
    }

    function refreshPreferences() {
        Engine.call("Preferences", null, (result, error) => {
            if (!error) {
                preferences = result;
            }
        });
    }

    function refreshAvailableVersion() {
        Engine.call("AvailableVersion", null, (result, error) => {
            if (!error) {
                availableVersion = result;
            }
        });
    }

    /// Applies `change` to a copy of the preferences and saves the whole object.
    function setPreferences(change, done) {
        const value = JSON.parse(JSON.stringify(preferences));
        change(value);
        preferences = value;
        Engine.call("SetPreferences", [value], (result, error) => {
            const saved = !error && result.Ok !== undefined;
            if (!saved) {
                refreshPreferences();
            }
            if (done) {
                done(saved);
            }
        });
    }

    function refreshAll() {
        Engine.call("Capabilities", null, (result, error) => {
            if (!error) {
                compatible = result.interface_contract === Application.interfaceContract;
            }
        });
        refreshAccounts();
        refreshEngine();
        refreshPreferences();
        refreshAvailableVersion();
    }

    property var pendingScopes: ({})
    property Timer coalesce: Timer {
        interval: 200
        onTriggered: {
            const scopes = Object.keys(store.pendingScopes);
            store.pendingScopes = {};
            for (const scope of scopes) {
                if (scope === "") {
                    store.refreshAccounts();
                    store.refreshEngine();
                } else {
                    store.refreshAccount(scope);
                }
            }
        }
    }

    property Connections engineEvents: Connections {
        target: Engine
        function onViewChanged(scope) {
            store.pendingScopes[scope] = true;
            if (!store.coalesce.running) {
                store.coalesce.start();
            }
        }
    }

    Component.onCompleted: refreshAll()
}
