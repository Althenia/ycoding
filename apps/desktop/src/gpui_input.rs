use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::OnceLock,
};

use gpui::{
    App, Div, ElementId, FocusHandle, Focusable, NativeView, Role, Stateful, Window, div,
    prelude::*,
};
use objc2::{
    class,
    encode::{Encode, Encoding},
    msg_send,
    rc::{Allocated, Retained},
    runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel},
    sel,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Changed(String),
    TextPasted(String),
    FilesDropped(Vec<std::path::PathBuf>),
    CopyPasted { selected: String, cut: bool },
    ImagePasted(Result<std::sync::Arc<[u8]>, &'static str>),
    SelectionChanged { location: usize, length: usize },
    Command { command: InputCommand, shift: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputCommand {
    Enter,
    Tab,
    Backtab,
    Escape,
    Up,
    Down,
    Home,
    End,
}

type Handler = Rc<dyn Fn(InputEvent) -> bool>;
type EscapeWatcher = Rc<dyn Fn(Option<u64>)>;
thread_local! {
    static HANDLERS: RefCell<HashMap<usize, Handler>> = RefCell::new(HashMap::new());
    static ESCAPE_WATCHER: RefCell<Option<EscapeWatcher>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Ink {
    text: u32,
    placeholder: u32,
    field: u32,
    composer: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NativeRange {
    location: usize,
    length: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NativeSize {
    width: f64,
    height: f64,
}

unsafe impl Encode for NativeSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NativePoint {
    x: f64,
    y: f64,
}

unsafe impl Encode for NativePoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NativeRect {
    origin: NativePoint,
    size: NativeSize,
}

unsafe impl Encode for NativeRect {
    const ENCODING: Encoding =
        Encoding::Struct("CGRect", &[NativePoint::ENCODING, NativeSize::ENCODING]);
}

#[cfg(feature = "visual-fixture")]
unsafe impl objc2::encode::RefEncode for NativeRange {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

unsafe impl Encode for NativeRange {
    const ENCODING: Encoding = Encoding::Struct("_NSRange", &[usize::ENCODING, usize::ENCODING]);
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
}

pub(crate) fn watch_field_escape(watcher: EscapeWatcher) {
    ESCAPE_WATCHER.with(|slot| *slot.borrow_mut() = Some(watcher));
}

pub(crate) fn window_escape_is_spent() -> bool {
    if unsafe { pthread_main_np() } != 1 {
        return false;
    }
    let application: *mut AnyObject =
        unsafe { msg_send![class!(NSApplication), sharedApplication] };
    let window: *mut AnyObject = unsafe { msg_send![application, keyWindow] };
    let responder: *mut AnyObject = if window.is_null() {
        std::ptr::null_mut()
    } else {
        unsafe { msg_send![window, firstResponder] }
    };
    let composing = !responder.is_null() && {
        let answers: Bool =
            unsafe { msg_send![responder, respondsToSelector: sel!(hasMarkedText)] };
        answers.as_bool() && {
            let marked: Bool = unsafe { msg_send![responder, hasMarkedText] };
            marked.as_bool()
        }
    };
    composing || repeated_key_press()
}

pub(crate) fn current_key_press() -> Option<u64> {
    if unsafe { pthread_main_np() } != 1 {
        return None;
    }
    let application: *mut AnyObject =
        unsafe { msg_send![class!(NSApplication), sharedApplication] };
    let current: *mut AnyObject = unsafe { msg_send![application, currentEvent] };
    if current.is_null() {
        return None;
    }
    let kind: usize = unsafe { msg_send![current, type] };
    (kind == 10).then(|| {
        let timestamp: f64 = unsafe { msg_send![current, timestamp] };
        timestamp.to_bits()
    })
}

fn repeated_key_press() -> bool {
    let application: *mut AnyObject =
        unsafe { msg_send![class!(NSApplication), sharedApplication] };
    let current: *mut AnyObject = unsafe { msg_send![application, currentEvent] };
    if current.is_null() {
        return false;
    }
    let kind: usize = unsafe { msg_send![current, type] };
    kind == 10 && {
        let repeated: Bool = unsafe { msg_send![current, isARepeat] };
        repeated.as_bool()
    }
}

#[cfg(test)]
pub(crate) fn press_field_escape(composing: bool, repeated: bool, press: Option<u64>) -> bool {
    HANDLERS.with(|handlers| handlers.borrow_mut().insert(1, Rc::new(|_| true)));
    perform(1, sel!(cancelOperation:), composing, 0, repeated, press).as_bool()
}

extern "C" fn changed(_: &AnyObject, _: Sel, notification: *mut AnyObject) {
    let editor: *mut AnyObject = unsafe { msg_send![notification, object] };
    let Some(editor) = (unsafe { editor.as_ref() }) else {
        return;
    };
    let text: *mut AnyObject = unsafe { msg_send![editor, string] };
    let handler = HANDLERS.with(|handlers| {
        handlers
            .borrow()
            .get(&(editor as *const AnyObject as usize))
            .cloned()
    });
    if let Some(handler) = handler {
        handler(InputEvent::Changed(string(text)));
    }
}

extern "C" fn selection_changed(_: &AnyObject, _: Sel, notification: *mut AnyObject) {
    let editor: *mut AnyObject = unsafe { msg_send![notification, object] };
    if editor.is_null() {
        return;
    }
    let range: NativeRange = unsafe { msg_send![editor, selectedRange] };
    let handler = HANDLERS.with(|handlers| handlers.borrow().get(&(editor as usize)).cloned());
    if let Some(handler) = handler {
        handler(InputEvent::SelectionChanged {
            location: range.location,
            length: range.length,
        });
    }
}

extern "C" fn command(_: &AnyObject, _: Sel, editor: *mut AnyObject, selector: Sel) -> Bool {
    if editor.is_null() {
        return Bool::NO;
    }
    let marked: Bool = unsafe { msg_send![editor, hasMarkedText] };
    let application: *mut AnyObject =
        unsafe { msg_send![class!(NSApplication), sharedApplication] };
    let current: *mut AnyObject = unsafe { msg_send![application, currentEvent] };
    let flags: usize = if current.is_null() {
        0
    } else {
        unsafe { msg_send![current, modifierFlags] }
    };
    perform(
        editor as usize,
        selector,
        marked.as_bool(),
        flags,
        repeated_key_press(),
        current_key_press(),
    )
}

fn perform(
    editor: usize,
    selector: Sel,
    composing: bool,
    flags: usize,
    repeated: bool,
    press: Option<u64>,
) -> Bool {
    if composing {
        return Bool::NO;
    }
    let key = if selector == sel!(insertNewline:) {
        InputCommand::Enter
    } else if selector == sel!(insertTab:) {
        InputCommand::Tab
    } else if selector == sel!(insertBacktab:) {
        InputCommand::Backtab
    } else if selector == sel!(cancelOperation:) {
        InputCommand::Escape
    } else if selector == sel!(moveUp:) {
        InputCommand::Up
    } else if selector == sel!(moveDown:) {
        InputCommand::Down
    } else if selector == sel!(moveToBeginningOfDocument:) {
        InputCommand::Home
    } else if selector == sel!(moveToEndOfDocument:) {
        InputCommand::End
    } else {
        return Bool::NO;
    };
    let handler = HANDLERS.with(|handlers| handlers.borrow().get(&editor).cloned());
    let plain_escape = key == InputCommand::Escape && flags & (0xf << 17) == 0;
    if plain_escape
        && !repeated
        && handler.is_some()
        && let Some(watcher) = ESCAPE_WATCHER.with(|slot| slot.borrow().clone())
    {
        watcher(press);
    }
    Bool::new(handler.is_some_and(|handler| {
        handler(InputEvent::Command {
            command: key,
            shift: flags & (1 << 17) != 0,
        }) || plain_escape
    }))
}

extern "C" fn readable_types(editor: &AnyObject, _: Sel) -> *mut AnyObject {
    unsafe {
        let types: *mut AnyObject =
            msg_send![super(editor, class!(NSTextView)), readablePasteboardTypes];
        let png = native_string("public.png");
        let tiff = native_string("public.tiff");
        let images: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*png];
        let images: *mut AnyObject = msg_send![images, arrayByAddingObject: &*tiff];
        let file = native_string("public.file-url");
        let images: *mut AnyObject = msg_send![images, arrayByAddingObject: &*file];
        msg_send![images, arrayByAddingObjectsFromArray: types]
    }
}

extern "C" fn read_selection(
    editor: &AnyObject,
    _: Sel,
    board: *mut AnyObject,
    kind: *mut AnyObject,
) -> Bool {
    let editable: Bool = unsafe { msg_send![editor, isEditable] };
    let composing: Bool = unsafe { msg_send![editor, hasMarkedText] };
    if !editable.as_bool() {
        return Bool::NO;
    }
    if !composing.as_bool() {
        let event = match string(kind).as_str() {
            "public.png" | "public.tiff" => {
                unsafe { pasteboard_image_from(board) }.map(InputEvent::ImagePasted)
            }
            "public.utf8-plain-text" | "NSStringPboardType" | "public.file-url" => {
                let value: *mut AnyObject = unsafe { msg_send![board, stringForType: kind] };
                (!value.is_null()).then(|| InputEvent::TextPasted(string(value)))
            }
            _ => None,
        };
        if let Some(event) = event
            && let Some(handler) = HANDLERS.with(|handlers| {
                handlers
                    .borrow()
                    .get(&(editor as *const AnyObject as usize))
                    .cloned()
            })
            && handler(event)
        {
            return Bool::YES;
        }
    }
    unsafe {
        msg_send![super(editor, class!(NSTextView)), readSelectionFromPasteboard: board, type: kind]
    }
}

fn copy_placeholder(editor: &AnyObject, cut: bool) -> bool {
    let selected: NativeRange = unsafe { msg_send![editor, selectedRange] };
    if selected.length == 0 {
        return false;
    }
    let raw: *mut AnyObject = unsafe { msg_send![editor, string] };
    let text = string(raw);
    let start = crate::slash::byte_offset(&text, selected.location);
    let end = crate::slash::byte_offset(&text, selected.location.saturating_add(selected.length));
    let Some(selection) = text
        .get(start..end)
        .filter(|s| s.contains("[Pasted ~") && s.contains(']'))
    else {
        return false;
    };
    let handler = HANDLERS.with(|handlers| {
        handlers
            .borrow()
            .get(&(editor as *const AnyObject as usize))
            .cloned()
    });
    handler.is_some_and(|handler| {
        handler(InputEvent::CopyPasted {
            selected: selection.into(),
            cut,
        })
    })
}

extern "C" fn copy(editor: &AnyObject, _: Sel, sender: *mut AnyObject) {
    if !copy_placeholder(editor, false) {
        unsafe {
            let _: () = msg_send![super(editor, class!(NSTextView)), copy: sender];
        }
    }
}

extern "C" fn cut(editor: &AnyObject, _: Sel, sender: *mut AnyObject) {
    if !copy_placeholder(editor, true) {
        unsafe {
            let _: () = msg_send![super(editor, class!(NSTextView)), cut: sender];
        }
    }
}

unsafe fn pasteboard_image_from(
    board: *mut AnyObject,
) -> Option<Result<std::sync::Arc<[u8]>, &'static str>> {
    const TOO_LARGE: &str = "Clipboard images must be between 1 byte and 20 MiB.";
    const INVALID: &str = "The clipboard image could not be converted to PNG.";
    unsafe {
        if board.is_null() {
            return None;
        }
        let png_kind: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: c"public.png".as_ptr()];
        let png: *mut AnyObject = msg_send![board, dataForType: png_kind];
        let png_length: usize = if png.is_null() {
            0
        } else {
            msg_send![png, length]
        };
        let data = if png_length != 0 {
            png
        } else {
            let tiff_kind: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: c"public.tiff".as_ptr()];
            let tiff: *mut AnyObject = msg_send![board, dataForType: tiff_kind];
            if tiff.is_null() {
                return None;
            }
            let length: usize = msg_send![tiff, length];
            if length == 0 || length > crate::ui::DraftImage::MAX_BYTES {
                return Some(Err(TOO_LARGE));
            }
            let bitmap: *mut AnyObject =
                msg_send![class!(NSBitmapImageRep), imageRepWithData: tiff];
            if bitmap.is_null() {
                return Some(Err(INVALID));
            }
            let pixels_wide: usize = msg_send![bitmap, pixelsWide];
            let pixels_high: usize = msg_send![bitmap, pixelsHigh];
            if pixels_wide.saturating_mul(pixels_high) > 25_000_000 {
                return Some(Err("Clipboard image dimensions are too large."));
            }
            let properties: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
            // NSPNGFileType is 4 in NSBitmapImageFileType.
            msg_send![bitmap, representationUsingType: 4_usize, properties: properties]
        };
        if data.is_null() {
            return Some(Err(INVALID));
        }
        let length: usize = msg_send![data, length];
        if length == 0 || length > crate::ui::DraftImage::MAX_BYTES {
            return Some(Err(TOO_LARGE));
        }
        let bytes: *const c_void = msg_send![data, bytes];
        if bytes.is_null() {
            return Some(Err(INVALID));
        }
        let bytes = std::slice::from_raw_parts(bytes.cast::<u8>(), length);
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(Err(INVALID));
        }
        Some(Ok(std::sync::Arc::from(bytes)))
    }
}

extern "C" fn perform_drop(editor: &AnyObject, _: Sel, info: *mut AnyObject) -> Bool {
    unsafe {
        let board: *mut AnyObject = msg_send![info, draggingPasteboard];
        let items: *mut AnyObject = msg_send![board, pasteboardItems];
        let kind = native_string("public.file-url");
        let count: usize = msg_send![items, count];
        let mut paths = Vec::new();
        for index in 0..count.min(21) {
            let item: *mut AnyObject = msg_send![items, objectAtIndex: index];
            let value: *mut AnyObject = msg_send![item, stringForType: &*kind];
            if value.is_null() {
                continue;
            }
            let Some(path) = url::Url::parse(&string(value))
                .ok()
                .and_then(|url| url.to_file_path().ok())
            else {
                return Bool::NO;
            };
            paths.push(path);
        }
        if paths.is_empty() {
            return msg_send![super(editor, class!(NSTextView)), performDragOperation: info];
        }
        let editable: Bool = msg_send![editor, isEditable];
        let composing: Bool = msg_send![editor, hasMarkedText];
        let handler = HANDLERS.with(|handlers| {
            handlers
                .borrow()
                .get(&(editor as *const AnyObject as usize))
                .cloned()
        });
        Bool::new(
            editable.as_bool()
                && !composing.as_bool()
                && handler.is_some_and(|handler| handler(InputEvent::FilesDropped(paths))),
        )
    }
}

fn composer_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new(c"YCodingGPUIComposer", class!(NSTextView))
            .expect("unique composer class");
        unsafe {
            class.add_method(
                sel!(readablePasteboardTypes),
                readable_types as extern "C" fn(_, Sel) -> *mut AnyObject,
            );
            class.add_method(
                sel!(readSelectionFromPasteboard:type:),
                read_selection as extern "C" fn(_, Sel, *mut AnyObject, *mut AnyObject) -> Bool,
            );
            class.add_method(
                sel!(performDragOperation:),
                perform_drop as extern "C" fn(_, Sel, *mut AnyObject) -> Bool,
            );
            class.add_method(sel!(copy:), copy as extern "C" fn(_, Sel, *mut AnyObject));
            class.add_method(sel!(cut:), cut as extern "C" fn(_, Sel, *mut AnyObject));
        }
        class.register()
    })
}

