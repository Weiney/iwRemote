import { KeyboardResize } from "@capacitor/keyboard";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import capacitorConfig from "../capacitor.config";
import mobilePkg from "../package.json";
import {
  IWR_AUDIO_PLUGIN_SWIFT,
  IWR_BRIDGE_VC_SWIFT,
  IWR_CLIPBOARD_PLUGIN_SWIFT,
  IWR_ORIENTATION_PLUGIN_SWIFT,
  injectIosLanPlugin,
  injectIosNativePlugins,
  patchAppDelegateSwift,
  patchInfoPlist,
} from "../scripts/patch-ios-plist.mjs";

const GENERATED = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>iwRemote</string>
	<key>UISupportedInterfaceOrientations</key>
	<array>
		<string>UIInterfaceOrientationPortrait</string>
	</array>
</dict>
</plist>
`;

const GENERATED_SWIFT = `import UIKit
import Capacitor

@UIApplicationMain
class AppDelegate: UIResponder, UIApplicationDelegate {

    var window: UIWindow?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        return true
    }

    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        return ApplicationDelegateProxy.shared.application(app, open: url, options: options)
    }
}
`;

describe("patchInfoPlist", () => {
  it("adds direct P2P local-network usage text (without central server mentions), full-screen flag, ATS exceptions, and CFBundleURLTypes (iwr only)", () => {
    const out = patchInfoPlist(GENERATED);
    const descMatch = /<key>NSLocalNetworkUsageDescription<\/key>\s*<string>([^<]+)<\/string>/.exec(out);
    expect(descMatch).not.toBeNull();
    expect(descMatch![1]).not.toMatch(/服务器|\bserver\b/i);
    expect(descMatch![1]).toMatch(/直连|peer-to-peer|direct/i);
    expect(out).toMatch(/<key>UIRequiresFullScreen<\/key>\s*<true\/>/);
    expect(out).toMatch(/<key>UIViewControllerBasedStatusBarAppearance<\/key>\s*<true\/>/);
    expect(out).toMatch(/<key>NSAppTransportSecurity<\/key>\s*<dict>[\s\S]*<key>NSAllowsLocalNetworking<\/key>\s*<true\/>/);
    expect(out).toContain("<key>NSBonjourServices</key>");
    expect(out).toContain("<string>_iwremote._tcp</string>");
    expect(out).toContain("<key>CFBundleURLTypes</key>");
    expect(out).toContain("<string>iwr</string>");
    expect(out).not.toContain("<string>snug</string>");
    expect(out).toMatch(/<key>NSCameraUsageDescription<\/key>\s*<string>[^<]+<\/string>/);
    expect(out).toContain("连接二维码");
    expect(out).toMatch(/<key>NSFaceIDUsageDescription<\/key>\s*<string>[^<]+<\/string>/);
    expect(out).toContain("使用面容 ID、触控 ID 或设备锁屏密码验证本机身份");
    expect(out).toMatch(/<key>UIApplicationSupportsIndirectInputEvents<\/key>\s*<true\/>/);
    expect(out).toContain("<key>CFBundleDisplayName</key>");
    expect(out.trimEnd().endsWith("</dict>\n</plist>")).toBe(true);
    expect(out.indexOf("UIRequiresFullScreen")).toBeLessThan(out.lastIndexOf("</dict>"));
    expect(out).toMatch(
      /<key>UISupportedInterfaceOrientations<\/key>\s*<array>\s*<string>UIInterfaceOrientationPortrait<\/string>\s*<string>UIInterfaceOrientationLandscapeLeft<\/string>\s*<string>UIInterfaceOrientationLandscapeRight<\/string>\s*<\/array>/,
    );
    expect(out).toMatch(
      /<key>UISupportedInterfaceOrientations~ipad<\/key>\s*<array>\s*<string>UIInterfaceOrientationPortrait<\/string>\s*<string>UIInterfaceOrientationPortraitUpsideDown<\/string>\s*<string>UIInterfaceOrientationLandscapeLeft<\/string>\s*<string>UIInterfaceOrientationLandscapeRight<\/string>\s*<\/array>/,
    );
  });

  it("configures iPhone orientations with Portrait first + LandscapeLeft/Right (excluding UpsideDown) while preserving all 4 orientations for iPad", () => {
    const portraitOnly = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>iwRemote</string>
	<key>UISupportedInterfaceOrientations</key>
	<array>
		<string>UIInterfaceOrientationPortrait</string>
	</array>
	<key>UISupportedInterfaceOrientations~ipad</key>
	<array>
		<string>UIInterfaceOrientationPortrait</string>
	</array>
</dict>
</plist>
`;
    const out = patchInfoPlist(portraitOnly);
    const iphoneMatch = /<key>UISupportedInterfaceOrientations<\/key>\s*<array>([\s\S]*?)<\/array>/.exec(out);
    expect(iphoneMatch).not.toBeNull();
    const iphoneItems = [...iphoneMatch![1]!.matchAll(/<string>([^<]+)<\/string>/g)].map((m) => m[1]);
    expect(iphoneItems).toEqual([
      "UIInterfaceOrientationPortrait",
      "UIInterfaceOrientationLandscapeLeft",
      "UIInterfaceOrientationLandscapeRight",
    ]);

    const ipadMatch = /<key>UISupportedInterfaceOrientations~ipad<\/key>\s*<array>([\s\S]*?)<\/array>/.exec(out);
    expect(ipadMatch).not.toBeNull();
    expect(ipadMatch![1]).toContain("<string>UIInterfaceOrientationPortrait</string>");
    expect(ipadMatch![1]).toContain("<string>UIInterfaceOrientationPortraitUpsideDown</string>");
    expect(ipadMatch![1]).toContain("<string>UIInterfaceOrientationLandscapeLeft</string>");
    expect(ipadMatch![1]).toContain("<string>UIInterfaceOrientationLandscapeRight</string>");
    expect(out.match(/<key>UISupportedInterfaceOrientations<\/key>/g)).toHaveLength(1);
    expect(out.match(/<key>UISupportedInterfaceOrientations~ipad<\/key>/g)).toHaveLength(1);
    expect(patchInfoPlist(out)).toBe(out);
  });

  it("is idempotent", () => {
    const once = patchInfoPlist(GENERATED);
    expect(patchInfoPlist(once)).toBe(once);
  });

  it("does not duplicate keys that already exist, strips stale snug schemes, and ensures only iwr in CFBundleURLTypes", () => {
    const pre = GENERATED.replace(
      "</dict>\n</plist>",
      "\t<key>UIRequiresFullScreen</key>\n\t<false/>\n\t<key>CFBundleURLTypes</key>\n\t<array>\n\t\t<dict>\n\t\t\t<key>CFBundleURLSchemes</key>\n\t\t\t<array>\n\t\t\t\t<string>other</string>\n\t\t\t\t<string>snug</string>\n\t\t\t</array>\n\t\t</dict>\n\t</array>\n</dict>\n</plist>",
    );
    const out = patchInfoPlist(pre);
    expect(out.match(/UIRequiresFullScreen/g)).toHaveLength(1);
    expect(out).toContain("NSLocalNetworkUsageDescription");
    expect(out).toContain("<key>CFBundleURLTypes</key>");
    expect(out).toContain("<string>iwr</string>");
    expect(out).not.toContain("<string>snug</string>");
    expect(patchInfoPlist(out)).toBe(out);
  });

  it("throws on input that is not a plist dict", () => {
    expect(() => patchInfoPlist("not a plist")).toThrow();
  });
});

