import SwiftUI

/// Whether a comment or description has pictures in it.
func containsImages(_ html: String) -> Bool {
    let content = ChatContentCache.shared.content(of: html)
    return !content.inlineImages.isEmpty || !content.remoteImages.isEmpty
}

/// A comment or description that may still be on its way from the server.
struct LazyRichDescriptionView: View {
    let html: String?
    /// Asks again; the core allows that after a few seconds.
    let retry: () -> Void
    @State private var attempt = 0
    @State private var timedOut = false

    var body: some View {
        if let html {
            ChatContentView(html: html, maxImageHeight: 220)
        } else {
            HStack(spacing: 8) {
                if timedOut {
                    Text("This couldn't be loaded.").foregroundStyle(.secondary)
                    Button("Try Again") { timedOut = false; attempt += 1; retry() }.controlSize(.small)
                } else {
                    ProgressView().controlSize(.small)
                    Text("Loading…").foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 60)
            .task(id: attempt) {
                guard (try? await Task.sleep(for: .seconds(8))) != nil else { return }
                timedOut = true
            }
        }
    }
}

/// The popover for a channel's description or a user's comment.
struct RichTextCard<Header: View>: View {
    let html: String?
    let retry: () -> Void
    let close: () -> Void
    @ViewBuilder let header: Header

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                header.font(.headline).lineLimit(1)
                Spacer()
                Button(action: close) { Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary) }
                    .buttonStyle(.plain)
                    .keyboardShortcut(.cancelAction)
                    .accessibilityLabel("Close")
            }
            Divider()
            ScrollView { LazyRichDescriptionView(html: html, retry: retry).frame(maxWidth: .infinity, alignment: .leading) }
        }
        .padding(14)
        .frame(minWidth: 340, idealWidth: 420, maxWidth: 520, minHeight: 120, maxHeight: 460)
        // The rows this opens from limit their own text to one line.
        .lineLimit(nil)
    }
}

struct ChannelDescriptionCard: View {
    let store: MumbleStore
    let channel: ChannelInfo
    let close: () -> Void

    var body: some View {
        RichTextCard(html: store.channelDescription(for: channel), retry: { _ = store.channelDescription(for: channel) }, close: close) {
            Label { Text(verbatim: channel.name) } icon: { Image(systemName: "folder.fill").foregroundStyle(store.accentTint) }
        }
    }
}

/// A popover for text fetched on demand (comments, channel descriptions). It
/// opens only once `text` is here, so it is sized for the real content rather
/// than for a spinner (a popover keeps the size it opened with). If the text
/// takes longer than `timeout`, it opens anyway (the content offers to try again),
/// and it reopens at the right size when the text then arrives.
private struct OnDemandPopover<PopoverContent: View>: ViewModifier {
    @Binding var isPresented: Bool
    let text: String?
    let arrowEdge: Edge
    let timeout: Duration
    @ViewBuilder let popoverContent: () -> PopoverContent

    @State private var shown = false
    @State private var shownWithoutText = false
    @State private var timedOut = false

    func body(content: Content) -> some View {
        content
            .popover(isPresented: Binding(
                get: { shown },
                set: { newValue in
                    shown = newValue
                    if !newValue { isPresented = false }
                }
            ), arrowEdge: arrowEdge) {
                popoverContent()
            }
            .onChange(of: isPresented, initial: true) { sync() }
            .onChange(of: text != nil) {
                if shown && shownWithoutText && text != nil {
                    // Opened without the text: reopen sized for the content.
                    shown = false
                    Task { @MainActor in sync() }
                } else {
                    sync()
                }
            }
            .task(id: isPresented) {
                timedOut = false
                guard isPresented, (try? await Task.sleep(for: timeout)) != nil else { return }
                timedOut = true
                sync()
            }
    }

    private func sync() {
        let open = isPresented && (text != nil || timedOut)
        if open && !shown { shownWithoutText = text == nil }
        if shown != open { shown = open }
    }
}

extension View {
    /// Like `.popover(isPresented:)`, but waits for `text` (read it only while
    /// presenting, so the fetch starts then) before opening.
    func onDemandPopover<C: View>(isPresented: Binding<Bool>, text: String?, arrowEdge: Edge = .top,
                                  timeout: Duration = .seconds(8),
                                  @ViewBuilder content: @escaping () -> C) -> some View {
        modifier(OnDemandPopover(isPresented: isPresented, text: text, arrowEdge: arrowEdge,
                                 timeout: timeout, popoverContent: content))
    }
}

/// Shows a channel's description after the pointer rested on its row, and hides
/// it once the pointer left both the row and the popover, unless it was opened
/// on purpose.
struct ChannelDescriptionPopover: ViewModifier {
    let store: MumbleStore
    let channel: ChannelInfo
    @Binding var isPinned: Bool
    @State private var isShown = false
    @State private var isOverRow = false
    @State private var isOverPopover = false
    @State private var change: Task<Void, Never>?

    func body(content: Content) -> some View {
        content
            .onHover { inside in
                isOverRow = inside
                guard channel.descriptionHash != nil else { return }
                // Fetch now, so the text is usually here when the popover opens.
                if inside { _ = store.channelDescription(for: channel) }
                schedule(show: inside)
            }
            .onChange(of: isPinned) { _, pinned in if pinned { change?.cancel(); isShown = true } }
            .onChange(of: isShown) { _, shown in if !shown { isPinned = false; change?.cancel() } }
            .onDisappear { change?.cancel() }
            .onDemandPopover(isPresented: $isShown, text: isShown ? store.channelDescription(for: channel) : nil, arrowEdge: .trailing) {
                ChannelDescriptionCard(store: store, channel: channel) { isShown = false }
                    .onHover { inside in isOverPopover = inside; if !inside { schedule(show: false) } }
            }
    }

    private func schedule(show: Bool) {
        change?.cancel()
        change = Task {
            guard (try? await Task.sleep(for: .milliseconds(show ? 1200 : 250))) != nil else { return }
            if show { if isOverRow { isShown = true } } else if !isOverRow, !isOverPopover, !isPinned { isShown = false }
        }
    }
}
