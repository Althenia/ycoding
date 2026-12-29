use crate::{attention, keyboard, preferences};
use std::{
    cell::RefCell,
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    ptr::{null, null_mut},
    rc::Rc,
    sync::{LazyLock, mpsc},
};

type Id = *mut c_void;
type Sel = *const c_void;
const NIL: Id = null_mut();
#[cfg(target_arch = "aarch64")]
type Bool = bool;
#[cfg(target_arch = "x86_64")]
type Bool = i8;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityAnnouncementKey: Id;
    static NSAccessibilityPriorityKey: Id;
    static NSAccessibilityAnnouncementRequestedNotification: Id;
    fn NSAccessibilityPostNotificationWithUserInfo(element: Id, notification: Id, user_info: Id);
}

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(
        class: Id,
        selector: Sel,
        implementation: *const (),
        encoding: *const c_char,
    ) -> Bool;
    fn objc_msgSend();
}

unsafe extern "C" {
    fn uuid_generate_random(bytes: *mut u8);
}

macro_rules! msg {
    ($obj:expr, $name:literal $(, $arg:expr => $ty:ty)*; $ret:ty) => {{
        let object = $obj;
        let selector = sel($name);
        unsafe {
            let action: unsafe extern "C" fn(Id, Sel $(, $ty)*) -> $ret =
                transmute(objc_msgSend as *const ());
            action(object, selector $(, $arg)*)
        }
    }};
    ($obj:expr, $name:literal $(, $arg:expr => $ty:ty)*) => {
        msg!($obj, $name $(, $arg => $ty)*; ())
    };
}

fn class(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}
fn sel(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}
fn ns(value: &str) -> Id {
    let string = msg!(class(c"NSString"), c"alloc"; Id);
    let string = msg!(string, c"initWithBytes:length:encoding:", value.as_ptr() => *const u8, value.len() => usize, 4usize => usize; Id);
    msg!(string, c"autorelease"; Id)
}

fn rust_string(string: Id) -> String {
    let bytes = msg!(string, c"UTF8String"; *const u8);
    if bytes.is_null() {
        return String::new();
    }
    let len = msg!(string, c"lengthOfBytesUsingEncoding:", 4usize => usize; usize);
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes, len) }).into_owned()
}

pub(crate) fn copy_pairing_secret(text: &str) -> bool {
    let board = msg!(class(c"NSPasteboard"), c"generalPasteboard"; Id);
    write_pairing_secret(board, text)
}

fn write_pairing_secret(board: Id, text: &str) -> bool {
    if board.is_null() {
        return false;
    }
    let content = ns(text);
    let kind = ns("public.utf8-plain-text");
    if content.is_null() || kind.is_null() {
        return false;
    }
    let _ = msg!(board, c"clearContents"; isize);
    msg!(board, c"setString:forType:", content => Id, kind => Id; Bool) != (false as Bool)
}

#[cfg(all(test, feature = "visual-fixture"))]
#[test]
fn pairing_copy_round_trips_exact_text_on_a_private_appkit_pasteboard() {
    let board = msg!(class(c"NSPasteboard"), c"pasteboardWithUniqueName"; Id);
    assert!(!board.is_null());
    let sample = "fixture-only pairing value ✓";
    let copied = write_pairing_secret(board, sample);
    let observed =
        rust_string(msg!(board, c"stringForType:", ns("public.utf8-plain-text") => Id; Id));
    msg!(board, c"releaseGlobally");
    assert!(copied && observed == sample);
    assert!(!write_pairing_secret(NIL, sample));
}

pub(crate) fn uuid(prefix: &str) -> String {
    let mut bytes = [0u8; 16];
    unsafe {
        uuid_generate_random(bytes.as_mut_ptr());
    }
    let mut output = String::with_capacity(prefix.len() + 36);
    output.push_str(prefix);
    for (index, byte) in bytes.iter().enumerate() {
        use std::fmt::Write;
        if matches!(index, 4 | 6 | 8 | 10) {
            output.push('-');
        }
        let _ = write!(output, "{byte:02x}");
    }
    output
}

pub(crate) fn announce(app: Id, announcement: &str, error: bool) {
    let number = msg!(class(c"NSNumber"), c"numberWithInteger:", if error { 90isize } else { 50isize } => isize; Id);
    let keys = unsafe { [NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey] };
    let values = [ns(announcement), number];
    let info = msg!(class(c"NSDictionary"), c"dictionaryWithObjects:forKeys:count:", values.as_ptr() => *const Id, keys.as_ptr() => *const Id, 2usize => usize; Id);
    unsafe {
        NSAccessibilityPostNotificationWithUserInfo(
            app,
            NSAccessibilityAnnouncementRequestedNotification,
            info,
        );
    }
}

