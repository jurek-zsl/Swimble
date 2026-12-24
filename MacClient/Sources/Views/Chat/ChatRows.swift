import SwiftUI

/// One line of the chat: a message, the server's own text, or something Swimble reports.
struct ChatRow: View {
    let store: MumbleStore
    let entry: ChatEntry

    var body: some View {
        if let notice = entry.notice {
            NoticeRow(notice: notice, date: entry.message.date, accent: store.accentTint)
        } else if entry.message.fromServer {
            ServerMessageCard(message: entry.message, accent: store.accentTint)
        } else {
            MessageRow(store: store, entry: entry)
        }
    }
}

extension ChatMessage {
    var date: Date { Date(timeIntervalSince1970: Double(timestamp) / 1000) }
}

extension Date {
    /// The day too, unless it was today.
    var formatInChat: FormatStyle { Calendar.current.isDateInToday(self) ? .dateTime.hour().minute() : .dateTime.day().month().year().hour().minute() }
}

/// The text and pictures of a message, comment or channel description.
struct ChatContentView: View {
    let html: String
    var maxImageHeight: CGFloat = 260

    var body: some View {
        let content = ChatContentCache.shared.content(of: html)
        VStack(alignment: .leading, spacing: 8) {
            if !content.text.characters.isEmpty {
                if content.isPreformatted {
                    ScrollView(.horizontal) { Text(content.text).fixedSize() }
                } else {
                    Text(content.text).lineSpacing(3).fixedSize(horizontal: false, vertical: true)
                }
            }
            ForEach(content.inlineImages, id: \.self) { InlineChatImage(data: $0, maxHeight: maxImageHeight) }
            ForEach(content.remoteImages, id: \.self) { RemoteChatImageView(url: $0) }
        }
        .textSelection(.enabled)
        .environment(\.openURL, OpenURLAction { ChatRichText.isSafeLink($0) ? .systemAction : .discarded })
    }
}

private struct MessageRow: View {
    let store: MumbleStore
    let entry: ChatEntry
    private var message: ChatMessage { entry.message }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(verbatim: message.senderName).font(.headline).foregroundStyle(store.accentTint)
                if message.isPrivate {
                    Label { entry.destination.map { Text("Private, to \($0)") } ?? Text("Private") } icon: { Image(systemName: "lock.fill") }
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.purple)
                } else if let destination = entry.destination {
                    Text("to \(destination)").font(.caption).foregroundStyle(.secondary)
                }
                Text(message.date, format: message.date.formatInChat).font(.caption).foregroundStyle(.secondary)
            }
            ChatContentView(html: message.htmlBody)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(message.isPrivate ? 10 : 0)
        .background { if message.isPrivate { RoundedRectangle(cornerRadius: 10).fill(.purple.opacity(0.1)) } }
        .contentShape(.rect)
        .contextMenu {
            Button("Copy Message") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(plainChatText(fromHTML: message.htmlBody), forType: .string)
            }
            if let sender = store.replyTarget(for: message) {
                Button("Reply Privately…") { store.compose(to: .users([sender])) }
            }
        }
        .accessibilityElement(children: .contain)
    }
}

/// "Ann joined", "You were muted by Bob": the notice already says how it looks.
private struct NoticeRow: View {
    let notice: StoreNotice
    let date: Date
    let accent: Color

    private var color: Color {
        switch notice.tone {
        case .neutral: .secondary
        case .positive: .green
        case .caution: .orange
        case .negative: .red
        case .highlight: accent
        }
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(date, format: .dateTime.hour().minute().second()).font(.caption.monospacedDigit()).foregroundStyle(.secondary)
            Image(systemName: notice.icon).font(.caption.weight(.semibold)).foregroundStyle(color).accessibilityHidden(true)
            Text(verbatim: notice.text).font(.callout).textSelection(.enabled)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 5)
        .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 12))
        .accessibilityElement(children: .combine)
    }
}

private struct ServerMessageCard: View {
    let message: ChatMessage
    let accent: Color

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Label("Message from the Server", systemImage: "server.rack").font(.headline).foregroundStyle(accent)
                Spacer()
                Text(message.date, format: message.date.formatInChat).font(.caption).foregroundStyle(.secondary)
            }
            ChatContentView(html: message.htmlBody)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 12))
        .overlay { RoundedRectangle(cornerRadius: 12).strokeBorder(accent.opacity(0.3), lineWidth: 0.8) }
        .contextMenu {
            Button("Copy Message") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(plainChatText(fromHTML: message.htmlBody), forType: .string)
            }
        }
        .accessibilityElement(children: .contain)
    }
}
