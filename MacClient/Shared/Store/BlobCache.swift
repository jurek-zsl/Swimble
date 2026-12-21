import Foundation

/// Server blobs (avatars, comments, channel descriptions) fetched on demand, like
/// Mumble: only for what a view actually shows. Rust announces each blob by hash;
/// reading `value(for:hash:fetch:)` asks Rust for the content (which sends one
/// `RequestBlob` if needed) and views reading it update when the content arrives.
@MainActor
@Observable
public final class BlobCache<Key: Hashable, Value: Equatable> {
    /// `(current hash, cached content)` for a key, read from Rust.
    public typealias Fetch = @MainActor (Key) -> (hash: String?, value: Value?)

    private var values: [Key: Value] = [:]
    /// The hash each entry in `values` belongs to.
    @ObservationIgnored private var hashes: [Key: String] = [:]
    /// Keys with a fetch scheduled for after the current view update.
    @ObservationIgnored private var scheduled: Set<Key> = []
    /// Keys a view asked for whose content is not here yet.
    @ObservationIgnored private var wanted: Set<Key> = []

    public init() {}

    /// The content for `key` if it matches `hash`; otherwise `nil`, and a fetch is
    /// scheduled (never from inside the view update that is reading this).
    public func value(for key: Key, hash: String?, fetch: @escaping Fetch) -> Value? {
        let cached = values[key]
        guard let hash else { return nil }
        if let cached, hashes[key] == hash { return cached }
        wanted.insert(key)
        if scheduled.insert(key).inserted {
            Task { @MainActor [weak self] in self?.load(key, fetch: fetch) }
        }
        return nil
    }

    /// The content for `key` if already here, without fetching (e.g. for search).
    public func cachedValue(for key: Key, hash: String?) -> Value? {
        let cached = values[key]
        guard let hash, hashes[key] == hash else { return nil }
        return cached
    }

    /// Read the current content from Rust (after it arrived, or to request it).
    public func load(_ key: Key, fetch: Fetch) {
        scheduled.remove(key)
        let (hash, value) = fetch(key)
        guard hash != nil else {
            drop(key)
            return
        }
        if let value {
            wanted.remove(key)
            hashes[key] = hash
            if values[key] != value { values[key] = value }
        } else if hashes[key] != hash {
            // Replaced on the server and not here yet: free the old content now.
            drop(key)
        }
    }

    /// Rust says the content for `key` arrived or was dropped. Loads it only if
    /// a view asked for it; otherwise just forgets the old content, so a change
    /// never fetches anything nobody is looking at.
    public func contentChanged(_ key: Key, fetch: Fetch) {
        if wanted.contains(key) {
            load(key, fetch: fetch)
        } else {
            drop(key)
        }
    }

    public func drop(_ key: Key) {
        hashes[key] = nil
        if values[key] != nil { values[key] = nil }
    }

    public func removeAll() {
        hashes.removeAll()
        scheduled.removeAll()
        wanted.removeAll()
        if !values.isEmpty { values.removeAll() }
    }
}
