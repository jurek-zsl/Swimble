import Foundation
import Security

/// What the widgets show of the call.
struct CallState: Codable, Equatable {
    var server = ""
    var channel = ""
    /// The others in the channel.
    var people: [String] = []
    var isMuted = false
    var isDeafened = false
}

/// What a widget asks the app to do.
struct CallRequest: Codable, Equatable {
    var mute: Bool?
    var deafen: Bool?
}

/// The folder through which the app and its widgets, two separate programs,
/// talk. It belongs to an app group, so only this developer's programs can use
/// it. Copies that aren't signed by a developer have no such group: their
/// widgets say that Swimble isn't connected.
struct CallLink: Sendable {
    let folder: URL
    let requestName: String

    static let shared: CallLink? = {
        guard let task = SecTaskCreateFromSelf(nil),
              let groups = SecTaskCopyValueForEntitlement(task, "com.apple.security.application-groups" as CFString, nil) as? [String], let group = groups.first,
              let folder = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group) else { return nil }
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return CallLink(folder: folder, requestName: "\(group).request")
    }()

    private var stateFile: URL { folder.appending(path: "call.json") }
    private var requestFile: URL { folder.appending(path: "request.json") }

    /// Nil when Swimble isn't connected.
    func state() -> CallState? {
        (try? Data(contentsOf: stateFile)).flatMap { try? JSONDecoder().decode(CallState.self, from: $0) }
    }

    func publish(_ state: CallState?) {
        guard let state, let data = try? JSONEncoder().encode(state) else { return (try? FileManager.default.removeItem(at: stateFile)) ?? () }
        try? data.write(to: stateFile, options: .atomic)
    }

    // MARK: Requests

    enum Problem: Error, CustomLocalizedStringResourceConvertible {
        case notConnected
        var localizedStringResource: LocalizedStringResource { "Swimble isn't connected to a server." }
    }

    /// Asks the app, and waits until it did it, so the control shows the truth.
    func ask(_ request: CallRequest) async throws {
        guard state() != nil else { throw Problem.notConnected }
        try JSONEncoder().encode(request).write(to: requestFile, options: .atomic)
        CFNotificationCenterPostNotification(CFNotificationCenterGetDarwinNotifyCenter(), CFNotificationName(requestName as CFString), nil, nil, true)
        for _ in 0..<20 {
            try await Task.sleep(for: .milliseconds(50))
            guard let state = state() else { break }
            if request.mute ?? state.isMuted == state.isMuted, request.deafen ?? state.isDeafened == state.isDeafened { return }
        }
        try? FileManager.default.removeItem(at: requestFile)
        throw Problem.notConnected
    }

    func takeRequest() -> CallRequest? {
        guard let data = try? Data(contentsOf: requestFile) else { return nil }
        try? FileManager.default.removeItem(at: requestFile)
        return try? JSONDecoder().decode(CallRequest.self, from: data)
    }
}
