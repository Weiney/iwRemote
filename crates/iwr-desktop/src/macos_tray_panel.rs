use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{declare_class, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_app_kit::{
    NSAppearanceCustomization, NSBackingStoreType, NSColor, NSPanel, NSPopUpMenuWindowLevel,
    NSResponder, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
use tao::dpi::LogicalSize;
use tao::platform::macos::WindowExtMacOS;
use tao::window::Window;

use crate::store::ThemeSetting;
use crate::windows::{
    macos_compute_tray_top_left, macos_query_popover_state_for_rect, macos_resolve_appearance,
    MacosPopoverState,
};

pub struct IwRemoteTrayPanelIvars {}

declare_class!(
    pub struct IwRemoteTrayPanel;

    // SAFETY: `NSPanel` is `MainThreadOnly` with no extra Rust invariants or manual `Drop`.
    unsafe impl ClassType for IwRemoteTrayPanel {
        #[inherits(NSWindow, NSResponder, NSObject)]
        type Super = NSPanel;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "IwRemoteTrayPanel";
    }

    impl DeclaredClass for IwRemoteTrayPanel {
        type Ivars = IwRemoteTrayPanelIvars;
    }

    unsafe impl NSObjectProtocol for IwRemoteTrayPanel {}

    unsafe impl IwRemoteTrayPanel {
        #[method(canBecomeKeyWindow)]
        fn can_become_key_window(&self) -> Bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::YES)).unwrap_or(Bool::NO)
        }

        #[method(canBecomeMainWindow)]
        fn can_become_main_window(&self) -> Bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Bool::NO)).unwrap_or(Bool::NO)
        }
    }
);

pub(crate) fn tray_panel_style_mask() -> NSWindowStyleMask {
    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel
}

pub(crate) fn tray_panel_collection_behavior() -> NSWindowCollectionBehavior {
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Transient
        | NSWindowCollectionBehavior::IgnoresCycle
}

impl IwRemoteTrayPanel {
    fn new(rect: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(IwRemoteTrayPanelIvars {});
        // SAFETY: Initializing `IwRemoteTrayPanel` (`NSPanel` subclass) on main thread.
        let panel: Retained<Self> = unsafe {
            msg_send_id![
                super(this),
                initWithContentRect: rect,
                styleMask: tray_panel_style_mask(),
                backing: NSBackingStoreType::NSBackingStoreBuffered,
                defer: Bool::NO
            ]
        };
        panel.setMovableByWindowBackground(false);
        panel.setOpaque(false);
        // SAFETY: `NSColor::clearColor` is a standard AppKit class getter on main thread.
        panel.setBackgroundColor(Some(&*unsafe { NSColor::clearColor() }));
        panel.setHasShadow(true);
        // SAFETY: Configuring `NSPanel` lifecycle and key behavior on main thread.
        unsafe {
            panel.setReleasedWhenClosed(false);
            panel.setBecomesKeyOnlyIfNeeded(false);
            panel.setWorksWhenModal(true);
        }
        configure_panel_properties(&panel);
        panel
    }
}

fn configure_panel_properties(panel: &IwRemoteTrayPanel) {
    // SAFETY: `setFloatingPanel(true)` resets level to `NSFloatingWindowLevel` (3), so
    // `setLevel(NSPopUpMenuWindowLevel)` MUST run afterward.
    unsafe {
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setCollectionBehavior(tray_panel_collection_behavior());
    }
    panel.setLevel(NSPopUpMenuWindowLevel);
    // SAFETY: `panel.level()` reads the AppKit window level on the verified main thread.
    debug_assert_eq!(unsafe { panel.level() }, NSPopUpMenuWindowLevel);
}

fn first_subview(parent: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: `subviews` returns an `NSArray<NSView>`; `objectEnumerator` avoids `count` traps.
    unsafe {
        let enumerator: Retained<AnyObject> = msg_send_id![&*parent.subviews(), objectEnumerator];
        msg_send_id![&*enumerator, nextObject]
    }
}

fn ensure_webview_first_responder(panel: &IwRemoteTrayPanel, webview_view: Option<&NSView>) {
    let Some(wv) = webview_view else { return };
    let needs_wv = panel.firstResponder().is_none_or(|resp| {
        let panel_ptr = (panel as *const IwRemoteTrayPanel).cast::<AnyObject>();
        Retained::as_ptr(&resp).cast::<AnyObject>() == panel_ptr
    });
    if needs_wv && !panel.makeFirstResponder(Some(wv)) {
        eprintln!("iwRemote: tray panel could not assign WKWebView as firstResponder");
    }
}

fn apply_appearance(panel: &IwRemoteTrayPanel, theme: ThemeSetting) {
    // SAFETY: `NSPanel` conforms to `NSAppearanceCustomization`; invoked on main thread.
    unsafe { panel.setAppearance(macos_resolve_appearance(theme, false).as_deref()) };
}

struct TrayPanelHost {
    panel: Retained<IwRemoteTrayPanel>,
    webview_view: Option<Retained<NSView>>,
}

thread_local! {
    static TRAY_PANEL: RefCell<Option<TrayPanelHost>> = const { RefCell::new(None) };
}

