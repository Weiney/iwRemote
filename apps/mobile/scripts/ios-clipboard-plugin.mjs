// Native iOS UIPasteboard image & text reader plugin injected into AppDelegate.swift.

export const IWR_CLIPBOARD_PLUGIN_SWIFT = `import UIKit
import Capacitor

@objc(IwrClipboardPlugin)
public class IwrClipboardPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "IwrClipboardPlugin"
    public let jsName = "IwrClipboard"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "readContent", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "peekMeta", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "writeImage", returnType: CAPPluginReturnPromise),
    ]

    private static let maxDimension: CGFloat = 4096
    private static let maxPngBytes: Int = 15 * 1024 * 1024
    private static let maxJpegBytes: Int = 16 * 1024 * 1024

    @objc func peekMeta(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            let pb = UIPasteboard.general
            call.resolve([
                "changeCount": pb.changeCount,
                "hasImages": pb.hasImages,
                "hasStrings": pb.hasStrings,
                "hasUrls": pb.hasURLs,
            ])
        }
    }

    @objc func writeImage(_ call: CAPPluginCall) {
        guard let b64 = call.getString("base64"), !b64.isEmpty,
              let data = Data(base64Encoded: b64, options: .ignoreUnknownCharacters),
              !data.isEmpty, data.count <= Self.maxJpegBytes,
              let img = UIImage(data: data) else {
            call.resolve(["ok": false])
            return
        }
        DispatchQueue.main.async {
            let pb = UIPasteboard.general
            pb.image = img
            call.resolve([
                "ok": true,
                "changeCount": pb.changeCount,
            ])
        }
    }

    @objc func readContent(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            let pb = UIPasteboard.general

            if pb.hasImages, let img = pb.image {
                let normalized = Self.normalizeImage(img)
                if let png = normalized.pngData(), png.count <= Self.maxPngBytes {
                    call.resolve([
                        "kind": "image",
                        "mime": "image/png",
                        "base64": png.base64EncodedString(),
                        "changeCount": pb.changeCount,
                    ])
                    return
                }
                if let jpg = normalized.jpegData(compressionQuality: 0.88), jpg.count <= Self.maxJpegBytes {
                    call.resolve([
                        "kind": "image",
                        "mime": "image/jpeg",
                        "base64": jpg.base64EncodedString(),
                        "changeCount": pb.changeCount,
                    ])
                    return
                }
            }

            if pb.hasStrings, let text = pb.string, !text.isEmpty {
                call.resolve([
                    "kind": "text",
                    "text": text,
                    "changeCount": pb.changeCount,
                ])
                return
            }

            if pb.hasURLs, let url = pb.url, !url.absoluteString.isEmpty {
                call.resolve([
                    "kind": "text",
                    "text": url.absoluteString,
                    "changeCount": pb.changeCount,
                ])
                return
            }

            call.resolve([
                "kind": "empty",
                "changeCount": pb.changeCount,
            ])
        }
    }

    private static func normalizeImage(_ image: UIImage) -> UIImage {
        let pixelWidth = image.size.width * image.scale
        let pixelHeight = image.size.height * image.scale
        let longestSide = max(pixelWidth, pixelHeight)
        guard pixelWidth > 0, pixelHeight > 0 else {
            return image
        }
        guard image.imageOrientation != .up || longestSide > maxDimension else {
            return image
        }
        let ratio = longestSide > maxDimension ? (maxDimension / longestSide) : 1.0
        let targetSize = CGSize(
            width: max(1, (pixelWidth * ratio).rounded()),
            height: max(1, (pixelHeight * ratio).rounded())
        )
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1.0
        format.opaque = false
        let renderer = UIGraphicsImageRenderer(size: targetSize, format: format)
        return renderer.image { _ in
            image.draw(in: CGRect(origin: .zero, size: targetSize))
        }
    }
}
`;
