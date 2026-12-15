#[test]
fn macos_tray_panel_class_invariants_and_nonactivating_policy() {
    use objc2::{msg_send, sel, ClassType};
    use objc2_app_kit::{NSPanel, NSWindowStyleMask};

    let cls = crate::macos_tray_panel::IwRemoteTrayPanel::class();
    // SAFETY: `isSubclassOfClass:` is a standard Objective-C class check on registered classes.
    let is_panel_subclass: bool = unsafe { msg_send![cls, isSubclassOfClass: NSPanel::class()] };
    assert!(is_panel_subclass, "IwRemoteTrayPanel must inherit NSPanel");
    assert!(cls.instance_method(sel!(canBecomeKeyWindow)).is_some());
    assert!(cls.instance_method(sel!(canBecomeMainWindow)).is_some());

    let mask = crate::macos_tray_panel::tray_panel_style_mask();
    assert!(mask.contains(NSWindowStyleMask::NonactivatingPanel));
    assert!(!mask.contains(NSWindowStyleMask::Titled));
}
