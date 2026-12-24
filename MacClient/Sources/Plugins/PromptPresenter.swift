import SwiftUI

// MARK: - Presenter

/// One plugin sheet: a `swimble.prompts` prompt, a bind request or a
/// permission request. All three are titled "‹Plugin› asks".
enum PluginSheetItem: Identifiable, Hashable {
    case prompt(PluginPrompt)
    case bind(PluginBindRequest)
    case permissions(PluginPermissionRequest)

    var id: String {
        switch self {
        case .prompt(let prompt): return "prompt:\(prompt.id)"
        case .bind(let request): return "bind:\(request.id)"
        case .permissions(let request): return "permissions:\(request.id)"
        }
    }
}

extension View {
    /// Presents plugin prompts, bind requests and permission requests in this
    /// server window: requests that name this window's connection, and
    /// requests without a connection when this is the focused window.
    func pluginPrompts(store: MumbleStore) -> some View {
        modifier(PluginPromptPresenter(store: store))
    }
}

struct PluginPromptPresenter: ViewModifier {
    let store: MumbleStore

    /// The request this window shows now, oldest first.
    private var current: PluginSheetItem? {
        let center = PluginCenter.shared
        let conn = store.pluginConnection
        let isPresenter = center.isPresenter(store)
        func belongsHere(_ requestConn: Int32?) -> Bool {
            if let requestConn, requestConn >= 0 { return requestConn == conn }
            return isPresenter
        }
        if let prompt = center.prompts.first(where: { belongsHere($0.conn) }) { return .prompt(prompt) }
        if let request = center.permissionRequests.first, isPresenter { return .permissions(request) }
        if let request = center.bindRequests.first(where: { $0.conn == conn }) { return .bind(request) }
        return nil
    }

    func body(content: Content) -> some View {
        let item = current
        // The binding never writes back: every sheet answers explicitly (its
        // buttons, or Escape through `onExitCommand`), so a sheet replaced by
        // the next request can never cancel that request by accident.
        return content.sheet(item: Binding(get: { item }, set: { _ in })) { item in
            Group {
                switch item {
                case .prompt(let prompt):
                    PluginPromptSheet(prompt: prompt)
                case .bind(let request):
                    PluginBindSheet(request: request, store: store)
                case .permissions(let request):
                    PluginPermissionSheet(request: request)
                }
            }
            .interactiveDismissDisabled()
            .onExitCommand { PluginPromptPresenter.cancel(item) }
        }
    }

    @MainActor
    static func cancel(_ item: PluginSheetItem) {
        let center = PluginCenter.shared
        switch item {
        case .prompt(let prompt):
            if center.prompts.contains(where: { $0.id == prompt.id }) { center.dismissPrompt(prompt) }
        case .bind(let request):
            if center.bindRequests.contains(request) { center.answerBind(request, allow: false) }
        case .permissions(let request):
            if center.permissionRequests.contains(where: { $0.id == request.id }) { center.answerPermissions(request, granted: []) }
        }
    }
}

// MARK: - Shared chrome

