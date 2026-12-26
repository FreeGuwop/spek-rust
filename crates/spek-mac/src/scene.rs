//! Draws the spectrogram, its axes and its messages into the current graphics context, which must
//! have its origin at the top left. The window and saved images use the same functions.

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCompositingOperation, NSFont, NSFontAttributeName,
    NSFontWeightRegular, NSForegroundColorAttributeName, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSImageSymbolConfiguration, NSRectFill, NSStringDrawing, NSWorkspace,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    kCGColorSpaceSRGB,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use spek_core::{ColorTable, Palette, Range};

use crate::model::Message;
use crate::ruler;
use crate::session::Progress;

/// Space around the plot for the axes.
const LEFT: f64 = 74.0;
const RIGHT: f64 = 92.0;
const TOP: f64 = 16.0;
const BOTTOM: f64 = 38.0;

pub const HEADER: f64 = 52.0;
const CORNER: f64 = 6.0;
const TICK: f64 = 5.0;
const TICK_GAP: f64 = 4.0;
const SCALE_GAP: f64 = 14.0;
const SCALE_WIDTH: f64 = 10.0;

pub fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

/// Where the spectrogram goes in an area of this size. Its size is never negative.
pub fn plot(size: NSSize, top: f64) -> NSRect {
    let width = (size.width - LEFT - RIGHT).max(0.0);
    let height = (size.height - top - TOP - BOTTOM).max(0.0);
    rect(LEFT, top + TOP, width, height)
}

/// The coloured image of a grid, updated as columns arrive.
pub struct Raster {
    /// Which grid this is a picture of, from [`Progress::grid_id`].
    grid_id: u64,
    columns: usize,
    rows: usize,
    pixels: Vec<[u8; 4]>,
    painted: usize,
    coloring: (Palette, Range),
    colors: ColorTable,
    image: Option<CFRetained<CGImage>>,
    is_complete: bool,
    /// The last complete picture, which shows through until the new one is.
    behind: Option<CFRetained<CGImage>>,
}

const CLEAR: [u8; 4] = [0; 4];

impl Default for Raster {
    fn default() -> Self {
        let (palette, range) = (Palette::default(), Range::default());
        Self {
            grid_id: 0,
            columns: 0,
            rows: 0,
            pixels: Vec::new(),
            painted: 0,
            coloring: (palette, range),
            colors: ColorTable::new(palette, range),
            image: None,
            is_complete: false,
            behind: None,
        }
    }
}

impl Raster {
    /// Starts another picture of the same file. The old one stays behind it, so that changing a
    /// setting or the window's size doesn't make the plot flash.
    fn restart(&mut self) {
        if self.is_complete {
            self.make_image();
            self.behind = self.image.take();
        }
        self.wipe();
    }

    /// Forgets every picture.
    pub fn clear(&mut self) {
        self.behind = None;
        self.wipe();
    }

    fn wipe(&mut self) {
        self.pixels.fill(CLEAR);
        self.painted = 0;
        self.image = None;
        self.is_complete = false;
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Paints the columns that are new.
    pub fn update(&mut self, progress: &Progress, rows: usize, (palette, range): (Palette, Range)) {
        let Some(grid) = &progress.grid else { return };
        if self.grid_id != progress.grid_id {
            self.grid_id = progress.grid_id;
            self.restart();
        }
        if (self.columns, self.rows) != (grid.columns(), rows) {
            (self.columns, self.rows) = (grid.columns(), rows);
            self.pixels.resize(self.columns * rows, CLEAR);
            self.wipe();
        }
        if self.coloring != (palette, range) {
            self.coloring = (palette, range);
            self.colors = ColorTable::new(palette, range);
            self.painted = 0;
        }
        if self.painted < progress.filled {
            for column in self.painted..progress.filled {
                grid.paint_column(column, &self.colors, &mut self.pixels);
            }
            self.painted = progress.filled;
            self.image = None;
        }
        if progress.outcome.is_some() {
            self.is_complete = true;
            self.behind = None;
        }
    }

    fn make_image(&mut self) {
        if self.image.is_none() && !self.pixels.is_empty() {
            self.image = make_image(&self.pixels, self.columns, self.rows);
        }
    }

    fn draw(&mut self, target: NSRect) {
        self.make_image();
        for image in [&self.behind, &self.image].into_iter().flatten() {
            draw_image(image, target);
        }
    }
}

fn make_image(pixels: &[[u8; 4]], width: usize, height: usize) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(pixels.as_flattened());
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: the data holds exactly `height` rows of `width` four-byte pixels.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::PremultipliedLast.0),
            Some(&provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

fn draw_image(image: &CGImage, target: NSRect) {
    if let Some(context) = NSGraphicsContext::currentContext() {
        context.setImageInterpolation(NSImageInterpolation::High);
    }
    let image = NSImage::initWithCGImage_size(NSImage::alloc(), image, target.size);
    draw_ns_image(&image, target);
}

fn draw_ns_image(image: &NSImage, target: NSRect) {
    // SAFETY: there are no hints to get wrong.
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            target,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            1.0,
            true,
            None,
        );
    }
}

