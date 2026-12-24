import SwiftUI

/// What the server tells about one user. How much that is depends on our rights
/// there; whatever is missing is shown as not available.
public struct UserStatsModal: View {
    let store: MumbleStore
    @Environment(\.dismiss) private var dismiss

    public init(store: MumbleStore) { self.store = store }

    private var stats: UserStatsInfo? { store.currentUserStats }

    public var body: some View {
        DialogFrame(title: stats.map { "\($0.userName)" } ?? "User Information", subtitle: "Connection and voice quality", icon: "person.crop.circle", tint: store.accentTint) {
            if let stats {
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        GroupBox("Connection") {
                            VStack(spacing: 6) {
                                FactRow("Client", [stats.release, stats.version].compactMap(\.self).filter { !$0.isEmpty }.joined(separator: " · "))
                                FactRow("System", [stats.os, stats.osVersion].compactMap(\.self).filter { !$0.isEmpty }.joined(separator: " "))
                                FactRow("Address", stats.ipAddress)
                                FactRow("Opus", stats.opusSupported.map { $0 ? String(localized: "Supported") : String(localized: "Not supported") })
                                FactRow("Online for", Format.seconds(stats.onlineSeconds))
                                FactRow("Idle for", Format.seconds(stats.idleSeconds))
                                FactRow("Bandwidth", Format.bandwidth(stats.bandwidthKbps))
                            }
                            .padding(4)
                        }
                        GroupBox("Ping") {
                            Grid(alignment: .trailing, horizontalSpacing: 18, verticalSpacing: 6) {
                                GridRow {
                                    Text(verbatim: "").gridColumnAlignment(.leading)
                                    Text("Packets"); Text("Average"); Text("Deviation")
                                }
                                .foregroundStyle(.secondary)
                                pingRow("Control (TCP)", stats.tcpPackets, stats.tcpPingAvgMs, stats.tcpPingDevMs)
                                pingRow("Voice (UDP)", stats.udpPackets, stats.udpPingAvgMs, stats.udpPingDevMs)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(4)
                        }
                        GroupBox("Voice Packets") {
                            VStack(alignment: .leading, spacing: 8) {
                                packets(stats.fromClient, stats.fromServer)
                                if let rolling = stats.rolling, rolling.fromClient != nil || rolling.fromServer != nil {
                                    Divider()
                                    Text(Format.seconds(rolling.windowSeconds).map { "Last \($0)" } ?? "Recently").foregroundStyle(.secondary)
                                    packets(rolling.fromClient, rolling.fromServer)
                                }
                            }
                            .padding(4)
                        }
                        GroupBox("Certificate") {
                            VStack(alignment: .leading, spacing: 8) {
                                if stats.certificates.isEmpty {
                                    Text("Not available").foregroundStyle(.tertiary)
                                } else {
                                    if stats.strongCertificate { Label("Verified by a certificate authority", systemImage: "checkmark.seal.fill").foregroundStyle(.green) }
                                    CertificateChainView(certificates: stats.certificates)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(4)
                        }
                    }
                    .padding(20)
                }
            } else {
                ProgressView("Loading…")
            }
        }
        .frame(minWidth: 440, idealWidth: 500, minHeight: 460, idealHeight: 640)
        .task(id: stats?.sessionId) {
            guard let session = stats?.sessionId else { return }
            while (try? await Task.sleep(for: .seconds(6))) != nil {
                guard store.users.contains(where: { $0.sessionId == session }) else { return dismiss() }
                store.requestUserStats(sessionId: session, statsOnly: true)
            }
        }
    }

    private func pingRow(_ title: LocalizedStringKey, _ packets: UInt32?, _ average: Float?, _ deviation: Float?) -> some View {
        GridRow {
            Text(title)
            Text(verbatim: packets.map(String.init) ?? "–")
            Text(verbatim: Format.milliseconds(average) ?? "–")
            Text(verbatim: Format.milliseconds(deviation) ?? "–")
        }
        .monospacedDigit()
    }

    private func packets(_ fromClient: PacketStats?, _ fromServer: PacketStats?) -> some View {
        Grid(alignment: .trailing, horizontalSpacing: 18, verticalSpacing: 6) {
            GridRow {
                Text(verbatim: "").gridColumnAlignment(.leading)
                Text("Good"); Text("Late"); Text("Lost"); Text("Resynced")
            }
            .foregroundStyle(.secondary)
            packetRow("From the user", fromClient)
            packetRow("To the user", fromServer)
        }
        .frame(maxWidth: .infinity)
    }

    private func packetRow(_ title: LocalizedStringKey, _ stats: PacketStats?) -> some View {
        GridRow {
            Text(title)
            Text(verbatim: stats.map { String($0.good) } ?? "–")
            Text(verbatim: stats.map { "\($0.late) (\(PacketStatsText.share($0.late, of: $0)))" } ?? "–")
            Text(verbatim: stats.map { "\($0.lost) (\(PacketStatsText.share($0.lost, of: $0)))" } ?? "–")
            Text(verbatim: stats.map { String($0.resync) } ?? "–")
        }
        .monospacedDigit()
    }
}
