import SwiftUI
import AppKit

// MARK: - Scene

/// Plugin windows (`ui->open_window`): one window per `PluginWindowID`, showing
/// the plugin's `window:<id>` tree. Opened by `.pluginWindowOpener()` when the
/// host asks, closed when the plugin calls `close_window` or its tree goes away.
struct PluginWindowScene: Scene {
    static let windowGroupId = "plugin-window"

    var body: some Scene {
        WindowGroup("Plugin", id: Self.windowGroupId, for: PluginWindowID.self) { $windowID in
            if let windowID {
                PluginWindowView(windowID: windowID).respectsReduceMotion()
            }
        }
        .windowResizability(.contentSize)
        .defaultSize(width: 360, height: 280)
    }
}

// MARK: - Opening

extension View {
    /// Opens plugin windows the host asked for (`PluginCenter.pendingWindowOpen`).
    /// Attached to every server window and plugin window; the first one to see a
    /// request consumes it.
    func pluginWindowOpener() -> some View {
        modifier(PluginWindowOpener())
    }
}

private struct PluginWindowOpener: ViewModifier {
    @Environment(\.openWindow) private var openWindow

    func body(content: Content) -> some View {
        content
            .onChange(of: PluginCenter.shared.pendingWindowOpen) { _, request in
                if request != nil { openPending() }
            }
            .onAppear { openPending() }
    }

    private func openPending() {
        guard let id = PluginCenter.shared.consumeWindowOpenRequest() else { return }
        openWindow(id: PluginWindowScene.windowGroupId, value: id)
    }
}

// MARK: - Window content

struct PluginWindowView: View {
    let windowID: PluginWindowID
    @Environment(\.dismiss) private var dismiss

    private var options: PluginWindowOptions? { PluginCenter.shared.windows[windowID] }
    private var isOpen: Bool { options != nil }
    /// False once the plugin closed the window, or a stage window moved back
    /// into the server window (docked or PiP).
    private var showsAsWindow: Bool { PluginCenter.shared.showsAsWindow(windowID) }
    private var isStage: Bool { options?.isStage ?? false }

    var body: some View {
        let windowOptions = options ?? PluginWindowOptions()
        let width = CGFloat(windowOptions.width ?? 360)
        let height = CGFloat(windowOptions.height ?? 280)
        let resizable = windowOptions.resizable ?? true
        let title = windowOptions.title ?? PluginCenter.shared.displayName(for: windowID.pluginKey)

        content
            .padding(16)
            .frame(minWidth: resizable ? min(width, 200) : width, idealWidth: width, maxWidth: resizable ? .infinity : width,
                   minHeight: resizable ? min(height, 120) : height, idealHeight: height, maxHeight: resizable ? .infinity : height,
                   alignment: .topLeading)
            .navigationTitle(title)
            .background(PluginWindowLevelSetter(floating: windowOptions.floating ?? false).frame(width: 0, height: 0))
            .pluginWindowOpener()
            .toolbar {
                if isStage {
                    ToolbarItem(placement: .primaryAction) {
                        Button {
                            withAnimation(.snappy) {
                                PluginCenter.shared.setStageMode(windowID, .docked)
                            }
                        } label: {
                            Label("Dock in Main Window", systemImage: "dock.arrow.down.rectangle")
                        }
                        .help("Dock in Main Window")
                    }
                }
            }
            .onChange(of: showsAsWindow) { _, shown in
                // Closed by the plugin, or docked / minimized back into the
                // server window: only this NSWindow goes away.
                if !shown { dismiss() }
            }
            .task {
                // A window restored by the system after relaunch has no request
                // behind it (or its stage window is docked right now).
                if !showsAsWindow { dismiss() }
            }
            .onDisappear {
                // Closed by the user: forget it so a later open_window opens it
                // again. A stage window that left window mode is still open
                // (docked or PiP) and must not be closed here.
                if PluginCenter.shared.showsAsWindow(windowID) {
                    PluginCenter.shared.userClosedWindow(windowID)
                }
            }
    }

    @ViewBuilder
    private var content: some View {
        PluginWindowContent(windowID: windowID)
    }
}

/// A plugin window's `window:<id>` tree, shared by the window scene and the
/// docked / PiP stage in the server window.
struct PluginWindowContent: View {
    let windowID: PluginWindowID

    var body: some View {
        if let entry = PluginCenter.shared.entry(pluginKey: windowID.pluginKey, slot: windowID.slot) {
            SUIRenderer(entry: entry)
                .id(PluginSlotKey(pluginKey: windowID.pluginKey, slot: windowID.slot))
        } else {
            ContentUnavailableView("Nothing to Show", systemImage: "puzzlepiece.extension",
                                   description: Text("\(PluginCenter.shared.displayName(for: windowID.pluginKey)) has no content for this window."))
        }
    }
}

/// Applies `floating` (`NSWindow.Level.floating`) to the hosting window.
private struct PluginWindowLevelSetter: NSViewRepresentable {
    let floating: Bool

    func makeNSView(context: Context) -> WindowLevelView {
        let view = WindowLevelView()
        view.floating = floating
        return view
    }

    func updateNSView(_ nsView: WindowLevelView, context: Context) {
        nsView.floating = floating
        nsView.apply()
    }

    final class WindowLevelView: NSView {
        var floating = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            apply()
        }

        func apply() {
            window?.level = floating ? .floating : .normal
        }
    }
}