/// A piece of text with its measured size.
struct Label {
    text: Retained<NSString>,
    attributes: Retained<NSDictionary<NSAttributedStringKey, AnyObject>>,
    size: NSSize,
}

impl Label {
    fn new(text: &str, font: &NSFont, color: &NSColor) -> Self {
        let text = NSString::from_str(text);
        let (font, color): (&AnyObject, &AnyObject) = (font.as_ref(), color.as_ref());
        // SAFETY: these keys take a font and a colour.
        unsafe {
            let attributes = NSDictionary::from_slices(
                &[NSFontAttributeName, NSForegroundColorAttributeName],
                &[font, color],
            );
            let size = text.sizeWithAttributes(Some(&attributes));
            Self { text, attributes, size }
        }
    }

    fn draw(&self, x: f64, y: f64) {
        // SAFETY: as above.
        unsafe { self.text.drawAtPoint_withAttributes(NSPoint::new(x, y), Some(&self.attributes)) }
    }

    /// Shortens the text to fit, dropping the middle so that a file's extension stays visible.
    fn fitted(text: &str, font: &NSFont, color: &NSColor, width: f64) -> Self {
        let label = Self::new(text, font, color);
        if label.size.width <= width {
            return label;
        }
        let characters: Vec<char> = text.chars().collect();
        let shortened = |kept: usize| {
            let (head, tail) = (kept.div_ceil(2), kept / 2);
            let head: String = characters[..head].iter().collect();
            let tail: String = characters[characters.len() - tail..].iter().collect();
            Self::new(&format!("{head}…{tail}"), font, color)
        };
        let (mut low, mut high) = (0, characters.len());
        while high - low > 1 {
            let middle = (low + high) / 2;
            if shortened(middle).size.width <= width { low = middle } else { high = middle }
        }
        shortened(low)
    }
}

fn axis_font() -> Retained<NSFont> {
    // SAFETY: a constant that AppKit always provides.
    NSFont::monospacedDigitSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular })
}

/// For text on the window's background, other than titles. AppKit's own secondary colour is too
/// faint at these sizes.
fn text_color() -> Retained<NSColor> {
    let color = NSColor::labelColor();
    if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast() {
        return color;
    }
    color.colorWithAlphaComponent(0.6)
}

fn axis_label(text: &str) -> Label {
    Label::new(text, &axis_font(), &text_color())
}

fn line(from: (f64, f64), to: (f64, f64), width: f64) {
    let line = NSBezierPath::bezierPath();
    line.setLineWidth(width);
    line.moveToPoint(NSPoint::new(from.0, from.1));
    line.lineToPoint(NSPoint::new(to.0, to.1));
    line.stroke();
}

/// Sets its own colour, because drawing a label changes the one in use.
fn tick_mark(from: (f64, f64), to: (f64, f64)) {
    text_color().setStroke();
    line(from, to, 1.0);
}

pub fn background(size: NSSize) {
    NSColor::windowBackgroundColor().setFill();
    NSRectFill(rect(0.0, 0.0, size.width, size.height));
}

/// Draws a file's name and format above the plot, for saved images.
pub fn header(size: NSSize, name: &str, description: &str) {
    let width = size.width - LEFT - RIGHT;
    let name =
        Label::fitted(name, &NSFont::boldSystemFontOfSize(14.0), &NSColor::labelColor(), width);
    name.draw(LEFT, 16.0);
    let font = NSFont::systemFontOfSize(12.0);
    Label::fitted(description, &font, &text_color(), width).draw(LEFT, 36.0);
}

pub fn spectrogram(plot: NSRect, raster: &mut Raster) {
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(plot, CORNER, CORNER).addClip();
    // Not black, which would look like silence where there is only nothing yet.
    NSColor::quaternaryLabelColor().setFill();
    NSBezierPath::fillRect(plot);
    raster.draw(plot);
    NSGraphicsContext::restoreGraphicsState_class();
}

