use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosPermKind {
    Screen,
    Accessibility,
}

impl MacosPermKind {
    pub fn header_text(self, chained_from_other: bool) -> &'static str {
        match (self, chained_from_other) {
            (Self::Screen, false) => "将 iwRemote 拖入上方列表以允许屏幕录制",
            (Self::Screen, true) => "✓ 辅助功能已就绪 · 请拖入上方列表以允许屏幕录制",
            (Self::Accessibility, false) => "将 iwRemote 拖入上方列表以允许辅助功能控制",
            (Self::Accessibility, true) => "✓ 录屏权限已开启 · 请继续拖入列表以允许辅助功能",
        }
    }

    pub fn settings_url(self) -> &'static str {
        match self {
            Self::Screen => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
        }
    }
}

fn is_valid_app_bundle(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("app")
        && path.join("Contents/Info.plist").exists()
}

pub fn resolve_draggable_app_bundle(
    exe_path: Option<&Path>,
    main_bundle_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(bundle) = main_bundle_path {
        if is_valid_app_bundle(bundle) {
            return Some(bundle.to_path_buf());
        }
    }

    if let Some(exe) = exe_path {
        for anc in exe.ancestors() {
            if is_valid_app_bundle(anc) {
                return Some(anc.to_path_buf());
            }
        }
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("iwRemote.app");
            if is_valid_app_bundle(&sibling) {
                return Some(sibling);
            }
        }
    }

    let applications_bundle = Path::new("/Applications/iwRemote.app");
    if is_valid_app_bundle(applications_bundle) {
        return Some(applications_bundle.to_path_buf());
    }

    None
}

