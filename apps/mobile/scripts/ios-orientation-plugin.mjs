// Native iOS dynamic interface orientation manager & Capacitor plugin injected into AppDelegate.swift.

export const IWR_ORIENTATION_PLUGIN_SWIFT = `import UIKit
import Capacitor
import GameController

final class IwrOrientationManager {
    static let shared = IwrOrientationManager()
    var mask: UIInterfaceOrientationMask = .portrait
    var statusBarHidden: Bool = false
    var keepAwake: Bool = false
    private init() {}

    func applyIdleTimer(appActive: Bool = UIApplication.shared.applicationState != .background) {
        UIApplication.shared.isIdleTimerDisabled = keepAwake && appActive
    }

    func currentPeripheralState() -> (keyboard: Bool, pointer: Bool) {
        if #available(iOS 14.0, *) {
            let hasKb = GCKeyboard.coalesced != nil
            let hasPtr = GCMouse.current != nil || !GCMouse.mice().isEmpty
            return (hasKb, hasPtr)
        }
        return (false, false)
    }
}

@objc(IwrOrientationPlugin)
public class IwrOrientationPlugin: CAPPlugin, CAPBridgedPlugin {
    public let identifier = "IwrOrientationPlugin"
    public let jsName = "IwrOrientation"
    public let pluginMethods: [CAPPluginMethod] = [
        CAPPluginMethod(name: "setOrientation", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "setFullscreen", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "setKeepAwake", returnType: CAPPluginReturnPromise),
        CAPPluginMethod(name: "getPeripheralState", returnType: CAPPluginReturnPromise),
    ]

    @objc func getPeripheralState(_ call: CAPPluginCall) {
        DispatchQueue.main.async {
            let state = IwrOrientationManager.shared.currentPeripheralState()
            call.resolve([
                "hasExternalKeyboard": state.keyboard,
                "hasExternalPointer": state.pointer,
                "hasExternalPeripheral": state.keyboard || state.pointer,
            ])
        }
    }

    @objc func setKeepAwake(_ call: CAPPluginCall) {
        let enabled = call.getBool("enabled") ?? false
        DispatchQueue.main.async {
            IwrOrientationManager.shared.keepAwake = enabled
            IwrOrientationManager.shared.applyIdleTimer()
            call.resolve(["enabled": enabled])
        }
    }

    @objc func setFullscreen(_ call: CAPPluginCall) {
        let hidden = call.getBool("fullscreen") ?? false
        DispatchQueue.main.async { [weak self] in
            IwrOrientationManager.shared.statusBarHidden = hidden

            let updateAppearance: (UIViewController) -> Void = { root in
                var current: UIViewController? = root
                while let vc = current {
                    vc.setNeedsStatusBarAppearanceUpdate()
                    if #available(iOS 11.0, *) {
                        vc.setNeedsUpdateOfHomeIndicatorAutoHidden()
                    }
                    current = vc.presentedViewController
                }
            }

            if let bridgeVc = self?.bridge?.viewController {
                updateAppearance(bridgeVc)
            }
            for scene in UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }) {
                for window in scene.windows {
                    if let root = window.rootViewController {
                        updateAppearance(root)
                    }
                }
            }
            call.resolve(["fullscreen": hidden])
        }
    }

    @objc func setOrientation(_ call: CAPPluginCall) {
        let mode = call.getString("mode") ?? "portrait"
        DispatchQueue.main.async { [weak self] in
            if UIDevice.current.userInterfaceIdiom == .pad {
                IwrOrientationManager.shared.mask = .all
                call.resolve(["mode": mode])
                return
            }

            switch mode {
            case "auto":
                IwrOrientationManager.shared.mask = .allButUpsideDown
            case "landscape":
                IwrOrientationManager.shared.mask = .landscape
            default:
                IwrOrientationManager.shared.mask = .portrait
            }

            let vc = self?.bridge?.viewController
            if #available(iOS 16.0, *) {
                vc?.setNeedsUpdateOfSupportedInterfaceOrientations()
                let windowScene = vc?.view.window?.windowScene
                    ?? UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
                if let scene = windowScene {
                    switch mode {
                    case "portrait":
                        scene.requestGeometryUpdate(.iOS(interfaceOrientations: .portrait))
                    case "landscape":
                        scene.requestGeometryUpdate(.iOS(interfaceOrientations: .landscapeRight))
                    default:
                        break
                    }
                }
            } else {
                switch mode {
                case "portrait":
                    UIDevice.current.setValue(UIInterfaceOrientation.portrait.rawValue, forKey: "orientation")
                case "landscape":
                    UIDevice.current.setValue(UIInterfaceOrientation.landscapeRight.rawValue, forKey: "orientation")
                default:
                    break
                }
            }
            UIViewController.attemptRotationToDeviceOrientation()
            call.resolve(["mode": mode])
        }
    }
}
`;