/// Labels time along the bottom and frequency up the side.
pub fn axes(plot: NSRect, seconds: f64, sample_rate: u32) {
    let (left, top) = (plot.origin.x, plot.origin.y);
    let (right, bottom) = (left + plot.size.width, top + plot.size.height);
    let end = (seconds * 1000.0) as i32;
    let widest = if end < 10_000 { ruler::time(0, 2) } else { ruler::time(end, 0) };
    let room = axis_label(&widest).size.width * 1.6;
    for tick in ruler::ticks(0, end, ruler::TIME_STEPS, plot.size.width, room) {
        let x = (left + plot.size.width * f64::from(tick) / f64::from(end.max(1))).min(right);
        tick_mark((x, bottom + 2.0), (x, bottom + 2.0 + TICK));
        let label = axis_label(&ruler::time_label(tick));
        label.draw(x - label.size.width / 2.0, bottom + 2.0 + TICK + TICK_GAP);
    }

    let highest = (sample_rate / 2) as i32;
    let room = axis_label("0").size.height * 2.2;
    for tick in ruler::ticks(0, highest, ruler::FREQUENCY_STEPS, plot.size.height, room) {
        let y = bottom - plot.size.height * f64::from(tick) / f64::from(highest.max(1));
        tick_mark((left - 2.0 - TICK, y), (left - 2.0, y));
        let label = axis_label(&ruler::frequency(tick));
        let x = left - 2.0 - TICK - TICK_GAP - label.size.width;
        label.draw(x, y - label.size.height / 2.0);
    }
}

/// Draws the palette with the levels its colours stand for.
pub fn color_scale(plot: NSRect, palette: Palette, range: Range) {
    let bar = rect(
        plot.origin.x + plot.size.width + SCALE_GAP,
        plot.origin.y,
        SCALE_WIDTH,
        plot.size.height,
    );
    let steps = 256;
    let pixels: Vec<[u8; 4]> = (0..steps)
        .rev()
        .map(|step| palette.color(step as f32 / (steps - 1) as f32))
        .map(|[r, g, b]| [r, g, b, 255])
        .collect();
    NSGraphicsContext::saveGraphicsState_class();
    let radius = SCALE_WIDTH / 2.0;
    let outline = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, radius, radius);
    outline.addClip();
    if let Some(image) = make_image(&pixels, 1, steps) {
        draw_image(&image, bar);
    }
    NSGraphicsContext::restoreGraphicsState_class();
    // Keeps the white end visible on a white window.
    NSColor::separatorColor().setStroke();
    outline.stroke();

    let (low, high) = (range.low as i32, range.high as i32);
    let x = bar.origin.x + SCALE_WIDTH + 2.0;
    let room = axis_label("0").size.height * 2.2;
    for tick in ruler::ticks(low, high, ruler::LEVEL_STEPS, bar.size.height, room) {
        let up = f64::from(tick - low) / f64::from(high - low);
        let y = bar.origin.y + bar.size.height * (1.0 - up);
        tick_mark((x, y), (x + TICK, y));
        let label = axis_label(&ruler::level(tick));
        label.draw(x + TICK + TICK_GAP, y - label.size.height / 2.0);
    }
}

/// White text on a dark pill, readable over any picture.
struct Pill {
    label: Label,
    size: NSSize,
}

impl Pill {
    fn new(text: &str, width: f64) -> Self {
        let label = Label::fitted(text, &axis_font(), &NSColor::whiteColor(), width - 16.0);
        let size = NSSize::new(label.size.width + 16.0, label.size.height + 8.0);
        Self { label, size }
    }

    fn draw(&self, x: f64, y: f64) {
        black(0.75).setFill();
        let area = rect(x, y, self.size.width, self.size.height);
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, 6.0, 6.0).fill();
        self.label.draw(x + 8.0, y + 4.0);
    }
}

fn black(alpha: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, alpha)
}

/// Marks a point in the plot and says what is there.
pub fn readout(plot: NSRect, at: NSPoint, text: &str) {
    let (right, bottom) = (plot.origin.x + plot.size.width, plot.origin.y + plot.size.height);
    // The dark edges keep the lines visible on a bright picture.
    for (color, width) in
        [(black(0.4), 3.0), (NSColor::whiteColor().colorWithAlphaComponent(0.8), 1.0)]
    {
        color.setStroke();
        line((plot.origin.x, at.y), (right, at.y), width);
        line((at.x, plot.origin.y), (at.x, bottom), width);
    }

    let pill = Pill::new(text, plot.size.width);
    let NSSize { width, height } = pill.size;
    // Below and right of the pointer, unless that would leave the plot.
    let x = if at.x + 12.0 + width > right { at.x - 12.0 - width } else { at.x + 12.0 };
    let y = if at.y + 12.0 + height > bottom { at.y - 12.0 - height } else { at.y + 12.0 };
    pill.draw(x.max(plot.origin.x + 4.0), y.max(plot.origin.y + 4.0));
}

