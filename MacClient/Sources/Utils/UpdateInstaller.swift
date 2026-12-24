import CryptoKit
import Foundation
import Security

/// Downloads a release, makes sure it really is Swimble from the same
/// developer, and puts it in place of the running app when that quits.
enum UpdateInstaller {
    enum Problem: LocalizedError {
        case notInstallable, download, checksum, image, signature, version, replace(String)

        var errorDescription: String? {
            switch self {
            case .notInstallable: String(localized: "This copy of Swimble can't replace itself. Download the update from the release page.")
            case .download: String(localized: "The update couldn't be downloaded.")
            case .checksum: String(localized: "The download was damaged. Try again.")
            case .image: String(localized: "The downloaded file couldn't be opened.")
            case .signature: String(localized: "The update isn't signed by the developer of this copy, so it wasn't installed.")
            case .version: String(localized: "The download contains a different version than announced, so it wasn't installed.")
            case .replace(let reason): String(localized: "The update couldn't be installed: \(reason)")
            }
        }
    }

    // MARK: Whether this copy can update itself

    /// What the update has to satisfy: the same app, signed by the same developer. Nil for
    /// copies without a developer's signature, where nothing could be compared.
    static func ownRequirement() -> SecRequirement? {
        var code: SecCode?, still: SecStaticCode?
        guard SecCodeCopySelf([], &code) == errSecSuccess, let code, SecCodeCopyStaticCode(code, [], &still) == errSecSuccess, let still else { return nil }
        return requirement(of: still)
    }

    static func requirement(of code: SecStaticCode) -> SecRequirement? {
        var info: CFDictionary?, requirement: SecRequirement?
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
              (info as? [CFString: Any])?[kSecCodeInfoTeamIdentifier] != nil,
              SecCodeCopyDesignatedRequirement(code, [], &requirement) == errSecSuccess else { return nil }
        return requirement
    }

    /// A copy run from a disk image, or by macOS from a hidden place, can't be replaced.
    static func canReplace(_ app: URL) -> Bool {
        let folder = app.deletingLastPathComponent().path
        return app.pathExtension == "app" && !app.path.contains("/AppTranslocation/") && !app.path.hasPrefix("/Volumes/")
            && FileManager.default.isWritableFile(atPath: folder) && FileManager.default.isWritableFile(atPath: app.path)
    }

    // MARK: Preparing

    /// Downloads and checks the release. Returns the new app, ready to be moved into place.
    static func prepare(_ release: UpdateRelease, replacing app: URL, requirement: SecRequirement, progress: @escaping @Sendable (Double) -> Void) async throws -> URL {
        let files = FileManager.default
        let folder = files.temporaryDirectory.appending(path: "SwimbleUpdate-\(UUID().uuidString)")
        try files.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        defer { try? files.removeItem(at: folder) }
        let image = folder.appending(path: "Swimble.dmg")
        try await download(release.image, to: image, progress: progress)
        guard try sha256(of: image) == release.sha256 else { throw Problem.checksum }
        return try await unpack(image, in: folder, version: release.version, replacing: app, requirement: requirement)
    }

