import SwiftUI

/// Human-readable names for the extension ABI capabilities.
enum PluginCapabilityText {
    static func title(_ capability: String) -> String {
        switch capability {
        case "ui": return String(localized: "Show interface in Swimble")
        case "storage": return String(localized: "Store data")
        case "secrets": return String(localized: "Store secrets in Keychain")
        case "notify": return String(localized: "Post notifications")
        case "prompts": return String(localized: "Ask you questions")
        case "net_plugin_data": return String(localized: "Exchange plugin data with other users")
        case "chat_read": return String(localized: "Read chat messages")
        case "chat_write": return String(localized: "Send chat messages and cards")
        case "chat_filter": return String(localized: "Rewrite chat and add slash commands")
        case "server_actions": return String(localized: "Perform server actions (move, mute, kick…)")
        case "shortcuts": return String(localized: "Offer bindable shortcuts")
        case "overlay": return String(localized: "Add to the speaker overlay")
        case "video": return String(localized: "Show video")
        case "capture_screen": return String(localized: "Share your screen or windows")
        case "capture_camera": return String(localized: "Use your camera")
        case "capture_audio": return String(localized: "Capture system audio")
        case "audio_source": return String(localized: "Play audio")
        case "audio_transmit": return String(localized: "Transmit audio to the server")
        case "multi_connection": return String(localized: "Use every server window at once")
        case "open_url": return String(localized: "Open links in your browser")
        default: return capability
        }
    }

    static func icon(_ capability: String) -> String {
        switch capability {
        case "capture_screen": return "rectangle.on.rectangle"
        case "capture_camera": return "camera.fill"
        case "capture_audio", "audio_source", "audio_transmit": return "speaker.wave.2.fill"
        case "chat_read", "chat_write", "chat_filter": return "bubble.left.fill"
        case "server_actions": return "server.rack"
        case "secrets": return "key.fill"
        case "notify", "prompts": return "bell.fill"
        case "net_plugin_data", "multi_connection": return "network"
        default: return "checkmark.shield"
        }
    }
}

/// Shown on first enable and whenever a plugin library's hash changes: the
/// file, its SHA-256, its code signature, the requested capabilities and the
/// honest full-privileges warning. Trusting records the hash and grants, then
/// enables the plugin.
struct PluginTrustSheet: View {
    let request: PluginTrustRequest
    @State private var grants: Set<String>
    @State private var working = false

    init(request: PluginTrustRequest) {
        self.request = request
        // Requested capabilities start granted; the user can switch them off.
        _grants = State(initialValue: Set(request.info.requestedCaps).union(request.info.grantedCaps))
    }

    private var info: PluginInfo { request.info }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label(info.trustOutdated ? "Plugin Library Changed" : "Trust “\(info.name)”?", systemImage: "puzzlepiece.extension.fill")
                .font(.title2.bold())
            if info.trustOutdated {
                Text("The library of this plugin changed since you last trusted it. Review it before it runs again.")
                    .foregroundStyle(.secondary)
            }

            warning

            VStack(alignment: .leading, spacing: 6) {
                detailRow(String(localized: "Name"), [info.name, info.version.map { String(localized: "version \($0)") }].compactMap { $0 }.joined(separator: " · "))
                if let author = info.author, !author.isEmpty { detailRow(String(localized: "Author"), author) }
                detailRow(String(localized: "Kind"), PluginKindText.title(info.kind))
                detailRow(String(localized: "File"), info.path, monospaced: true)
                detailRow(String(localized: "SHA-256"), request.sha256, monospaced: true)
                signatureRow
            }

            if !info.requestedCaps.isEmpty {
                Divider()
                Text("Requested capabilities").font(.headline)
                Text(PluginCenter.privilegeNotice).font(.caption).foregroundStyle(.secondary)
                ForEach(info.requestedCaps, id: \.self) { capability in
                    Toggle(isOn: Binding(get: { grants.contains(capability) }, set: { on in
                        if on { grants.insert(capability) } else { grants.remove(capability) }
                    })) {
                        Label(PluginCapabilityText.title(capability), systemImage: PluginCapabilityText.icon(capability))
                    }
                    .toggleStyle(.switch)
                }
            }

            HStack {
                Button("Don't Trust", role: .cancel) {
                    working = true
                    Task { await PluginCenter.shared.declineTrust(request) }
                }
                .keyboardShortcut(.cancelAction)
                Spacer()
                Button(request.enableAfterTrust ? "Trust and Enable" : "Trust") {
                    working = true
                    let chosen = Array(grants).sorted()
                    Task { await PluginCenter.shared.confirmTrust(request, grants: chosen) }
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
            }
            .disabled(working)
        }
        .padding(24)
        .frame(width: 600)
        .interactiveDismissDisabled()
    }

    private var warning: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
                .font(.title3)
            VStack(alignment: .leading, spacing: 4) {
                Text("Plugins have full privileges").font(.headline)
                Text("A plugin runs inside Swimble as native code. It can use your microphone, camera and screen access, read your keystrokes while Swimble is focused, access your Keychain items for Swimble and your files, and crash Swimble. Only trust plugins from authors you trust.")
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder
    private var signatureRow: some View {
        if let signing = info.signing {
            detailRow("Signed by", signing)
        } else {
            HStack(alignment: .firstTextBaseline) {
                Text("Signed by").font(.caption.bold()).frame(width: 80, alignment: .leading)
                Label("Not signed, or the signature is not valid", systemImage: "xmark.seal")
                    .font(.caption)
                    .foregroundStyle(.red)
            }
        }
    }

    private func detailRow(_ title: String, _ value: String, monospaced: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title).font(.caption.bold()).frame(width: 80, alignment: .leading)
            Text(value)
                .font(monospaced ? .system(.caption, design: .monospaced) : .caption)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

enum PluginKindText {
    static func title(_ kind: PluginApiKind) -> String {
        switch kind {
        case .unknown: return String(localized: "Not loaded yet")
        case .legacy: return String(localized: "Legacy (positional)")
        case .modern: return String(localized: "Modern (Mumble API)")
        case .extension: return String(localized: "Extension (Swimble)")
        }
    }
}

/// Presents the pending trust sheet when it belongs to this place.
struct PluginTrustPresenter: ViewModifier {
    let origin: PluginUIOrigin
    /// For main windows: only the focused window presents.
    var store: MumbleStore?

    private var request: PluginTrustRequest? {
        let center = PluginCenter.shared
        guard let request = center.pendingTrust, request.origin == origin else { return nil }
        if origin == .mainWindow, let store, !center.isPresenter(store) { return nil }
        return request
    }

    func body(content: Content) -> some View {
        // Dismissal always goes through the sheet's buttons, which resolve
        // the request; the setter therefore ignores SwiftUI's nil.
        let current = request // read in body so Observation tracks it
        return content.sheet(item: Binding(get: { current }, set: { _ in })) { request in
            PluginTrustSheet(request: request)
        }
    }
}

extension View {
    func pluginTrustSheet(origin: PluginUIOrigin, store: MumbleStore? = nil) -> some View {
        modifier(PluginTrustPresenter(origin: origin, store: store))
    }
}