fn delegate_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new(c"YCodingGPUITextDelegate", class!(NSObject))
            .expect("unique text delegate class");
        unsafe {
            class.add_method(
                sel!(textDidChange:),
                changed as extern "C" fn(_, Sel, *mut AnyObject),
            );
            class.add_method(
                sel!(textView:doCommandBySelector:),
                command as extern "C" fn(_, Sel, *mut AnyObject, Sel) -> Bool,
            );
            class.add_method(
                sel!(textViewDidChangeSelection:),
                selection_changed as extern "C" fn(_, Sel, *mut AnyObject),
            );
        }
        class.register()
    })
}

extern "C" fn accepts_focus(_: &AnyObject, _: Sel) -> Bool {
    Bool::YES
}

extern "C" fn take_focus(scroll: &AnyObject, _: Sel) -> Bool {
    unsafe {
        let _: () = msg_send![scroll, performSelector: sel!(focusDocumentView:), withObject: std::ptr::null::<AnyObject>(), afterDelay: 0.0_f64];
    }
    Bool::YES
}

extern "C" fn focus_document(scroll: &AnyObject, _: Sel, _: *mut AnyObject) {
    unsafe {
        let window: *mut AnyObject = msg_send![scroll, window];
        if !window.is_null() {
            let responder: *const AnyObject = msg_send![window, firstResponder];
            let editor: *mut AnyObject = msg_send![scroll, documentView];
            if std::ptr::eq(responder, scroll) && !editor.is_null() {
                let _: Bool = msg_send![window, makeFirstResponder: editor];
            }
        }
    }
}

