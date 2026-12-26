/// For what a frame waits for.
pub const DISPLAY: i32 = -8;
pub const NORMAL: i32 = 0;
/// For what may come a frame or more late.
pub const PICTURES: i32 = 4;
/// For what nobody waits for.
pub const BACKGROUND: i32 = 10;

#[cfg(any(target_os = "android", target_os = "linux"))]
unsafe extern "C" {
    fn setpriority(which: i32, who: u32, priority: i32) -> i32;
}

/// The classes iOS and tvOS schedule threads by, from <sys/qos.h>. One that asks for none gets the default, below
/// what an app's video and downloads run at.
#[cfg(target_vendor = "apple")]
mod qos {
    pub const USER_INTERACTIVE: u32 = 0x21;
    pub const USER_INITIATED: u32 = 0x19;
    pub const DEFAULT: u32 = 0x15;
    pub const UTILITY: u32 = 0x11;

    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    }

    pub fn set(class: u32) {
        unsafe { pthread_set_qos_class_self_np(class, 0) };
    }
}

/// For the page's thread, which every frame of what isn't moved by itself waits for. Elsewhere it stays as it was
/// started.
pub fn set_page_priority() {
    #[cfg(target_vendor = "apple")]
    qos::set(qos::USER_INITIATED);
}

/// Of the thread it is called on.
pub fn set_priority(priority: i32) {
    #[cfg(target_vendor = "apple")]
    qos::set(match priority {
        ..NORMAL => qos::USER_INTERACTIVE,
        NORMAL..BACKGROUND => qos::DEFAULT,
        _ => qos::UTILITY,
    });
    #[cfg(any(target_os = "android", target_os = "linux"))]
    unsafe {
        const PROCESS: i32 = 0;
        setpriority(PROCESS, 0, priority);
    }
    #[cfg(not(any(target_os = "android", target_os = "linux", target_vendor = "apple")))]
    let _ = priority;
}
