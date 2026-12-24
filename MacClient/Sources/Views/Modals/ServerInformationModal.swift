import SwiftUI

/// What is known about the connection and the server, also used by the chat
/// header's popover. Values the server didn't send say so.
struct ConnectionDetailsView: View {
    let store: MumbleStore

    private var info: ServerConnectionInfo? { store.connectionInfo }
    private var isConnected: Bool { store.connectionStatus == .connected }

    private func packets(_ title: LocalizedStringKey, good: UInt32?, late: UInt32?, lost: UInt32?, resync: UInt32?) -> some View {
        let stats = good.flatMap { good in late.flatMap { late in lost.flatMap { lost in resync.map { PacketStats(good: good, late: late, lost: lost, resync: $0) } } } }
        return FactRow(title, stats.map(PacketStatsText.summary))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            GroupBox("Connection") {
                VStack(spacing: 6) {
                    FactRow("Voice", isConnected ? (store.usingUdpTunnel ? String(localized: "Through TCP (slower)") : String(localized: "Direct, over UDP")) : nil)
                    FactRow("Ping, control", isConnected && store.tcpPingMs > 0 ? Format.milliseconds(store.tcpPingMs) : nil)
                    FactRow("Ping, voice", isConnected && !store.usingUdpTunnel && store.udpPingMs > 0 ? Format.milliseconds(store.udpPingMs) : nil)
                    packets("Voice received", good: info?.localGoodPackets, late: info?.localLatePackets, lost: info?.localLostPackets, resync: info?.localResyncPackets)
                    packets("Voice sent", good: info?.goodPackets, late: info?.latePackets, lost: info?.lostPackets, resync: info?.resyncPackets)
                }
                .padding(4)
            }
            GroupBox("Security") {
                VStack(spacing: 6) {
                    FactRow("Control channel", info?.tlsCipher)
                    FactRow("Voice", isConnected ? "OCB2-AES128" : nil)
                }
                .padding(4)
            }
            GroupBox("Server") {
                VStack(spacing: 6) {
                    FactRow("Version", info?.serverVersion)
                    FactRow("System", info.map { "\($0.serverOs) \($0.serverOsVersion)".trimmingCharacters(in: .whitespaces) })
                    FactRow("Users", isConnected ? (info.map(\.maxUsers).map { $0 > 0 ? "\(store.users.count) / \($0)" : "\(store.users.count)" } ?? "\(store.users.count)") : nil)
                    FactRow("Channels", isConnected ? "\(store.channels.count)" : nil)
                    FactRow("Bandwidth limit", (info?.maxBandwidthKbps ?? 0) > 0 ? Format.bandwidth(info.map { Float($0.maxBandwidthKbps) }) : nil)
                    FactRow("Longest message", (info?.maxMessageLength ?? 0) > 0 ? info.map { String(localized: "\(Int($0.maxMessageLength)) characters") } : nil)
                    FactRow("Recording", info.map { $0.recordingAllowed ? String(localized: "Allowed") : String(localized: "Not allowed") })
                }
                .padding(4)
            }
        }
    }
}

enum PacketStatsText {
    /// Late and lost as shares of everything that was sent, as in Mumble.
    static func share(_ part: UInt32, of stats: PacketStats) -> String {
        let total = Double(stats.good) + Double(stats.late) + Double(stats.lost)
        return (total > 0 ? Double(part) / total : 0).formatted(.percent.precision(.fractionLength(0...2)))
    }
    static func summary(_ stats: PacketStats) -> String {
        String(localized: "\(Int(stats.good)) good, \(share(stats.late, of: stats)) late, \(share(stats.lost, of: stats)) lost")
    }
}

/// The server's identity, versions, limits and welcome text.
public struct ServerInformationModal: View {
    let store: MumbleStore
    @State private var approvalMessage: String?

    public init(store: MumbleStore) { self.store = store }

    public var body: some View {
        DialogFrame(title: "Server Information", subtitle: "\(store.sessionTitle)", icon: "server.rack", tint: store.accentTint) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    ConnectionDetailsView(store: store)
                    let chain = store.client.serverCertificates()
                    if !chain.isEmpty {
                        GroupBox("Server Certificate") { CertificateChainView(certificates: chain).padding(4) }
                    }
                    if let bookmark = store.activeBookmark, KeychainHelper.loadServerFingerprint(host: bookmark.host, port: bookmark.port) != nil {
                        Button("Forget Approved Certificate") {
                            approvalMessage = KeychainHelper.forgetServerFingerprint(host: bookmark.host, port: bookmark.port)
                                ? String(localized: "Swimble will ask again about this server's certificate on the next connection.")
                                : String(localized: "The approval couldn't be removed from the Keychain.")
                        }
                    }
                    if let approvalMessage { Text(verbatim: approvalMessage).font(.callout).foregroundStyle(.secondary) }
                    if let welcome = store.connectionInfo?.welcomeText, !welcome.isEmpty {
                        GroupBox("Welcome Text") { ChatContentView(html: welcome).padding(4).frame(maxWidth: .infinity, alignment: .leading) }
                    }
                }
                .padding(20)
            }
        }
        .frame(minWidth: 460, idealWidth: 540, minHeight: 420, idealHeight: 600)
    }
}