extern "C" fn tile(scroll: &AnyObject, _: Sel) {
    unsafe {
        let _: () = msg_send![super(scroll, class!(NSScrollView)), tile];
        let document: *mut AnyObject = msg_send![scroll, documentView];
        if document.is_null() {
            return;
        }
        let clip: *mut AnyObject = msg_send![scroll, contentView];
        let viewport: NativeRect = msg_send![clip, bounds];
        let frame: NativeRect = msg_send![document, frame];
        let minimum: NativeSize = msg_send![document, minSize];
        if minimum.height != viewport.size.height {
            let _: () = msg_send![document, setMinSize: NativeSize { width: 0.0, height: viewport.size.height }];
        }
        if frame.size.width != viewport.size.width || frame.size.height < viewport.size.height {
            let _: () = msg_send![document, setFrameSize: NativeSize { width: viewport.size.width, height: frame.size.height.max(viewport.size.height) }];
        }
    }
}

fn scroll_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new(c"YCodingGPUITextScrollView", class!(NSScrollView))
            .expect("unique scroll view class");
        unsafe {
            class.add_method(
                sel!(acceptsFirstResponder),
                accepts_focus as extern "C" fn(_, Sel) -> Bool,
            );
            class.add_method(
                sel!(becomeFirstResponder),
                take_focus as extern "C" fn(_, Sel) -> Bool,
            );
            class.add_method(
                sel!(focusDocumentView:),
                focus_document as extern "C" fn(_, Sel, *mut AnyObject),
            );
            class.add_method(sel!(tile), tile as extern "C" fn(_, Sel));
        }
        class.register()
    })
}

