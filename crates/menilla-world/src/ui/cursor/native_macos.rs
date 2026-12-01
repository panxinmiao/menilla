//! AppKit resets the view's cursor rectangle on activation and on continuous redraw.
//! Select the original BLP on the window thread, as in Benilla's macOS cursor driver.
use objc2::{rc::Retained, ClassType};
use objc2_app_kit::{NSCursor, NSImage, NSView, NSWindow};
use objc2_foundation::{MainThreadMarker, NSData, NSPoint};
use std::collections::HashMap;
use winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};

pub(super) struct NativeCursors {
    window: Retained<NSWindow>,
    images: HashMap<String, Option<Retained<NSCursor>>>,
    // Identity only. The cache retains the cursors until this window is released.
    last: Option<usize>,
    hidden: bool,
    owns_rects: bool,
}

impl NativeCursors {
    pub(super) fn new(window: &Window) -> Option<Self> {
        MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
            return None;
        };
        // The handle borrows winit's live NSView; retain its owning window on the main thread.
        let window = unsafe { handle.ns_view.cast::<NSView>().as_ref() }.window()?;
        Some(Self {
            window,
            images: HashMap::new(),
            last: None,
            hidden: false,
            owns_rects: false,
        })
    }

    /// Returns whether the source UI must draw this picture itself.
    pub(super) fn present(
        &mut self,
        inside: bool,
        hidden: bool,
        picture: Option<(&str, [usize; 2], &[u8])>,
    ) -> bool {
        if !inside {
            self.release();
            return false;
        }
        if hidden {
            self.set_hidden(true);
            return false;
        }
        let Some((key, size, pixels)) = picture else {
            self.release();
            return false;
        };
        if !self.images.contains_key(key) {
            self.images
                .insert(key.to_owned(), build_cursor(size, pixels));
        }
        let was_hidden = self.hidden;
        self.set_hidden(self.images[key].is_none());
        let Some(cursor) = &self.images[key] else {
            return true;
        };
        let target = Retained::as_ptr(cursor) as usize;
        // SAFETY: the retained AppKit window and all cursor writes stay on the main thread.
        unsafe {
            if !self.owns_rects && self.window.areCursorRectsEnabled() {
                self.window.disableCursorRects();
                self.owns_rects = true;
            }
            // currentCursor is app-local. Avoid a WindowServer set unless the selected
            // image changed or AppKit replaced it (for example after reactivation).
            if was_hidden
                || self.last != Some(target)
                || Retained::as_ptr(&NSCursor::currentCursor()) as usize != target
            {
                cursor.set();
            }
        }
        self.last = Some(target);
        false
    }

    fn set_hidden(&mut self, hidden: bool) {
        if self.hidden != hidden {
            // AppKit counts hide/unhide calls. Balance only our own transitions.
            unsafe {
                if hidden {
                    NSCursor::hide()
                } else {
                    NSCursor::unhide()
                }
            }
            self.hidden = hidden;
        }
    }

    fn release(&mut self) {
        self.set_hidden(false);
        // Leave another control's cursor alone if AppKit has already taken ownership.
        unsafe {
            if let Some(last) = self.last.take() {
                if Retained::as_ptr(&NSCursor::currentCursor()) as usize == last {
                    NSCursor::arrowCursor().set();
                }
            }
            if self.owns_rects {
                self.window.enableCursorRects();
                self.owns_rects = false;
            }
        }
    }
}

impl Drop for NativeCursors {
    fn drop(&mut self) {
        self.release();
    }
}

fn build_cursor(size: [usize; 2], rgba: &[u8]) -> Option<Retained<NSCursor>> {
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            rgba,
            size[0] as u32,
            size[1] as u32,
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))?;
    // The BLP tip is its top-left corner. AppKit measures the image in logical points.
    Some(NSCursor::initWithImage_hotSpot(
        NSCursor::alloc(),
        &image,
        NSPoint::new(0., 0.),
    ))
}
