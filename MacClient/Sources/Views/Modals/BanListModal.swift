import SwiftUI

/// The server's ban list. Changes are collected and written together, because the
/// server only knows "replace the whole list"; if it changed in the meantime,
/// nothing is written.
public struct BanListModal: View {
    let store: MumbleStore
    /// What the server had when editing started, and what it should become.
    @State private var base: [BanEntryInfo] = []
    @State private var bans: [BanEntryInfo] = []
    @State private var search = ""
    @State private var selection: Int?
    @State private var editing: Edit?
    @State private var isSaving = false
    @State private var problem: String?

    private struct Edit: Identifiable {
        let id = UUID()
        let index: Int?
        let ban: BanEntryInfo
    }

    public init(store: MumbleStore) { self.store = store }

    private var hasChanges: Bool { bans != base }
    private var isLoading: Bool { store.banListState == .loading }

    private var visible: [Int] {
        bans.indices.filter { index in
            search.isEmpty || [bans[index].ip, bans[index].name, bans[index].reason, bans[index].hash].contains { $0.localizedStandardContains(search) }
        }
    }

    public var body: some View {
        DialogFrame(title: "Ban List", subtitle: "Who can't connect to \(store.sessionTitle)", icon: "nosign", tint: .red, isLoading: isLoading || isSaving,
                    reload: { problem = nil; store.requestBanList() }) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    TextField("Search", text: $search, prompt: Text("Search bans")).textFieldStyle(.roundedBorder)
                    Button("Add Ban…") { editing = Edit(index: nil, ban: BanEntryInfo(ip: "", mask: 32, name: "", hash: "", reason: "", start: "", duration: 0)) }
                        .disabled(store.banListState != .loaded)
                }
                List(selection: $selection) {
                    ForEach(visible, id: \.self) { index in
                        row(bans[index]).tag(index)
                            .contextMenu { actions(index) }
                    }
                }
                .overlay {
                    if let text = store.banListState.problem {
                        ContentUnavailableView("Can't Load the Ban List", systemImage: "exclamationmark.triangle", description: Text(verbatim: text))
                    } else if bans.isEmpty, store.banListState == .loaded {
                        ContentUnavailableView("No Bans", systemImage: "checkmark.circle")
                    } else if visible.isEmpty, !search.isEmpty {
                        ContentUnavailableView.search(text: search)
                    }
                }
                if let problem { ProblemLabel(problem) }
                HStack {
                    if let selection, bans.indices.contains(selection) { actions(selection) }
                    Spacer()
                    Button("Revert") { bans = base; selection = nil; problem = nil }.disabled(!hasChanges || isSaving)
                    Button("Save Changes", action: save).buttonStyle(.borderedProminent).disabled(!hasChanges || isSaving)
                }
            }
            .padding(20)
        }
        .frame(minWidth: 540, idealWidth: 640, minHeight: 400, idealHeight: 520)
        .interactiveDismissDisabled(hasChanges)
        .onAppear { store.requestBanList() }
        .onChange(of: store.banListState) { if store.banListState == .loaded { adopt() } }
        .sheet(item: $editing) { edit in
            BanEditor(ban: edit.ban, allowsCertificateOnly: store.connectionInfo?.selectiveBans == true) { ban in
                if let index = edit.index, bans.indices.contains(index) { bans[index] = ban } else { bans.append(ban) }
            }
        }
    }

    /// Takes over the server's list, unless that would throw away edits.
    private func adopt() {
        if hasChanges, store.banList != base {
            problem = String(localized: "The list on the server changed while you were editing. Revert to see it.")
        } else if !hasChanges {
            bans = store.banList
        }
        base = store.banList
        selection = nil
    }

    private func save() {
        isSaving = true
        problem = nil
        Task {
            let outcome = await store.updateBanList(from: base, to: bans)
            isSaving = false
            if let text = outcome.problem { problem = text } else { base = bans; store.requestBanList() }
        }
    }

    @ViewBuilder private func actions(_ index: Int) -> some View {
        Button("Edit…") { editing = Edit(index: index, ban: bans[index]) }
        Button("Remove", role: .destructive) { bans.remove(at: index); selection = nil }
    }

    private func row(_ ban: BanEntryInfo) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(verbatim: ban.name.isEmpty ? BanText.address(ban) : ban.name).font(.headline)
                if !ban.name.isEmpty, !ban.ip.isEmpty { Text(verbatim: BanText.address(ban)).monospacedDigit().foregroundStyle(.secondary) }
                Spacer()
                Text(verbatim: BanText.end(ban)).foregroundStyle(.secondary)
            }
            if !ban.reason.isEmpty { Text(verbatim: ban.reason) }
            HStack {
                if let start = Format.serverDate(ban.start) { Text("Since \(start)") }
                if !ban.hash.isEmpty { Text("Certificate \(String(ban.hash.prefix(12)))…").monospaced() }
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.vertical, 3)
        .accessibilityElement(children: .combine)
    }
}

