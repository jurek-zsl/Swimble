import SwiftUI

/// A picture waiting to be sent.
struct ChatAttachment: Equatable {
    let data: Data
    let size: CGSize?

    init(_ data: Data) {
        self.data = data
        size = ChatImageDecoding.pixelSize(of: data).map { CGSize(width: $0.width, height: $0.height) }
    }
}

/// Voice controls, who a message goes to, and the message field. It owns the draft,
/// so typing only redraws this bar.
struct ChatComposeBar: View {
    @Bindable var store: MumbleStore
    @Binding var attachment: ChatAttachment?
    @State private var draft = ""
    @State private var lastSent: String?
    @State private var problem: String?
    @State private var isPreparing = false
    @State private var isPickingPeople = false

    private var destination: MessageDestination? { store.composerDestination }
    private var isPrivate: Bool { if case .users = destination { true } else { false } }
    private var isEmpty: Bool { draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && attachment == nil }
    private var destinationProblem: String? { store.problem(with: destination) }
    private var canSend: Bool { !isEmpty && !isPreparing && destinationProblem == nil }
    private var others: [UserInfo] {
        store.users.filter { $0.sessionId != store.mySessionId }
            .sorted { store.displayName($0).localizedStandardCompare(store.displayName($1)) == .orderedAscending }
    }

    private var placeholder: String {
        guard let destination else { return String(localized: "Message") }
        return isPrivate ? String(localized: "Private message to \(store.name(of: destination))") : String(localized: "Message \(store.name(of: destination))")
    }

