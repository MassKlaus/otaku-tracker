//! The icon of the window. `build.rs` puts it into the program, which is enough for Explorer and the
//! taskbar, but Windows only draws it in the title bar and in Alt+Tab when the window asks for it.

use std::ffi::c_void;

type Handle = *mut c_void;

/// What `build.rs` calls the icon in the program.
const ICON: usize = 1;
const IMAGE_ICON: u32 = 1;
const WM_SETICON: u32 = 0x80;
/// Which icon is set, and the system metric that has its width.
const SIZES: [(usize, i32); 2] = [(0, 49), (1, 11)];

#[link(name = "user32")]
extern "system" {
    fn EnumThreadWindows(thread: u32, each: extern "system" fn(Handle, isize) -> i32, with: isize) -> i32;
    fn GetSystemMetrics(which: i32) -> i32;
    fn LoadImageW(program: Handle, name: usize, kind: u32, width: i32, height: i32, flags: u32) -> Handle;
    fn SendMessageW(window: Handle, message: u32, which: usize, icon: Handle) -> isize;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

/// Gives the icon to the windows of this thread, which has to be the one that made them.
pub fn set() {
    // SAFETY: the calls only take handles from the system, and `give` has the signature it asks for.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), give, 0) };
}

extern "system" fn give(window: Handle, _: isize) -> i32 {
    for (which, metric) in SIZES {
        // SAFETY: a missing icon comes back as null, and the window belongs to this thread.
        unsafe {
            let size = GetSystemMetrics(metric);
            let icon = LoadImageW(GetModuleHandleW(std::ptr::null()), ICON, IMAGE_ICON, size, size, 0);
            if !icon.is_null() {
                SendMessageW(window, WM_SETICON, which, icon);
            }
        }
    }
    1
}
