// SPDX-License-Identifier: GPL-3.0-only
#include "application.h"

#include <KAboutData>
#include <KIconTheme>
#include <KLocalizedQmlContext>
#include <KLocalizedString>
#include <QApplication>
#include <QDir>
#include <QIcon>
#include <QQmlApplicationEngine>
#include <QQuickStyle>

#include <cerrno>
#include <cstring>
#include <unistd.h>

#include <vector>

#ifdef DRIVESYNC_GALLERY
#include "gallery.h"
#include <QFont>
#include <QFontInfo>
#include <QQmlContext>
#endif

namespace
{
// When started directly rather than by the service, nothing else would fall back to
// GTK, so the GTK interface replaces this process.
void replaceWithGtk(char *argv[])
{
    const QByteArray gtk = qgetenv("DRIVESYNC_GTK_INTERFACE");
    if (gtk.isEmpty()) {
        return;
    }
    qWarning("The Plasma interface could not load; using the GTK interface");
    qputenv("DRIVESYNC_GTK_FALLBACK", "1");
    qunsetenv("DRIVESYNC_GTK_INTERFACE");
    std::vector<char *> arguments{const_cast<char *>(gtk.constData())};
    for (int index = 1; argv[index]; ++index) {
        arguments.push_back(argv[index]);
    }
    arguments.push_back(nullptr);
    execv(gtk.constData(), arguments.data());
    qWarning("Cannot start the GTK interface: %s", strerror(errno));
}
}

int main(int argc, char *argv[])
{
    // Follows the icon theme of the session and falls back to the bundled Breeze icons.
    KIconTheme::initTheme();
    QApplication app(argc, argv);
    // Outside a Plasma platform theme Qt would draw with Fusion; Breeze matches Plasma.
    if (qEnvironmentVariableIsEmpty("QT_STYLE_OVERRIDE")) {
        QApplication::setStyle(QStringLiteral("breeze"));
    }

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

    const QStringList arguments = app.arguments().mid(1);
    // A second launch hands its arguments to the open window and leaves.
    if (Application::running()) {
        Application::registerInstance(arguments);
        return 0;
    }

    QQmlApplicationEngine engine;
    KLocalization::setupLocalizedContext(&engine);
#ifdef DRIVESYNC_GALLERY
    // Plasma's default font, also expected from the session settings.
    const QFont font(QStringLiteral("Noto Sans"), 10);
    if (QFontInfo(font).family() != font.family()) {
        qCritical("The gallery needs the Noto Sans font");
        return 1;
    }
    QApplication::setFont(font);
    GalleryOutput output;
    engine.rootContext()->setContextProperty(QStringLiteral("GalleryOutput"), &output);
    engine.loadFromModule("com.rtosta.DriveSync.Plasma", "Gallery");
    return engine.rootObjects().isEmpty() ? 1 : app.exec();
#endif
    engine.loadFromModule("com.rtosta.DriveSync.Plasma", "Main");
    if (engine.rootObjects().isEmpty()) {
        replaceWithGtk(argv);
        return 1;
    }
    // The name is taken only once the window exists: the service treats it as proof
    // that this interface started, and falls back to GTK otherwise.
    if (!Application::registerInstance(arguments)) {
        return 0;
    }
    return app.exec();
}