fn with_panel<R>(f: impl FnOnce(&TrayPanelHost) -> R) -> Option<R> {
    TRAY_PANEL.with(|cell| cell.try_borrow().ok()?.as_ref().map(f))
}

fn attach_inner(window: &Window, size: LogicalSize<f64>, theme: ThemeSetting) -> Option<()> {
    let mtm = MainThreadMarker::new()?;
    let ptr = window.ns_window().cast::<NSWindow>();
    // SAFETY: Checked non-null before dereferencing; belongs to `window` on verified main thread.
    let tao_ns_win = unsafe { (!ptr.is_null()).then(|| &*ptr) }?;
    let wry_parent_view = tao_ns_win.contentView()?;
    // SAFETY: Placeholder `NSView` keeps `tao`'s hidden `NSWindow` contentView non-null.
    let dummy_view = unsafe { NSView::initWithFrame(mtm.alloc(), NSRect::ZERO) };
    tao_ns_win.setContentView(Some(&dummy_view));
    tao_ns_win.orderOut(None);

    let rect = NSRect::new(NSPoint::ZERO, NSSize::new(size.width, size.height));
    // SAFETY: Resizing `WryWebViewParent` to match tray panel bounds on main thread.
    unsafe { wry_parent_view.setFrame(rect) };
    let webview_view = first_subview(&wry_parent_view);
    if let Some(wv) = webview_view.as_deref() {
        // SAFETY: Resizing `WryWebView` subview to match panel content bounds on main thread.
        unsafe { wv.setFrame(rect) };
    }

    let panel = IwRemoteTrayPanel::new(rect, mtm);
    panel.setContentView(Some(&wry_parent_view));
    ensure_webview_first_responder(&panel, webview_view.as_deref());
    apply_appearance(&panel, theme);
    panel.orderOut(None);

    let host = TrayPanelHost {
        panel,
        webview_view,
    };
    TRAY_PANEL.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        *slot = Some(host);
        Some(())
    })
}

pub(crate) fn attach_tray_window(
    window: &Window,
    size: LogicalSize<f64>,
    theme: ThemeSetting,
) -> bool {
    if attach_inner(window, size, theme).is_some() {
        true
    } else {
        eprintln!("iwRemote: failed to attach tray window to non-activating NSPanel");
        false
    }
}

pub(crate) fn has_tray_panel() -> bool {
    with_panel(|_| true).unwrap_or(false)
}

pub(crate) fn show_tray_panel(theme: ThemeSetting, size: LogicalSize<f64>) -> bool {
    with_panel(|host| {
        let panel = &host.panel;
        let rect = NSRect::new(NSPoint::ZERO, NSSize::new(size.width, size.height));
        apply_appearance(panel, theme);
        configure_panel_properties(panel);
        panel.setContentSize(rect.size);
        if let Some(wv) = host.webview_view.as_deref() {
            // SAFETY: Synchronizing `WryWebView` subview bounds with panel content size on main thread.
            unsafe { wv.setFrame(rect) };
        }
        let top_left =
            macos_compute_tray_top_left(size.width, size.height).map(|(x, y)| NSPoint::new(x, y));
        if let Some(pt) = top_left {
            panel.setFrameTopLeftPoint(pt);
        }
        panel.makeKeyAndOrderFront(None);
        // SAFETY: Ordering non-activating `NSPanel` frontmost over any active Space on main thread.
        unsafe { panel.orderFrontRegardless() };
        ensure_webview_first_responder(panel, host.webview_view.as_deref());
        if let Some(pt) = top_left {
            panel.setFrameTopLeftPoint(pt);
        }
        // SAFETY: Recomputing window shadow after positioning and ordering on main thread.
        unsafe { panel.invalidateShadow() };
        panel.isKeyWindow()
    })
    .unwrap_or(false)
}

pub(crate) fn is_tray_panel_visible() -> bool {
    with_panel(|h| h.panel.isVisible()).unwrap_or(false)
}

pub(crate) fn hide_tray_panel() {
    TRAY_PANEL.with(|c| {
        if let Ok(borrow) = c.try_borrow() {
            if let Some(h) = borrow.as_ref() {
                h.panel.orderOut(None);
            }
        }
    });
}

pub(crate) fn apply_tray_panel_appearance(theme: ThemeSetting) {
    TRAY_PANEL.with(|c| {
        if let Ok(borrow) = c.try_borrow() {
            if let Some(h) = borrow.as_ref() {
                apply_appearance(&h.panel, theme);
            }
        }
    });
}

pub(crate) fn query_tray_panel_state() -> Option<MacosPopoverState> {
    with_panel(|h| {
        let f = h.panel.frame();
        macos_query_popover_state_for_rect(
            h.panel.isKeyWindow(),
            (f.origin.x, f.origin.y, f.size.width, f.size.height),
        )
    })
    .flatten()
}

pub(crate) fn destroy_tray_panel() {
    if let Some(host) = TRAY_PANEL.with(|cell| cell.try_borrow_mut().ok().and_then(|mut s| s.take()))
    {
        host.panel.orderOut(None);
        host.panel.setContentView(None);
    }
}
