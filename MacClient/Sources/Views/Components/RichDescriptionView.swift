import SwiftUI
import AppKit

/// Helper function to quickly check if an HTML or text string contains embedded or remote images.
public func containsImages(_ text: String) -> Bool {
    text.contains("<img") ||
    text.contains("data:image/") ||
    text.contains("![](") ||
    text.contains("![") ||
    text.contains(".png") ||
    text.contains(".jpg") ||
    text.contains(".jpeg") ||
    text.contains(".webp") ||
    text.contains(".gif")
}

/// View that renders rich text alongside embedded Base64 images and remote URLs
/// found in channel descriptions, user bios/comments, or server notices.
public struct RichDescriptionView: View {
    public let rawHtml: String
    public let accentTint: Color
    public var maxImageHeight: CGFloat = 200

    @State private var previewImageItem: IdentifiableImage? = nil

    public init(rawHtml: String, accentTint: Color = .cyan, maxImageHeight: CGFloat = 200) {
        self.rawHtml = rawHtml
        self.accentTint = accentTint
        self.maxImageHeight = maxImageHeight
    }

    private var cleanAttributedText: AttributedString {
        let stripped = cleanChatMessageText(from: rawHtml)
        return parseChatMessageBody(stripped)
    }

    private var dataUriImages: [NSImage] {
        extractDataUriImages(from: rawHtml)
    }

    private var remoteImageUrls: [URL] {
        extractRemoteImageUrls(from: rawHtml)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            // Render text portion
            if !cleanAttributedText.characters.isEmpty {
                Text(cleanAttributedText)
                    .font(.system(size: 13))
                    .lineSpacing(3)
                    .lineLimit(nil)
                    .multilineTextAlignment(.leading)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }

            // Render inline Base64 data-uri images
            if !dataUriImages.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(dataUriImages.enumerated()), id: \.offset) { _, img in
                        Image(nsImage: img)
                            .resizable()
                            .aspectRatio(contentMode: .fit)
                            .frame(maxHeight: maxImageHeight)
                            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                            .overlay {
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.5)
                            }
                            .shadow(color: Color.black.opacity(0.08), radius: 4, x: 0, y: 2)
                            .contentShape(Rectangle())
                            .onTapGesture {
                                previewImageItem = IdentifiableImage(image: img)
                            }
                            .contextMenu {
                                Button("Copy Image") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.writeObjects([img])
                                }
                                Button("Save Image to Downloads...") {
                                    ChatImageHelper.saveImageToDisk(img)
                                }
                            }
                    }
                }
            }

            // Render remote URL images
            if !remoteImageUrls.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(remoteImageUrls, id: \.self) { url in
                        RemoteChatImageView(url: url) { selectedImg in
                            previewImageItem = IdentifiableImage(image: selectedImg)
                        }
                    }
                }
            }
        }
        .sheet(item: $previewImageItem) { item in
            ImagePreviewModal(image: item.image)
        }
    }
}

/// Rich text that may still be on its way from the server (comments and channel
/// descriptions are fetched on demand): shows a spinner until `rawHtml` arrives,
/// and a Retry button if it takes too long.
public struct LazyRichDescriptionView: View {
    public let rawHtml: String?
    public let accentTint: Color
    /// Asks for the content again (Rust allows a new request after a few seconds).
    public var retry: (() -> Void)?

    @State private var attempt = 0
    @State private var timedOut = false

    public init(rawHtml: String?, accentTint: Color = .cyan, retry: (() -> Void)? = nil) {
        self.rawHtml = rawHtml
        self.accentTint = accentTint
        self.retry = retry
    }

    public var body: some View {
        if let rawHtml {
            RichDescriptionView(rawHtml: rawHtml, accentTint: accentTint)
        } else {
            HStack(spacing: 8) {
                if timedOut {
                    Text("Couldn't load.").foregroundStyle(.secondary)
                    if let retry {
                        Button("Retry") {
                            timedOut = false
                            attempt += 1
                            retry()
                        }
                        .controlSize(.small)
                    }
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

/// Covers a comment/description editor until the current text was fetched, so
/// typing cannot be overwritten when it arrives. After a timeout it offers to
/// edit anyway (starting from empty text).
public struct BlobEditorLoadingOverlay: View {
    public let failed: Bool
    public let editAnyway: () -> Void

    public init(failed: Bool, editAnyway: @escaping () -> Void) {
        self.failed = failed
        self.editAnyway = editAnyway
    }

    public var body: some View {
        VStack(spacing: 10) {
            if failed {
                Text("Couldn't load the current text.")
                    .foregroundStyle(.secondary)
                Button("Edit Anyway", action: editAnyway)
                    .controlSize(.small)
            } else {
                ProgressView().controlSize(.small)
                Text("Loading current text…").foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 8))
    }
}

/// A popover for text fetched on demand (comments, channel descriptions). It
/// opens only once `text` is here, so it is sized for the real content rather
/// than for a spinner (a popover keeps the size it opened with). If the text
/// takes longer than `timeout`, it opens anyway (the content shows Retry), and
/// it reopens at the right size when the text then arrives.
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
                    // Opened on the Retry state: reopen sized for the content.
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

public extension View {
    /// Like `.popover(isPresented:)`, but waits for `text` (read it only while
    /// presenting, so the fetch starts then) before opening.
    func onDemandPopover<C: View>(isPresented: Binding<Bool>, text: String?, arrowEdge: Edge = .top,
                                  timeout: Duration = .seconds(8),
                                  @ViewBuilder content: @escaping () -> C) -> some View {
        modifier(OnDemandPopover(isPresented: isPresented, text: text, arrowEdge: arrowEdge,
                                 timeout: timeout, popoverContent: content))
    }
}
