use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{msg_send, msg_send_id, sel};
use objc2_app_kit::{NSAnimationContext, NSAutoresizingMaskOptions, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSPoint, NSRect, NSSize};
use tao::window::Window;

pub(crate) const MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT: f64 = 584.0;
pub(crate) const MACOS_CONTROL_BAR_COLLAPSED_WIDTH_PT: f64 = 248.0;
pub(crate) const MACOS_CONTROL_BAR_HEIGHT_PT: f64 = 54.0;

pub(crate) fn compute_control_bar_webview_x_cocoa(window_width_pt: f64, full_width_pt: f64) -> f64 {
    (window_width_pt - full_width_pt) * 0.5
}

fn first_subview(parent: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: `subviews` returns an `NSArray<NSView>`; iterating via `objectEnumerator`
    // avoids Swift `_ContiguousArrayStorage` `count` encoding traps on modern macOS.
    unsafe {
        let enumerator: Retained<AnyObject> = msg_send_id![&*parent.subviews(), objectEnumerator];
        msg_send_id![&*enumerator, nextObject]
    }
}

/// Pins the `WryWebView` subview inside `WryWebViewParent` to the full expanded width
/// centered inside the window bounds so async WebContent geometry IPC never causes a
/// 1-frame horizontal shift during collapse or expand.
pub(crate) fn sync_control_bar_content_and_webview(
    content_view: &NSView,
    window_width_pt: f64,
    height_pt: f64,
    full_width_pt: f64,
) {
    // SAFETY: Disabling subview autoresizing on `WryWebViewParent` prevents AppKit from
    // shrinking `WKWebView` synchronously before `WebContent` commits its centered layout.
    unsafe { content_view.setAutoresizesSubviews(false) };
    content_view.setWantsLayer(true);

    // SAFETY: `content_view.layer()` returns a `CALayer` (now backed because `setWantsLayer(true)`
    // was called) or `nil`; `setMasksToBounds:` clips the `584pt` `WKWebView` to `248pt` bounds.
    unsafe {
        let layer: Option<Retained<AnyObject>> = msg_send_id![content_view, layer];
        if let Some(layer) = layer {
            let _: () = msg_send![&*layer, setMasksToBounds: Bool::YES];
        }
    }

    if content_view.respondsToSelector(sel!(setClipsToBounds:)) {
        // SAFETY: `respondsToSelector:` verified `setClipsToBounds:` exists (macOS 14+);
        // enabling it prevents the pinned `584pt` subview from bleeding past the `248pt` window.
        unsafe {
            let _: () = msg_send![content_view, setClipsToBounds: Bool::YES];
        }
    }

    if let Some(webview) = first_subview(content_view) {
        let wv_x = compute_control_bar_webview_x_cocoa(window_width_pt, full_width_pt);
        let frame = NSRect::new(
            NSPoint::new(wv_x, 0.0),
            NSSize::new(full_width_pt, height_pt),
        );
        // SAFETY: `webview` is a live `NSView` child of `content_view` on the main thread;
        // pinning `NSViewNotSizable` and centering the `584pt` frame preserves screen origin.
        unsafe {
            webview.setAutoresizingMask(NSAutoresizingMaskOptions::NSViewNotSizable);
            webview.setFrame(frame);
        }
    }
}

pub(crate) fn configure_control_bar_window(ns_win: &NSWindow) {
    let Some(content_view) = ns_win.contentView() else {
        return;
    };
    let size = ns_win.frame().size;
    sync_control_bar_content_and_webview(
        &content_view,
        size.width,
        MACOS_CONTROL_BAR_HEIGHT_PT,
        MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT,
    );
}

struct AnimationGroupGuard;

impl AnimationGroupGuard {
    fn begin_zero_duration() -> Self {
        // SAFETY: `NSAnimationContext` grouping is invoked on the verified main thread.
        unsafe {
            NSAnimationContext::beginGrouping();
            let ctx = NSAnimationContext::currentContext();
            ctx.setDuration(0.0);
        }
        Self
    }
}

impl Drop for AnimationGroupGuard {
    fn drop(&mut self) {
        // SAFETY: Balances `NSAnimationContext::beginGrouping()` on the verified main thread.
        unsafe { NSAnimationContext::endGrouping() };
    }
}

