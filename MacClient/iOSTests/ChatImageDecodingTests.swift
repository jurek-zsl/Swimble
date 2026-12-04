import Compression
import UIKit
import XCTest
@testable import SwimbleMobile

/// Chat images come from other users, so a tiny payload that declares huge
/// dimensions (a decompression bomb) must never be decoded in full.
final class ChatImageDecodingTests: XCTestCase {
    func testDecompressionBombIsRefusedFromItsHeader() throws {
        // 30000×30000 1-bit grayscale: ~110 KB on disk, 3.6 GB as RGBA.
        let bomb = try PNGBuilder.blackAndWhite(width: 30_000, height: 30_000)
        XCTAssertLessThan(bomb.count, 200_000, "the test payload itself should be small")

        let size = try XCTUnwrap(ChatImageDecoding.pixelSize(of: bomb))
        XCTAssertEqual(size.width, 30_000)
        XCTAssertEqual(size.height, 30_000)

        guard case .tooLarge(let width, let height) = ChatImageDecoding.decode(bomb) else {
            return XCTFail("a 900-megapixel image must be refused")
        }
        XCTAssertEqual(width, 30_000)
        XCTAssertEqual(height, 30_000)
    }

    func testOneHugeSideIsRefusedEvenWithFewPixels() throws {
        let strip = try PNGBuilder.blackAndWhite(width: 40_000, height: 1)
        guard case .tooLarge = ChatImageDecoding.decode(strip) else {
            return XCTFail("a 40000-pixel-wide strip must be refused")
        }
    }

    func testLargeAllowedImageIsDownsampled() throws {
        let photo = try PNGBuilder.blackAndWhite(width: 4000, height: 2500)
        guard case .image(let image) = ChatImageDecoding.decode(photo) else {
            return XCTFail("a 10-megapixel image is allowed")
        }
        XCTAssertLessThanOrEqual(max(image.width, image.height), ChatImageDecoding.maxDisplayPixelSize)
        XCTAssertGreaterThan(image.width, image.height, "aspect ratio kept")
    }

    func testSmallImageDecodesAtItsOwnSize() throws {
        let png = UIGraphicsImageRenderer(size: CGSize(width: 16, height: 16), format: {
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            return format
        }()).pngData { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 16, height: 16))
        }
        guard case .image(let image) = ChatImageDecoding.decode(png) else {
            return XCTFail("a 16×16 PNG should decode")
        }
        XCTAssertEqual(image.width, 16)
        XCTAssertEqual(image.height, 16)
    }

    func testGarbageIsUnreadable() {
        for payload in [Data(), Data("not an image".utf8), Data(repeating: 0xFF, count: 512)] {
            guard case .unreadable = ChatImageDecoding.decode(payload) else {
                return XCTFail("\(payload.count)-byte junk should be unreadable")
            }
        }
    }

    func testTruncatedImageDoesNotCrashOrClaimTooLarge() throws {
        let png = try PNGBuilder.blackAndWhite(width: 64, height: 64)
        let truncated = png.prefix(60)
        if case .tooLarge = ChatImageDecoding.decode(Data(truncated)) {
            XCTFail("a truncated small image isn't too large")
        }
    }

    func testCacheDecodesEachPayloadOnce() async throws {
        let counter = DecodeCounter()
        let cache = ChatImageCache { data in
            counter.increment()
            return ChatImageDecoding.decode(data)
        }
        let png = try PNGBuilder.blackAndWhite(width: 8, height: 8)
        XCTAssertNil(cache.cached(png))

        let first = await cache.result(for: png)
        let second = await cache.result(for: png)
        guard case .image = first, case .image = second else { return XCTFail("should decode") }
        XCTAssertEqual(counter.count, 1)
        XCTAssertNotNil(cache.cached(png), "a decoded image is available synchronously")
    }

    func testCacheRemembersRefusals() async throws {
        let counter = DecodeCounter()
        let cache = ChatImageCache { data in
            counter.increment()
            return ChatImageDecoding.decode(data)
        }
        let bomb = try PNGBuilder.blackAndWhite(width: 30_000, height: 30_000)
        _ = await cache.result(for: bomb)
        guard case .tooLarge = await cache.result(for: bomb) else { return XCTFail("still refused") }
        XCTAssertEqual(counter.count, 1)
    }
}

