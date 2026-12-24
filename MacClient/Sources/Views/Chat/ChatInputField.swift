import AppKit
import SwiftUI

/// The message field: grows with its text, Return sends, Shift- or Option-Return
/// starts a new line, Tab completes names, and pasted pictures are attached.
struct ChatInputField: NSViewRepresentable {
    @Binding var text: String
    let placeholder: String
    /// Each new value moves the keyboard here.
    let focusRequest: Int
    let names: [String]
    var onImage: (Data) -> Void
    var onSubmit: () -> Void
    /// Up arrow in an empty field: the last message sent, for correcting it.
    var previousMessage: () -> String?

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeNSView(context: Context) -> NSScrollView {
        let view = ChatTextView(frame: .zero)
        view.isRichText = false
        view.importsGraphics = false
        view.allowsUndo = true
        view.drawsBackground = false
        view.font = .preferredFont(forTextStyle: .body)
        view.textContainerInset = NSSize(width: 0, height: 3)
        view.textContainer?.lineFragmentPadding = 0
        view.textContainer?.widthTracksTextView = true
        view.isVerticallyResizable = true
        view.autoresizingMask = .width
        view.isAutomaticQuoteSubstitutionEnabled = false
        view.isAutomaticDashSubstitutionEnabled = false
        view.isContinuousSpellCheckingEnabled = true
        view.delegate = context.coordinator
        view.owner = context.coordinator
        view.setAccessibilityLabel(String(localized: "Message"))
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = false
        scroll.verticalScrollElasticity = .none
        scroll.documentView = view
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard let view = scroll.documentView as? ChatTextView else { return }
        context.coordinator.parent = self
        if view.string != text {
            view.string = text
            view.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
        }
        if view.placeholder != placeholder {
            view.placeholder = placeholder
            view.setAccessibilityPlaceholderValue(placeholder)
            view.needsDisplay = true
        }
        if context.coordinator.lastFocusRequest != focusRequest {
            context.coordinator.lastFocusRequest = focusRequest
            DispatchQueue.main.async { view.window?.makeFirstResponder(view) }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView scroll: NSScrollView, context: Context) -> CGSize? {
        guard let view = scroll.documentView as? NSTextView, let manager = view.layoutManager, let container = view.textContainer,
              let width = proposal.width, width.isFinite, width > 0 else { return nil }
        if view.frame.width != width { view.setFrameSize(NSSize(width: width, height: view.frame.height)) }
        manager.ensureLayout(for: container)
        let line = manager.defaultLineHeight(for: view.font ?? .systemFont(ofSize: NSFont.systemFontSize))
        let height = max(line, manager.usedRect(for: container).height)
        return CGSize(width: width, height: min(height, line * 7) + 6)
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: ChatInputField
        var lastFocusRequest = 0
        init(_ parent: ChatInputField) { self.parent = parent }

        func textDidChange(_ notification: Notification) {
            guard let view = notification.object as? NSTextView else { return }
            parent.text = view.string
            view.needsDisplay = true
        }

        func textView(_ view: NSTextView, doCommandBy command: Selector) -> Bool {
            switch command {
            case #selector(NSResponder.insertNewline(_:)):
                // Return also confirms text from an input method; that never gets here.
                if NSApp.currentEvent?.modifierFlags.contains(.shift) == true { return false }
                parent.onSubmit()
                return true
            case #selector(NSResponder.insertTab(_:)):
                let range = view.rangeForUserCompletion
                if range.location != NSNotFound, range.length > 0, !names(completing: range, in: view).isEmpty { view.complete(nil) }
                else { view.window?.selectNextKeyView(view) }
                return true
            case #selector(NSResponder.insertBacktab(_:)):
                view.window?.selectPreviousKeyView(view)
                return true
            case #selector(NSResponder.moveUp(_:)) where view.string.isEmpty:
                guard let previous = parent.previousMessage() else { return false }
                parent.text = previous
                return true
            default:
                return false
            }
        }

        func textView(_ view: NSTextView, completions words: [String], forPartialWordRange range: NSRange, indexOfSelectedItem index: UnsafeMutablePointer<Int>?) -> [String] {
            names(completing: range, in: view)
        }

        private func names(completing range: NSRange, in view: NSTextView) -> [String] {
            let start = (view.string as NSString).substring(with: range)
            return parent.names.filter { $0.range(of: start, options: [.anchored, .caseInsensitive, .diacriticInsensitive]) != nil }
        }
    }
}

final class ChatTextView: NSTextView {
    var placeholder = ""
    weak var owner: ChatInputField.Coordinator?

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard string.isEmpty, !hasMarkedText() else { return }
        (placeholder as NSString).draw(at: NSPoint(x: 0, y: textContainerInset.height),
                                       withAttributes: [.font: font ?? .preferredFont(forTextStyle: .body), .foregroundColor: NSColor.placeholderTextColor])
    }

    // Lets Paste stay enabled in the Edit menu for a copied picture.
    override var readablePasteboardTypes: [NSPasteboard.PasteboardType] {
        super.readablePasteboardTypes + ImagePicker.pasteboardTypes + [.fileURL]
    }

    override func paste(_ sender: Any?) {
        if let image = ImagePicker.image(on: .general) { owner?.parent.onImage(image) } else { pasteAsPlainText(sender) }
    }

    // Dropped files are handled by the whole chat view.
    override var acceptableDragTypes: [NSPasteboard.PasteboardType] { [.string] }
}
