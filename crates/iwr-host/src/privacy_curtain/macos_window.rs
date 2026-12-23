use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::{null, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSPanel,
    NSResponder, NSScreen, NSScreenSaverWindowLevel, NSView, NSWindow,
    NSWindowCollectionBehavior, NSWindowLevel, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use super::detector::{QuadClickDetector, TripleEscDetector, CURTAIN_HUD_HINT_TEXT};
use super::guardian::{compute_guardian_layout, GuardianRect, CURTAIN_GUARDIAN_TITLE};

/// `kCGAssistiveTechHighWindowLevel` (`1500`): strictly above `NSScreenSaverWindowLevel` (`1000`,
/// where `coreautha` / screen saver panels live) while remaining below Lock Screen shielding
/// (`CGShieldingWindowLevel`, `2147483628`) and the hardware cursor (`2147483630`).
pub(super) const PRIVACY_CURTAIN_WINDOW_LEVEL: NSWindowLevel = 1500;

const K_CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW: u32 = 1 << 3;
const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSFontAttributeName: &'static NSString;
    static NSForegroundColorAttributeName: &'static NSString;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayVendorNumber(display: u32) -> u32;
    fn CGDisplayModelNumber(display: u32) -> u32;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFArrayGetCount(the_array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
    fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFBooleanGetTypeID() -> usize;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *const c_void;
}

pub(super) struct HudViewIvars {
    hud_visible: Cell<bool>,
    drift_step: Cell<u64>,
}

fn to_cocoa_rect(r: GuardianRect, bounds: NSRect) -> NSRect {
    NSRect::new(
        NSPoint::new(
            bounds.origin.x + r.x,
            bounds.origin.y + (bounds.size.height - r.y - r.h),
        ),
        NSSize::new(r.w, r.h),
    )
}

fn draw_guardian_emblem(bounds: NSRect, drift_step: u64) {
    let layout = compute_guardian_layout(bounds.size.width, bounds.size.height, drift_step);
    // SAFETY: [Category 8 — AppKit] All AppKit/Cocoa drawing runs on the main thread inside `drawRect:`.
    unsafe {
        let Some(bezier_cls) = AnyClass::get("NSBezierPath") else {
            return;
        };
        let stem_rect = to_cocoa_rect(layout.stem, bounds);
        let stem_r = layout.stem.w * 0.5;
        let stem_path: Retained<AnyObject> = msg_send_id![
            bezier_cls,
            bezierPathWithRoundedRect: stem_rect,
            xRadius: stem_r,
            yRadius: stem_r
        ];
        let stem_fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.16, 0.18, 0.20, 0.90);
        let _: () = msg_send![&*stem_fill, setFill];
        let _: () = msg_send![&*stem_path, fill];

        let orb_rect = to_cocoa_rect(layout.orb, bounds);
        let orb_path: Retained<AnyObject> =
            msg_send_id![bezier_cls, bezierPathWithOvalInRect: orb_rect];
        let orb_fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.063, 0.725, 0.506, 0.48);
        let _: () = msg_send![&*orb_fill, setFill];
        let _: () = msg_send![&*orb_path, fill];

        let head_rect = to_cocoa_rect(layout.head, bounds);
        let head_path: Retained<AnyObject> = msg_send_id![
            bezier_cls,
            bezierPathWithRoundedRect: head_rect,
            xRadius: layout.head_radius,
            yRadius: layout.head_radius
        ];
        let head_fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.075, 0.078, 0.088, 0.94);
        let _: () = msg_send![&*head_fill, setFill];
        let _: () = msg_send![&*head_path, fill];
        let head_stroke = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.07);
        let _: () = msg_send![&*head_stroke, setStroke];
        let _: () = msg_send![&*head_path, setLineWidth: 1.0f64];
        let _: () = msg_send![&*head_path, stroke];

        let visor_fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.063, 0.725, 0.506, 0.52);
        let _: () = msg_send![&*visor_fill, setFill];
        for visor in [layout.left_visor, layout.right_visor] {
            let visor_rect = to_cocoa_rect(visor, bounds);
            let visor_path: Retained<AnyObject> = msg_send_id![
                bezier_cls,
                bezierPathWithRoundedRect: visor_rect,
                xRadius: layout.visor_radius,
                yRadius: layout.visor_radius
            ];
            let _: () = msg_send![&*visor_path, fill];
        }

        let (Some(font_cls), Some(dict_cls)) =
            (AnyClass::get("NSFont"), AnyClass::get("NSMutableDictionary"))
        else {
            return;
        };
        let font: Retained<AnyObject> =
            msg_send_id![font_cls, systemFontOfSize: 12.0f64, weight: 0.0f64];
        let text_color = NSColor::colorWithSRGBRed_green_blue_alpha(0.70, 0.73, 0.78, 0.86);
        let attrs: Retained<AnyObject> = msg_send_id![dict_cls, dictionaryWithCapacity: 2usize];
        let _: () = msg_send![&*attrs, setObject: &*font, forKey: NSFontAttributeName];
        let _: () =
            msg_send![&*attrs, setObject: &*text_color, forKey: NSForegroundColorAttributeName];

        let title = NSString::from_str(CURTAIN_GUARDIAN_TITLE);
        let text_size: NSSize = msg_send![&*title, sizeWithAttributes: &*attrs];
        let cap_rect = to_cocoa_rect(layout.caption, bounds);
        let min_x = bounds.origin.x + 8.0;
        let max_x = bounds.origin.x + (bounds.size.width - text_size.width - 8.0).max(8.0);
        let text_x = (cap_rect.origin.x + (cap_rect.size.width - text_size.width) * 0.5)
            .clamp(min_x, max_x);
        let text_y =
            cap_rect.origin.y + ((cap_rect.size.height - text_size.height) * 0.5).max(0.0);
        let _: () = msg_send![
            &*title,
            drawAtPoint: NSPoint::new(text_x, text_y),
            withAttributes: &*attrs
        ];
    }
}

