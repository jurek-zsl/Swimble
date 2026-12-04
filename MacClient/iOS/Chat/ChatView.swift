import SwiftUI
import UIKit

/// The chat screen: channel and private messages, newest at the bottom, with
/// the composer pinned above the keyboard. While it is on screen (in any
/// window) incoming messages count as read.
struct ChatView: View {
    let store: MumbleStore
    @Environment(ChatVisibilityTracker.self) private var visibility
    @Environment(ChatComposerState.self) private var composer
    /// Identifies this chat view to the visibility tracker.
    @State private var viewID = UUID()

    private var lastIndex: Int? { store.chatMessages.indices.last }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    ForEach(Array(store.chatMessages.enumerated()), id: \.offset) { index, message in
                        let kind = ChatMessageKind(message, mySessionId: store.mySessionId)
                        ChatMessageRow(
                            message: message,
                            kind: kind,
                            recipientName: recipientName(kind),
                            accent: store.accentTint,
                            reply: ChatTarget.reply(to: message, mySessionId: store.mySessionId)
                                .map { target in { composer.reply(to: target) } })
                        .id(index)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .defaultScrollAnchor(.bottom)
            .scrollDismissesKeyboard(.interactively)
            .overlay {
                if store.chatMessages.isEmpty {
                    ContentUnavailableView("No Messages Yet", systemImage: "bubble.left.and.bubble.right",
                                           description: Text("Messages in your channel and private messages appear here."))
                }
            }
            .onChange(of: store.chatMessages.count) {
                guard let lastIndex else { return }
                withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo(lastIndex, anchor: .bottom) }
            }
            .task {
                // Images size themselves after the first layout; land on the newest message.
                try? await Task.sleep(for: .milliseconds(150))
                if let lastIndex { proxy.scrollTo(lastIndex, anchor: .bottom) }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            ChatComposer(store: store)
        }
        .navigationTitle("Chat")
        .navigationBarTitleDisplayMode(.inline)
        // Links open in Safari (or Mail, or as a server link); anything else is ignored.
        .environment(\.openURL, OpenURLAction { url in
            ChatRichText.isSafeLink(url) ? .systemAction : .discarded
        })
        .onAppear { visibility.chatAppeared(viewID) }
        .onDisappear { visibility.chatDisappeared(viewID) }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in
            visibility.appBecameActive()
        }
    }

    private func recipientName(_ kind: ChatMessageKind) -> String? {
        guard case .privateOutgoing(let recipient) = kind else { return nil }
        return store.users.first { $0.sessionId == recipient }.map(store.displayName)
            ?? composer.knownNames[recipient] ?? "a user who left"
    }
}

/// One chat line: a sender header, rich text, and any images.
struct ChatMessageRow: View {
    let message: ChatMessage
    let kind: ChatMessageKind
    /// The recipient of a private message you sent.
    let recipientName: String?
    let accent: Color
    /// Starts a private reply to the sender, when that makes sense.
    let reply: (() -> Void)?

    private var content: ChatMessageContent { ChatContentCache.content(of: message.htmlBody) }

    private var time: String {
        Date(timeIntervalSince1970: Double(message.timestamp) / 1000)
            .formatted(date: .omitted, time: .shortened)
    }

    var body: some View {
        switch kind {
        case .system:
            systemLine
        case .server:
            serverCard
        case .channel, .privateIncoming, .privateOutgoing:
            messageBody
        }
    }

    private var isPrivate: Bool {
        switch kind {
        case .privateIncoming, .privateOutgoing: true
        default: false
        }
    }

    private var messageBody: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(message.senderName)
                    .font(.subheadline.bold())
                    .foregroundStyle(accent)
                if isPrivate {
                    Label(recipientName.map { "to \($0)" } ?? "Private", systemImage: "lock.fill")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.purple)
                        .labelStyle(.titleAndIcon)
                }
                Text(time)
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            }
            ChatContentView(content: content)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(isPrivate ? 10 : 0)
        .background {
            if isPrivate {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(Color.purple.opacity(0.08))
            }
        }
        .contentShape(.rect)
        .contextMenu { menu }
        .accessibilityElement(children: .combine)
        .accessibilityHint(isPrivate ? "Private message" : "")
    }

    private var systemLine: some View {
        Text(content.text)
            .font(.footnote)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 2)
            .contextMenu { menu }
    }

    private var serverCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label(message.senderName, systemImage: "server.rack")
                .font(.subheadline.bold())
                .foregroundStyle(.secondary)
            ChatContentView(content: content)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 14, style: .continuous))
        .contextMenu { menu }
    }

    @ViewBuilder
    private var menu: some View {
        Button {
            UIPasteboard.general.string = String(content.text.characters)
        } label: {
            Label("Copy", systemImage: "doc.on.doc")
        }
        if let reply {
            Button(action: reply) {
                Label("Reply Privately", systemImage: "arrowshape.turn.up.left")
            }
        }
    }
}

