// SPDX-License-Identifier: GPL-3.0-only
#include "engine.h"

#include <QDBusConnection>
#include <QDBusConnectionInterface>
#include <QDBusMessage>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QDBusServiceWatcher>
#include <QJSEngine>

#include <limits>

namespace
{
const auto PATH = QStringLiteral("/com/rtosta/DriveSync/Engine");
const auto INTERFACE = QStringLiteral("com.rtosta.DriveSync.Engine1");

/// Sign-in waits for the user in the browser; the service bounds it itself.
constexpr int UNBOUNDED_TIMEOUT = std::numeric_limits<int>::max();
constexpr int CALL_TIMEOUT = 120 * 1000;
}

Engine::Engine(QObject *parent)
    : QObject(parent)
    , m_watcher(new QDBusServiceWatcher(serviceName(), QDBusConnection::sessionBus(), QDBusServiceWatcher::WatchForOwnerChange, this))
{
    auto bus = QDBusConnection::sessionBus();
    bus.connect(serviceName(), PATH, INTERFACE, QStringLiteral("ViewChanged"), this, SLOT(onViewChanged(QString)));
    connect(m_watcher, &QDBusServiceWatcher::serviceOwnerChanged, this, [this](const QString &, const QString &, const QString &owner) {
        setAvailable(!owner.isEmpty());
        // A new service instance starts without the interface's state; read again.
        if (!owner.isEmpty()) {
            Q_EMIT viewChanged(QString());
        }
    });
    if (auto *names = bus.interface()) {
        m_available = names->isServiceRegistered(serviceName());
    }
}

QString Engine::serviceName()
{
    return QStringLiteral(DRIVESYNC_APP_ID);
}

bool Engine::available() const
{
    return m_available;
}

void Engine::setAvailable(bool available)
{
    if (m_available != available) {
        m_available = available;
        Q_EMIT availableChanged();
    }
}

void Engine::onViewChanged(const QString &scope)
{
    Q_EMIT viewChanged(scope);
}

void Engine::call(const QString &method, const QJSValue &arguments, const QJSValue &callback)
{
    QString json = QStringLiteral("null");
    QJSEngine *scriptEngine = qjsEngine(this);
    if (scriptEngine && !arguments.isNull() && !arguments.isUndefined()) {
        const QJSValue stringify = scriptEngine->globalObject().property(QStringLiteral("JSON")).property(QStringLiteral("stringify"));
        json = stringify.call({arguments}).toString();
    }
    auto message = QDBusMessage::createMethodCall(serviceName(), PATH, INTERFACE, method);
    message << json;
    const int timeout = method == QLatin1String("FinishGoogleSignIn") ? UNBOUNDED_TIMEOUT : CALL_TIMEOUT;
    auto *watcher = new QDBusPendingCallWatcher(QDBusConnection::sessionBus().asyncCall(message, timeout), this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this, callback](QDBusPendingCallWatcher *call) {
        call->deleteLater();
        if (!callback.isCallable()) {
            return;
        }
        QJSEngine *engine = qjsEngine(this);
        if (!engine) {
            return;
        }
        QDBusPendingReply<QString> reply = *call;
        if (reply.isError()) {
            callback.call({QJSValue(QJSValue::NullValue), QJSValue(reply.error().name())});
            return;
        }
        // JSON.parse gives plain JavaScript arrays and objects, which QML views and
        // Array methods accept, and it handles results that are not objects.
        const QJSValue parse = engine->globalObject().property(QStringLiteral("JSON")).property(QStringLiteral("parse"));
        const QJSValue value = parse.call({QJSValue(reply.value())});
        if (value.isError()) {
            callback.call({QJSValue(QJSValue::NullValue), QJSValue(QStringLiteral("InvalidReply"))});
            return;
        }
        callback.call({value, QJSValue(QString())});
    });
}
