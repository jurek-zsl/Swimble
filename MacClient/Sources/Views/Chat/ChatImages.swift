import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Pictures from files, the clipboard and drops, as the bytes of an image file.
@MainActor
enum ImagePicker {
    /// Nobody attaches bigger files on purpose; they'd only be read into memory.
    nonisolated static let maxFileBytes = 100 * 1024 * 1024

    nonisolated static func read(_ url: URL) -> Data? {
        guard let type = UTType(filenameExtension: url.pathExtension), type.conforms(to: .image),
              let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= maxFileBytes else { return nil }
        return try? Data(contentsOf: url)
    }

    static func chooseFile() -> Data? {
        let panel = NSOpenPanel()
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.allowedContentTypes = [.image]
        guard panel.runModal() == .OK, let url = panel.url else { return nil }
        return read(url)
    }

    static let pasteboardTypes: [NSPasteboard.PasteboardType] = [.png, NSPasteboard.PasteboardType(UTType.jpeg.identifier),
                                                                 NSPasteboard.PasteboardType(UTType.heic.identifier),
                                                                 NSPasteboard.PasteboardType(UTType.gif.identifier), .tiff]

    /// An image file or picture on the pasteboard. Text wins, so copying from a
    /// word processor (which adds a picture of the text) pastes the text.
    static func image(on pasteboard: NSPasteboard) -> Data? {
        if let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL], let url = urls.first {
            return read(url)
        }
        guard pasteboard.string(forType: .string) == nil, let type = pasteboard.availableType(from: pasteboardTypes) else { return nil }
        return pasteboard.data(forType: type)
    }
}

extension ChatImageDecoding.Result {
    var image: CGImage? { if case .image(let image) = self { image } else { nil } }
}

/// Decodes `data` off the main thread and shows it once it is ready. Pictures
/// that are too large or damaged get a line of text instead.
struct InlineChatImage: View {
    let data: Data
    var maxHeight: CGFloat = 260
    @State private var result: ChatImageDecoding.Result?

    var body: some View {
        ChatPicture(result: result ?? ChatImageCache.shared.cached(data), data: data, maxHeight: maxHeight)
            .task(id: data) { result = await ChatImageCache.shared.result(for: data) }
    }
}

private struct ChatPicture: View {
    let result: ChatImageDecoding.Result?
    let data: Data
    var url: URL?
    var maxHeight: CGFloat = 260
    @State private var isPreviewing = false

    var body: some View {
        switch result {
        case .image(let image):
            Button { isPreviewing = true } label: {
                Image(decorative: image, scale: 1)
                    .resizable()
                    .scaledToFit()
                    // Small pictures (emoji, icons) are never blown up.
                    .frame(maxWidth: min(CGFloat(image.width), 480), maxHeight: min(CGFloat(image.height), maxHeight), alignment: .leading)
                    .clipShape(.rect(cornerRadius: 10))
                    .overlay { RoundedRectangle(cornerRadius: 10).strokeBorder(.separator, lineWidth: 0.5) }
            }
            .buttonStyle(.plain)
            .help("Show full size")
            .accessibilityLabel("Image")
            .accessibilityHint("Shows it at full size")
            .contextMenu { ImageActions(data: data, url: url) }
            .sheet(isPresented: $isPreviewing) { ImagePreviewSheet(data: data, url: url) }
        case .tooLarge(let width, let height):
            ImageNote("Image too large to show (\(width) × \(height))", systemImage: "photo.badge.exclamationmark", url: url)
        case .unreadable:
            ImageNote("This image can't be shown", systemImage: "photo.badge.exclamationmark", url: url)
        case nil:
            ProgressView().controlSize(.small).frame(width: 44, height: 44)
        }
    }
}

private struct ImageNote: View {
    let text: LocalizedStringKey
    let systemImage: String
    let url: URL?
    init(_ text: LocalizedStringKey, systemImage: String, url: URL?) { self.text = text; self.systemImage = systemImage; self.url = url }

