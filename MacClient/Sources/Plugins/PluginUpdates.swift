import Foundation
import AppKit
import SwiftUI
import Observation

// MARK: - Plugin updates

/// Mumble-style plugin updates. Like Mumble 1.5, Swimble asks every running
/// plugin `mumble_hasUpdate()` and `mumble_getUpdateDownloadURL()` (in Rust,
/// off the main thread, with a deadline), lists the plugins that have an
/// update with a checkbox each, downloads the chosen bundles and installs
/// them over the old version. The new library has a new hash, so each
/// updated plugin that was enabled asks to be trusted again; the old image
/// stays mapped until Swimble restarts.
///
/// Settings (read by Swift only):
/// - `Swimble_PluginCheckUpdates` (default on): check once after the plugins loaded.
/// - `Swimble_PluginAutoUpdate` (default off): install without asking first.
@Observable
@MainActor
final class PluginUpdateController {
    static let shared = PluginUpdateController()

    nonisolated static let checkAtLaunchKey = "Swimble_PluginCheckUpdates"
    nonisolated static let autoInstallKey = "Swimble_PluginAutoUpdate"

    static var checksAtLaunch: Bool { AppDefaults.standard.object(forKey: checkAtLaunchKey) as? Bool ?? true }
    static var installsAutomatically: Bool { AppDefaults.standard.object(forKey: autoInstallKey) as? Bool ?? false }

    enum ItemState: Equatable {
        case pending
        case downloading
        case installing
        case done
        case failed(String)
    }

    struct Item: Identifiable, Equatable {
        let update: PluginUpdate
        var selected = true
        var state: ItemState = .pending
        var id: String { update.key }
        /// Where the update comes from (shown instead of the full URL).
        var host: String { URL(string: update.downloadUrl)?.host() ?? update.downloadUrl }
    }

    enum Phase: Equatable {
        /// No dialog.
        case idle
        /// The list of updates is shown with a checkbox per plugin.
        case choosing
        /// Downloading and installing `items`.
        case installing
        /// Results and the restart notice are shown.
        case finished
    }

    /// Latest check results that were not installed yet (row badges).
    private(set) var available: [PluginUpdate] = []
    /// The updates of the current dialog.
    var items: [Item] = []
    private(set) var phase: Phase = .idle
    private(set) var checking = false
    /// One line for Settings ▸ Plugins ▸ Updates.
    private(set) var status = ""
    /// Where the update sheet is shown right now (`nil`: not shown).
    private(set) var presentedOrigin: PluginUIOrigin?
    /// Where the flow started; the sheet and the trust sheets show there.
    private var origin: PluginUIOrigin = .mainWindow
    private var checkedAtLaunch = false

    private init() {}

    var isBusy: Bool { checking || phase != .idle }

    func hasUpdate(_ key: String) -> Bool { available.contains { $0.key == key } }

    // MARK: Checking

    /// Called once, after `PluginCenter` finished bootstrapping.
    func checkAtLaunchIfEnabled() {
        guard !checkedAtLaunch else { return }
        checkedAtLaunch = true
        let center = PluginCenter.shared
        guard Self.checksAtLaunch, !center.safeMode, center.isAvailable,
              center.plugins.contains(where: { $0.loaded && $0.enabled }) else { return }
        Task { await check(userInitiated: false, origin: .mainWindow) }
    }

    /// Plugins ▸ Check for Plugin Updates… and the Check Now button.
    func checkNow(userInitiated: Bool, origin: PluginUIOrigin = .mainWindow) {
        Task { await check(userInitiated: userInitiated, origin: origin) }
    }

    private func check(userInitiated: Bool, origin: PluginUIOrigin) async {
        guard !isBusy else { return }
        let center = PluginCenter.shared
        guard let manager = center.manager else {
            report(String(localized: "The plugin host is not running."), userInitiated: userInitiated, origin: origin)
            return
        }
        guard center.isBootstrapped else {
            report(String(localized: "Plugins are still loading. Try again in a moment."), userInitiated: userInitiated, origin: origin)
            return
        }
        guard center.plugins.contains(where: { $0.loaded && $0.enabled }) else {
            available = []
            report(String(localized: "No running plugin can check for updates."), userInitiated: userInitiated, origin: origin)
            return
        }
        checking = true
        status = String(localized: "Checking for plugin updates…")
        let found = await manager.checkForUpdates()
        checking = false
        available = found
        guard !found.isEmpty else {
            report(String(localized: "All plugins are up to date."), userInitiated: userInitiated, origin: origin)
            return
        }
        status = found.count == 1 ? String(localized: "An update is available for \(found[0].name).")
                                  : String(localized: "Updates are available for \(found.count) plugins.")
        self.origin = origin
        items = found.map { Item(update: $0) }
        if Self.installsAutomatically {
            await install(showProgress: false)
        } else {
            phase = .choosing
            await present()
        }
    }

