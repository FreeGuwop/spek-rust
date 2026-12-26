//! The view that shows a spectrogram and handles everything done to it.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityAnnouncementKey,
    NSAccessibilityAnnouncementRequestedNotification, NSAccessibilityGroupRole,
    NSAccessibilityImageRole, NSAccessibilityPostNotificationWithUserInfo,
    NSAccessibilityPriorityKey, NSAccessibilityPriorityLevel, NSAlert, NSAppearanceCustomization,
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSButton, NSControlSize,
    NSControlStateValueOff, NSControlStateValueOn, NSDeviceRGBColorSpace, NSDocumentController,
    NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent, NSGraphicsContext, NSMenu,
    NSMenuDelegate, NSMenuItem, NSMenuItemValidation, NSModalResponseOK, NSOpenPanel, NSPasteboard,
    NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSSavePanel, NSToolbarItem,
    NSToolbarItemValidation, NSTrackingArea, NSTrackingAreaOptions, NSURLNSPasteboardSupport,
    NSView,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    NSArray, NSData, NSDataWritingOptions, NSDictionary, NSNumber, NSPoint, NSRect, NSSize,
    NSString, NSTimer, NSURL, ns_string,
};
use objc2_uniform_type_identifiers::UTTypePNG;

use crate::model::{Command, Effect, Message, Model, View};
use crate::scene::{self, Placard, Raster};
use crate::{menu, ruler};

/// Seconds between checks for new columns while a file is being analysed.
const REFRESH: f64 = 1.0 / 30.0;
/// Seconds that a notice stays up.
const NOTICE: f64 = 1.5;

type ViewObserver = Box<dyn Fn(View)>;
type MenuHolder = Box<dyn Fn(&NSMenu)>;

#[derive(Default)]
pub struct Ivars {
    model: RefCell<Model>,
    raster: RefCell<Raster>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    settings_holders: RefCell<Vec<MenuHolder>>,
    /// Shown whenever there's a message in place of a picture.
    choose_button: OnceCell<Retained<NSButton>>,
    notice: RefCell<Option<String>>,
    notice_timer: RefCell<Option<Retained<NSTimer>>>,
    /// Whether a key is being looked up in the menus.
    typing: Cell<bool>,
    pointer: Cell<Option<NSPoint>>,
    dropping: Cell<bool>,
    on_view_change: RefCell<Option<ViewObserver>>,
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond those of its methods.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpekCanvas"]
    #[ivars = Ivars]
    pub struct Canvas;