fn draw_hud_pill(bounds: NSRect) {
    // SAFETY: [Category 8 — AppKit] All AppKit/Cocoa drawing runs on the main thread inside `drawRect:`.
    unsafe {
        let (Some(font_cls), Some(dict_cls)) =
            (AnyClass::get("NSFont"), AnyClass::get("NSMutableDictionary"))
        else {
            return;
        };
        let font: Retained<AnyObject> =
            msg_send_id![font_cls, systemFontOfSize: 12.5f64, weight: 0.0f64];
        let text_color = NSColor::colorWithSRGBRed_green_blue_alpha(0.541, 0.561, 0.596, 0.68);
        let attrs: Retained<AnyObject> = msg_send_id![dict_cls, dictionaryWithCapacity: 2usize];
        let _: () = msg_send![&*attrs, setObject: &*font, forKey: NSFontAttributeName];
        let _: () =
            msg_send![&*attrs, setObject: &*text_color, forKey: NSForegroundColorAttributeName];

        let hint_str = NSString::from_str(CURTAIN_HUD_HINT_TEXT);
        let text_size: NSSize = msg_send![&*hint_str, sizeWithAttributes: &*attrs];

        let max_w = (bounds.size.width - 32.0).max(160.0);
        let pill_w = (text_size.width + 32.0).min(max_w);
        let pill_h = (text_size.height + 14.0).max(30.0);
        let pill_x = bounds.origin.x + ((bounds.size.width - pill_w) * 0.5).max(0.0);
        let max_y = (bounds.size.height - pill_h - 16.0).max(8.0);
        let pill_y = bounds.origin.y + 72.0_f64.min(max_y);
        let pill_rect = NSRect::new(NSPoint::new(pill_x, pill_y), NSSize::new(pill_w, pill_h));

        if let Some(bezier_cls) = AnyClass::get("NSBezierPath") {
            let radius = pill_h * 0.5;
            let pill_path: Retained<AnyObject> = msg_send_id![
                bezier_cls,
                bezierPathWithRoundedRect: pill_rect,
                xRadius: radius,
                yRadius: radius
            ];
            let fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.078, 0.078, 0.086, 0.92);
            let _: () = msg_send![&*fill, setFill];
            let _: () = msg_send![&*pill_path, fill];

            let stroke = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.08);
            let _: () = msg_send![&*stroke, setStroke];
            let _: () = msg_send![&*pill_path, setLineWidth: 1.0f64];
            let _: () = msg_send![&*pill_path, stroke];
        }

        let text_x = pill_x + ((pill_w - text_size.width) * 0.5).max(8.0);
        let text_y = pill_y + ((pill_h - text_size.height) * 0.5).max(4.0);
        let _: () = msg_send![
            &*hint_str,
            drawAtPoint: NSPoint::new(text_x, text_y),
            withAttributes: &*attrs
        ];
    }
}

