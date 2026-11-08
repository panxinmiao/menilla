//! Window-local native cursor bridge while Myth's app API has no cursor factory.
//! Winit 0.30's WM_SETCURSOR restores its own selected_cursor, so SetCursor alone
//! is insufficient. Subclass only the host window client-area cursor message; all
//! input, non-client chrome and other messages remain with winit.
use super::CursorKind;
use std::{cell::Cell, collections::BTreeMap, io, marker::PhantomData, rc::Rc};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, LPARAM, LRESULT, SetLastError, WPARAM},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    },
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        CallWindowProcW, CreateIconIndirect, DefWindowProcW, DestroyCursor, GWLP_WNDPROC,
        GetCursor, GetPropW, GetWindowLongPtrW, GetWindowThreadProcessId, HCURSOR, HTCLIENT,
        ICONINFO, IDC_ARROW, LoadCursorW, RemovePropW, SetCursor, SetPropW, SetWindowLongPtrW,
        WM_NCDESTROY, WM_SETCURSOR, WNDPROC,
    },
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(super) type Pixels = (CursorKind, [usize; 2], Vec<u8>);
const PROPERTY: *const u16 = windows_sys::core::w!("Menilla.NativeCursor.State");

struct CursorImage(HCURSOR);
impl CursorImage {
    fn new(size: [usize; 2], rgba: &[u8]) -> io::Result<Self> {
        let bgra = premultiplied_bgra(size, rgba)?;
        // A top-down 32-bit DIB preserves the source orientation and alpha.
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size[0] as i32,
                biHeight: -(size[1] as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: buffers remain live through the synchronous OS calls, sizes
        // were checked, and every successful temporary GDI bitmap is deleted.
        unsafe {
            let mut bits = std::ptr::null_mut();
            let color = CreateDIBSection(
                std::ptr::null_mut(),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if color.is_null() {
                return Err(io::Error::last_os_error());
            }
            if bits.is_null() {
                DeleteObject(color);
                return Err(io::Error::other("cursor DIB has no pixels"));
            }
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast(), bgra.len());
            // CreateIconIndirect requires a monochrome mask even for alpha
            // cursors. The color DIB's alpha provides the transparency.
            let mask_bits = vec![0u8; size[0].div_ceil(16) * 2 * size[1]];
            let mask = CreateBitmap(
                size[0] as i32,
                size[1] as i32,
                1,
                1,
                mask_bits.as_ptr().cast(),
            );
            if mask.is_null() {
                let error = io::Error::last_os_error();
                DeleteObject(color);
                return Err(error);
            }
            let info = ICONINFO {
                fIcon: 0,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            let cursor = CreateIconIndirect(&info);
            let result = if cursor.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(cursor))
            };
            DeleteObject(mask);
            DeleteObject(color);
            result
        }
    }
}
impl Drop for CursorImage {
    fn drop(&mut self) {
        // SAFETY: CreateIconIndirect produced this owned cursor, and the bridge
        // resets the active cursor and removes its callback before image drops.
        unsafe { DestroyCursor(self.0) };
    }
}

fn premultiplied_bgra(size: [usize; 2], rgba: &[u8]) -> io::Result<Vec<u8>> {
    if size[0] == 0
        || size[1] == 0
        || size[0] > 256
        || size[1] > 256
        || rgba.len() != size[0] * size[1] * 4
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid cursor pixels",
        ));
    }
    Ok(rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, a]| {
            let premultiply = |c| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
            [premultiply(b), premultiply(g), premultiply(r), a]
        })
        .collect())
}

struct HookState {
    hwnd: Cell<HWND>,
    selected: Cell<HCURSOR>,
    enabled: Cell<bool>,
    previous: Cell<WNDPROC>,
}