    unsafe impl NSObjectProtocol for Canvas {}

    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let size = self.bounds().size;
            self.draw(size, 0.0);
            if self.ivars().dropping.get() {
                scene::drop_highlight(size);
            }
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: this hands the message on to NSView unchanged.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.setNeedsDisplay(true);
            self.place_button();
            if !self.inLiveResize() {
                self.fit_columns();
            }
        }

        #[unsafe(method(viewDidEndLiveResize))]
        fn view_did_end_live_resize(&self) {
            // SAFETY: this hands the message on to NSView unchanged.
            let _: () = unsafe { msg_send![super(self), viewDidEndLiveResize] };
            self.setNeedsDisplay(true);
            self.fit_columns();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn view_did_change_backing_properties(&self) {
            // SAFETY: this hands the message on to NSView unchanged.
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.fit_columns();
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            // SAFETY: this hands the message on to NSView unchanged.
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.point_at(Some(self.convertPoint_fromView(event.locationInWindow(), None)));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.point_at(None);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            // AppKit would offer plain letters to the menus anyway, but a dimmed item would then
            // ignore its key. This lets `validateMenuItem:` tell a key from a click.
            let menu = NSApplication::sharedApplication(self.mtm()).mainMenu();
            self.ivars().typing.set(true);
            let handled = menu.is_some_and(|menu| menu.performKeyEquivalent(event));
            self.ivars().typing.set(false);
            if !handled {
                // SAFETY: this hands the message on to NSView unchanged.
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: &NSTimer) {
            self.refresh();
        }

        #[unsafe(method(hideNotice:))]
        fn hide_notice(&self, _timer: &NSTimer) {
            self.ivars().notice.take();
            self.ivars().notice_timer.take();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(changeSetting:))]
        fn change_setting(&self, item: &NSMenuItem) {
            if let Some(command) = menu::command(item.tag()) {
                self.apply(command);
            }
        }

        #[unsafe(method(openFile:))]
        fn open_file(&self, _sender: Option<&AnyObject>) {
            self.choose_file();
        }

        #[unsafe(method(saveImage:))]
        fn save_image(&self, _sender: Option<&AnyObject>) {
            self.choose_image();
        }

        #[unsafe(method(copy:))]
        fn copy_image(&self, _sender: Option<&AnyObject>) {
            self.copy_to(&NSPasteboard::generalPasteboard());
        }

        #[unsafe(method(openRecent:))]
        fn open_recent(&self, item: &NSMenuItem) {
            let url = item.representedObject().and_then(|url| url.downcast::<NSURL>().ok());
            if let Some(path) = url.and_then(|url| url.to_file_path()) {
                self.open(path);
            }
        }
    }

    unsafe impl NSMenuDelegate for Canvas {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            menu::fill_recent(menu, self);
        }
    }

    unsafe impl NSMenuItemValidation for Canvas {
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            let model = self.ivars().model.borrow();
            match menu::command(item.tag()) {
                Some(Command::Pick(choice, option)) => {
                    let selected = model.selected(choice) == option;
                    let state =
                        if selected { NSControlStateValueOn } else { NSControlStateValueOff };
                    item.setState(state);
                    true
                }
                // A key still says where a setting stands when it can go no further.
                Some(command) => self.ivars().typing.get() || model.would_change(command),
                None => !needs_picture(item.action()) || model.has_picture(),
            }
        }
    }

    unsafe impl NSToolbarItemValidation for Canvas {
        #[unsafe(method(validateToolbarItem:))]
        fn validate_toolbar_item(&self, item: &NSToolbarItem) -> bool {
            !needs_picture(item.action()) || self.ivars().model.borrow().has_picture()
        }
    }

    unsafe impl NSDraggingDestination for Canvas {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            if dragged_file(info).is_none() {
                return NSDragOperation::None;
            }
            self.set_dropping(true);
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _info: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.set_dropping(false);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.set_dropping(false);
            let file = dragged_file(info);
            let accepted = file.is_some();
            if let Some(file) = file {
                self.open(file);
            }
            accepted
        }
    }
);

fn needs_picture(action: Option<Sel>) -> bool {
    action.is_some_and(|action| action == sel!(saveImage:) || action == sel!(copy:))
}

/// The file being dragged, if there is exactly one.
fn dragged_file(info: &ProtocolObject<dyn NSDraggingInfo>) -> Option<PathBuf> {
    let pasteboard = info.draggingPasteboard();
    if pasteboard.pasteboardItems()?.len() != 1 {
        return None;
    }
    let url = NSURL::URLFromPasteboard(&pasteboard)?;
    let path = url.filePathURL()?.to_file_path()?;
    path.is_file().then_some(path)
}

impl Canvas {
    pub fn new(size: NSSize, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars::default());
        let frame = NSRect::new(NSPoint::ZERO, size);
        // SAFETY: this is NSView's designated initialiser.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };

