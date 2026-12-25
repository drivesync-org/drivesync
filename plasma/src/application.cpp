// SPDX-License-Identifier: GPL-3.0-only
#include "application.h"

#include <QDBusConnection>
#include <QDBusConnectionInterface>
#include <QDBusMessage>
#include <QDBusVariant>
#include <QJSEngine>

namespace
{
Application *s_instance = nullptr;

/// Qt takes the token of the next window activation from the environment.
void useActivationToken(const QVariantMap &platformData)
{
    const QByteArray token = platformData.value(QStringLiteral("activation-token")).toString().toUtf8();
    if (!token.isEmpty()) {
        qputenv("XDG_ACTIVATION_TOKEN", token);
    }
}

QString objectPath()
{
    return QLatin1Char('/') + Application::interfaceName().replace(QLatin1Char('.'), QLatin1Char('/'));
}
}

Application::Application(QObject *parent)
    : QObject(parent)
{
    s_instance = this;
}

Application *Application::instance()
{
    if (!s_instance) {
        s_instance = new Application;
    }
    return s_instance;
}

Application *Application::create(QQmlEngine *, QJSEngine *)
{
    QJSEngine::setObjectOwnership(instance(), QJSEngine::CppOwnership);
    return instance();
}

QString Application::version() const
{
    return QStringLiteral(DRIVESYNC_VERSION);
}

int Application::interfaceContract() const
{
    return DRIVESYNC_INTERFACE_CONTRACT;
}

QString Application::interfaceName()
{
    return QStringLiteral(DRIVESYNC_APP_ID ".Gui");
}

bool Application::running()
{
    return QDBusConnection::sessionBus().interface()->isServiceRegistered(interfaceName());
}

bool Application::registerInstance(const QStringList &arguments)
{
    auto bus = QDBusConnection::sessionBus();
    // The object is exported before the name is taken, so a caller that sees the
    // name can always reach it.
    new ApplicationAdaptor(instance());
    bus.registerObject(objectPath(), instance());
    if (bus.registerService(interfaceName())) {
        return true;
    }
    auto message = arguments.isEmpty()
        ? QDBusMessage::createMethodCall(interfaceName(), objectPath(), QStringLiteral("org.freedesktop.Application"), QStringLiteral("Activate"))
        : QDBusMessage::createMethodCall(interfaceName(), objectPath(), QStringLiteral("org.freedesktop.Application"), QStringLiteral("Open"));
    if (!arguments.isEmpty()) {
        message << arguments;
    }
    message << QVariantMap();
    bus.call(message);
    return false;
}

void Application::activateAction(const QString &action, const QVariantList &parameters)
{
    if (action == QLatin1String("show")) {
        Q_EMIT activated();
    } else if (action == QLatin1String("show-problems")) {
        QString account;
        if (!parameters.isEmpty()) {
            const QVariant first = parameters.first();
            account = first.canConvert<QDBusVariant>() ? first.value<QDBusVariant>().variant().toString() : first.toString();
        }
        Q_EMIT activated();
        Q_EMIT problemsRequested(account);
    } else if (action == QLatin1String("quit")) {
        Q_EMIT quitRequested();
    }
}

ApplicationAdaptor::ApplicationAdaptor(QObject *parent)
    : QDBusAbstractAdaptor(parent)
{
}

void ApplicationAdaptor::Activate(const QVariantMap &platformData)
{
    useActivationToken(platformData);
    Q_EMIT Application::instance()->activated();
}

void ApplicationAdaptor::Open(const QStringList &, const QVariantMap &platformData)
{
    useActivationToken(platformData);
    // Return addresses after a sign-in only bring the window back.
    Q_EMIT Application::instance()->activated();
}

void ApplicationAdaptor::ActivateAction(const QString &action, const QVariantList &parameters, const QVariantMap &platformData)
{
    useActivationToken(platformData);
    Application::instance()->activateAction(action, parameters);
}