fn subclass(parent: &CStr, title: &CStr, methods: &[(&CStr, *const (), &CStr)]) -> Option<Id> {
    let result = unsafe { objc_allocateClassPair(class(parent), title.as_ptr(), 0) };
    if result.is_null() {
        return None;
    }
    for (selector, method, encoding) in methods {
        if unsafe { class_addMethod(result, sel(selector), *method, encoding.as_ptr()) }
            == (false as Bool)
        {
            return None;
        }
    }
    unsafe {
        objc_registerClassPair(result);
    }
    Some(result)
}

fn menu(app: Id, handler: Id) -> [(Id, MenuAction); 4] {
    fn entry(menu: Id, title: &str, action: Sel, key: &str) -> Id {
        let item = msg!(class(c"NSMenuItem"), c"alloc"; Id);
        let item = msg!(item, c"initWithTitle:action:keyEquivalent:", ns(title) => Id, action => Sel, ns(key) => Id; Id);
        msg!(menu, c"addItem:", item => Id);
        msg!(item, c"autorelease"; Id)
    }
    fn submenu(main: Id, title: &str) -> Id {
        let menu = msg!(class(c"NSMenu"), c"alloc"; Id);
        let menu = msg!(menu, c"initWithTitle:", ns(title) => Id; Id);
        let item = entry(main, title, null(), "");
        msg!(item, c"setSubmenu:", menu => Id);
        msg!(menu, c"autorelease"; Id)
    }
    let main = msg!(class(c"NSMenu"), c"new"; Id);
    fn divider(menu: Id) {
        let item = msg!(class(c"NSMenuItem"), c"separatorItem"; Id);
        msg!(menu, c"addItem:", item => Id);
    }
    let application = submenu(main, "YCoding Desktop");
    entry(
        application,
        "About YCoding Desktop",
        sel(c"orderFrontStandardAboutPanel:"),
        "",
    );
    divider(application);
    let settings = entry(application, "Settings…", sel(c"performAction:"), ",");
    msg!(settings, c"setTarget:", handler => Id);
    divider(application);
    entry(application, "Hide YCoding Desktop", sel(c"hide:"), "h");
    let hide_others = entry(
        application,
        "Hide Others",
        sel(c"hideOtherApplications:"),
        "h",
    );
    const COMMAND: usize = 1 << 20;
    const OPTION: usize = 1 << 19;
    const CONTROL: usize = 1 << 18;
    const SHIFT: usize = 1 << 17;
    msg!(hide_others, c"setKeyEquivalentModifierMask:", (COMMAND | OPTION) => usize);
    entry(application, "Show All", sel(c"unhideAllApplications:"), "");
    divider(application);
    entry(application, "Quit YCoding Desktop", sel(c"terminate:"), "q");
    let file = submenu(main, "File");
    let new_chat = entry(file, "New Chat", sel(c"performAction:"), "n");
    msg!(new_chat, c"setTarget:", handler => Id);
    let live = entry(file, "Live Control…", sel(c"performAction:"), "");
    msg!(live, c"setTarget:", handler => Id);
    divider(file);
    entry(file, "Close", sel(c"performClose:"), "w");
    let edit = submenu(main, "Edit");
    entry(edit, "Undo", sel(c"undo:"), "z");
    let redo = entry(edit, "Redo", sel(c"redo:"), "z");
    msg!(redo, c"setKeyEquivalentModifierMask:", (COMMAND | SHIFT) => usize);
    divider(edit);
    for (title, action, key) in [
        ("Cut", c"cut:", "x"),
        ("Copy", c"copy:", "c"),
        ("Paste", c"paste:", "v"),
        ("Paste and Match Style", c"pasteAsPlainText:", ""),
        ("Delete", c"delete:", ""),
        ("Select All", c"selectAll:", "a"),
    ] {
        entry(edit, title, sel(action), key);
    }
    divider(edit);
    let find = entry(edit, "Find in Conversation…", sel(c"performAction:"), "f");
    msg!(find, c"setTarget:", handler => Id);
    let view = submenu(main, "View");
    let fullscreen = entry(view, "Toggle Full Screen", sel(c"toggleFullScreen:"), "f");
    msg!(fullscreen, c"setKeyEquivalentModifierMask:", (COMMAND | CONTROL) => usize);
    let window = submenu(main, "Window");
    entry(window, "Minimize", sel(c"performMiniaturize:"), "m");
    entry(window, "Zoom", sel(c"performZoom:"), "");
    divider(window);
    entry(window, "Bring All to Front", sel(c"arrangeInFront:"), "");
    msg!(app, c"setWindowsMenu:", window => Id);
    msg!(app, c"setMainMenu:", main => Id);
    msg!(main, c"release");
    [
        (find, MenuAction::Find),
        (settings, MenuAction::Settings),
        (new_chat, MenuAction::NewChat),
        (live, MenuAction::LiveControl),
    ]
}

