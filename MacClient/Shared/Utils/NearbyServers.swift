import dnssd
import Foundation
import Network
import Observation

/// Mumble servers that announce themselves on the local network (Bonjour).
@Observable @MainActor
final class NearbyServers {
    struct Server: Identifiable, Hashable, Sendable {
        let id: String
        let name: String
        let host: String
        let port: UInt16
    }

    private(set) var servers: [Server] = []
    /// Why nothing can be found, such as a missing permission.
    private(set) var problem: String?
    @ObservationIgnored private var browser: NWBrowser?
    @ObservationIgnored private var lookups: [String: ServiceLookup] = [:]

    func start() {
        guard browser == nil else { return }
        let browser = NWBrowser(for: .bonjour(type: "_mumble._tcp", domain: nil), using: .tcp)
        self.browser = browser
        browser.stateUpdateHandler = { [weak self] state in
            MainActor.assumeIsolated {
                switch state {
                case .ready: self?.problem = nil
                case .waiting, .failed: self?.problem = String(localized: "Servers on your network can't be found. Allow Swimble to use the local network in the privacy settings.")
                default: break
                }
            }
        }
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            MainActor.assumeIsolated { self?.update(results) }
        }
        browser.start(queue: .main)
    }

    func stop() {
        browser?.cancel()
        browser = nil
        lookups.values.forEach { $0.cancel() }
        lookups = [:]
        servers = []
    }

    private func update(_ results: Set<NWBrowser.Result>) {
        var found: Set<String> = []
        for case .service(let name, let type, let domain, _) in results.map(\.endpoint) {
            let id = "\(name).\(type)\(domain)"
            guard found.insert(id).inserted, lookups[id] == nil else { continue }
            // The browser only names services; the address comes from a lookup.
            lookups[id] = ServiceLookup(name: name, type: type, domain: domain) { [weak self] host, port in
                guard let self, self.lookups[id] != nil else { return }
                self.servers.removeAll { $0.id == id }
                self.servers.append(Server(id: id, name: name, host: host, port: port))
                self.servers.sort { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
            }
        }
        for id in Array(lookups.keys) where !found.contains(id) { lookups.removeValue(forKey: id)?.cancel() }
        servers.removeAll { !found.contains($0.id) }
    }
}

/// One running DNS-SD lookup of a service's host name and port.
@MainActor private final class ServiceLookup {
    private var reference: DNSServiceRef?
    private let found: @MainActor (String, UInt16) -> Void

    init(name: String, type: String, domain: String, found: @escaping @MainActor (String, UInt16) -> Void) {
        self.found = found
        let callback: DNSServiceResolveReply = { _, _, _, error, _, host, port, _, _, context in
            guard error == kDNSServiceErr_NoError, let host, let context else { return }
            var name = String(cString: host)
            if name.hasSuffix(".") { name.removeLast() }
            let lookup = Unmanaged<ServiceLookup>.fromOpaque(context).takeUnretainedValue()
            // Delivered on the main queue, and never after `cancel()`.
            MainActor.assumeIsolated { lookup.found(name, UInt16(bigEndian: port)) }
        }
        guard DNSServiceResolve(&reference, 0, 0, name, type, domain, callback, Unmanaged.passUnretained(self).toOpaque()) == kDNSServiceErr_NoError,
              let reference else { return }
        DNSServiceSetDispatchQueue(reference, .main)
    }

    func cancel() {
        if let reference { DNSServiceRefDeallocate(reference) }
        reference = nil
    }
}