fn native_string(value: &str) -> Retained<AnyObject> {
    // Foundation's byte initializer takes a const void pointer; objc2 checks the encoding.
    let string: Allocated<AnyObject> = unsafe { msg_send![class!(NSString), alloc] };
    let bytes = value.as_ptr().cast::<c_void>();
    unsafe { msg_send![string, initWithBytes: bytes, length: value.len(), encoding: 4usize] }
}

fn string(value: *mut AnyObject) -> String {
    if value.is_null() {
        return String::new();
    }
    let length: usize = unsafe { msg_send![value, length] };
    let mut units = vec![0_u16; length];
    unsafe {
        let _: () = msg_send![value, getCharacters: units.as_mut_ptr()];
    }
    String::from_utf16_lossy(&units)
}

pub(crate) fn labelled_field(
    id: impl Into<ElementId>,
    role: Role,
    label: &str,
    child: impl IntoElement,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(role)
        .aria_label(label.to_owned())
        .size_full()
        .min_w_0()
        .child(child)
}

pub struct Input {
    native: NativeView,
    scroll: Retained<AnyObject>,
    editor: Retained<AnyObject>,
    font: Retained<AnyObject>,
    _delegate: Retained<AnyObject>,
    label: String,
    placeholder: RefCell<String>,
    composer: bool,
    glass: Cell<bool>,
    inked: Cell<Option<Ink>>,
}

fn native_color(rgb: u32) -> Retained<AnyObject> {
    let [red, green, blue] = [16, 8, 0].map(|shift| f64::from((rgb >> shift) & 0xff) / 255.);
    unsafe {
        msg_send![class!(NSColor), colorWithSRGBRed: red, green: green, blue: blue, alpha: 1.0_f64]
    }
}

pub(crate) const COMPOSER_HEIGHT: f32 = 26.;
pub(crate) const FIELD_HEIGHT: f32 = 29.;

fn interface_font() -> Result<Retained<AnyObject>, String> {
    crate::fonts::load_appkit_font(crate::fonts::appkit_interface_asset(), 13.)
}

impl Input {
    pub fn new(
        window: &mut Window,
        cx: &mut App,
        label: &str,
        handler: Handler,
    ) -> Result<Self, String> {
        Self::attach_with_paste(window, cx, label, true, false, handler)
    }

    pub(crate) fn composer(
        window: &mut Window,
        cx: &mut App,
        label: &str,
        handler: Handler,
    ) -> Result<Self, String> {
        Self::attach_with_paste(window, cx, label, true, true, handler)
    }

    pub(crate) fn attach(
        window: &mut Window,
        cx: &mut App,
        label: &str,
        multiline: bool,
        handler: Handler,
    ) -> Result<Self, String> {
        Self::attach_with_paste(window, cx, label, multiline, false, handler)
    }

