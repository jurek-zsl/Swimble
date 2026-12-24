import AppKit
import SwiftUI

/// The licenses of everything Swimble is built from, from the bundled notices.
@MainActor enum Acknowledgments {
    private static var window: NSWindow?

    static func show() {
        if window == nil {
            let new = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 560), styleMask: [.titled, .closable, .resizable, .miniaturizable], backing: .buffered, defer: true)
            new.title = String(localized: "Acknowledgments")
            new.isReleasedWhenClosed = false
            new.contentView = NSHostingView(rootView: AcknowledgmentsView())
            new.center()
            window = new
        }
        window?.makeKeyAndOrderFront(nil)
    }

    static var text: String? {
        Bundle.main.url(forResource: "ThirdPartyNotices", withExtension: "txt").flatMap { try? String(contentsOf: $0, encoding: .utf8) }
    }
}

private struct AcknowledgmentsView: View {
    var body: some View {
        if let text = Acknowledgments.text {
            LongTextView(text: text)
        } else {
            ContentUnavailableView("The Notices Are Missing", systemImage: "doc.questionmark", description: Text("This copy of Swimble was built without them."))
        }
    }
}

/// Hundreds of kilobytes of text, which SwiftUI's `Text` lays out all at once.
private struct LongTextView: NSViewRepresentable {
    let text: String
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        if let view = scroll.documentView as? NSTextView {
            view.string = text
            view.isEditable = false
            view.font = .monospacedSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .regular)
            view.textContainerInset = NSSize(width: 12, height: 12)
        }
        return scroll
    }
    func updateNSView(_ view: NSScrollView, context: Context) {}
}