    static func unpack(_ image: URL, in folder: URL, version: String, replacing app: URL, requirement: SecRequirement) async throws -> URL {
        let files = FileManager.default, mount = folder.appending(path: "mount")
        try files.createDirectory(at: mount, withIntermediateDirectories: true)
        guard await run("/usr/bin/hdiutil", ["attach", image.path, "-nobrowse", "-readonly", "-noautoopen", "-quiet", "-mountpoint", mount.path]) else { throw Problem.image }
        // On the volume of the app, so that moving it into place can't stop halfway.
        let staging = try files.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: app, create: true)
        let staged = staging.appending(path: "Swimble.app")
        do {
            let copied = await run("/usr/bin/ditto", [mount.appending(path: "Swimble.app").path, staged.path])
            _ = await run("/usr/bin/hdiutil", ["detach", mount.path, "-force", "-quiet"])
            guard copied else { throw Problem.image }
            // The copy is checked, not the image: it is what will run.
            try verify(staged, version: version, requirement: requirement)
        } catch {
            try? files.removeItem(at: staging)
            throw error
        }
        return staged
    }

    static func verify(_ app: URL, version: String, requirement: SecRequirement) throws {
        var code: SecStaticCode?, notarized: SecRequirement?
        let flags = SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSStrictValidate | kSecCSCheckNestedCode)
        guard SecStaticCodeCreateWithPath(app as CFURL, [], &code) == errSecSuccess, let code,
              SecStaticCodeCheckValidity(code, flags, requirement) == errSecSuccess,
              SecRequirementCreateWithString("notarized" as CFString, [], &notarized) == errSecSuccess,
              SecStaticCodeCheckValidity(code, flags, notarized) == errSecSuccess else { throw Problem.signature }
        let info = NSDictionary(contentsOf: app.appending(path: "Contents/Info.plist"))
        guard info?["CFBundleShortVersionString"] as? String == version else { throw Problem.version }
    }

    static func sha256(of file: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        var hash = SHA256()
        while let part = try handle.read(upToCount: 1 << 20), !part.isEmpty { hash.update(data: part) }
        return hash.finalize().map { String(format: "%02x", $0) }.joined()
    }

    private static func download(_ url: URL, to file: URL, progress: @escaping @Sendable (Double) -> Void) async throws {
        let holder = DownloadHolder()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, any Error>) in
                let task = URLSession.shared.downloadTask(with: url) { temporary, response, error in
                    done.resume(with: Result {
                        if let error { throw error }
                        guard let temporary, (response as? HTTPURLResponse)?.statusCode == 200 else { throw Problem.download }
                        try FileManager.default.moveItem(at: temporary, to: file)
                    })
                }
                holder.start(task, progress: progress)
            }
        } onCancel: { holder.cancel() }
    }

    /// Lets a cancelled `Task` stop its download.
    private final class DownloadHolder: @unchecked Sendable {
        private let lock = NSLock()
        private var task: URLSessionDownloadTask?
        private var observation: NSKeyValueObservation?
        private var isCancelled = false

        func start(_ task: URLSessionDownloadTask, progress: @escaping @Sendable (Double) -> Void) {
            lock.withLock {
                self.task = task
                observation = task.progress.observe(\.fractionCompleted) { value, _ in progress(value.fractionCompleted) }
                task.resume()
                if isCancelled { task.cancel() }
            }
        }

        func cancel() { lock.withLock { isCancelled = true; task?.cancel() } }
    }

    /// Whether the program ended well.
    private static func run(_ program: String, _ arguments: [String]) async -> Bool {
        await withCheckedContinuation { done in
            let process = Process()
            process.executableURL = URL(fileURLWithPath: program)
            process.arguments = arguments
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            process.terminationHandler = { done.resume(returning: $0.terminationStatus == 0) }
            do { try process.run() } catch {
                process.terminationHandler = nil
                done.resume(returning: false)
            }
        }
    }

    // MARK: Installing

    /// Swaps the apps. Swimble does it itself while it quits: macOS lets an app
    /// change only apps of the same developer.
    static func install(_ staged: URL, over app: URL) throws {
        defer { try? FileManager.default.removeItem(at: staged.deletingLastPathComponent()) }
        do { _ = try FileManager.default.replaceItemAt(app, withItemAt: staged, options: .usingNewMetadataOnly) } catch {
            throw Problem.replace(error.localizedDescription)
        }
    }

    /// Opens the app once this process has ended.
    static func openAfterQuitting(_ app: URL) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/sh")
        process.arguments = ["-c", "while /bin/kill -0 \"$0\" 2>/dev/null; do /bin/sleep 0.2; done; exec /usr/bin/open \"$1\"", "\(ProcessInfo.processInfo.processIdentifier)", app.path]
        try? process.run()
    }
}

/// A published version that can be installed.
struct UpdateRelease: Equatable, Sendable {
    let version: String
    let page: URL
    let notes: String
    let image: URL
    let sha256: String
    let size: Int

    private struct Answer: Decodable {
        struct Asset: Decodable { let name: String; let size: Int; let digest: String?; let browser_download_url: URL }
        let tag_name: String
        let html_url: URL
        let body: String?
        let assets: [Asset]
    }

    /// The release in GitHub's answer. `image` is only taken from Swimble's own releases.
    static func parse(_ data: Data) throws -> (version: String, page: URL, release: UpdateRelease?) {
        let answer = try JSONDecoder().decode(Answer.self, from: data)
        let version = answer.tag_name.trimmingCharacters(in: CharacterSet(charactersIn: "vV"))
        guard let asset = answer.assets.first(where: { $0.name == "Swimble-\(version).dmg" }),
              asset.browser_download_url.absoluteString.hasPrefix("https://github.com/jurek-zsl/Swimble/releases/download/"),
              let digest = asset.digest, digest.hasPrefix("sha256:") else { return (version, answer.html_url, nil) }
        return (version, answer.html_url, UpdateRelease(version: version, page: answer.html_url, notes: answer.body ?? "", image: asset.browser_download_url,
                                                        sha256: String(digest.dropFirst(7)).lowercased(), size: asset.size))
    }
}