pub fn compute_perm_helper_origin_cocoa(
    panel_size: (f64, f64),
    settings_cocoa_rect: Option<(f64, f64, f64, f64)>,
    visible_frame: (f64, f64, f64, f64),
) -> (f64, f64) {
    let (pw, ph) = panel_size;
    let (vx, vy, vw, vh) = visible_frame;

    let (raw_x, raw_y) = if let Some((sx, sy, sw, _sh)) = settings_cocoa_rect {
        (sx + sw - pw - 16.0, sy + 14.0)
    } else {
        (vx + (vw - pw) * 0.58, vy + (vh * 0.22).max(48.0))
    };

    let min_x = vx + 8.0;
    let max_x = (vx + vw - pw - 8.0).max(min_x);
    let min_y = vy + 8.0;
    let max_y = (vy + vh - ph - 8.0).max(min_y);

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

#[cfg(not(target_os = "macos"))]
pub fn current_draggable_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    resolve_draggable_app_bundle(exe.as_deref(), None)
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::cell::{Cell, RefCell};
    use std::ffi::{c_char, c_void};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    use core_graphics::display::CGDisplay;
    use objc2::rc::{autoreleasepool, Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{declare_class, msg_send, msg_send_id, mutability, sel, ClassType, DeclaredClass};
    use objc2_app_kit::{
        NSBitmapFormat, NSBitmapImageRep, NSButton, NSCalibratedRGBColorSpace, NSColor, NSEvent,
        NSImage, NSScreen, NSView, NSWindow, NSWindowCollectionBehavior,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSInteger, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
        NSString, NSUInteger,
    };
    use tao::event_loop::EventLoopProxy;

    use super::{compute_perm_helper_origin_cocoa, resolve_draggable_app_bundle, MacosPermKind};
    use crate::ipc::DesktopUiCmd;

    pub const PANEL_W: f64 = 396.0;
    pub const PANEL_H: f64 = 110.0;

    const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
    const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
    const K_CG_NULL_WINDOW_ID: u32 = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRectFFI {
        origin_x: f64,
        origin_y: f64,
        width: f64,
        height: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
        fn CGRectMakeWithDictionaryRepresentation(
            dict: *const c_void,
            rect: *mut CGRectFFI,
        ) -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFArrayGetCount(the_array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFStringGetTypeID() -> usize;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFStringGetLength(the_string: *const c_void) -> isize;
        fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut u8,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(
            number: *const c_void,
            the_type: isize,
            value_ptr: *mut c_void,
        ) -> u8;
    }

    #[link(name = "AppKit", kind = "framework")]
    extern "C" {
        static NSFontAttributeName: &'static NSString;
        static NSForegroundColorAttributeName: &'static NSString;
    }

    struct CfOwned(*const c_void);

    impl Drop for CfOwned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `CfOwned` exclusively owns a CoreFoundation object created/copied via CF rules.
                unsafe { CFRelease(self.0) };
                self.0 = null();
            }
        }
    }

    unsafe fn cf_dict_get_i64(dict: *const c_void, key_cstr: *const c_char) -> Option<i64> {
        let cf_key = CfOwned(CFStringCreateWithCString(
            null(),
            key_cstr,
            K_CF_STRING_ENCODING_UTF8,
        ));
        if cf_key.0.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key.0);
        if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        let ok = CFNumberGetValue(
            val,
            K_CF_NUMBER_SINT64_TYPE,
            (&mut out as *mut i64).cast::<c_void>(),
        );
        (ok != 0).then_some(out)
    }

    unsafe fn cf_dict_get_string(dict: *const c_void, key_cstr: *const c_char) -> Option<String> {
        let cf_key = CfOwned(CFStringCreateWithCString(
            null(),
            key_cstr,
            K_CF_STRING_ENCODING_UTF8,
        ));
        if cf_key.0.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key.0);
        if val.is_null() || CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(val);
        let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_size <= 1 {
            return Some(String::new());
        }
        let mut buf = vec![0u8; max_size as usize];
        if CFStringGetCString(val, buf.as_mut_ptr(), max_size, K_CF_STRING_ENCODING_UTF8) == 0 {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..nul].to_vec()).ok()
    }

    unsafe fn cf_dict_get_rect(
        dict: *const c_void,
        key_cstr: *const c_char,
    ) -> Option<(f64, f64, f64, f64)> {
        let cf_key = CfOwned(CFStringCreateWithCString(
            null(),
            key_cstr,
            K_CF_STRING_ENCODING_UTF8,
        ));
        if cf_key.0.is_null() {
            return None;
        }
        let val = CFDictionaryGetValue(dict, cf_key.0);
        if val.is_null() || CFGetTypeID(val) != CFDictionaryGetTypeID() {
            return None;
        }
        let mut rect = CGRectFFI {
            origin_x: 0.0,
            origin_y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        if CGRectMakeWithDictionaryRepresentation(val, &mut rect) {
            Some((rect.origin_x, rect.origin_y, rect.width, rect.height))
        } else {
            None
        }
    }

    fn all_screens() -> Vec<Retained<NSScreen>> {
        // SAFETY: `NSScreen.screens` returns an `NSArray<NSScreen>`; iterating via
        // `objectEnumerator` avoids Swift `_ContiguousArrayStorage` count encoding traps.
        unsafe {
            let screens: Retained<NSArray<NSScreen>> = msg_send_id![NSScreen::class(), screens];
            let enumerator: Retained<AnyObject> = msg_send_id![&*screens, objectEnumerator];
            let mut out = Vec::new();
            while let Some(screen) = msg_send_id![&*enumerator, nextObject] {
                out.push(screen);
            }
            out
        }
    }

    fn primary_height_points(screens: &[Retained<NSScreen>]) -> f64 {
        screens
            .first()
            .map(|s| s.frame().size.height)
            .filter(|h| *h > 0.0)
            .unwrap_or_else(|| {
                let cg_h = CGDisplay::main().bounds().size.height;
                if cg_h > 0.0 {
                    cg_h
                } else {
                    900.0
                }
            })
    }

    fn system_settings_pids() -> Vec<i32> {
        let mut pids = Vec::new();
        let Some(cls) = AnyClass::get("NSRunningApplication") else {
            return pids;
        };
        // SAFETY: Querying running apps by bundle identifier on macOS.
        unsafe {
            let bundle_id = NSString::from_str("com.apple.systempreferences");
            let apps: Retained<NSArray<AnyObject>> =
                msg_send_id![cls, runningApplicationsWithBundleIdentifier: &*bundle_id];
            let enumerator: Retained<AnyObject> = msg_send_id![&*apps, objectEnumerator];
            while let Some(app) = msg_send_id![&*enumerator, nextObject] {
                let app_obj: Retained<AnyObject> = app;
                let pid: i32 = msg_send![&*app_obj, processIdentifier];
                if pid > 0 {
                    pids.push(pid);
                }
            }
        }
        pids
    }

    pub fn find_system_settings_cocoa_rect() -> Option<(f64, f64, f64, f64)> {
        let screens = all_screens();
        let primary_h = primary_height_points(&screens);
        let settings_pids = system_settings_pids();

        // SAFETY: `CGWindowListCopyWindowInfo` returns a +1 retained CFArrayRef of window dictionaries.
        let list = CfOwned(unsafe {
            CGWindowListCopyWindowInfo(
                K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
                K_CG_NULL_WINDOW_ID,
            )
        });
        if list.0.is_null() {
            return None;
        }

        // SAFETY: Inspecting CFDictionary entries inside the CFArray returned by CoreGraphics.
        unsafe {
            let count = CFArrayGetCount(list.0);
            for idx in 0..count {
                let dict = CFArrayGetValueAtIndex(list.0, idx);
                if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
                    continue;
                }
                let layer = cf_dict_get_i64(dict, c"kCGWindowLayer".as_ptr()).unwrap_or(-1);
                if layer != 0 {
                    continue;
                }
                let Some((cg_x, cg_y, cg_w, cg_h)) =
                    cf_dict_get_rect(dict, c"kCGWindowBounds".as_ptr())
                else {
                    continue;
                };
                if cg_w < 380.0 || cg_h < 320.0 {
                    continue;
                }
                let owner_pid = cf_dict_get_i64(dict, c"kCGWindowOwnerPID".as_ptr())
                    .and_then(|p| i32::try_from(p).ok());
                let pid_match = owner_pid.is_some_and(|p| settings_pids.contains(&p));
                let name_match = cf_dict_get_string(dict, c"kCGWindowOwnerName".as_ptr())
                    .is_some_and(|name| {
                        matches!(
                            name.as_str(),
                            "System Settings"
                                | "系统设置"
                                | "System Preferences"
                                | "系统偏好设置"
                        )
                    });
                if pid_match || name_match {
                    let cocoa_y = primary_h - (cg_y + cg_h);
                    return Some((cg_x, cocoa_y, cg_w, cg_h));
                }
            }
        }
        None
    }

    pub fn current_draggable_app_bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok();
        let main_bundle = autoreleasepool(|_| -> Option<PathBuf> {
            let cls = AnyClass::get("NSBundle")?;
            // SAFETY: `NSBundle.mainBundle.bundlePath` returns the running bundle directory if packaged.
            unsafe {
                let bundle: Option<Retained<AnyObject>> = msg_send_id![cls, mainBundle];
                let bundle = bundle?;
                let path_ns: Retained<NSString> = msg_send_id![&*bundle, bundlePath];
                let s = path_ns.to_string();
                (!s.is_empty()).then(|| PathBuf::from(s))
            }
        });
        resolve_draggable_app_bundle(exe.as_deref(), main_bundle.as_deref())
    }

    fn create_blinky_icon_nsimage_36() -> Option<Retained<NSImage>> {
        const SIZE: usize = 72;
        let rgba = crate::tray::create_blinky_app_rgba(SIZE);
        // SAFETY: Allocating a 72x72 RGBA `NSBitmapImageRep` for crisp 2x Retina 36x36pt rendering.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                null_mut(),
                SIZE as NSInteger,
                SIZE as NSInteger,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                (SIZE * 4) as NSInteger,
                32,
            )
        }?;
        // SAFETY: Copying RGBA bytes into the owned bitmap buffer of matching byte length.
        unsafe {
            let dst = rep.bitmapData();
            if dst.is_null() {
                return None;
            }
            core::ptr::copy_nonoverlapping(rgba.as_ptr(), dst, rgba.len());
        }
        // SAFETY: Initializing `NSImage` at 36x36pt with the 72x72 representation.
        let img = unsafe {
            let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(36.0, 36.0));
            image.addRepresentation(&rep);
            image.setTemplate(false);
            image
        };
        Some(img)
    }

    unsafe fn snapshot_view_as_nsimage(
        view: &AnyObject,
        bounds: NSRect,
    ) -> Option<Retained<NSImage>> {
        let rep: Option<Retained<NSBitmapImageRep>> = msg_send_id![
            view,
            bitmapImageRepForCachingDisplayInRect: bounds
        ];
        let rep = rep?;
        let _: () = msg_send![
            view,
            cacheDisplayInRect: bounds,
            toBitmapImageRep: &*rep
        ];
        let img = NSImage::initWithSize(NSImage::alloc(), bounds.size);
        img.addRepresentation(&rep);
        Some(img)
    }

    struct PermCloseTargetIvars {
        proxy: EventLoopProxy<DesktopUiCmd>,
    }

    declare_class!(
        struct PermCloseTarget;

        // SAFETY: `NSObject` subclass on the main thread for the close button target/action.
        unsafe impl ClassType for PermCloseTarget {
            type Super = NSObject;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "IwrPermCloseTarget";
        }

        impl DeclaredClass for PermCloseTarget {
            type Ivars = PermCloseTargetIvars;
        }

        unsafe impl NSObjectProtocol for PermCloseTarget {}

        unsafe impl PermCloseTarget {
            #[method(onCloseClick:)]
            fn on_close_click(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = self
                        .ivars()
                        .proxy
                        .send_event(DesktopUiCmd::CloseMacosPermHelper);
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwrPermCloseTarget::onCloseClick:");
                }
            }
        }
    );

    impl PermCloseTarget {
        fn new(proxy: EventLoopProxy<DesktopUiCmd>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(PermCloseTargetIvars { proxy });
            // SAFETY: Initializing `NSObject` subclass on the main thread.
            unsafe { msg_send_id![super(this), init] }
        }
    }

    pub(crate) struct PermDragViewIvars {
        bundle_path: RefCell<String>,
        icon_image: Option<Retained<NSImage>>,
        drag_started: Cell<bool>,
        down_pt: Cell<(f64, f64)>,
        cursor_pushed: Cell<bool>,
    }

    declare_class!(
        pub(crate) struct PermDragView;

        // SAFETY: `NSView` subclass on the main thread implementing `NSDraggingSource` selectors.
        unsafe impl ClassType for PermDragView {
            type Super = NSView;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "IwrPermDragView";
        }

        impl DeclaredClass for PermDragView {
            type Ivars = PermDragViewIvars;
        }

        unsafe impl NSObjectProtocol for PermDragView {}

        unsafe impl PermDragView {
            #[method(acceptsFirstMouse:)]
            fn accepts_first_mouse(&self, _event: Option<&AnyObject>) -> Bool {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::YES))
                    .unwrap_or(Bool::NO)
            }

            #[method(hitTest:)]
            fn hit_test(&self, point: NSPoint) -> *mut AnyObject {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: `frame` returns the view's rect in superview coordinates on the main thread.
                    let frame: NSRect = unsafe { msg_send![self, frame] };
                    if point.x >= frame.origin.x
                        && point.x <= frame.origin.x + frame.size.width
                        && point.y >= frame.origin.y
                        && point.y <= frame.origin.y + frame.size.height
                    {
                        (self as *const Self as *mut Self).cast::<AnyObject>()
                    } else {
                        null_mut()
                    }
                }))
                .unwrap_or(null_mut())
            }

            #[method(resetCursorRects)]
            fn reset_cursor_rects(&self) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: Setting `openHandCursor` over `self.bounds` during AppKit cursor rect reset.
                    unsafe {
                        let bounds: NSRect = msg_send![self, bounds];
                        if let Some(cursor_cls) = AnyClass::get("NSCursor") {
                            let cursor: Retained<AnyObject> =
                                msg_send_id![cursor_cls, openHandCursor];
                            let _: () = msg_send![self, addCursorRect: bounds, cursor: &*cursor];
                        }
                    }
                }));
            }

            #[method(drawRect:)]
            fn draw_rect(&self, _dirty_rect: NSRect) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: All AppKit drawing calls execute on the main thread inside `drawRect:`.
                    unsafe {
                        let bounds: NSRect = msg_send![self, bounds];
                        let is_dark = {
                            let eff: Retained<AnyObject> = msg_send_id![self, effectiveAppearance];
                            let name: Retained<NSString> = msg_send_id![&*eff, name];
                            name.to_string().contains("Dark")
                        };

                        let card_rect = NSRect::new(
                            NSPoint::new(bounds.origin.x + 0.5, bounds.origin.y + 0.5),
                            NSSize::new(
                                (bounds.size.width - 1.0).max(1.0),
                                (bounds.size.height - 1.0).max(1.0),
                            ),
                        );
                        if let Some(bezier_cls) = AnyClass::get("NSBezierPath") {
                            let card_path: Retained<AnyObject> = msg_send_id![
                                bezier_cls,
                                bezierPathWithRoundedRect: card_rect,
                                xRadius: 13.0f64,
                                yRadius: 13.0f64
                            ];
                            let fill = if is_dark {
                                NSColor::colorWithSRGBRed_green_blue_alpha(0.22, 0.22, 0.25, 0.96)
                            } else {
                                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.96)
                            };
                            let _: () = msg_send![&*fill, setFill];
                            let _: () = msg_send![&*card_path, fill];

                            let stroke = if is_dark {
                                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14)
                            } else {
                                NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.08)
                            };
                            let _: () = msg_send![&*stroke, setStroke];
                            let _: () = msg_send![&*card_path, setLineWidth: 1.0f64];
                            let _: () = msg_send![&*card_path, stroke];
                        }

                        if let Some(ref icon) = self.ivars().icon_image {
                            let icon_rect =
                                NSRect::new(NSPoint::new(12.0, 9.0), NSSize::new(36.0, 36.0));
                            let zero_rect =
                                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
                            let _: () = msg_send![
                                &**icon,
                                drawInRect: icon_rect,
                                fromRect: zero_rect,
                                operation: 2usize,
                                fraction: 1.0f64
                            ];
                        }

                        if let (Some(font_cls), Some(dict_cls)) =
                            (AnyClass::get("NSFont"), AnyClass::get("NSMutableDictionary"))
                        {
                            let title_font: Retained<AnyObject> = msg_send_id![
                                font_cls,
                                systemFontOfSize: 15.0f64,
                                weight: 0.30f64
                            ];
                            let title_color = NSColor::labelColor();
                            let title_attrs: Retained<AnyObject> =
                                msg_send_id![dict_cls, dictionaryWithCapacity: 2usize];
                            let _: () = msg_send![
                                &*title_attrs,
                                setObject: &*title_font,
                                forKey: NSFontAttributeName
                            ];
                            let _: () = msg_send![
                                &*title_attrs,
                                setObject: &*title_color,
                                forKey: NSForegroundColorAttributeName
                            ];
                            let title_str = NSString::from_str("iwRemote");
                            let title_rect =
                                NSRect::new(NSPoint::new(58.0, 16.0), NSSize::new(180.0, 22.0));
                            let _: () = msg_send![
                                &*title_str,
                                drawInRect: title_rect,
                                withAttributes: &*title_attrs
                            ];

                            if let Some(bezier_cls) = AnyClass::get("NSBezierPath") {
                                let badge_rect = NSRect::new(
                                    NSPoint::new(260.0, 14.0),
                                    NSSize::new(96.0, 26.0),
                                );
                                let badge_path: Retained<AnyObject> = msg_send_id![
                                    bezier_cls,
                                    bezierPathWithRoundedRect: badge_rect,
                                    xRadius: 8.0f64,
                                    yRadius: 8.0f64
                                ];
                                let badge_fill = if is_dark {
                                    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.10)
                                } else {
                                    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.055)
                                };
                                let _: () = msg_send![&*badge_fill, setFill];
                                let _: () = msg_send![&*badge_path, fill];
                            }

                            let badge_font: Retained<AnyObject> = msg_send_id![
                                font_cls,
                                systemFontOfSize: 12.0f64,
                                weight: 0.23f64
                            ];
                            let badge_color = NSColor::secondaryLabelColor();
                            let badge_attrs: Retained<AnyObject> =
                                msg_send_id![dict_cls, dictionaryWithCapacity: 2usize];
                            let _: () = msg_send![
                                &*badge_attrs,
                                setObject: &*badge_font,
                                forKey: NSFontAttributeName
                            ];
                            let _: () = msg_send![
                                &*badge_attrs,
                                setObject: &*badge_color,
                                forKey: NSForegroundColorAttributeName
                            ];
                            let badge_str = NSString::from_str("↑ 拖入列表");
                            let badge_text_rect =
                                NSRect::new(NSPoint::new(272.0, 18.0), NSSize::new(76.0, 18.0));
                            let _: () = msg_send![
                                &*badge_str,
                                drawInRect: badge_text_rect,
                                withAttributes: &*badge_attrs
                            ];
                        }
                    }
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwrPermDragView::drawRect:");
                }
            }

            #[method(mouseDown:)]
            fn mouse_down(&self, event: &NSEvent) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // SAFETY: `event.locationInWindow` and `NSCursor` operations run on the main thread.
                    unsafe {
                        let loc = event.locationInWindow();
                        self.ivars().down_pt.set((loc.x, loc.y));
                        self.ivars().drag_started.set(false);
                        if !self.ivars().cursor_pushed.replace(true) {
                            if let Some(cursor_cls) = AnyClass::get("NSCursor") {
                                let cursor: Retained<AnyObject> =
                                    msg_send_id![cursor_cls, closedHandCursor];
                                let _: () = msg_send![&*cursor, push];
                            }
                        }
                    }
                }));
            }

            #[method(mouseUp:)]
            fn mouse_up(&self, _event: &NSEvent) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.ivars().drag_started.set(false);
                    if self.ivars().cursor_pushed.replace(false) {
                        // SAFETY: Balancing `NSCursor push` from `mouseDown:`.
                        unsafe {
                            if let Some(cursor_cls) = AnyClass::get("NSCursor") {
                                let _: () = msg_send![cursor_cls, pop];
                            }
                        }
                    }
                }));
            }

            #[method(mouseDragged:)]
            fn mouse_dragged(&self, event: &NSEvent) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if self.ivars().drag_started.get() {
                        return;
                    }
                    let Ok(bundle_borrow) = self.ivars().bundle_path.try_borrow() else {
                        return;
                    };
                    let bundle_path = bundle_borrow.clone();
                    drop(bundle_borrow);
                    if bundle_path.is_empty() {
                        return;
                    }
                    self.ivars().drag_started.set(true);

                    // SAFETY: Constructing `NSURL`, `NSDraggingItem`, snapshot image, and starting
                    // AppKit's `NSDraggingSession` on the main thread.
                    unsafe {
                        let (Some(url_cls), Some(item_cls), Some(arr_cls)) = (
                            AnyClass::get("NSURL"),
                            AnyClass::get("NSDraggingItem"),
                            AnyClass::get("NSArray"),
                        ) else {
                            self.ivars().drag_started.set(false);
                            return;
                        };

                        let ns_path = NSString::from_str(&bundle_path);
                        let file_url: Retained<AnyObject> = msg_send_id![
                            url_cls,
                            fileURLWithPath: &*ns_path,
                            isDirectory: Bool::YES
                        ];

                        let item_alloc: Allocated<AnyObject> = msg_send_id![item_cls, alloc];
                        let item: Retained<AnyObject> = msg_send_id![
                            item_alloc,
                            initWithPasteboardWriter: &*file_url
                        ];

                        let bounds: NSRect = msg_send![self, bounds];
                        let self_obj: &AnyObject = &*(self as *const Self).cast::<AnyObject>();
                        if let Some(snapshot) = snapshot_view_as_nsimage(self_obj, bounds) {
                            let _: () =
                                msg_send![&*item, setDraggingFrame: bounds, contents: &*snapshot];
                        }

                        let items: Retained<AnyObject> =
                            msg_send_id![arr_cls, arrayWithObject: &*item];
                        let session: Option<Retained<AnyObject>> = msg_send_id![
                            self,
                            beginDraggingSessionWithItems: &*items,
                            event: event,
                            source: self
                        ];
                        if let Some(session) = session {
                            let _: () = msg_send![
                                &*session,
                                setAnimatesToStartingPositionsOnCancelOrFail: Bool::YES
                            ];
                        } else {
                            self.ivars().drag_started.set(false);
                            if self.ivars().cursor_pushed.replace(false) {
                                if let Some(cursor_cls) = AnyClass::get("NSCursor") {
                                    let _: () = msg_send![cursor_cls, pop];
                                }
                            }
                        }
                    }
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwrPermDragView::mouseDragged:");
                }
            }

            #[method(draggingSession:sourceOperationMaskForDraggingContext:)]
            fn dragging_source_mask(&self, _session: &AnyObject, context: NSInteger) -> NSUInteger {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if context == 0 {
                        NSUInteger::MAX
                    } else {
                        0
                    }
                }))
                .unwrap_or(0)
            }

            #[method(draggingSession:endedAtPoint:operation:)]
            fn dragging_ended(&self, _session: &AnyObject, _pt: NSPoint, _op: NSUInteger) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.ivars().drag_started.set(false);
                    if self.ivars().cursor_pushed.replace(false) {
                        // SAFETY: Balancing `NSCursor push` when drag session completes.
                        unsafe {
                            if let Some(cursor_cls) = AnyClass::get("NSCursor") {
                                let _: () = msg_send![cursor_cls, pop];
                            }
                        }
                    }
                }));
            }
        }
    );

    impl PermDragView {
        pub fn new(frame: NSRect, bundle_path: String, mtm: MainThreadMarker) -> Retained<Self> {
            let icon_image = create_blinky_icon_nsimage_36();
            let this = mtm.alloc().set_ivars(PermDragViewIvars {
                bundle_path: RefCell::new(bundle_path),
                icon_image,
                drag_started: Cell::new(false),
                down_pt: Cell::new((0.0, 0.0)),
                cursor_pushed: Cell::new(false),
            });
            // SAFETY: Initializing `NSView` subclass with `initWithFrame:` on the main thread.
            unsafe { msg_send_id![super(this), initWithFrame: frame] }
        }

        fn set_bundle_path(&self, path: String) {
            if let Ok(mut slot) = self.ivars().bundle_path.try_borrow_mut() {
                *slot = path;
            }
        }
    }

    struct PermHelperState {
        panel: Retained<NSWindow>,
        title_label: Retained<AnyObject>,
        drag_view: Retained<PermDragView>,
        _close_target: Retained<PermCloseTarget>,
        seen_settings_ticks: u32,
    }

    thread_local! {
        static PERM_HELPER: RefCell<Option<PermHelperState>> = const { RefCell::new(None) };
    }

    fn resolve_visible_frame_for_rect(
        screens: &[Retained<NSScreen>],
        settings_rect: Option<(f64, f64, f64, f64)>,
    ) -> (f64, f64, f64, f64) {
        let target = if let Some((sx, sy, sw, sh)) = settings_rect {
            let cx = sx + sw * 0.5;
            let cy = sy + sh * 0.5;
            screens
                .iter()
                .find(|s| {
                    let f = s.frame();
                    cx >= f.origin.x
                        && cx <= f.origin.x + f.size.width
                        && cy >= f.origin.y
                        && cy <= f.origin.y + f.size.height
                })
                .or_else(|| screens.first())
        } else {
            screens.first()
        };

        if let Some(screen) = target {
            let v = screen.visibleFrame();
            (v.origin.x, v.origin.y, v.size.width, v.size.height)
        } else {
            (0.0, 0.0, 1440.0, 900.0)
        }
    }

    fn build_panel(
        kind: MacosPermKind,
        chained: bool,
        bundle_path: String,
        proxy: &EventLoopProxy<DesktopUiCmd>,
        mtm: MainThreadMarker,
    ) -> Option<PermHelperState> {
        let panel_cls = AnyClass::get("NSPanel")?;
        let vev_cls = AnyClass::get("NSVisualEffectView")?;
        let tf_cls = AnyClass::get("NSTextField")?;
        let font_cls = AnyClass::get("NSFont")?;

        let screens = all_screens();
        let settings_rect = find_system_settings_cocoa_rect();
        let vis = resolve_visible_frame_for_rect(&screens, settings_rect);
        let (ox, oy) = compute_perm_helper_origin_cocoa((PANEL_W, PANEL_H), settings_rect, vis);

        // SAFETY: Creating and configuring `NSPanel`, `NSVisualEffectView`, `NSButton`,
        // `NSTextField`, and `PermDragView` on the verified main thread.
        unsafe {
            let style_mask: NSUInteger = 1 << 7; // NSWindowStyleMaskBorderless (0) | NSWindowStyleMaskNonactivatingPanel (128)
            let backing: NSUInteger = 2; // NSBackingStoreBuffered
            let rect = NSRect::new(NSPoint::new(ox, oy), NSSize::new(PANEL_W, PANEL_H));
            let panel_alloc: Allocated<NSWindow> = msg_send_id![panel_cls, alloc];
            let panel: Retained<NSWindow> = msg_send_id![
                panel_alloc,
                initWithContentRect: rect,
                styleMask: style_mask,
                backing: backing,
                defer: Bool::NO
            ];

            let _: () = msg_send![&*panel, setFloatingPanel: Bool::YES];
            let _: () = msg_send![&*panel, setBecomesKeyOnlyIfNeeded: Bool::YES];
            let _: () = msg_send![&*panel, setHidesOnDeactivate: Bool::NO];
            let _: () = msg_send![&*panel, setReleasedWhenClosed: Bool::NO];
            panel.setOpaque(false);
            panel.setHasShadow(true);
            let clear = NSColor::clearColor();
            panel.setBackgroundColor(Some(&clear));
            panel.setLevel(5);
            let _: () = msg_send![&*panel, setMovableByWindowBackground: Bool::NO];
            panel.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            );

            let vev_alloc: Allocated<NSView> = msg_send_id![vev_cls, alloc];
            let vev: Retained<NSView> = msg_send_id![
                vev_alloc,
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PANEL_W, PANEL_H))
            ];
            let _: () = msg_send![&*vev, setMaterial: 6isize];
            let _: () = msg_send![&*vev, setBlendingMode: 0isize];
            let _: () = msg_send![&*vev, setState: 1isize];
            vev.setWantsLayer(true);
            let layer: Option<Retained<AnyObject>> = msg_send_id![&*vev, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&*layer, setCornerRadius: 18.0f64];
                let _: () = msg_send![&*layer, setMasksToBounds: Bool::YES];
                let _: () = msg_send![&*layer, setBorderWidth: 1.0f64];
                let border_ns =
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.5, 0.5, 0.54, 0.22);
                let cg_border: *const c_void = msg_send![&*border_ns, CGColor];
                let _: () = msg_send![&*layer, setBorderColor: cg_border];
            }

            let close_target = PermCloseTarget::new(proxy.clone(), mtm);
            let close_target_obj: &AnyObject =
                &*(Retained::as_ptr(&close_target).cast::<AnyObject>());
            let close_btn = NSButton::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(12.0, 74.0), NSSize::new(24.0, 24.0)),
            );
            close_btn.setTitle(&NSString::from_str("✕"));
            close_btn.setBordered(false);
            let btn_font: Retained<AnyObject> = msg_send_id![
                font_cls,
                systemFontOfSize: 13.0f64,
                weight: 0.23f64
            ];
            let _: () = msg_send![&*close_btn, setFont: &*btn_font];
            close_btn.setTarget(Some(close_target_obj));
            close_btn.setAction(Some(sel!(onCloseClick:)));
            let _: () = msg_send![&*vev, addSubview: &*close_btn];

            let ns_title = NSString::from_str(kind.header_text(chained));
            let label: Retained<AnyObject> = msg_send_id![tf_cls, labelWithString: &*ns_title];
            let label_frame = NSRect::new(NSPoint::new(38.0, 75.0), NSSize::new(344.0, 22.0));
            let _: () = msg_send![&*label, setFrame: label_frame];
            let title_font: Retained<AnyObject> = msg_send_id![
                font_cls,
                systemFontOfSize: 13.0f64,
                weight: 0.23f64
            ];
            let _: () = msg_send![&*label, setFont: &*title_font];
            let label_color = NSColor::labelColor();
            let _: () = msg_send![&*label, setTextColor: &*label_color];
            let cell: Option<Retained<AnyObject>> = msg_send_id![&*label, cell];
            if let Some(cell) = cell {
                let _: () = msg_send![&*cell, setLineBreakMode: 4usize];
            }
            let _: () = msg_send![&*vev, addSubview: &*label];

            let drag_view = PermDragView::new(
                NSRect::new(NSPoint::new(14.0, 12.0), NSSize::new(368.0, 54.0)),
                bundle_path,
                mtm,
            );
            let _: () = msg_send![&*vev, addSubview: &*drag_view];

            panel.setContentView(Some(&vev));
            panel.orderFrontRegardless();
            panel.invalidateShadow();

            Some(PermHelperState {
                panel,
                title_label: label,
                drag_view,
                _close_target: close_target,
                seen_settings_ticks: u32::from(settings_rect.is_some()),
            })
        }
    }

    pub fn show_perm_helper(
        kind: MacosPermKind,
        chained: bool,
        proxy: &EventLoopProxy<DesktopUiCmd>,
    ) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(bundle) = current_draggable_app_bundle() else {
            return;
        };
        let bundle_path = bundle.to_string_lossy().into_owned();

        autoreleasepool(|_| {
            PERM_HELPER.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(ref mut state) = *borrow {
                    state.drag_view.set_bundle_path(bundle_path);
                    let ns_title = NSString::from_str(kind.header_text(chained));
                    // SAFETY: Updating label text, frame position, and ordering front on main thread.
                    unsafe {
                        let _: () = msg_send![&*state.title_label, setStringValue: &*ns_title];
                        let screens = all_screens();
                        let settings_rect = find_system_settings_cocoa_rect();
                        if settings_rect.is_some() {
                            state.seen_settings_ticks = state.seen_settings_ticks.saturating_add(1);
                        }
                        let vis = resolve_visible_frame_for_rect(&screens, settings_rect);
                        let (ox, oy) = compute_perm_helper_origin_cocoa(
                            (PANEL_W, PANEL_H),
                            settings_rect,
                            vis,
                        );
                        let _: () =
                            msg_send![&*state.panel, setFrameOrigin: NSPoint::new(ox, oy)];
                        state.panel.orderFrontRegardless();
                    }
                } else {
                    *borrow = build_panel(kind, chained, bundle_path, proxy, mtm);
                }
            });
        });
    }

    /// Re-anchors the floating helper card to `System Settings` on the main thread.
    /// Returns `false` if the helper was closed (e.g. `System Settings` was seen open and then closed).
    pub fn sync_perm_helper() -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        autoreleasepool(|_| {
            PERM_HELPER.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return false;
                };
                let Some(ref mut state) = *borrow else {
                    return false;
                };
                let settings_rect = find_system_settings_cocoa_rect();
                if let Some(rect) = settings_rect {
                    state.seen_settings_ticks = state.seen_settings_ticks.saturating_add(1);
                    let screens = all_screens();
                    let vis = resolve_visible_frame_for_rect(&screens, Some(rect));
                    let (ox, oy) = compute_perm_helper_origin_cocoa(
                        (PANEL_W, PANEL_H),
                        Some(rect),
                        vis,
                    );
                    // SAFETY: Repositioning the live `NSPanel` on the main thread.
                    unsafe {
                        let _: () =
                            msg_send![&*state.panel, setFrameOrigin: NSPoint::new(ox, oy)];
                    }
                    true
                } else if state.seen_settings_ticks >= 3 {
                    // SAFETY: Closing the live `NSPanel` on the main thread when System Settings closes.
                    unsafe {
                        let _: () = msg_send![&*state.panel, close];
                    }
                    *borrow = None;
                    false
                } else {
                    true
                }
            })
        })
    }

    pub fn close_perm_helper() {
        if MainThreadMarker::new().is_none() {
            return;
        }
        autoreleasepool(|_| {
            PERM_HELPER.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut() {
                    if let Some(state) = borrow.take() {
                        // SAFETY: Closing the live `NSPanel` on the main thread.
                        unsafe {
                            let _: () = msg_send![&*state.panel, close];
                        }
                    }
                }
            });
        });
    }
}