/// Mentions something at the top of the plot.
pub fn notice(plot: NSRect, text: &str) {
    let pill = Pill::new(text, plot.size.width);
    let x = plot.origin.x + (plot.size.width - pill.size.width) / 2.0;
    pill.draw(x, plot.origin.y + 12.0);
}

/// A symbol and text in the middle of the window, with room for a button below.
pub struct Placard {
    symbol: Option<Retained<NSImage>>,
    title: Label,
    detail: Label,
    center: f64,
    top: f64,
}

impl Placard {
    /// `button` is the button's height.
    pub fn new(size: NSSize, message: &Message, button: f64) -> Self {
        let width = size.width - 48.0;
        let bold = NSFont::boldSystemFontOfSize(17.0);
        let font = NSFont::systemFontOfSize(13.0);
        let mut placard = Self {
            symbol: symbol_image(message.symbol, 52.0, &NSColor::secondaryLabelColor()),
            title: Label::fitted(message.title, &bold, &NSColor::labelColor(), width),
            detail: Label::fitted(&message.detail, &font, &text_color(), width),
            center: size.width / 2.0,
            top: 0.0,
        };
        placard.top = (size.height - placard.button_top() - button) / 2.0;
        placard
    }

    fn title_top(&self) -> f64 {
        self.top + self.symbol.as_ref().map_or(0.0, |symbol| symbol.size().height + 16.0)
    }

    fn detail_top(&self) -> f64 {
        self.title_top() + self.title.size.height + 6.0
    }

    pub fn button_top(&self) -> f64 {
        let has_detail = self.detail.size.width > 0.0;
        let detail_height = if has_detail { self.detail.size.height + 6.0 } else { 0.0 };
        self.title_top() + self.title.size.height + detail_height + 16.0
    }

    pub fn draw(&self) {
        if let Some(symbol) = &self.symbol {
            let NSSize { width, height } = symbol.size();
            draw_ns_image(symbol, rect(self.center - width / 2.0, self.top, width, height));
        }
        self.title.draw(self.center - self.title.size.width / 2.0, self.title_top());
        self.detail.draw(self.center - self.detail.size.width / 2.0, self.detail_top());
    }
}

fn symbol_image(name: &str, points: f64, color: &NSColor) -> Option<Retained<NSImage>> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    // SAFETY: a constant that AppKit always provides.
    let weight = unsafe { NSFontWeightRegular };
    let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(points, weight);
    let color = NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    image.imageWithSymbolConfiguration(&size.configurationByApplyingConfiguration(&color))
}

/// Shows that a dragged file can be dropped.
pub fn drop_highlight(size: NSSize) {
    let accent = NSColor::controlAccentColor();
    let area = rect(4.0, 4.0, size.width - 8.0, size.height - 8.0);
    let outline = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area, 10.0, 10.0);
    accent.colorWithAlphaComponent(0.12).setFill();
    outline.fill();
    accent.setStroke();
    outline.setLineWidth(3.0);
    outline.stroke();
}

#[cfg(test)]
mod tests {
    use spek_core::Grid;

    use super::*;
    use crate::session::Outcome;

    #[test]
    fn the_last_picture_shows_through_until_the_next_is_complete() {
        let mut raster = Raster::default();
        let mut update = |clear, grid_id, filled| {
            if clear {
                raster.clear();
            }
            let outcome = (filled == 2).then_some(Outcome::Complete(None));
            let grid = Some(Grid::new(3, 2));
            let progress = Progress { grid, grid_id, filled, outcome, ..Progress::default() };
            raster.update(&progress, 4, (Palette::Heat, Range::default()));
            assert_eq!(raster.painted, filled);
            raster.behind.is_some()
        };
        assert!(!update(false, 1, 2));
        assert!(update(false, 2, 1));
        // Starting again before the new picture is complete keeps the last whole one.
        assert!(update(false, 3, 1));
        assert!(!update(false, 3, 2));
        // So does going back to it.
        assert!(update(false, 4, 1));
        assert!(!update(false, 3, 2));
        // Another file's picture must never show.
        assert!(!update(true, 5, 1));
    }
}