    var body: some View {
        VStack(spacing: 10) {
            CaptureChipView()
            FloatingVoiceHUD(store: store).frame(maxWidth: .infinity)
            if let text = problem ?? (isEmpty ? nil : destinationProblem) {
                Label { Text(verbatim: text) } icon: { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange) }
                    .font(.callout)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let attachment { AttachmentCard(attachment: attachment) { self.attachment = nil } }
            HStack(alignment: .bottom, spacing: 8) {
                destinationMenu
                attachMenu
                ChatInputField(text: $draft, placeholder: placeholder, focusRequest: store.composerFocusRequests,
                               names: others.map(store.displayName), onImage: { attachment = ChatAttachment($0) },
                               onSubmit: send, previousMessage: { lastSent })
                    .padding(.horizontal, 12)
                    .padding(.vertical, 5)
                    .background(.quaternary.opacity(0.6), in: .rect(cornerRadius: 10))
                Button(action: send) {
                    Image(systemName: "arrow.up.circle.fill").font(.title).foregroundStyle(canSend ? store.accentTint : .secondary)
                }
                .buttonStyle(.plain)
                .disabled(!canSend)
                .help("Send")
                .accessibilityLabel("Send")
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 12)
        .background(.bar)
        .onChange(of: draft) { problem = nil }
        .onChange(of: attachment) { problem = nil }
        .onChange(of: store.refusedDraft) {
            // The server refused it after it was sent: give it back rather than losing it.
            guard store.refusedDraft != nil else { return }
            store.refusedDraft = nil
            guard draft.isEmpty, let lastSent else { return }
            draft = lastSent
            problem = String(localized: "The server refused this message.")
        }
        .sheet(isPresented: $isPickingPeople) {
            RecipientPicker(store: store, users: others) { store.compose(to: .users($0)) }
        }
    }

    private var destinationMenu: some View {
        Menu {
            if let channel = store.selectedChannelId ?? store.myChannelId {
                let name = store.channelName(for: channel)
                choice(Text(verbatim: name), nil, isOn: store.composerTarget == nil || store.composerTarget == .channel(channel))
                choice(Text("\(name) and Its Subchannels"), .tree(channel))
            }
            Section("Privately To") {
                ForEach(others.prefix(30), id: \.sessionId) { user in choice(Text(verbatim: store.displayName(user)), .users([user.sessionId])) }
                Button("Several People…") { isPickingPeople = true }.disabled(others.isEmpty)
            }
        } label: {
            Image(systemName: isPrivate ? "lock.fill" : "number")
                .foregroundStyle(isPrivate ? .purple : .secondary)
                .frame(width: 26, height: 30)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Choose who gets this message")
        .accessibilityLabel("Send to")
        .accessibilityValue(destination.map(store.name(of:)) ?? "")
    }

    private func choice(_ title: Text, _ target: MessageDestination?, isOn: Bool? = nil) -> some View {
        Toggle(isOn: Binding(get: { isOn ?? (store.composerTarget == target) }, set: { _ in store.compose(to: target) })) { title }
    }

    private var attachMenu: some View {
        Menu {
            Button("Choose Image…") { if let data = ImagePicker.chooseFile() { attachment = ChatAttachment(data) } }
            Button("Paste Image") {
                if let data = ImagePicker.image(on: .general) { attachment = ChatAttachment(data) } else { problem = String(localized: "There is no image on the clipboard.") }
            }
        } label: {
            Image(systemName: "paperclip").frame(width: 26, height: 30)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(store.connectionInfo?.allowHtml == false)
        .help(store.connectionInfo?.allowHtml == false ? "This server doesn't allow images" : "Attach an image")
        .accessibilityLabel("Attach an image")
    }

    /// The draft is only cleared once the message was handed over.
    private func send() {
        guard canSend, let destination else { return }
        let typed = draft
        let html = ChatOutgoingText.html(from: typed)
        guard let attachment else { return finish(store.send(html, to: destination, typed: typed), typed: typed) }
        let budget = OutgoingImage.byteBudget(limit: Int(store.connectionInfo?.maxImageMessageLength ?? 0), textLength: html.count + 8)
        isPreparing = true
        Task {
            let image = await Task.detached(priority: .userInitiated) { OutgoingImage.encode(attachment.data, maxBytes: budget) }.value
            isPreparing = false
            guard let image else {
                problem = String(localized: "This image can't be made small enough for the server.")
                return
            }
            finish(store.send(html.isEmpty ? image.html : "\(html)<br/>\(image.html)", to: destination), typed: typed)
        }
    }

    private func finish(_ refusal: MessageProblem?, typed: String) {
        if let refusal { problem = refusal.text; return }
        if !typed.isEmpty { lastSent = typed }
        // Something typed while an image was being prepared stays.
        if draft == typed { draft = "" }
        attachment = nil
        problem = nil
    }
}

private struct AttachmentCard: View {
    let attachment: ChatAttachment
    let remove: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            InlineChatImage(data: attachment.data, maxHeight: 48)
            VStack(alignment: .leading, spacing: 2) {
                Text("Attached Image").font(.headline)
                if let size = attachment.size { Text("\(Int(size.width)) × \(Int(size.height)) pixels").font(.caption).foregroundStyle(.secondary) }
            }
            Spacer()
            Button(action: remove) { Image(systemName: "xmark.circle.fill").font(.title3).foregroundStyle(.secondary) }
                .buttonStyle(.plain)
                .help("Remove the image")
                .accessibilityLabel("Remove the image")
        }
        .padding(8)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 10))
    }
}

/// Chooses several people for one private message.
private struct RecipientPicker: View {
    let store: MumbleStore
    let users: [UserInfo]
    let choose: ([UInt32]) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var chosen: Set<UInt32> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Private Message to Several People").font(.headline)
            List(users, id: \.sessionId) { user in
                Toggle(isOn: Binding(get: { chosen.contains(user.sessionId) },
                                     set: { if $0 { chosen.insert(user.sessionId) } else { chosen.remove(user.sessionId) } })) {
                    Text(verbatim: store.displayName(user))
                    Text(verbatim: store.channelName(for: user.channelId))
                }
            }
            .frame(minHeight: 220)
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Write Message") { choose(chosen.sorted()); dismiss() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(chosen.isEmpty)
            }
        }
        .padding(20)
        .frame(minWidth: 340, idealWidth: 380, minHeight: 340)
    }
}
