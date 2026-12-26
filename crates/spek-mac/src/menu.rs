//! Builds the menus. Each setting's menu item carries its command as a number.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSApplication, NSDocumentController, NSEventModifierFlags, NSMenu, NSMenuItem,
};
use objc2_foundation::NSString;

use crate::canvas::Canvas;
use crate::model::{Choice, Command, Model};

/// How far one key press moves the ends of the range, in dB.
const RANGE_STEP: i32 = 5;

const CHOICES: [Choice; 5] =
    [Choice::Palette, Choice::FftSize, Choice::Window, Choice::Channel, Choice::Stream];

/// Thousands say which command it is, and the rest is its value: an option's position, of which
/// FFmpeg allows fewer than a thousand, or a step, which can be negative and so has 500 added.
fn tag(command: Command) -> isize {
    let index = |choice| CHOICES.iter().position(|&c| c == choice).unwrap_or(0) as isize;
    let (kind, value) = match command {
        Command::Pick(choice, option) => (1 + index(choice), option as isize),
        Command::Step(choice, step) => (11 + index(choice), step as isize + 500),
        Command::Loudest(step) => (21, step as isize + 500),
        Command::Quietest(step) => (22, step as isize + 500),
        Command::ResetRange => (23, 0),
    };
    kind * 1000 + value
}

pub fn command(tag: isize) -> Option<Command> {
    let (kind, value) = (tag / 1000, tag % 1000);
    let step = value as i32 - 500;
    let choice = |index: isize| CHOICES.get(index as usize).copied();
    match kind {
        1..=5 => Some(Command::Pick(choice(kind - 1)?, value as usize)),
        11..=15 => Some(Command::Step(choice(kind - 11)?, step)),
        21 => Some(Command::Loudest(step)),
        22 => Some(Command::Quietest(step)),
        23 => Some(Command::ResetRange),
        _ => None,
    }
}

fn menu(title: &str, mtm: MainThreadMarker) -> Retained<NSMenu> {
    NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title))
}

/// Adds an item whose shortcut uses Command. Without a target, the active window or app gets it.
fn add(menu: &NSMenu, title: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: every action used here takes the sender as its only argument.
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    }
}

/// Adds an item that the canvas handles even when its window isn't active.
fn add_canvas_action(
    menu: &NSMenu,
    canvas: &Canvas,
    title: &str,
    action: Sel,
    key: &str,
) -> Retained<NSMenuItem> {
    let item = add(menu, title, action, key);
    let target: &AnyObject = canvas.as_ref();
    // SAFETY: the canvas implements every action passed here.
    unsafe { item.setTarget(Some(target)) };
    item
}

fn add_command(menu: &NSMenu, canvas: &Canvas, title: &str, command: Command, key: &str) {
    let item = add_canvas_action(menu, canvas, title, sel!(changeSetting:), key);
    item.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
    item.setTag(tag(command));
}

fn add_submenu(menu: &NSMenu, submenu: &NSMenu) {
    let item = NSMenuItem::new(menu.mtm());
    item.setTitle(&submenu.title());
    item.setSubmenu(Some(submenu));
    menu.addItem(&item);
}

fn add_separator(menu: &NSMenu) {
    menu.addItem(&NSMenuItem::separatorItem(menu.mtm()));
}

/// Makes a menu of every setting, leaving out choices that the file doesn't offer.
pub fn settings(canvas: &Canvas, model: &Model) -> Retained<NSMenu> {
    let mtm = canvas.mtm();
    let settings = &menu("Spectrogram", mtm);
    let add_choice = |choice, title: &str, (next, previous): (&str, &str), key: &str| {
        let options = model.options(choice);
        if options.len() < 2 {
            return;
        }
        let submenu = menu(title, mtm);
        for (index, option) in options.iter().enumerate() {
            add_command(&submenu, canvas, option, Command::Pick(choice, index), "");
        }
        add_separator(&submenu);
        add_command(&submenu, canvas, next, Command::Step(choice, 1), key);
        add_command(&submenu, canvas, previous, Command::Step(choice, -1), &key.to_uppercase());
        add_submenu(settings, &submenu);
    };
    let cycle = ("Next", "Previous");
    add_choice(Choice::Channel, "Channel", cycle, "c");
    add_choice(Choice::Stream, "Audio Stream", cycle, "s");
    if settings.numberOfItems() > 0 {
        add_separator(settings);
    }
    add_choice(Choice::Palette, "Palette", cycle, "p");

    let range = menu("Level Range", mtm);
    let add_range = |title, command, key| add_command(&range, canvas, title, command, key);
    add_range("Raise Top of Scale", Command::Loudest(RANGE_STEP), "u");
    add_range("Lower Top of Scale", Command::Loudest(-RANGE_STEP), "U");
    add_range("Raise Bottom of Scale", Command::Quietest(RANGE_STEP), "l");
    add_range("Lower Bottom of Scale", Command::Quietest(-RANGE_STEP), "L");
    add_separator(&range);
    add_range("Reset Range", Command::ResetRange, "");
    add_submenu(settings, &range);

    add_separator(settings);
    add_choice(Choice::FftSize, "FFT Size", ("Larger", "Smaller"), "w");
    add_choice(Choice::Window, "FFT Window", cycle, "f");
    settings.clone()
}