pub(crate) fn resize_control_bar_preserving_center_cocoa(
    window: &Window,
    width_pt: f64,
    height_pt: f64,
) {
    use tao::platform::macos::WindowExtMacOS;

    let Some(_mtm) = MainThreadMarker::new() else {
        return;
    };
    let ptr = window.ns_window().cast::<NSWindow>();
    if ptr.is_null() {
        return;
    }
    // SAFETY: `window.ns_window()` is non-null, belongs to `window`, and we verified we are
    // on the main thread before borrowing `&NSWindow`.
    let ns_win = unsafe { &*ptr };

    let frame = ns_win.frame();
    let center_x = frame.origin.x + frame.size.width * 0.5;
    let center_y = frame.origin.y + frame.size.height * 0.5;
    let new_x = if let Some((vis_x, vis_w)) =
        crate::windows::macos_screen_visible_x_span(ns_win, center_x, center_y)
    {
        crate::windows::compute_macos_control_bar_x_cocoa(center_x, width_pt, vis_x, vis_w)
    } else {
        center_x - width_pt * 0.5
    };

    let _group = AnimationGroupGuard::begin_zero_duration();
    ns_win.setFrame_display(
        NSRect::new(
            NSPoint::new(new_x, frame.origin.y),
            NSSize::new(width_pt, height_pt),
        ),
        false,
    );
    if let Some(content_view) = ns_win.contentView() {
        sync_control_bar_content_and_webview(
            &content_view,
            width_pt,
            height_pt,
            MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT,
        );
    }
    // SAFETY: Flushes updated window and pinned subview layout atomically within the
    // zero-duration `NSAnimationContext` group on the verified main thread.
    unsafe { ns_win.displayIfNeeded() };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::compute_macos_control_bar_x_cocoa;
    use objc2::rc::autoreleasepool;
    use objc2::ClassType;

    #[test]
    fn control_bar_webview_screen_origin_remains_invariant_across_collapse_and_expand() {
        let full_w = MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT;
        let small_w = MACOS_CONTROL_BAR_COLLAPSED_WIDTH_PT;
        let center_x = 756.0;
        let win_x_exp = compute_macos_control_bar_x_cocoa(center_x, full_w, 0.0, 1512.0);
        let wv_x_exp = compute_control_bar_webview_x_cocoa(full_w, full_w);
        let win_x_col = compute_macos_control_bar_x_cocoa(center_x, small_w, 0.0, 1512.0);
        let wv_x_col = compute_control_bar_webview_x_cocoa(small_w, full_w);

        assert_eq!((win_x_exp, wv_x_exp), (464.0, 0.0));
        assert_eq!((win_x_col, wv_x_col), (632.0, -168.0));
        assert_eq!(
            win_x_exp + wv_x_exp,
            win_x_col + wv_x_col,
            "WebView screen origin must remain invariant (0.0pt shift) across collapse/expand"
        );

        let clamped_exp_x = compute_macos_control_bar_x_cocoa(1380.0, full_w, 0.0, 1512.0);
        assert_eq!(clamped_exp_x, 920.0);
        let exp_center = clamped_exp_x + full_w * 0.5;
        assert_eq!(exp_center, 1212.0);
        let clamped_col_x = compute_macos_control_bar_x_cocoa(exp_center, small_w, 0.0, 1512.0);
        assert_eq!(clamped_col_x, 1088.0);
        assert_eq!(
            clamped_col_x + wv_x_col,
            clamped_exp_x + wv_x_exp,
            "Clamped right-edge collapse must also keep WebView screen origin invariant"
        );
    }

    #[test]
    fn control_bar_parent_view_pins_centered_584pt_subview_and_preserves_hittest_when_shrunk_to_248pt(
    ) {
        autoreleasepool(|_| {
            let full_w = MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT;
            let small_w = MACOS_CONTROL_BAR_COLLAPSED_WIDTH_PT;
            let h = MACOS_CONTROL_BAR_HEIGHT_PT;
            let expanded_rect = NSRect::new(NSPoint::ZERO, NSSize::new(full_w, h));
            // SAFETY: Allocating off-screen `NSView` hierarchy objects inside autoreleasepool.
            let (parent, webview_stub) = unsafe {
                let parent =
                    NSView::initWithFrame(msg_send_id![NSView::class(), alloc], expanded_rect);
                parent.setAutoresizesSubviews(true);
                let wv = NSView::initWithFrame(msg_send_id![NSView::class(), alloc], expanded_rect);
                wv.setAutoresizingMask(
                    NSAutoresizingMaskOptions::NSViewWidthSizable
                        | NSAutoresizingMaskOptions::NSViewHeightSizable,
                );
                parent.addSubview(&wv);
                (parent, wv)
            };

            sync_control_bar_content_and_webview(&parent, full_w, h, full_w);
            let collapsed_rect = NSRect::new(NSPoint::ZERO, NSSize::new(small_w, h));
            // SAFETY: Simulating `NSWindow.setFrame` shrinking `WryWebViewParent` to 248pt.
            unsafe { parent.setFrame(collapsed_rect) };
            sync_control_bar_content_and_webview(&parent, small_w, h, full_w);

            // SAFETY: Inspecting AppKit view properties and hitTest result on test instances.
            unsafe {
                assert!(
                    !parent.autoresizesSubviews(),
                    "content_view must disable autoresizesSubviews"
                );
                assert_eq!(
                    webview_stub.autoresizingMask(),
                    NSAutoresizingMaskOptions::NSViewNotSizable,
                    "webview subview autoresizingMask must be empty (NSViewNotSizable)"
                );
                assert_eq!(
                    webview_stub.frame(),
                    NSRect::new(NSPoint::new(-168.0, 0.0), NSSize::new(full_w, h)),
                    "webview subview must stay 584pt wide centered at x = -168pt"
                );
                let hit = parent.hitTest(NSPoint::new(124.0, 27.0));
                assert_eq!(
                    hit.as_ref().map(Retained::as_ptr),
                    Some(Retained::as_ptr(&webview_stub)),
                    "center of collapsed 248pt pill must still hit-test the webview subview"
                );
            }
        });
    }
}