    /// Status text; a manual check from a menu also gets an alert (no view shows the status there).
    private func report(_ message: String, userInitiated: Bool, origin: PluginUIOrigin) {
        status = message
        guard userInitiated, origin == .mainWindow else { return }
        let alert = NSAlert()
        alert.alertStyle = .informational
        alert.messageText = String(localized: "Check for Plugin Updates")
        alert.informativeText = message
        alert.runModal()
    }

    // MARK: Dialog actions

    var allSelected: Bool { !items.isEmpty && items.allSatisfy(\.selected) }
    var anySelected: Bool { items.contains(where: \.selected) }

    func selectAll(_ selected: Bool) {
        guard phase == .choosing else { return }
        for index in items.indices { items[index].selected = selected }
    }

    /// "Update": install the checked plugins.
    func installSelected() {
        guard phase == .choosing else { return }
        items.removeAll { !$0.selected }
        guard !items.isEmpty else { notNow(); return }
        Task { await install(showProgress: true) }
    }

    /// "Not Now": the badges in Settings ▸ Plugins stay.
    func notNow() {
        guard phase == .choosing else { return }
        phase = .idle
        presentedOrigin = nil
        items = []
    }

    /// The row's "Update" button in Settings ▸ Plugins.
    func updatePlugin(_ key: String, origin: PluginUIOrigin) {
        guard !isBusy, let update = available.first(where: { $0.key == key }) else { return }
        self.origin = origin
        items = [Item(update: update)]
        Task { await install(showProgress: true) }
    }

    /// "OK" on the results: close the sheet, then ask to trust each updated
    /// plugin that was enabled (its new library has a new hash).
    func finish() {
        guard phase == .finished else { return }
        let updatedKeys = items.filter { $0.state == .done }.map(\.update.key)
        let origin = self.origin
        phase = .idle
        presentedOrigin = nil
        items = []
        guard !updatedKeys.isEmpty else { return }
        Task { @MainActor in
            // Let the update sheet finish closing: a sheet requested while
            // another one is still animating out is not presented.
            try? await Task.sleep(for: .milliseconds(450))
            let center = PluginCenter.shared
            center.refreshPlugins()
            for key in updatedKeys {
                guard let info = center.plugin(key), info.enabled, !info.loaded, !info.trusted, info.sha256 != nil else { continue }
                center.reviewTrust(key, origin: origin)
            }
        }
    }

    // MARK: Installing

    /// Show the sheet once nothing else is presented there. A sheet
    /// requested while a trust sheet is up would be dropped by SwiftUI and
    /// leave the flow stuck, so wait for it; with no server window open the
    /// sheet goes to Settings (shown when Settings opens).
    private func present() async {
        var waited = 0
        while PluginCenter.shared.pendingTrust != nil, waited < 1200, phase != .idle {
            try? await Task.sleep(for: .milliseconds(250))
            waited += 1
        }
        guard phase != .idle else { return }
        if origin == .mainWindow, MumbleStore.activeStores.isEmpty { origin = .settings }
        presentedOrigin = origin
    }

    private func install(showProgress: Bool) async {
        guard let manager = PluginCenter.shared.manager else { return }
        phase = .installing
        if showProgress { await present() } else { presentedOrigin = nil }
        for update in items.map(\.update) {
            setState(.downloading, for: update.key)
            var file: URL?
            do {
                let downloaded = try await PluginUpdateDownloader.download(update)
                file = downloaded
                setState(.installing, for: update.key)
                _ = try await manager.installUpdate(key: update.key, path: downloaded.path)
                setState(.done, for: update.key)
                available.removeAll { $0.key == update.key }
            } catch {
                setState(.failed(PluginCenter.describe(error)), for: update.key)
            }
            if let file { PluginUpdateDownloader.cleanUp(file) }
        }
        PluginCenter.shared.refreshPlugins()
        let updated = items.filter { $0.state == .done }.map(\.update.name)
        let failed = items.count - updated.count
        if updated.isEmpty {
            status = String(localized: "Plugin updates failed.")
        } else {
            status = String(localized: "Updated \(Self.list(updated)). Restart Swimble to finish.")
            if failed > 0 { status += " " + String(localized: "\(failed) couldn't be updated.") }
        }
        phase = .finished
        if presentedOrigin == nil { await present() }
    }

