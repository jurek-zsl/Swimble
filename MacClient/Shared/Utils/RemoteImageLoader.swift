import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Fetches images other people linked to in chat. The address comes from a
/// stranger, so a download has no cookies or cache, is stopped once it is too
/// big, and the result only ever goes to the size-capped decoder.
final class RemoteImageLoader: @unchecked Sendable {
    static let shared = RemoteImageLoader()
    static let maxBytes = 8 * 1024 * 1024
    static let maxRedirects = 5

    enum Failure: Error, Equatable { case tooLarge, notAnImage, unreachable }

    private let cache = NSCache<NSURL, NSData>()
    private let session: URLSession

    init(configuration: URLSessionConfiguration = .ephemeral) {
        configuration.httpShouldSetCookies = false
        configuration.httpCookieAcceptPolicy = .never
        configuration.httpCookieStorage = nil
        configuration.urlCredentialStorage = nil
        configuration.urlCache = nil
        configuration.timeoutIntervalForRequest = 15
        configuration.timeoutIntervalForResource = 45
        configuration.httpMaximumConnectionsPerHost = 2
        session = URLSession(configuration: configuration)
        cache.totalCostLimit = 48 * 1024 * 1024
    }

    static func isAllowed(_ url: URL) -> Bool {
        ["http", "https"].contains(url.scheme?.lowercased()) && url.host()?.isEmpty == false
    }

    func cached(_ url: URL) -> Data? { cache.object(forKey: url as NSURL) as Data? }

    /// The image file at `url`. Throws `CancellationError` when the row went away.
    func data(from url: URL) async throws -> Data {
        if let hit = cached(url) { return hit }
        guard Self.isAllowed(url) else { throw Failure.unreachable }
        do {
            let (bytes, response) = try await session.bytes(for: URLRequest(url: url), delegate: RedirectLimit())
            guard let http = response as? HTTPURLResponse, (200...299).contains(http.statusCode) else { throw Failure.unreachable }
            if let type = http.mimeType?.lowercased(), !type.hasPrefix("image/"), type != "application/octet-stream", type != "binary/octet-stream" {
                throw Failure.notAnImage
            }
            guard response.expectedContentLength <= Int64(Self.maxBytes) else { throw Failure.tooLarge }
            var data = Data()
            data.reserveCapacity(max(0, Int(response.expectedContentLength)))
            for try await byte in bytes {
                guard data.count < Self.maxBytes else { throw Failure.tooLarge }
                data.append(byte)
            }
            cache.setObject(data as NSData, forKey: url as NSURL, cost: data.count)
            return data
        } catch let failure as Failure {
            throw failure
        } catch {
            if Task.isCancelled || (error as? URLError)?.code == .cancelled { throw CancellationError() }
            throw Failure.unreachable
        }
    }

    /// Follows a few redirects, never to another kind of address or from a
    /// protected connection to an open one.
    private final class RedirectLimit: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        private var count = 0

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest) async -> URLRequest? {
            count += 1
            guard count <= RemoteImageLoader.maxRedirects, let url = request.url, RemoteImageLoader.isAllowed(url),
                  !(response.url?.scheme?.lowercased() == "https" && url.scheme?.lowercased() == "http") else { return nil }
            return request
        }
    }
}

/// Makes the user's own picture small enough for the server.
enum OutgoingImage {
    struct Encoded: Equatable, Sendable {
        let data: Data
        let mimeType: String

        var html: String { "<img src=\"data:\(mimeType);base64,\(data.base64EncodedString())\" />" }
    }

    /// Characters a message of this many image bytes needs, apart from its text.
    static func htmlLength(ofBytes count: Int) -> Int { (count + 2) / 3 * 4 + 48 }

    /// The largest image that still fits in a message of `limit` characters (0: no
    /// limit) together with `textLength` others.
    static func byteBudget(limit: Int, textLength: Int) -> Int {
        guard limit > 0 else { return 2 * 1024 * 1024 }
        return max(0, (limit - textLength - 48) / 4 * 3 - 2)
    }

    /// Re-encodes the picture, which also drops its location and camera data, at the
    /// best quality that fits. nil when it can't be read or can't get small enough.
    static func encode(_ source: Data, maxBytes: Int, maxPixelSize: Int = 1600) -> Encoded? {
        var side = maxPixelSize
        while side >= 64 {
            guard case .image(let image) = ChatImageDecoding.decode(source, maxPixelSize: side, maxSourcePixels: 200_000_000, maxSourceSide: 30_000) else { return nil }
            let isOpaque = [.none, .noneSkipLast, .noneSkipFirst].contains(image.alphaInfo)
            if let png = write(image, as: .png, quality: nil), png.count <= maxBytes { return Encoded(data: png, mimeType: "image/png") }
            let flat = isOpaque ? image : onWhite(image)
            for quality in [0.9, 0.75, 0.6, 0.45] {
                if let jpeg = write(flat, as: .jpeg, quality: quality), jpeg.count <= maxBytes { return Encoded(data: jpeg, mimeType: "image/jpeg") }
            }
            side = min(side, max(image.width, image.height)) * 3 / 4
        }
        return nil
    }

    /// A square avatar, cropped to the middle.
    static func avatar(from source: Data, side: Int = 256, maxBytes: Int = 120_000) -> Data? {
        guard case .image(let image) = ChatImageDecoding.decode(source, maxPixelSize: side * 4, maxSourcePixels: 200_000_000, maxSourceSide: 30_000) else { return nil }
        let edge = min(image.width, image.height)
        let crop = CGRect(x: (image.width - edge) / 2, y: (image.height - edge) / 2, width: edge, height: edge)
        guard let square = image.cropping(to: crop), let data = write(square, as: .png, quality: nil) else { return nil }
        return encode(data, maxBytes: maxBytes, maxPixelSize: side)?.data
    }

    /// JPEG has no transparency; without this it would turn black.
    private static func onWhite(_ image: CGImage) -> CGImage {
        guard let context = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8, bytesPerRow: 0,
                                      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { return image }
        let area = CGRect(x: 0, y: 0, width: image.width, height: image.height)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(area)
        context.draw(image, in: area)
        return context.makeImage() ?? image
    }

    private static func write(_ image: CGImage, as type: UTType, quality: Double?) -> Data? {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(data, type.identifier as CFString, 1, nil) else { return nil }
        CGImageDestinationAddImage(destination, image, quality.map { [kCGImageDestinationLossyCompressionQuality: $0] as CFDictionary })
        return CGImageDestinationFinalize(destination) ? data as Data : nil
    }
}