const NOTIFICATION_FAILED: &str = "Attention notification could not be delivered.";

enum NotificationResult {
    Authorization(attention::Access),
    Delivery { epoch: u64, accepted: bool },
}

pub(crate) struct AttentionOutput {
    pub settings: preferences::Attention,
    pub notice: Option<String>,
    attention_sound: Id,
    pub authorization: attention::NotificationAuthorization,
    wake: async_channel::Sender<()>,
    notification_epoch: u64,
    notification_sender: mpsc::Sender<NotificationResult>,
    notification_receiver: mpsc::Receiver<NotificationResult>,
}

impl AttentionOutput {
    pub fn new(settings: preferences::Attention, wake: async_channel::Sender<()>) -> Self {
        let (notification_sender, notification_receiver) = mpsc::channel();
        Self {
            settings,
            notice: None,
            attention_sound: NIL,
            authorization: Default::default(),
            wake,
            notification_epoch: 0,
            notification_sender,
            notification_receiver,
        }
    }

    pub fn clear_notifications(&mut self) {
        self.authorization.clear_pending();
    }

    pub fn reset(&mut self) {
        self.notification_epoch = self.notification_epoch.wrapping_add(1);
        self.notice = None;
        self.authorization.clear_pending();
        self.stop_attention_sound();
    }
    fn stop_attention_sound(&mut self) {
        if self.attention_sound != NIL {
            msg!(self.attention_sound, c"stop"; Bool);
            msg!(self.attention_sound, c"release");
            self.attention_sound = NIL;
        }
    }

    fn post_notification(&mut self, alert: &attention::Notification) -> bool {
        let center = msg!(class(c"UNUserNotificationCenter"), c"currentNotificationCenter"; Id);
        let content = msg!(class(c"UNMutableNotificationContent"), c"new"; Id);
        if center == NIL || content == NIL {
            if content != NIL {
                msg!(content, c"release");
            }
            return false;
        }
        msg!(content, c"setTitle:", ns(&alert.title) => Id);
        msg!(content, c"setBody:", ns(alert.body()) => Id);
        let request = msg!(class(c"UNNotificationRequest"), c"requestWithIdentifier:content:trigger:", ns(&uuid("attention")) => Id, content => Id, NIL => Id; Id);
        msg!(content, c"release");
        if request == NIL {
            return false;
        }
        let wake = self.wake.clone();
        let sender = self.notification_sender.clone();
        let epoch = self.notification_epoch;
        let completion = block2::RcBlock::new(move |error: Id| {
            let _ = sender.send(NotificationResult::Delivery {
                epoch,
                accepted: error == NIL,
            });
            let _ = wake.try_send(());
        });
        msg!(center, c"addNotificationRequest:withCompletionHandler:", request => Id, block2::RcBlock::as_ptr(&completion).cast::<c_void>() => Id);
        true
    }