/// "‹Plugin› asks" header used by every plugin sheet.
private struct PluginAsksHeader: View {
    let pluginName: String
    let title: String
    let message: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("\(pluginName) asks", systemImage: "puzzlepiece.extension.fill")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.secondary)
            Text(title)
                .font(.title3.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)
            if let message, !message.isEmpty {
                Text(message)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: - Prompt sheet

/// A `swimble.prompts` sheet: title, message, `text` / `secure` / `toggle`
/// fields and 1–4 buttons (`default`, `cancel`, `destructive`). Answers
/// `{"button","fields":{id: value}}`.
struct PluginPromptSheet: View {
    let prompt: PluginPrompt

    @State private var texts: [String: String] = [:]
    @State private var toggles: [String: Bool] = [:]

    init(prompt: PluginPrompt) {
        self.prompt = prompt
        var texts: [String: String] = [:]
        var toggles: [String: Bool] = [:]
        for field in prompt.fields {
            if field.type == "toggle" { toggles[field.id] = field.value?.boolValue ?? false }
            else { texts[field.id] = field.value?.stringValue ?? "" }
        }
        _texts = State(initialValue: texts)
        _toggles = State(initialValue: toggles)
    }

    /// The first `default` button answers Return.
    private var defaultButtonId: String? {
        prompt.buttons.first { ($0.role ?? "default") == "default" }?.id
    }

    private var fieldValues: [String: PluginJSON] {
        var values: [String: PluginJSON] = [:]
        for field in prompt.fields {
            values[field.id] = field.type == "toggle" ? .bool(toggles[field.id] ?? false) : .string(texts[field.id] ?? "")
        }
        return values
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            PluginAsksHeader(pluginName: prompt.pluginName, title: prompt.title, message: prompt.message)

            if !prompt.fields.isEmpty {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(prompt.fields) { field in
                        fieldView(field)
                    }
                }
            }

            HStack(spacing: 10) {
                Spacer()
                ForEach(prompt.buttons) { button in
                    buttonView(button)
                }
            }
        }
        .padding(20)
        .frame(width: 420)
    }

    @ViewBuilder
    private func fieldView(_ field: PluginPromptField) -> some View {
        let label = field.label ?? ""
        switch field.type {
        case "toggle":
            Toggle(label, isOn: Binding(
                get: { toggles[field.id] ?? false },
                set: { toggles[field.id] = $0 }
            ))
        case "secure":
            SecureField(label, text: Binding(
                get: { texts[field.id] ?? "" },
                set: { texts[field.id] = $0 }
            ))
            .textFieldStyle(.roundedBorder)
        default:
            TextField(label, text: Binding(
                get: { texts[field.id] ?? "" },
                set: { texts[field.id] = $0 }
            ))
            .textFieldStyle(.roundedBorder)
        }
    }

    @ViewBuilder
    private func buttonView(_ button: PluginPromptButton) -> some View {
        let role: ButtonRole? = button.role == "cancel" ? .cancel : (button.role == "destructive" ? .destructive : nil)
        let base = Button(role: role) {
            PluginCenter.shared.answerPrompt(prompt, buttonId: button.id, fields: fieldValues)
        } label: {
            Text(button.label)
                .frame(minWidth: 64)
        }
        if button.id == defaultButtonId {
            base.keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
        } else if button.role == "cancel" {
            base.keyboardShortcut(.cancelAction)
        } else {
            base
        }
    }
}

// MARK: - Bind request

/// "Use ‹plugin› in this window" asked by the plugin (`connections->bind_request`).
struct PluginBindSheet: View {
    let request: PluginBindRequest
    let store: MumbleStore

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            PluginAsksHeader(pluginName: request.pluginName,
                             title: String(localized: "Use \(request.pluginName) in this window?"),
                             message: String(localized: "\(request.pluginName) is currently attached to another server window. It works with one connection at a time; switching moves it to \(store.activeBookmark?.name ?? "this server")."))
            HStack(spacing: 10) {
                Spacer()
                Button("Not Now", role: .cancel) {
                    PluginCenter.shared.answerBind(request, allow: false)
                }
                .keyboardShortcut(.cancelAction)
                Button("Use Here") {
                    PluginCenter.shared.answerBind(request, allow: true)
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .frame(width: 420)
    }
}

// MARK: - Permission request

/// A plugin asks for more capabilities (`swimble.permissions`).
struct PluginPermissionSheet: View {
    let request: PluginPermissionRequest
    @State private var selected: Set<String>

    init(request: PluginPermissionRequest) {
        self.request = request
        _selected = State(initialValue: Set(request.caps))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            PluginAsksHeader(pluginName: request.pluginName,
                             title: String(localized: "Allow additional access?"),
                             message: request.reason.isEmpty ? nil : request.reason)

            VStack(alignment: .leading, spacing: 6) {
                ForEach(request.caps, id: \.self) { capability in
                    Toggle(PluginPermissionSheet.title(for: capability), isOn: Binding(
                        get: { selected.contains(capability) },
                        set: { isOn in
                            if isOn { selected.insert(capability) } else { selected.remove(capability) }
                        }
                    ))
                }
            }

            Text(PluginCenter.privilegeNotice)
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            HStack(spacing: 10) {
                Spacer()
                Button("Don't Allow", role: .cancel) {
                    PluginCenter.shared.answerPermissions(request, granted: [])
                }
                .keyboardShortcut(.cancelAction)
                Button("Allow") {
                    PluginCenter.shared.answerPermissions(request, granted: request.caps.filter(selected.contains))
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(20)
        .frame(width: 420)
    }

    /// Readable name for a capability string (`"capture_screen"` → "Capture screen").
    static func title(for capability: String) -> String {
        let words = capability.replacingOccurrences(of: "_", with: " ").replacingOccurrences(of: ".", with: " ")
        return words.prefix(1).uppercased() + words.dropFirst()
    }
}