#[cfg(target_os = "macos")]
pub use macos_impl::{
    close_perm_helper, current_draggable_app_bundle, find_system_settings_cocoa_rect,
    show_perm_helper, sync_perm_helper,
};
#[cfg(all(target_os = "macos", test))]
pub(crate) use macos_impl::PermDragView;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "iwr-macos-perm-helper-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn perm_kind_headers_and_settings_urls_are_exact() {
        assert_eq!(
            MacosPermKind::Screen.header_text(false),
            "将 iwRemote 拖入上方列表以允许屏幕录制"
        );
        assert_eq!(
            MacosPermKind::Screen.header_text(true),
            "✓ 辅助功能已就绪 · 请拖入上方列表以允许屏幕录制"
        );
        assert_eq!(
            MacosPermKind::Accessibility.header_text(false),
            "将 iwRemote 拖入上方列表以允许辅助功能控制"
        );
        assert_eq!(
            MacosPermKind::Accessibility.header_text(true),
            "✓ 录屏权限已开启 · 请继续拖入列表以允许辅助功能"
        );
        assert_eq!(
            MacosPermKind::Screen.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        );
        assert_eq!(
            MacosPermKind::Accessibility.settings_url(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
    }

    #[test]
    fn compute_perm_helper_origin_cocoa_anchors_and_clamps_across_displays() {
        let panel = (396.0, 110.0);
        let primary_vis = (0.0, 68.0, 1512.0, 876.0);

        // 1. Anchored cleanly at bottom-right inside System Settings window
        let settings = Some((300.0, 180.0, 720.0, 620.0));
        let (x, y) = compute_perm_helper_origin_cocoa(panel, settings, primary_vis);
        assert_eq!(x, 300.0 + 720.0 - 396.0 - 16.0);
        assert_eq!(y, 180.0 + 14.0);

        // 2. Clamped when System Settings is partially off-screen / under Dock on secondary monitor
        let secondary_vis = (-1920.0, 40.0, 1920.0, 1015.0);
        let offscreen_settings = Some((-180.0, 10.0, 720.0, 600.0));
        let (sx, sy) = compute_perm_helper_origin_cocoa(panel, offscreen_settings, secondary_vis);
        assert_eq!(sx, -1920.0 + 1920.0 - 396.0 - 8.0);
        assert_eq!(sy, 40.0 + 8.0);

        // 3. Left-edge clamp when System Settings is pushed far left
        let far_left = Some((-2200.0, 300.0, 420.0, 500.0));
        let (lx, ly) = compute_perm_helper_origin_cocoa(panel, far_left, secondary_vis);
        assert_eq!(lx, -1920.0 + 8.0);
        assert_eq!(ly, 314.0);

        // 4. Fallback placement when System Settings window rect is None
        let (fx, fy) = compute_perm_helper_origin_cocoa(panel, None, primary_vis);
        let expected_fx: f64 = (0.0_f64 + (1512.0 - 396.0) * 0.58).clamp(8.0, 1512.0 - 396.0 - 8.0);
        let expected_fy: f64 =
            (68.0_f64 + (876.0_f64 * 0.22).max(48.0)).clamp(76.0, 68.0 + 876.0 - 110.0 - 8.0);
        assert!((fx - expected_fx).abs() < 1e-6);
        assert!((fy - expected_fy).abs() < 1e-6);
    }

    #[test]
    fn resolve_draggable_app_bundle_handles_packaged_sibling_and_missing_cases() {
        let root = temp_test_dir("resolve-bundle");

        // 1. Inside .app/Contents/MacOS/iwRemote
        let app1 = root.join("iwRemote.app");
        let exe1 = app1.join("Contents/MacOS/iwRemote");
        fs::create_dir_all(exe1.parent().unwrap()).unwrap();
        fs::write(app1.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(&exe1, "").unwrap();
        assert_eq!(
            resolve_draggable_app_bundle(Some(&exe1), None),
            Some(app1.clone())
        );

        // 2. Sibling iwRemote.app next to standalone binary (e.g. target/release/iwRemote)
        let standalone_dir = root.join("release");
        let sibling_app = standalone_dir.join("iwRemote.app");
        let exe2 = standalone_dir.join("iwRemote");
        fs::create_dir_all(sibling_app.join("Contents")).unwrap();
        fs::write(sibling_app.join("Contents/Info.plist"), "<plist/>").unwrap();
        fs::write(&exe2, "").unwrap();
        assert_eq!(
            resolve_draggable_app_bundle(Some(&exe2), None),
            Some(sibling_app)
        );

        // 3. Missing .app in exe tree (unless /Applications/iwRemote.app exists on host)
        let bare_dir = root.join("bare");
        let exe3 = bare_dir.join("iwRemote");
        fs::create_dir_all(&bare_dir).unwrap();
        fs::write(&exe3, "").unwrap();
        let resolved_bare = resolve_draggable_app_bundle(Some(&exe3), None);
        if Path::new("/Applications/iwRemote.app/Contents/Info.plist").exists() {
            assert_eq!(resolved_bare, Some(PathBuf::from("/Applications/iwRemote.app")));
        } else {
            assert_eq!(resolved_bare, None);
        }

        // 4. Explicit main_bundle_path takes precedence
        assert_eq!(
            resolve_draggable_app_bundle(Some(&exe3), Some(&app1)),
            Some(app1)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn objc_perm_drag_view_class_and_file_url_are_valid() {
        use objc2::rc::autoreleasepool;
        use objc2::runtime::{AnyClass, AnyObject, Bool};
        use objc2::{msg_send_id, sel, ClassType};
        use objc2_foundation::NSString;

        autoreleasepool(|_| {
            let cls = PermDragView::class();
            assert!(cls.instance_method(sel!(acceptsFirstMouse:)).is_some());
            assert!(cls.instance_method(sel!(mouseDown:)).is_some());
            assert!(cls.instance_method(sel!(mouseDragged:)).is_some());
            assert!(cls
                .instance_method(sel!(draggingSession:sourceOperationMaskForDraggingContext:))
                .is_some());

            let url_cls = AnyClass::get("NSURL").expect("NSURL class must exist");
            let ns_path = NSString::from_str("/Applications/iwRemote.app");
            // SAFETY: Calling `NSURL::fileURLWithPath:isDirectory:` with a valid NSString path.
            let url: objc2::rc::Retained<AnyObject> = unsafe {
                msg_send_id![url_cls, fileURLWithPath: &*ns_path, isDirectory: Bool::YES]
            };
            let abs: objc2::rc::Retained<NSString> = unsafe { msg_send_id![&*url, absoluteString] };
            let abs_str = abs.to_string();
            assert!(abs_str.starts_with("file:///"), "expected file:// URL, got {abs_str}");
            assert!(abs_str.contains("iwRemote.app"), "expected iwRemote.app in {abs_str}");
        });
    }
}