    pub fn check_access(&mut self, request: bool) {
        if !self.settings.enabled || !self.settings.notifications {
            return;
        }
        let started = if request {
            self.authorization.request()
        } else {
            self.authorization.recheck()
        };
        if !started {
            return;
        }
        let center = msg!(class(c"UNUserNotificationCenter"), c"currentNotificationCenter"; Id);
        if center == NIL {
            self.authorization.fail();
            return;
        }
        let wake = self.wake.clone();
        let sender = self.notification_sender.clone();
        let finish = move |result| {
            let _ = sender.send(NotificationResult::Authorization(result));
            let _ = wake.try_send(());
        };
        if request {
            let completion =
                block2::RcBlock::new(move |allowed: objc2::runtime::Bool, error: Id| {
                    finish(if error != NIL {
                        attention::Access::Failed
                    } else if allowed.as_bool() {
                        attention::Access::Allowed
                    } else {
                        attention::Access::Denied
                    });
                });
            msg!(center, c"requestAuthorizationWithOptions:completionHandler:", 4usize => usize, block2::RcBlock::as_ptr(&completion).cast::<c_void>() => Id);
        } else {
            let completion = block2::RcBlock::new(move |settings: Id| {
                if settings == NIL {
                    finish(attention::Access::Failed);
                    return;
                }
                finish(match msg!(settings, c"authorizationStatus"; isize) {
                    0 => attention::Access::Undetermined,
                    1 => attention::Access::Denied,
                    2..=4 => attention::Access::Allowed,
                    _ => attention::Access::Failed,
                });
            });
            msg!(center, c"getNotificationSettingsWithCompletionHandler:", block2::RcBlock::as_ptr(&completion).cast::<c_void>() => Id);
        }
    }

    pub fn drain(&mut self, focused: bool) -> bool {
        let mut changed = false;
        while let Ok(result) = self.notification_receiver.try_recv() {
            changed = true;
            match result {
                NotificationResult::Authorization(access) => {
                    for alert in self.authorization.finish(access, self.settings, focused) {
                        if !self.post_notification(&alert) {
                            self.notice = Some(NOTIFICATION_FAILED.into());
                        }
                    }
                }
                NotificationResult::Delivery { epoch, accepted } => {
                    if epoch != self.notification_epoch {
                        continue;
                    }
                    if !accepted {
                        self.notice = Some(NOTIFICATION_FAILED.into());
                        self.check_access(false);
                    } else if self.notice.as_deref() == Some(NOTIFICATION_FAILED) {
                        self.notice = None;
                    }
                }
            }
        }
        changed
    }

    pub fn effect(
        &mut self,
        effect: attention::Effect,
        source: Option<(&crate::ui::State, &serde_json::Value)>,
    ) {
        let failed = match effect {
            attention::Effect::Stop => {
                self.stop_attention_sound();
                false
            }
            attention::Effect::Play(sound, volume) => {
                self.stop_attention_sound();
                if volume == 0.0 {
                    return;
                }
                let bytes = sound.audio(self.settings.cue);
                let data = msg!(class(c"NSData"), c"dataWithBytes:length:", bytes.as_ptr() => *const u8, bytes.len() => usize; Id);
                let sound = msg!(class(c"NSSound"), c"alloc"; Id);
                let sound = msg!(sound, c"initWithData:", data => Id; Id);
                if sound == NIL {
                    true
                } else {
                    self.attention_sound = sound;
                    msg!(sound, c"setVolume:", volume as f32 => f32);
                    msg!(sound, c"play"; Bool) == (false as Bool)
                }
            }
            attention::Effect::Notify(kind) => {
                let Some((state, event)) = source else { return };
                let alert = attention::Notification::for_event(kind, self.settings, state, event);
                if let Some(alert) = self.authorization.schedule(alert) {
                    !self.post_notification(&alert)
                } else {
                    if self.authorization.allowed().is_none() {
                        self.check_access(false);
                    }
                    false
                }
            }
        };
        if failed {
            let notice = if matches!(effect, attention::Effect::Notify(_)) {
                NOTIFICATION_FAILED
            } else {
                "Attention sound could not be played. Check your audio output."
            };
            self.notice = Some(notice.into());
        }
    }
}

#[cfg(test)]
#[test]
fn native_notification_failure_recovers_on_the_next_delivery_and_resets_with_the_connection() {
    let (wake, _wakeups) = async_channel::bounded(1);
    let mut output = AttentionOutput::new(
        preferences::Attention {
            enabled: true,
            ..Default::default()
        },
        wake,
    );
    let sender = output.notification_sender.clone();
    let epoch = output.notification_epoch;
    assert!(output.authorization.begin());
    sender
        .send(NotificationResult::Delivery {
            epoch,
            accepted: false,
        })
        .unwrap();
    assert!(output.drain(false));
    assert_eq!(output.notice.as_deref(), Some(NOTIFICATION_FAILED));
    sender
        .send(NotificationResult::Authorization(
            attention::Access::Allowed,
        ))
        .unwrap();
    sender
        .send(NotificationResult::Delivery {
            epoch,
            accepted: true,
        })
        .unwrap();
    assert!(output.drain(false));
    assert_eq!(output.notice, None);
    output.reset();
    sender
        .send(NotificationResult::Delivery {
            epoch,
            accepted: false,
        })
        .unwrap();
    output.drain(false);
    assert_eq!(output.notice, None);
    assert!(!output.drain(false));
}