    fn attach_with_paste(
        window: &mut Window,
        cx: &mut App,
        label: &str,
        multiline: bool,
        image_paste: bool,
        handler: Handler,
    ) -> Result<Self, String> {
        if unsafe { pthread_main_np() } != 1 {
            return Err("Text input must start on the main thread.".into());
        }
        let editor_class = if image_paste {
            composer_class()
        } else {
            class!(NSTextView)
        };
        let editor: Retained<AnyObject> = unsafe { msg_send![editor_class, new] };
        let scroll: Retained<AnyObject> = unsafe { msg_send![scroll_class(), new] };
        let delegate: Retained<AnyObject> = unsafe { msg_send![delegate_class(), new] };
        let label_string = native_string(label);
        let font = interface_font()?;
        unsafe {
            let _: () = msg_send![&*editor, setRichText: Bool::NO];
            let _: () = msg_send![&*editor, setAllowsUndo: Bool::YES];
            let _: () = msg_send![&*editor, setAutomaticQuoteSubstitutionEnabled: Bool::NO];
            let _: () = msg_send![&*editor, setAutomaticDashSubstitutionEnabled: Bool::NO];
            let _: () = msg_send![&*editor, setAccessibilityLabel: &*label_string];
            let _: () = msg_send![&*editor, setFont: &*font];
            let _: () = msg_send![&*editor, setHorizontallyResizable: Bool::NO];
            let _: () = msg_send![&*editor, setVerticallyResizable: Bool::YES];
            let _: () = msg_send![&*editor, setAutoresizingMask: 2_usize];
            let _: () =
                msg_send![&*editor, setMaxSize: NativeSize { width: f64::MAX, height: f64::MAX }];
            let layout: *mut AnyObject = msg_send![&*editor, layoutManager];
            let line: f64 = msg_send![layout, defaultLineHeightForFont: &*font];
            let inset = if image_paste {
                let style: Retained<AnyObject> = msg_send![class!(NSMutableParagraphStyle), new];
                let _: () = msg_send![&*style, setMinimumLineHeight: line];
                let _: () = msg_send![&*style, setMaximumLineHeight: line];
                let _: () = msg_send![&*editor, setDefaultParagraphStyle: &*style];
                ((f64::from(COMPOSER_HEIGHT) - line) / 2.).max(0.)
            } else if multiline {
                4.
            } else {
                ((f64::from(FIELD_HEIGHT) - line) / 2.).max(0.)
            };
            let _: () = msg_send![&*editor, setTextContainerInset: NativeSize { width: 5.0, height: inset }];
            let container: *mut AnyObject = msg_send![&*editor, textContainer];
            let _: () = msg_send![container, setWidthTracksTextView: Bool::YES];
            let _: () =
                msg_send![container, setContainerSize: NativeSize { width: 0.0, height: 1e7 }];
            let _: () = msg_send![&*scroll, setHasVerticalScroller: Bool::new(multiline)];
            let _: () = msg_send![&*scroll, setAutohidesScrollers: Bool::YES];
            let _: () = msg_send![&*scroll, setDocumentView: &*editor];
            if image_paste {
                let types: *mut AnyObject = msg_send![&*editor, registeredDraggedTypes];
                let file = native_string("public.file-url");
                let types: *mut AnyObject = msg_send![types, arrayByAddingObject: &*file];
                let _: () = msg_send![&*editor, registerForDraggedTypes: types];
            }
        }
        let native = unsafe { NativeView::new(NonNull::from(&*scroll).cast(), window, cx) }
            .map_err(|error| error.to_string())?;
        HANDLERS.with(|handlers| {
            handlers
                .borrow_mut()
                .insert((&*editor as *const AnyObject) as usize, handler)
        });
        unsafe {
            let _: () = msg_send![&*editor, setDelegate: &*delegate];
        }
        let input = Self {
            native,
            scroll,
            editor,
            font,
            _delegate: delegate,
            label: label.to_owned(),
            placeholder: RefCell::new(String::new()),
            composer: image_paste,
            glass: Cell::new(false),
            inked: Cell::new(None),
        };
        Ok(input)
    }

    pub(crate) fn with_placeholder(self, text: &str) -> Self {
        *self.placeholder.borrow_mut() = text.to_owned();
        self
    }

    pub(crate) fn on_glass(&self, hint: &str) {
        if self.glass.replace(true) && *self.placeholder.borrow() == hint {
            return;
        }
        *self.placeholder.borrow_mut() = hint.to_owned();
        self.inked.set(None);
        self.apply_ink();
    }

    pub(crate) fn placeholder_text(&self) -> String {
        self.placeholder.borrow().clone()
    }

    pub(crate) fn field_size(&self) -> f64 {
        unsafe {
            let font: *mut AnyObject = msg_send![&*self.editor, font];
            msg_send![font, pointSize]
        }
    }