enum BanText {
    static func address(_ ban: BanEntryInfo) -> String {
        guard !ban.ip.isEmpty else { return String(localized: "Certificate only") }
        let isWhole = ban.mask == (ban.ip.contains(":") ? 128 : 32)
        return isWhole ? ban.ip : "\(ban.ip)/\(ban.mask)"
    }
    static func end(_ ban: BanEntryInfo) -> String {
        ban.duration == 0 ? String(localized: "Permanent") : Format.seconds(ban.duration) ?? ""
    }
}

private struct BanEditor: View {
    let original: BanEntryInfo
    let allowsCertificateOnly: Bool
    let done: (BanEntryInfo) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var ban: BanEntryInfo
    @State private var isPermanent: Bool
    @State private var hours: Int

    init(ban: BanEntryInfo, allowsCertificateOnly: Bool, done: @escaping (BanEntryInfo) -> Void) {
        original = ban
        self.allowsCertificateOnly = allowsCertificateOnly
        self.done = done
        _ban = State(initialValue: ban)
        _isPermanent = State(initialValue: ban.duration == 0)
        _hours = State(initialValue: ban.duration == 0 ? 24 : max(1, Int(ban.duration) / 3600))
    }

    private var result: BanEntryInfo {
        var result = ban
        result.ip = ban.ip.trimmingCharacters(in: .whitespacesAndNewlines)
        result.hash = ban.hash.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        // An untouched end keeps its exact seconds.
        let wasPermanent = original.duration == 0
        if isPermanent { result.duration = 0 } else if wasPermanent || hours != max(1, Int(original.duration) / 3600) { result.duration = UInt32(clamping: hours * 3600) }
        return result
    }
    private var isValid: Bool { Swimble.isValidBan(ban: result, certificateOnly: allowsCertificateOnly) }

    var body: some View {
        Form {
            TextField("Address", text: $ban.ip, prompt: Text(verbatim: "203.0.113.7"))
                .onChange(of: ban.ip) { old, new in
                    // Switching between IPv4 and IPv6 changes what "one address" means.
                    if new.contains(":") != old.contains(":") { ban.mask = new.contains(":") ? 128 : 32 }
                }
            LabeledContent("Prefix length") {
                Stepper(value: Binding(get: { Int(ban.mask) }, set: { ban.mask = UInt32($0) }), in: 8...(ban.ip.contains(":") ? 128 : 32)) {
                    Text(verbatim: "/\(ban.mask)").monospacedDigit()
                }
            }
            TextField("Certificate (SHA-1)", text: $ban.hash)
            TextField("Name", text: $ban.name)
            TextField("Reason", text: $ban.reason)
            Toggle("Permanent", isOn: $isPermanent)
            if !isPermanent {
                LabeledContent("Ends after") {
                    HStack {
                        TextField("Hours", value: $hours, format: .number).labelsHidden().frame(width: 70)
                        Text("hours")
                        Menu("Presets") {
                            Button("1 hour") { hours = 1 }
                            Button("1 day") { hours = 24 }
                            Button("1 week") { hours = 168 }
                            Button("30 days") { hours = 720 }
                        }
                        .fixedSize()
                    }
                }
            }
            if !isValid, !ban.ip.isEmpty || !ban.hash.isEmpty {
                ProblemLabel(allowsCertificateOnly ? MumbleErrorText.text(for: MumbleError.InvalidBan) : String(localized: "This server needs a valid address for every ban."))
            }
        }
        .formStyle(.grouped)
        .frame(width: 440)
        .fixedSize(horizontal: false, vertical: true)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            ToolbarItem(placement: .confirmationAction) { Button("OK") { done(result); dismiss() }.disabled(!isValid || !isPermanent && hours < 1) }
        }
    }
}