/// Pinned allocation passed to the OS subclass. It is deliberately !Send/!Sync:
/// installation, mutation, callbacks and destruction stay on the window thread.
pub(super) struct NativeCursors {
    state: Box<HookState>,
    images: BTreeMap<CursorKind, CursorImage>,
    dynamic: Option<CursorImage>,
    _thread_local: PhantomData<Rc<()>>,
}
impl NativeCursors {
    pub fn new(window: &winit::window::Window, pixels: &[Pixels]) -> io::Result<Self> {
        let handle = window.window_handle().map_err(io::Error::other)?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err(io::Error::other("not a Win32 window"));
        };
        let hwnd = handle.hwnd.get() as HWND;
        Self::attach(hwnd, pixels)
    }

    fn attach(hwnd: HWND, pixels: &[Pixels]) -> io::Result<Self> {
        // SAFETY: winit supplied the live HWND. Cross-thread subclassing is
        // forbidden by Win32; reject rather than bypass the restriction.
        if unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) != GetCurrentThreadId() } {
            return Err(io::Error::other("cursor must attach on the window thread"));
        }
        if !unsafe { GetPropW(hwnd, PROPERTY) }.is_null() {
            return Err(io::Error::other("native cursor already attached"));
        }
        let previous = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
        if previous == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut images = BTreeMap::new();
        for (kind, size, rgba) in pixels {
            match CursorImage::new(*size, rgba) {
                Ok(image) => {
                    images.insert(*kind, image);
                }
                Err(error) => eprintln!("native cursor {kind:?} unavailable: {error}"),
            }
        }
        let point = images.get(&CursorKind::Point).ok_or_else(|| {
            io::Error::other("native Point cursor is required before hiding the fallback")
        })?;
        let state = Box::new(HookState {
            hwnd: Cell::new(hwnd),
            selected: Cell::new(point.0),
            enabled: Cell::new(false),
            previous: Cell::new(unsafe { as_window_proc(previous) }),
        });
        let address = (&*state as *const HookState).cast_mut().cast();
        // SAFETY: state stays at this heap address until Drop removes the hook,
        // or WM_NCDESTROY marks the window detached. Winit owns GWLP_USERDATA;
        // a private window property keeps this bridge's state separate.
        if unsafe { SetPropW(hwnd, PROPERTY, address) } == 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { SetLastError(0) };
        let replaced =
            unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, cursor_proc as *const () as isize) };
        if replaced == 0 {
            let error = io::Error::last_os_error();
            unsafe { RemovePropW(hwnd, PROPERTY) };
            return Err(error);
        }
        state.previous.set(unsafe { as_window_proc(replaced) });
        Ok(Self {
            state,
            images,
            dynamic: None,
            _thread_local: PhantomData,
        })
    }

    pub fn available(&self, kind: CursorKind) -> bool {
        !self.state.hwnd.get().is_null() && self.images.contains_key(&kind)
    }

    pub fn select(&self, kind: CursorKind) {
        if self.state.hwnd.get().is_null() {
            return;
        }
        if let Some(image) = self.images.get(&kind) {
            self.state.selected.set(image.0);
            self.state.enabled.set(true);
            // SAFETY: live owned cursor on the original window thread. Windows
            // handles its position independently of the game's render cadence.
            unsafe { SetCursor(image.0) };
        }
    }

    pub fn suspend(&self) {
        self.state.enabled.set(false);
    }

    /// The full stock UI has more modes than the legacy viewer's enum. Keep a
    /// single owned dynamic image; select the replacement before dropping the
    /// prior image so Windows never observes a destroyed selected cursor.
    pub fn select_pixels(&mut self, size: [usize; 2], rgba: &[u8]) -> io::Result<()> {
        if self.state.hwnd.get().is_null() {
            return Err(io::Error::other("cursor window was destroyed"));
        }
        let image = CursorImage::new(size, rgba)?;
        self.state.selected.set(image.0);
        self.state.enabled.set(true);
        unsafe { SetCursor(image.0) };
        self.dynamic = Some(image);
        Ok(())
    }

    pub fn resume_pixels(&self) {
        if self.state.hwnd.get().is_null() {
            return;
        }
        if let Some(image) = &self.dynamic {
            self.state.selected.set(image.0);
            if !self.state.enabled.replace(true) {
                unsafe { SetCursor(image.0) };
            }
        }
    }
}
impl Drop for NativeCursors {
    fn drop(&mut self) {
        self.state.enabled.set(false);
        let hwnd = self.state.hwnd.replace(std::ptr::null_mut());
        // SAFETY: same window thread; WM_NCDESTROY clears hwnd if already dead.
        // Remove before freeing state. Unselect any image before destroying it.
        unsafe {
            if !hwnd.is_null() {
                let is_top =
                    GetWindowLongPtrW(hwnd, GWLP_WNDPROC) == cursor_proc as *const () as isize;
                SetLastError(0);
                let restored = is_top && {
                    let previous = self
                        .state
                        .previous
                        .get()
                        .map_or(0, |p| p as *const () as isize);
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, previous) != 0 || GetLastError() == 0
                };
                if restored {
                    RemovePropW(hwnd, PROPERTY);
                } else {
                    // If the OS unexpectedly refuses detachment, never leave a
                    // callback with a dangling pointer. This inert, disabled
                    // allocation is leaked only on that exceptional failure.
                    // Images remain safe to free because enabled is false.
                    let old = std::mem::replace(
                        &mut self.state,
                        Box::new(HookState {
                            hwnd: Cell::new(std::ptr::null_mut()),
                            selected: Cell::new(std::ptr::null_mut()),
                            enabled: Cell::new(false),
                            previous: Cell::new(None),
                        }),
                    );
                    let _ = Box::leak(old);
                    eprintln!("native cursor hook could not detach; retained inert callback state");
                }
            }
            let current = GetCursor();
            if self.images.values().any(|image| image.0 == current)
                || self
                    .dynamic
                    .as_ref()
                    .is_some_and(|image| image.0 == current)
            {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
            }
        }
    }
}

