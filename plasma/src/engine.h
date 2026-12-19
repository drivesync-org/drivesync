// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <QJSValue>
#include <QObject>
#include <QtQml/qqmlregistration.h>

class QDBusServiceWatcher;

/// The interface's only access to synchronization: the service's Engine1 D-Bus
/// interface. Every method takes a JSON array of arguments and answers JSON, so QML
/// receives plain objects and the service remains the authority over their shape.
class Engine : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    /// Whether the service currently owns its bus name. Calls start it when it does not.
    Q_PROPERTY(bool available READ available NOTIFY availableChanged)

public:
    explicit Engine(QObject *parent = nullptr);

    bool available() const;

    /// Calls `method` with `arguments` (a JavaScript array, or null) and then
    /// `callback(result, error)`: `result` is the decoded JSON answer and `error` a
    /// D-Bus error name, empty on success.
    Q_INVOKABLE void call(const QString &method, const QJSValue &arguments, const QJSValue &callback = QJSValue());

    /// Bus name of the service.
    static QString serviceName();

Q_SIGNALS:
    /// A view changed: empty `scope` for the Engine view and the account list,
    /// otherwise the account id.
    void viewChanged(const QString &scope);
    void availableChanged();

private Q_SLOTS:
    void onViewChanged(const QString &scope);

private:
    void setAvailable(bool available);

    QDBusServiceWatcher *m_watcher;
    bool m_available = false;
};