impl Drop for AttentionOutput {
    fn drop(&mut self) {
        self.reset();
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MenuAction {
    Find,
    Settings,
    NewChat,
    LiveControl,
}

type MenuHandler = Box<dyn Fn(MenuAction)>;
struct MenuTarget {
    owner: Id,
    items: [(Id, MenuAction); 4],
    handler: MenuHandler,
}

const MENU_CLASS: &CStr = c"YCodingDesktopMenuTarget";
static MENU_REGISTERED: LazyLock<bool> = LazyLock::new(|| {
    subclass(
        c"NSObject",
        MENU_CLASS,
        &[(c"performAction:", perform_menu_action as *const (), c"v@:@")],
    )
    .is_some()
});

thread_local! { static MENU: RefCell<Option<MenuTarget>> = const { RefCell::new(None) }; }

extern "C" fn perform_menu_action(owner: Id, _: Sel, sender: Id) {
    MENU.with_borrow(|menu| {
        if let Some(menu) = menu
            && menu.owner == owner
            && let Some((_, action)) = menu.items.iter().find(|(item, _)| *item == sender)
        {
            (menu.handler)(*action);
        }
    });
}

pub(crate) struct WindowServices {
    menu_target: Id,
    monitor: Id,
}

impl WindowServices {
    pub fn install(
        window: Id,
        handler: Option<MenuHandler>,
        keys: Rc<dyn Fn(keyboard::KeyInput, bool, bool) -> bool>,
    ) -> Result<Self, &'static str> {
        if window.is_null() {
            return Err("Could not attach macOS window services.");
        }
        let app = msg!(class(c"NSApplication"), c"sharedApplication"; Id);
        let mut menu_target = NIL;
        if let Some(handler) = handler {
            if !*MENU_REGISTERED {
                return Err("Could not initialize the Desktop menu.");
            }
            menu_target = msg!(class(MENU_CLASS), c"new"; Id);
            if menu_target.is_null() {
                return Err("Could not initialize the Desktop menu.");
            }
            MENU.with_borrow_mut(|target| {
                *target = Some(MenuTarget {
                    owner: menu_target,
                    items: menu(app, menu_target),
                    handler,
                })
            });
        }
        let block = block2::RcBlock::new(move |event: Id| {
            if msg!(event, c"window"; Id) != window {
                return event;
            }
            let responder = msg!(window, c"firstResponder"; Id);
            let editable = msg!(responder, c"isKindOfClass:", class(c"NSTextView") => Id; Bool)
                != (false as Bool);
            let composing = editable && msg!(responder, c"hasMarkedText"; Bool) != (false as Bool);
            let modal = !msg!(app, c"modalWindow"; Id).is_null()
                || !msg!(window, c"attachedSheet"; Id).is_null();
            let characters = rust_string(msg!(event, c"charactersIgnoringModifiers"; Id));
            let flags = msg!(event, c"modifierFlags"; usize);
            let repeat = msg!(event, c"isARepeat"; Bool) != (false as Bool);
            let input = keyboard::event_input(&characters, flags, repeat, composing);
            if keys(input, editable, modal) {
                NIL
            } else {
                event
            }
        });
        let monitor = msg!(class(c"NSEvent"), c"addLocalMonitorForEventsMatchingMask:handler:", 1usize << 10 => usize, block2::RcBlock::as_ptr(&block).cast::<c_void>() => Id; Id);
        Ok(Self {
            menu_target,
            monitor,
        })
    }
}

impl Drop for WindowServices {
    fn drop(&mut self) {
        if !self.monitor.is_null() {
            msg!(class(c"NSEvent"), c"removeMonitor:", self.monitor => Id);
        }
        if self.menu_target.is_null() {
            return;
        }
        if MENU
            .with_borrow_mut(|target| target.take_if(|menu| menu.owner == self.menu_target))
            .is_some()
        {
            let app = msg!(class(c"NSApplication"), c"sharedApplication"; Id);
            msg!(app, c"setWindowsMenu:", NIL => Id);
            msg!(app, c"setMainMenu:", NIL => Id);
        }
        msg!(self.menu_target, c"release");
    }
}

pub(crate) mod audition;
pub(crate) mod media;