    private func setState(_ state: ItemState, for key: String) {
        guard let index = items.firstIndex(where: { $0.id == key }) else { return }
        items[index].state = state
    }

    var updatedNames: [String] { items.filter { $0.state == .done }.map(\.update.name) }

    static func list(_ names: [String]) -> String {
        ListFormatter.localizedString(byJoining: names)
    }
}

// MARK: - Download

/// Downloads an update bundle to a fresh temporary folder.
enum PluginUpdateDownloader {
    static let maxBytes: Int64 = 512 * 1024 * 1024
    static let timeout: TimeInterval = 60
    static let keptExtensions = [".mumble_plugin", ".dylib", ".so"]

    struct Failure: LocalizedError {
        let message: String
        init(_ message: String) { self.message = message }
        var errorDescription: String? { message }
    }

    /// Returns the downloaded file, alone in a new temporary folder. Remove
    /// it with `cleanUp` once installed.
    static func download(_ update: PluginUpdate) async throws -> URL {
        guard let url = URL(string: update.downloadUrl), url.scheme?.lowercased() == "https",
              let host = url.host(), !host.isEmpty else {
            throw Failure(String(localized: "The update address is not an https:// URL."))
        }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: timeout)
        request.setValue("Swimble", forHTTPHeaderField: "User-Agent")
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = timeout
        configuration.timeoutIntervalForResource = 15 * 60
        let session = URLSession(configuration: configuration)
        defer { session.finishTasksAndInvalidate() }

        let (location, response) = try await session.download(for: request, delegate: HTTPSOnlyRedirects())
        let fileManager = FileManager.default
        do {
            guard let http = response as? HTTPURLResponse else { throw Failure(String(localized: "The server did not answer over HTTP.")) }
            guard http.statusCode == 200 else { throw Failure(String(localized: "The server answered with HTTP \(http.statusCode).")) }
            if let final = http.url, final.scheme?.lowercased() != "https" {
                throw Failure(String(localized: "The download was redirected away from https://."))
            }
            let attributes = try fileManager.attributesOfItem(atPath: location.path)
            let size = (attributes[.size] as? NSNumber)?.int64Value ?? 0
            guard size > 0 else { throw Failure(String(localized: "The download is empty.")) }
            guard size <= maxBytes else { throw Failure(String(localized: "The download is larger than 512 MB.")) }

            let folder = fileManager.temporaryDirectory
                .appendingPathComponent("SwimblePluginUpdate-\(UUID().uuidString)", isDirectory: true)
            try fileManager.createDirectory(at: folder, withIntermediateDirectories: false)
            let target = folder.appendingPathComponent(fileName(for: url), isDirectory: false)
            do {
                try fileManager.moveItem(at: location, to: target)
            } catch {
                try? fileManager.removeItem(at: folder)
                throw error
            }
            return target
        } catch {
            try? fileManager.removeItem(at: location)
            throw error
        }
    }

    /// The URL's file name when it already names a plugin bundle or library,
    /// otherwise `update.mumble_plugin`.
    static func fileName(for url: URL) -> String {
        let last = url.lastPathComponent
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: ":", with: "_")
        let lower = last.lowercased()
        if !last.hasPrefix("."), keptExtensions.contains(where: { lower.hasSuffix($0) && lower.count > $0.count }) {
            return last
        }
        return "update.mumble_plugin"
    }

    /// Delete a file returned by `download` and its temporary folder.
    static func cleanUp(_ file: URL) {
        let folder = file.deletingLastPathComponent()
        if folder.lastPathComponent.hasPrefix("SwimblePluginUpdate-") {
            try? FileManager.default.removeItem(at: folder)
        } else {
            try? FileManager.default.removeItem(at: file)
        }
    }
}

/// Follows redirects only to https:// URLs; anything else ends the download
/// with the redirect response (which is then rejected as not HTTP 200).
private final class HTTPSOnlyRedirects: NSObject, URLSessionTaskDelegate, Sendable {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                    newRequest request: URLRequest) async -> URLRequest? {
        request.url?.scheme?.lowercased() == "https" ? request : nil
    }
}

// MARK: - Sheet

