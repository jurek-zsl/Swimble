import Foundation

/// How a request to the server ended.
public enum OperationOutcome: Equatable, Sendable {
    case accepted
    /// The server said no, and why.
    case refused(String)
    /// Never sent, or no answer.
    case failed(String)
    /// The session ended first.
    case connectionClosed

    public var succeeded: Bool { self == .accepted }
    /// What to show next to the control that asked; nil when there is nothing to say.
    public var problem: String? {
        switch self {
        case .accepted, .connectionClosed: nil
        case .refused(let text), .failed(let text): text
        }
    }
}

/// Requests sent to the server that haven't been answered yet, by the number the
/// core gave them. The core reports a result exactly once, with its own timeout.
@MainActor
final class OperationTracker {
    private struct Pending {
        let label: String
        var waiter: CheckedContinuation<OperationOutcome, Never>?
    }
    private var pending: [UInt64: Pending] = [:]

    /// `label` completes "The server didn't answer: …". 0 means nothing was sent.
    func started(_ id: UInt64, label: String) {
        if id != 0 { pending[id] = Pending(label: label) }
    }

    func outcome(of id: UInt64) async -> OperationOutcome {
        guard id != 0 else { return .failed(String(localized: "The request couldn't be sent.")) }
        guard pending[id] != nil else { return .connectionClosed }
        return await withCheckedContinuation { pending[id]?.waiter = $0 }
    }

    /// Returns a message for the log when nobody is waiting for the result
    /// and the server's own answer doesn't explain it already.
    func finished(_ result: OperationResult) -> String? {
        guard let entry = pending.removeValue(forKey: result.id) else { return nil }
        let outcome: OperationOutcome = switch result.status {
        case .accepted: .accepted
        case .denied: .refused(result.denial.map(ServerActivity.text(for:)) ?? String(localized: "The server refused this."))
        case .timedOut: .failed(String(localized: "The server didn't answer (\(entry.label))."))
        case .conflict: .failed(String(localized: "Someone else changed this at the same time. Check it and try again (\(entry.label))."))
        case .failed: .failed(String(localized: "The request couldn't be sent (\(entry.label))."))
        case .connectionClosed: .connectionClosed
        }
        if let waiter = entry.waiter { waiter.resume(returning: outcome); return nil }
        // A denial also arrives as an event of its own.
        if case .failed(let text) = outcome { return text }
        return nil
    }

    func closeAll() {
        let waiting = pending.values.compactMap(\.waiter)
        pending.removeAll()
        for waiter in waiting { waiter.resume(returning: .connectionClosed) }
    }
}

/// Something asked from the server that arrives later (lists, access rules).
public enum RequestState: Equatable, Sendable {
    case idle, loading, loaded
    case failed(String)

    public var problem: String? { if case .failed(let text) = self { text } else { nil } }
}