private final class DecodeCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var value = 0
    var count: Int { lock.withLock { value } }
    func increment() { lock.withLock { value += 1 } }
}

/// Writes all-black 1-bit grayscale PNGs without ever holding the raw image:
/// zero rows are streamed through a DEFLATE compressor a chunk at a time.
enum PNGBuilder {
    struct Failure: Error {}

    static func blackAndWhite(width: Int, height: Int) throws -> Data {
        var png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
        var header = Data()
        header.appendBigEndian(UInt32(width))
        header.appendBigEndian(UInt32(height))
        header.append(contentsOf: [1, 0, 0, 0, 0]) // bit depth 1, grayscale, deflate, no filter, no interlace
        png.appendChunk("IHDR", header)

        let rowBytes = 1 + (width + 7) / 8 // filter byte + packed pixels
        let total = rowBytes * height
        var zlib = Data([0x78, 0x01])
        zlib.append(try deflateZeros(count: total))
        // Adler-32 of all-zero bytes: a stays 1, b grows by 1 per byte.
        let adler = (UInt32(total % 65_521) << 16) | 1
        zlib.appendBigEndian(adler)
        png.appendChunk("IDAT", zlib)
        png.appendChunk("IEND", Data())
        return png
    }

    private static func deflateZeros(count: Int) throws -> Data {
        let chunk = 1 << 20
        let zeros = [UInt8](repeating: 0, count: chunk)
        var output = Data()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        let streamPointer = UnsafeMutablePointer<compression_stream>.allocate(capacity: 1)
        defer { streamPointer.deallocate() }
        guard compression_stream_init(streamPointer, COMPRESSION_STREAM_ENCODE, COMPRESSION_ZLIB) == COMPRESSION_STATUS_OK else {
            throw Failure()
        }
        defer { compression_stream_destroy(streamPointer) }
        var remaining = count
        try zeros.withUnsafeBufferPointer { source in
            try buffer.withUnsafeMutableBufferPointer { destination in
                var finished = false
                while !finished {
                    if streamPointer.pointee.src_size == 0 && remaining > 0 {
                        let take = min(chunk, remaining)
                        remaining -= take
                        streamPointer.pointee.src_ptr = source.baseAddress!
                        streamPointer.pointee.src_size = take
                    }
                    streamPointer.pointee.dst_ptr = destination.baseAddress!
                    streamPointer.pointee.dst_size = destination.count
                    let flags = remaining == 0 ? Int32(COMPRESSION_STREAM_FINALIZE.rawValue) : 0
                    let status = compression_stream_process(streamPointer, flags)
                    guard status != COMPRESSION_STATUS_ERROR else { throw Failure() }
                    output.append(destination.baseAddress!, count: destination.count - streamPointer.pointee.dst_size)
                    finished = status == COMPRESSION_STATUS_END
                }
            }
        }
        return output
    }
}

private extension Data {
    mutating func appendBigEndian(_ value: UInt32) {
        append(contentsOf: [UInt8(value >> 24), UInt8((value >> 16) & 0xFF), UInt8((value >> 8) & 0xFF), UInt8(value & 0xFF)])
    }

    mutating func appendChunk(_ type: String, _ body: Data) {
        appendBigEndian(UInt32(body.count))
        let typed = Data(type.utf8) + body
        append(typed)
        appendBigEndian(CRC32.checksum(typed))
    }
}

private enum CRC32 {
    static let table: [UInt32] = (0..<256).map { index in
        var c = UInt32(index)
        for _ in 0..<8 { c = c & 1 != 0 ? 0xEDB8_8320 ^ (c >> 1) : c >> 1 }
        return c
    }

    static func checksum(_ data: Data) -> UInt32 {
        var crc: UInt32 = 0xFFFF_FFFF
        for byte in data { crc = table[Int((crc ^ UInt32(byte)) & 0xFF)] ^ (crc >> 8) }
        return crc ^ 0xFFFF_FFFF
    }
}