    var body: some View {
        HStack(spacing: 8) {
            Label(text, systemImage: systemImage).foregroundStyle(.secondary)
            if let url { Link("Open in Browser", destination: url) }
        }
        .font(.callout)
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 8))
    }
}

private struct ImageActions: View {
    let data: Data
    let url: URL?

    var body: some View {
        Button("Copy Image") { copy(data) }
        Button("Save Image…") { save(data) }
        if let url {
            Divider()
            Button("Open in Browser") { NSWorkspace.shared.open(url) }
            Button("Copy Link") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(url.absoluteString, forType: .string)
            }
        }
    }
}

@MainActor private func copy(_ data: Data) {
    guard let image = ChatImageDecoding.decode(data, maxPixelSize: ChatImageDecoding.maxSourceSide).image else { return }
    NSPasteboard.general.clearContents()
    NSPasteboard.general.writeObjects([NSImage(cgImage: image, size: .zero)])
}

/// Saves the file as it was sent, under the extension its contents really have.
@MainActor private func save(_ data: Data) {
    let type = CGImageSourceCreateWithData(data as CFData, nil).flatMap(CGImageSourceGetType).flatMap { UTType($0 as String) } ?? .png
    let panel = NSSavePanel()
    panel.allowedContentTypes = [type]
    panel.nameFieldStringValue = String(localized: "Mumble Image")
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do { try data.write(to: url, options: .atomic) } catch { NSAlert(error: error).runModal() }
}

/// Someone else's picture on the web. Loading it shows its server our address, so
/// "Don't load images from the web" replaces it with a button.
struct RemoteChatImageView: View {
    let url: URL
    @State private var wasAsked = false
    @State private var outcome: Outcome?

    private enum Outcome { case loaded(Data, ChatImageDecoding.Result), failed(LocalizedStringKey) }

    init(url: URL) { self.url = url }

    private var mayLoad: Bool { wasAsked || !SettingsState.shared.doNotEmbedExternalImages }

    var body: some View {
        Group {
            if !mayLoad {
                Button { wasAsked = true } label: {
                    Label("Load image from \(url.host() ?? "")", systemImage: "photo")
                }
                .help(url.absoluteString)
                .accessibilityHint("Lets that server see your address.")
            } else {
                switch outcome {
                case .loaded(let data, let result): ChatPicture(result: result, data: data, url: url)
                case .failed(let text): ImageNote(text, systemImage: "photo.badge.exclamationmark", url: url)
                case nil: ProgressView().controlSize(.small).frame(width: 44, height: 44)
                }
            }
        }
        .task(id: mayLoad) {
            guard mayLoad, outcome == nil else { return }
            do {
                let data = try await RemoteImageLoader.shared.data(from: url)
                outcome = .loaded(data, await ChatImageCache.shared.result(for: data))
            } catch RemoteImageLoader.Failure.tooLarge {
                outcome = .failed("Image too large to load")
            } catch is CancellationError {
                // Scrolled away; it loads again when it comes back.
            } catch {
                outcome = .failed("The image couldn't be loaded")
            }
        }
    }
}

struct ImagePreviewSheet: View {
    let data: Data
    var url: URL?
    @Environment(\.dismiss) private var dismiss
    @State private var image: CGImage?

    var body: some View {
        VStack(spacing: 0) {
            Group {
                if let image {
                    Image(decorative: image, scale: 1)
                        .resizable()
                        .scaledToFit()
                        .frame(maxWidth: CGFloat(image.width), maxHeight: CGFloat(image.height))
                        .accessibilityLabel("Image")
                } else {
                    ProgressView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(16)
            Divider()
            HStack {
                Button("Copy") { copy(data) }
                Button("Save…") { save(data) }
                if let url { Link("Open in Browser", destination: url) }
                Spacer()
                Button("Done") { dismiss() }.keyboardShortcut(.defaultAction)
            }
            .padding(12)
        }
        .frame(minWidth: 420, idealWidth: 760, minHeight: 320, idealHeight: 560)
        .onExitCommand { dismiss() }
        .task {
            let data = data
            image = await Task.detached { ChatImageDecoding.decode(data, maxPixelSize: 4096).image }.value
        }
    }
}
