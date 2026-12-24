import SwiftUI

/// Creates a subchannel of `channel`, or changes the channel itself. It stays open
/// until the server accepted the change.
struct ChannelEditorSheet: View {
    let store: MumbleStore
    let channel: ChannelInfo
    let isNew: Bool
    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var parent: UInt32
    @State private var position: Int
    @State private var capacity: Int
    @State private var about = ""
    @State private var isTemporary: Bool
    @State private var isSending = false
    @State private var problem: String?

    init(store: MumbleStore, channel: ChannelInfo, isNew: Bool) {
        self.store = store
        self.channel = channel
        self.isNew = isNew
        _name = State(initialValue: isNew ? "" : channel.name)
        _parent = State(initialValue: isNew ? channel.id : channel.parentId ?? 0)
        _position = State(initialValue: isNew ? 0 : Int(channel.position))
        _capacity = State(initialValue: isNew ? 0 : Int(channel.maxUsers))
        _isTemporary = State(initialValue: isNew && !store.mayCreateSubchannel(in: channel.id, temporary: false))
    }

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }

    /// Everything but the channel itself and what is below it.
    private var possibleParents: [ChannelInfo] {
        let byId = Dictionary(store.channels.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return store.channels.filter { candidate in
            var seen: Set<UInt32> = [], cursor: UInt32? = candidate.id
            while let id = cursor, seen.insert(id).inserted {
                if id == channel.id { return false }
                cursor = byId[id]?.parentId
            }
            return true
        }
        .sorted { path(of: $0).localizedStandardCompare(path(of: $1)) == .orderedAscending }
    }

    private func path(of channel: ChannelInfo) -> String {
        channel.id == 0 ? channel.name : ChannelPath.components(of: channel.id, in: store.channels).joined(separator: " › ")
    }

    var body: some View {
        Form {
            Section {
                TextField("Name", text: $name)
                if !isNew, channel.id != 0 {
                    Picker("Inside", selection: $parent) {
                        ForEach(possibleParents, id: \.id) { Text(verbatim: path(of: $0)).tag($0.id) }
                    }
                }
                if isNew {
                    TextField("Description (optional)", text: $about, axis: .vertical).lineLimit(1...4)
                    Toggle("Temporary", isOn: $isTemporary)
                        .disabled(!store.mayCreateSubchannel(in: channel.id, temporary: true) || !store.mayCreateSubchannel(in: channel.id, temporary: false))
                        .help("Removed when the last person leaves")
                }
            } header: {
                Text(isNew ? "New Subchannel of \(channel.name)" : "Edit \(channel.name)")
            }
            Section {
                TextField("Position", value: $position, format: .number)
                if !isNew { TextField("User limit", value: $capacity, format: .number, prompt: Text("0")) }
            } footer: {
                Text(isNew ? "Channels are sorted by position, then by name." : "Channels are sorted by position, then by name. A user limit of 0 uses the server's own limit.")
            }
            if let problem { Label { Text(verbatim: problem) } icon: { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange) } }
        }
        .formStyle(.grouped)
        .frame(width: 440)
        .fixedSize(horizontal: false, vertical: true)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            ToolbarItem(placement: .confirmationAction) {
                Button(isNew ? "Create" : "Save", action: save).disabled(trimmed.isEmpty || isSending)
            }
        }
    }

    private func save() {
        isSending = true
        problem = nil
        let position = Int32(clamping: position)
        let id = isNew
            ? store.createChannel(parentId: channel.id, name: trimmed, description: about.isEmpty ? "" : ChatOutgoingText.html(from: about), position: position, isTemporary: isTemporary)
            : store.editChannel(channel, name: trimmed, parent: channel.id == 0 ? nil : parent, position: position, maxUsers: UInt32(clamping: max(0, capacity)))
        Task {
            let outcome = await store.outcome(of: id)
            isSending = false
            if let text = outcome.problem { problem = text } else { dismiss() }
        }
    }
}
