import UIKit

/// Takes hardware-keyboard focus back for the connected screen (so Space
/// talks again) and checks that it stuck. A sheet, alert, menu or text field
/// can still be letting go when the first request lands, so it retries with a
/// growing delay until focus reports held, a text field starts editing, it
/// runs out of attempts, or it is cancelled. Only one loop runs at a time.
@MainActor
final class KeyboardFocusRestorer {
    struct Hooks {
        /// Whether the connected screen holds keyboard focus.
        var isFocused: @MainActor () -> Bool
        /// Whether a text field is being edited; focus is never taken from one.
        var isTextEntryFocused: @MainActor () -> Bool
        var requestFocus: @MainActor () -> Void
    }

    /// About 6 s in all: long enough to outlast a dismissal animation or a
    /// quickly answered alert; a failed request while a modal is up is harmless.
    static let defaultDelays: [Duration] = [100, 150, 250, 400, 700, 1000, 1500, 2000].map { .milliseconds($0) }

    private let delays: [Duration]
    private let sleep: @Sendable (Duration) async throws -> Void
    private var task: Task<Void, Never>?
    private var generation = 0

    var isRunning: Bool { task != nil }

    init(delays: [Duration] = defaultDelays,
         sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }) {
        self.delays = delays
        self.sleep = sleep
    }

    /// Starts a restore loop, or returns the one already running.
    @discardableResult
    func restore(_ hooks: Hooks) -> Task<Void, Never> {
        if let task { return task }
        generation += 1
        let generation = generation
        let task = Task { [delays, sleep] in
            defer { if self.generation == generation { self.task = nil } }
            for delay in delays {
                // Wait first: let the presentation or field finish changing focus.
                do {
                    try await sleep(delay)
                    try Task.checkCancellation()
                } catch {
                    return
                }
                if hooks.isTextEntryFocused() || hooks.isFocused() { return }
                hooks.requestFocus()
            }
        }
        self.task = task
        return task
    }

    /// Stops the running loop (the screen went away).
    func cancel() {
        task?.cancel()
        task = nil
        generation += 1
    }
}

/// Whether the key window's first responder is a text input (any text field,
/// including ones in Settings, alerts or search bars), so focus restoring
/// never pulls the keyboard away from someone typing.
@MainActor
enum TextInputResponder {
    fileprivate static weak var found: UIResponder?

    static var isEditing: Bool {
        found = nil
        UIApplication.shared.sendAction(#selector(UIResponder.swimbleReportFirstResponder), to: nil, from: nil, for: nil)
        defer { found = nil }
        return found is UITextInput
    }
}

private extension UIResponder {
    @objc func swimbleReportFirstResponder() {
        TextInputResponder.found = self
    }
}
