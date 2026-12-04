#if DEBUG
import SwiftUI

/// Debug-only: when the `SWIMBLE_DEBUG_CONNECT` environment variable is set to
/// `host[:port]`, connect to it at launch, accept the server's certificate for
/// this session, and log the connection status. Removed once the real connect
/// UI lands (Task 6).
extension View {
    func debugAutoConnect(_ store: MumbleStore) -> some View {
        task {
            guard let target = ProcessInfo.processInfo.environment["SWIMBLE_DEBUG_CONNECT"], !target.isEmpty else { return }
            let parts = target.split(separator: ":")
            let host = String(parts[0])
            let port = parts.count > 1 ? UInt16(parts[1]) ?? 64738 : 64738
            store.connect(bookmark: ServerBookmark(name: "Debug", host: host, port: port, username: "SwimbleMobileDebug"))
            var lastStatus: ConnectionStatus?
            for _ in 0..<600 {
                if store.serverIdentityChallenge != nil { store.acceptServerIdentity(remember: false) }
                if store.connectionStatus != lastStatus {
                    lastStatus = store.connectionStatus
                    print("[DebugAutoConnect] connectionStatus=\(store.connectionStatus)")
                }
                if let engine = store.audioEngine as? IOSAudioEngine, store.connectionStatus == .connected {
                    print("[DebugAutoConnect] engine running=\(engine.isRunning) lastError=\(engine.lastError ?? "nil")")
                    return
                }
                try? await Task.sleep(for: .milliseconds(100))
            }
        }
    }
}
#endif
