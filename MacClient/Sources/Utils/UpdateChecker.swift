import AppKit
import Observation
import SwiftUI

/// Looks for a new version, and installs it when the user says so.
@Observable @MainActor
final class UpdateChecker {
    static let shared = UpdateChecker()
    /// What the last check found, for the settings.
    private(set) var status = ""
    private(set) var checking = false
    private(set) var available: Available?
    /// How much is downloaded, while it is.
    private(set) var progress: Double?
    private(set) var isReady = false
    private(set) var problem: String?

    struct Available: Equatable {
        let version: String
        let page: URL
        let release: UpdateRelease?
        /// Whether this copy can replace itself with it.
        let canInstall: Bool
    }

    @ObservationIgnored private var checkedAtLaunch = false
    @ObservationIgnored private var work: Task<Void, Never>?
    @ObservationIgnored private var staged: URL?
    @ObservationIgnored private var reopens = false
    @ObservationIgnored private var window: NSWindow?
    private static let problemKey = "Swimble_UpdateProblem"

    static var currentVersion: String { Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0" }

    func checkAtLaunchIfEnabled() {
        guard !checkedAtLaunch else { return }
        checkedAtLaunch = true
        // The last update failed while Swimble quit.
        problem = AppDefaults.standard.string(forKey: Self.problemKey)
        AppDefaults.standard.removeObject(forKey: Self.problemKey)
        if SettingsState.shared.checkForUpdatesOnStartup || problem != nil { Task { await check() } }
    }

    /// For the menu, where the answer isn't in sight.
    func checkFromMenu() {
        if available != nil { return show() }
        Task {
            await check()
            guard available == nil else { return }
            let alert = NSAlert()
            alert.messageText = status
            alert.runModal()
        }
    }

    func check() async {
        guard !checking, progress == nil, !isReady else { return }
        checking = true
        defer { checking = false }
        do {
            var request = URLRequest(url: URL(string: "https://api.github.com/repos/jurek-zsl/Swimble/releases/latest")!)
            request.timeoutInterval = 15
            request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
            request.setValue("Swimble", forHTTPHeaderField: "User-Agent")
            let (data, response) = try await URLSession.shared.data(for: request)
            guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw URLError(.badServerResponse) }
            found(try UpdateRelease.parse(data))
        } catch { status = String(localized: "Could not check for updates: \(error.localizedDescription)") }
    }

    func found(_ latest: (version: String, page: URL, release: UpdateRelease?)) {
        let current = Self.currentVersion
        guard current.compare(latest.version, options: .numeric) == .orderedAscending else {
            available = nil
            status = String(localized: "Swimble is up to date (\(current)).")
            return
        }
        status = String(localized: "Swimble \(latest.version) is available.")
        let canInstall = latest.release != nil && UpdateInstaller.canReplace(Bundle.main.bundleURL) && UpdateInstaller.ownRequirement() != nil
        available = Available(version: latest.version, page: latest.page, release: latest.release, canInstall: canInstall)
        show()
    }

    func show() {
        guard !AppDefaults.isTesting else { return }
        if window == nil {
            let new = NSWindow(contentRect: .zero, styleMask: [.titled, .closable], backing: .buffered, defer: true)
            new.title = String(localized: "Software Update")
            new.isReleasedWhenClosed = false
            new.contentViewController = NSHostingController(rootView: UpdateView())
            new.center()
            window = new
        }
        NSApp.activate()
        window?.makeKeyAndOrderFront(nil)
    }

    func close() { window?.close() }

    // MARK: Installing

    func install() {
        guard progress == nil, let release = available?.release else { return }
        problem = nil
        progress = 0
        work = Task {
            do {
                guard let requirement = UpdateInstaller.ownRequirement() else { throw UpdateInstaller.Problem.notInstallable }
                staged = try await UpdateInstaller.prepare(release, replacing: Bundle.main.bundleURL, requirement: requirement) { value in
                    Task { @MainActor in if UpdateChecker.shared.progress != nil { UpdateChecker.shared.progress = value } }
                }
                progress = nil
                isReady = true
                relaunch()
            } catch {
                progress = nil
                if !Task.isCancelled { problem = error.localizedDescription }
            }
        }
    }

    func cancel() { work?.cancel() }

    /// Quits, which installs the update. The user may still say no to quitting;
    /// then it is installed whenever they do quit.
    func relaunch() {
        reopens = true
        NSApp.terminate(nil)
        reopens = false
    }

    func quitting() {
        guard let staged else { return }
        self.staged = nil
        let app = Bundle.main.bundleURL
        do { try UpdateInstaller.install(staged, over: app) } catch {
            AppDefaults.standard.set(error.localizedDescription, forKey: Self.problemKey)
        }
        if reopens { UpdateInstaller.openAfterQuitting(app) }
    }
}

struct UpdateView: View {
    private let updates = UpdateChecker.shared
    @Environment(\.openURL) private var openURL

    var body: some View {
        if let available = updates.available {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 14) {
                    Image(nsImage: NSApp.applicationIconImage).resizable().frame(width: 56, height: 56).accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Swimble \(available.version) is available.").font(.headline)
                        Text("You have \(UpdateChecker.currentVersion).").foregroundStyle(.secondary)
                    }
                }
                if let notes = available.release?.notes, !notes.isEmpty {
                    ScrollView { ReleaseNotes(text: notes).padding(12).frame(maxWidth: .infinity, alignment: .leading) }
                        .frame(height: 220)
                        .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 10))
                }
                if let problem = updates.problem { ProblemLabel(problem) }
                if !available.canInstall { Text("This copy of Swimble can't replace itself. Download the update from the release page.").font(.callout).foregroundStyle(.secondary) }
                if updates.isReady { Text("The update is installed when you quit Swimble.").font(.callout) }
                HStack {
                    Button("View Release") { openURL(available.page) }
                    Spacer()
                    if let progress = updates.progress {
                        ProgressView(value: progress).frame(width: 140).accessibilityLabel("Downloading the update")
                        Button("Cancel") { updates.cancel() }.keyboardShortcut(.cancelAction)
                    } else {
                        Button("Later") { updates.close() }.keyboardShortcut(.cancelAction)
                        if updates.isReady {
                            Button("Relaunch Now") { updates.relaunch() }.keyboardShortcut(.defaultAction)
                        } else if available.canInstall {
                            Button("Install and Relaunch") { updates.install() }.keyboardShortcut(.defaultAction)
                        }
                    }
                }
            }
            .padding(20)
            .frame(width: 480)
        }
    }
}

/// The little Markdown that release notes use: headings, lists, bold and links.
private struct ReleaseNotes: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(text.split(whereSeparator: \.isNewline).enumerated()), id: \.offset) { _, line in
                if line.hasPrefix("#") {
                    Text(Self.inline(line.drop { $0 == "#" || $0 == " " })).font(.headline).padding(.top, 4)
                } else if line.hasPrefix("- ") {
                    HStack(alignment: .firstTextBaseline, spacing: 6) { Text(verbatim: "•"); Text(Self.inline(line.dropFirst(2))) }
                } else {
                    Text(Self.inline(line))
                }
            }
        }
        .textSelection(.enabled)
    }

    private static func inline(_ line: Substring) -> AttributedString {
        (try? AttributedString(markdown: String(line), options: .init(interpretedSyntax: .inlineOnly))) ?? AttributedString(line)
    }
}
