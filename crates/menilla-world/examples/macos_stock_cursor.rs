//! Check the stock cursor actually selected by AppKit on the main window thread.
//! Set MYTH_WOW_DATA to the installed Data directory and run the macos_stock_cursor example.

#[cfg(target_os = "macos")]
mod macos {
    use anyhow::{ensure, Context, Result};
    use benilla_formats::Chain;
    use menilla_world::ui::cursor::stock::{CursorFiles, StockCursor};
    use objc2::{rc::Retained, ClassType};
    use objc2_app_kit::{NSCursor, NSImage, NSView};
    use objc2_foundation::NSData;
    use std::{path::PathBuf, sync::Arc};
    use winit::{
        application::ApplicationHandler,
        event::WindowEvent,
        event_loop::{ActiveEventLoop, EventLoop},
        raw_window_handle::{HasWindowHandle, RawWindowHandle},
        window::{Window, WindowId},
    };

    fn expected_image(chain: &Chain, stem: &str) -> Result<Retained<NSData>> {
        let bytes = chain.read(&format!(r"Interface\Cursor\{stem}.blp"))?;
        let mip = benilla_blp::decode(&bytes)?
            .mips
            .into_iter()
            .next()
            .context("empty BLP")?;
        let rgba =
            image::RgbaImage::from_raw(mip.width, mip.height, mip.rgba).context("invalid RGBA")?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba).write_to(&mut png, image::ImageFormat::Png)?;
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png.get_ref()))
            .context("decode reference cursor")?;
        // Compare AppKit's own serialization to account for color space and alpha representation.
        unsafe { image.TIFFRepresentation() }.context("read reference cursor")
    }

    fn check(el: &ActiveEventLoop) -> Result<()> {
        let window = el.create_window(
            Window::default_attributes()
                .with_title("Menilla cursor check")
                .with_inner_size(winit::dpi::LogicalSize::new(160, 120)),
        )?;
        let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
            anyhow::bail!("not an AppKit window")
        };
        let ns = unsafe { handle.ns_view.cast::<NSView>().as_ref() }
            .window()
            .context("window missing")?;
        let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").context("set MYTH_WOW_DATA")?);
        let chain = Arc::new(Chain::open(&data)?);
        let mut cursor =
            StockCursor::new(CursorFiles::new(chain.clone(), &data, Default::default()));
        println!("Backing scale {}", window.scale_factor());
        for stem in [
            "Pickup",
            "UnablePickup",
            "LootAll",
            "UnableLootAll",
            "Point",
        ] {
            cursor.prepare(None, stem, "", false, Some([64., 64.]), true, false);
            cursor.window(&window);
            // This is the OS cursor, independent of headless readback or the selected stem.
            let selected = unsafe { NSCursor::currentCursor() };
            let image = unsafe { selected.image() };
            let hotspot = unsafe { selected.hotSpot() };
            let size = unsafe { image.size() };
            let tiff = unsafe { image.TIFFRepresentation() }.context("read current cursor")?;
            ensure!(
                tiff.bytes() == expected_image(&chain, stem)?.bytes(),
                "AppKit image differs from {stem}.blp"
            );
            ensure!(
                (hotspot.x, hotspot.y) == (0., 0.) && (size.width, size.height) == (32., 32.),
                "incorrect {stem} size or hot spot"
            );
            println!("{stem}: original BLP, 32 x 32 points, hot spot (0, 0)");
            unsafe { NSCursor::arrowCursor().set() };
            cursor.window(&window);
            ensure!(
                Retained::as_ptr(&unsafe { NSCursor::currentCursor() })
                    == Retained::as_ptr(&selected),
                "did not restore {stem} after AppKit changed it"
            );
        }
        // Mouselook must give the visible cursor back on focus loss, even without another move.
        cursor.prepare(None, "Point", "", false, Some([64., 64.]), true, true);
        cursor.window(&window);
        cursor.prepare(None, "Point", "", false, Some([64., 64.]), false, false);
        cursor.window(&window);
        ensure!(
            unsafe { ns.areCursorRectsEnabled() },
            "window kept the cursor rectangles disabled"
        );
        ensure!(
            Retained::as_ptr(&unsafe { NSCursor::currentCursor() })
                == Retained::as_ptr(&NSCursor::arrowCursor()),
            "window kept the game cursor on focus loss"
        );
        Ok(())
    }

    #[derive(Default)]
    struct Probe(Option<Result<()>>);

    impl ApplicationHandler for Probe {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            self.0 = Some(check(el));
            el.exit();
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }

    pub(super) fn run() -> Result<()> {
        let mut probe = Probe::default();
        EventLoop::new()?.run_app(&mut probe)?;
        probe.0.context("window did not open")?
    }
}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    macos::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This check needs a macOS AppKit window.");
}
