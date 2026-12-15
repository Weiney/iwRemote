// Native iOS UIFeedbackGenerator haptic bridge injected into AppDelegate.swift.

export const IWR_HAPTICS_PLUGIN_SWIFT = `import UIKit
import Capacitor

@objc(IwrHapticsPlugin)
public class IwrHapticsPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "IwrHapticsPlugin"
    public let jsName = "IwrHaptics"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "trigger", returnType: CAPPluginReturnPromise),
    ]

    private lazy var selectionGen = UISelectionFeedbackGenerator()
    private lazy var lightGen = UIImpactFeedbackGenerator(style: .light)
    private lazy var mediumGen = UIImpactFeedbackGenerator(style: .medium)
    private var rigidGenStorage: AnyObject?
    @available(iOS 13.0, *)
    private var rigidGen: UIImpactFeedbackGenerator {
        if let existing = rigidGenStorage as? UIImpactFeedbackGenerator {
            return existing
        }
        let gen = UIImpactFeedbackGenerator(style: .rigid)
        rigidGenStorage = gen
        return gen
    }
    private var lastSelectionAt: CFTimeInterval = 0

    @objc func trigger(_ call: CAPPluginCall) {
        let kind = call.getString("kind") ?? "selection"
        DispatchQueue.main.async { [weak self] in
            guard let self = self else {
                call.resolve()
                return
            }
            switch kind {
            case "light":
                if #available(iOS 13.0, *) {
                    self.lightGen.impactOccurred(intensity: 0.65)
                } else {
                    self.lightGen.impactOccurred()
                }
                self.lightGen.prepare()
            case "medium":
                self.mediumGen.impactOccurred()
                self.mediumGen.prepare()
            case "rigid":
                if #available(iOS 13.0, *) {
                    self.rigidGen.impactOccurred(intensity: 0.95)
                    self.rigidGen.prepare()
                } else {
                    self.mediumGen.impactOccurred()
                    self.mediumGen.prepare()
                }
            default:
                let now = CACurrentMediaTime()
                if now - self.lastSelectionAt >= 0.042 {
                    self.lastSelectionAt = now
                    self.selectionGen.selectionChanged()
                    self.selectionGen.prepare()
                }
            }
            call.resolve()
        }
    }
}
`;