declare_class!(
    pub(super) struct IwrPrivacyCurtainView;

    // SAFETY: [Category 8/13 — AppKit] Subclassing `NSView` as `MainThreadOnly` for optional
    // low-luminance local physical-input HUD pill rendering.
    unsafe impl ClassType for IwrPrivacyCurtainView {
        #[inherits(NSResponder, NSObject)]
        type Super = NSView;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "IwrPrivacyCurtainView";
    }

    impl DeclaredClass for IwrPrivacyCurtainView {
        type Ivars = HudViewIvars;
    }

    unsafe impl NSObjectProtocol for IwrPrivacyCurtainView {}

    unsafe impl IwrPrivacyCurtainView {
        #[method(isOpaque)]
        fn is_opaque(&self) -> Bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::NO)).unwrap_or(Bool::NO)
        }

        #[method(drawRect:)]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: [Category 8 — AppKit] Reading `bounds` on the main thread inside `drawRect:`.
                let bounds: NSRect = unsafe { msg_send![self, bounds] };
                draw_guardian_emblem(bounds, self.ivars().drift_step.get());
                if self.ivars().hud_visible.get() {
                    draw_hud_pill(bounds);
                }
            }));
        }
    }
);

impl IwrPrivacyCurtainView {
    pub(super) fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let local_frame = NSRect::new(NSPoint::new(0.0, 0.0), frame.size);
        let this = mtm.alloc::<Self>().set_ivars(HudViewIvars {
            hud_visible: Cell::new(false),
            drift_step: Cell::new(0),
        });
        // SAFETY: [Category 8/13 — AppKit] Initializing `NSView` subclass on verified main thread.
        unsafe { msg_send_id![super(this), initWithFrame: local_frame] }
    }

    pub(super) fn set_hud_visible(&self, visible: bool) {
        if self.ivars().hud_visible.get() == visible {
            return;
        }
        self.ivars().hud_visible.set(visible);
        // SAFETY: [Category 8 — AppKit] Requesting redraw of our curtain content view on main thread.
        unsafe {
            let _: () = msg_send![self, setNeedsDisplay: Bool::YES];
        }
    }

    pub(super) fn set_drift_step(&self, step: u64) {
        if self.ivars().drift_step.get() == step {
            return;
        }
        self.ivars().drift_step.set(step);
        // SAFETY: [Category 8 — AppKit] Requesting redraw of our curtain content view on main thread.
        unsafe {
            let _: () = msg_send![self, setNeedsDisplay: Bool::YES];
        }
    }
}

declare_class!(
    pub(super) struct IwrPrivacyCurtainWindow;

    // SAFETY: [Category 8/13 — AppKit] Subclassing `NSPanel` as `MainThreadOnly` with no custom
    // `Drop`; overrides `canBecomeKeyWindow`, `canBecomeMainWindow`, and `constrainFrameRect:toScreen:`.
    unsafe impl ClassType for IwrPrivacyCurtainWindow {
        #[inherits(NSWindow, NSResponder, NSObject)]
        type Super = NSPanel;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "IwrPrivacyCurtainWindow";
    }

    impl DeclaredClass for IwrPrivacyCurtainWindow {}

    unsafe impl NSObjectProtocol for IwrPrivacyCurtainWindow {}

    unsafe impl IwrPrivacyCurtainWindow {
        #[method(canBecomeKeyWindow)]
        fn can_become_key_window(&self) -> Bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::NO)).unwrap_or(Bool::NO)
        }

        #[method(canBecomeMainWindow)]
        fn can_become_main_window(&self) -> Bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::NO)).unwrap_or(Bool::NO)
        }

        #[method(constrainFrameRect:toScreen:)]
        fn constrain_frame_rect(&self, frame_rect: NSRect, _screen: Option<&NSScreen>) -> NSRect {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| frame_rect))
                .unwrap_or(frame_rect)
        }
    }
);

