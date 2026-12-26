# DriveSync interface for KDE Plasma, installed as the com.rtosta.DriveSync.Extension.Plasma
# Flatpak extension. It reaches synchronization only through the service's Engine1
# D-Bus interface.
cmake_minimum_required(VERSION 3.22)
project(drivesync-plasma VERSION 0.1.4 LANGUAGES CXX)

set(KF_MIN_VERSION "6.8.0")
set(QT_MIN_VERSION "6.7.0")

find_package(ECM ${KF_MIN_VERSION} REQUIRED NO_MODULE)
set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})

include(KDEInstallDirs)
include(KDECMakeSettings)
include(KDECompilerSettings NO_POLICY_SCOPE)
include(ECMQmlModule)

find_package(Qt6 ${QT_MIN_VERSION} REQUIRED COMPONENTS Core Gui Widgets Qml Quick QuickControls2 DBus)
find_package(KF6 ${KF_MIN_VERSION} REQUIRED COMPONENTS Kirigami I18n CoreAddons IconThemes)
find_package(KF6KirigamiAddons 1.4 REQUIRED)

# Application id of the DriveSync service this interface belongs to.
set(DRIVESYNC_APP_ID "com.rtosta.DriveSync" CACHE STRING "Application id of the DriveSync service")
# Interface contract with the service; must match service::interface::INTERFACE_CONTRACT.
file(STRINGS compat DRIVESYNC_INTERFACE_CONTRACT LIMIT_COUNT 1)

qt_policy(SET QTP0001 NEW)

add_executable(drivesync-plasma
    src/main.cpp
    src/engine.cpp
    src/engine.h
    src/application.cpp
    src/application.h
)

target_include_directories(drivesync-plasma PRIVATE src)

ecm_add_qml_module(drivesync-plasma URI com.rtosta.DriveSync.Plasma VERSION 1.0)
ecm_target_qml_sources(drivesync-plasma SOURCES
    qml/Main.qml
    qml/Sidebar.qml
    qml/HomePage.qml
    qml/AccountPage.qml
    qml/AccountStatus.qml
    qml/ActivityPage.qml
    qml/ProblemsPage.qml
    qml/ProblemDelegate.qml
    qml/ConflictPage.qml
    qml/MixedFoldersDialog.qml
    qml/DeletionsPage.qml
    qml/AddAccountPage.qml
    qml/FolderSetupPage.qml
    qml/RemoteFolderPage.qml
    qml/SettingsPage.qml
    qml/TransferLimitDelegate.qml
    qml/SynchronizationOptions.qml
)
# Artwork shared with the GTK interface, read from the same checkout.
qt_add_resources(drivesync-plasma "artwork"
    PREFIX /artwork
    BASE ..
    FILES
        ../data/illustrations/drivesync-illustration.svg
        ../data/icons/source/com.rtosta.DriveSync.svg
        ../data/icons/google-sign-in.svg
        ../engine/src/providers/google/assets/drive.svg
        ../engine/src/providers/dropbox/icon.svg
)
set_source_files_properties(qml/Store.qml qml/Presentation.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
ecm_target_qml_sources(drivesync-plasma SOURCES qml/Store.qml qml/Presentation.qml)

# The screenshot gallery drives the real pages; packaged builds leave it out.
option(DRIVESYNC_GALLERY "Build the screenshot gallery instead of the interface" OFF)
if(DRIVESYNC_GALLERY)
    target_sources(drivesync-plasma PRIVATE gallery/gallery.h)
    target_include_directories(drivesync-plasma PRIVATE gallery)
    target_compile_definitions(drivesync-plasma PRIVATE DRIVESYNC_GALLERY)
    set_source_files_properties(gallery/Gallery.qml PROPERTIES QT_RESOURCE_ALIAS qml/Gallery.qml)
    ecm_target_qml_sources(drivesync-plasma SOURCES gallery/Gallery.qml)
endif()

target_compile_definitions(drivesync-plasma PRIVATE
    DRIVESYNC_APP_ID="${DRIVESYNC_APP_ID}"
    DRIVESYNC_VERSION="${PROJECT_VERSION}"
    DRIVESYNC_INTERFACE_CONTRACT=${DRIVESYNC_INTERFACE_CONTRACT}
    TRANSLATION_DOMAIN="drivesync-plasma"
)

target_link_libraries(drivesync-plasma PRIVATE
    Qt6::Widgets
    Qt6::Qml
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::DBus
    KF6::I18n
    KF6::I18nQml
    KF6::CoreAddons
    KF6::IconThemes
)

install(TARGETS drivesync-plasma ${KDE_INSTALL_TARGETS_DEFAULT_ARGS})
install(FILES compat DESTINATION ${CMAKE_INSTALL_PREFIX})
# Application stores list the extension by this name, below the application.
configure_file(metainfo.xml.in ${DRIVESYNC_APP_ID}.Extension.Plasma.metainfo.xml @ONLY)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/${DRIVESYNC_APP_ID}.Extension.Plasma.metainfo.xml
        DESTINATION ${KDE_INSTALL_METAINFODIR})
ki18n_install(po)
