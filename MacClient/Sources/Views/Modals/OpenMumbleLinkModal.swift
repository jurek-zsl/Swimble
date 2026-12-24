import AppKit
import SwiftUI

/// Opens a mumble:// link that was typed or pasted.
public struct OpenMumbleLinkModal: View {
    let store: MumbleStore
    @State private var text = ""
    @State private var isAskingToLeave = false
    @Environment(\.dismiss) private var dismiss

    private var link: MumbleLinkInfo? { MumbleURLParser.parse(string: text.trimmingCharacters(in: .whitespacesAndNewlines)) }

    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        Form {
            Section {
                TextField("Link", text: $text, prompt: Text(verbatim: "mumble://name@mumble.example.com/Lobby"), axis: .vertical)
                if let link {
                    LabeledContent("Server") { Text(verbatim: "\(link.host):\(link.port)") }
                    if let name = link.username, !name.isEmpty { LabeledContent("Username") { Text(verbatim: name) } }
                    if !link.channelPath.isEmpty { LabeledContent("Channel") { Text(verbatim: link.channelPath.joined(separator: " › ")) } }
                    if link.password != nil { Text("The link contains a password.").foregroundStyle(.secondary) }
                } else if !text.isEmpty {
                    ProblemLabel(String(localized: "This is not a mumble:// link."))
                }
            } header: { Text("Open a Mumble Link").font(.headline) }
        }
        .formStyle(.grouped)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            ToolbarItem(placement: .confirmationAction) { Button("Connect", action: connect).disabled(link == nil) }
        }
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear {
            if let copied = NSPasteboard.general.string(forType: .string), copied.lowercased().hasPrefix("mumble://") { text = copied }
        }
        .confirmationDialog("Leave \(store.sessionTitle)?", isPresented: $isAskingToLeave) {
            Button("Leave and Connect", role: .destructive, action: open)
        } message: { Text("This window is connected to another server.") }
    }

    private func connect() {
        guard let link else { return }
        let isElsewhere = store.connectionStatus == .connected
            && !(store.activeBookmark?.host.caseInsensitiveCompare(link.host) == .orderedSame && store.activeBookmark?.port == link.port)
        if isElsewhere { isAskingToLeave = true } else { open() }
    }

    private func open() {
        guard let link else { return }
        dismiss()
        store.handleMumbleLink(link)
    }
}
