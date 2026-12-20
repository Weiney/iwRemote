// Native iOS CAPBridgeViewController subclass injected into AppDelegate.swift.

export const IWR_BRIDGE_VC_SWIFT = `import UIKit
import Capacitor
import WebKit
import AVFoundation
import GameController
import ObjectiveC.runtime

final class IwrWeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var delegate: WKScriptMessageHandler?

    init(_ delegate: WKScriptMessageHandler) {
        self.delegate = delegate
        super.init()
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        delegate?.userContentController(userContentController, didReceive: message)
    }
}

class IwrBridgeViewController: CAPBridgeViewController, UIGestureRecognizerDelegate, UIScrollViewDelegate, WKScriptMessageHandler {
    private static var pasteInterceptInstalled = false
    private static var programmaticFocusUnlockInstalled = false
    private static var remoteImagePasteSinkActive = false
    private var indirectScrollRecognizer: UIPanGestureRecognizer?
    private var keyboardObserversRegistered = false
    private var audioObserversRegistered = false
    private var peripheralObserversRegistered = false
    private var lastEmittedInset: Int = -1
    private var lastEmittedVisible: Bool?
    private var lastEmittedHasKb: Bool?
    private var lastEmittedHasPtr: Bool?

    override open var supportedInterfaceOrientations: UIInterfaceOrientationMask {
        return UIDevice.current.userInterfaceIdiom == .pad ? .all : IwrOrientationManager.shared.mask
    }

    override open var shouldAutorotate: Bool {
        return true
    }

    override open var prefersStatusBarHidden: Bool {
        return IwrOrientationManager.shared.statusBarHidden
    }

    override open var preferredStatusBarUpdateAnimation: UIStatusBarAnimation {
        return .fade
    }

    override open var prefersHomeIndicatorAutoHidden: Bool {
        return IwrOrientationManager.shared.statusBarHidden
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
        Self.remoteImagePasteSinkActive = false
        let resetIdleTimer = {
            IwrOrientationManager.shared.keepAwake = false
            UIApplication.shared.isIdleTimerDisabled = false
        }
        if Thread.isMainThread {
            resetIdleTimer()
        } else {
            DispatchQueue.main.async(execute: resetIdleTimer)
        }
    }

    override open func viewDidLoad() {
        super.viewDidLoad()
        configureAudioSessionForRemotePlayback()
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleAppWillTerminate(_:)),
            name: UIApplication.willTerminateNotification,
            object: nil
        )
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleAppDidBecomeActive(_:)),
            name: UIApplication.didBecomeActiveNotification,
            object: nil
        )
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleAppDidEnterBackground(_:)),
            name: UIApplication.didEnterBackgroundNotification,
            object: nil
        )
    }

    override open func webViewConfiguration(for instanceConfiguration: InstanceConfiguration) -> WKWebViewConfiguration {
        let config = super.webViewConfiguration(for: instanceConfiguration)
        config.allowsInlineMediaPlayback = true
        config.mediaTypesRequiringUserActionForPlayback = []
        config.userContentController.removeScriptMessageHandler(forName: "iwrPasteSink")
        config.userContentController.add(IwrWeakScriptMessageHandler(self), name: "iwrPasteSink")
        return config
    }

    public func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "iwrPasteSink" else { return }
        if let body = message.body as? [String: Any], let active = body["active"] as? Bool {
            Self.remoteImagePasteSinkActive = active
        } else if let active = message.body as? Bool {
            Self.remoteImagePasteSinkActive = active
        }
    }

    private func configureAudioSessionForRemotePlayback(completion: (() -> Void)? = nil) {
        IwrAudioSessionCoordinator.configureForRemotePlayback(completion: completion)
    }

    private func dispatchAudioSessionActiveEvent() {
        webView?.evaluateJavaScript("window.dispatchEvent(new CustomEvent(\\"iwr:audio-session-active\\"));", completionHandler: nil)
    }

    @objc private func handleAppDidEnterBackground(_ notification: Notification) {
        UIApplication.shared.isIdleTimerDisabled = false
    }

    @objc private func handleAppDidBecomeActive(_ notification: Notification) {
        DispatchQueue.main.async { [weak self] in
            IwrOrientationManager.shared.applyIdleTimer(appActive: true)
            self?.emitPeripheralState(force: false)
        }
        configureAudioSessionForRemotePlayback { [weak self] in
            guard let self = self else { return }
            self.webView?.evaluateJavaScript("window.dispatchEvent(new Event(\\"iwr:app-did-become-active\\"));", completionHandler: nil)
            self.dispatchAudioSessionActiveEvent()
        }
    }

    @objc private func handleAudioInterruption(_ notification: Notification) {
        guard let userInfo = notification.userInfo,
              let typeValue = (userInfo[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue,
              let type = AVAudioSession.InterruptionType(rawValue: typeValue),
              type == .ended else {
            return
        }
        let optionsValue = (userInfo[AVAudioSessionInterruptionOptionKey] as? NSNumber)?.uintValue ?? 0
        let options = AVAudioSession.InterruptionOptions(rawValue: optionsValue)
        guard options.contains(.shouldResume) || IwrAudioSessionCoordinator.isRemotePlaybackActive else {
            return
        }
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            self.configureAudioSessionForRemotePlayback { [weak self] in
                self?.dispatchAudioSessionActiveEvent()
            }
        }
    }

    @objc private func handleAudioRouteChange(_ notification: Notification) {
        guard let userInfo = notification.userInfo,
              let reasonValue = (userInfo[AVAudioSessionRouteChangeReasonKey] as? NSNumber)?.uintValue,
              let reason = AVAudioSession.RouteChangeReason(rawValue: reasonValue) else {
            return
        }
        switch reason {
        case .newDeviceAvailable, .oldDeviceUnavailable, .categoryChange:
            DispatchQueue.main.async { [weak self] in
                guard let self = self else { return }
                self.configureAudioSessionForRemotePlayback { [weak self] in
                    self?.dispatchAudioSessionActiveEvent()
                }
            }
        default:
            break
        }
    }

    @objc private func handleAppWillTerminate(_ notification: Notification) {
        IwrOrientationManager.shared.keepAwake = false
        UIApplication.shared.isIdleTimerDisabled = false
        webView?.evaluateJavaScript("window.dispatchEvent(new Event(\\"iwr:app-will-terminate\\"));", completionHandler: nil)
    }

    override open func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if let wv = self.webView, wv.scrollView.contentOffset != .zero {
            wv.scrollView.setContentOffset(.zero, animated: false)
        }
    }

    override open func capacitorDidLoad() {
        super.capacitorDidLoad()
        bridge?.registerPluginInstance(IwrOrientationPlugin())
        bridge?.registerPluginInstance(IwrHapticsPlugin())
        bridge?.registerPluginInstance(IwrAudioPlugin())
        bridge?.registerPluginInstance(IwrClipboardPlugin())
        bridge?.registerPluginInstance(IwrLanPlugin())
        bridge?.registerPluginInstance(IwrQrPlugin())
        bridge?.registerPluginInstance(IwrSecureStorePlugin())

        let bg = UIColor(red: 8.0 / 255.0, green: 11.0 / 255.0, blue: 18.0 / 255.0, alpha: 1.0)
        self.view.backgroundColor = bg

        if let wv = self.webView {
            wv.isOpaque = true
            wv.backgroundColor = bg
            wv.scrollView.backgroundColor = bg
            wv.scrollView.delegate = self
            wv.scrollView.contentInsetAdjustmentBehavior = .never
            wv.scrollView.bounces = false
            wv.scrollView.alwaysBounceVertical = false
            wv.scrollView.alwaysBounceHorizontal = false
            wv.scrollView.pinchGestureRecognizer?.isEnabled = false
            if indirectScrollRecognizer == nil {
                let pan = UIPanGestureRecognizer(target: self, action: #selector(handleIndirectScroll(_:)))
                if #available(iOS 13.4, *) {
                    pan.allowedScrollTypesMask = [.continuous, .discrete]
                }
                pan.cancelsTouchesInView = false
                pan.delaysTouchesBegan = false
                pan.delaysTouchesEnded = false
                pan.delegate = self
                wv.addGestureRecognizer(pan)
                indirectScrollRecognizer = pan
            }
            Self.installPasteInterceptIfNeeded(webView: wv)
            Self.installProgrammaticFocusUnlockIfNeeded(webView: wv)
        }

        if !keyboardObserversRegistered {
            keyboardObserversRegistered = true
            let nc = NotificationCenter.default
            let specs: [(Notification.Name, Selector)] = [
                (UIResponder.keyboardWillShowNotification, #selector(handleKeyboardFrameNotification(_:))),
                (UIResponder.keyboardDidShowNotification, #selector(handleKeyboardFrameNotification(_:))),
                (UIResponder.keyboardWillChangeFrameNotification, #selector(handleKeyboardFrameNotification(_:))),
                (UIResponder.keyboardDidChangeFrameNotification, #selector(handleKeyboardFrameNotification(_:))),
                (UIResponder.keyboardWillHideNotification, #selector(handleKeyboardHideNotification(_:))),
                (UIResponder.keyboardDidHideNotification, #selector(handleKeyboardHideNotification(_:))),
            ]
            for (name, sel) in specs {
                nc.addObserver(self, selector: sel, name: name, object: nil)
            }
        }

        if !audioObserversRegistered {
            audioObserversRegistered = true
            let nc = NotificationCenter.default
            nc.addObserver(
                self,
                selector: #selector(handleAudioInterruption(_:)),
                name: AVAudioSession.interruptionNotification,
                object: nil
            )
            nc.addObserver(
                self,
                selector: #selector(handleAudioRouteChange(_:)),
                name: AVAudioSession.routeChangeNotification,
                object: nil
            )
        }

        if #available(iOS 14.0, *), !peripheralObserversRegistered {
            peripheralObserversRegistered = true
            let nc = NotificationCenter.default
            let names: [Notification.Name] = [
                .GCKeyboardDidConnect,
                .GCKeyboardDidDisconnect,
                .GCMouseDidConnect,
                .GCMouseDidDisconnect,
            ]
            for name in names {
                nc.addObserver(self, selector: #selector(handlePeripheralNotification(_:)), name: name, object: nil)
            }
        }
        emitPeripheralState(force: true)
    }

    @objc private func handlePeripheralNotification(_ notification: Notification) {
        DispatchQueue.main.async { [weak self] in
            self?.emitPeripheralState(force: false)
        }
    }

    private func emitPeripheralState(force: Bool) {
        guard let wv = self.webView else { return }
        let state = IwrOrientationManager.shared.currentPeripheralState()
        if !force, lastEmittedHasKb == state.keyboard, lastEmittedHasPtr == state.pointer {
            return
        }
        lastEmittedHasKb = state.keyboard
        lastEmittedHasPtr = state.pointer
        let kbLit = state.keyboard ? "true" : "false"
        let ptrLit = state.pointer ? "true" : "false"
        let anyLit = (state.keyboard || state.pointer) ? "true" : "false"
        let js = "window.__IWR_PERIPHERAL_STATE__={hasExternalKeyboard:\\(kbLit),hasExternalPointer:\\(ptrLit),hasExternalPeripheral:\\(anyLit)};window.dispatchEvent(new CustomEvent('iwr:peripheral-change',{detail:window.__IWR_PERIPHERAL_STATE__}));"
        wv.evaluateJavaScript(js, completionHandler: nil)
    }

    @objc private func handleKeyboardFrameNotification(_ notification: Notification) {
        guard let wv = self.webView,
              let endFrame = (notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue)?.cgRectValue else {
            return
        }
        let duration = (notification.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? NSNumber)?.doubleValue ?? 0.0
        let screenSpace = wv.window?.screen.coordinateSpace ?? UIScreen.main.coordinateSpace
        let kbInWebView = wv.convert(endFrame, from: screenSpace)
        let intersection = wv.bounds.intersection(kbInWebView)
        let touchesBottom = !intersection.isNull && !intersection.isEmpty && kbInWebView.maxY >= (wv.bounds.maxY - 8.0)
        let insetBottom = touchesBottom ? max(0.0, Double(wv.bounds.maxY - intersection.minY)) : 0.0
        emitKeyboardFrame(insetBottom: insetBottom, visible: touchesBottom, durationSec: duration)
    }

    @objc private func handleKeyboardHideNotification(_ notification: Notification) {
        let duration = (notification.userInfo?[UIResponder.keyboardAnimationDurationUserInfoKey] as? NSNumber)?.doubleValue ?? 0.0
        emitKeyboardFrame(insetBottom: 0.0, visible: false, durationSec: duration)
    }

    private func emitKeyboardFrame(insetBottom: Double, visible: Bool, durationSec: Double) {
        guard let wv = self.webView else { return }
        if wv.scrollView.contentOffset != .zero {
            wv.scrollView.setContentOffset(.zero, animated: false)
        }
        let safeInset = insetBottom.isFinite ? max(0.0, insetBottom) : 0.0
        let insetRounded = max(0, Int(floor(safeInset)))
        let isVisible = visible && insetRounded > 0
        if lastEmittedInset == insetRounded && lastEmittedVisible == isVisible {
            return
        }
        lastEmittedInset = insetRounded
        lastEmittedVisible = isVisible
        let safeDuration = durationSec.isFinite ? max(0.0, durationSec) : 0.0
        let durationMs = max(0, Int((safeDuration * 1000.0).rounded()))
        let visibleLit = isVisible ? "true" : "false"
        let js = "window.__IWR_IOS_KB_STATE__={insetBottom:\\(insetRounded),visible:\\(visibleLit),durationMs:\\(durationMs)};document.documentElement.style.setProperty('--iwr-kb-inset','\\(insetRounded)px');window.dispatchEvent(new CustomEvent('iwr:keyboard-frame',{detail:window.__IWR_IOS_KB_STATE__}));"
        wv.evaluateJavaScript(js, completionHandler: nil)
    }

    public func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if scrollView.contentOffset != .zero {
            scrollView.setContentOffset(.zero, animated: false)
        }
    }

    public func viewForZooming(in scrollView: UIScrollView) -> UIView? {
        return nil
    }

    public func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        if gestureRecognizer === indirectScrollRecognizer {
            // Reject direct finger/pencil touches on the glass screen; ONLY indirect trackpad two-finger scroll & mouse wheel events pass.
            return false
        }
        return true
    }

    public func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        return true
    }

    private static func installPasteInterceptIfNeeded(webView: WKWebView) {
        guard !pasteInterceptInstalled else { return }
        let contentClass: AnyClass? =
            webView.scrollView.subviews
                .first(where: { String(describing: type(of: $0)).hasPrefix("WKContentView") })
                .map { type(of: $0) }
            ?? NSClassFromString("WKContentView")
        guard let targetClass = contentClass else { return }
        pasteInterceptInstalled = true

        let canPerformSel = #selector(UIResponder.canPerformAction(_:withSender:))
        if let canPerformMethod = class_getInstanceMethod(targetClass, canPerformSel) {
            typealias CanPerformFn = @convention(c) (AnyObject, Selector, Selector, AnyObject?) -> Bool
            let origImp = method_getImplementation(canPerformMethod)
            let origFn = unsafeBitCast(origImp, to: CanPerformFn.self)
            let block: @convention(block) (AnyObject, Selector, AnyObject?) -> Bool = { receiver, action, sender in
                if origFn(receiver, canPerformSel, action, sender) {
                    return true
                }
                if Self.remoteImagePasteSinkActive,
                   action == #selector(UIResponderStandardEditActions.paste(_:)),
                   UIPasteboard.general.hasImages {
                    return true
                }
                return false
            }
            let newImp = imp_implementationWithBlock(block)
            if !class_addMethod(targetClass, canPerformSel, newImp, method_getTypeEncoding(canPerformMethod)) {
                method_setImplementation(canPerformMethod, newImp)
            }
        }

        let pasteSel = #selector(UIResponderStandardEditActions.paste(_:))
        if let pasteMethod = class_getInstanceMethod(targetClass, pasteSel) {
            typealias PasteFn = @convention(c) (AnyObject, Selector, AnyObject?) -> Void
            let origImp = method_getImplementation(pasteMethod)
            let origFn = unsafeBitCast(origImp, to: PasteFn.self)
            let block: @convention(block) (AnyObject, AnyObject?) -> Void = { receiver, sender in
                if Self.remoteImagePasteSinkActive, UIPasteboard.general.hasImages {
                    var current = receiver as? UIView
                    var enclosingWebView: WKWebView?
                    while let view = current {
                        if let wv = view as? WKWebView {
                            enclosingWebView = wv
                            break
                        }
                        current = view.superview
                    }
                    if let wv = enclosingWebView {
                        wv.evaluateJavaScript("window.dispatchEvent(new CustomEvent(\\"iwr:native-paste\\"));", completionHandler: nil)
                        return
                    }
                }
                origFn(receiver, pasteSel, sender)
            }
            let newImp = imp_implementationWithBlock(block)
            if !class_addMethod(targetClass, pasteSel, newImp, method_getTypeEncoding(pasteMethod)) {
                method_setImplementation(pasteMethod, newImp)
            }
        }
    }

    private static func installProgrammaticFocusUnlockIfNeeded(webView: WKWebView) {
        guard !programmaticFocusUnlockInstalled else { return }
        let contentClass: AnyClass? =
            webView.scrollView.subviews
                .first(where: { String(describing: type(of: $0)).hasPrefix("WKContentView") })
                .map { type(of: $0) }
            ?? NSClassFromString("WKContentView")
        guard let targetClass = contentClass else { return }
        programmaticFocusUnlockInstalled = true

        let candidates = [
            "_elementDidFocus:userIsInteracting:blurPreviousNode:activityStateChanges:userObject:",
            "_elementDidFocus:userIsInteracting:blurPreviousNode:changingActivityState:userObject:",
        ]

        for name in candidates {
            let sel = NSSelectorFromString(name)
            guard let method = class_getInstanceMethod(targetClass, sel) else { continue }
            guard method_getNumberOfArguments(method) == 7 else { continue }
            guard let typeEnc = method_getTypeEncoding(method) else { continue }
            let enc = String(cString: typeEnc)
            guard enc.hasPrefix("v"), matchesFocusUnlockEncoding(enc) else { continue }

            typealias FocusFn = @convention(c) (AnyObject, Selector, UnsafeRawPointer?, Bool, Bool, Bool, AnyObject?) -> Void
            let origImp = method_getImplementation(method)
            let origFn = unsafeBitCast(origImp, to: FocusFn.self)
            let block: @convention(block) (AnyObject, UnsafeRawPointer?, Bool, Bool, Bool, AnyObject?) -> Void = {
                receiver, arg0, _userIsInteracting, blurPreviousNode, activityStateChanges, userObject in
                origFn(receiver, sel, arg0, true, blurPreviousNode, activityStateChanges, userObject)
            }
            let newImp = imp_implementationWithBlock(block)
            if !class_addMethod(targetClass, sel, newImp, typeEnc) {
                method_setImplementation(method, newImp)
            }
            return
        }
    }

    private static func matchesFocusUnlockEncoding(_ enc: String) -> Bool {
        var tokens: [String] = []
        var i = enc.startIndex
        while i < enc.endIndex {
            let ch = enc[i]
            if ch.isNumber {
                i = enc.index(after: i)
                continue
            }
            if ch == "r" || ch == "n" || ch == "N" || ch == "o" || ch == "O" || ch == "R" || ch == "V" {
                i = enc.index(after: i)
                continue
            }
            if ch == "^" {
                tokens.append("^")
                while i < enc.endIndex && enc[i] == "^" {
                    i = enc.index(after: i)
                }
                if i < enc.endIndex {
                    let next = enc[i]
                    if next == "{" || next == "(" || next == "[" {
                        let open = next
                        let close: Character = open == "{" ? "}" : (open == "(" ? ")" : "]")
                        var depth = 0
                        while i < enc.endIndex {
                            if enc[i] == open {
                                depth += 1
                            } else if enc[i] == close {
                                depth -= 1
                                if depth == 0 {
                                    i = enc.index(after: i)
                                    break
                                }
                            }
                            i = enc.index(after: i)
                        }
                    } else {
                        i = enc.index(after: i)
                    }
                }
                continue
            }
            if ch == "@" {
                tokens.append("@")
                i = enc.index(after: i)
                if i < enc.endIndex && enc[i] == "\\"" {
                    i = enc.index(after: i)
                    while i < enc.endIndex && enc[i] != "\\"" {
                        i = enc.index(after: i)
                    }
                    if i < enc.endIndex {
                        i = enc.index(after: i)
                    }
                }
                continue
            }
            tokens.append(String(ch))
            i = enc.index(after: i)
        }
        guard tokens.count == 8,
              tokens[0] == "v",
              tokens[1] == "@",
              tokens[2] == ":",
              tokens[3] == "^",
              tokens[7] == "@" else {
            return false
        }
        let isBool: (String) -> Bool = { $0 == "B" || $0 == "c" }
        return isBool(tokens[4]) && isBool(tokens[5]) && isBool(tokens[6])
    }

    @objc private func handleIndirectScroll(_ gr: UIPanGestureRecognizer) {
        guard let wv = self.webView else { return }
        switch gr.state {
        case .began:
            gr.setTranslation(.zero, in: wv)
        case .changed:
            let delta = gr.translation(in: wv)
            gr.setTranslation(.zero, in: wv)
            let dx = -Double(delta.x)
            let dy = -Double(delta.y)
            guard dx.isFinite, dy.isFinite, dx != 0 || dy != 0 else { return }
            let loc = gr.location(in: wv)
            let cx = Double(loc.x)
            let cy = Double(loc.y)
            guard cx.isFinite, cy.isFinite else { return }
            let js = "window.dispatchEvent(new CustomEvent(\\"iwr:indirect-scroll\\",{detail:{deltaX:\\(dx),deltaY:\\(dy),clientX:\\(cx),clientY:\\(cy)}}));"
            wv.evaluateJavaScript(js, completionHandler: nil)
        default:
            break
        }
    }
}
`;