        let options = NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        let owner: &AnyObject = this.as_ref();
        // SAFETY: the view handles these events, and removes the area when it goes away.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                frame,
                options,
                Some(owner),
                None,
            )
        };
        this.addTrackingArea(&area);
        // SAFETY: a constant that AppKit always provides.
        this.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));

        // SAFETY: the view implements the action, and outlives the button.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Choose File…"),
                Some(owner),
                Some(sel!(openFile:)),
                mtm,
            )
        };
        button.setControlSize(NSControlSize::Large);
        // Return makes it the default button.
        button.setKeyEquivalent(ns_string!("\r"));
        button.sizeToFit();
        this.addSubview(&button);
        let _ = this.ivars().choose_button.set(button);
        this.setAccessibilityElement(true);
        this.update();
        this
    }

    /// Shows a file, replacing any other.
    pub fn open(&self, path: PathBuf) {
        self.ivars().model.borrow_mut().open(path);
        self.ivars().raster.borrow_mut().clear();
        self.analyse();
        self.renew_settings();
        self.update();
        if let Some(window) = self.window() {
            // The file may have come from Finder while the window was in the Dock or closed.
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
            window.makeKeyAndOrderFront(None);
        }
    }

    /// Restores remembered settings, and reports later changes to them.
    pub fn remember_view(&self, view: View, on_change: impl Fn(View) + 'static) {
        self.ivars().model.borrow_mut().set_view(view);
        *self.ivars().on_view_change.borrow_mut() = Some(Box::new(on_change));
    }

    /// Gives `holder` a menu of the current file's settings, now and whenever the file or what's
    /// known of it changes.
    ///
    /// The menu is a new one each time, because a toolbar item hides the first item of a menu that
    /// is filled again.
    pub fn provide_settings(&self, holder: impl Fn(&NSMenu) + 'static) {
        holder(&menu::settings(self, &self.ivars().model.borrow()));
        self.ivars().settings_holders.borrow_mut().push(Box::new(holder));
    }

    fn renew_settings(&self) {
        for holder in &*self.ivars().settings_holders.borrow() {
            holder(&menu::settings(self, &self.ivars().model.borrow()));
        }
    }

    pub fn apply(&self, command: Command) {
        let effect = self.ivars().model.borrow_mut().apply(command);
        if effect == Effect::Reanalyse {
            self.analyse();
        }
        if effect != Effect::Nothing {
            self.report_view();
        }
        let setting = self.ivars().model.borrow().setting(command);
        self.notify(&setting);
        self.update();
    }

    fn report_view(&self) {
        let view = self.ivars().model.borrow().view();
        if let Some(on_change) = &*self.ivars().on_view_change.borrow() {
            on_change(view);
        }
    }

    /// Whether an analysis is still running.
    pub fn is_busy(&self) -> bool {
        self.ivars().model.borrow().is_busy()
    }

    /// Collects news from the analysis and redraws.
    pub fn refresh(&self) {
        let news = self.ivars().model.borrow_mut().collect();
        if news.details {
            self.renew_settings();
        }
        if let Some(notice) = &news.notice {
            self.notify(notice);
        }
        if news.finished {
            if let Some(timer) = self.ivars().timer.take() {
                timer.invalidate();
            }
            if let Some(toolbar) = self.window().and_then(|window| window.toolbar()) {
                toolbar.validateVisibleItems();
            }
        }
        self.update();
        if news.opened {
            self.greet();
        }
    }

    /// Marks the end of opening a file, whether it worked or not.
    fn greet(&self) {
        // Pictures drawn without a window are tests, which shouldn't leave traces.
        if self.window().is_none() {
            return;
        }
        let model = self.ivars().model.borrow();
        self.announce(&model.spoken());
        if model.has_picture()
            && let Some(url) = model.path().and_then(NSURL::from_file_path)
        {
            NSDocumentController::sharedDocumentController(self.mtm())
                .noteNewRecentDocumentURL(&url);
        }
    }

    /// Mentions something for a moment, without getting in the way.
    pub fn notify(&self, text: &str) {
        self.announce(text);
        *self.ivars().notice.borrow_mut() = Some(text.to_owned());
        let timer = self.start_timer(NOTICE, sel!(hideNotice:), false);
        if let Some(previous) = self.ivars().notice_timer.replace(Some(timer)) {
            previous.invalidate();
        }
        self.setNeedsDisplay(true);
    }

    /// Has VoiceOver say something.
    fn announce(&self, text: &str) {
        let Some(window) = self.window() else { return };
        let (text, priority) =
            (NSString::from_str(text), NSNumber::new_isize(NSAccessibilityPriorityLevel::High.0));
        let (text, priority): (&AnyObject, &AnyObject) = (text.as_ref(), priority.as_ref());
        // SAFETY: a window is an accessibility element, and these keys take text and a number.
        unsafe {
            let details = NSDictionary::from_slices(
                &[NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey],
                &[text, priority],
            );
            NSAccessibilityPostNotificationWithUserInfo(
                window.as_ref(),
                NSAccessibilityAnnouncementRequestedNotification,
                Some(&details),
            );
        }
    }

    /// The picture as a PNG, unless one is still being made.
    fn finished_png(&self) -> Option<Retained<NSData>> {
        // The timer pauses while a menu is open, so there may be news that hasn't been seen.
        self.refresh();
        if self.is_busy() {
            self.notify("Still analysing");
            return None;
        }
        let png = self.png();
        if png.is_none() {
            self.notify("The picture couldn’t be made");
        }
        png
    }

    /// The picture as shown now, under a heading with the file's name and format.
    pub fn png(&self) -> Option<Retained<NSData>> {
        let scale = self.scale();
        let bounds = self.bounds().size;
        let size = NSSize::new(bounds.width, bounds.height + scene::HEADER);
        // SAFETY: AppKit allocates the pixels, in a common format.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                (size.width * scale) as isize,
                (size.height * scale) as isize,
                8, 4, true, false, NSDeviceRGBColorSpace, 0, 0,
            )
        }?;
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?.CGContext();
        CGContext::translate_ctm(Some(&context), 0.0, size.height * scale);
        CGContext::scale_ctm(Some(&context), scale, -scale);

        NSGraphicsContext::saveGraphicsState_class();
        let context = NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, true);
        NSGraphicsContext::setCurrentContext(Some(&context));
        let draw = RcBlock::new(|| self.draw(size, scene::HEADER));
        self.effectiveAppearance().performAsCurrentDrawingAppearance(&draw);
        NSGraphicsContext::restoreGraphicsState_class();
        // Other apps then show it at the size it had in the window.
        bitmap.setSize(size);

        // SAFETY: no properties are passed.
        unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }
    }

    /// Draws everything into an area whose first `header` points are for a heading.
    fn draw(&self, size: NSSize, header: f64) {
        scene::background(size);
        let model = self.ivars().model.borrow();
        let plot = scene::plot(size, header);
        let message = model.message();
        if let Some(message) = &message {
            self.placard(message).draw();
        } else {
            if header > 0.0 {
                scene::header(size, &model.name(), &model.full_description());
            }
            self.draw_picture(&model, plot);
        }
        // What only the person at the window needs isn't part of a saved image.
        if header > 0.0 {
            return;
        }
        if message.is_none()
            && let Some(at) = self.ivars().pointer.get()
            && let Some(text) = describe_point(&model, plot, at)
        {
            scene::readout(plot, at, &text);
        }
        if let Some(notice) = &*self.ivars().notice.borrow() {
            scene::notice(plot, notice);
        }
    }

    fn draw_picture(&self, model: &Model, plot: NSRect) {
        let View { palette, range, .. } = model.view();
        let mut raster = self.ivars().raster.borrow_mut();
        if let Some(session) = model.session() {
            // While the window is being resized, stretch the picture instead of redoing it.
            let rows = if self.inLiveResize() && raster.rows() > 0 {
                raster.rows()
            } else {
                (plot.size.height * self.scale()) as usize
            };
            raster.update(&session.progress(), rows, (palette, range));
        }
        scene::spectrogram(plot, &mut raster);
        scene::color_scale(plot, palette, range);
        if let Some(info) = model.info() {
            scene::axes(plot, info.seconds(), info.sample_rate);
        }
    }

    fn placard(&self, message: &Message) -> Placard {
        let button = self.ivars().choose_button.get();
        let height = button.map_or(0.0, |button| button.frame().size.height);
        Placard::new(self.bounds().size, message, height)
    }

    /// Shows the button below a message, and hides it when there is a picture.
    fn place_button(&self) {
        let Some(button) = self.ivars().choose_button.get() else { return };
        let message = self.ivars().model.borrow().message();
        if let Some(message) = &message {
            let (area, size) = (self.bounds().size, button.frame().size);
            let x = ((area.width - size.width) / 2.0).round();
            let y = self.placard(message).button_top().round();
            button.setFrameOrigin(NSPoint::new(x, y));
        }
        let was_hidden = button.isHidden();
        button.setHidden(message.is_none());
        // With full keyboard access the button may have had the keys, which settings need now.
        if !was_hidden
            && message.is_none()
            && let Some(window) = self.window()
        {
            window.makeFirstResponder(Some(self));
        }
    }

    fn analyse(&self) {
        let columns = self.columns();
        self.ivars().model.borrow_mut().analyse(columns);
        if self.ivars().timer.borrow().is_none() {
            let timer = self.start_timer(REFRESH, sel!(tick:), true);
            *self.ivars().timer.borrow_mut() = Some(timer);
        }
    }

    fn start_timer(&self, seconds: f64, action: Sel, repeats: bool) -> Retained<NSTimer> {
        let target: &AnyObject = self.as_ref();
        // SAFETY: every action used here takes the timer. The timer keeps the view alive until
        // it's done.
        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                seconds, target, action, None, repeats,
            )
        }
    }

    /// Pixels per point.
    fn scale(&self) -> f64 {
        self.window().map_or(2.0, |window| window.backingScaleFactor())
    }

    /// One column for each pixel across the plot.
    fn columns(&self) -> usize {
        (scene::plot(self.bounds().size, 0.0).size.width * self.scale()) as usize
    }

    /// Analyses the file again if the plot's width no longer matches its columns.
    fn fit_columns(&self) {
        let fits = {
            let model = self.ivars().model.borrow();
            let columns = model.session().map(|session| session.columns);
            // A file that couldn't be read won't do better at another width.
            model.message().is_some() || columns.is_none_or(|columns| columns == self.columns())
        };
        if !fits {
            self.analyse();
        }
    }

    /// Moves the readout, or hides it if the point is outside the plot.
    pub fn point_at(&self, point: Option<NSPoint>) {
        let plot = scene::plot(self.bounds().size, 0.0);
        let point = point.filter(|p| {
            let (x, y) = (p.x - plot.origin.x, p.y - plot.origin.y);
            x >= 0.0 && y >= 0.0 && x < plot.size.width && y < plot.size.height
        });
        if self.ivars().pointer.replace(point) != point {
            self.setNeedsDisplay(true);
        }
    }

    fn set_dropping(&self, dropping: bool) {
        self.ivars().dropping.set(dropping);
        self.setNeedsDisplay(true);
    }

    /// Brings everything around the picture up to date.
    fn update(&self) {
        self.setNeedsDisplay(true);
        self.place_button();
        let model = self.ivars().model.borrow();
        // SAFETY: constants that AppKit always provides.
        let role = unsafe {
            if model.message().is_some() {
                NSAccessibilityGroupRole
            } else {
                NSAccessibilityImageRole
            }
        };
        self.setAccessibilityRole(Some(role));
        self.setAccessibilityLabel(Some(&NSString::from_str(&model.spoken())));
        if let (Some(window), Some(path)) = (self.window(), model.path()) {
            window.setTitle(&NSString::from_str(&model.name()));
            window.setSubtitle(&NSString::from_str(&model.description()));
            window.setRepresentedURL(NSURL::from_file_path(path).as_deref());
        }
    }

    pub fn copy_to(&self, pasteboard: &NSPasteboard) {
        let Some(png) = self.finished_png() else { return };
        pasteboard.clearContents();
        // SAFETY: a constant that AppKit always provides.
        let copied = pasteboard.setData_forType(Some(&png), unsafe { NSPasteboardTypePNG });
        self.notify(if copied { "Copied" } else { "Couldn’t copy" });
    }

    fn choose_file(&self) {
        let panel = NSOpenPanel::openPanel(self.mtm());
        // No filter: FFmpeg reads formats that macOS has no name for.
        if panel.runModal() == NSModalResponseOK
            && let Some(path) = panel.URL().and_then(|url| url.to_file_path())
        {
            self.open(path);
        }
    }

    fn choose_image(&self) {
        let Some(png) = self.finished_png() else { return };
        let panel = NSSavePanel::savePanel(self.mtm());
        // SAFETY: a constant that the system always provides.
        panel.setAllowedContentTypes(&NSArray::from_slice(&[unsafe { UTTypePNG }]));
        let name = self.ivars().model.borrow().image_name() + ".png";
        panel.setNameFieldStringValue(&NSString::from_str(&name));
        if panel.runModal() != NSModalResponseOK {
            return;
        }
        let Some(url) = panel.URL() else { return };
        // Atomic, so that a full disk doesn't cost the picture being replaced.
        if let Err(error) = png.writeToURL_options_error(&url, NSDataWritingOptions::Atomic) {
            NSAlert::alertWithError(&error, self.mtm()).runModal();
        }
    }
}

