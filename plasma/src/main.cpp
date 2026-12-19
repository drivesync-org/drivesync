// SPDX-License-Identifier: GPL-3.0-only
#include "application.h"

#include <KAboutData>
#include <KLocalizedQmlContext>
#include <KLocalizedString>
#include <QApplication>
#include <QDir>
#include <QIcon>
#include <QQmlApplicationEngine>
#include <QQuickStyle>

int main(int argc, char *argv[])
{
    QApplication app(argc, argv);

    // Translations ship inside the extension, outside the data directories.
    KLocalizedString::setApplicationDomain(TRANSLATION_DOMAIN);
    KLocalizedString::addDomainLocaleDir(TRANSLATION_DOMAIN, QDir(QCoreApplication::applicationDirPath()).absoluteFilePath(QStringLiteral("../share/locale")));

    KAboutData about(QStringLiteral("drivesync"),
                     i18nc("@title application name", "DriveSync"),
                     QStringLiteral(DRIVESYNC_VERSION),
                     i18nc("@info application description", "Synchronize local files with Google Drive"),
                     KAboutLicense::GPL_V3,
                     i18nc("@info copyright", "© 2026 Rafael Tosta Santos"));
    about.addAuthor(QStringLiteral("Rafael Tosta Santos"), i18nc("@info:credit", "Developer"));
    about.setHomepage(QStringLiteral("https://drivesync-org.github.io/"));
    about.setBugAddress("https://github.com/drivesync-org/drivesync/issues");
    about.setDesktopFileName(QStringLiteral(DRIVESYNC_APP_ID));
    about.setTranslator(i18nc("NAME OF TRANSLATORS", "Your names"), i18nc("EMAIL OF TRANSLATORS", "Your emails"));
    KAboutData::setApplicationData(about);
    QApplication::setWindowIcon(QIcon::fromTheme(QStringLiteral(DRIVESYNC_APP_ID)));

    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        QQuickStyle::setStyle(QStringLiteral("org.kde.desktop"));
    }

    // A second launch hands its arguments to the open window and leaves.
    if (!Application::registerInstance(app.arguments().mid(1))) {
        return 0;
    }

    QQmlApplicationEngine engine;
    KLocalization::setupLocalizedContext(&engine);
    engine.loadFromModule("com.rtosta.DriveSync.Plasma", "Main");
    if (engine.rootObjects().isEmpty()) {
        return 1;
    }
    return app.exec();
}