pub(super) fn curtain_panel_style_mask() -> NSWindowStyleMask {
    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel
}

pub(super) fn curtain_panel_collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::IgnoresCycle
        | NSWindowCollectionBehavior::FullScreenDisallowsTiling
}

fn configure_panel_attributes(panel: &IwrPrivacyCurtainWindow) {
    // SAFETY: [Category 3/8 — AppKit] Configuring non-activating `NSPanel` attributes on the
    // verified main thread.
    // - `setReleasedWhenClosed(false)` keeps `Retained` ownership sound across `close()`.
    // - `setFloatingPanel(true)` + `NonactivatingPanel` + `FullScreenAuxiliary` lets WindowServer
    //   attach the curtain onto native macOS Fullscreen Spaces even when the app is inactive.
    // - `setHidesOnDeactivate(false)` overrides `NSPanel`'s default (`true`) so the curtain stays
    //   visible while other apps are active.
    // - `setCanHide(false)` prevents `Cmd+H` / `Hide Others` from hiding the curtain.
    // - `setLevel(PRIVACY_CURTAIN_WINDOW_LEVEL)` MUST run AFTER `setFloatingPanel(true)`, because
    //   `setFloatingPanel(true)` resets the window level to `NSFloatingWindowLevel` (3).
    // - `isOpaque == false` with alpha 0.999 keeps `NSWindowOcclusionStateVisible` active on
    //   underlying windows while quantizing to pure black on 8/10-bit displays.
    unsafe {
        panel.setReleasedWhenClosed(false);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setCanHide(false);
        panel.setWorksWhenModal(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setOpaque(false);
        panel.setHasShadow(false);
        let black = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.999);
        panel.setBackgroundColor(Some(&black));
        panel.setIgnoresMouseEvents(true);
        panel.setSharingType(NSWindowSharingType::NSWindowSharingNone);
        panel.setCollectionBehavior(curtain_panel_collection_behavior());
        panel.setLevel(PRIVACY_CURTAIN_WINDOW_LEVEL);
    }
    // SAFETY: [Category 8 — AppKit] `level()` reads the AppKit window level on the verified main thread.
    debug_assert_eq!(unsafe { panel.level() }, PRIVACY_CURTAIN_WINDOW_LEVEL);
    debug_assert!(unsafe { panel.level() } > NSScreenSaverWindowLevel);
}

impl IwrPrivacyCurtainWindow {
    pub(super) fn new_for_frame(
        frame: NSRect,
        order_front: bool,
        mtm: MainThreadMarker,
    ) -> (Retained<Self>, Retained<IwrPrivacyCurtainView>) {
        let this = mtm.alloc::<Self>().set_ivars(());
        // SAFETY: [Category 8/13 — AppKit] Initializing `IwrPrivacyCurtainWindow` (`NSPanel`
        // subclass) on the verified main thread with `Borderless | NonactivatingPanel`.
        let win: Retained<Self> = unsafe {
            msg_send_id![
                super(this),
                initWithContentRect: frame,
                styleMask: curtain_panel_style_mask(),
                backing: NSBackingStoreType::NSBackingStoreBuffered,
                defer: Bool::NO
            ]
        };
        let hud_view = IwrPrivacyCurtainView::new(frame, mtm);
        win.setContentView(Some(&hud_view));
        configure_panel_attributes(&win);
        win.setFrame_display(frame, order_front);
        if order_front {
            // SAFETY: [Category 8 — AppKit] Flushing initial black surface and ordering the
            // non-activating panel frontmost on the verified main thread.
            unsafe {
                win.displayIfNeeded();
                win.orderFrontRegardless();
            }
        }
        (win, hud_view)
    }