/// The time, frequency and level at a point in the plot.
fn describe_point(model: &Model, plot: NSRect, at: NSPoint) -> Option<String> {
    let progress = model.session()?.progress();
    let (info, grid) = (model.info()?, progress.grid.as_ref()?);
    let across = (at.x - plot.origin.x) / plot.size.width;
    let down = (at.y - plot.origin.y) / plot.size.height;
    if !(0.0..1.0).contains(&across) || !(0.0..1.0).contains(&down) {
        return None;
    }

    // As many decimals as the pointer can tell apart.
    let decimals = match info.seconds() / plot.size.width {
        ..0.05 => 2,
        ..0.5 => 1,
        _ => 0,
    };
    let time = ruler::time((across * info.seconds() * 1000.0) as i32, decimals);
    let hertz = (1.0 - down) * f64::from(info.sample_rate) / 2.0;
    let frequency = match hertz {
        ..1000.0 => format!("{hertz:.0} Hz"),
        _ => format!("{:.2} kHz", hertz / 1000.0),
    };
    let mut text = format!("{time}   {frequency}");
    let column = (across * grid.columns() as f64) as usize;
    if column < progress.filled {
        let rows = plot.size.height as usize;
        let level = grid.level(column, (down * rows as f64) as usize, rows);
        text += &match level.is_finite() {
            true => format!("   {}", ruler::level(level.round() as i32)),
            false => "   silent".to_owned(),
        };
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::testing::{Folder, finish, sound};

    #[test]
    fn a_point_is_described_by_what_is_there() {
        // A second of silence, then a second of a loud tone at 1 kHz.
        let tone = |i: u16| if i < 8000 { 0.0 } else { (TAU * f32::from(i % 8) / 8.0).sin() };
        let samples: Vec<_> = (0..16_000).map(|i| (tone(i) * 32767.0) as i16).collect();
        let folder = Folder::new("point");
        let mut model = Model::default();
        model.open(folder.write("tone.au", &sound(&samples, samples.len())));
        model.analyse(200);
        finish(&model);
        model.collect();

        // A point across is a hundredth of a second, and a point up is 40 Hz.
        let plot = scene::rect(50.0, 20.0, 200.0, 100.0);
        let describe = |x, up| describe_point(&model, plot, NSPoint::new(50.0 + x, 120.0 - up));
        assert_eq!(describe(150.5, 25.5).unwrap(), "0:01.50   1.02 kHz   0 dB");
        assert_eq!(describe(50.5, 12.5).unwrap(), "0:00.50   500 Hz   silent");
        assert!(!describe(150.5, 75.5).unwrap().ends_with(" 0 dB"));
        assert_eq!(describe(-1.0, 50.0), None);
        assert_eq!(describe(200.0, 50.0), None);
    }
}
