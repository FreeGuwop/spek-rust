//! Draws the real view in its main states, light and dark, without showing a window. The pictures are
//! left in `target/tmp` for a look.
//!
//! AppKit needs the main thread, so this runs without the usual test harness.

use std::cell::Cell;
use std::f32::consts::TAU;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSApplication, NSBitmapImageFileType, NSControlStateValueOn, NSMenu,
    NSMenuItem, NSMenuItemValidation, NSMenuToolbarItem, NSPasteboard, NSPasteboardTypePNG, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSSize, NSString};
use spek_core::{Palette, Range};
use spek_mac::canvas::Canvas;
use spek_mac::model::{Choice, Command, View};

const RATE: u32 = 44_100;
const SIZE: NSSize = NSSize { width: 900.0, height: 500.0 };

struct Picture {
    width: usize,
    height: usize,
    channels: usize,
    dots_per_metre: Option<u32>,
    data: Vec<u8>,
}

impl Picture {
    fn read(path: &Path) -> Self {
        let decoder = png::Decoder::new(std::io::BufReader::new(fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut data = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut data).unwrap();
        let (width, height) = (info.width as usize, info.height as usize);
        let dots_per_metre = reader.info().pixel_dims.map(|dims| dims.xppu);
        Self { width, height, channels: info.color_type.samples(), dots_per_metre, data }
    }

    /// The colour at a position from 0 to 1 across and down.
    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let (x, y) = ((x * self.width as f64) as usize, (y * self.height as f64) as usize);
        let start = (y * self.width + x) * self.channels;
        self.data[start..start + 3].try_into().unwrap()
    }
}

/// Whether anything is drawn on the background within an area of a saved image, in points.
fn has_ink(picture: &Picture, (left, right): (f64, f64), (top, bottom): (f64, f64)) -> bool {
    let color = |x: usize, y: usize| {
        picture.at(x as f64 / picture.width as f64, y as f64 / picture.height as f64)
    };
    let background = brightness(color(1, 1));
    let dots = |from: f64, to: f64| (from * 2.0) as usize..(to * 2.0) as usize;
    dots(top, bottom)
        .flat_map(|y| dots(left, right).map(move |x| (x, y)))
        .any(|(x, y)| brightness(color(x, y)).abs_diff(background) > 60)
}

fn brightness(color: [u8; 3]) -> u32 {
    color.iter().map(|&value| u32::from(value)).sum()
}

/// Eight seconds of stereo: on the left a rising tone over faint noise, with a loud beat every
/// second; on the right one steady tone.
fn write_sound(path: &Path) {
    let frames = RATE * 8;
    let mut data = Vec::new();
    let (mut phase, mut noise) = (0.0f32, 1u32);
    for i in 0..frames {
        let time = i as f32 / RATE as f32;
        phase = (phase + TAU * 200.0 * 90f32.powf(time / 8.0) / RATE as f32) % TAU;
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        let hiss = (noise as f32 / u32::MAX as f32 - 0.5) * 0.01;
        let beat = if time % 1.0 < 0.03 { hiss * 60.0 } else { 0.0 };
        let left = 0.4 * phase.sin() + 0.1 * (3.0 * phase).sin() + hiss + beat;
        let right = 0.5 * (TAU * 5512.5 * (i % 8) as f32 / RATE as f32).sin();
        for sample in [left, right] {
            data.extend_from_slice(&((sample * 32000.0) as i16).to_le_bytes());
        }
    }
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 4).to_le_bytes());
    wav.extend_from_slice(b"\x04\0\x10\0data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    fs::write(path, wav).unwrap();
}

fn wait(canvas: &Canvas) {
    let start = Instant::now();
    while canvas.is_busy() {
        assert!(start.elapsed() < Duration::from_secs(30), "analysis never finished");
        sleep(Duration::from_millis(5));
    }
    canvas.refresh();
}

/// Draws the view as the window would show it.
fn view(canvas: &Canvas, name: &str) -> Picture {
    let bitmap = canvas.bitmapImageRepForCachingDisplayInRect(canvas.bounds()).unwrap();
    canvas.cacheDisplayInRect_toBitmapImageRep(canvas.bounds(), &bitmap);
    // SAFETY: no properties are passed.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    save(png.unwrap().to_vec(), name)
}

fn save(png: Vec<u8>, name: &str) -> Picture {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.png"));
    fs::write(&path, png).unwrap();
    Picture::read(&path)
}

/// Chooses a setting from the menu by name, as a click would. Returns whether it is ticked then.
fn choose(settings: &NSMenu, submenu: &str, name: &str) -> bool {
    let submenu = settings.itemWithTitle(&NSString::from_str(submenu)).unwrap().submenu().unwrap();
    let index = submenu.indexOfItemWithTitle(&NSString::from_str(name));
    submenu.performActionForItemAtIndex(index);
    submenu.update();
    submenu.itemAtIndex(index).unwrap().state() == NSControlStateValueOn
}