describe("patchAppDelegateSwift", () => {
  it("injects imports, deep-link forwarding, orientation rules, and native plugin classes directly into AppDelegate.swift idempotently", () => {
    const out = patchAppDelegateSwift(GENERATED_SWIFT);
    for (const mod of [
      "UIKit",
      "Capacitor",
      "WebKit",
      "AVFoundation",
      "GameController",
      "PhotosUI",
      "CoreImage",
      "Darwin",
      "Security",
      "LocalAuthentication",
      "ObjectiveC",
    ]) {
      expect(out.match(new RegExp(`^\\s*import\\s+${mod}\\b`, "gm"))).toHaveLength(1);
    }
    expect(out).toContain("JSONSerialization.data(withJSONObject: [url.absoluteString]");
    expect(out).toContain("CAPBridgeViewController");
    expect(out).toContain("window.__IWR_INITIAL_URL__");
    expect(out).toContain("CustomEvent(\\\"iwr:deep-link\\\"");
    expect(out).not.toContain("\\(url.absoluteString)");
    expect(out).toContain("ApplicationDelegateProxy.shared.application(app, open: url, options: options)");
    expect(out).toContain("/* iwr-deep-link */");
    expect(out).toContain("if webView.isLoading");
    expect(out).toContain("ucc.removeAllUserScripts()");
    expect(out).toContain("supportedInterfaceOrientationsFor");
    expect(out).toContain("UIDevice.current.userInterfaceIdiom == .pad ? .all : IwrOrientationManager.shared.mask");
    expect(out).toContain("final class IwrOrientationManager");
    expect(out).toContain("var mask: UIInterfaceOrientationMask = .portrait");
    expect(out).toContain("var statusBarHidden: Bool = false");
    expect(out).toContain("var keepAwake: Bool = false");
    expect(out).toContain("func applyIdleTimer(appActive: Bool = UIApplication.shared.applicationState != .background)");
    expect(out).toContain("UIApplication.shared.isIdleTimerDisabled = keepAwake && appActive");

    // Embedded native view controller & plugins (no @objc(IwrBridgeViewController) override)
    expect(out).toContain("class IwrBridgeViewController: CAPBridgeViewController, UIGestureRecognizerDelegate, UIScrollViewDelegate");
    expect(out).not.toContain("@objc(IwrBridgeViewController)");
    expect(out).toContain("pan.allowedScrollTypesMask = [.continuous, .discrete]");
    expect(out).toContain("CustomEvent(\\\"iwr:indirect-scroll\\\"");
    expect(out).toContain("pasteInterceptInstalled");
    expect(out).toContain("installPasteInterceptIfNeeded(webView: wv)");
    expect(out).toContain("programmaticFocusUnlockInstalled");
    expect(out).toContain("installProgrammaticFocusUnlockIfNeeded(webView: wv)");
    expect(out).toContain("_elementDidFocus:userIsInteracting:blurPreviousNode:activityStateChanges:userObject:");
    expect(out).toContain("_elementDidFocus:userIsInteracting:blurPreviousNode:changingActivityState:userObject:");
    expect(out).toContain("method_getNumberOfArguments(method) == 7");
    expect(out).toContain("method_getTypeEncoding(method)");
    expect(out).toContain("matchesFocusUnlockEncoding");
    expect(out).toContain("@convention(block) (AnyObject, UnsafeRawPointer?, Bool, Bool, Bool, AnyObject?) -> Void");
    expect(out).toContain("@convention(c) (AnyObject, Selector, UnsafeRawPointer?, Bool, Bool, Bool, AnyObject?) -> Void");
    expect(out).toContain('NSClassFromString("WKContentView")');
    expect(out).toContain("UIResponder.canPerformAction(_:withSender:)");
    expect(out).toContain("UIResponderStandardEditActions.paste(_:)");
    expect(out).toContain("class_addMethod(targetClass, canPerformSel");
    expect(out).toContain("class_addMethod(targetClass, pasteSel");
    expect(out).toContain("@convention(c) (AnyObject, Selector, Selector, AnyObject?) -> Bool");
    expect(out).toContain("@convention(c) (AnyObject, Selector, AnyObject?) -> Void");
    expect(out).toContain("CustomEvent(\\\"iwr:native-paste\\\"");
    expect(out).toContain("final class IwrWeakScriptMessageHandler: NSObject, WKScriptMessageHandler");
    expect(out).toContain('config.userContentController.add(IwrWeakScriptMessageHandler(self), name: "iwrPasteSink")');
    expect(out).toContain("remoteImagePasteSinkActive");
    expect(out).toContain("if Self.remoteImagePasteSinkActive,");
    expect(out).toContain("if Self.remoteImagePasteSinkActive, UIPasteboard.general.hasImages");
    expect(out).toContain("registerPluginInstance(IwrOrientationPlugin())");
    expect(out).toContain("registerPluginInstance(IwrHapticsPlugin())");
    expect(out).toContain("registerPluginInstance(IwrAudioPlugin())");
    expect(out).toContain("registerPluginInstance(IwrClipboardPlugin())");
    expect(out).toContain("registerPluginInstance(IwrLanPlugin())");
    expect(out).toContain("registerPluginInstance(IwrQrPlugin())");
    expect(out).toContain("registerPluginInstance(IwrSecureStorePlugin())");
    expect(out).toContain("override open var supportedInterfaceOrientations: UIInterfaceOrientationMask");
    expect(out).toContain("override open var shouldAutorotate: Bool {\n        return true\n    }");
    expect(out).toContain("override open var prefersStatusBarHidden: Bool {\n        return IwrOrientationManager.shared.statusBarHidden\n    }");
    expect(out).toContain("override open var preferredStatusBarUpdateAnimation: UIStatusBarAnimation {\n        return .fade\n    }");
    expect(out).toContain("override open var prefersHomeIndicatorAutoHidden: Bool {\n        return IwrOrientationManager.shared.statusBarHidden\n    }");
    expect(out).toContain("wv.scrollView.delegate = self");
    expect(out).toContain("wv.scrollView.pinchGestureRecognizer?.isEnabled = false");
    expect(out).toContain("public func scrollViewDidScroll(_ scrollView: UIScrollView)");
    expect(out).toContain("public func viewForZooming(in scrollView: UIScrollView) -> UIView?");
    expect(out).toContain("wv.scrollView.contentInsetAdjustmentBehavior = .never");
    expect(out).toContain("wv.scrollView.setContentOffset(.zero, animated: false)");
    expect(out).toContain("override open func viewDidLayoutSubviews()");
    expect(out).toContain("UIResponder.keyboardWillShowNotification");
    expect(out).toContain("UIResponder.keyboardDidShowNotification");
    expect(out).toContain("UIResponder.keyboardWillChangeFrameNotification");
    expect(out).toContain("UIResponder.keyboardDidChangeFrameNotification");
    expect(out).toContain("UIResponder.keyboardWillHideNotification");
    expect(out).toContain("UIResponder.keyboardDidHideNotification");
    expect(out).toContain("UIApplication.willTerminateNotification");
    expect(out).toContain("handleAppWillTerminate");
    expect(out).toContain("iwr:app-will-terminate");
    expect(out).toContain("UIApplication.didBecomeActiveNotification");
    expect(out).toContain("handleAppDidBecomeActive");
    expect(out).toContain("handleAppDidEnterBackground");
    expect(out).toContain("IwrOrientationManager.shared.applyIdleTimer(appActive: true)");
    expect(out).toContain("IwrOrientationManager.shared.keepAwake = false");
    expect(out).toContain("UIApplication.shared.isIdleTimerDisabled = false");
    expect(out).toContain("configureAudioSessionForRemotePlayback()");
    expect(out).toContain("AVAudioSession.sharedInstance()");
    expect(out).toContain("session.setCategory(.playback, mode: .default, options: [.mixWithOthers])");
    expect(out).toContain("session.setActive(true, options: [])");
    expect(out).toContain("iwr:app-did-become-active");
    expect(out).toContain("AVAudioSession.interruptionNotification");
    expect(out).toContain("AVAudioSession.routeChangeNotification");
    expect(out).toContain("handleAudioInterruption");
    expect(out).toContain("handleAudioRouteChange");
    expect(out).toContain("(userInfo[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue");
    expect(out).toContain("AVAudioSession.InterruptionOptions(rawValue: optionsValue)");
    expect(out).toContain("options.contains(.shouldResume) || IwrAudioSessionCoordinator.isRemotePlaybackActive");
    expect(out).toContain("enum IwrAudioSessionCoordinator");
    expect(out).toContain('DispatchQueue(label: "com.iwremote.audio.session")');
    expect(out).toContain("IwrAudioSessionCoordinator.configureForRemotePlayback");
    expect(out).toContain("(userInfo[AVAudioSessionRouteChangeReasonKey] as? NSNumber)?.uintValue");
    expect(out).toContain(".newDeviceAvailable, .oldDeviceUnavailable, .categoryChange");
    expect(out).toContain("NotificationCenter.default.removeObserver(self)");
    expect(out).toContain("iwr:audio-session-active");
    expect(out).toContain("CustomEvent(\\\"iwr:audio-session-active\\\")");
    expect(out).toContain("override open func webViewConfiguration(for instanceConfiguration: InstanceConfiguration) -> WKWebViewConfiguration");
    expect(out).toContain("config.allowsInlineMediaPlayback = true");
    expect(out).toContain("config.mediaTypesRequiringUserActionForPlayback = []");
    expect(IWR_BRIDGE_VC_SWIFT).toContain("import AVFoundation");
    expect(IWR_BRIDGE_VC_SWIFT).toContain("import GameController");
    expect(IWR_ORIENTATION_PLUGIN_SWIFT).toContain("import GameController");
    expect(IWR_BRIDGE_VC_SWIFT).not.toContain("setActive(false)");
    expect(out).toContain("touchesBottom");
    expect(out).toContain("Int(floor(safeInset))");
    expect(out).toContain("--iwr-kb-inset");
    expect(out).toContain("iwr:keyboard-frame");
    expect(IWR_BRIDGE_VC_SWIFT).toContain("class IwrBridgeViewController");
    expect(IWR_CLIPBOARD_PLUGIN_SWIFT).toContain("class IwrClipboardPlugin");

    expect(out).toContain("@objc(IwrOrientationPlugin)");
    expect(out).toContain("@objc(IwrClipboardPlugin)");
    expect(out).toContain("public class IwrClipboardPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrClipboard"');
    expect(out).toContain('CAPPluginMethod(name: "readContent", returnType: CAPPluginReturnPromise)');
    expect(out).toContain('CAPPluginMethod(name: "peekMeta", returnType: CAPPluginReturnPromise)');
    expect(out).toContain('CAPPluginMethod(name: "writeImage", returnType: CAPPluginReturnPromise)');
    expect(out).toContain("@objc func readContent(_ call: CAPPluginCall)");
    expect(out).toContain("@objc func peekMeta(_ call: CAPPluginCall)");
    expect(out).toContain("@objc func writeImage(_ call: CAPPluginCall)");
    expect(out).toContain("pb.image = img");
    expect(out).toContain('"changeCount": pb.changeCount');
    expect(out).toContain('"hasImages": pb.hasImages');
    expect(out).toContain('"hasStrings": pb.hasStrings');
    expect(out).toContain('"hasUrls": pb.hasURLs');
    expect(out).toContain("UIPasteboard.general");
    expect(out).toContain("UIGraphicsImageRenderer");
    expect(out).toContain("@objc(IwrHapticsPlugin)");
    expect(out).toContain("public class IwrHapticsPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrHaptics"');
    expect(out).toContain("UISelectionFeedbackGenerator()");
    expect(out).toContain("UIImpactFeedbackGenerator(style: .light)");
    expect(out).toContain("UIImpactFeedbackGenerator(style: .rigid)");
    expect(out).toContain('case "rigid":');
    expect(out).toContain("CACurrentMediaTime()");
    expect(out).toContain("lastSelectionAt >= 0.042");
    expect(out).toContain("impactOccurred(intensity: 0.65)");
    expect(out).toContain("impactOccurred(intensity: 0.95)");
    expect(IWR_AUDIO_PLUGIN_SWIFT).toContain("@objc(IwrAudioPlugin)");
    expect(IWR_AUDIO_PLUGIN_SWIFT).toContain(
      'CAPPluginMethod(name: "enqueue", returnType: CAPPluginReturnNone)',
    );
    expect(IWR_AUDIO_PLUGIN_SWIFT).not.toContain('call.resolve(["ok": true])');
    expect(out).toContain("@objc(IwrAudioPlugin)");
    expect(out).toContain("public class IwrAudioPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrAudio"');
    expect(out).toContain("AVAudioEngine");
    expect(out).toContain("AVAudioPlayerNode");
    expect(out).toContain(".AVAudioEngineConfigurationChange");
    expect(out).toContain("AVAudioSession.interruptionNotification");
    expect(out).toContain("if let player = self.playerNode, player.engine != nil, player.isPlaying");
    expect(out).toContain("if let player = playerNode, player.isPlaying");
    expect(out).toContain("if let eng = engine, eng.isRunning");
    expect(out).toContain("public class IwrOrientationPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrOrientation"');
    expect(out).toContain("CAPPluginMethod(name: \"setFullscreen\", returnType: CAPPluginReturnPromise)");
    expect(out).toContain("CAPPluginMethod(name: \"setKeepAwake\", returnType: CAPPluginReturnPromise)");
    expect(out).toContain("CAPPluginMethod(name: \"getPeripheralState\", returnType: CAPPluginReturnPromise)");
    expect(out).toContain("@objc func setFullscreen(_ call: CAPPluginCall)");
    expect(out).toContain("@objc func setKeepAwake(_ call: CAPPluginCall)");
    expect(out).toContain("@objc func getPeripheralState(_ call: CAPPluginCall)");
    expect(out).toContain("GCKeyboard.coalesced");
    expect(out).toContain("GCMouse.current");
    expect(out).toContain("GCMouse.mice()");
    expect(out).toContain("GCKeyboardDidConnect");
    expect(out).toContain("GCMouseDidConnect");
    expect(out).toContain("window.__IWR_PERIPHERAL_STATE__");
    expect(out).toContain("iwr:peripheral-change");
    expect(out).toContain("IwrOrientationManager.shared.keepAwake = enabled");
    expect(out).toContain("IwrOrientationManager.shared.applyIdleTimer()");
    expect(out).toContain("IwrOrientationManager.shared.statusBarHidden = hidden");
    expect(out).toContain("setNeedsStatusBarAppearanceUpdate()");
    expect(out).toContain("setNeedsUpdateOfHomeIndicatorAutoHidden()");
    expect(out).toContain("requestGeometryUpdate(.iOS(interfaceOrientations: .portrait))");
    expect(out).toContain("requestGeometryUpdate(.iOS(interfaceOrientations: .landscapeRight))");
    expect(out).toContain("IwrOrientationManager.shared.mask = .allButUpsideDown");
    expect(out).toContain("IwrOrientationManager.shared.mask = .landscape");

    expect(out).toContain("@objc(IwrLanPlugin)");
    expect(out).toContain("public class IwrLanPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('CAPPluginMethod(name: "sendWakeOnLan", returnType: CAPPluginReturnPromise)');
    expect(out).toContain("@objc func sendWakeOnLan(_ call: CAPPluginCall)");
    expect(out).toContain("private static let magicPacketBytes: Int = 102");
    expect(out).toContain("SO_BROADCAST");
    expect(out).toContain('peerRecord["mac"] = resolvedMac');
    expect(out).toContain("getifaddrs");
    expect(out).toContain("sendersByFp[fp]");
    expect(out).toContain("hostAddrs.filter { senders.contains($0) }");
    expect(out).toContain("hostAddrs.filter { !senders.contains($0) }");
    expect(out).toContain("privateSubnet(addr), subnets.contains(subnet) { continue }");
    expect(out).toContain("239.255.77.88");
    expect(out).toContain("iwr-discover");
    expect(out).toContain("iwr-beacon");
    expect(out).toContain("let rxCount = rxBuf.count");
    expect(out).toContain("Darwin.recvfrom(sock, &rxBuf, rxCount, 0, saPtr, &srcLen)");
    expect(out).not.toContain("Darwin.recvfrom(sock, &rxBuf, rxBuf.count");
    expect(out).toContain("NSNumber(value: port)");
    expect(out).toContain("NSNumber(value: Int64(Date().timeIntervalSince1970 * 1000))");

    expect(out).toContain("@objc(IwrQrPlugin)");
    expect(out).toContain("public class IwrQrPlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrQr"');
    expect(out).toContain("final class IwrQrScannerViewController");
    expect(out).toContain("@objc(IwrSecureStorePlugin)");
    expect(out).toContain("public class IwrSecureStorePlugin: CAPPlugin, CAPBridgedPlugin");
    expect(out).toContain('public let jsName = "IwrSecureStore"');
    expect(out).toContain("SecItemCopyMatching");
    expect(out).toContain("SecItemAdd");
    expect(out).toContain("SecItemDelete");
    expect(out).toContain("kSecClassGenericPassword");
    expect(out).toContain('private static let unlockService = "com.iwremote.os-unlock"');
    expect(out).toContain('private static let connService = "com.iwremote.conn-password"');
    expect(out).toContain("kSecAttrAccessibleWhenUnlockedThisDeviceOnly");
    expect(out).toContain("LAContext");
    expect(out).toContain(".deviceOwnerAuthentication");
    expect(out).toContain("waitForActiveApplicationState");
    expect(out).toContain("UIApplication.shared.applicationState == .active");
    expect(out).toContain("DispatchQueue.main.asyncAfter(deadline: .now() + 0.1)");
    expect(out).toContain("DispatchQueue.main.asyncAfter(deadline: .now() + 0.25)");
    expect(out).toContain(".notInteractive");
    expect(out).toContain("-1004");
    expect(out).toContain("case .userCancel, .systemCancel, .appCancel, .notInteractive:");
    expect(out).toContain("case .biometryLockout, .biometryNotAvailable, .biometryNotEnrolled:");
    expect(out).toContain("UIApplication.didEnterBackgroundNotification");
    expect(out).toContain("UIApplication.protectedDataWillBecomeUnavailableNotification");
    expect(out).toContain("graceLeases.removeAll()");
    expect(out).toContain("private static func wildcardLeaseKey(sessionScopeId: String?) -> String?");
    expect(out).toContain('return "\\(sid)|*"');
    expect(out).toContain("if hasExactLease || hasWildcardLease");
    for (const methodName of [
      "getMeta",
      "readAuthenticated",
      "updateAutoUnlock",
      "removeAuthenticated",
      "authenticate",
      "clearAuthSession",
      "getConnPassword",
      "hasConnPassword",
      "setConnPassword",
      "deleteConnPassword",
    ]) {
      expect(out).toContain(`CAPPluginMethod(name: "${methodName}"`);
      expect(out).toContain(`@objc func ${methodName}(_ call: CAPPluginCall)`);
    }
    expect(out).toContain("connection.videoOrientation = .portrait");
    expect(out).toContain("AVCaptureMetadataOutputObjectsDelegate");
    expect(out).toContain("PHPickerViewControllerDelegate");
    expect(out).toContain("UIAdaptivePresentationControllerDelegate");
    expect(out).toContain("CIDetectorTypeQRCode");
    expect(out).toContain("CIImage(image: image)");
    expect(out).toContain("popoverPresentationController");
    expect(out).toContain("presenter.presentedViewController == nil");
    expect(out).toContain('"error": "presenter_busy"');
    expect(out).toContain('CAPPluginMethod(name: "enqueue", returnType: CAPPluginReturnNone)');
    expect(out).toContain("self.engineStartFailed = true");

    // Ensure no `import Foundation` or duplicate `import` statements appear below `class AppDelegate`
    const bodyAfterAppDelegate = out.slice(out.indexOf("class AppDelegate"));
    expect(bodyAfterAppDelegate).not.toMatch(/^\s*import\s+/m);

    expect(patchAppDelegateSwift(out)).toBe(out);
  });

  it("upgrades an AppDelegate.swift that already had iwrForwardDeepLink( and supportedInterfaceOrientationsFor idempotently", () => {
    const legacyPatched = `import UIKit
import Capacitor
import WebKit

@UIApplicationMain
class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        iwrForwardDeepLink(url)
        return ApplicationDelegateProxy.shared.application(app, open: url, options: options)
    }

    private func iwrForwardDeepLink(_ url: URL) {}

    func application(_ application: UIApplication, supportedInterfaceOrientationsFor window: UIWindow?) -> UIInterfaceOrientationMask {
        return UIDevice.current.userInterfaceIdiom == .pad ? .all : .portrait
    }
}
`;
    const upgraded = patchAppDelegateSwift(legacyPatched);
    expect(upgraded.match(/iwrForwardDeepLink\(/g)).toHaveLength(2);
    expect(upgraded.match(/supportedInterfaceOrientationsFor/g)).toHaveLength(1);
    expect(upgraded).toContain("UIDevice.current.userInterfaceIdiom == .pad ? .all : IwrOrientationManager.shared.mask");
    for (const mod of [
      "UIKit",
      "Capacitor",
      "WebKit",
      "AVFoundation",
      "GameController",
      "PhotosUI",
      "CoreImage",
      "Darwin",
      "Security",
      "LocalAuthentication",
      "ObjectiveC",
    ]) {
      expect(upgraded.match(new RegExp(`^\\s*import\\s+${mod}\\b`, "gm"))).toHaveLength(1);
    }
    expect(upgraded).toContain("class IwrBridgeViewController: CAPBridgeViewController");
    expect(upgraded).not.toContain("@objc(IwrBridgeViewController)");
    expect(upgraded).toContain("@objc(IwrLanPlugin)");
    expect(upgraded).toContain("@objc(IwrQrPlugin)");
    expect(upgraded).toContain("final class IwrQrScannerViewController");
    expect(patchAppDelegateSwift(upgraded)).toBe(upgraded);
  });

  it("upgrades an AppDelegate.swift that had iwrForwardDeepLink( without supportedInterfaceOrientationsFor", () => {
    const legacyPatched = `import UIKit
import Capacitor
import WebKit

@UIApplicationMain
class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(_ app: UIApplication, open url: URL, options: [UIApplication.OpenURLOptionsKey: Any] = [:]) -> Bool {
        iwrForwardDeepLink(url)
        return ApplicationDelegateProxy.shared.application(app, open: url, options: options)
    }

    private func iwrForwardDeepLink(_ url: URL) {}
}
`;
    const upgraded = patchAppDelegateSwift(legacyPatched);
    expect(upgraded.match(/iwrForwardDeepLink\(/g)).toHaveLength(2);
    expect(upgraded.match(/supportedInterfaceOrientationsFor/g)).toHaveLength(1);
    expect(upgraded).toContain("class IwrBridgeViewController: CAPBridgeViewController");
    expect(patchAppDelegateSwift(upgraded)).toBe(upgraded);
  });

  it("throws when AppDelegate class is missing", () => {
    expect(() => patchAppDelegateSwift("import UIKit\n")).toThrow();
  });

  it("produces Swift syntax accepted by swiftc -parse when swiftc is available", () => {
    const out = patchAppDelegateSwift(GENERATED_SWIFT);
    const parsed = spawnSync("swiftc", ["-parse", "-"], { input: out, encoding: "utf8" });
    if (parsed.error && (parsed.error as NodeJS.ErrnoException).code === "ENOENT") {
      return;
    }
    expect(parsed.status, parsed.stderr).toBe(0);
  }, 30_000);
});

describe("injectIosLanPlugin", () => {
  it("patches AppDelegate.swift, removes legacy separate Swift files, updates Main.storyboard, assets, and MARKETING_VERSION idempotently", () => {
    const root = mkdtempSync(join(tmpdir(), "iwr-ios-"));
    try {
      const appDir = join(root, "App/App");
      const baseDir = join(appDir, "Base.lproj");
      const projDir = join(root, "App/App.xcodeproj");
      const appIconDir = join(appDir, "Assets.xcassets/AppIcon.appiconset");
      const splashDir = join(appDir, "Assets.xcassets/Splash.imageset");
      mkdirSync(baseDir, { recursive: true });
      mkdirSync(projDir, { recursive: true });
      mkdirSync(appIconDir, { recursive: true });
      mkdirSync(splashDir, { recursive: true });

      writeFileSync(join(appDir, "AppDelegate.swift"), GENERATED_SWIFT);
      // Seed stale standalone files to confirm injectIosLanPlugin cleans them up
      writeFileSync(join(appDir, "IwrLanPlugin.swift"), "// stale");
      writeFileSync(join(appDir, "IwrQrPlugin.swift"), "// stale");
      writeFileSync(join(appDir, "IwrAudioPlugin.swift"), "// stale");
      writeFileSync(join(appDir, "IwrBridgeViewController.swift"), "// stale");

      writeFileSync(
        join(baseDir, "Main.storyboard"),
        `<viewController id="BYZ-38-t0r" customClass="CAPBridgeViewController" customModule="Capacitor"/>`,
      );
      writeFileSync(
        join(projDir, "project.pbxproj"),
        `/* Begin PBXBuildFile section */
		1111 /* AppDelegate.swift in Sources */ = {isa = PBXBuildFile; fileRef = 2222 /* AppDelegate.swift */; };
/* End PBXBuildFile section */
/* Begin PBXFileReference section */
		2222 /* AppDelegate.swift */ = {isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = AppDelegate.swift; sourceTree = "<group>"; };
/* End PBXFileReference section */
		children = (
			2222 /* AppDelegate.swift */,
		);
		files = (
			1111 /* AppDelegate.swift in Sources */,
		);
		MARKETING_VERSION = 1.0;
		MARKETING_VERSION = 1.0;
`,
      );

      const first = injectIosLanPlugin(root);
      expect(first).toEqual({ changed: true, skipped: false });

      expect(existsSync(join(appDir, "IwrLanPlugin.swift"))).toBe(false);
      expect(existsSync(join(appDir, "IwrQrPlugin.swift"))).toBe(false);
      expect(existsSync(join(appDir, "IwrAudioPlugin.swift"))).toBe(false);
      expect(existsSync(join(appDir, "IwrBridgeViewController.swift"))).toBe(false);

      const appDelegate = readFileSync(join(appDir, "AppDelegate.swift"), "utf8");
      expect(appDelegate).toContain("class IwrBridgeViewController: CAPBridgeViewController");
      expect(appDelegate).not.toContain("@objc(IwrBridgeViewController)");
      expect(appDelegate).toContain("@objc(IwrOrientationPlugin)");
      expect(appDelegate).toContain("@objc(IwrAudioPlugin)");
      expect(appDelegate).toContain("@objc(IwrClipboardPlugin)");
      expect(appDelegate).toContain("@objc(IwrLanPlugin)");
      expect(appDelegate).toContain("@objc(IwrQrPlugin)");
      expect(appDelegate).toContain("@objc(IwrSecureStorePlugin)");
      expect(appDelegate).toContain("final class IwrQrScannerViewController");

      const sb = readFileSync(join(baseDir, "Main.storyboard"), "utf8");
      expect(sb).toContain(
        'customClass="IwrBridgeViewController" customModule="App" customModuleProvider="target"',
      );

      const pbx = readFileSync(join(projDir, "project.pbxproj"), "utf8");
      expect(pbx).not.toContain("IwrLanPlugin.swift");
      expect(pbx).not.toContain("IwrQrPlugin.swift");
      expect(pbx).not.toContain("IwrBridgeViewController.swift");
      expect(pbx).not.toContain("MARKETING_VERSION = 1.0;");
      const escapedVersion = mobilePkg.version.replaceAll(".", "\\.");
      expect(pbx.match(new RegExp(`MARKETING_VERSION = ${escapedVersion};`, "g"))).toHaveLength(2);

      const assertRgbPng = (filePath: string, expectedSize: number) => {
        const png = readFileSync(filePath);
        expect(png.subarray(0, 8)).toEqual(
          Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        );
        expect(png.subarray(12, 16).toString("ascii")).toBe("IHDR");
        expect(png.readUInt32BE(16)).toBe(expectedSize);
        expect(png.readUInt32BE(20)).toBe(expectedSize);
        expect(png[24]).toBe(8); // bit depth
        expect(png[25]).toBe(2); // 24-bit RGB (no alpha channel)
      };

      assertRgbPng(join(appIconDir, "AppIcon-512@2x.png"), 1024);
      for (const splashName of [
        "splash-2732x2732.png",
        "splash-2732x2732-1.png",
        "splash-2732x2732-2.png",
      ]) {
        assertRgbPng(join(splashDir, splashName), 2732);
      }

      const second = injectIosNativePlugins(root);
      expect(second).toEqual({ changed: false, skipped: false });
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("capacitorConfig", () => {
  it("disables @capacitor/keyboard body resizing in favor of native IwrBridgeViewController insets", () => {
    expect(capacitorConfig.plugins?.Keyboard?.resize).toBe(KeyboardResize.None);
  });
});
