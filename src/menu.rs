//! The menus at the top of the screen. The windowing library makes only the
//! one of the app, next to the Apple menu.
//!
//! macOS gives the shortcuts shown here to the menus, not to the window.

use crate::app::commands::{Command, Item, NO_RECENT_FILES, State, app_menu, menus};
use eframe::egui::{Key, KeyboardShortcut};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use std::cell::RefCell;
use std::rc::Rc;

struct Ivars {
    send: Box<dyn Fn(Command)>,
    state: Rc<RefCell<State>>,
    /// An item has the index of its command as its tag.
    commands: RefCell<Vec<Command>>,
}

define_class!(
    /// Gets the clicks on the menu items and says which ones can be used.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Target;

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let Some(command) = self.command(item) else { return };
            if self.in_dialog() {
                self.pass_on(command);
            } else {
                (self.ivars().send)(command);
            }
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            self.command(item).is_some_and(|command| self.update(item, command))
        }
    }

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSMenuDelegate for Target {
        /// Called before the menu "Open Recent" opens.
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.list_recent_files(menu);
        }
    }
);

/// What the text fields in the dialogs of macOS understand.
fn action_in_dialog(command: Command) -> Option<objc2::runtime::Sel> {
    match command {
        Command::Undo => Some(sel!(undo:)),
        Command::Redo => Some(sel!(redo:)),
        Command::Cut => Some(sel!(cut:)),
        Command::Copy => Some(sel!(copy:)),
        Command::Paste | Command::PasteMatching => Some(sel!(paste:)),
        _ => None,
    }
}

impl Target {
    fn command(&self, item: &NSMenuItem) -> Option<Command> {
        self.ivars().commands.borrow().get(usize::try_from(item.tag()).ok()?).copied()
    }

    /// Sets the check mark and returns whether the item can be used.
    fn update(&self, item: &NSMenuItem, command: Command) -> bool {
        let state = self.ivars().state.borrow();
        let on = state.setting(command) == Some(true);
        item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        if self.in_dialog() { action_in_dialog(command).is_some() } else { state.allows(command) }
    }

    /// Whether a dialog of macOS is open, such as the one for saving.
    fn in_dialog(&self) -> bool {
        NSApplication::sharedApplication(self.mtm()).modalWindow().is_some()
    }

    fn pass_on(&self, command: Command) {
        let Some(action) = action_in_dialog(command) else { return };
        // SAFETY: all these actions take the sender, which may be missing.
        unsafe { NSApplication::sharedApplication(self.mtm()).sendAction_to_from(action, None, None) };
    }

    /// The same one every time, because some items are made again and again.
    fn tag(&self, command: Command) -> isize {
        let mut commands = self.ivars().commands.borrow_mut();
        let known = commands.iter().position(|c| *c == command);
        let index = known.unwrap_or_else(|| {
            commands.push(command);
            commands.len() - 1
        });
        index as isize
    }

    fn connect(&self, item: &NSMenuItem, command: Command) {
        item.setTag(self.tag(command));
        // SAFETY: `choose:` exists and takes the item.
        unsafe {
            item.setTarget(Some(self as &AnyObject));
            item.setAction(Some(sel!(choose:)));
        }
    }

    fn entry(&self, title: &str, shortcut: Option<KeyboardShortcut>, command: Command) -> Retained<NSMenuItem> {
        let item = bare_item(title, &shortcut.map(key_equivalent).unwrap_or_default(), self.mtm());
        self.connect(&item, command);
        item
    }

    fn item(&self, item: &Item) -> Retained<NSMenuItem> {
        match item {
            Item::Entry(title, shortcut, command) => self.entry(title, *shortcut, *command),
            Item::Menu(title, items) => self.menu(title, items),
            Item::RecentFiles(title) => self.recent_files(title),
            Item::Line => NSMenuItem::separatorItem(self.mtm()),
        }
    }