    pub(crate) fn set_field_size(&mut self, size: f32, multiline: bool) -> Result<(), String> {
        let current = self.field_size();
        if current == f64::from(size) {
            return Ok(());
        }
        let marked: Bool = unsafe { msg_send![&*self.editor, hasMarkedText] };
        if marked.as_bool() {
            return Ok(());
        }
        self.font = crate::fonts::load_appkit_font(
            crate::fonts::appkit_interface_asset(),
            f64::from(size),
        )?;
        unsafe {
            let _: () = msg_send![&*self.editor, setFont: &*self.font];
            if !multiline {
                let layout: *mut AnyObject = msg_send![&*self.editor, layoutManager];
                let line: f64 = msg_send![layout, defaultLineHeightForFont: &*self.font];
                let inset = ((f64::from(FIELD_HEIGHT) - line) / 2.).max(0.);
                let _: () = msg_send![&*self.editor, setTextContainerInset: NativeSize { width: 5., height: inset }];
            }
        }
        self.inked.set(None);
        self.apply_ink();
        Ok(())
    }

    fn apply_ink(&self) {
        let palette = crate::gpui_view::frame_palette();
        let ink = Ink {
            text: palette.ink,
            placeholder: palette.tertiary_ink,
            field: palette.recess,
            composer: palette.sheet,
        };
        if self.inked.replace(Some(ink)) == Some(ink) {
            return;
        }
        let (text, placeholder) = (ink.text, ink.placeholder);
        let fill = native_color(if self.composer {
            ink.composer
        } else {
            ink.field
        });
        unsafe {
            let clip: *mut AnyObject = msg_send![&*self.scroll, contentView];
            for view in [&*self.scroll as *const AnyObject, clip, &*self.editor] {
                let view = view.cast_mut();
                let _: () = msg_send![view, setDrawsBackground: Bool::new(!self.glass.get())];
                let _: () = msg_send![view, setBackgroundColor: &*fill];
            }
        }
        let ink = native_color(text);
        unsafe {
            let _: () = msg_send![&*self.editor, setTextColor: &*ink];
            let _: () = msg_send![&*self.editor, setInsertionPointColor: &*ink];
            let supported: Bool = msg_send![
                &*self.editor,
                respondsToSelector: sel!(setPlaceholderAttributedString:)
            ];
            let hint = self.placeholder.borrow();
            if !supported.as_bool() || hint.is_empty() {
                return;
            }
            let font: *mut AnyObject = msg_send![&*self.editor, font];
            let keys = [native_string("NSColor"), native_string("NSFont")];
            let key_pointers = keys
                .each_ref()
                .map(|key| (&**key as *const AnyObject).cast_mut());
            let color = native_color(placeholder);
            let value_pointers = [(&*color as *const AnyObject).cast_mut(), font];
            let key_array: *mut AnyObject = msg_send![
                class!(NSArray),
                arrayWithObjects: key_pointers.as_ptr(),
                count: key_pointers.len()
            ];
            let value_array: *mut AnyObject = msg_send![
                class!(NSArray),
                arrayWithObjects: value_pointers.as_ptr(),
                count: value_pointers.len()
            ];
            let attributes: *mut AnyObject = msg_send![class!(NSDictionary), dictionaryWithObjects: value_array, forKeys: key_array];
            let text = native_string(&hint);
            let attributed: Allocated<AnyObject> = msg_send![class!(NSAttributedString), alloc];
            let attributed: Retained<AnyObject> =
                msg_send![attributed, initWithString: &*text, attributes: attributes];
            let _: () = msg_send![&*self.editor, setPlaceholderAttributedString: &*attributed];
        }
    }

    pub(crate) fn composer_height(&self) -> f32 {
        unsafe {
            let layout: *mut AnyObject = msg_send![&*self.editor, layoutManager];
            let container: *mut AnyObject = msg_send![&*self.editor, textContainer];
            let _: () = msg_send![layout, ensureLayoutForTextContainer: container];
            let used: NativeRect = msg_send![layout, usedRectForTextContainer: container];
            let extra: NativeRect = msg_send![layout, extraLineFragmentRect];
            let inset: NativeSize = msg_send![&*self.editor, textContainerInset];
            let bottom = (used.origin.y + used.size.height).max(extra.origin.y + extra.size.height);
            ((bottom + 2. * inset.height).ceil() as f32).clamp(COMPOSER_HEIGHT, 104.)
        }
    }

