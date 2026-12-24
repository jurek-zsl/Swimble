import Foundation
import ImageIO

/// Decodes chat images safely. Anyone in the channel can send one, and a tiny
/// compressed payload can declare gigapixels; a full decode of that would get
/// the app killed for memory. So the size is read from the header first,
/// oversized images are refused, and the rest are decoded straight to a
/// display-sized thumbnail, never to a full-resolution bitmap.
enum ChatImageDecoding {
    enum Result: Sendable {
        case image(CGImage)
        /// Declared dimensions beyond the caps; nothing was decoded.
        case tooLarge(width: Int, height: Int)
        case unreadable
    }

    /// The largest image (in source pixels) that is decoded at all: 48 MB as RGBA.
    static let maxSourcePixels = 12_000_000
    /// The longest side decoded at all, whatever the pixel count.
    static let maxSourceSide = 8192
    /// The longest side of a decoded image; chat never shows anything bigger.
    static let maxDisplayPixelSize = 1024

    private static var sourceOptions: CFDictionary { [kCGImageSourceShouldCache: false] as CFDictionary }

    /// The pixel size the image declares, read from its header without decoding it.
    static func pixelSize(of data: Data) -> (width: Int, height: Int)? {
        guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions) else { return nil }
        return pixelSize(of: source)
    }

    private static func pixelSize(of source: CGImageSource) -> (width: Int, height: Int)? {
        guard CGImageSourceGetCount(source) > 0,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, sourceOptions) as? [CFString: Any],
              let width = (properties[kCGImagePropertyPixelWidth] as? NSNumber)?.intValue,
              let height = (properties[kCGImagePropertyPixelHeight] as? NSNumber)?.intValue,
              width > 0, height > 0 else { return nil }
        return (width, height)
    }

    /// The first frame, at most `maxPixelSize` on its longest side; never upscaled.
    /// Pass larger source limits only for the user's own files.
    static func decode(_ data: Data, maxPixelSize: Int = maxDisplayPixelSize,
                       maxSourcePixels: Int = maxSourcePixels, maxSourceSide: Int = maxSourceSide) -> Result {
        guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions),
              let size = pixelSize(of: source) else { return .unreadable }
        guard size.width <= maxSourceSide, size.height <= maxSourceSide,
              size.width * size.height <= maxSourcePixels else {
            return .tooLarge(width: size.width, height: size.height)
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceThumbnailMaxPixelSize: min(maxPixelSize, max(size.width, size.height)),
            kCGImageSourceCreateThumbnailWithTransform: true,
            // Decode now (off the main thread), not lazily at first draw.
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
            return .unreadable
        }
        return .image(image)
    }
}

/// Decoded chat images (and refusals), keyed by their bytes, so scrolling
/// never decodes twice. Decoding runs off the main thread.
final class ChatImageCache: @unchecked Sendable {
    static let shared = ChatImageCache()

    private final class Entry {
        let result: ChatImageDecoding.Result
        init(_ result: ChatImageDecoding.Result) { self.result = result }
    }

    private let cache = NSCache<NSData, Entry>()
    private let decode: @Sendable (Data) -> ChatImageDecoding.Result

    init(decode: @escaping @Sendable (Data) -> ChatImageDecoding.Result = { ChatImageDecoding.decode($0) }) {
        self.decode = decode
        cache.totalCostLimit = 64 * 1024 * 1024
    }

    /// An already-decoded result, so a cached image shows without a flash.
    func cached(_ data: Data) -> ChatImageDecoding.Result? {
        cache.object(forKey: data as NSData)?.result
    }

    func result(for data: Data) async -> ChatImageDecoding.Result {
        if let hit = cached(data) { return hit }
        let decode = self.decode
        let result = await Task.detached(priority: .userInitiated) { decode(data) }.value
        cache.setObject(Entry(result), forKey: data as NSData, cost: Self.cost(of: result))
        return result
    }

    private static func cost(of result: ChatImageDecoding.Result) -> Int {
        guard case .image(let image) = result else { return 1 }
        return image.bytesPerRow * image.height
    }
}