    /// An item that opens a menu with the given items.
    fn menu(&self, title: &str, items: &[Item]) -> Retained<NSMenuItem> {
        let menu = NSMenu::initWithTitle(self.mtm().alloc(), &NSString::from_str(title));
        for item in items {
            menu.addItem(&self.item(item));
        }
        let item = bare_item(title, "", self.mtm());
        item.setSubmenu(Some(&menu));
        item
    }

    /// An item that opens a menu with the files opened last.
    fn recent_files(&self, title: &str) -> Retained<NSMenuItem> {
        let item = self.menu(title, &[]);
        if let Some(menu) = item.submenu() {
            self.list_recent_files(&menu);
            menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        item
    }

    fn list_recent_files(&self, menu: &NSMenu) {
        menu.removeAllItems();
        let files = self.ivars().state.borrow().recent.clone();
        if files.is_empty() {
            // Without a command, it cannot be chosen.
            menu.addItem(&bare_item(NO_RECENT_FILES, "", self.mtm()));
        }
        for (i, file) in files.iter().enumerate() {
            let item = self.entry(&file.name, None, Command::OpenRecent(i));
            item.setToolTip(Some(&NSString::from_str(&file.place)));
            menu.addItem(&item);
        }
    }
}

/// ⌘ is always part of it; a capital letter also needs ⇧.
fn key_equivalent(shortcut: KeyboardShortcut) -> String {
    match shortcut.logical_key {
        Key::Plus => "+".into(),
        Key::Minus => "-".into(),
        Key::Comma => ",".into(),
        key if shortcut.modifiers.shift => key.name().to_uppercase(),
        key => key.name().to_lowercase(),
    }
}

fn bare_item(title: &str, key: &str, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    let (title, key) = (NSString::from_str(title), NSString::from_str(key));
    // SAFETY: there is no action that could be wrong.
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &title, None, &key) }
}

/// Call it once the app is running.
pub fn install(send: impl Fn(Command) + 'static, state: Rc<RefCell<State>>) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(bar) = NSApplication::sharedApplication(mtm).mainMenu() else { return };
    let send = move |command| {
        show_windows();
        send(command);
    };
    extend(&bar, send, state, mtm);
}

/// Brings windows back from the Dock, where they would not show what happens.
pub fn show_windows() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    for window in NSApplication::sharedApplication(mtm).windows() {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
    }
}

/// Completes a menu bar that so far has only the menu of the app.
pub fn extend(bar: &NSMenu, send: impl Fn(Command) + 'static, state: Rc<RefCell<State>>, mtm: MainThreadMarker) {
    let ivars = Ivars { send: Box::new(send), state, commands: RefCell::default() };
    let this = Target::alloc(mtm).set_ivars(ivars);
    // SAFETY: the designated initializer of NSObject.
    let target: Retained<Target> = unsafe { msg_send![super(this), init] };
    if let Some(app_menu) = bar.itemAtIndex(0).and_then(|i| i.submenu()) {
        extend_app_menu(&app_menu, &target);
    }
    for (title, items) in menus(true) {
        bar.addItem(&target.menu(title, &items));
    }
    // Menu items do not keep their target alive. It lasts as long as the app.
    std::mem::forget(target);
}

/// Replaces "About" at the top, adds the other items below it and spells the name
/// of the app right: the windowing library takes it from the executable.
fn extend_app_menu(menu: &NSMenu, target: &Target) {
    if menu.numberOfItems() > 0 {
        menu.removeItemAtIndex(0);
    }
    for (i, item) in (0..).zip(app_menu()) {
        menu.insertItem_atIndex(&target.item(&item), i);
    }
    for item in menu.itemArray() {
        if item.action() == Some(sel!(hide:)) {
            item.setTitle(&NSString::from_str("Hide RusticPDF"));
        } else if item.action() == Some(sel!(terminate:)) {
            item.setTitle(&NSString::from_str("Quit RusticPDF"));
            // By itself, it would end the app without asking about unsaved changes.
            target.connect(&item, Command::Quit);
        }
    }
}