/// Fills a menu with the files opened lately.
pub fn fill_recent(recent: &NSMenu, canvas: &Canvas) {
    let documents = NSDocumentController::sharedDocumentController(recent.mtm());
    recent.removeAllItems();
    for url in documents.recentDocumentURLs() {
        let Some(name) = url.lastPathComponent() else { continue };
        let item = add_canvas_action(recent, canvas, &name.to_string(), sel!(openRecent:), "");
        // SAFETY: the canvas expects a URL.
        unsafe { item.setRepresentedObject(Some(&url)) };
    }
    if recent.numberOfItems() > 0 {
        add_separator(recent);
    }
    let clear = add(recent, "Clear Menu", sel!(clearRecentDocuments:), "");
    // SAFETY: this is the document controller's own action.
    unsafe { clear.setTarget(Some(&documents)) };
}

pub fn install(app: &NSApplication, canvas: &Canvas) {
    let mtm = app.mtm();
    let bar = menu("", mtm);

    let spek = menu("Spek", mtm);
    add(&spek, "About Spek", sel!(orderFrontStandardAboutPanel:), "");
    add_separator(&spek);
    add(&spek, "Hide Spek", sel!(hide:), "h");
    add(&spek, "Hide Others", sel!(hideOtherApplications:), "h")
        .setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    add(&spek, "Show All", sel!(unhideAllApplications:), "");
    add_separator(&spek);
    add(&spek, "Quit Spek", sel!(terminate:), "q");
    add_submenu(&bar, &spek);

    let file = menu("File", mtm);
    add_canvas_action(&file, canvas, "Open…", sel!(openFile:), "o");
    let recent = menu("Open Recent", mtm);
    recent.setDelegate(Some(ProtocolObject::from_ref(canvas)));
    add_submenu(&file, &recent);
    add_separator(&file);
    add(&file, "Close", sel!(performClose:), "w");
    add_canvas_action(&file, canvas, "Save as PNG…", sel!(saveImage:), "s");
    add_submenu(&bar, &file);

    // The Save dialog's text field needs these too.
    let edit = menu("Edit", mtm);
    add(&edit, "Cut", sel!(cut:), "x");
    add(&edit, "Copy", sel!(copy:), "c");
    add(&edit, "Paste", sel!(paste:), "v");
    add(&edit, "Select All", sel!(selectAll:), "a");
    add_submenu(&bar, &edit);

    let settings = NSMenuItem::new(mtm);
    bar.addItem(&settings);
    canvas.provide_settings(move |menu| settings.setSubmenu(Some(menu)));

    let window = menu("Window", mtm);
    add(&window, "Minimize", sel!(performMiniaturize:), "m");
    add(&window, "Zoom", sel!(performZoom:), "");
    add(&window, "Enter Full Screen", sel!(toggleFullScreen:), "f").setKeyEquivalentModifierMask(
        NSEventModifierFlags::Command | NSEventModifierFlags::Control,
    );
    add_submenu(&bar, &window);

    app.setMainMenu(Some(&bar));
    app.setWindowsMenu(Some(&window));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_survive_the_trip_through_a_menu_item() {
        let mut commands = vec![Command::ResetRange];
        for step in [-RANGE_STEP, -1, 1, RANGE_STEP] {
            commands.extend([Command::Loudest(step), Command::Quietest(step)]);
            commands.extend(CHOICES.map(|choice| Command::Step(choice, step)));
        }
        for option in [0, 1, 6, 63] {
            commands.extend(CHOICES.map(|choice| Command::Pick(choice, option)));
        }
        for original in commands {
            assert_eq!(command(tag(original)), Some(original));
        }
        assert_eq!(command(0), None);
    }
}