    pub(super) fn new_for_screen(
        screen: &NSScreen,
        mtm: MainThreadMarker,
    ) -> (Retained<Self>, Retained<IwrPrivacyCurtainView>) {
        Self::new_for_frame(screen.frame(), true, mtm)
    }

    pub(super) fn reassert_front(&self) {
        // SAFETY: [Category 8 — AppKit] Re-asserting panel level and front-most ordering on the
        // verified main thread after Space transitions or display wake events.
        unsafe {
            self.setLevel(PRIVACY_CURTAIN_WINDOW_LEVEL);
            self.displayIfNeeded();
            self.orderFrontRegardless();
        }
    }

    pub(super) fn is_effective_on_active_space(&self) -> bool {
        // SAFETY: [Category 8 — AppKit] `isOnActiveSpace()` queries Space membership on the main thread.
        self.isVisible() && unsafe { self.isOnActiveSpace() }
    }

    pub(super) fn window_id(&self) -> Option<u32> {
        // SAFETY: [Category 8 — AppKit] Reading `windowNumber` (`NSInteger`) on an initialized
        // `NSPanel` subclass on the main thread.
        let num: isize = unsafe { msg_send![self, windowNumber] };
        u32::try_from(num).ok().filter(|&id| id > 0)
    }
}

/// Queries CoreGraphics (`CGWindowListCopyWindowInfo`) for `kCGWindowIsOnscreen` on a single `wid`.
/// Returns `None` if WindowServer metadata is unavailable (e.g. headless runner).
pub(super) fn cg_window_is_onscreen(wid: u32) -> Option<bool> {
    if wid == 0 {
        return None;
    }
    // SAFETY: [Category 8/12 — FFI] `CGWindowListCopyWindowInfo` returns a +1 retained `CFArrayRef`
    // (or NULL) that is released before returning.
    unsafe {
        let list = CGWindowListCopyWindowInfo(K_CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW, wid);
        if list.is_null() {
            return None;
        }
        let result = if CFArrayGetCount(list) <= 0 {
            None
        } else {
            let dict = CFArrayGetValueAtIndex(list, 0);
            if dict.is_null() {
                None
            } else {
                const KEY: &[u8] = b"kCGWindowIsOnscreen";
                let cf_key = CFStringCreateWithBytes(
                    null(),
                    KEY.as_ptr(),
                    KEY.len() as isize,
                    CF_STRING_ENCODING_UTF8,
                    0,
                );
                if cf_key.is_null() {
                    None
                } else {
                    let val = CFDictionaryGetValue(dict, cf_key);
                    CFRelease(cf_key);
                    if val.is_null() {
                        Some(false)
                    } else if CFGetTypeID(val) == CFBooleanGetTypeID() {
                        Some(CFBooleanGetValue(val))
                    } else {
                        Some(false)
                    }
                }
            }
        };
        CFRelease(list);
        result
    }
}

pub(super) struct WorkspaceObservers {
    center: Retained<AnyObject>,
    tokens: Vec<Retained<AnyObject>>,
}

pub(super) fn install_workspace_observers(
    on_active_space_change: Arc<dyn Fn() + Send + Sync>,
    on_screens_did_wake: Arc<dyn Fn() + Send + Sync>,
) -> Option<WorkspaceObservers> {
    let ws_cls = AnyClass::get("NSWorkspace")?;
    // SAFETY: [Category 8 — AppKit] Accessing `NSWorkspace.sharedWorkspace.notificationCenter` and
    // registering block observers on the verified main thread.
    unsafe {
        let workspace: Option<Retained<AnyObject>> = msg_send_id![ws_cls, sharedWorkspace];
        let workspace = workspace?;
        let center: Option<Retained<AnyObject>> = msg_send_id![&*workspace, notificationCenter];
        let center = center?;

        let mut tokens = Vec::with_capacity(2);
        for (name, cb) in [
            (
                "NSWorkspaceActiveSpaceDidChangeNotification",
                on_active_space_change,
            ),
            ("NSWorkspaceScreensDidWakeNotification", on_screens_did_wake),
        ] {
            let ns_name = NSString::from_str(name);
            let block = RcBlock::new(move |_note: NonNull<AnyObject>| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    cb();
                }));
            });
            let nil_obj: Option<&AnyObject> = None;
            let nil_queue: Option<&AnyObject> = None;
            let token: Option<Retained<AnyObject>> = msg_send_id![
                &*center,
                addObserverForName: &*ns_name,
                object: nil_obj,
                queue: nil_queue,
                usingBlock: &*block
            ];
            if let Some(tok) = token {
                tokens.push(tok);
            }
        }
        Some(WorkspaceObservers { center, tokens })
    }
}