fn owns_message(enabled: bool, message: u32, hit_test: u16) -> bool {
    enabled && message == WM_SETCURSOR && u32::from(hit_test) == HTCLIENT
}

unsafe extern "system" fn cursor_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: reference is installed from NativeCursors' pinned Box; callback
    // is removed before the box dies. No callback paths panic or allocate.
    let reference = unsafe { GetPropW(hwnd, PROPERTY) };
    if reference.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &*reference.cast::<HookState>() };
    let previous = state.previous.get();
    if wparam == hwnd as usize
        && owns_message(
            state.enabled.get(),
            message,
            (lparam as usize & 0xffff) as u16,
        )
    {
        unsafe { SetCursor(state.selected.get()) };
        return 1;
    }
    if message == WM_NCDESTROY {
        state.enabled.set(false);
        state.hwnd.set(std::ptr::null_mut());
        unsafe {
            if GetWindowLongPtrW(hwnd, GWLP_WNDPROC) == cursor_proc as *const () as isize {
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_WNDPROC,
                    previous.map_or(0, |p| p as *const () as isize),
                );
            }
            RemovePropW(hwnd, PROPERTY);
        }
    }
    unsafe { CallWindowProcW(previous, hwnd, message, wparam, lparam) }
}

/// SAFETY: the address must be the nonzero WNDPROC returned by Win32 for this window.
unsafe fn as_window_proc(address: isize) -> WNDPROC {
    Some(unsafe {
        std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(
            address,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_pixels_keep_orientation_and_premultiply_alpha() {
        let pixels = [255, 128, 64, 128, 42, 17, 99, 0];
        assert_eq!(
            premultiplied_bgra([1, 2], &pixels).unwrap(),
            [32, 64, 128, 128, 0, 0, 0, 0]
        );
        assert!(premultiplied_bgra([0, 2], &pixels).is_err());
        assert!(premultiplied_bgra([2, 2], &pixels).is_err());
    }

    #[test]
    fn cursor_hook_only_owns_enabled_client_area_cursor_messages() {
        assert!(owns_message(true, WM_SETCURSOR, HTCLIENT as u16));
        assert!(!owns_message(false, WM_SETCURSOR, HTCLIENT as u16));
        assert!(!owns_message(true, WM_SETCURSOR, 2)); // caption
        assert!(!owns_message(true, WM_NCDESTROY, HTCLIENT as u16));
    }

    #[test]
    fn win32_cursor_resource_has_source_size_hotspot_and_owned_cleanup() {
        use windows_sys::Win32::{
            Graphics::Gdi::{BITMAP, GetObjectW},
            UI::WindowsAndMessaging::GetIconInfo,
        };
        let rgba = vec![255; 32 * 32 * 4];
        let cursor = CursorImage::new([32, 32], &rgba).unwrap();
        let raw = cursor.0;
        let mut info = ICONINFO::default();
        unsafe {
            assert_ne!(GetIconInfo(raw, &mut info), 0);
            assert_eq!((info.fIcon, info.xHotspot, info.yHotspot), (0, 0, 0));
            let mut bitmap = BITMAP::default();
            assert_ne!(
                GetObjectW(
                    info.hbmColor,
                    std::mem::size_of::<BITMAP>() as i32,
                    (&mut bitmap as *mut BITMAP).cast()
                ),
                0
            );
            assert_eq!(
                (bitmap.bmWidth, bitmap.bmHeight, bitmap.bmBitsPixel),
                (32, 32, 32)
            );
            DeleteObject(info.hbmMask);
            DeleteObject(info.hbmColor);
        }
        drop(cursor);
        // No other allocating calls intervene: the just-destroyed resource is invalid.
        assert_eq!(unsafe { GetIconInfo(raw, &mut info) }, 0);
    }

    #[test]
    #[ignore = "creates its own hidden Win32 window and briefly sets/restores the calling thread cursor"]
    fn hidden_window_cursor_hook_survives_winit_reset_and_detaches_on_both_drop_orders() {
        use windows_sys::{
            Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SendMessageW},
            core::w,
        };
        struct HiddenWindow(HWND);
        impl HiddenWindow {
            fn new() -> Self {
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        w!("STATIC"),
                        w!("Myth cursor unit probe"),
                        0,
                        0,
                        0,
                        1,
                        1,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                    )
                };
                assert!(!hwnd.is_null(), "{}", io::Error::last_os_error());
                Self(hwnd)
            }
        }
        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }
        struct RestoreCursor(HCURSOR);
        impl Drop for RestoreCursor {
            fn drop(&mut self) {
                unsafe { SetCursor(self.0) };
            }
        }
        let _restore = RestoreCursor(unsafe { GetCursor() });
        let window = HiddenWindow::new();
        let original_proc = unsafe { GetWindowLongPtrW(window.0, GWLP_WNDPROC) };
        let pixels = [(CursorKind::Point, [32, 32], vec![255; 32 * 32 * 4])];
        let mut native = NativeCursors::attach(window.0, &pixels).unwrap();
        assert_eq!(
            unsafe { GetPropW(window.0, PROPERTY) },
            (&*native.state as *const HookState).cast_mut().cast()
        );
        assert_eq!(
            unsafe { GetWindowLongPtrW(window.0, GWLP_WNDPROC) },
            cursor_proc as *const () as isize
        );
        native.select(CursorKind::Point);
        let expected = native.images[&CursorKind::Point].0;
        // Simulate winit/egui's named-cursor output, then the next native mouse
        // cursor message. Shape recovery must not require a new rendered frame.
        unsafe {
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
            assert_eq!(
                SendMessageW(window.0, WM_SETCURSOR, window.0 as usize, HTCLIENT as isize),
                1
            );
            assert_eq!(GetCursor(), expected);
        }
        native
            .select_pixels([32, 32], &vec![128; 32 * 32 * 4])
            .unwrap();
        let first_dynamic = native.dynamic.as_ref().unwrap().0;
        assert_eq!(unsafe { GetCursor() }, first_dynamic);
        native
            .select_pixels([32, 32], &vec![64; 32 * 32 * 4])
            .unwrap();
        let final_dynamic = native.dynamic.as_ref().unwrap().0;
        assert_ne!(
            first_dynamic, final_dynamic,
            "replacement is created before the selected old cursor is destroyed"
        );
        unsafe {
            SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW));
            SendMessageW(window.0, WM_SETCURSOR, window.0 as usize, HTCLIENT as isize);
            assert_eq!(
                GetCursor(),
                final_dynamic,
                "the real window hook restores the current full stock mode"
            );
        }
        drop(native);
        assert_ne!(
            unsafe { GetCursor() },
            final_dynamic,
            "drop unselects its dynamic image before DestroyCursor"
        );
        assert!(unsafe { GetPropW(window.0, PROPERTY) }.is_null());
        assert_eq!(
            unsafe { GetWindowLongPtrW(window.0, GWLP_WNDPROC) },
            original_proc
        );

        let native = NativeCursors::attach(window.0, &pixels).unwrap();
        native.select(CursorKind::Point);
        drop(window); // WM_NCDESTROY detaches before NativeCursors is dropped.
        assert!(!native.available(CursorKind::Point));
        assert!(native.state.hwnd.get().is_null());
        drop(native);
    }
}
