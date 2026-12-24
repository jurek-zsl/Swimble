import Foundation
import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Install entry points: Plugins ▸ Install Plugin…, the Plugins settings tab
/// and dropping a `.mumble_plugin` onto a server window. Installing extracts
/// and validates off the main thread (Rust), then enables the plugin, which
/// shows the trust sheet in the window the flow started from.
@MainActor
enum PluginInstallFlow {
    static let fileExtensions = ["mumble_plugin", "dylib"]

    static func isInstallable(_ url: URL) -> Bool {
        url.isFileURL && fileExtensions.contains(url.pathExtension.lowercased())
    }

    static var contentTypes: [UTType] {
        fileExtensions.compactMap { UTType(filenameExtension: $0) }
    }

    static func presentOpenPanel(origin: PluginUIOrigin) {
        let panel = NSOpenPanel()
        panel.title = String(localized: "Install Plugin")
        panel.prompt = String(localized: "Install")
        panel.message = String(localized: "Choose a Mumble plugin bundle (.mumble_plugin) or a macOS plugin library (.dylib). ") + PluginCenter.privilegeNotice
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.canChooseFiles = true
        let types = contentTypes
        if !types.isEmpty { panel.allowedContentTypes = types }
        guard panel.runModal() == .OK else { return }
        install(urls: panel.urls, origin: origin)
    }

    static func install(urls: [URL], origin: PluginUIOrigin) {
        let installable = urls.filter(isInstallable)
        guard !installable.isEmpty else { return }
        Task { @MainActor in
            for url in installable { await PluginCenter.shared.install(url: url, origin: origin) }
        }
    }

    /// Drop handler for server windows. Returns false for anything that is not a plugin.
    static func handleDrop(_ urls: [URL]) -> Bool {
        let installable = urls.filter(isInstallable)
        guard !installable.isEmpty, PluginCenter.shared.isAvailable else { return false }
        install(urls: installable, origin: .mainWindow)
        return true
    }

    /// Modal error for menu commands, which have no view to show `lastError` in.
    static func presentError(title: String, message: String) {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = title
        alert.informativeText = message
        alert.runModal()
    }
}

/// Opens the SwiftUI Settings scene, optionally on a given tab.
///
/// `NSApp.sendAction(Selector(("showSettingsWindow:")))` stopped opening the
/// `Settings` scene in macOS 14; `openSettings` is the supported way, and it is
/// only available from a view's environment, hence a view.
struct OpenSettingsButton: View {
    let title: String
    let store: MumbleStore?
    var tab: SettingsTab? = nil
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        Button(title) {
            if let tab { store?.selectedSettingsTab = tab }
            NSApp.activate()
            openSettings()
        }
    }
}