pub(super) fn remove_workspace_observers(observers: WorkspaceObservers) {
    // SAFETY: [Category 8/12 — AppKit] Removing observer tokens previously registered on `center`.
    unsafe {
        for token in observers.tokens {
            let _: () = msg_send![&*observers.center, removeObserver: &*token];
        }
    }
}

fn screen_display_id(screen: &NSScreen) -> Option<u32> {
    let desc = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    // SAFETY: [Category 8 — AppKit] Reading `"NSScreenNumber"` (`NSNumber`) from `deviceDescription`
    // on the main thread.
    unsafe {
        let val: Option<Retained<AnyObject>> = msg_send_id![&*desc, objectForKey: &*key];
        let obj = val?;
        let id: u32 = msg_send![&*obj, unsignedIntValue];
        (id != 0).then_some(id)
    }
}

pub(super) fn enumerate_physical_screens(mtm: MainThreadMarker) -> Vec<(u32, Retained<NSScreen>)> {
    let screens = NSScreen::screens(mtm);
    let mut all: Vec<Retained<NSScreen>> = Vec::new();
    // SAFETY: [Category 8 — AppKit] Iterating `NSArray<NSScreen>` via `objectEnumerator` on main thread.
    unsafe {
        let enumerator: Retained<AnyObject> = msg_send_id![&*screens, objectEnumerator];
        while let Some(screen) = msg_send_id![&*enumerator, nextObject] {
            all.push(screen);
        }
    }
    let mut physical = Vec::new();
    for (idx, screen) in all.into_iter().enumerate() {
        let Some(cg_id) = screen_display_id(&screen) else {
            continue;
        };
        // SAFETY: [Category 8 — FFI] CoreGraphics display property queries take `CGDirectDisplayID` by value.
        let (builtin, vendor_id, model_id) = unsafe {
            (
                CGDisplayIsBuiltin(cg_id) != 0,
                CGDisplayVendorNumber(cg_id),
                CGDisplayModelNumber(cg_id),
            )
        };
        // SAFETY: [Category 8 — AppKit] `localizedName` is read on the main thread from a valid `NSScreen`.
        let name = unsafe { screen.localizedName().to_string() };
        let (_label, is_virtual) = iwr_capture::classify_macos_display_with_model(
            cg_id,
            idx,
            builtin,
            vendor_id,
            model_id,
            Some(&name),
        );
        if !is_virtual {
            physical.push((cg_id, screen));
        }
    }
    physical
}

pub(super) struct LocalEscMonitors {
    local: Option<Retained<AnyObject>>,
    global: Option<Retained<AnyObject>>,
}

struct EscMonitorState {
    origin: Instant,
    esc_detector: TripleEscDetector,
    click_detector: QuadClickDetector,
    triggered: bool,
    tap_active: Arc<AtomicBool>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    on_local_activity: Arc<dyn Fn() + Send + Sync>,
}

