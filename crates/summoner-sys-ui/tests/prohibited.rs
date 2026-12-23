//! A process that prohibits its activation has no Dock tile, and both readers say so. AppKit wants the main thread, so
//! this test has no harness.
fn main() {
    #[cfg(all(target_os = "macos", feature = "nsapp", feature = "appkit"))]
    {
        use summoner_sys_ui::{appkit, nsapp};

        // AppKit is linked here, but nobody has made an application yet.
        assert_eq!(nsapp::existing_app_policy(), None, "no application yet");
        // Twice: a process without a bundle starts prohibited, and AppKit says NO to a policy that is set already.
        assert_eq!(appkit::prohibit_activation(), Ok(()));
        assert_eq!(appkit::prohibit_activation(), Ok(()));
        assert_eq!(
            appkit::own_activation_policy(),
            Some(appkit::POLICY_PROHIBITED)
        );
        assert_eq!(
            nsapp::existing_app_policy(),
            Some(appkit::POLICY_PROHIBITED),
            "the reader without AppKit sees the same application"
        );
        let own = std::process::id() as i32;
        assert_ne!(
            appkit::activation_policy_of(own),
            Some(appkit::POLICY_REGULAR),
            "a Dock tile"
        );
        assert_ne!(appkit::frontmost_pid(), Some(own), "it came to the front");
        println!("prohibited: ok");
    }
}