/// The button for choosing a file.
fn button(canvas: &Canvas) -> Retained<NSView> {
    canvas.subviews().firstObject().unwrap()
}

/// Whether the Edit menu would offer to copy the picture.
fn can_copy(canvas: &Canvas, mtm: MainThreadMarker) -> bool {
    let item = NSMenuItem::new(mtm);
    // SAFETY: the canvas implements this action.
    unsafe { item.setAction(Some(sel!(copy:))) };
    canvas.validateMenuItem(&item)
}

fn canvas(dark: bool, mtm: MainThreadMarker) -> Retained<Canvas> {
    let canvas = Canvas::new(SIZE, mtm);
    // SAFETY: constants that AppKit always provides.
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    canvas.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
    canvas
}

fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    let sound = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("Rising tone.wav");
    write_sound(&sound);

    for (dark, theme) in [(false, "light"), (true, "dark")] {
        let check_background = |picture: &Picture| {
            let corner = brightness(picture.at(0.01, 0.99));
            assert!(if dark { corner < 200 } else { corner > 650 }, "{theme} background: {corner}");
        };

        let canvas = canvas(dark, mtm);
        check_background(&view(&canvas, &format!("{theme}-start")));
        assert!(!button(&canvas).isHidden());

        canvas.open("missing.flac".into());
        wait(&canvas);
        assert!(canvas.accessibilityLabel().unwrap().to_string().ends_with("missing.flac"));
        check_background(&view(&canvas, &format!("{theme}-error")));
        assert!(!can_copy(&canvas, mtm));

        // The details of a file whose audio is rubbish are known, but there's nothing to point at.
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spek-decode/tests/samples");
        let mut flac = fs::read(samples.join("2ch-48000Hz-16bps.flac")).unwrap();
        let audio = flac.len() / 8;
        flac[audio..].fill(0x55);
        let rubbish = sound.with_file_name("Rubbish.flac");
        fs::write(&rubbish, flac).unwrap();
        canvas.open(rubbish);
        wait(&canvas);
        let without = view(&canvas, &format!("{theme}-rubbish"));
        canvas.point_at(Some(NSPoint::new(500.0, 150.0)));
        let with = view(&canvas, &format!("{theme}-rubbish"));
        assert!(with.data == without.data, "{theme}: the readout covers a message");

        let toolbar_item = NSMenuToolbarItem::new(mtm);
        let holder = toolbar_item.clone();
        canvas.provide_settings(move |menu| holder.setMenu(menu));

        let copy = sound.with_file_name(format!("Copy {theme}.wav"));
        fs::copy(&sound, &copy).unwrap();
        canvas.open(copy.clone());
        wait(&canvas);
        assert_eq!(
            canvas.accessibilityLabel().unwrap().to_string(),
            format!(
                "Spectrogram of Copy {theme}.wav, left channel, 8 seconds, 0 to 22.05 kilohertz"
            )
        );
        // AppKit hides the first item of a toolbar menu in some cases, and this one matters.
        let first = toolbar_item.menu().itemAtIndex(0).unwrap();
        assert_eq!(first.title().to_string(), "Channel");
        assert!(!first.isHidden());
        assert!(button(&canvas).isHidden());
        canvas.point_at(Some(NSPoint::new(500.0, 150.0)));
        let picture = view(&canvas, &format!("{theme}-file"));
        check_background(&picture);
        // The plot looks the same in both themes: a loud beat at the start, then quiet hiss.
        let (loud, quiet) = (picture.at(0.0845, 0.5), picture.at(0.13, 0.5));
        assert!(loud[0] > quiet[0] + 80, "{theme}: {loud:?} {quiet:?}");

        // Every item does what it says, and what it changes is remembered.
        let seen = Rc::new(Cell::new(View::default()));
        let observer = Rc::clone(&seen);
        canvas.remember_view(View::default(), move |view| observer.set(view));
        let settings = toolbar_item.menu();
        let range = |low, high| Range { low, high };
        assert!(!choose(&settings, "Level Range", "Lower Top of Scale"));
        assert_eq!(seen.get().range, range(-120.0, -5.0));
        choose(&settings, "Level Range", "Lower Bottom of Scale");
        assert_eq!(seen.get().range, range(-125.0, -5.0));
        choose(&settings, "Level Range", "Raise Top of Scale");
        choose(&settings, "Level Range", "Raise Bottom of Scale");
        assert_eq!(seen.get().range, range(-120.0, 0.0));
        assert!(choose(&settings, "Palette", "Rainbow"));
        assert_eq!(seen.get().palette, Palette::Rainbow);
        choose(&settings, "FFT Size", "Larger");
        assert_eq!(seen.get().fft_bits, 12);
        choose(&settings, "FFT Size", "Smaller");
        assert_eq!(seen.get().fft_bits, 11);
        wait(&canvas);

        // Changing the palette recolours without another analysis.
        canvas.apply(Command::Pick(Choice::Palette, 2));
        assert!(!canvas.is_busy());
        let [r, g, b] = view(&canvas, &format!("{theme}-mono")).at(0.13, 0.5);
        assert!(r.abs_diff(g) < 6 && g.abs_diff(b) < 6, "{theme}: not grey: {r} {g} {b}");
        canvas.apply(Command::Pick(Choice::Palette, 1));

        // The right channel is a single tone a quarter of the way up.
        canvas.apply(Command::Pick(Choice::Channel, 1));
        wait(&canvas);
        let right = view(&canvas, &format!("{theme}-right"));
        let plot = |up: f64| (16.0 + (1.0 - up) * 446.0) / 500.0;
        assert!(brightness(right.at(0.3, plot(0.25))) > brightness(right.at(0.3, plot(0.6))) + 200);

        let saved = save(canvas.png().unwrap().to_vec(), &format!("{theme}-saved"));
        assert_eq!((saved.width, saved.height), (1800, 1104));
        assert_eq!(saved.dots_per_metre, Some(5669), "twice the usual 72 dots per inch");
        check_background(&saved);
        // The plot is 734 by 446 points, below the heading.
        let height = |up: f64| 68.0 + (1.0 - up) * 446.0;
        let frequency_tick =
            |up| has_ink(&saved, (68.0, 71.0), (height(up) - 1.0, height(up) + 1.0));
        for (kilohertz, marked) in [(2.0, true), (3.0, false), (20.0, true), (21.0, false)] {
            assert_eq!(frequency_tick(kilohertz / 22.05), marked, "{theme}: {kilohertz} kHz");
        }
        let tick = |x: f64, y: f64| saved.at(x / 900.0, y / 552.0);
        assert_eq!(tick(74.2, 518.0), tick(808.2, 518.0), "{theme}: ticks differ in colour");
        assert_eq!(tick(836.0, 68.2), tick(836.0, 514.2), "{theme}: ticks differ in colour");
        let scale = |up| brightness(saved.at(827.0 / 900.0, height(up) / 552.0));
        assert!(scale(0.98) > scale(0.02) + 500, "{theme}: the loudest colour belongs on top");
        // "−120 dB" is wider than "0 dB", and "22.05 kHz" than "0".
        let label = |x, up| has_ink(&saved, x, (height(up) - 5.0, height(up) + 5.0));
        let (hertz, level) = ((20.0, 50.0), (873.0, 880.0));
        assert!(label(hertz, 1.0) && !label(hertz, 0.0), "{theme}: high frequencies belong on top");
        assert!(label(level, 0.0) && !label(level, 1.0), "{theme}: low levels belong below");

        assert!(can_copy(&canvas, mtm));
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        canvas.copy_to(&pasteboard);
        // SAFETY: a constant that AppKit always provides.
        let copied = pasteboard.dataForType(unsafe { NSPasteboardTypePNG }).unwrap();
        assert_eq!(copied.to_vec(), canvas.png().unwrap().to_vec());
        // SAFETY: this takes nothing and returns nothing, and the pasteboard isn't used again.
        let _: () = unsafe { msg_send![&pasteboard, releaseGlobally] };

        // A new height needs no other analysis.
        canvas.setFrameSize(NSSize::new(900.0, 560.0));
        assert!(!canvas.is_busy());
        canvas.setFrameSize(NSSize::new(980.0, 560.0));
        wait(&canvas);

        // While a new picture is made, and if it can't be, the old one stays.
        fs::remove_file(copy).unwrap();
        canvas.point_at(None);
        canvas.setFrameSize(NSSize::new(1000.0, 560.0));
        canvas.apply(Command::Pick(Choice::FftSize, 6));
        let plot = |up: f64| (16.0 + (1.0 - up) * 506.0) / 560.0;
        for state in ["resizing", "gone"] {
            let picture = view(&canvas, &format!("{theme}-{state}"));
            let (tone, silence) = (picture.at(0.3, plot(0.25)), picture.at(0.3, plot(0.6)));
            assert!(brightness(tone) > brightness(silence) + 200, "{theme}, {state}");
            assert!(brightness(silence) < 100, "{theme}, {state}: {silence:?}");
            wait(&canvas);
        }

        // However little of the next file is ready, the last one's picture is gone.
        canvas.open(sound.clone());
        let next = view(&canvas, &format!("{theme}-next"));
        let (tone, silence) = (next.at(0.3, plot(0.25)), next.at(0.3, plot(0.6)));
        assert!(brightness(tone).abs_diff(brightness(silence)) < 100, "{theme}: {tone:?}");
    }
    println!("snapshot: ok");
}
