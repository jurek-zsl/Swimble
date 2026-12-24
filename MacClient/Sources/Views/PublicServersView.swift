import AppKit
import Charts
import SwiftUI

/// Servers anyone may join, from mumist.eu or Mumble's own directory.
struct PublicServersView: View {
    let store: MumbleStore
    let onConnect: () -> Void

    private enum Order: CaseIterable, Identifiable {
        case people, fullest, uptime, name, location
        var id: Self { self }
        var needsNumbers: Bool { self == .people || self == .fullest || self == .uptime }
        var title: LocalizedStringKey {
            switch self {
            case .people: "Most People"
            case .fullest: "Fullest"
            case .uptime: "Most Reliable"
            case .name: "Name"
            case .location: "Location"
            }
        }
    }

    @State private var service = MumistService.shared
    @State private var selection: String?
    @State private var search = ""
    @State private var continent: MumistServer.Continent?
    @State private var fewestPeople = 0
    @State private var order = Order.people
    @State private var range = MumistService.HistoryRange.day
    @State private var history: [MumistHistoryPoint]?
    @State private var username = ""

    private var effectiveOrder: Order { order.needsNumbers && !service.hasLiveNumbers ? .name : order }

    private var servers: [MumistServer] {
        let query = search.trimmingCharacters(in: .whitespacesAndNewlines)
        let found = service.servers.filter {
            (continent == nil || $0.continent == continent) && $0.matches(query) && (!service.hasLiveNumbers || ($0.users ?? 0) >= fewestPeople)
        }
        func byName(_ a: MumistServer, _ b: MumistServer) -> Bool { a.name.localizedStandardCompare(b.name) == .orderedAscending }
        func most(_ value: (MumistServer) -> Double) -> [MumistServer] {
            found.sorted { value($0) == value($1) ? byName($0, $1) : value($0) > value($1) }
        }
        return switch effectiveOrder {
        case .people: most { Double($0.users ?? -1) }
        case .fullest: most(\.fillRatio)
        case .uptime: most { $0.weeklyUptime ?? -1 }
        case .name: found.sorted(by: byName)
        case .location: found.sorted { ($0.location ?? "\u{10FFFF}").localizedStandardCompare($1.location ?? "\u{10FFFF}") == .orderedAscending }
        }
    }

    var body: some View {
        let servers = servers
        VStack(spacing: 0) {
            controls
            Divider()
            if service.servers.isEmpty {
                if service.isUnavailable {
                    ContentUnavailableView {
                        Label("Can't Load Public Servers", systemImage: "wifi.exclamationmark")
                    } description: {
                        Text("Neither mumist.eu nor mumble.info answered. Your own servers still work.")
                    } actions: {
                        Button("Try Again") { reload() }.disabled(service.isLoading)
                    }
                } else {
                    ProgressView("Loading public servers…").frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            } else {
                HSplitView {
                    Group {
                        if servers.isEmpty { ContentUnavailableView.search(text: search) } else { list(servers) }
                    }
                    .frame(minWidth: 320, maxWidth: .infinity, maxHeight: .infinity)
                    details(of: servers.first { $0.id == selection } ?? servers.first)
                        .frame(minWidth: 280, idealWidth: 320, maxWidth: 420, maxHeight: .infinity)
                }
            }
        }
        .task {
            if username.isEmpty { username = store.activeBookmark?.username ?? store.bookmarks.last?.username ?? "" }
            await service.fetchServers()
        }
    }

    private func reload() { Task { await service.fetchServers(force: true) } }

    // MARK: Filters

    private var controls: some View {
        VStack(alignment: .leading, spacing: 8) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) { filters }
                VStack(alignment: .leading, spacing: 8) { filters }
            }
            HStack(spacing: 8) {
                if let source = service.source {
                    Text("\(service.servers.count) servers from \(source.rawValue)")
                    if service.hasLiveNumbers { Text("\(service.peopleOnline) people online") } else { Text("This directory doesn't say how many people are online.") }
                }
                Spacer()
                if service.isLoading { ProgressView().controlSize(.small).accessibilityLabel("Loading") }
                Button("Refresh", systemImage: "arrow.clockwise", action: reload).labelStyle(.iconOnly).buttonStyle(.borderless).disabled(service.isLoading).help("Refresh")
            }
            .font(.callout)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    @ViewBuilder private var filters: some View {
        TextField("Search", text: $search, prompt: Text("Name, address or country")).textFieldStyle(.roundedBorder).labelsHidden().frame(minWidth: 160, maxWidth: 260)
        Picker("Continent", selection: $continent) {
            Text("Everywhere").tag(MumistServer.Continent?.none)
            ForEach(MumistServer.Continent.allCases) { Text(verbatim: $0.title).tag(Optional($0)) }
        }
        .labelsHidden().fixedSize()
        if service.hasLiveNumbers {
            Picker("People online", selection: $fewestPeople) {
                Text("Any number of people").tag(0)
                ForEach([1, 5, 20], id: \.self) { Text("At least \($0) people").tag($0) }
            }
            .labelsHidden().fixedSize()
        }
        Picker("Sort by", selection: Binding(get: { effectiveOrder }, set: { order = $0 })) {
            ForEach(Order.allCases.filter { service.hasLiveNumbers || !$0.needsNumbers }) { Text($0.title).tag($0) }
        }
        .fixedSize()
    }

    // MARK: List

