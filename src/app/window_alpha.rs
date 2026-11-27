//! Whole-window opacity, text included, applied through the platform's window
//! API. GPUI has no such call, so each OS gets its own path:
//!
//! - macOS: `NSWindow.alphaValue`.
//! - Windows: a `WS_EX_LAYERED` window with `SetLayeredWindowAttributes`.
//!   Untested against GPUI's DirectComposition swap chain: the sources disagree
//!   on whether the two can coexist.
//! - X11 (and XWayland): `_NET_WM_WINDOW_OPACITY`, set on the window.
//! - Native Wayland: no portable protocol without patching GPUI, so this
//!   returns `false` and the caller falls back to translucent surfaces.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Applies `alpha` (0.0..=1.0) to the whole window. Returns `true` when the
/// platform accepted it, `false` when this window cannot be faded.
pub(crate) fn apply(window: &Window, alpha: f32) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let alpha = alpha.clamp(0., 1.);
    match handle.as_raw() {
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(handle) => macos::set_alpha(handle.ns_view.as_ptr(), alpha),
        #[cfg(target_os = "windows")]
        RawWindowHandle::Win32(handle) => windows::set_alpha(handle.hwnd.get(), alpha),
        #[cfg(all(unix, not(target_os = "macos")))]
        RawWindowHandle::Xlib(handle) => x11::set_alpha(handle.window as u32, alpha),
        #[cfg(all(unix, not(target_os = "macos")))]
        RawWindowHandle::Xcb(handle) => x11::set_alpha(handle.window.get(), alpha),
        _ => false,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use std::ffi::c_void;
    use std::ptr::NonNull;

    /// `ns_view` is the content view GPUI draws into; its window is the
    /// `NSWindow` whose `alphaValue` fades everything, Metal layer included.
    pub(super) fn set_alpha(ns_view: NonNull<c_void>, alpha: f32) -> bool {
        // SAFETY: GPUI hands out a live NSView for the window's lifetime; the
        // calls run on the main thread that owns the window.
        unsafe {
            let view = &*ns_view.as_ptr().cast::<AnyObject>();
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                return false;
            }
            let _: () = msg_send![ns_window, setAlphaValue: alpha as f64];
        }
        true
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use windows::Win32::Foundation::{COLORREF, HWND};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
        WS_EX_LAYERED,
    };

    /// Sets the layered style, then the alpha of the whole window.
    pub(super) fn set_alpha(hwnd: isize, alpha: f32) -> bool {
        let hwnd = HWND(hwnd as *mut _);
        // SAFETY: the handle comes from the live GPUI window on this thread.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if alpha >= 1. {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
                return true;
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
            SetLayeredWindowAttributes(hwnd, COLORREF(0), (alpha * 255.) as u8, LWA_ALPHA).is_ok()
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod x11 {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    /// Sets `_NET_WM_WINDOW_OPACITY` (EWMH). A compositor honours it; without
    /// one the property is ignored, so there is no visible change.
    pub(super) fn set_alpha(window: u32, alpha: f32) -> bool {
        let Ok((conn, _)) = x11rb::connect(None) else {
            return false;
        };
        let Ok(cookie) = conn.intern_atom(false, b"_NET_WM_WINDOW_OPACITY") else {
            return false;
        };
        let Ok(reply) = cookie.reply() else {
            return false;
        };
        let atom = reply.atom;
        let ok = if alpha >= 1. {
            conn.delete_property(window, atom).is_ok()
        } else {
            let value = (alpha as f64 * u32::MAX as f64) as u32;
            conn.change_property32(
                PropMode::REPLACE,
                window,
                atom,
                AtomEnum::CARDINAL,
                &[value],
            )
            .is_ok()
        };
        ok && conn.flush().is_ok()
    }
}
