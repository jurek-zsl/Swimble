import AppIntents
import AppKit

// What Shortcuts, Siri and Spotlight can do. Like the menus, these control the
// server window used last.

enum SwitchChange: String, AppEnum {
    case on, off, toggle
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Change"
    static let caseDisplayRepresentations: [SwitchChange: DisplayRepresentation] = [.on: "Turn On", .off: "Turn Off", .toggle: "Toggle"]

    func applied(to isOn: Bool) -> Bool {
        switch self {
        case .on: true
        case .off: false
        case .toggle: !isOn
        }
    }
}

enum IntentProblem: Error, CustomLocalizedStringResourceConvertible {
    case notConnected, noSuchServer, noSuchChannel, message(String)

    var localizedStringResource: LocalizedStringResource {
        switch self {
        case .notConnected: "Swimble isn't connected to a server."
        case .noSuchServer: "This server is no longer saved in Swimble."
        case .noSuchChannel: "There is no channel with this name."
        case .message(let text): "\(text)"
        }
    }
}

@MainActor private func connectedStore() throws -> MumbleStore {
    let stores = [GlobalPTT.shared.activeStore].compactMap(\.self) + SessionWindows.openStores
    guard let store = stores.first(where: { $0.connectionStatus == .connected }) else { throw IntentProblem.notConnected }
    return store
}

struct MuteIntent: AppIntent {
    static let title: LocalizedStringResource = "Mute or Unmute"
    static let description = IntentDescription("Mutes or unmutes your microphone in Swimble.")
    @Parameter(title: "Mute", default: .toggle) var change: SwitchChange
    static var parameterSummary: some ParameterSummary { Summary("Mute yourself: \(\.$change)") }

    @MainActor func perform() async throws -> some IntentResult & ReturnsValue<Bool> {
        let store = try connectedStore(), wanted = change.applied(to: store.isSelfMuted)
        if store.isSelfMuted != wanted { store.toggleSelfMute() }
        return .result(value: store.isSelfMuted)
    }
}

struct DeafenIntent: AppIntent {
    static let title: LocalizedStringResource = "Deafen or Undeafen"
    static let description = IntentDescription("Stops you from hearing others in Swimble, and mutes you.")
    @Parameter(title: "Deafen", default: .toggle) var change: SwitchChange
    static var parameterSummary: some ParameterSummary { Summary("Deafen yourself: \(\.$change)") }

    @MainActor func perform() async throws -> some IntentResult & ReturnsValue<Bool> {
        let store = try connectedStore(), wanted = change.applied(to: store.isSelfDeafened)
        if store.isSelfDeafened != wanted { store.toggleSelfDeaf() }
        return .result(value: store.isSelfDeafened)
    }
}

struct ServerEntity: AppEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Server"
    static let defaultQuery = ServerQuery()
    let id: UUID
    let name: String
    let address: String
    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(name)", subtitle: "\(address)") }

    init(_ server: ServerBookmark) {
        id = server.id
        name = server.name
        address = server.host
    }
}

struct ServerQuery: EntityStringQuery {
    @MainActor private var all: [ServerEntity] { BookmarkStore.shared.bookmarks.map(ServerEntity.init) }
    @MainActor func entities(for identifiers: [UUID]) async -> [ServerEntity] { all.filter { identifiers.contains($0.id) } }
    @MainActor func entities(matching text: String) async -> [ServerEntity] { all.filter { $0.name.localizedStandardContains(text) || $0.address.localizedStandardContains(text) } }
    @MainActor func suggestedEntities() async -> [ServerEntity] { all }
}

struct ConnectIntent: AppIntent {
    static let title: LocalizedStringResource = "Connect to a Server"
    static let description = IntentDescription("Connects Swimble to one of your saved servers.")
    static let supportedModes: IntentModes = .foreground
    @Parameter(title: "Server") var server: ServerEntity
    static var parameterSummary: some ParameterSummary { Summary("Connect to \(\.$server)") }

    @MainActor func perform() async throws -> some IntentResult {
        guard let bookmark = BookmarkStore.shared.bookmark(id: server.id) else { throw IntentProblem.noSuchServer }
        SessionWindows.connect(to: bookmark)
        return .result()
    }
}

struct DisconnectIntent: AppIntent {
    static let title: LocalizedStringResource = "Disconnect"
    static let description = IntentDescription("Leaves the server in Swimble.")

    @MainActor func perform() async throws -> some IntentResult {
        try connectedStore().disconnect()
        return .result()
    }
}

struct ChannelNames: DynamicOptionsProvider {
    @MainActor func results() async throws -> [String] { try connectedStore().channels.map(\.name).filter { !$0.isEmpty }.sorted() }
}

struct JoinChannelIntent: AppIntent {
    static let title: LocalizedStringResource = "Join a Channel"
    static let description = IntentDescription("Moves you to another channel of the server.")
    @Parameter(title: "Channel", optionsProvider: ChannelNames()) var channel: String
    static var parameterSummary: some ParameterSummary { Summary("Join \(\.$channel)") }

    @MainActor func perform() async throws -> some IntentResult {
        let store = try connectedStore()
        guard let found = store.channels.first(where: { $0.name.localizedCaseInsensitiveCompare(channel) == .orderedSame }) else { throw IntentProblem.noSuchChannel }
        store.tryJoin(found)
        return .result()
    }
}

struct SendMessageIntent: AppIntent {
    static let title: LocalizedStringResource = "Send a Message"
    static let description = IntentDescription("Sends a text to the channel you are in.")
    @Parameter(title: "Message") var text: String
    static var parameterSummary: some ParameterSummary { Summary("Send \(\.$text) to my channel") }

    @MainActor func perform() async throws -> some IntentResult {
        let store = try connectedStore()
        guard let channel = store.myChannelId else { throw IntentProblem.notConnected }
        if let problem = store.send(ChatOutgoingText.html(from: text), to: .channel(channel), typed: text) { throw IntentProblem.message(problem.text) }
        return .result()
    }
}

struct WhoIsHereIntent: AppIntent {
    static let title: LocalizedStringResource = "Who Is in My Channel"
    static let description = IntentDescription("Lists the people in the channel you are in.")

    @MainActor func perform() async throws -> some IntentResult & ReturnsValue<[String]> & ProvidesDialog {
        let store = try connectedStore()
        let names = store.users.filter { $0.channelId == store.myChannelId && $0.sessionId != store.mySessionId }.map(store.displayName).sorted()
        return .result(value: names, dialog: names.isEmpty ? "Nobody else is in your channel." : "\(names.formatted(.list(type: .and)))")
    }
}

struct SwimbleShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(intent: MuteIntent(), phrases: ["Mute \(.applicationName)", "Toggle mute in \(.applicationName)"], shortTitle: "Mute or Unmute", systemImageName: "mic.slash")
        AppShortcut(intent: DeafenIntent(), phrases: ["Deafen \(.applicationName)"], shortTitle: "Deafen or Undeafen", systemImageName: "speaker.slash")
        AppShortcut(intent: ConnectIntent(), phrases: ["Connect \(.applicationName)", "Connect \(.applicationName) to \(\.$server)"], shortTitle: "Connect to a Server", systemImageName: "bolt")
        AppShortcut(intent: DisconnectIntent(), phrases: ["Disconnect \(.applicationName)"], shortTitle: "Disconnect", systemImageName: "bolt.slash")
        AppShortcut(intent: WhoIsHereIntent(), phrases: ["Who is in my \(.applicationName) channel"], shortTitle: "Who Is in My Channel", systemImageName: "person.2")
    }
}