    pub fn view(&self) -> impl IntoElement {
        self.apply_ink();
        labelled_field(
            (
                "native-text-field",
                (&*self.editor as *const AnyObject) as usize,
            ),
            Role::TextInput,
            &self.label,
            self.native.clone().into_element().tab_stop(true),
        )
        .aria_value(self.text())
    }
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.native.focus_handle(cx)
    }
    pub(crate) fn is_composing(&self) -> bool {
        let marked: Bool = unsafe { msg_send![&*self.editor, hasMarkedText] };
        marked.as_bool()
    }

    pub fn selection(&self) -> (usize, usize) {
        let range: NativeRange = unsafe { msg_send![&*self.editor, selectedRange] };
        (range.location, range.length)
    }

    pub(crate) fn native_window(&self) -> *mut std::ffi::c_void {
        let window: *mut AnyObject = unsafe { msg_send![&*self.editor, window] };
        window.cast()
    }
    #[cfg(feature = "visual-fixture")]
    pub(crate) fn return_for_fixture(&self, shift: bool) {
        if shift {
            let editor = &*self.editor as *const AnyObject as usize;
            let consumed = perform(editor, sel!(insertNewline:), false, 1 << 17, false, None);
            if !consumed.as_bool() {
                let _: () = unsafe {
                    msg_send![&*self.editor, insertNewline: std::ptr::null_mut::<AnyObject>()]
                };
            }
            return;
        }
        let characters = native_string("\r");
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.editor, window];
            let number: isize = msg_send![window, windowNumber];
            let event: *mut AnyObject = msg_send![
                class!(NSEvent),
                keyEventWithType: 10usize,
                location: NativePoint { x: 0., y: 0. },
                modifierFlags: 0usize,
                timestamp: 0.0f64,
                windowNumber: number,
                context: std::ptr::null_mut::<AnyObject>(),
                characters: &*characters,
                charactersIgnoringModifiers: &*characters,
                isARepeat: Bool::NO,
                keyCode: 36u16
            ];
            let _: () = msg_send![&*self.editor, keyDown: event];
        }
    }
    #[cfg(feature = "visual-fixture")]
    pub(crate) fn check_composer_alignment(&self) -> Result<(), String> {
        unsafe {
            let layout: *mut AnyObject = msg_send![&*self.editor, layoutManager];
            let container: *mut AnyObject = msg_send![&*self.editor, textContainer];
            let _: () = msg_send![layout, ensureLayoutForTextContainer: container];
            let line: NativeRect = if self.text().is_empty() {
                msg_send![layout, extraLineFragmentRect]
            } else {
                msg_send![layout, usedRectForTextContainer: container]
            };
            let origin: NativePoint = msg_send![&*self.editor, textContainerOrigin];
            let viewport: NativeRect = msg_send![&*self.editor, visibleRect];
            let center = origin.y + line.origin.y + line.size.height / 2. - viewport.origin.y;
            let height = viewport.size.height;
            let font: *mut AnyObject = if let Some(index) =
                self.text().encode_utf16().count().checked_sub(1)
            {
                let storage: *mut AnyObject = msg_send![&*self.editor, textStorage];
                let key = native_string("NSFont");
                msg_send![storage, attribute: &*key, atIndex: index, effectiveRange: std::ptr::null_mut::<NativeRange>()]
            } else {
                msg_send![&*self.editor, font]
            };
            crate::fonts::verify_appkit_font(
                font.as_ref().ok_or("Missing composer font")?,
                crate::fonts::appkit_interface_asset(),
            )?;
            println!(
                "Geist-450: center={center}pt viewport={height}pt line={}pt",
                line.size.height
            );
            if line.size.height <= 0.
                || (height - f64::from(COMPOSER_HEIGHT)).abs() > 1.
                || (center - height / 2.).abs() > 1.
            {
                return Err(format!(
                    "Native line center {center}pt in {height}pt composer"
                ));
            }
            Ok(())
        }
    }

    #[cfg(feature = "visual-fixture")]
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    #[cfg(feature = "visual-fixture")]
    pub(crate) fn type_for_fixture(&self, text: &str) -> Result<(), String> {
        let editable: Bool = unsafe { msg_send![&*self.editor, isEditable] };
        if !editable.as_bool() {
            return Err(format!("`{}` is not editable", self.label));
        }
        let before = self.text();
        let value = native_string(text);
        let range = NativeRange {
            location: isize::MAX as usize,
            length: 0,
        };
        unsafe {
            let _: () = msg_send![&*self.editor, insertText: &*value, replacementRange: range];
        }
        if !text.is_empty() && self.text() == before {
            return Err(format!("`{}` did not take the text", self.label));
        }
        Ok(())
    }

    #[cfg(feature = "visual-fixture")]
    pub(crate) fn command_for_fixture(&self, command: Sel) {
        unsafe {
            let _: () = msg_send![&*self.editor, doCommandBySelector: command];
        }
    }

    #[doc(hidden)]
    pub fn is_native_first_responder(&self) -> bool {
        let window = self.native_window().cast::<AnyObject>();
        if window.is_null() {
            return false;
        }
        let responder: *const AnyObject = unsafe { msg_send![window, firstResponder] };
        std::ptr::eq(responder, &*self.editor)
    }
    pub fn text(&self) -> String {
        let value: *mut AnyObject = unsafe { msg_send![&*self.editor, string] };
        string(value)
    }
    pub fn set_editable(&self, editable: bool) {
        unsafe {
            let previous: Bool = msg_send![&*self.editor, isEditable];
            if previous.as_bool() != editable {
                let _: () = msg_send![&*self.editor, setEditable: Bool::new(editable)];
            }
        }
    }
    pub(crate) fn clear_undo(&self) {
        unsafe {
            let manager: *mut AnyObject = msg_send![&*self.editor, undoManager];
            if !manager.is_null() {
                let _: () = msg_send![manager, removeAllActionsWithTarget: &*self.editor];
            }
        }
    }
    pub fn set_selection(&self, location: usize, length: usize) -> bool {
        let marked: Bool = unsafe { msg_send![&*self.editor, hasMarkedText] };
        if marked.as_bool() {
            return false;
        }
        let text_length = self.text().encode_utf16().count();
        if location > text_length || length > text_length - location {
            return false;
        }
        unsafe {
            let range = NativeRange { location, length };
            let _: () = msg_send![&*self.editor, setSelectedRange: range];
            let _: () = msg_send![&*self.editor, scrollRangeToVisible: range];
        }
        true
    }
    pub fn set_text(&self, value: &str) -> bool {
        let marked: Bool = unsafe { msg_send![&*self.editor, hasMarkedText] };
        if marked.as_bool() {
            return false;
        }
        if self.text() == value {
            return true;
        }
        let text = native_string(value);
        unsafe {
            let _: () = msg_send![&*self.editor, setString: &*text];
            let _: () = msg_send![&*self.editor, setFont: &*self.font];
        }
        if self.inked.take().is_some() {
            self.apply_ink();
        }
        true
    }
}