    private func list(_ servers: [MumistServer]) -> some View {
        List(servers, selection: Binding(get: { servers.contains { $0.id == selection } ? selection : servers.first?.id }, set: { selection = $0 })) { server in
            HStack(spacing: 10) {
                Text(verbatim: server.flagEmoji).font(.title3).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: server.name).fontWeight(.medium).lineLimit(1)
                    Text(verbatim: [server.displayAddress, server.location].compactMap { $0 }.joined(separator: " · "))
                        .font(.callout).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer(minLength: 8)
                if service.hasLiveNumbers { people(on: server) }
            }
            .padding(.vertical, 2)
            .accessibilityElement(children: .combine)
        }
        .listStyle(.inset)
        .contextMenu(forSelectionType: String.self) { ids in
            if let server = servers.first(where: { ids.contains($0.id) }) { actions(for: server) }
        } primaryAction: { ids in
            if let server = servers.first(where: { ids.contains($0.id) }) { connect(to: server) }
        }
    }

    @ViewBuilder private func people(on server: MumistServer) -> some View {
        if let users = server.users {
            Text(verbatim: server.maxUsers.map { "\(users) / \($0)" } ?? "\(users)").monospacedDigit().foregroundStyle(users > 0 ? .primary : .secondary)
                .accessibilityLabel(Text("\(users) people online"))
        } else {
            Text("Not answering").foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private func actions(for server: MumistServer) -> some View {
        Button("Connect") { connect(to: server) }.disabled(!canConnect(to: server))
        Button("Save to My Servers") { save(server) }.disabled(saved(server) != nil || name.isEmpty)
        Divider()
        Button("Copy Address") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(server.displayAddress, forType: .string)
        }
        if let website = server.website { Link("Open Website", destination: website) }
    }

    // MARK: Details

    @ViewBuilder private func details(of server: MumistServer?) -> some View {
        if let server {
            Form {
                Section {
                    LabeledContent("Address") { Text(verbatim: server.displayAddress).textSelection(.enabled) }
                    if let location = server.location { LabeledContent("Location") { Text(verbatim: location) } }
                    if let website = server.website { LabeledContent("Website") { Link(website.host() ?? website.absoluteString, destination: website).help(Text(verbatim: website.absoluteString)) } }
                    if service.hasLiveNumbers {
                        LabeledContent("People") { people(on: server) }
                        if let peak = server.dailyPeak { LabeledContent("Most today") { Text(peak, format: .number) } }
                        if let uptime = server.weeklyUptime { LabeledContent("Reachable this week") { Text(min(1, max(0, uptime)), format: .percent.precision(.fractionLength(0...1))) } }
                    }
                    if let version = server.version { LabeledContent("Version") { Text(verbatim: version) } }
                } header: {
                    Text(verbatim: server.name).font(.headline).foregroundStyle(.primary)
                }
                if service.hasLiveNumbers { Section { chart(of: server) } }
                Section {
                    if let bookmark = saved(server) {
                        LabeledContent("Username") { Text(verbatim: bookmark.username) }
                    } else {
                        TextField("Username", text: $username, prompt: Text("What others will see"))
                    }
                    HStack {
                        Button("Save to My Servers") { save(server) }.disabled(saved(server) != nil || name.isEmpty)
                        Spacer()
                        Button("Connect") { connect(to: server) }.buttonStyle(.borderedProminent).disabled(!canConnect(to: server))
                    }
                } footer: {
                    if saved(server) != nil { Text("This server is in your list.") }
                }
            }
            .formStyle(.grouped)
        }
    }

    private struct HistoryRequest: Equatable { let server: String, range: MumistService.HistoryRange }

    private func chart(of server: MumistServer) -> some View {
        VStack(alignment: .leading) {
            Picker("People over the last", selection: $range) { ForEach(MumistService.HistoryRange.allCases) { Text(verbatim: $0.title).tag($0) } }
            Group {
                if let history, !history.isEmpty {
                    Chart(history) { point in
                        AreaMark(x: .value("Time", point.date), y: .value("People", point.users)).foregroundStyle(store.accentTint.opacity(0.2))
                        LineMark(x: .value("Time", point.date), y: .value("People", point.users)).foregroundStyle(store.accentTint)
                    }
                    .accessibilityLabel(Text("People over time"))
                } else if history == nil {
                    ProgressView().controlSize(.small)
                } else {
                    Text("No history for this server.").foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 110, maxHeight: 110)
        }
        // Another server or range cancels this, so a late answer is never shown for the wrong one.
        .task(id: HistoryRequest(server: server.id, range: range)) {
            history = nil
            let points = await service.history(of: server, range: range)
            if !Task.isCancelled { history = points }
        }
    }

    // MARK: Actions

    private var name: String { username.trimmingCharacters(in: .whitespacesAndNewlines) }

    private func saved(_ server: MumistServer) -> ServerBookmark? {
        store.bookmarks.first { $0.host.caseInsensitiveCompare(server.host) == .orderedSame && $0.port == server.port }
    }

    private func canConnect(to server: MumistServer) -> Bool { saved(server) != nil || !name.isEmpty }

    /// Never uses a name the user didn't choose: strangers will see it.
    private func connect(to server: MumistServer) {
        guard canConnect(to: server) else { return }
        store.activeModal = nil
        onConnect()
        store.connect(bookmark: saved(server) ?? server.toBookmark(username: name))
    }

    /// A failure is explained in the activity log.
    private func save(_ server: MumistServer) { store.addBookmark(server.toBookmark(username: name)) }
}
