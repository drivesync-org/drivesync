// SPDX-License-Identifier: GPL-3.0-only
#pragma once

#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocale>
#include <QObject>
#include <QQuickWindow>

/// Writes the gallery images and their manifest to DRIVESYNC_GALLERY_OUTPUT.
class GalleryOutput : public QObject
{
    Q_OBJECT

public:
    using QObject::QObject;

    Q_INVOKABLE void save(QQuickWindow *window, const QString &file)
    {
        const QImage image = window->grabWindow();
        if (image.isNull() || !image.save(m_directory.filePath(file))) {
            qCritical("Cannot save %s", qPrintable(file));
            QCoreApplication::exit(1);
            return;
        }
        m_screenshots.append(QJsonObject{{QStringLiteral("file"), file},
                                         {QStringLiteral("width"), image.width()},
                                         {QStringLiteral("height"), image.height()}});
    }

    Q_INVOKABLE void finish()
    {
        const QJsonObject manifest{{QStringLiteral("fictional_data"), true},
                                   {QStringLiteral("language"), QLocale().name()},
                                   {QStringLiteral("screenshots"), m_screenshots}};
        QFile file(m_directory.filePath(QStringLiteral("manifest.json")));
        const bool written = file.open(QIODevice::WriteOnly) && file.write(QJsonDocument(manifest).toJson()) > 0;
        QCoreApplication::exit(written ? 0 : 1);
    }

private:
    const QDir m_directory{qEnvironmentVariable("DRIVESYNC_GALLERY_OUTPUT")};
    QJsonArray m_screenshots;
};
