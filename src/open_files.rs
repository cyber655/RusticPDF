//! PDFs that somebody opens with the app in the Finder (macOS). Other systems
//! start the app with the file as an argument.
//!
//! macOS sends a message instead, the first one even before there is a window.
//! The windowing library does not pass it on.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::NSApplicationWillFinishLaunchingNotification;
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSObject};
use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;

/// The names of the message and of the list of files in it.
const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

#[derive(Default)]
struct State {
    /// Files that came before the app was ready.
    waiting: Vec<PathBuf>,
    send: Option<Rc<dyn Fn(PathBuf)>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

define_class!(
    /// Gets the message.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Target;

    impl Target {
        #[unsafe(method(openFiles:reply:))]
        fn open_files(&self, message: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: takes a keyword and returns what is there under this name, if anything.
            let files: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![message, paramDescriptorForKeyword: DIRECT_OBJECT] };
            let Some(files) = files else { return };
            // They are counted from 1.
            for i in 1..=files.numberOfItems() {
                let url = files.descriptorAtIndex(i).and_then(|file| file.fileURLValue());
                if let Some(path) = url.and_then(|url| url.path()) {
                    receive(PathBuf::from(path.to_string()));
                }
            }
        }
    }
);

fn receive(path: PathBuf) {
    match STATE.with_borrow(|state| state.send.clone()) {
        Some(send) => send(path),
        None => STATE.with_borrow_mut(|state| state.waiting.push(path)),
    }
}

/// Call it before the app runs.
pub fn install() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let starting = RcBlock::new(move |_: NonNull<NSNotification>| {
        // SAFETY: the designated initializer of NSObject.
        let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
        // Only now, because macOS sets its own answer to the message just before.
        // SAFETY: the method exists and has the documented signature.
        unsafe {
            let _: () = msg_send![
                &NSAppleEventManager::sharedAppleEventManager(),
                setEventHandler: &*target as &AnyObject,
                andSelector: sel!(openFiles:reply:),
                forEventClass: CORE_EVENT,
                andEventID: OPEN_DOCUMENTS
            ];
        }
        // Nobody else keeps it alive. It lasts as long as the app.
        std::mem::forget(target);
    });
    // SAFETY: the block has the documented signature. The observer is meant to
    // last as long as the app.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationWillFinishLaunchingNotification),
            None,
            None,
            &starting,
        )
    };
    std::mem::forget(observer);
}

/// Call it once the app can open files. It gets those that came before, too.
pub fn connect(send: impl Fn(PathBuf) + 'static) {
    let waiting = STATE.with_borrow_mut(|state| {
        state.send = Some(Rc::new(send));
        std::mem::take(&mut state.waiting)
    });
    waiting.into_iter().for_each(receive);
}
