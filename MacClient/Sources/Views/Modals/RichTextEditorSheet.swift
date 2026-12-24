import SwiftUI

/// Edits our own comment or a channel's description as text or HTML, with a
/// preview. It stays open until the server accepted the change.
struct RichTextEditorSheet: View {
    enum Subject: Hashable { case ownComment, channel(ChannelInfo) }

    let store: MumbleStore
    let subject: Subject
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var showsPreview = false
    /// False until the current text arrived, so saving can't wipe one that never did.
    @State private var isLoaded = false
    @State private var loadTimedOut = false
    @State private var isSending = false
    @State private var isDropTarget = false
    @State private var problem: String?

    /// nil while the current text is on its way; empty when there is none.
    private var current: String? {
        switch subject {
        case .ownComment:
            guard let me = store.myself else { return nil }
            return me.commentHash == nil ? "" : store.comment(for: me)
        case .channel(let channel):
            let channel = store.channels.first { $0.id == channel.id } ?? channel
            return channel.descriptionHash == nil ? "" : store.channelDescription(for: channel)
        }
    }

    private var mayAttach: Bool { store.connectionInfo?.allowHtml != false }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    switch subject {
                    case .ownComment:
                        Text("Your Comment").font(.headline)
                        Text("Everyone on this server can read it.").font(.callout).foregroundStyle(.secondary)
                    case .channel(let channel):
                        Text("Description of \(channel.name)").font(.headline)
                        Text("Shown to everyone who can see the channel.").font(.callout).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                Picker("View", selection: $showsPreview) {
                    Text("Edit").tag(false)
                    Text("Preview").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
            }
            Group {
                if showsPreview {
                    ScrollView { ChatContentView(html: text).padding(10).frame(maxWidth: .infinity, alignment: .leading) }
                } else {
                    TextEditor(text: $text).font(.body.monospaced()).scrollContentBackground(.hidden).padding(6)
                        .accessibilityLabel("Text or HTML")
                }
            }
            .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 8))
            .overlay { RoundedRectangle(cornerRadius: 8).strokeBorder(isDropTarget ? AnyShapeStyle(store.accentTint) : AnyShapeStyle(.separator)) }
            .overlay { if !isLoaded { loading } }
            .dropDestination(for: URL.self) { urls, _ in
                guard isLoaded, mayAttach, let data = urls.lazy.compactMap(ImagePicker.read).first else { return false }
                embed(data)
                return true
            } isTargeted: { isDropTarget = $0 }
            if let problem { Label { Text(verbatim: problem) } icon: { Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange) } }
            HStack {
                Button("Add Image…") { if let data = ImagePicker.chooseFile() { embed(data) } }.disabled(!isLoaded || !mayAttach)
                Button("Paste Image") {
                    if let data = ImagePicker.image(on: .general) { embed(data) } else { problem = String(localized: "There is no image on the clipboard.") }
                }
                .disabled(!isLoaded || !mayAttach)
                if case .ownComment = subject { Button("Set Avatar…") { AvatarPicker.choose(for: store) } }
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Save", action: save).keyboardShortcut("s", modifiers: .command).buttonStyle(.borderedProminent).disabled(!isLoaded || isSending)
            }
        }
        .padding(20)
        .frame(minWidth: 480, idealWidth: 580, minHeight: 340, idealHeight: 440)
        .onChange(of: current, initial: true) { _, arrived in
            guard !isLoaded, let arrived else { return }
            text = arrived
            isLoaded = true
        }
        .task {
            guard (try? await Task.sleep(for: .seconds(8))) != nil else { return }
            loadTimedOut = true
        }
    }

    private var loading: some View {
        VStack(spacing: 10) {
            if loadTimedOut {
                Text("The current text couldn't be loaded. If you save now, it is replaced.").foregroundStyle(.secondary)
                Button("Start with an Empty Text") { isLoaded = true }
            } else {
                ProgressView().controlSize(.small)
                Text("Loading the current text…").foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.regularMaterial, in: .rect(cornerRadius: 8))
    }

    private func embed(_ data: Data) {
        let budget = OutgoingImage.byteBudget(limit: Int(store.connectionInfo?.maxImageMessageLength ?? 0), textLength: text.count + 8)
        Task {
            let image = await Task.detached { OutgoingImage.encode(data, maxBytes: budget, maxPixelSize: 1000) }.value
            guard let image else { problem = String(localized: "This image can't be made small enough for the server."); return }
            problem = nil
            text += (text.isEmpty ? "" : "\n") + "<p>\(image.html)</p>"
        }
    }

    private func save() {
        // Plain text keeps its line breaks and symbols; HTML goes out as written.
        let isHTML = text.range(of: #"<[A-Za-z!/][^<>]*>"#, options: .regularExpression) != nil
        let html = isHTML ? text : ChatOutgoingText.html(from: text)
        if let refusal = html.isEmpty ? nil : MessageProblem(store.client.checkMessage(message: html)) { problem = refusal.text; return }
        isSending = true
        problem = nil
        let id = switch subject {
        case .ownComment: store.setComment(comment: html)
        case .channel(let channel): store.setChannelDescription(channelId: channel.id, description: html)
        }
        Task {
            let outcome = await store.outcome(of: id)
            isSending = false
            if let text = outcome.problem { problem = text } else { dismiss() }
        }
    }
}
