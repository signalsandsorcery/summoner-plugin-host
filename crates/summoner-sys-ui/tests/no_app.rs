//! The policy reader only looks: in a process without an application it finds none, makes none and loads no AppKit.
#![cfg(all(target_os = "macos", feature = "nsapp", not(feature = "appkit")))]

use std::ffi::{c_char, c_int, c_void};

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
}

/// Whether AppKit is loaded already: RTLD_NOLOAD (0x10) with RTLD_LAZY (0x1) never loads it.
fn appkit_loaded() -> bool {
    let path = c"/System/Library/Frameworks/AppKit.framework/AppKit";
    // SAFETY: dlopen takes a NUL-terminated path and documented flags; with RTLD_NOLOAD it only looks.
    !unsafe { dlopen(path.as_ptr(), 0x10 | 0x1) }.is_null()
}

#[test]
fn reading_the_policy_makes_no_application() {
    assert!(!appkit_loaded(), "the test process starts without AppKit");
    assert_eq!(summoner_sys_ui::nsapp::existing_app_policy(), None);
    assert_eq!(summoner_sys_ui::nsapp::existing_app_policy(), None);
    assert!(!appkit_loaded(), "asking loaded AppKit");
}
