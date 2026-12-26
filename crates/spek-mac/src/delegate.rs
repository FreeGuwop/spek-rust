//! Sets up the app and its one window.

use std::cell::OnceCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSBackingStoreType, NSImage, NSMenuToolbarItem,
    NSToolbar, NSToolbarDelegate, NSToolbarDisplayMode, NSToolbarItem, NSToolbarItemIdentifier,
    NSWindow, NSWindowStyleMask, NSWindowTabbingMode, NSWindowToolbarStyle,
};
use objc2_foundation::{
    NSArray, NSNotification, NSPoint, NSRect, NSSize, NSString, NSURL, NSUserDefaults, ns_string,
};
use spek_core::{Palette, Settings, Window};

use crate::canvas::Canvas;
use crate::menu;
use crate::model::View;

#[derive(Default)]
pub struct Ivars {
    canvas: OnceCell<Retained<Canvas>>,
    window: OnceCell<Retained<NSWindow>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpekDelegate"]
    #[ivars = Ivars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        // Not "did finish": a file that Spek was launched with arrives before that.
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn will_finish_launching(&self, _notification: &NSNotification) {
            self.set_up();
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            let path = urls.firstObject().and_then(|url| url.to_file_path());
            if let (Some(canvas), Some(path)) = (self.ivars().canvas.get(), path) {
                canvas.open(path);
                if urls.len() > 1 {
                    canvas.notify(&format!("Opened the first of {} files", urls.len()));
                }
            }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_terminate_after_last_window_closed(&self, _app: &NSApplication) -> bool {
            true
        }

        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        fn supports_secure_restorable_state(&self, _app: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSToolbarDelegate for Delegate {
        #[unsafe(method_id(toolbarDefaultItemIdentifiers:))]
        fn default_items(
            &self,
            _toolbar: &NSToolbar,
        ) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            items()
        }

        #[unsafe(method_id(toolbarAllowedItemIdentifiers:))]
        fn allowed_items(
            &self,
            _toolbar: &NSToolbar,
        ) -> Retained<NSArray<NSToolbarItemIdentifier>> {
            items()
        }

        #[unsafe(method_id(toolbar:itemForItemIdentifier:willBeInsertedIntoToolbar:))]
        fn item(
            &self,
            _toolbar: &NSToolbar,
            identifier: &NSToolbarItemIdentifier,
            _inserted: bool,
        ) -> Option<Retained<NSToolbarItem>> {
            self.toolbar_item(identifier)
        }
    }
);

fn items() -> Retained<NSArray<NSToolbarItemIdentifier>> {
    NSArray::from_slice(&[ns_string!("open"), ns_string!("settings"), ns_string!("save")])
}

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        // SAFETY: this is NSObject's initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn set_up(&self) {
        let mtm = self.mtm();
        let size = NSSize::new(960.0, 560.0);
        let canvas = Canvas::new(size, mtm);
        canvas.remember_view(load_view(), save_view);

        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        // SAFETY: the window isn't released when closed, so this reference stays valid.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, size),
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(ns_string!("Spek"));
        window.setContentMinSize(NSSize::new(480.0, 320.0));
        window.setTabbingMode(NSWindowTabbingMode::Disallowed);
        window.setContentView(Some(&canvas));
        window.makeFirstResponder(Some(&canvas));
        let _ = self.ivars().canvas.set(canvas.clone());

        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), ns_string!("main"));
        toolbar.setDelegate(Some(ProtocolObject::from_ref(self)));
        toolbar.setDisplayMode(NSToolbarDisplayMode::IconOnly);
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);

        window.center();
        window.setFrameAutosaveName(ns_string!("main"));
        menu::install(&NSApplication::sharedApplication(mtm), &canvas);
        window.makeKeyAndOrderFront(None);
        let _ = self.ivars().window.set(window);
    }

    fn toolbar_item(&self, identifier: &NSString) -> Option<Retained<NSToolbarItem>> {
        let mtm = self.mtm();
        let canvas = self.ivars().canvas.get()?;
        let (label, symbol, action) = match identifier.to_string().as_str() {
            "open" => ("Open", "folder", Some(sel!(openFile:))),
            "settings" => ("Spectrogram Options", "slider.horizontal.3", None),
            "save" => ("Save as PNG", "square.and.arrow.down", Some(sel!(saveImage:))),
            _ => return None,
        };
        let item = if action.is_none() {
            let item = NSMenuToolbarItem::initWithItemIdentifier(
                NSMenuToolbarItem::alloc(mtm),
                identifier,
            );
            let holder = item.clone();
            canvas.provide_settings(move |menu| holder.setMenu(menu));
            item.into_super()
        } else {
            NSToolbarItem::initWithItemIdentifier(NSToolbarItem::alloc(mtm), identifier)
        };
        let label = NSString::from_str(label);
        let symbol = NSString::from_str(symbol);
        item.setLabel(&label);
        item.setToolTip(Some(&label));
        item.setBordered(true);
        item.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(&symbol, Some(&label))
                .as_deref(),
        );
        if let Some(action) = action {
            let target: &AnyObject = canvas.as_ref();
            // SAFETY: the canvas implements both actions.
            unsafe {
                item.setTarget(Some(target));
                item.setAction(Some(action));
            }
        }
        Some(item)
    }
}

/// Reads the settings saved by [`save_view`], correcting any that make no sense.
///
/// The range isn't one of them. It lasts until Spek quits, so that a narrow one chosen for a quiet
/// file can't make pictures look wrong the next time.
fn load_view() -> View {
    let defaults = NSUserDefaults::standardUserDefaults();
    let mut view = View::default();
    if defaults.objectForKey(ns_string!("fftBits")).is_none() {
        return view;
    }
    let bits = defaults.integerForKey(ns_string!("fftBits")) as u32;
    view.fft_bits = bits.clamp(Settings::MIN_FFT_BITS, Settings::MAX_FFT_BITS);
    let option = |key| defaults.integerForKey(key) as usize;
    view.window = Window::ALL.get(option(ns_string!("window"))).copied().unwrap_or_default();
    view.palette = Palette::ALL.get(option(ns_string!("palette"))).copied().unwrap_or_default();
    view
}

/// The window and palette are saved as positions, so the order of `ALL` can't change without
/// changing what people have chosen.
fn save_view(view: View) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let option = |found: Option<usize>| found.unwrap_or(0) as isize;
    let window = option(Window::ALL.iter().position(|&w| w == view.window));
    let palette = option(Palette::ALL.iter().position(|&p| p == view.palette));
    defaults.setInteger_forKey(view.fft_bits as isize, ns_string!("fftBits"));
    defaults.setInteger_forKey(window, ns_string!("window"));
    defaults.setInteger_forKey(palette, ns_string!("palette"));
}