/// The Mumble-like "plugin updates" dialog: choose, progress, results.
struct PluginUpdateSheet: View {
    @Bindable var controller: PluginUpdateController

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Image(systemName: "arrow.down.circle.fill").font(.title).foregroundStyle(.tint)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.title3.bold())
                    Text(subtitle).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }

            if controller.phase == .choosing {
                Toggle("Select All", isOn: Binding(get: { controller.allSelected }, set: { controller.selectAll($0) }))
                    .toggleStyle(.checkbox)
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach($controller.items) { $item in
                        row($item)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(minHeight: 60, maxHeight: 260)

            if controller.phase == .finished, !controller.updatedNames.isEmpty {
                Label("Restart Swimble to finish updating \(PluginUpdateController.list(controller.updatedNames)). The old version stays in memory until then; each updated plugin asks you to trust its new library first.",
                      systemImage: "arrow.clockwise.circle")
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }

            footer
        }
        .padding(20)
        .frame(width: 480)
        .interactiveDismissDisabled()
    }

    private var title: String {
        switch controller.phase {
        case .choosing, .idle: return String(localized: "Plugin Updates Available")
        case .installing: return String(localized: "Updating Plugins…")
        case .finished: return controller.updatedNames.isEmpty ? String(localized: "Plugin Update Failed") : String(localized: "Plugins Updated")
        }
    }

    private var subtitle: String {
        switch controller.phase {
        case .choosing, .idle: return String(localized: "Choose the plugins to update. Each one is downloaded and replaces the installed version. ") + PluginCenter.privilegeNotice
        case .installing: return String(localized: "Downloading and installing the selected plugins.")
        case .finished: return String(localized: "Plugins that could not be updated keep their current version.")
        }
    }

    private func row(_ item: Binding<PluginUpdateController.Item>) -> some View {
        let value = item.wrappedValue
        return HStack(alignment: .top, spacing: 10) {
            if controller.phase == .choosing {
                Toggle("", isOn: item.selected).toggleStyle(.checkbox).labelsHidden()
            } else {
                stateIcon(value.state).frame(width: 16)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(value.update.name).font(.subheadline.bold())
                Text(detail(value)).font(.caption).foregroundStyle(.secondary)
                if case .failed(let message) = value.state {
                    Text(message).font(.caption).foregroundStyle(.red).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if controller.phase != .choosing {
                Text(stateText(value.state)).font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private func detail(_ item: PluginUpdateController.Item) -> String {
        let version = item.update.currentVersion.map { String(localized: "Installed: \($0)") } ?? String(localized: "Installed version unknown")
        return String(localized: "\(version) · from \(item.host)")
    }

    @ViewBuilder
    private func stateIcon(_ state: PluginUpdateController.ItemState) -> some View {
        switch state {
        case .pending: Image(systemName: "circle").foregroundStyle(.secondary)
        case .downloading, .installing: ProgressView().controlSize(.small)
        case .done: Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
        case .failed: Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.red)
        }
    }

    private func stateText(_ state: PluginUpdateController.ItemState) -> String {
        PluginUpdateController.stateText(state)
    }

    @ViewBuilder
    private var footer: some View {
        HStack {
            Spacer()
            switch controller.phase {
            case .choosing, .idle:
                Button("Not Now") { controller.notNow() }
                    .keyboardShortcut(.cancelAction)
                Button("Update") { controller.installSelected() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!controller.anySelected)
            case .installing:
                Button("Update") {}
                    .disabled(true)
            case .finished:
                Button("OK") { controller.finish() }
                    .keyboardShortcut(.defaultAction)
            }
        }
    }
}

extension PluginUpdateController {
    static func stateText(_ state: ItemState) -> String {
        switch state {
        case .pending: return String(localized: "Waiting")
        case .downloading: return String(localized: "Downloading…")
        case .installing: return String(localized: "Installing…")
        case .done: return String(localized: "Updated")
        case .failed: return String(localized: "Failed")
        }
    }
}

/// Presents the update sheet when it belongs to this place (like `PluginTrustPresenter`).
struct PluginUpdatePresenter: ViewModifier {
    let origin: PluginUIOrigin
    /// For main windows: only the focused window presents.
    var store: MumbleStore?

    private var isPresented: Bool {
        let controller = PluginUpdateController.shared
        guard controller.presentedOrigin == origin else { return false }
        if origin == .mainWindow, let store, !PluginCenter.shared.isPresenter(store) { return false }
        return true
    }

    func body(content: Content) -> some View {
        // Dismissal goes through the sheet's buttons; SwiftUI's false is ignored.
        let shown = isPresented // read in body so Observation tracks it
        return content.sheet(isPresented: Binding(get: { shown }, set: { _ in })) {
            PluginUpdateSheet(controller: PluginUpdateController.shared)
        }
    }
}

extension View {
    func pluginUpdateSheet(origin: PluginUIOrigin, store: MumbleStore? = nil) -> some View {
        modifier(PluginUpdatePresenter(origin: origin, store: store))
    }
}