pub(crate) struct SecureInput {
    label: String,
    native: NativeView,
    field: Retained<AnyObject>,
}

impl SecureInput {
    pub(crate) fn new(window: &mut Window, cx: &mut App, label: &str) -> Result<Self, String> {
        if unsafe { pthread_main_np() } != 1 {
            return Err("Protected text input must start on the main thread.".into());
        }
        let field: Retained<AnyObject> = unsafe { msg_send![class!(NSSecureTextField), new] };
        let label_string = native_string(label);
        let font = interface_font()?;
        unsafe {
            let _: () = msg_send![&*field, setAccessibilityLabel: &*label_string];
            let _: () = msg_send![&*field, setFont: &*font];
        }
        let native = unsafe { NativeView::new(NonNull::from(&*field).cast(), window, cx) }
            .map_err(|error| error.to_string())?;
        Ok(Self {
            label: label.to_owned(),
            native,
            field,
        })
    }

    pub(crate) fn view(&self) -> impl IntoElement {
        labelled_field(
            (
                "native-secure-field",
                (&*self.field as *const AnyObject) as usize,
            ),
            Role::PasswordInput,
            &self.label,
            self.native.clone().into_element().tab_stop(true),
        )
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        unsafe {
            let _: () = msg_send![&*self.field, setEnabled: Bool::new(enabled)];
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&gpui::Focusable::focus_handle(&self.native, cx), cx);
    }

    pub(crate) fn take(&self) -> String {
        let current: *mut AnyObject = unsafe { msg_send![&*self.field, currentEditor] };
        let value: *mut AnyObject = unsafe {
            if current.is_null() {
                msg_send![&*self.field, stringValue]
            } else {
                msg_send![current, string]
            }
        };
        let text = string(value);
        let empty: Retained<AnyObject> = unsafe { msg_send![class!(NSString), new] };
        unsafe {
            if !current.is_null() {
                let _: () = msg_send![current, setString: &*empty];
            }
            let _: () = msg_send![&*self.field, setStringValue: &*empty];
        }
        text
    }
}

#[doc(hidden)]
pub fn check_protected_input(window: &mut Window, cx: &mut App) -> Result<(), String> {
    const SAMPLE: &str = "synthetic placeholder";
    let input = SecureInput::new(window, cx, "Protected input smoke test")?;
    let masked: Bool =
        unsafe { msg_send![&*input.field, isKindOfClass: class!(NSSecureTextField)] };
    if !masked.as_bool() {
        return Err("protected field is not an NSSecureTextField".into());
    }
    let sample = native_string(SAMPLE);
    unsafe {
        let _: () = msg_send![&*input.field, setStringValue: &*sample];
    }
    if input.take() != SAMPLE || !input.take().is_empty() {
        return Err("protected field did not clear after extraction".into());
    }
    Ok(())
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.editor, setDelegate: std::ptr::null::<AnyObject>()];
        }
        HANDLERS.with(|handlers| {
            handlers
                .borrow_mut()
                .remove(&((&*self.editor as *const AnyObject) as usize))
        });
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn named_pasteboard_preserves_png_and_converts_tiff_without_touching_general_board() {
        objc2::rc::autoreleasepool(|_| unsafe {
            let board: *mut AnyObject = msg_send![class!(NSPasteboard), pasteboardWithUniqueName];
            assert!(!board.is_null());
            let png_type: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: c"public.png".as_ptr()];
            let tiff_type: *mut AnyObject =
                msg_send![class!(NSString), stringWithUTF8String: c"public.tiff".as_ptr()];
            let base64: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==".as_ptr()];
            let data: Allocated<AnyObject> = msg_send![class!(NSData), alloc];
            let data: Retained<AnyObject> =
                msg_send![data, initWithBase64EncodedString: base64, options: 0_usize];
            let _: isize = msg_send![board, clearContents];
            let ok: Bool = msg_send![board, setData: &*data, forType: png_type];
            assert!(ok.as_bool());
            let png = pasteboard_image_from(board).unwrap().unwrap();
            let length: usize = msg_send![&*data, length];
            let bytes: *const c_void = msg_send![&*data, bytes];
            assert_eq!(
                &*png,
                std::slice::from_raw_parts(bytes.cast::<u8>(), length)
            );

            let bitmap: *mut AnyObject =
                msg_send![class!(NSBitmapImageRep), imageRepWithData: &*data];
            assert!(!bitmap.is_null());
            let properties: *mut AnyObject = msg_send![class!(NSDictionary), dictionary];
            let tiff: *mut AnyObject =
                msg_send![bitmap, representationUsingType: 0_usize, properties: properties];
            let _: isize = msg_send![board, clearContents];
            let ok: Bool = msg_send![board, setData: tiff, forType: tiff_type];
            assert!(ok.as_bool());
            let converted = pasteboard_image_from(board).unwrap().unwrap();
            assert!(converted.starts_with(b"\x89PNG\r\n\x1a\n"));
            let _: () = msg_send![board, releaseGlobally];
        });
    }
}

#[cfg(test)]
mod field_tests {
    use super::*;

    #[test]
    fn unfocused_native_fields_are_labelled_text_inputs() {
        for role in [Role::TextInput, Role::PasswordInput] {
            let field = labelled_field("field", role, "Session title", div());
            assert_eq!(field.into_element().a11y_role(), Some(role));
        }
    }
}
