// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <QDBusAbstractAdaptor>
#include <QObject>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

class QQmlEngine;
class QJSEngine;

/// Window requests that reach this process: from the service (notification actions,
/// quitting from the session) and from a second launch.
class Application : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(QString version READ version CONSTANT)
    /// Contract with the service implemented by this interface.
    Q_PROPERTY(int interfaceContract READ interfaceContract CONSTANT)

public:
    explicit Application(QObject *parent = nullptr);
    static Application *instance();
    /// QML receives the instance that owns the bus registration.
    static Application *create(QQmlEngine *, QJSEngine *);

    QString version() const;
    int interfaceContract() const;

    /// Exports `org.freedesktop.Application` and takes the interface bus name.
    /// Returns false when another interface already owns it; that one has then
    /// received `arguments`.
    /// Whether another instance of this interface already owns its bus name.
    static bool running();
    static bool registerInstance(const QStringList &arguments);

    /// Bus name and application id of the windowed interface.
    static QString interfaceName();

Q_SIGNALS:
    /// Present the window.
    void activated();
    /// Show the problems of an account.
    void problemsRequested(const QString &account);
    /// Quit DriveSync, as the menu's Quit would.
    void quitRequested();

private:
    friend class ApplicationAdaptor;
    void activateAction(const QString &action, const QVariantList &parameters);
};

/// `org.freedesktop.Application`, the interface the service uses to reach whichever
/// interface is running.
class ApplicationAdaptor : public QDBusAbstractAdaptor
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.freedesktop.Application")

public:
    explicit ApplicationAdaptor(QObject *parent);

public Q_SLOTS:
    void Activate(const QVariantMap &platformData);
    void Open(const QStringList &uris, const QVariantMap &platformData);
    void ActivateAction(const QString &action, const QVariantList &parameters, const QVariantMap &platformData);
};