fn handle_monitor_event(state: &Mutex<EscMonitorState>, ev: &NSEvent) {
    // SAFETY: [Category 8 — AppKit] `r#type()` is valid on every `NSEvent` passed to a monitor.
    let ev_type = unsafe { ev.r#type() };
    let (should_activity, should_exit, on_activity, on_exit) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if st.triggered || st.tap_active.load(Ordering::Acquire) {
            return;
        }
        if matches!(
            ev_type,
            NSEventType::LeftMouseDown
                | NSEventType::RightMouseDown
                | NSEventType::OtherMouseDown
                | NSEventType::ScrollWheel
        ) {
            let now_ms = u64::try_from(st.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
            let exit = ev_type == NSEventType::LeftMouseDown && st.click_detector.poll(now_ms);
            if exit {
                st.triggered = true;
            }
            (
                true,
                exit,
                st.on_local_activity.clone(),
                st.on_local_exit.clone(),
            )
        } else if ev_type == NSEventType::KeyDown || ev_type == NSEventType::KeyUp {
            let is_down = ev_type == NSEventType::KeyDown;
            // SAFETY: [Category 8 — AppKit] `keyCode`, `isARepeat` (only on KeyDown), and
            // `modifierFlags` are valid selectors on KeyDown/KeyUp events.
            let (key_code, is_repeat, flags) =
                unsafe { (ev.keyCode(), is_down && ev.isARepeat(), ev.modifierFlags()) };
            let activity = is_down && !is_repeat;
            let mut exit = false;
            if key_code == 0x35 && !is_repeat {
                let ctrl = flags.contains(NSEventModifierFlags::NSEventModifierFlagControl);
                let alt = flags.contains(NSEventModifierFlags::NSEventModifierFlagOption);
                let now_ms = u64::try_from(st.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
                if st
                    .esc_detector
                    .poll_with_modifiers(now_ms, is_down, ctrl, alt)
                {
                    st.triggered = true;
                    exit = true;
                }
            }
            (
                activity,
                exit,
                st.on_local_activity.clone(),
                st.on_local_exit.clone(),
            )
        } else {
            return;
        }
    };
    if should_activity {
        on_activity();
    }
    if should_exit {
        let _ = std::thread::Builder::new()
            .name("iwr-curtain-exit".to_string())
            .spawn(move || on_exit());
    }
}

pub(super) fn install_local_esc_monitor(
    tap_active: Arc<AtomicBool>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    on_local_activity: Arc<dyn Fn() + Send + Sync>,
) -> LocalEscMonitors {
    let shared_state = Arc::new(Mutex::new(EscMonitorState {
        origin: Instant::now(),
        esc_detector: TripleEscDetector::new(),
        click_detector: QuadClickDetector::new(),
        triggered: false,
        tap_active,
        on_local_exit,
        on_local_activity,
    }));
    let local_state = Arc::clone(&shared_state);
    let local_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| -> *mut NSEvent {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: [Category 8 — AppKit] `ev_ptr` is a valid non-null `NSEvent` passed to the
            // local event monitor on the main thread.
            let ev = unsafe { ev_ptr.as_ref() };
            handle_monitor_event(&local_state, ev);
        }));
        ev_ptr.as_ptr()
    });
    let global_state = Arc::clone(&shared_state);
    let global_block = RcBlock::new(move |ev_ptr: NonNull<NSEvent>| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: [Category 8 — AppKit] `ev_ptr` is a valid non-null `NSEvent` passed to the
            // global event monitor.
            let ev = unsafe { ev_ptr.as_ref() };
            handle_monitor_event(&global_state, ev);
        }));
    });
    let mask = NSEventMask::KeyDown
        | NSEventMask::KeyUp
        | NSEventMask::FlagsChanged
        | NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown
        | NSEventMask::ScrollWheel;
    // SAFETY: [Category 8 — AppKit] Registering local event monitor on main thread with heap `RcBlock`.
    let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local_block) };
    // SAFETY: [Category 8 — AppKit] Registering global event monitor on main thread with heap `RcBlock`.
    let global =
        unsafe { NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global_block) };
    LocalEscMonitors { local, global }
}

pub(super) fn remove_local_esc_monitor(monitors: LocalEscMonitors) {
    if let Some(local) = monitors.local {
        // SAFETY: [Category 8/12 — AppKit] Removing an active monitor token returned by `addLocalMonitor`.
        unsafe { NSEvent::removeMonitor(&local) };
    }
    if let Some(global) = monitors.global {
        // SAFETY: [Category 8/12 — AppKit] Removing an active monitor token returned by `addGlobalMonitor`.
        unsafe { NSEvent::removeMonitor(&global) };
    }
}
