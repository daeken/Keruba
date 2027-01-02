// SPDX-License-Identifier: MIT
import Accelerate
import CoreGraphics
import Foundation

struct DisplayError: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

/// Consumes one stream on one reader queue. Keeps at most one partial payload.
final class Y4MDecoder {
    private var line = Data()
    private var payload = Data()
    private var width = 0
    private var height = 0
    private var readingFrame = false
    private var conversion = vImage_YpCbCrToARGB()

    init() throws {
        var range = vImage_YpCbCrPixelRange(Yp_bias: 16, CbCr_bias: 128, YpRangeMax: 235,
                                             CbCrRangeMax: 240, YpMax: 255, YpMin: 0,
                                             CbCrMax: 255, CbCrMin: 0)
        let result = vImageConvert_YpCbCrToARGB_GenerateConversion(kvImage_YpCbCrToARGBMatrix_ITU_R_709_2,
            &range, &conversion, kvImage420Yp8_Cb8_Cr8, kvImageARGB8888, 0)
        guard result == kvImageNoError else { throw DisplayError("Cannot initialize video conversion.") }
    }

    func feed(_ chunk: Data, frame: (CGImage) -> Void) throws {
        var cursor = chunk.startIndex
        while cursor < chunk.endIndex {
            if readingFrame {
                let length = width * height * 3 / 2
                let end = cursor + min(length - payload.count, chunk.endIndex - cursor)
                payload.append(contentsOf: chunk[cursor..<end])
                cursor = end
                if payload.count == length {
                    frame(try makeImage())
                    payload.removeAll(keepingCapacity: true)
                    readingFrame = false
                }
            } else {
                let end = chunk[cursor...].firstIndex(of: 10) ?? chunk.endIndex
                guard line.count + (end - cursor) <= 512 else { throw DisplayError("Video header is too long.") }
                line.append(contentsOf: chunk[cursor..<end])
                cursor = end
                if end != chunk.endIndex {
                    guard let header = String(data: line, encoding: .ascii) else { throw DisplayError("Invalid video header.") }
                    try readHeader(header)
                    line.removeAll(keepingCapacity: true)
                    cursor += 1
                }
            }
        }
    }

    func finish() throws {
        if readingFrame || !line.isEmpty { throw DisplayError("The video stream ended mid-frame or mid-header.") }
    }

    private func readHeader(_ header: String) throws {
        if width != 0 {
            guard header == "FRAME" || header.hasPrefix("FRAME ") else { throw DisplayError("Video frame marker is missing.") }
            readingFrame = true
            return
        }
        let tags = header.split(separator: " ")
        func value(_ prefix: Character) -> Substring? { tags.dropFirst().first { $0.first == prefix }?.dropFirst() }
        guard tags.first == "YUV4MPEG2", let w = value("W").flatMap({ Int($0) }), let h = value("H").flatMap({ Int($0) }),
              [(640, 360), (960, 540), (1920, 1080)].contains(where: { $0 == (w, h) }),
              value("C") == "420mpeg2", !tags.contains("XCOLORRANGE=FULL") else {
            throw DisplayError("Unsupported Y4M video format.")
        }
        width = w
        height = h
        payload.reserveCapacity(w * h * 3 / 2)
    }

    private func makeImage() throws -> CGImage {
        let pixels = width * height
        var bytes = Data(count: pixels * 4)
        let result: vImage_Error = bytes.withUnsafeMutableBytes { output in
            payload.withUnsafeBytes { input in
                let base = UnsafeMutableRawPointer(mutating: input.baseAddress!)
                func plane(_ offset: Int, _ w: Int, _ h: Int) -> vImage_Buffer {
                    vImage_Buffer(data: base.advanced(by: offset), height: UInt(h), width: UInt(w), rowBytes: w)
                }
                var y = plane(0, width, height)
                var cb = plane(pixels, width / 2, height / 2)
                var cr = plane(pixels + pixels / 4, width / 2, height / 2)
                var dst = vImage_Buffer(data: output.baseAddress, height: UInt(height), width: UInt(width), rowBytes: width * 4)
                return vImageConvert_420Yp8_Cb8_Cr8ToARGB8888(&y, &cb, &cr, &dst, &conversion, nil, 255, 0)
            }
        }
        guard result == kvImageNoError, let provider = CGDataProvider(data: bytes as CFData),
              let color = CGColorSpace(name: CGColorSpace.itur_709),
              let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
                bytesPerRow: width * 4, space: color, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue)
                    .union(.byteOrder32Big), provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        else { throw DisplayError("Cannot render the video frame.") }
        return image
    }
}