/// Rich text plus images. Embedded (`data:`) images show without asking (size-capped); remote ones
/// wait for a tap, because loading them tells their server you read the message.
private struct ChatContentView: View {
    let content: ChatMessageContent

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !content.text.characters.isEmpty {
                Text(content.text)
                    .font(.body)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(content.inlineImages.enumerated()), id: \.offset) { _, data in
                InlineChatImage(data: data)
            }
            ForEach(content.remoteImages, id: \.self) { url in
                RemoteChatImage(url: url)
            }
        }
    }
}

private struct ChatImage: View {
    let image: Image
    var maxSize = CGSize(width: 320, height: 260)

    var body: some View {
        image
            .resizable()
            .scaledToFit()
            .frame(maxWidth: maxSize.width, maxHeight: maxSize.height, alignment: .leading)
            .clipShape(.rect(cornerRadius: 12, style: .continuous))
            .contextMenu {
                ShareLink(item: image, preview: SharePreview("Image", image: image))
            }
            .accessibilityLabel("Image")
    }
}

/// An embedded image, decoded off the main thread through the size-capped
/// decoder; cached results show at once.
private struct InlineChatImage: View {
    let data: Data
    @State private var result: ChatImageDecoding.Result?

    var body: some View {
        DecodedChatImage(result: result ?? ChatImageCache.shared.cached(data))
            .task(id: data) {
                if result == nil { result = await ChatImageCache.shared.result(for: data) }
            }
    }
}

/// A decoded (or refused) chat image.
private struct DecodedChatImage: View {
    let result: ChatImageDecoding.Result?

    var body: some View {
        switch result {
        case .image(let image):
            // Never blow small images (emoji, icons) up past their own size.
            ChatImage(image: Image(uiImage: UIImage(cgImage: image)),
                      maxSize: CGSize(width: min(320, CGFloat(image.width)), height: min(260, CGFloat(image.height))))
        case .tooLarge:
            Label("Image too large to display", systemImage: "photo.badge.exclamationmark")
                .font(.footnote)
                .foregroundStyle(.secondary)
        case .unreadable:
            Label("Couldn't display image", systemImage: "exclamationmark.triangle")
                .font(.footnote)
                .foregroundStyle(.secondary)
        case nil:
            ProgressView()
                .frame(width: 44, height: 44)
        }
    }
}

/// A remote image behind a "tap to load" placeholder. Once tapped it is
/// downloaded (at most `maxBytes`) and decoded like an embedded one.
private struct RemoteChatImage: View {
    let url: URL
    @State private var load = false
    @State private var result: ChatImageDecoding.Result?

    private static let maxBytes = 8 * 1024 * 1024

    var body: some View {
        if load {
            DecodedChatImage(result: result)
                .task(id: url) { result = await Self.fetch(url) }
        } else {
            Button {
                load = true
            } label: {
                Label {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Image from \(url.host() ?? "the web")")
                            .font(.subheadline.weight(.medium))
                        Text("Tap to load")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                } icon: {
                    Image(systemName: "photo")
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 12, style: .continuous))
            }
            .buttonStyle(.plain)
            .accessibilityHint("Loads the image from \(url.host() ?? "its server"), which lets that server see your address.")
        }
    }

    /// Downloads at most `maxBytes`, then decodes through the size-capped decoder.
    private static func fetch(_ url: URL) async -> ChatImageDecoding.Result {
        do {
            let (bytes, response) = try await URLSession.shared.bytes(from: url)
            guard response.expectedContentLength <= Int64(maxBytes) else { return .unreadable }
            var data = Data()
            for try await byte in bytes {
                data.append(byte)
                if data.count > maxBytes { return .unreadable }
            }
            return await ChatImageCache.shared.result(for: data)
        } catch {
            return .unreadable
        }
    }
}

/// Parsed message bodies, so scrolling doesn't re-parse HTML or re-decode images.
@MainActor
private enum ChatContentCache {
    private static var cache: [String: ChatMessageContent] = [:]

    static func content(of html: String) -> ChatMessageContent {
        if let cached = cache[html] { return cached }
        let content = ChatRichText.content(of: html)
        if cache.count >= 500 { cache.removeAll(keepingCapacity: true) }
        cache[html] = content
        return content
    }
}
