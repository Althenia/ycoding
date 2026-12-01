use crate::{
    attention, commands, keyboard, management, palette,
    preferences::{self, Layout},
    presentation::{self, PresentationChange},
    settings,
    shortcuts::{self, ShortcutEditor},
    slash, stash,
    ui::{
        self, Allow, AnswerValue, Application, Choice, Decision, FieldKind, FormField, Intent,
        Mode, Page, Read, RequestKind, ReviewDecision, ReviewKind, State,
    },
    view::{self, ComposerAction, ConnectionEditor, DraftEditor, PAGES, PageLabel, RequestKey},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    mem::transmute,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Arc, mpsc},
};

type Id = *mut c_void;
type Sel = *const c_void;
const NIL: Id = null_mut();
#[cfg(target_arch = "aarch64")]
type Bool = bool;
#[cfg(target_arch = "x86_64")]
type Bool = i8;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Size {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Range {
    location: usize,
    length: usize,
}
#[repr(C)]
struct Super {
    receiver: Id,
    class: Id,
}
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
struct Rect {
    origin: Point,
    size: Size,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: Point { x, y },
        size: Size { width, height },
    }
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityAnnouncementKey: Id;
    static NSAccessibilityPriorityKey: Id;
    static NSAccessibilityAnnouncementRequestedNotification: Id;
    static NSAppearanceNameDarkAqua: Id;
    static NSAppearanceNameAqua: Id;
    fn NSAccessibilityPostNotificationWithUserInfo(element: Id, notification: Id, user_info: Id);
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSRunLoopCommonModes: Id;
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
    fn objc_msgSendSuper();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
}

unsafe extern "C" {
    fn pthread_main_np() -> i32;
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
fn set_frame(view: Id, frame: Rect) {
    msg!(view, c"setFrame:", frame => Rect);
}
fn hide(view: Id, hidden: bool) {
    msg!(view, c"setHidden:", hidden as Bool => Bool);
}
fn enable(control: Id, enabled: bool) {
    msg!(control, c"setEnabled:", enabled as Bool => Bool);
}
fn name(view: Id, title: &str) {
    msg!(view, c"setAccessibilityLabel:", ns(title) => Id);
}

fn geometry(object: Id, selector: &CStr) -> Rect {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let getter: unsafe extern "C" fn(Id, Sel) -> Rect = transmute(objc_msgSend as *const ());
        getter(object, sel(selector))
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let getter: unsafe extern "C" fn(*mut Rect, Id, Sel) =
            transmute(objc_msgSend_stret as *const ());
        let mut result = Rect::default();
        getter(&mut result, object, sel(selector));
        result
    }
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

fn field_value(control: Id) -> String {
    let editor = msg!(control, c"currentEditor"; Id);
    if !editor.is_null() {
        return rust_string(msg!(editor, c"string"; Id));
    }
    rust_string(msg!(control, c"stringValue"; Id))
}
fn set_value(control: Id, value: &str) {
    if field_value(control) != value {
        msg!(control, c"setStringValue:", ns(value) => Id);
    }
}

struct Pool(Id);
impl Pool {
    fn new() -> Self {
        Self(msg!(class(c"NSAutoreleasePool"), c"new"; Id))
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        msg!(self.0, c"drain");
    }
}

fn uuid(prefix: &str) -> String {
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

fn view(class: Id) -> Id {
    let object = msg!(class, c"alloc"; Id);
    let object = msg!(object, c"initWithFrame:", Rect::default() => Rect; Id);
    msg!(object, c"autorelease"; Id)
}

fn add(parent: Id, child: Id) {
    msg!(parent, c"addSubview:", child => Id);
}

fn font(size: f64) -> Id {
    let geist = msg!(class(c"NSFont"), c"fontWithName:size:", ns("Geist") => Id, size => f64; Id);
    if !geist.is_null() {
        return geist;
    }
    msg!(class(c"NSFont"), c"systemFontOfSize:", size => f64; Id)
}

fn label(parent: Id, text: &str, wrap: bool, title: bool) -> Id {
    let object = if wrap {
        msg!(class(c"NSTextField"), c"wrappingLabelWithString:", ns(text) => Id; Id)
    } else {
        msg!(class(c"NSTextField"), c"labelWithString:", ns(text) => Id; Id)
    };
    msg!(object, c"setSelectable:", (true as Bool) => Bool);
    msg!(object, c"setFont:", font(if title { 15.0 } else { 13.0 }) => Id);
    add(parent, object);
    object
}

fn button(parent: Id, handler: Id, title: &str) -> Id {
    let object = msg!(class(c"NSButton"), c"buttonWithTitle:target:action:", ns(title) => Id, handler => Id, sel(c"performAction:") => Sel; Id);
    add(parent, object);
    object
}

fn input(parent: Id, placeholder: &str, accessibility: &str) -> Id {
    let object = view(class(c"NSTextField"));
    msg!(object, c"setEditable:", (true as Bool) => Bool);
    msg!(object, c"setPlaceholderString:", ns(placeholder) => Id);
    msg!(object, c"setFont:", font(13.0) => Id);
    name(object, accessibility);
    add(parent, object);
    object
}

fn popup(parent: Id, handler: Id, title: &str, choices: &[&str]) -> Id {
    let object = msg!(class(c"NSPopUpButton"), c"alloc"; Id);
    let object = msg!(object, c"initWithFrame:pullsDown:", Rect::default() => Rect, false as Bool => Bool; Id);
    msg!(object, c"autorelease");
    name(object, title);
    for choice in choices {
        msg!(object, c"addItemWithTitle:", ns(choice) => Id);
    }
    msg!(object, c"setTarget:", handler => Id);
    msg!(object, c"setAction:", sel(c"performAction:") => Sel);
    add(parent, object);
    object
}

fn choice_index(control: Id) -> Option<usize> {
    usize::try_from(msg!(control, c"indexOfSelectedItem"; isize)).ok()
}

fn select(control: Id, index: usize) {
    if choice_index(control) != Some(index) {
        msg!(control, c"selectItemAtIndex:", index as isize => isize);
    }
}

fn title(control: Id, value: &str) {
    msg!(control, c"setTitle:", ns(value) => Id);
}
fn key_target(control: Id, handler: Id) {
    msg!(control, c"setTarget:", handler => Id);
    msg!(control, c"setAction:", sel(c"performAction:") => Sel);
}

fn color(rgb: u32) -> Id {
    let part = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
    msg!(class(c"NSColor"), c"colorWithSRGBRed:green:blue:alpha:", part(16) => f64, part(8) => f64, part(0) => f64, 1.0 => f64; Id)
}

fn backdrop(parent: Id) -> Id {
    let object = view(class(c"NSBox"));
    msg!(object, c"setBoxType:", 4usize => usize);
    msg!(object, c"setBorderType:", 0usize => usize);
    add(parent, object);
    object
}

struct Palette {
    chrome: u32,
    canvas: u32,
    ink: u32,
    error: u32,
    focus: u32,
}
impl Palette {
    fn current(root: Id) -> Self {
        let matches = unsafe { [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] };
        let names = msg!(class(c"NSArray"), c"arrayWithObjects:count:", matches.as_ptr() => *const Id, 2usize => usize; Id);
        let appearance = msg!(root, c"effectiveAppearance"; Id);
        let current = msg!(appearance, c"bestMatchFromAppearancesWithNames:", names => Id; Id);
        let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace"; Id);
        let contrast =
            msg!(workspace, c"accessibilityDisplayShouldIncreaseContrast"; Bool) != (false as Bool);
        let dark = msg!(current, c"isEqualToString:", matches[1] => Id; Bool) != (false as Bool);
        match (dark, contrast) {
            (true, true) => Self {
                chrome: 0x020204,
                canvas: 0x050608,
                ink: 0xfdfdff,
                error: 0xffd2ce,
                focus: 0xa5cdb5,
            },
            (false, true) => Self {
                chrome: 0xf6f9fd,
                canvas: 0xfefeff,
                ink: 0x050607,
                error: 0x780011,
                focus: 0x045534,
            },
            (true, false) => Self {
                chrome: 0x111611,
                canvas: 0x191f19,
                ink: 0xf3f5e9,
                error: 0xfea09a,
                focus: 0x80b58b,
            },
            (false, false) => Self {
                chrome: 0xf3eee1,
                canvas: 0xfffaf0,
                ink: 0x23251c,
                error: 0xa2001b,
                focus: 0x526d4e,
            },
        }
    }
}

fn fill(region: Id, rgb: u32) {
    msg!(region, c"setFillColor:", color(rgb) => Id);
}
fn ink(text: Id, rgb: u32) {
    msg!(text, c"setTextColor:", color(rgb) => Id);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Pane {
    Transcript,
    Requests,
    Files,
    Models,
}

#[derive(Clone, PartialEq)]
enum Action {
    Dispatch(Intent),
    ExportAttachment(u64, String, String, String),
    Mode,
    Connect,
    Search,
    Pane,
    Directory,
    ChooseFolder,
    Compose,
    ChooseRequest(RequestKey),
    LeaveRequest,
    Answer(RequestKey, Decision),
    Recover(RequestKey, ui::GuardrailRecovery),
    Form(RequestKey, bool),
    Questions(RequestKey, bool),
    Subagent(RequestKey),
    SessionFilter,
    RailFilter,
    TogglePinMode,
    OverviewPin(u64, String, bool),
    FindTranscript,
    ClearFind,
    CloseFind,
    FindModel,
    PickModel(Vec<ui::ModelIdentity>),
    PickProfile(Vec<String>),
    PickVariant(Vec<String>),
    SwitchModel(u64, String, ui::ModelChoice),
    StageModel(u64, ui::ModelSource, ui::ModelChoice),
    DefaultModel,
    StageAutonomy,
    System(u64, ui::ModelSource, ui::SystemChange),
    RevealPairing(u64, ui::ModelSource),
    CopyPairing(u64, ui::ModelSource),
    RefreshSystem(management::Tab),
    PaletteChoose(usize),
    Suggest(usize),
    ToggleRail,
    ResizeRail,
    ShortcutCommand,
    ChooseShortcut(&'static str),
    RecordShortcut,
    UnbindShortcut,
    DefaultShortcut,
    ResetShortcuts,
    AttentionEnabled,
    AttentionNotifications,
    AttentionSound,
    AttentionVolume,
}

struct Flow {
    scroll: Id,
    document: Id,
    box_class: Id,
    items: Vec<(Id, f64)>,
    actions: Vec<Id>,
    frame: Rect,
}

impl Flow {
    fn new(parent: Id, box_class: Id, title: &str) -> Self {
        let scroll = view(class(c"NSScrollView"));
        msg!(scroll, c"setHasVerticalScroller:", (true as Bool) => Bool);
        msg!(scroll, c"setDrawsBackground:", (false as Bool) => Bool);
        name(scroll, title);
        add(parent, scroll);
        let document = view(box_class);
        msg!(scroll, c"setDocumentView:", document => Id);
        Self {
            scroll,
            document,
            box_class,
            items: Vec::new(),
            actions: Vec::new(),
            frame: Rect::default(),
        }
    }

    fn position(&self) -> Point {
        let clip = msg!(self.scroll, c"contentView"; Id);
        geometry(clip, c"bounds").origin
    }

    fn follows_tail(&self) -> bool {
        let clip = msg!(self.scroll, c"contentView"; Id);
        let viewport = geometry(clip, c"bounds");
        let height = geometry(self.document, c"bounds").size.height;
        viewport.origin.y + viewport.size.height >= height - 4.0
    }

    fn replace(&mut self, actions: &mut HashMap<Id, Action>) {
        for item in self.actions.drain(..) {
            actions.remove(&item);
        }
        let document = view(self.box_class);
        msg!(self.scroll, c"setDocumentView:", document => Id);
        self.document = document;
        self.items.clear();
    }

    fn text(&mut self, text: &str, heading: bool) {
        if text.is_empty() {
            return;
        }
        let field = label(self.document, text, true, heading);
        self.items.push((field, 0.0));
    }

    fn control(&mut self, control: Id, height: f64) -> Id {
        self.items.push((control, height));
        control
    }

    fn action(&mut self, control: Id, action: Action, actions: &mut HashMap<Id, Action>) {
        actions.insert(control, action);
        self.actions.push(control);
    }

    fn layout(&mut self, frame: Rect, rgb: u32, restore: Option<Point>) {
        self.frame = frame;
        set_frame(self.scroll, frame);
        let clip = msg!(self.scroll, c"contentView"; Id);
        let bounds = geometry(clip, c"bounds");
        let width = (bounds.size.width - 24.0).max(1.0);
        let mut y = 10.0;
        for (object, height) in &self.items {
            let height = if *height == 0.0 {
                ink(*object, rgb);
                let cell = msg!(*object, c"cell"; Id);
                let size =
                    msg!(cell, c"cellSizeForBounds:", rect(0.0, 0.0, width, 1e7) => Rect; Size);
                size.height.ceil().max(20.0) + 3.0
            } else {
                *height
            };
            set_frame(*object, rect(12.0, y, width, height));
            y += height + 8.0;
        }
        let height = y.max(bounds.size.height);
        set_frame(self.document, rect(0.0, 0.0, bounds.size.width, height));
        if let Some(mut point) = restore {
            point.y = point.y.min(height - bounds.size.height).max(0.0);
            msg!(clip, c"scrollToPoint:", point => Point);
            msg!(self.scroll, c"reflectScrolledClipView:", clip => Id);
        }
    }
}

struct FormInput {
    key: String,
    control: FieldControl,
}

enum FieldControl {
    Text(Id),
    Number(Id),
    Bool(Id),
    External(Id),
    Options {
        menu: Option<Id>,
        toggles: Vec<Id>,
        options: Vec<Choice>,
        custom: Option<Id>,
    },
}

impl FieldControl {
    fn read(&self) -> Result<Option<AnswerValue>, ()> {
        let text = |object| {
            let text = field_value(object);
            (!text.is_empty()).then_some(text)
        };
        let checked = |object| msg!(object, c"state"; isize) == 1;
        use AnswerValue as V;
        Ok(match self {
            Self::Text(object) => text(*object).map(V::Text),
            Self::Number(object) => text(*object)
                .map(|value| value.trim().parse::<f64>().map(V::Number).map_err(|_| ()))
                .transpose()?,
            Self::Bool(menu) => match choice_index(*menu) {
                Some(1) => Some(V::Boolean(true)),
                Some(2) => Some(V::Boolean(false)),
                _ => None,
            },
            Self::External(object) => checked(*object).then_some(V::Boolean(true)),
            Self::Options {
                menu,
                toggles,
                options,
                custom,
            } => {
                let custom = custom.and_then(text);
                if let Some(menu) = menu {
                    let selected = choice_index(*menu)
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| options.get(i));
                    if selected.is_some() && custom.is_some() {
                        return Err(());
                    }
                    selected
                        .map(|choice| choice.value.clone())
                        .or(custom)
                        .map(V::Text)
                } else {
                    let values = toggles
                        .iter()
                        .zip(options)
                        .filter(|(object, _)| checked(**object))
                        .map(|(_, choice)| choice.value.clone())
                        .chain(custom)
                        .collect::<Vec<_>>();
                    (!values.is_empty()).then_some(V::Choices(values))
                }
            }
        })
    }
}

#[derive(Clone, PartialEq)]
enum Panel {
    Text(String),
    Transcript(u64, Vec<ui::Message>, Option<ui::AttachmentExport>),
    Sessions(u64, ui::SessionPage, usize, bool),
    Rows {
        revision: u64,
        rows: Vec<ui::DisplayRow>,
        empty: &'static str,
    },
    System {
        revision: u64,
        source: ui::ModelSource,
        rows: Vec<ui::DisplayRow>,
        controls: Vec<management::Control>,
        pairing: bool,
        tab: management::Tab,
    },
    SystemUnavailable(String, management::Tab),
    Requests {
        revision: u64,
        requests: Vec<ui::PendingRequest>,
    },
    Request(RequestKey, ui::PendingRequest),
    Models(u64, ui::ModelCatalog, ModelEditor),
    Shortcuts(&'static str, keyboard::Overrides, Option<String>, bool),
}

#[derive(Clone, Default, Eq, PartialEq)]
struct ModelEditor {
    search: String,
    identity: Option<ui::ModelIdentity>,
    profile: Option<String>,
    variant: Option<String>,
}

type Rail = (
    Option<u64>,
    Read<ui::AtRevision<ui::SessionPage>>,
    Option<String>,
    view::RailFilter,
    Option<ui::Note>,
);

enum NotificationResult {
    Authorization(bool),
    Failed,
}

struct Native {
    application: Box<dyn Application>,
    state: Arc<State>,
    app: Id,
    window: Id,
    handler: Id,
    root: Id,
    main_plane: Id,
    rail_plane: Id,
    nav_marker: Id,
    nav: Vec<Id>,
    rail: Flow,
    search: Id,
    new_chat: Id,
    panel: Flow,
    title: Id,
    status: Id,
    notice: Id,
    refresh: Id,
    pin: Id,
    pane_picker: Id,
    find: Id,
    find_count: Id,
    clear_find: Id,
    close_find: Id,
    find_open: bool,
    prior_find: Option<String>,
    session_filter: usize,
    rail_filter: view::RailFilter,
    pin_mode: bool,
    mode: Id,
    endpoint: Id,
    settings_hint: Id,
    connect: Id,
    disconnect: Id,
    composer: Id,
    composer_scroll: Id,
    compose: Id,
    directory: Id,
    choose_folder: Id,
    autonomy: Id,
    directory_paths: Vec<String>,
    unavailable_directory: bool,
    requested_models: Option<(u64, ui::ModelSource)>,
    model_editor: ModelEditor,
    chosen_folder: Option<(u64, String)>,
    opening_session: Option<(u64, String)>,
    actions: HashMap<Id, Action>,
    pane: Pane,
    draft: DraftEditor,
    settings: ConnectionEditor,
    selected_request: Option<RequestKey>,
    sent_requests: Vec<RequestKey>,
    form: Vec<FormInput>,
    transcript_rows: Vec<(Option<Id>, Id)>,
    local_notice: Option<String>,
    prior_rail: Option<Rail>,
    prior_panel: Option<(Page, Pane, Option<String>, Panel)>,
    prior_size: Option<Size>,
    prior_colors: Option<(u32, u32)>,
    announced: String,
    prior_revision: Option<u64>,
    prior_page: Option<Page>,
    command_palette: palette::PaletteState,
    palette_panel: Id,
    palette_query: Id,
    palette_list: Flow,
    palette_hint: Id,
    palette_opener: Id,
    shortcuts: ShortcutEditor,
    presentation: presentation::Presentation,
    system_tab: Option<management::Tab>,
    file_search: view::FileSearchRequest,
    completion: slash::Completion,
    suggestions: Flow,
    suggestion_status: Id,
    composer_caret: usize,
    requested_composer: Option<(u64, ui::ModelSource)>,
    layout: Layout,
    layout_path: PathBuf,
    rail_toggle: Id,
    rail_resize: Id,
    banner_plane: Id,
    banner_text: Id,
    banner_retry: Id,
    banner_settings: Id,
    attention: attention::Attention,
    attention_settings: preferences::Attention,
    attention_scope: (u64, Option<u64>),
    attention_sound: Id,
    notification_authorization: attention::NotificationAuthorization,
    notification_pending: Vec<attention::Kind>,
    notification_sender: mpsc::Sender<NotificationResult>,
    notification_receiver: mpsc::Receiver<NotificationResult>,
}

impl Native {
    fn new(
        application: Box<dyn Application>,
        app: Id,
        window: Id,
        handler: Id,
        box_class: Id,
        layout_path: PathBuf,
    ) -> Self {
        let (attention_settings, attention_notice) =
            match preferences::Attention::load(&layout_path.with_file_name("attention.json")) {
                Ok(value) => (value, None),
                Err(error) => (preferences::Attention::default(), Some(error.to_owned())),
            };
        let root = view(box_class);
        msg!(window, c"setContentView:", root => Id);
        let main_plane = backdrop(root);
        let rail_plane = backdrop(root);
        let nav_marker = backdrop(root);
        let mut actions = HashMap::new();
        let nav = PAGES
            .iter()
            .map(|page| {
                let control = button(root, handler, page.label());
                actions.insert(control, Action::Dispatch(Intent::Show(*page)));
                control
            })
            .collect();
        let new_chat = button(root, handler, "New chat");
        let search = input(root, "Search Sessions", "Search Sessions");
        key_target(search, handler);
        let rail = Flow::new(root, box_class, "Sessions");
        let title = label(root, "Chat", false, true);
        let status = label(root, "", false, false);
        let notice = label(root, "", false, false);
        let refresh = button(root, handler, "Refresh");
        let pin = button(root, handler, "Pin");
        let pane_picker = popup(
            root,
            handler,
            "Chat view",
            &["Transcript", "Requests", "Files", "Models"],
        );
        let find = input(root, "Find in transcript…", "Find in transcript");
        msg!(find, c"setDelegate:", handler => Id);
        let find_count = label(root, "", false, false);
        let clear_find = button(root, handler, "Clear");
        let close_find = button(root, handler, "Close find");
        let panel = Flow::new(root, box_class, "Workspace contents");
        let mode = popup(
            root,
            handler,
            "Backend mode",
            &["Use a shared backend", "Start my own backend"],
        );
        let endpoint = input(
            root,
            "Shared endpoint (optional)",
            "Shared backend endpoint",
        );
        let settings_hint = label(
            root,
            "Leave the endpoint blank to use the managed local backend.",
            true,
            false,
        );
        msg!(endpoint, c"setDelegate:", handler => Id);
        key_target(endpoint, handler);
        let connect = button(root, handler, "Connect");
        let disconnect = button(root, handler, "Disconnect");
        let composer_scroll = view(class(c"NSScrollView"));
        let composer = view(class(c"NSTextView"));
        msg!(composer, c"setRichText:", (false as Bool) => Bool);
        msg!(composer, c"setAllowsUndo:", (true as Bool) => Bool);
        msg!(composer, c"setAutomaticQuoteSubstitutionEnabled:", (false as Bool) => Bool);
        msg!(composer, c"setAutomaticDashSubstitutionEnabled:", (false as Bool) => Bool);
        msg!(composer, c"setFont:", font(13.0) => Id);
        msg!(composer, c"setDelegate:", handler => Id);
        msg!(composer, c"setTextContainerInset:", Size { width: 8.0, height: 12.0 } => Size);
        msg!(composer, c"setHorizontallyResizable:", (false as Bool) => Bool);
        msg!(composer, c"setVerticallyResizable:", (true as Bool) => Bool);
        let container = msg!(composer, c"textContainer"; Id);
        msg!(container, c"setContainerSize:", Size { width: 0.0, height: 1e7 } => Size);
        msg!(container, c"setWidthTracksTextView:", (true as Bool) => Bool);
        name(
            composer,
            "Message draft. Enter sends. Shift-Enter inserts a line break.",
        );
        msg!(composer_scroll, c"setBorderType:", 1usize => usize);
        msg!(composer_scroll, c"setHasVerticalScroller:", (true as Bool) => Bool);
        msg!(composer_scroll, c"setAutohidesScrollers:", (true as Bool) => Bool);
        msg!(composer, c"setAutoresizingMask:", 2usize => usize);
        msg!(composer_scroll, c"setDocumentView:", composer => Id);
        add(root, composer_scroll);
        let directory = popup(
            root,
            handler,
            "New chat workspace",
            &["Server default workspace"],
        );
        let choose_folder = button(root, handler, "Choose folder…");
        let autonomy = popup(
            root,
            handler,
            "New chat autonomy",
            &["Autonomous · Server default", "Always Ask", "Auto", "YOLO"],
        );
        let compose = button(root, handler, "Send");
        let (layout, layout_notice) = match Layout::load(&layout_path) {
            Ok(layout) => (layout, None),
            Err(error) => (Layout::default(), Some(error.to_string())),
        };
        let rail_toggle = button(root, handler, "");
        let symbol = msg!(class(c"NSImage"), c"imageWithSystemSymbolName:accessibilityDescription:", ns("sidebar.left") => Id, ns("Session list") => Id; Id);
        if symbol.is_null() {
            self::title(rail_toggle, "Sessions");
        } else {
            msg!(rail_toggle, c"setImage:", symbol => Id);
        }
        let rail_resize = msg!(class(c"NSSlider"), c"sliderWithValue:minValue:maxValue:target:action:", f64::from(layout.width(1440.0)) => f64, f64::from(preferences::LIST_MIN_WIDTH) => f64, f64::from(preferences::LIST_MAX_WIDTH) => f64, handler => Id, sel(c"performAction:") => Sel; Id);
        msg!(rail_resize, c"setNumberOfTickMarks:", 17isize => isize);
        msg!(rail_resize, c"setAllowsTickMarkValuesOnly:", (true as Bool) => Bool);
        name(rail_resize, "Resize Session list");
        add(root, rail_resize);
        let banner_plane = backdrop(root);
        let banner_text = label(root, "", true, false);
        let banner_retry = button(root, handler, view::BannerAction::Retry.label());
        let banner_settings = button(root, handler, view::BannerAction::OpenSettings.label());
        let suggestions = Flow::new(root, box_class, "Suggestions");
        let suggestion_status = label(root, "", false, false);
        let palette_panel = backdrop(root);
        let palette_query = input(
            root,
            "Search commands and Sessions",
            "Search commands and Sessions",
        );
        msg!(palette_query, c"setDelegate:", handler => Id);
        let palette_list = Flow::new(root, box_class, "Commands and Sessions");
        let palette_hint = label(
            root,
            "Searches the most recent Sessions only; use the rail search for older ones. Arrow keys move, Enter selects, Escape closes.",
            true,
            false,
        );

        actions.extend([
            (new_chat, Action::Dispatch(Intent::NewChat)),
            (search, Action::Search),
            (clear_find, Action::ClearFind),
            (close_find, Action::CloseFind),
            (refresh, Action::Dispatch(Intent::Refresh)),
            (pane_picker, Action::Pane),
            (mode, Action::Mode),
            (endpoint, Action::Connect),
            (connect, Action::Connect),
            (disconnect, Action::Dispatch(Intent::Disconnect)),
            (compose, Action::Compose),
            (directory, Action::Directory),
            (autonomy, Action::StageAutonomy),
            (choose_folder, Action::ChooseFolder),
            (rail_toggle, Action::ToggleRail),
            (rail_resize, Action::ResizeRail),
            (
                banner_retry,
                Action::Dispatch(view::BannerAction::Retry.intent()),
            ),
            (
                banner_settings,
                Action::Dispatch(view::BannerAction::OpenSettings.intent()),
            ),
        ]);

        let (notification_sender, notification_receiver) = mpsc::channel();
        Self {
            state: application.snapshot(),
            application,
            app,
            window,
            handler,
            root,
            main_plane,
            rail_plane,
            nav_marker,
            nav,
            rail,
            search,
            new_chat,
            panel,
            title,
            status,
            notice,
            refresh,
            pin,
            pane_picker,
            find,
            find_count,
            clear_find,
            close_find,
            find_open: false,
            prior_find: None,
            session_filter: 0,
            rail_filter: view::RailFilter::All,
            pin_mode: false,
            mode,
            endpoint,
            settings_hint,
            connect,
            disconnect,
            composer,
            composer_scroll,
            compose,
            directory,
            choose_folder,
            autonomy,
            directory_paths: Vec::new(),
            unavailable_directory: false,
            actions,
            requested_models: None,
            model_editor: ModelEditor::default(),
            chosen_folder: None,
            opening_session: None,
            pane: Pane::Transcript,
            draft: DraftEditor::default(),
            settings: ConnectionEditor::default(),
            selected_request: None,
            sent_requests: Vec::new(),
            form: Vec::new(),
            transcript_rows: Vec::new(),
            local_notice: match (layout_notice, attention_notice) {
                (Some(a), Some(b)) => Some(format!("{a} {b}")),
                (a, b) => a.or(b),
            },
            prior_rail: None,
            prior_panel: None,
            prior_size: None,
            prior_colors: None,
            announced: String::new(),
            prior_revision: None,
            prior_page: None,
            command_palette: palette::PaletteState::default(),
            palette_panel,
            palette_query,
            palette_list,
            palette_hint,
            palette_opener: NIL,
            shortcuts: ShortcutEditor::load(layout_path.with_file_name("settings.json")),
            presentation: settings::load_presentation(&layout_path.with_file_name("settings.json")),
            system_tab: None,
            file_search: view::FileSearchRequest::default(),
            completion: slash::Completion::default(),
            suggestions,
            suggestion_status,
            composer_caret: 0,
            requested_composer: None,
            layout,
            layout_path,
            rail_toggle,
            rail_resize,
            banner_plane,
            banner_text,
            banner_retry,
            banner_settings,
            attention: attention::Attention::default(),
            attention_settings,
            attention_scope: (0, None),
            attention_sound: NIL,
            notification_authorization: attention::NotificationAuthorization::default(),
            notification_pending: Vec::new(),
            notification_sender,
            notification_receiver,
        }
    }

    fn write_intent(&mut self, intent: Intent) -> bool {
        match self.application.submit(intent) {
            Ok(()) => true,
            Err(message) => {
                self.local_notice = Some(view::safe_text(message));
                false
            }
        }
    }

    fn refresh_snapshot(&mut self) {
        let (event_connection, events) = self.application.drain_attention();
        let snapshot = self.application.snapshot();
        if !Arc::ptr_eq(&self.state, &snapshot) {
            self.state = snapshot;
            self.draft.sync(&self.state);
        }
        let revision = self.state.connection.revision();
        let scope = (self.state.connection.generation, revision);
        if self.attention_scope != scope {
            let mut effects = Vec::new();
            self.attention.reset(|effect| effects.push(effect));
            for effect in effects {
                self.attention_effect(effect);
            }
            self.attention_scope = scope;
        }
        let focused = msg!(self.window, c"isKeyWindow"; Bool) != (false as Bool);
        let mut effects = Vec::new();
        if event_connection.generation == scope.0 && event_connection.revision() == scope.1 {
            for event in &events {
                self.attention
                    .event(event, self.attention_settings, focused, |effect| {
                        effects.push(effect)
                    });
            }
        }
        for effect in effects {
            self.attention_effect(effect);
        }
        if self.prior_revision != revision {
            self.sent_requests.clear();
            self.selected_request = None;
            self.prior_revision = revision;
            self.draft.model = None;
            self.draft.autonomy = None;
            self.requested_models = None;
            self.requested_composer = None;
            self.model_editor = ModelEditor::default();
            self.opening_session = None;
        }
        if self.opening_session.as_ref().is_some_and(|(revision, id)| {
            self.state.connection.revision() == Some(*revision)
                && (self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|session| &session.id == id)
                    || (self.state.chat.session.is_none()
                        && self.state.notice.is_some()
                        && matches!(self.state.chat.transcript, Read::Failed(_) | Read::Ready(_))))
        }) {
            self.opening_session = None;
        }
        if let Some((revision, chosen)) = &self.chosen_folder
            && self.state.connection.revision() == Some(*revision)
            && self
                .state
                .opened_directory
                .as_ref()
                .is_some_and(|result| result.revision == *revision && &result.value.path == chosen)
        {
            self.draft.directory = Some(chosen.clone());
            self.chosen_folder = None;
        }
        if let Some(selected) = &self.selected_request
            && matches!(self.state.chat.requests, Read::Ready(_))
            && selected.current(&self.state).is_none()
        {
            self.selected_request = None;
        }
    }

    fn stop_attention_sound(&mut self) {
        if self.attention_sound != NIL {
            msg!(self.attention_sound, c"stop"; Bool);
            msg!(self.attention_sound, c"release");
            self.attention_sound = NIL;
        }
    }

    fn post_notification(&mut self, kind: attention::Kind) -> bool {
        let center = msg!(class(c"UNUserNotificationCenter"), c"currentNotificationCenter"; Id);
        let content = msg!(class(c"UNMutableNotificationContent"), c"new"; Id);
        if center == NIL || content == NIL {
            if content != NIL {
                msg!(content, c"release");
            }
            return false;
        }
        let body = match kind {
            attention::Kind::Request => "A Session is waiting for your decision.",
            attention::Kind::Complete => "A Session finished running.",
            attention::Kind::Failure => "A Session failed. Open YCoding to review it.",
        };
        msg!(content, c"setTitle:", ns("YCoding") => Id);
        msg!(content, c"setBody:", ns(body) => Id);
        let request = msg!(class(c"UNNotificationRequest"), c"requestWithIdentifier:content:trigger:", ns(&uuid("attention")) => Id, content => Id, NIL => Id; Id);
        msg!(content, c"release");
        if request == NIL {
            return false;
        }
        let sender = self.notification_sender.clone();
        let completion = block2::RcBlock::new(move |error: Id| {
            if error != NIL {
                let _ = sender.send(NotificationResult::Failed);
            }
        });
        msg!(center, c"addNotificationRequest:withCompletionHandler:", request => Id, block2::RcBlock::as_ptr(&completion).cast::<c_void>() => Id);
        true
    }

    fn notification_results(&mut self) -> bool {
        let mut changed = false;
        while let Ok(result) = self.notification_receiver.try_recv() {
            changed = true;
            match result {
                NotificationResult::Authorization(allowed) => {
                    self.notification_authorization.resolve(allowed);
                    self.prior_panel = None;
                    let pending = std::mem::take(&mut self.notification_pending);
                    if allowed
                        && self.attention_settings.enabled
                        && self.attention_settings.notifications
                    {
                        for kind in pending {
                            if !self.post_notification(kind) {
                                self.local_notice =
                                    Some("Attention notification could not be delivered.".into());
                            }
                        }
                    }
                }
                NotificationResult::Failed => {
                    self.notification_pending.clear();
                    if self.notification_authorization.allowed().is_none() {
                        self.notification_authorization.fail();
                        self.prior_panel = None;
                    }
                    self.local_notice =
                        Some("Attention notification could not be delivered.".into());
                }
            }
        }
        changed
    }

    fn attention_effect(&mut self, effect: attention::Effect) {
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
                let bytes: &[u8] = match sound {
                    attention::Sound::Permission => include_bytes!(
                        "../../../../packages/tui/src/assets/audio/staplebops-06.mp3"
                    ),
                    attention::Sound::Question => {
                        include_bytes!("../../../../packages/tui/src/assets/audio/bip-bop-03.mp3")
                    }
                    attention::Sound::Complete => {
                        include_bytes!("../../../../packages/tui/src/assets/audio/bip-bop-01.mp3")
                    }
                    attention::Sound::Failure => {
                        include_bytes!("../../../../packages/tui/src/assets/audio/nope-03.mp3")
                    }
                };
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
            attention::Effect::Notify(kind) => match self.notification_authorization.allowed() {
                Some(true) => !self.post_notification(kind),
                Some(false) => false,
                None => {
                    self.notification_pending.push(kind);
                    if self.notification_authorization.begin() {
                        let center = msg!(class(c"UNUserNotificationCenter"), c"currentNotificationCenter"; Id);
                        if center == NIL {
                            self.notification_pending.clear();
                            self.notification_authorization.fail();
                            self.prior_panel = None;
                            self.local_notice =
                                Some("Attention notification could not be delivered.".into());
                            return;
                        }
                        let sender = self.notification_sender.clone();
                        let completion = block2::RcBlock::new(
                            move |allowed: objc2::runtime::Bool, error: Id| {
                                let result = if error == NIL {
                                    NotificationResult::Authorization(allowed.as_bool())
                                } else {
                                    NotificationResult::Failed
                                };
                                let _ = sender.send(result);
                            },
                        );
                        msg!(center, c"requestAuthorizationWithOptions:completionHandler:", 4usize => usize, block2::RcBlock::as_ptr(&completion).cast::<c_void>() => Id);
                    }
                    false
                }
            },
        };
        if failed {
            self.local_notice = Some("Attention could not be delivered. Review notification access or click this window to enable sound.".into());
        }
    }

    fn activate(&mut self, object: Id) {
        let before = Arc::clone(&self.state);
        self.refresh_snapshot();
        let Some(action) = self.actions.get(&object).cloned() else {
            return;
        };
        self.local_notice = None;
        if let Action::Answer(key, _)
        | Action::Form(key, _)
        | Action::Questions(key, _)
        | Action::Subagent(key)
        | Action::Recover(key, _) = &action
            && (key.current(&before).is_none() || key.current(&before) != key.current(&self.state))
        {
            self.local_notice = Some("The request changed. Open it again before answering.".into());
            self.render();
            return;
        }
        let revision = self.state.connection.revision();
        match action {
            Action::Dispatch(
                Intent::SelectSession {
                    revision: requested,
                    ..
                }
                | Intent::MoreSessions {
                    revision: requested,
                    ..
                }
                | Intent::Pin {
                    revision: requested,
                    ..
                },
            ) if Some(requested) != revision => {
                self.render();
                return;
            }
            Action::Dispatch(intent) => {
                self.dispatch(intent);
                if object == self.refresh && self.pane == Pane::Models {
                    self.request_models(true);
                }
            }
            Action::ExportAttachment(revision, session_id, message_id, digest) => {
                let picker = msg!(class(c"NSSavePanel"), c"savePanel"; Id);
                msg!(picker, c"setTitle:", ns("Save attachment") => Id);
                let accepted = msg!(picker, c"runModal"; isize) == 1;
                msg!(self.window, c"makeFirstResponder:", object => Id; Bool);
                if accepted {
                    self.refresh_snapshot();
                    if self.state.connection.revision() == Some(revision)
                        && self
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|session| session.id == session_id)
                    {
                        let url = msg!(picker, c"URL"; Id);
                        if msg!(url, c"isFileURL"; Bool) != (false as Bool) {
                            let path = rust_string(msg!(url, c"path"; Id));
                            self.dispatch(Intent::ExportAttachment {
                                revision,
                                session_id,
                                message_id,
                                digest,
                                path,
                            });
                        }
                    }
                }
            }
            Action::Mode => {
                self.settings.select_mode(choice_index(self.mode));
            }
            Action::AttentionEnabled
            | Action::AttentionNotifications
            | Action::AttentionSound
            | Action::AttentionVolume => {
                let volume = matches!(action, Action::AttentionVolume);
                match action {
                    Action::AttentionEnabled => {
                        self.attention_settings.enabled = !self.attention_settings.enabled
                    }
                    Action::AttentionNotifications => {
                        self.attention_settings.notifications =
                            !self.attention_settings.notifications
                    }
                    Action::AttentionSound => {
                        self.attention_settings.sound = !self.attention_settings.sound
                    }
                    Action::AttentionVolume => {
                        self.attention_settings.volume = (msg!(object, c"doubleValue"; f64) / 5.0)
                            .round()
                            .clamp(0.0, 20.0)
                            / 20.0
                    }
                    _ => unreachable!(),
                }
                if !self.attention_settings.enabled || !self.attention_settings.notifications {
                    self.notification_pending.clear();
                }
                let mut effects = Vec::new();
                attention::Attention::settings_changed(self.attention_settings, |effect| {
                    effects.push(effect)
                });
                for effect in effects {
                    self.attention_effect(effect);
                }
                if self
                    .attention_settings
                    .save(&self.layout_path.with_file_name("attention.json"))
                    .is_err()
                {
                    self.local_notice = Some(if volume { "The sound volume could not be saved. It applies only to this window." } else { "The attention preference could not be saved. It applies only to this window." }.into());
                }
                self.prior_panel = None;
            }
            Action::Connect => {
                if self.settings.mode == Mode::Shared {
                    let endpoint = field_value(self.endpoint);
                    self.settings.changed |= self.settings.endpoint != endpoint;
                    self.settings.endpoint = endpoint;
                }
                self.sync_settings();
                let phase = &self.state.connection.phase;
                if matches!(phase, ui::ConnectionPhase::Disconnecting)
                    || (!self.settings.changed
                        && matches!(
                            phase,
                            ui::ConnectionPhase::Ready { .. }
                                | ui::ConnectionPhase::Connecting
                                | ui::ConnectionPhase::Reconnecting
                        ))
                {
                    self.render();
                    return;
                }
                let retry = matches!(self.state.connection.phase, ui::ConnectionPhase::Failed(_));
                match self.settings.connect(retry) {
                    Ok(intent) => {
                        self.write_intent(intent);
                    }
                    Err(error) => {
                        self.local_notice = Some(error.into());
                        msg!(self.window, c"makeFirstResponder:", self.endpoint => Id; Bool);
                    }
                }
            }
            Action::Search => {
                if revision.is_some() {
                    match view::search_term(&field_value(self.search)) {
                        Ok(search) => {
                            self.write_intent(Intent::FindSessions(search));
                        }
                        Err(error) => self.local_notice = Some(error.into()),
                    }
                }
            }
            Action::SessionFilter => self.session_filter = choice_index(object).unwrap_or(0).min(3),
            Action::RailFilter => {
                self.rail_filter = view::RailFilter::ALL[choice_index(object).unwrap_or(0).min(3)]
            }
            Action::TogglePinMode => self.pin_mode = !self.pin_mode,
            Action::OverviewPin(revision, session_id, pinned) => {
                if self.state.connection.revision() == Some(revision)
                    && let Some(row) =
                        view::visible(&self.state.sessions, Some(revision)).and_then(|page| {
                            page.items
                                .iter()
                                .find(|row| row.id == session_id && row.pinned != pinned)
                        })
                {
                    let intent = view::pin_intent(revision, row);
                    self.write_intent(intent);
                }
            }
            Action::FindTranscript => {
                self.open_find();
                return;
            }
            Action::PaletteChoose(index) => {
                self.command_palette.active = index;
                self.choose_palette();
                return;
            }
            Action::Suggest(index) => {
                self.completion.active = index;
                self.accept_suggestion();
                return;
            }
            Action::ToggleRail => self.toggle_rail(),
            Action::ShortcutCommand => {
                if let Some((id, _)) = choice_index(object)
                    .and_then(|index| ShortcutEditor::options().get(index).cloned())
                {
                    self.shortcuts.select(id);
                }
            }
            Action::ChooseShortcut(id) => {
                self.shortcuts.select(id);
            }
            Action::RecordShortcut => {
                if self.shortcuts.recording() {
                    self.shortcuts.stop_recording();
                } else {
                    self.shortcuts.start_recording();
                }
            }
            Action::UnbindShortcut => {
                self.shortcuts.unbind();
                self.shortcut_notice();
            }
            Action::DefaultShortcut => {
                self.shortcuts.use_default();
                self.shortcut_notice();
            }
            Action::ResetShortcuts => {
                self.shortcuts.reset_all();
                self.shortcut_notice();
            }
            Action::ResizeRail => {
                let width =
                    preferences::clamp_list_width(msg!(self.rail_resize, c"doubleValue"; f64));
                self.layout.list_width = Some(width);
                if let Err(error) = Layout::save_width(&self.layout_path, width) {
                    self.local_notice = Some(error.to_string());
                }
                self.prior_rail = None;
            }
            Action::ClearFind | Action::CloseFind => {
                set_value(self.find, "");
                self.find_open = object != self.close_find;
                self.render();
                let focus = if self.find_open {
                    self.find
                } else {
                    self.pane_picker
                };
                msg!(self.window, c"makeFirstResponder:", focus => Id; Bool);
                return;
            }
            Action::Pane => {
                self.pane = match choice_index(self.pane_picker) {
                    Some(1) => Pane::Requests,
                    Some(2) => Pane::Files,
                    Some(3) => Pane::Models,
                    _ => Pane::Transcript,
                };
            }
            Action::Directory => match choice_index(self.directory) {
                Some(0) => self.draft.directory = None,
                Some(index) if index <= self.directory_paths.len() => {
                    self.draft.directory = self.directory_paths.get(index - 1).cloned()
                }
                _ => {}
            },
            Action::ChooseFolder => self.choose_folder(),
            Action::Compose => {
                if self.draft.action(&self.state) == ComposerAction::Stop {
                    if let Some((revision, session)) =
                        revision.zip(self.state.chat.session.as_ref())
                    {
                        self.write_intent(Intent::Stop {
                            revision,
                            session_id: session.id.clone(),
                        });
                    }
                } else {
                    self.send();
                }
            }
            Action::ChooseRequest(key) => {
                if key.current(&self.state).is_some() {
                    self.selected_request = Some(key);
                }
            }
            Action::LeaveRequest => self.selected_request = None,
            Action::Answer(key, decision) => self.answer(&key, decision),
            Action::Recover(key, action) => {
                if let Some(intent) = view::recover_guardrail(&self.state, &key, action) {
                    self.write_intent(intent);
                }
            }
            Action::Form(key, review) => {
                let answer = self
                    .form
                    .iter()
                    .filter_map(|item| {
                        item.control
                            .read()
                            .unwrap_or(Some(AnswerValue::Number(f64::NAN)))
                            .map(|value| (item.key.clone(), value))
                    })
                    .collect();
                self.answer(
                    &key,
                    if review {
                        Decision::Review(ReviewDecision::Form(answer))
                    } else {
                        Decision::Form(answer)
                    },
                );
            }
            Action::Questions(key, review) => {
                let result = self
                    .form
                    .iter()
                    .map(|field| match field.control.read() {
                        Ok(Some(AnswerValue::Text(value))) => Ok(vec![value]),
                        Ok(Some(AnswerValue::Choices(values))) => Ok(values),
                        _ => Err(()),
                    })
                    .collect::<Result<Vec<_>, ()>>();
                match result {
                    Ok(answers) => self.answer(
                        &key,
                        if review {
                            Decision::Review(ReviewDecision::Question(answers))
                        } else {
                            Decision::Question(answers)
                        },
                    ),
                    Err(()) => {
                        self.local_notice =
                            Some("Select or enter an answer for each question.".into())
                    }
                }
            }
            Action::Subagent(key) => {
                if let Some(Ok(Some(AnswerValue::Text(value)))) =
                    self.form.first().map(|field| field.control.read())
                {
                    self.answer(
                        &key,
                        Decision::Review(ReviewDecision::SubagentQuestion(value)),
                    );
                } else {
                    self.local_notice = Some("Enter an answer before submitting.".into());
                }
            }
            Action::FindModel => self.model_editor.search = field_value(object),
            Action::PickModel(options) => {
                self.model_editor.identity = choice_index(object)
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| options.get(i))
                    .cloned();
                self.model_editor.profile = None;
                self.model_editor.variant = None;
            }
            Action::PickProfile(options) => {
                self.model_editor.profile = choice_index(object)
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| options.get(i))
                    .cloned();
                self.model_editor.variant = None;
            }
            Action::PickVariant(options) => {
                self.model_editor.variant = choice_index(object)
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| options.get(i))
                    .cloned();
            }
            Action::StageAutonomy if !self.draft.locked() => {
                self.draft.autonomy = match choice_index(self.autonomy) {
                    Some(1) => Some(ui::Autonomy::Manual),
                    Some(2) => Some(ui::Autonomy::Auto),
                    Some(3) => Some(ui::Autonomy::Yolo),
                    _ => None,
                };
            }
            Action::StageAutonomy => {}
            Action::StageModel(revision, source, choice) => {
                if !self.draft.locked()
                    && self.state.connection.revision() == Some(revision)
                    && self.state.chat.session.is_none()
                    && source == self.model_source()
                    && view::visible(&self.state.models, Some(revision)).is_some_and(|catalog| {
                        catalog.source == source && view::listed_choice(catalog, &choice)
                    })
                {
                    self.draft.model = Some((revision, self.draft.directory.clone(), choice));
                    self.prior_panel = None;
                }
            }
            Action::DefaultModel => {
                if !self.draft.locked() {
                    self.draft.model = None;
                    self.prior_panel = None;
                }
            }
            Action::System(revision, source, mut change) => {
                if self.state.connection.revision() != Some(revision)
                    || self.state.system_busy
                    || self.system_source() != source
                    || !view::visible(&self.state.system, Some(revision))
                        .is_some_and(|system| system.source == source)
                {
                    self.local_notice =
                        Some("The system view changed. Refresh before trying again.".into());
                } else {
                    let alert = msg!(class(c"NSAlert"), c"new"; Id);
                    msg!(alert, c"setMessageText:", ns("Confirm") => Id);
                    let url_field = if matches!(
                        change,
                        ui::SystemChange::IsolatedBrowserStart { .. }
                    ) {
                        let field = view(class(c"NSTextField"));
                        set_frame(field, rect(0.0, 0.0, 400.0, 32.0));
                        msg!(field, c"setPlaceholderString:", ns("https://example.org") => Id);
                        name(field, "Browser URL");
                        msg!(alert, c"setAccessoryView:", field => Id);
                        msg!(alert, c"setInformativeText:", ns("Enter a URL for the isolated browser.") => Id);
                        Some(field)
                    } else {
                        msg!(alert, c"setInformativeText:", ns(&management::prompt(&change)) => Id);
                        None
                    };
                    msg!(alert, c"addButtonWithTitle:", ns("Cancel") => Id; Id);
                    msg!(alert, c"addButtonWithTitle:", ns("Confirm") => Id; Id);
                    let accepted = msg!(alert, c"runModal"; isize) == 1001;
                    if let Some(field) = url_field {
                        change = ui::SystemChange::IsolatedBrowserStart {
                            url: field_value(field),
                        };
                    }
                    msg!(alert, c"release");
                    self.refresh_snapshot();
                    if accepted
                        && self.state.connection.revision() == Some(revision)
                        && !self.state.system_busy
                        && self.system_source() == source
                        && view::visible(&self.state.system, Some(revision))
                            .is_some_and(|system| system.source == source)
                    {
                        self.write_intent(Intent::ManageSystem {
                            revision,
                            source,
                            change,
                        });
                    }
                }
            }
            Action::RevealPairing(revision, source) => {
                if source == self.system_source()
                    && let Some(pairing) = view::pairing(&self.state, revision, &source)
                {
                    let alert = msg!(class(c"NSAlert"), c"new"; Id);
                    msg!(alert, c"setMessageText:", ns("Browser pairing secret") => Id);
                    msg!(alert, c"setInformativeText:", ns(&format!("Expires {}", pairing.expires_at)) => Id);
                    let field = view(class(c"NSTextField"));
                    set_frame(field, rect(0.0, 0.0, 400.0, 32.0));
                    msg!(field, c"setEditable:", false as Bool => Bool);
                    msg!(field, c"setSelectable:", true as Bool => Bool);
                    set_value(field, &pairing.secret);
                    name(field, "Pairing secret");
                    msg!(alert, c"setAccessoryView:", field => Id);
                    msg!(alert, c"addButtonWithTitle:", ns("Close") => Id; Id);
                    msg!(alert, c"runModal"; isize);
                    msg!(alert, c"release");
                } else {
                    self.local_notice = Some("Refresh pairing before revealing the secret.".into());
                }
            }
            Action::CopyPairing(revision, source) => {
                if source == self.system_source()
                    && let Some(pairing) = view::pairing(&self.state, revision, &source)
                {
                    let pasteboard = msg!(class(c"NSPasteboard"), c"generalPasteboard"; Id);
                    msg!(pasteboard, c"clearContents"; isize);
                    if msg!(pasteboard, c"setString:forType:", ns(&pairing.secret) => Id, ns("public.utf8-plain-text") => Id; Bool)
                        == (false as Bool)
                    {
                        self.local_notice = Some("The pairing secret could not be copied.".into());
                    } else {
                        self.local_notice = Some("Pairing secret copied.".into());
                    }
                } else {
                    self.local_notice = Some("Refresh pairing before copying the secret.".into());
                }
            }
            Action::RefreshSystem(tab) => self.open_system(tab),
            Action::SwitchModel(revision, session_id, choice) => {
                if let Some(intent) = view::switch_model(&self.state, revision, &session_id, choice)
                {
                    self.write_intent(intent);
                } else {
                    self.local_notice = Some(
                        "Stop any running chat and refresh the model list before switching.".into(),
                    );
                }
            }
        }
        self.render();
        if let Action::Pane = self
            .actions
            .get(&object)
            .cloned()
            .unwrap_or(Action::Directory)
        {
            msg!(self.window, c"makeFirstResponder:", self.pane_picker => Id; Bool);
        }
    }

    fn dispatch(&mut self, intent: Intent) {
        if !matches!(
            intent,
            Intent::ReadSystem { .. } | Intent::ManageSystem { .. }
        ) {
            self.system_tab = None;
        }
        if matches!(intent, Intent::SelectSession { .. } | Intent::NewChat) {
            self.pane = Pane::Transcript;
            self.selected_request = None;
        }
        if matches!(intent, Intent::Refresh) && matches!(self.state.chat.requests, Read::Ready(_)) {
            self.sent_requests.clear();
            self.prior_panel = None;
        }
        let opening = match &intent {
            Intent::SelectSession {
                revision,
                session_id,
            } => Some((*revision, session_id.clone())),
            _ => None,
        };
        let new_chat = intent == Intent::NewChat;
        if self.write_intent(intent) && (opening.is_some() || new_chat) {
            self.opening_session = opening;
        }
    }

    fn open_find(&mut self) {
        if self.state.page == Page::Chat && self.state.chat.session.is_some() {
            self.pane = Pane::Transcript;
            self.find_open = true;
            self.render();
            msg!(self.window, c"makeFirstResponder:", self.find => Id; Bool);
        }
    }

    fn toggle_rail(&mut self) {
        let collapsed = !self.layout.list_collapsed;
        self.layout.list_collapsed = collapsed;
        if let Err(error) = Layout::save_collapsed(&self.layout_path, collapsed) {
            self.local_notice = Some(error.to_string());
        }
        self.prior_rail = None;
    }

    fn change_presentation(&mut self, change: PresentationChange) {
        let (next, notice) = settings::save_presentation(
            &self.layout_path.with_file_name("settings.json"),
            self.presentation,
            change,
        );
        self.presentation = next;
        self.prior_panel = None;
        if let Some(notice) = notice {
            self.local_notice = Some(notice.into());
        }
        self.apply_theme();
    }

    fn apply_theme(&self) {
        let appearance = if self.presentation.theme == "system" {
            NIL
        } else {
            let name = match presentation::resolve_theme(self.presentation.theme, false).0 {
                presentation::Appearance::Light => unsafe { NSAppearanceNameAqua },
                presentation::Appearance::Dark => unsafe { NSAppearanceNameDarkAqua },
            };
            msg!(class(c"NSAppearance"), c"appearanceNamed:", name => Id; Id)
        };
        msg!(self.window, c"setAppearance:", appearance => Id);
    }

    fn stash(&mut self) {
        let file = self.layout_path.with_file_name("settings.json");
        self.draft
            .edit(rust_string(msg!(self.composer, c"string"; Id)));
        if self.draft.locked() {
            return;
        }
        let directory = self
            .state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.clone());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let entries = settings::load_stashes(&file);
        let (next, restored) = stash::toggle(
            &entries,
            self.draft.text(),
            self.draft.picks(),
            directory,
            uuid("stash_"),
            now,
        );
        if next == entries {
            self.local_notice = Some(stash::EMPTY.into());
            return;
        }
        if settings::save_stashes(&file, &next).is_err() {
            self.local_notice = Some(
                if restored.is_some() {
                    stash::NOT_RESTORED
                } else {
                    stash::NOT_SAVED
                }
                .into(),
            );
            return;
        }
        match restored {
            Some(entry) => self.draft.restore(entry.text, entry.picks),
            None => self.draft.clear(),
        }
        msg!(self.composer, c"setString:", ns(self.draft.text()) => Id);
    }

    fn open_system(&mut self, tab: management::Tab) {
        let Some(revision) = self.state.connection.revision() else {
            self.local_notice = Some("Connect to a backend first.".into());
            return;
        };
        let source = self.system_source();
        self.system_tab = Some(tab);
        self.write_intent(Intent::ReadSystem { revision, source });
    }

    fn system_source(&self) -> ui::ModelSource {
        match &self.state.chat.session {
            Some(session) => ui::ModelSource::Session(session.id.clone()),
            None => ui::ModelSource::Directory(None),
        }
    }

    fn apply_effect(&mut self, effect: palette::Effect) {
        match effect {
            palette::Effect::Documentation => {
                let url = msg!(class(c"NSURL"), c"URLWithString:", ns("https://ycoding.althenia.app/docs") => Id; Id);
                let workspace = msg!(class(c"NSWorkspace"), c"sharedWorkspace"; Id);
                if url.is_null() || msg!(workspace, c"openURL:", url => Id; Bool) == (false as Bool)
                {
                    self.local_notice =
                        Some("The documentation could not be opened in the browser.".into());
                }
            }
            palette::Effect::Intent(intent) => self.dispatch(*intent),
            palette::Effect::Palette => self.toggle_palette(),
            palette::Effect::Find(query) => {
                if !query.is_empty() {
                    set_value(self.find, &query);
                }
                self.open_find();
            }
            palette::Effect::ToggleThinking => {
                self.change_presentation(PresentationChange::Thinking(!self.presentation.thinking))
            }
            palette::Effect::ToggleAnimations => self.change_presentation(
                PresentationChange::Animations(!self.presentation.animations),
            ),
            palette::Effect::Theme(theme) => {
                self.change_presentation(PresentationChange::Theme(theme))
            }
            palette::Effect::Appearance => self.dispatch(Intent::Show(Page::Settings)),
            palette::Effect::Note(text) => self.local_notice = Some(text),
            palette::Effect::Panel(tab) => self.open_system(tab),
            palette::Effect::Processes => self.dispatch(Intent::Show(Page::Team)),
            palette::Effect::Stash => self.stash(),
            palette::Effect::ComposeCommand(name) => {
                self.draft
                    .edit(rust_string(msg!(self.composer, c"string"; Id)));
                if self.draft.locked() || !self.draft.text().trim().is_empty() {
                    self.local_notice =
                        Some("Keep or clear the current draft before entering a command.".into());
                } else {
                    self.draft.edit(format!("/{name} "));
                    msg!(self.composer, c"setString:", ns(self.draft.text()) => Id);
                    self.composer_caret = self.draft.text().encode_utf16().count();
                    msg!(self.composer, c"setSelectedRange:", Range { location: self.composer_caret, length: 0 } => Range);
                    msg!(self.window, c"makeFirstResponder:", self.composer => Id; Bool);
                }
            }
            palette::Effect::SessionTool(_) => {
                self.local_notice =
                    Some("This tool is not available in the native Desktop window.".into())
            }
            palette::Effect::Models => {
                if self.state.page == Page::Chat {
                    self.pane = Pane::Models;
                }
            }
            palette::Effect::ToggleRail => self.toggle_rail(),
            palette::Effect::ManageSession(change) => {
                self.manage_session(change);
            }
            palette::Effect::ConfirmQuit => {
                let alert = msg!(class(c"NSAlert"), c"new"; Id);
                msg!(alert, c"setMessageText:", ns("Quit YCoding Desktop?") => Id);
                msg!(alert, c"setInformativeText:", ns("A shared backend keeps running. A private backend stops with this window.") => Id);
                msg!(alert, c"addButtonWithTitle:", ns("Cancel") => Id; Id);
                msg!(alert, c"addButtonWithTitle:", ns("Quit") => Id; Id);
                let accepted = msg!(alert, c"runModal"; isize) == 1001;
                msg!(alert, c"release");
                if accepted {
                    msg!(self.app, c"stop:", NIL => Id);
                }
            }
        }
    }

    fn manage_session(&mut self, change: ui::SessionManage) -> bool {
        self.refresh_snapshot();
        let intent = match view::manage_session(&self.state, change.clone()) {
            Ok(intent) => intent,
            Err(notice) => {
                if let Some(notice) = notice {
                    self.local_notice = Some(notice.into());
                }
                return false;
            }
        };
        let alert = msg!(class(c"NSAlert"), c"new"; Id);
        msg!(alert, c"setMessageText:", ns("Confirm") => Id);
        msg!(alert, c"setInformativeText:", ns(&change.prompt()) => Id);
        msg!(alert, c"addButtonWithTitle:", ns("Cancel") => Id; Id);
        msg!(alert, c"addButtonWithTitle:", ns("Confirm") => Id; Id);
        let accepted = msg!(alert, c"runModal"; isize) == 1001;
        msg!(alert, c"release");
        self.refresh_snapshot();
        accepted
            && view::manage_session(&self.state, change).as_ref() == Ok(&intent)
            && self.write_intent(intent)
    }

    fn shortcut_notice(&mut self) {
        if let Some(notice) = self.shortcuts.notice() {
            self.local_notice = Some(notice.into());
        }
    }

    fn shortcut(&mut self, event: Id) -> bool {
        if msg!(event, c"type"; usize) != 10 {
            return false;
        }
        let characters = rust_string(msg!(event, c"charactersIgnoringModifiers"; Id));
        let flags = msg!(event, c"modifierFlags"; usize);
        let repeat = msg!(event, c"isARepeat"; Bool) != (false as Bool);
        let responder = msg!(self.window, c"firstResponder"; Id);
        let editable = !responder.is_null()
            && msg!(responder, c"isKindOfClass:", class(c"NSText") => Id; Bool) != (false as Bool);
        let composing = editable && msg!(responder, c"hasMarkedText"; Bool) != (false as Bool);
        let modal = !msg!(self.app, c"modalWindow"; Id).is_null()
            || !msg!(self.window, c"attachedSheet"; Id).is_null();
        let input = keyboard::event_input(&characters, flags, repeat, composing);
        let focus = keyboard::Focus {
            editable,
            modal,
            palette: self.command_palette.is_open(),
        };
        if self.shortcuts.recording() && self.state.page == Page::Settings {
            let handled = self.shortcuts.capture(&input, true);
            self.shortcut_notice();
            self.render();
            return handled;
        }
        let state = self.state.clone();
        let scope = commands::Scope::of(&state);
        let Some(effect) = keyboard::desktop_shortcut(&input, focus, self.shortcuts.overrides())
            .and_then(|action| palette::shortcut_effect(action, &scope))
        else {
            return false;
        };
        self.refresh_snapshot();
        self.apply_effect(effect);
        self.render();
        true
    }

    fn palette_owner(&self) -> Option<palette::Owner> {
        (self.state.page == Page::Chat).then(|| palette::Owner {
            session_id: self
                .state
                .chat
                .session
                .as_ref()
                .filter(|_| self.state.connection.revision().is_some())
                .map(|row| row.id.clone()),
            ..palette::Owner::default()
        })
    }

    fn palette_actions(&self) -> Vec<palette::Action> {
        let owner = self.palette_owner();
        let revision = self.state.connection.revision();
        let rows = view::visible(&self.state.sessions, revision)
            .map(|page| page.items.as_slice())
            .unwrap_or_default();
        let new_shortcut = keyboard::bindings(self.shortcuts.overrides())
            .iter()
            .filter(|entry| entry.action == "new")
            .map(|entry| keyboard::shortcut_label(&entry.binding, true))
            .collect::<Vec<_>>()
            .join(", ");
        let context = palette::Context {
            page: self.state.page,
            selected_session: self
                .state
                .chat
                .session
                .as_ref()
                .filter(|_| revision.is_some())
                .map(|row| row.id.as_str()),
            sessions: rows,
            owner: owner.as_ref(),
            theme: self.presentation.theme,
            animations: self.presentation.animations,
            rail_collapsed: self.layout.list_collapsed,
            new_shortcut: (!new_shortcut.is_empty()).then_some(new_shortcut),
        };
        palette::native_actions(
            palette::actions(&context),
            &commands::Scope::of(&self.state),
        )
    }

    fn palette_count(&self) -> usize {
        let list = self.palette_actions();
        palette::sections(&list, &self.command_palette.query)
            .iter()
            .map(|(_, items)| items.len())
            .sum()
    }

    fn toggle_palette(&mut self) {
        if self.command_palette.is_open() {
            self.command_palette.close();
            self.restore_palette_focus();
            return;
        }
        let mut opener = msg!(self.window, c"firstResponder"; Id);
        if !opener.is_null()
            && msg!(opener, c"isKindOfClass:", class(c"NSText") => Id; Bool) != (false as Bool)
            && msg!(opener, c"isFieldEditor"; Bool) != (false as Bool)
        {
            opener = msg!(opener, c"delegate"; Id);
        }
        self.palette_opener = opener;
        self.command_palette.open();
        set_value(self.palette_query, "");
        self.render();
        msg!(self.window, c"makeFirstResponder:", self.palette_query => Id; Bool);
    }

    fn restore_palette_focus(&mut self) {
        self.render();
        let opener = std::mem::replace(&mut self.palette_opener, NIL);
        if !opener.is_null() {
            msg!(self.window, c"makeFirstResponder:", opener => Id; Bool);
        }
    }

    fn choose_palette(&mut self) {
        self.refresh_snapshot();
        let list = self.palette_actions();
        let flat: Vec<&palette::Action> = palette::sections(&list, &self.command_palette.query)
            .into_iter()
            .flat_map(|(_, items)| items)
            .collect();
        let owner = self.palette_owner().and_then(|owner| owner.session_id);
        let Some(run) = self.command_palette.choose(&flat, owner.as_deref()) else {
            self.render();
            return;
        };
        self.restore_palette_focus();
        let state = self.state.clone();
        if let Some(effect) = palette::effect(&run, &commands::Scope::of(&state)) {
            self.apply_effect(effect);
        }
        self.render();
    }

    fn palette_key(&mut self, key: &str) {
        if key == "Enter" {
            self.choose_palette();
            return;
        }
        let count = self.palette_count();
        self.command_palette.key(key, count);
        if self.command_palette.is_open() {
            self.render();
        } else {
            self.restore_palette_focus();
        }
    }

    fn draw_palette(&mut self, focus: u32) {
        self.palette_list.replace(&mut self.actions);
        let list = self.palette_actions();
        let sections = palette::sections(&list, &self.command_palette.query);
        let count: usize = sections.iter().map(|(_, items)| items.len()).sum();
        if self.command_palette.active >= count {
            self.command_palette.active = 0;
        }
        if count == 0 {
            self.palette_list
                .text("No matching commands or Sessions.", false);
        }
        let mut index = 0;
        for (group, items) in &sections {
            self.palette_list.text(group.label(), true);
            for action in items {
                let label = view::safe_text(&action.label);
                let control = button(self.palette_list.document, self.handler, &label);
                let mut accessible = label;
                for extra in [&action.detail, &action.shortcut].into_iter().flatten() {
                    accessible.push_str(", ");
                    accessible.push_str(&view::safe_text(extra));
                }
                if index == self.command_palette.active {
                    msg!(control, c"setBezelColor:", color(focus) => Id);
                    accessible.push_str(", selected");
                }
                name(control, &accessible);
                self.palette_list.control(control, 28.0);
                self.palette_list
                    .action(control, Action::PaletteChoose(index), &mut self.actions);
                if let Some(detail) = &action.detail {
                    self.palette_list.text(&view::safe_text(detail), false);
                }
                index += 1;
            }
        }
    }

    fn completion_items(&self) -> (Option<slash::Trigger>, Vec<slash::Suggestion>) {
        if self.state.page != Page::Chat || self.draft.locked() {
            return (None, Vec::new());
        }
        let text = self.draft.text();
        let Some(trigger) =
            slash::composer_trigger(text, slash::byte_offset(text, self.composer_caret))
        else {
            return (None, Vec::new());
        };
        if trigger.kind == slash::TriggerKind::Mention {
            let (items, _) = view::mention_items(
                &self.state,
                &self.model_source(),
                &self.mention_directory(),
                &trigger.query,
            );
            return (Some(trigger), items);
        }
        let catalog = view::visible(&self.state.composer, self.state.connection.revision());
        let items = slash::composer_suggestions(
            &trigger,
            catalog.map_or(&[][..], |catalog| &catalog.commands),
            catalog.map_or(&[][..], |catalog| &catalog.skills),
        );
        (Some(trigger), items)
    }

    fn mention_directory(&self) -> String {
        self.state
            .chat
            .session
            .as_ref()
            .map_or_else(
                || self.draft.directory.clone(),
                |session| session.directory.clone(),
            )
            .unwrap_or_default()
    }

    fn request_composer(&mut self) {
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let source = self.model_source();
        if self
            .requested_composer
            .as_ref()
            .is_some_and(|(prior, previous)| *prior == revision && *previous == source)
        {
            return;
        }
        if self.write_intent(Intent::ReadComposer {
            revision,
            source: source.clone(),
        }) {
            self.requested_composer = Some((revision, source));
        }
    }

    fn sync_caret(&mut self) {
        let range = msg!(self.composer, c"selectedRange"; Range);
        self.composer_caret = range.location;
    }

    fn accept_suggestion(&mut self) {
        let (trigger, items) = self.completion_items();
        let (Some(trigger), Some(item)) = (trigger, items.get(self.completion.active)) else {
            return;
        };
        let text = self.draft.text().to_owned();
        let caret = slash::byte_offset(&text, self.composer_caret);
        let (next, at) = slash::insert_completion(&text, trigger.start, caret, &item.insert);
        if !item.keep_open {
            self.completion.chosen(Some(&trigger));
        }
        self.draft.edit(next.clone());
        if let Some(pick) = &item.pick {
            self.draft.pick(pick.clone());
        }
        msg!(self.composer, c"setString:", ns(&next) => Id);
        self.composer_caret = slash::utf16_offset(&next, at);
        msg!(self.composer, c"setSelectedRange:", Range { location: self.composer_caret, length: 0 } => Range);
        self.render();
        msg!(self.window, c"makeFirstResponder:", self.composer => Id; Bool);
    }

    fn completion_key(&mut self, key: &str) -> bool {
        let (trigger, items) = self.completion_items();
        match self
            .completion
            .key(key, trigger.as_ref(), items.len(), false)
        {
            slash::Keyed::Pass => false,
            slash::Keyed::Handled => {
                self.render();
                true
            }
            slash::Keyed::Choose(index) => {
                self.completion.active = index;
                self.accept_suggestion();
                true
            }
        }
    }

    fn layout_overlays(&mut self, size: Size, track: f64, track_width: f64, colors: &Palette) {
        let width = size.width.max(1000.0);
        let height = size.height.max(600.0);
        let (trigger, items) = self.completion_items();
        self.completion.update(trigger.as_ref());
        let open = self.completion.is_open(trigger.as_ref());
        if open {
            self.request_composer();
        }
        let mention = trigger
            .as_ref()
            .filter(|trigger| trigger.kind == slash::TriggerKind::Mention);
        let mut files_failed = false;
        if let Some(trigger) = mention.filter(|_| open) {
            let source = self.model_source();
            let directory = self.mention_directory();
            if let Some(intent) =
                self.file_search
                    .next(&self.state, &source, &directory, &trigger.query)
            {
                self.write_intent(intent);
            }
            files_failed = view::mention_items(&self.state, &source, &directory, &trigger.query).1;
        }
        let catalog = match &self.state.composer {
            Read::Failed(_) => slash::CatalogRead::Failed,
            read => view::visible(read, self.state.connection.revision())
                .map_or(slash::CatalogRead::Loading, slash::CatalogRead::Ready),
        };
        let status = trigger.as_ref().filter(|_| open).and_then(|trigger| {
            slash::completion_status(trigger, items.len(), catalog, files_failed)
        });
        hide(self.suggestions.scroll, !open || items.is_empty());
        hide(self.suggestion_status, status.is_none());
        set_value(self.suggestion_status, status.unwrap_or_default());
        ink(self.suggestion_status, colors.ink);
        set_frame(
            self.suggestion_status,
            rect(track, height - 120.0, track_width.min(480.0), 22.0),
        );
        if open && !items.is_empty() {
            let position = self.suggestions.position();
            self.suggestions.replace(&mut self.actions);
            for (index, item) in items.iter().enumerate() {
                let label = view::safe_text(&item.label);
                let control = button(self.suggestions.document, self.handler, &label);
                let mut accessible = label;
                if let Some(description) = &item.description {
                    accessible.push_str(", ");
                    accessible.push_str(&view::safe_text(description));
                }
                if index == self.completion.active {
                    msg!(control, c"setBezelColor:", color(colors.focus) => Id);
                    accessible.push_str(", selected");
                }
                name(control, &accessible);
                self.suggestions.control(control, 26.0);
                self.suggestions
                    .action(control, Action::Suggest(index), &mut self.actions);
            }
            let list_height = (items.len() as f64 * 34.0 + 12.0).min(216.0);
            self.suggestions.layout(
                rect(
                    track,
                    height - 98.0 - list_height,
                    track_width.min(480.0),
                    list_height,
                ),
                colors.ink,
                Some(position),
            );
        }
        let palette_open = self.command_palette.is_open();
        for item in [
            self.palette_panel,
            self.palette_query,
            self.palette_list.scroll,
            self.palette_hint,
        ] {
            hide(item, !palette_open);
        }
        if palette_open {
            let panel_width = 560.0f64.min(width - 80.0);
            let x = (width - panel_width) / 2.0;
            let panel_height = (height - 144.0).min(460.0);
            set_frame(self.palette_panel, rect(x, 72.0, panel_width, panel_height));
            fill(self.palette_panel, colors.chrome);
            set_frame(
                self.palette_query,
                rect(x + 12.0, 84.0, panel_width - 24.0, 30.0),
            );
            set_frame(
                self.palette_hint,
                rect(
                    x + 12.0,
                    72.0 + panel_height - 44.0,
                    panel_width - 24.0,
                    36.0,
                ),
            );
            ink(self.palette_hint, colors.ink);
            let position = self.palette_list.position();
            self.draw_palette(colors.focus);
            self.palette_list.layout(
                rect(x, 122.0, panel_width, panel_height - 172.0),
                colors.ink,
                Some(position),
            );
        }
    }

    fn model_source(&self) -> ui::ModelSource {
        if let Some(session) = &self.state.chat.session {
            ui::ModelSource::Session(session.id.clone())
        } else {
            ui::ModelSource::Directory(self.draft.directory.clone())
        }
    }

    fn request_models(&mut self, force: bool) {
        if self.pane != Pane::Models || self.state.page != Page::Chat {
            return;
        }
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let source = self.model_source();
        if !force
            && self
                .requested_models
                .as_ref()
                .is_some_and(|(prior, previous)| *prior == revision && *previous == source)
        {
            return;
        }
        if self
            .requested_models
            .as_ref()
            .is_none_or(|(_, previous)| *previous != source)
        {
            self.model_editor = ModelEditor::default();
        }
        if self.write_intent(Intent::ReadModels {
            revision,
            source: source.clone(),
        }) {
            self.requested_models = Some((revision, source));
        }
    }

    fn choose_folder(&mut self) {
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let picker = msg!(class(c"NSOpenPanel"), c"openPanel"; Id);
        msg!(picker, c"setTitle:", ns("Choose workspace folder") => Id);
        msg!(picker, c"setPrompt:", ns("Choose folder") => Id);
        msg!(picker, c"setCanChooseFiles:", false as Bool => Bool);
        msg!(picker, c"setCanChooseDirectories:", true as Bool => Bool);
        msg!(picker, c"setCanCreateDirectories:", false as Bool => Bool);
        msg!(picker, c"setAllowsMultipleSelection:", false as Bool => Bool);
        let accepted = msg!(picker, c"runModal"; isize) == 1;
        msg!(self.window, c"makeFirstResponder:", self.choose_folder => Id; Bool);
        if !accepted {
            return;
        }
        self.refresh_snapshot();
        if self.state.connection.revision() != Some(revision) {
            self.local_notice = Some(
                "The connection changed while choosing a folder. Choose it again when connected."
                    .into(),
            );
            return;
        }
        let url = msg!(picker, c"URL"; Id);
        if msg!(url, c"isFileURL"; Bool) == (false as Bool) {
            return;
        }
        let directory = rust_string(msg!(url, c"path"; Id));
        if !directory.starts_with('/') || directory.len() > 4096 || directory.contains('\0') {
            self.local_notice =
                Some("Choose an absolute folder path of up to 4096 UTF-8 bytes.".into());
            return;
        }
        if self.write_intent(Intent::OpenDirectory {
            revision,
            directory: directory.clone(),
        }) {
            self.chosen_folder = Some((revision, directory));
        }
    }

    fn send(&mut self) {
        if self.opening_session.is_some() {
            return;
        }
        self.draft
            .edit(rust_string(msg!(self.composer, c"string"; Id)));
        if !self.draft.locked()
            && let Some(change) = self.draft.command()
        {
            if self.manage_session(change) {
                self.draft.await_command(&self.state);
            }
            return;
        }
        if let Some(effect) =
            commands::composer(self.draft.text(), self.draft.locked(), &self.state)
        {
            if effect.clears_composer() {
                self.draft.clear();
                msg!(self.composer, c"setString:", ns(self.draft.text()) => Id);
            }
            self.apply_effect(effect);
            self.render();
            return;
        }
        if self.state.chat.session.is_none()
            && !self.draft.locked()
            && let Some(mode) = self.draft.autonomy
        {
            let revision = self.state.connection.revision();
            let alert = msg!(class(c"NSAlert"), c"new"; Id);
            msg!(alert, c"setMessageText:", ns(&format!("Set permissions, guardrails and answers to {} before sending?",mode.label())) => Id);
            let accept = if mode == ui::Autonomy::Yolo {
                msg!(alert, c"setInformativeText:", ns("YOLO approves every request in each selected YOLO category, bypassing permission limits, hard policies and custom rules. Answers settle automatically. Actions can modify or delete data, send messages, spend money or affect real systems. You accept all resulting risks and assume full responsibility. Accept these risks and enable YOLO?") => Id);
                "Accept risk & enable YOLO"
            } else {
                "Confirm"
            };
            msg!(alert, c"addButtonWithTitle:", ns("Cancel") => Id; Id);
            msg!(alert, c"addButtonWithTitle:", ns(accept) => Id; Id);
            let accepted = msg!(alert,c"runModal";isize) == 1001;
            msg!(alert, c"release");
            self.refresh_snapshot();
            if !accepted
                || revision.is_none()
                || self.state.connection.revision() != revision
                || self.state.chat.session.is_some()
            {
                return;
            }
        }
        if let Some(intent) = self.draft.send(&self.state, || ui::DraftIds {
            session_id: uuid("ses_"),
            message_id: uuid("msg_"),
        }) && !self.write_intent(intent)
        {
            self.draft
                .not_sent("The draft was not queued. Use Retry send to try again.");
        }
    }

    fn answer(&mut self, key: &RequestKey, decision: Decision) {
        if self.sent_requests.contains(key) {
            return;
        }
        let Some(intent) = view::decide(&self.state, key, decision) else {
            self.local_notice =
                Some("Check the answer fields or refresh this request before submitting.".into());
            return;
        };
        if self.write_intent(intent) {
            self.sent_requests.push(key.clone());
            self.selected_request = None;
            self.local_notice =
                Some("Decision submitted. Refresh requests if the result is not confirmed.".into());
        }
    }

    fn panel(&self) -> Panel {
        let state = &self.state;
        let revision = state.connection.revision();
        let rows =
            |read: &Read<ui::AtRevision<Vec<ui::DisplayRow>>>, noun, empty| match view::visible(
                read, revision,
            ) {
                Some(values) => Panel::Rows {
                    revision: revision.unwrap_or_default(),
                    rows: values.clone(),
                    empty,
                },
                None => Panel::Text(view::unavailable(read, noun)),
            };
        if let Some(tab) = self.system_tab {
            return match view::visible(&state.system, revision) {
                Some(system) => {
                    let session = state.chat.session.as_ref().map(|row| row.id.as_str());
                    let body = management::body(system, tab, session, state.system_busy);
                    let mut rows: Vec<ui::DisplayRow> = body
                        .notices
                        .into_iter()
                        .chain(body.note.map(str::to_owned))
                        .map(|text| ui::DisplayRow {
                            title: tab.label().into(),
                            details: ui::DisplayValue::Text(text),
                            session_id: None,
                        })
                        .collect();
                    rows.extend(body.rows);
                    Panel::System {
                        revision: revision.unwrap_or_default(),
                        source: system.source.clone(),
                        rows,
                        controls: body.controls,
                        pairing: system.pairing.is_some(),
                        tab,
                    }
                }
                None => Panel::SystemUnavailable(
                    view::unavailable(&state.system, management::TITLE),
                    tab,
                ),
            };
        }
        if state.page == Page::Sessions {
            return match view::visible(&state.sessions, revision) {
                Some(page) => Panel::Sessions(
                    revision.unwrap_or_default(),
                    page.clone(),
                    self.session_filter,
                    self.pin_mode,
                ),
                None => Panel::Text(view::unavailable(&state.sessions, "Sessions")),
            };
        }
        if state.page == Page::Settings {
            return Panel::Shortcuts(
                self.shortcuts.action(),
                self.shortcuts.overrides().clone(),
                self.shortcuts.error().map(str::to_owned),
                self.shortcuts.recording(),
            );
        }
        if state.page != Page::Chat {
            return rows(
                &state.workspace,
                state.page.label(),
                "Nothing was reported for this view.",
            );
        }
        let prior = self
            .prior_panel
            .as_ref()
            .filter(|(page, pane, id, _)| {
                *page == Page::Chat
                    && *pane == self.pane
                    && id.as_ref() == state.chat.session.as_ref().map(|session| &session.id)
            })
            .map(|(_, _, _, panel)| panel);
        match self.pane {
            Pane::Transcript if self.opening_session.is_some() => {
                Panel::Text("Opening Session…".into())
            }
            Pane::Transcript if state.chat.session.is_none() => {
                Panel::Text(if revision.is_some() {
                    "Start a chat or choose a Session from the list.".into()
                } else {
                    "Connect to a backend in Settings to open a Session.".into()
                })
            }
            Pane::Transcript => match view::visible(&state.chat.transcript, revision) {
                Some(messages) => Panel::Transcript(
                    revision.unwrap_or_default(),
                    messages.clone(),
                    state.attachment.clone(),
                ),
                None if matches!(state.chat.transcript, Read::Loading)
                    && matches!(prior, Some(Panel::Transcript(old, _, _)) if Some(*old) == revision) =>
                {
                    prior
                        .cloned()
                        .unwrap_or_else(|| Panel::Text("Loading transcript…".into()))
                }
                None => Panel::Text(view::unavailable(&state.chat.transcript, "Transcript")),
            },
            Pane::Requests => {
                if let Some((key, item)) = self
                    .selected_request
                    .as_ref()
                    .and_then(|key| key.current(state).map(|item| (key, item)))
                {
                    return Panel::Request(key.clone(), item.clone());
                }
                match view::visible(&state.chat.requests, revision) {
                    Some(requests) => Panel::Requests {
                        revision: revision.unwrap_or_default(),
                        requests: requests.clone(),
                    },
                    None if matches!(state.chat.requests, Read::Loading)
                        && matches!(prior, Some(Panel::Request(key, _)) if Some(key.revision) == revision) =>
                    {
                        prior
                            .cloned()
                            .unwrap_or_else(|| Panel::Text("Loading requests…".into()))
                    }
                    None => Panel::Text(view::unavailable(&state.chat.requests, "Requests")),
                }
            }
            Pane::Files => rows(&state.chat.files, "Files", "No captured file changes."),
            Pane::Models => match view::visible(&state.models, revision) {
                Some(catalog) if catalog.source == self.model_source() => Panel::Models(
                    revision.unwrap_or_default(),
                    catalog.clone(),
                    self.model_editor.clone(),
                ),
                _ => Panel::Text(view::unavailable(&state.models, "Model catalog")),
            },
        }
    }

    fn draw_rail(&mut self) {
        let revision = self.state.connection.revision();
        let results = match view::rail_status(&self.state.sessions, revision) {
            Ok(results) => results,
            Err(status) => {
                self.rail.text(status, false);
                return;
            }
        };
        let searched = !field_value(self.search).trim().is_empty();
        let rail = view::rail(&results.items, searched, self.rail_filter);
        let filters = view::filter_buttons(&rail, self.rail_filter);
        let picker = popup(
            self.rail.document,
            self.handler,
            "Filter Sessions by status",
            &filters
                .iter()
                .map(|filter| filter.label.as_str())
                .collect::<Vec<_>>(),
        );
        select(
            picker,
            filters
                .iter()
                .position(|filter| filter.pressed)
                .unwrap_or_default(),
        );
        self.rail.control(picker, 28.0);
        self.rail
            .action(picker, Action::RailFilter, &mut self.actions);
        if let Some(empty) = rail.empty {
            self.rail.text(empty, false);
        }
        let revision = revision.unwrap_or_default();
        for section in &rail.sections {
            self.rail.text(section.key.label(), true);
            for entry in &section.entries {
                let row = entry.row;
                let selected = self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id == row.id);
                let control = button(
                    self.rail.document,
                    self.handler,
                    &view::safe_text(&row.title),
                );
                let mut description = view::safe_text(&entry.label);
                for (enabled, status) in [(selected, "selected"), (row.pinned, "pinned")] {
                    if enabled {
                        description.push_str(", ");
                        description.push_str(status);
                    }
                }
                name(control, &description);
                self.rail.control(control, 28.0);
                self.rail.action(
                    control,
                    Action::Dispatch(Intent::SelectSession {
                        revision,
                        session_id: row.id.clone(),
                    }),
                    &mut self.actions,
                );
                self.rail.text(&view::safe_text(&entry.place), false);
                let pin = button(
                    self.rail.document,
                    self.handler,
                    if row.pinned { "Unpin" } else { "Pin" },
                );
                name(pin, &view::safe_text(&view::pin_label(row)));
                self.rail.control(pin, 24.0);
                self.rail.action(
                    pin,
                    Action::OverviewPin(revision, row.id.clone(), !row.pinned),
                    &mut self.actions,
                );
            }
        }
        if let Some(archived) = &rail.archived {
            self.rail.text(archived, false);
        }
        if let (Some(cursor), Some((loaded, more))) = (
            &results.next,
            view::rail_footer(rail.counts[0].1, results.next.is_some(), false),
        ) {
            self.rail.text(&loaded, false);
            let control = button(self.rail.document, self.handler, more);
            self.rail.control(control, 32.0);
            self.rail.action(
                control,
                Action::Dispatch(Intent::MoreSessions {
                    revision,
                    cursor: cursor.clone(),
                }),
                &mut self.actions,
            );
        }
        if let Some(note) = &self.state.pin_note {
            self.rail.text(&note.text, false);
        }
    }

    fn panel_button(&mut self, title: &str, action: Action) -> Id {
        let control = button(self.panel.document, self.handler, title);
        self.panel.control(control, 32.0);
        self.panel.action(control, action, &mut self.actions);
        control
    }

    fn draw_shortcuts(&mut self) {
        self.panel.text("Attention", true);
        if let Some(notice) = self.notification_authorization.notice() {
            self.panel.text(notice, false);
        }
        for (label, value, action, enabled) in [
            (
                "Enable attention",
                self.attention_settings.enabled,
                Action::AttentionEnabled,
                true,
            ),
            (
                "Native attention notifications",
                self.attention_settings.notifications,
                Action::AttentionNotifications,
                self.attention_settings.enabled,
            ),
            (
                "Attention sound",
                self.attention_settings.sound,
                Action::AttentionSound,
                self.attention_settings.enabled,
            ),
        ] {
            let control = self.panel_button(
                &format!("{label}: {}", if value { "On" } else { "Off" }),
                action,
            );
            enable(control, enabled);
        }
        self.panel.text(
            &format!(
                "Sound volume: {}%",
                (self.attention_settings.volume * 100.0).round() as u8
            ),
            false,
        );
        let slider = msg!(class(c"NSSlider"), c"sliderWithValue:minValue:maxValue:target:action:", self.attention_settings.volume * 100.0 => f64, 0.0 => f64, 100.0 => f64, self.handler => Id, sel(c"performAction:") => Sel; Id);
        msg!(slider, c"setNumberOfTickMarks:", 21isize => isize);
        msg!(slider, c"setAllowsTickMarkValuesOnly:", (true as Bool) => Bool);
        name(slider, "Sound volume (%)");
        enable(
            slider,
            self.attention_settings.enabled && self.attention_settings.sound,
        );
        self.panel.control(slider, 32.0);
        self.panel
            .action(slider, Action::AttentionVolume, &mut self.actions);
        self.panel.text("Keyboard shortcuts", true);
        let options = ShortcutEditor::options();
        let labels: Vec<&str> = options.iter().map(|(_, label)| label.as_str()).collect();
        let picker = popup(self.panel.document, self.handler, "Command", &labels);
        if let Some(index) = options
            .iter()
            .position(|(id, _)| *id == self.shortcuts.action())
        {
            select(picker, index);
        }
        self.panel.control(picker, 32.0);
        self.panel
            .action(picker, Action::ShortcutCommand, &mut self.actions);
        let current = self.shortcuts.current(true);
        self.panel.text(
            &format!(
                "Shortcut: {}",
                if current.is_empty() {
                    shortcuts::PLACEHOLDER
                } else {
                    current.as_str()
                }
            ),
            false,
        );
        let record = if self.shortcuts.recording() {
            "Stop recording"
        } else {
            "Record shortcut"
        };
        for (label, action, enabled) in [
            (record, Action::RecordShortcut, true),
            (
                "Unbind",
                Action::UnbindShortcut,
                self.shortcuts.can_unbind(),
            ),
            (
                "Use default",
                Action::DefaultShortcut,
                self.shortcuts.can_use_default(),
            ),
            (
                "Reset all shortcuts",
                Action::ResetShortcuts,
                self.shortcuts.can_reset_all(),
            ),
        ] {
            let control = self.panel_button(label, action);
            enable(control, enabled);
        }
        self.panel.text(&ShortcutEditor::hint(true), false);
        if let Some(error) = self.shortcuts.error().map(str::to_owned) {
            self.panel.text(&error, false);
        }
        self.panel.text("Assigned shortcuts", true);
        for row in self.shortcuts.rows(true) {
            let chords = if row.chords.is_empty() {
                "Unassigned".to_owned()
            } else {
                row.chords.join(", ")
            };
            let control = self.panel_button(
                &format!("{} · {chords}", row.label),
                Action::ChooseShortcut(row.id),
            );
            if row.selected {
                msg!(control, c"setAccessibilityValue:", ns("Selected") => Id);
            }
        }
    }

    fn draw_panel(&mut self, panel: &Panel) {
        match panel {
            Panel::Text(text) => self.panel.text(text, false),
            Panel::Shortcuts(..) => self.draw_shortcuts(),
            Panel::Transcript(revision, messages, attachment) => {
                let mut filtered;
                let messages = if let Some(query) = &self.prior_find {
                    filtered = messages.clone();
                    view::filter_transcript(&mut filtered, query);
                    set_value(
                        self.find_count,
                        &format!("{} matching turns", filtered.len()),
                    );
                    &filtered
                } else {
                    messages
                };
                if messages.is_empty() {
                    self.panel.text(
                        if self.find_open {
                            "No matching turns."
                        } else {
                            "No messages in this Session."
                        },
                        false,
                    );
                }
                self.draw_messages(*revision, messages, attachment.as_ref());
            }
            Panel::Sessions(revision, page, filter, pin_mode) => {
                let items: Vec<_> = page.items.iter().filter(|row| row.ordinary).collect();
                let labels = ["All", "Waiting", "Running", "Unknown"];
                let options = labels.map(|label| {
                    let count = items
                        .iter()
                        .filter(|row| label == "All" || view::session_status(row) == label)
                        .count();
                    format!("{label} ({count})")
                });
                let picker = popup(
                    self.panel.document,
                    self.handler,
                    "Session status",
                    &options.iter().map(String::as_str).collect::<Vec<_>>(),
                );
                select(picker, *filter);
                self.panel.control(picker, 32.0);
                self.panel
                    .action(picker, Action::SessionFilter, &mut self.actions);
                self.panel.text(
                    &format!(
                        "{} loaded · {} pinned",
                        items.len(),
                        items.iter().filter(|row| row.pinned).count()
                    ),
                    false,
                );
                self.panel_button(
                    if *pin_mode {
                        "Done pinning"
                    } else {
                        "Manage pins"
                    },
                    Action::TogglePinMode,
                );
                self.panel_button("New chat", Action::Dispatch(Intent::NewChat));
                self.panel_button(
                    "Open Workspaces",
                    Action::Dispatch(Intent::Show(Page::Workspaces)),
                );
                let visible: Vec<_> = items
                    .into_iter()
                    .filter(|row| *filter == 0 || view::session_status(row) == labels[*filter])
                    .collect();
                if visible.is_empty() {
                    self.panel.text("No Sessions found.", false);
                }
                for row in visible {
                    let title = view::safe_text(&row.title);
                    let action = if *pin_mode {
                        Action::OverviewPin(*revision, row.id.clone(), !row.pinned)
                    } else {
                        Action::Dispatch(Intent::SelectSession {
                            revision: *revision,
                            session_id: row.id.clone(),
                        })
                    };
                    let control = self.panel_button(&title, action);
                    if *pin_mode {
                        name(
                            control,
                            &format!("{} {title}", if row.pinned { "Unpin" } else { "Pin" }),
                        );
                    }
                    let location = row
                        .directory
                        .as_deref()
                        .map(view::safe_text)
                        .unwrap_or_default();
                    self.panel.text(
                        &format!(
                            "{}{} · {location}",
                            view::session_status(row),
                            if row.pinned { " · Pinned" } else { "" }
                        ),
                        false,
                    );
                }
                if let Some(cursor) = &page.next {
                    self.panel_button(
                        "Load more Sessions",
                        Action::Dispatch(Intent::MoreSessions {
                            revision: *revision,
                            cursor: cursor.clone(),
                        }),
                    );
                }
            }
            Panel::Rows {
                revision,
                rows,
                empty,
            } => {
                if rows.is_empty() {
                    self.panel.text(empty, false);
                }
                for row in rows {
                    self.panel.text(&view::safe_text(&row.title), true);
                    self.panel.text(&view::display(&row.details), false);
                    if let Some(id) = &row.session_id {
                        let control = self.panel_button(
                            "Open Session",
                            Action::Dispatch(Intent::SelectSession {
                                revision: *revision,
                                session_id: id.clone(),
                            }),
                        );
                        name(
                            control,
                            &format!("Open Session: {}", view::safe_text(&row.title)),
                        );
                    }
                }
            }
            Panel::System {
                revision,
                source,
                rows,
                controls,
                pairing,
                tab,
            } => {
                for row in rows {
                    self.panel.text(&view::safe_text(&row.title), true);
                    self.panel.text(&view::display(&row.details), false);
                }
                for control in controls {
                    let button = self.panel_button(
                        &control.label,
                        Action::System(*revision, source.clone(), control.change.clone()),
                    );
                    enable(button, control.enabled);
                }
                if *pairing {
                    self.panel_button(
                        "Reveal pairing secret",
                        Action::RevealPairing(*revision, source.clone()),
                    );
                    self.panel_button(
                        "Copy pairing secret",
                        Action::CopyPairing(*revision, source.clone()),
                    );
                }
                self.panel_button("Refresh status", Action::RefreshSystem(*tab));
            }
            Panel::SystemUnavailable(message, tab) => {
                self.panel.text(message, false);
                self.panel_button("Refresh status", Action::RefreshSystem(*tab));
            }
            Panel::Requests { revision, requests } => {
                if requests.is_empty() {
                    self.panel
                        .text("No pending requests for this Session.", false);
                }
                for request in requests {
                    let key = RequestKey::new(*revision, request);
                    self.panel.text(&request_label(request), true);
                    if self.sent_requests.contains(&key) {
                        self.panel.text("Decision submitted. Refresh the request list before taking another action.", false);
                    } else {
                        let control = self.panel_button("Open request", Action::ChooseRequest(key));
                        name(control, &format!("Open {}", request_label(request)));
                    }
                }
            }
            Panel::Request(key, request) => {
                self.panel.text(&request_label(request), true);
                self.panel.text(&view::display(&request.details), false);
                let back = self.panel_button("Back to pending requests", Action::LeaveRequest);
                msg!(back, c"setKeyEquivalent:", ns("\u{1b}") => Id);
                msg!(back, c"setKeyEquivalentModifierMask:", 0usize => usize);
                self.draw_request(key, &request.kind);
            }
            Panel::Models(revision, catalog, editor) => {
                self.draw_models(*revision, catalog, editor)
            }
        }
    }

    fn draw_models(&mut self, revision: u64, catalog: &ui::ModelCatalog, editor: &ModelEditor) {
        let identity = |model: &ui::ModelIdentity| {
            format!(
                "{} / {}",
                view::safe_text(&model.provider_id),
                view::safe_text(&model.id)
            )
        };
        if let Some(current) = &catalog.current {
            self.panel
                .text(&format!("Current model: {}", identity(current)), false);
        }
        if let Some(default) = &catalog.default {
            self.panel
                .text(&format!("Backend default: {}", identity(default)), false);
        }
        if matches!(catalog.source, ui::ModelSource::Directory(_))
            && let Some((_, _, choice)) = &self.draft.model
        {
            self.panel.text(
                &format!(
                    "New chat model: {}{}{}",
                    identity(&choice.identity),
                    choice
                        .profile
                        .as_deref()
                        .map_or(String::new(), |value| format!(
                            " · {}",
                            view::safe_text(value)
                        )),
                    choice
                        .variant
                        .as_deref()
                        .map_or(String::new(), |value| format!(
                            " · {}",
                            view::safe_text(value)
                        ))
                ),
                false,
            );
            let reset = self.panel_button("Use server default", Action::DefaultModel);
            enable(reset, !self.draft.locked());
        }
        let search = input(
            self.panel.document,
            "Search models, then press Enter",
            "Search models",
        );
        set_value(search, &editor.search);
        key_target(search, self.handler);
        self.panel.control(search, 32.0);
        self.panel
            .action(search, Action::FindModel, &mut self.actions);
        let query = editor.search.trim().to_lowercase();
        let matches = catalog
            .items
            .iter()
            .filter(|item| {
                [&item.name, &item.identity.provider_id, &item.identity.id]
                    .iter()
                    .any(|label| label.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        if matches.is_empty() {
            self.panel.text("No matching models.", false);
            return;
        }
        let names = matches
            .iter()
            .map(|item| {
                format!(
                    "{} · {}",
                    view::safe_text(&item.name),
                    identity(&item.identity)
                )
            })
            .collect::<Vec<_>>();
        let picker = self.model_popup("Model", "Choose a model…", &names);
        self.panel.action(
            picker,
            Action::PickModel(matches.iter().map(|item| item.identity.clone()).collect()),
            &mut self.actions,
        );
        let picked = editor
            .identity
            .as_ref()
            .and_then(|id| matches.iter().position(|item| &item.identity == id));
        select(picker, picked.map_or(0, |index| index + 1));
        let Some(item) = picked.and_then(|index| matches.get(index)) else {
            return;
        };
        let profiles = item
            .profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect::<Vec<_>>();
        if !profiles.is_empty() {
            let labels = profiles
                .iter()
                .map(|label| view::safe_text(label))
                .collect::<Vec<_>>();
            let picker = self.model_popup(
                "Profile",
                if item.enabled {
                    "No profile"
                } else {
                    "Choose a profile…"
                },
                &labels,
            );
            select(
                picker,
                editor
                    .profile
                    .as_ref()
                    .and_then(|profile| profiles.iter().position(|value| value == profile))
                    .map_or(0, |i| i + 1),
            );
            self.panel
                .action(picker, Action::PickProfile(profiles), &mut self.actions);
        }
        let variants = view::variants(item, editor.profile.as_deref());
        if let Some(values) = &variants
            && !values.is_empty()
        {
            let labels = values
                .iter()
                .map(|label| view::safe_text(label))
                .collect::<Vec<_>>();
            let picker = self.model_popup("Variant", "Default variant", &labels);
            select(
                picker,
                editor
                    .variant
                    .as_ref()
                    .and_then(|variant| values.iter().position(|value| value == variant))
                    .map_or(0, |i| i + 1),
            );
            self.panel.action(
                picker,
                Action::PickVariant(values.clone()),
                &mut self.actions,
            );
        }
        let choice = ui::ModelChoice {
            identity: item.identity.clone(),
            profile: editor.profile.clone(),
            variant: editor.variant.clone(),
        };
        let ui::ModelSource::Session(session) = &catalog.source else {
            let button = self.panel_button(
                "Use for new chat",
                Action::StageModel(revision, catalog.source.clone(), choice),
            );
            enable(button, !self.draft.locked() && variants.is_some());
            return;
        };
        if catalog.running {
            self.panel
                .text("Stop the chat before switching models.", false);
        }
        let enabled = view::switch_model(&self.state, revision, session, choice.clone()).is_some();
        let apply = self.panel_button(
            "Switch model",
            Action::SwitchModel(revision, session.clone(), choice),
        );
        enable(apply, enabled);
    }

    fn model_popup(&mut self, name: &str, blank: &str, labels: &[String]) -> Id {
        let control = popup(self.panel.document, self.handler, name, &[blank]);
        let menu = msg!(control, c"menu"; Id);
        for label in labels {
            let item = msg!(class(c"NSMenuItem"), c"alloc"; Id);
            let item = msg!(item, c"initWithTitle:action:keyEquivalent:", ns(label) => Id, null() => Sel, ns("") => Id; Id);
            msg!(menu, c"addItem:", item => Id);
            msg!(item, c"release");
        }
        self.panel.control(control, 32.0)
    }

    fn draw_messages(
        &mut self,
        revision: u64,
        messages: &[ui::Message],
        attachment: Option<&ui::AttachmentExport>,
    ) {
        for (index, message) in messages.iter().enumerate() {
            let body = view::transcript_body(message, self.presentation.thinking);
            if let Some((author, text)) = self.transcript_rows.get(index) {
                if let Some(author) = author {
                    set_value(*author, &view::safe_text(&message.author));
                }
                set_value(*text, &body);
                continue;
            }
            let author = (!message.from_user).then(|| {
                let control = label(
                    self.panel.document,
                    &view::safe_text(&message.author),
                    true,
                    true,
                );
                self.panel.control(control, 0.0)
            });
            let text = label(self.panel.document, &body, true, false);
            if message.from_user {
                msg!(text, c"setAlignment:", 1isize => isize);
            }
            self.panel.control(text, 0.0);
            self.transcript_rows.push((author, text));
            if message.from_user
                && let Some(session) = self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .map(|session| session.id.clone())
            {
                for part in &message.parts {
                    if let ui::MessagePart::Attachment { name, digest, .. } = part {
                        let pending = attachment.is_some_and(|item| item.pending);
                        let button = self.panel_button(
                            &format!("Save attachment: {}", view::safe_text(name)),
                            Action::ExportAttachment(
                                revision,
                                session.clone(),
                                message.id.clone(),
                                digest.clone(),
                            ),
                        );
                        msg!(button, c"setEnabled:", (!pending as Bool) => Bool);
                        if let Some(item) = attachment
                            .filter(|item| item.message_id == message.id && item.digest == *digest)
                        {
                            self.panel.text(&item.notice, false);
                            if item.pending {
                                self.panel_button(
                                    "Cancel attachment save",
                                    Action::Dispatch(Intent::CancelAttachment),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn draw_request(&mut self, key: &RequestKey, kind: &RequestKind) {
        use RequestKind as K;
        use ReviewKind as R;
        let review = matches!(kind, K::Review(_));
        if matches!(kind, K::Guardrail { .. }) {
            self.panel.text("Review recovery", true);
            self.panel_button(
                "Cancel guardrail request",
                Action::Recover(key.clone(), ui::GuardrailRecovery::Cancel),
            );
            self.panel_button(
                "Retry presenting guardrail request",
                Action::Recover(key.clone(), ui::GuardrailRecovery::Retry),
            );
        }
        match kind {
            K::Permission { allow_always }
            | K::Guardrail { allow_always }
            | K::Review(R::Permission { allow_always } | R::Guardrail { allow_always }) => {
                for (label, reply) in [
                    ("Approve once", Allow::Once),
                    ("Always approve", Allow::Always),
                    ("Reject request", Allow::Reject),
                ] {
                    if reply == Allow::Always && !allow_always {
                        continue;
                    }
                    let decision = match kind {
                        K::Permission { .. } => Decision::Permission {
                            reply,
                            message: None,
                        },
                        K::Guardrail { .. } => Decision::Guardrail(reply),
                        K::Review(R::Permission { .. }) => {
                            Decision::Review(ReviewDecision::Permission(reply))
                        }
                        _ => Decision::Review(ReviewDecision::Guardrail(reply)),
                    };
                    self.panel_button(label, Action::Answer(key.clone(), decision));
                }
            }
            K::Form(fields) | K::Review(R::Form(fields)) => {
                for field in fields {
                    self.draw_form_field(field);
                }
                self.panel_button("Submit form", Action::Form(key.clone(), review));
                let cancel = if review {
                    Decision::Review(ReviewDecision::DismissQuestion)
                } else {
                    Decision::CancelForm
                };
                self.panel_button(
                    if review {
                        "Dismiss review"
                    } else {
                        "Cancel form"
                    },
                    Action::Answer(key.clone(), cancel),
                );
            }
            K::Question(questions) | K::Review(R::Question(questions)) => {
                for (index, question) in questions.iter().enumerate() {
                    let label = view::safe_text(&question.title);
                    self.panel.text(&label, true);
                    let control = self.choice_controls(
                        &label,
                        &question.choices,
                        question.multiple,
                        question.custom,
                    );
                    self.form.push(FormInput {
                        key: index.to_string(),
                        control,
                    });
                }
                self.panel_button("Submit answers", Action::Questions(key.clone(), review));
                let reject = if review {
                    Decision::Review(ReviewDecision::DismissQuestion)
                } else {
                    Decision::RejectQuestion
                };
                self.panel_button(
                    if review {
                        "Dismiss review"
                    } else {
                        "Reject question"
                    },
                    Action::Answer(key.clone(), reject),
                );
            }
            K::Review(R::SubagentQuestion) => {
                let control = input(
                    self.panel.document,
                    "Write an answer",
                    "Answer to the child Session",
                );
                self.panel.control(control, 32.0);
                self.form.push(FormInput {
                    key: "answer".into(),
                    control: FieldControl::Text(control),
                });
                self.panel_button("Send answer", Action::Subagent(key.clone()));
                self.panel_button(
                    "Dismiss review",
                    Action::Answer(
                        key.clone(),
                        Decision::Review(ReviewDecision::DismissSubagentQuestion),
                    ),
                );
            }
            K::Review(R::Recovery) => {
                self.panel_button(
                    "Continue Session recovery",
                    Action::Answer(
                        key.clone(),
                        Decision::Review(ReviewDecision::ContinueRecovery),
                    ),
                );
                self.panel_button(
                    "Stop Session recovery",
                    Action::Answer(key.clone(), Decision::Review(ReviewDecision::StopRecovery)),
                );
            }
        }
    }

    fn draw_form_field(&mut self, field: &FormField) {
        let label = view::safe_text(&field.title);
        self.panel.text(&label, true);
        if let Some(description) = &field.description {
            self.panel.text(&view::safe_text(description), false);
        }
        if !field.when.is_empty() {
            self.panel.text(
                "This field applies only when the preceding answers match its conditions.",
                false,
            );
        }
        let control = match &field.kind {
            FieldKind::Text | FieldKind::Number { .. } => {
                let object = input(self.panel.document, &label, &label);
                self.panel.control(object, 32.0);
                if matches!(field.kind, FieldKind::Text) {
                    FieldControl::Text(object)
                } else {
                    FieldControl::Number(object)
                }
            }
            FieldKind::Boolean => {
                let object = popup(
                    self.panel.document,
                    self.handler,
                    &label,
                    &["Choose…", "Yes", "No"],
                );
                self.panel.control(object, 32.0);
                FieldControl::Bool(object)
            }
            FieldKind::Choice {
                options,
                multiple,
                custom,
            } => self.choice_controls(&label, options, *multiple, *custom),
            FieldKind::External => {
                let object = self.checkbox("I completed the external step");
                name(object, &format!("Acknowledge completion: {label}"));
                FieldControl::External(object)
            }
        };
        self.form.push(FormInput {
            key: field.key.clone(),
            control,
        });
    }

    fn checkbox(&mut self, label: &str) -> Id {
        let object = msg!(class(c"NSButton"), c"checkboxWithTitle:target:action:", ns(label) => Id, NIL => Id, null() => Sel; Id);
        add(self.panel.document, object);
        self.panel.control(object, 28.0)
    }

    fn choice_controls(
        &mut self,
        label: &str,
        choices: &[Choice],
        multiple: bool,
        custom: bool,
    ) -> FieldControl {
        let mut toggles = Vec::new();
        let menu = if multiple {
            for choice in choices {
                let title = view::safe_text(&choice.label);
                let control = self.checkbox(&title);
                name(control, &format!("{label}: {title}"));
                toggles.push(control);
            }
            None
        } else {
            let object = popup(self.panel.document, self.handler, label, &["Choose…"]);
            let menu = msg!(object, c"menu"; Id);
            for choice in choices {
                let item = msg!(class(c"NSMenuItem"), c"alloc"; Id);
                let item = msg!(item, c"initWithTitle:action:keyEquivalent:", ns(&view::safe_text(&choice.label)) => Id, null() => Sel, ns("") => Id; Id);
                msg!(menu, c"addItem:", item => Id);
                msg!(item, c"release");
            }
            self.panel.control(object, 32.0);
            Some(object)
        };
        let custom = custom.then(|| {
            let object = input(
                self.panel.document,
                "Other answer",
                &format!("Other answer for {label}"),
            );
            self.panel.control(object, 32.0)
        });
        FieldControl::Options {
            menu,
            toggles,
            options: choices.to_vec(),
            custom,
        }
    }

    fn sync_settings(&mut self) {
        if self.settings.changed && self.settings.mode == self.state.settings.mode {
            let stored = self
                .state
                .settings
                .shared_endpoint
                .as_deref()
                .unwrap_or_default();
            if self.settings.endpoint.trim().trim_end_matches('/') == stored.trim_end_matches('/') {
                self.settings.changed = false;
            }
        }
        self.settings.sync(&self.state.settings);
    }

    fn sync_directory(&mut self) {
        let available = view::visible(
            &self.state.chat.directories,
            self.state.connection.revision(),
        );
        let dirs = available.map_or_else(Vec::new, |items| {
            items.iter().map(|item| item.path.clone()).collect()
        });
        let unavailable = self
            .draft
            .directory
            .as_ref()
            .is_some_and(|path| !dirs.contains(path));
        if dirs != self.directory_paths || unavailable != self.unavailable_directory {
            msg!(self.directory, c"removeAllItems");
            msg!(self.directory, c"addItemWithTitle:", ns("Server default workspace") => Id);
            for (i, directory) in available.into_iter().flatten().enumerate() {
                let title = format!(
                    "{}. {} · {}",
                    i + 1,
                    view::safe_text(&directory.name),
                    view::safe_text(&directory.path)
                );
                msg!(self.directory, c"addItemWithTitle:", ns(&title) => Id);
            }
            if unavailable {
                msg!(self.directory, c"addItemWithTitle:", ns("Previous workspace (unavailable)") => Id);
            }
            self.directory_paths = dirs;
            self.unavailable_directory = unavailable;
        }
        let index = if unavailable {
            self.directory_paths.len() + 1
        } else {
            self.draft
                .directory
                .as_ref()
                .and_then(|path| {
                    self.directory_paths
                        .iter()
                        .position(|directory| directory == path)
                })
                .map_or(0, |i| i + 1)
        };
        select(self.directory, index);
    }

    fn render(&mut self) {
        self.sync_settings();
        self.sync_directory();
        if self
            .draft
            .model
            .as_ref()
            .is_some_and(|(_, source, _)| *source != self.draft.directory)
        {
            self.draft.model = None;
            self.prior_panel = None;
        }
        self.request_models(false);
        let state = &self.state;
        let page = state.page;
        if self.find_open
            && (page != Page::Chat
                || self.pane != Pane::Transcript
                || state.chat.session.is_none()
                || self.opening_session.is_some()
                || self.prior_panel.as_ref().is_some_and(|(_, _, id, _)| {
                    id.as_ref() != state.chat.session.as_ref().map(|row| &row.id)
                }))
        {
            self.find_open = false;
            set_value(self.find, "");
        }
        let settings = page == Page::Settings;
        let chat = page == Page::Chat;
        let shared = self.settings.mode == Mode::Shared;
        let revision = state.connection.revision();
        let session = state.chat.session.as_ref().filter(|_| revision.is_some());
        let phase = &state.connection.phase;
        let connected = revision.is_some();
        let status = view::connection_status(&state.connection);
        let banner = view::connection_banner(&state.connection, state.preferences_error.as_deref());
        let top = if banner.is_some() { 64.0 } else { 0.0 };
        let error = matches!(phase, ui::ConnectionPhase::Failed(_));
        let pending = matches!(
            phase,
            ui::ConnectionPhase::Connecting
                | ui::ConnectionPhase::Reconnecting
                | ui::ConnectionPhase::Disconnecting
        );
        let notice = self
            .local_notice
            .as_deref()
            .or(self.draft.notice(state))
            .map(str::to_owned)
            .or_else(|| state.session_action.note.as_deref().map(view::safe_text))
            .or_else(|| state.notice.as_deref().map(view::safe_text))
            .unwrap_or_default();
        let (announcement, announcement_error) = view::connection_announcement(
            &state.connection,
            state.preferences_error.as_deref(),
            &notice,
        );
        let reference = session.map(|session| session.id.clone());
        let marked = self.prior_page != Some(page);
        let rail = (
            revision,
            state.sessions.clone(),
            reference.clone(),
            self.rail_filter,
            state.pin_note.clone(),
        );
        let panel = self.panel();
        let find_query = self.find_open.then(|| field_value(self.find));
        let find_changed = self.prior_find != find_query;
        self.prior_find = find_query;
        if !matches!(panel, Panel::Transcript(..)) {
            set_value(self.find_count, "");
        }
        let panel_stamp = (page, self.pane, reference.clone(), panel);
        let palette = Palette::current(self.root);
        let size = geometry(self.root, c"bounds").size;
        let width = size.width.max(1000.0);
        let height = size.height.max(600.0);
        let collapsed = self.layout.list_collapsed;
        let rail_width = if collapsed {
            0.0
        } else {
            f64::from(self.layout.width(width))
        };
        let left = 80.0 + rail_width;
        let content = left + 40.0;
        let track_width = (width - content - 48.0).min(1024.0);
        let track = content + ((width - content) - track_width) / 2.0;
        let rail_rect = rect(80.0, 90.0, rail_width, height - 130.0);
        for item in [
            self.rail.scroll,
            self.search,
            self.new_chat,
            self.rail_resize,
        ] {
            hide(item, collapsed);
        }
        msg!(self.rail_resize, c"setDoubleValue:", rail_width => f64);
        set_frame(
            self.rail_resize,
            rect(92.0, height - 34.0, (rail_width - 24.0).max(1.0), 24.0),
        );
        set_frame(self.rail_toggle, rect(left + 4.0, 4.0, 32.0, 32.0));
        name(self.rail_toggle, view::rail_toggle_label(collapsed));
        msg!(self.rail_toggle, c"setAccessibilityExpanded:", (!collapsed as Bool) => Bool);
        for item in [
            self.banner_plane,
            self.banner_text,
            self.banner_retry,
            self.banner_settings,
        ] {
            hide(item, banner.is_none());
        }
        if let Some(banner) = &banner {
            let mut message = banner.message.clone();
            if let Some(own) = banner.own_backend {
                message.push(' ');
                message.push_str(own);
            }
            set_value(self.banner_text, &message);
            set_frame(self.banner_plane, rect(track, 80.0, track_width, 56.0));
            set_frame(
                self.banner_text,
                rect(track + 12.0, 84.0, track_width - 270.0, 48.0),
            );
            set_frame(
                self.banner_retry,
                rect(track + track_width - 246.0, 92.0, 96.0, 32.0),
            );
            set_frame(
                self.banner_settings,
                rect(track + track_width - 142.0, 92.0, 130.0, 32.0),
            );
        }
        let find_height = if self.find_open { 40.0 } else { 0.0 };
        for item in [self.find, self.find_count, self.clear_find, self.close_find] {
            hide(item, !self.find_open);
        }
        if self.find_open {
            let right = track + track_width;
            set_frame(
                self.find,
                rect(track, 80.0 + top, track_width - 300.0, 30.0),
            );
            set_frame(
                self.find_count,
                rect(right - 294.0, 84.0 + top, 128.0, 22.0),
            );
            set_frame(self.clear_find, rect(right - 160.0, 80.0 + top, 62.0, 30.0));
            set_frame(self.close_find, rect(right - 92.0, 80.0 + top, 92.0, 30.0));
        }
        let panel_top = if settings { 176.0 } else { find_height };
        let panel_rect = rect(
            track,
            80.0 + top + panel_top,
            track_width,
            height - top - panel_top - if chat { 207.0 } else { 96.0 },
        );

        let responder = msg!(self.window, c"firstResponder"; Id);
        let focus_action = self.actions.get(&responder).cloned();
        let console = rust_string(msg!(self.composer, c"string"; Id));
        if console != self.draft.text() {
            msg!(self.composer, c"setString:", ns(self.draft.text()) => Id);
        }
        msg!(self.composer, c"setEditable:", (!self.draft.locked()) as Bool => Bool);
        match self.draft.action(state) {
            ComposerAction::Send => {
                title(self.compose, "Send");
                enable(
                    self.compose,
                    connected
                        && self.opening_session.is_none()
                        && !self.draft.text().trim().is_empty()
                        && (session.is_some() || !self.unavailable_directory),
                );
            }
            ComposerAction::Stop => {
                title(self.compose, "Stop");
                enable(self.compose, true);
            }
            ComposerAction::Retry => {
                title(self.compose, "Retry send");
                enable(self.compose, true);
            }
            ComposerAction::Sending => {
                title(self.compose, "Sending…");
                enable(self.compose, false);
            }
            ComposerAction::Held => {
                title(self.compose, "Draft kept");
                enable(self.compose, false);
            }
        }
        let changed = (self.settings.mode != state.settings.mode) || self.settings.changed;
        title(
            self.connect,
            if error && !changed {
                "Retry connection"
            } else if (connected || pending) && changed {
                "Switch backend"
            } else {
                "Connect"
            },
        );
        enable(
            self.connect,
            !matches!(phase, ui::ConnectionPhase::Disconnecting)
                && (!(connected || pending) || changed),
        );
        enable(
            self.disconnect,
            !matches!(
                phase,
                ui::ConnectionPhase::Idle | ui::ConnectionPhase::Disconnecting
            ),
        );
        enable(self.refresh, connected);
        enable(self.new_chat, connected);
        enable(self.search, connected);
        enable(self.pane_picker, connected);
        enable(self.choose_folder, connected && !self.draft.locked());
        enable(
            self.directory,
            connected
                && !self.draft.locked()
                && (!self.directory_paths.is_empty() || self.unavailable_directory),
        );
        select(self.mode, usize::from(!shared));
        if !self.settings.changed {
            set_value(self.endpoint, &self.settings.endpoint);
        }
        select(
            self.pane_picker,
            match self.pane {
                Pane::Transcript => 0,
                Pane::Requests => 1,
                Pane::Files => 2,
                Pane::Models => 3,
            },
        );
        if let Some(session) = session {
            title(self.pin, if session.pinned { "Unpin" } else { "Pin" });
            self.actions.insert(
                self.pin,
                Action::Dispatch(Intent::Pin {
                    revision: revision.unwrap_or_default(),
                    session_id: session.id.clone(),
                    pinned: !session.pinned,
                }),
            );
        } else {
            self.actions.remove(&self.pin);
        }

        for item in [self.mode, self.connect, self.disconnect, self.settings_hint] {
            hide(item, !settings);
        }
        hide(
            self.endpoint,
            !view::shared_endpoint_visible(page, self.settings.mode),
        );
        for item in [self.pane_picker, self.composer_scroll, self.compose] {
            hide(item, !chat);
        }
        hide(
            self.directory,
            !chat || session.is_some() || self.opening_session.is_some(),
        );
        hide(
            self.choose_folder,
            !(chat && session.is_none() && self.opening_session.is_none()
                || page == Page::Workspaces),
        );
        hide(self.pin, !chat || session.is_none());
        hide(self.refresh, settings);
        let heading = if chat {
            session.map_or_else(|| "New chat".into(), |row| view::safe_text(&row.title))
        } else {
            page.label().to_owned()
        };
        set_value(self.title, &heading);
        set_value(self.status, &status);
        set_value(self.notice, &notice);
        ink(self.title, palette.ink);
        ink(self.status, if error { palette.error } else { palette.ink });
        ink(self.notice, palette.ink);
        ink(self.settings_hint, palette.ink);
        ink(self.banner_text, palette.error);
        fill(self.banner_plane, palette.chrome);
        fill(self.main_plane, palette.canvas);
        fill(self.rail_plane, palette.chrome);
        fill(self.nav_marker, palette.focus);
        set_frame(self.main_plane, rect(left, 0.0, width - left, height));
        set_frame(self.rail_plane, rect(0.0, 0.0, left, height));
        for (index, nav) in self.nav.iter().enumerate() {
            let y = if PAGES[index] == Page::Settings {
                height - 64.0
            } else {
                8.0 + (index as f64) * 58.0
            };
            set_frame(*nav, rect(4.0, y, 72.0, 56.0));
            let current = PAGES[index] == page;
            msg!(*nav, c"setAccessibilityValue:", ns(if current { "Current view" } else { "" }) => Id);
            if current {
                set_frame(self.nav_marker, rect(1.0, y + 8.0, 3.0, 40.0));
            }
        }
        set_frame(self.new_chat, rect(92.0, 10.0, rail_width - 24.0, 32.0));
        set_frame(self.search, rect(92.0, 48.0, rail_width - 24.0, 32.0));
        let actions_width = if chat {
            270.0
        } else if page == Page::Workspaces {
            218.0
        } else {
            88.0
        };
        set_frame(
            self.title,
            rect(track, 8.0, track_width - actions_width, 25.0),
        );
        set_frame(self.status, rect(track, 40.0, track_width, 22.0));
        set_frame(
            self.pane_picker,
            rect(track + track_width - 270.0, 4.0, 106.0, 32.0),
        );
        set_frame(self.pin, rect(track + track_width - 160.0, 4.0, 72.0, 32.0));
        set_frame(
            self.refresh,
            rect(track + track_width - 84.0, 4.0, 84.0, 32.0),
        );
        set_frame(
            self.notice,
            rect(
                track,
                if chat { height - 121.0 } else { 58.0 },
                track_width,
                22.0,
            ),
        );
        set_frame(self.mode, rect(track, 86.0 + top, 234.0, 32.0));
        set_frame(
            self.endpoint,
            rect(track, 128.0 + top, track_width.min(540.0), 32.0),
        );
        set_frame(
            self.settings_hint,
            rect(track, 165.0 + top, track_width.min(540.0), 40.0),
        );
        set_value(
            self.settings_hint,
            if shared {
                "Leave the endpoint blank to use the managed local backend."
            } else {
                "A private backend runs only for this Desktop connection."
            },
        );
        set_frame(
            self.connect,
            rect(track, top + if shared { 211.0 } else { 166.0 }, 160.0, 32.0),
        );
        set_frame(
            self.disconnect,
            rect(
                track + 170.0,
                top + if shared { 211.0 } else { 166.0 },
                122.0,
                32.0,
            ),
        );
        set_frame(
            self.composer_scroll,
            rect(track, height - 94.0, track_width, 44.0),
        );
        if self.prior_size != Some(size) {
            let clip = msg!(self.composer_scroll, c"contentView"; Id);
            let size = geometry(clip, c"bounds").size;
            msg!(self.composer, c"setMinSize:", Size {width: 0.0, height: size.height} => Size);
            set_frame(self.composer, rect(0.0, 0.0, size.width, size.height));
            msg!(self.composer, c"sizeToFit");
        }
        hide(
            self.autonomy,
            !chat || session.is_some() || self.opening_session.is_some(),
        );
        enable(self.autonomy, connected && !self.draft.locked());
        select(
            self.autonomy,
            match self.draft.autonomy {
                None => 0,
                Some(ui::Autonomy::Manual) => 1,
                Some(ui::Autonomy::Auto) => 2,
                Some(ui::Autonomy::Yolo) => 3,
            },
        );
        let placement_width = (track_width - 438.0).min(342.0);
        set_frame(
            self.autonomy,
            rect(track + placement_width + 136.0, height - 43.0, 176.0, 32.0),
        );
        set_frame(
            self.directory,
            rect(track, height - 43.0, placement_width, 32.0),
        );
        set_frame(
            self.choose_folder,
            if chat {
                rect(track + placement_width + 8.0, height - 43.0, 120.0, 32.0)
            } else {
                rect(track + track_width - 218.0, 4.0, 122.0, 32.0)
            },
        );
        set_frame(
            self.compose,
            rect(track + track_width - 112.0, height - 43.0, 112.0, 32.0),
        );

        let resized = self.prior_size != Some(size)
            || self.prior_colors != Some((palette.ink, palette.canvas));
        self.prior_size = Some(size);
        self.prior_colors = Some((palette.ink, palette.canvas));
        let rail_changed = self.prior_rail.as_ref() != Some(&rail);
        let panel_changed = find_changed || self.prior_panel.as_ref() != Some(&panel_stamp);
        if rail_changed || resized {
            let position = self.rail.position();
            if rail_changed {
                self.rail.replace(&mut self.actions);
                self.draw_rail();
            }
            self.rail.layout(rail_rect, palette.ink, Some(position));
            self.prior_rail = Some(rail);
        }
        let mut focus = None;
        if panel_changed || resized || self.panel.frame != panel_rect {
            let same_pane = self.prior_panel.as_ref().is_some_and(
                |(prior_page, prior_pane, prior_session, _)| {
                    (*prior_page, *prior_pane, prior_session) == (page, self.pane, &reference)
                },
            );
            let follow = matches!(panel_stamp.3, Panel::Transcript(..))
                && (!same_pane || self.panel.follows_tail());
            let position = if follow {
                Some(Point {
                    x: 0.0,
                    y: f64::INFINITY,
                })
            } else {
                same_pane.then(|| self.panel.position())
            };
            if panel_changed {
                let extend_transcript = !self.find_open
                    && !find_changed
                    && same_pane
                    && self.prior_panel.as_ref().is_some_and(|(_, _, _, old)| {
                        match (old, &panel_stamp.3) {
                            (
                                Panel::Transcript(old_rev, old, old_attachment),
                                Panel::Transcript(new_rev, new, new_attachment),
                            ) => {
                                old_rev == new_rev
                                    && old_attachment == new_attachment
                                    && !old.is_empty()
                                    && old.len() <= new.len()
                                    && old.iter().zip(new).all(|(a, b)| {
                                        a.id == b.id
                                            && a.from_user == b.from_user
                                            && a.parts == b.parts
                                    })
                            }
                            _ => false,
                        }
                    });
                let previous_request =
                    self.prior_panel
                        .as_ref()
                        .and_then(|(_, _, _, panel)| match panel {
                            Panel::Request(key, _) => Some(key.clone()),
                            _ => None,
                        });
                if !extend_transcript {
                    self.panel.replace(&mut self.actions);
                    self.form.clear();
                    self.transcript_rows.clear();
                }
                self.draw_panel(&panel_stamp.3);
                if matches!(focus_action, Some(Action::ChooseRequest(_))) {
                    focus = self.panel.actions.first().copied();
                } else if let Some(Action::LeaveRequest) = focus_action {
                    focus = previous_request.and_then(|key| {
                        self.panel
                            .actions
                            .iter()
                            .find(|control| {
                                self.actions.get(control)
                                    == Some(&Action::ChooseRequest(key.clone()))
                            })
                            .copied()
                    });
                }
            }
            self.panel.layout(panel_rect, palette.ink, position);
            self.prior_panel = Some(panel_stamp);
        }
        if panel_changed || rail_changed || resized || marked {
            msg!(self.window, c"recalculateKeyViewLoop");
            if view::focus_connection_mode(self.prior_page, page) {
                focus = Some(self.mode);
            }
            if focus.is_none()
                && (panel_changed || rail_changed)
                && let Some(action) = focus_action
            {
                focus = self
                    .actions
                    .iter()
                    .find(|(control, candidate)| **control != responder && **candidate == action)
                    .map(|(control, _)| *control);
            }
            if let Some(focus) = focus {
                msg!(self.window, c"makeFirstResponder:", focus => Id; Bool);
            }
        }
        self.layout_overlays(size, track, track_width, &palette);
        if self.announced != announcement {
            announce(self.app, &announcement, announcement_error);
            self.announced = announcement;
        }
        self.prior_page = Some(page);
    }
}

fn announce(app: Id, announcement: &str, error: bool) {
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

thread_local! { static ACTIVE: Cell<*const RefCell<Native>> = const { Cell::new(null()) }; }

fn with_native<T>(fallback: T, operation: impl FnOnce(&mut Native) -> T) -> T {
    ACTIVE.with(|slot| {
        let Some(active) = (unsafe { slot.get().as_ref() }) else {
            return fallback;
        };
        let Ok(mut active) = active.try_borrow_mut() else {
            return fallback;
        };
        let _pool = Pool::new();
        operation(&mut active)
    })
}

extern "C" fn flipped(_: Id, _: Sel) -> Bool {
    true as Bool
}

extern "C" fn action(_: Id, _: Sel, sender: Id) {
    with_native((), |native| native.activate(sender));
}

extern "C" fn tick(_: Id, _: Sel, _: Id) {
    with_native((), |native| {
        let notifications_changed = native.notification_results();
        let snapshot = Arc::clone(&native.state);
        let notice = native.local_notice.clone();
        native.refresh_snapshot();
        let size = geometry(native.root, c"bounds").size;
        let palette = Palette::current(native.root);
        if notifications_changed
            || notice != native.local_notice
            || !Arc::ptr_eq(&snapshot, &native.state)
            || native.prior_size != Some(size)
            || native.prior_colors != Some((palette.ink, palette.canvas))
        {
            native.render();
        }
    });
}

extern "C" fn text_changed(_: Id, _: Sel, notification: Id) {
    with_native((), |native| {
        let sender = msg!(notification, c"object"; Id);
        if sender == native.composer {
            native.draft.edit(rust_string(msg!(sender, c"string"; Id)));
            native.sync_caret();
        } else if sender == native.palette_query {
            native.command_palette.set_query(field_value(sender));
            native.render();
            return;
        } else if sender == native.find {
            native.render();
            return;
        } else if sender == native.endpoint {
            native.settings.endpoint = field_value(sender);
            native.settings.changed = true;
        } else {
            return;
        }
        native.local_notice = None;
        native.render();
    });
}

fn command_key(command: Sel) -> Option<&'static str> {
    [
        (c"moveUp:", "ArrowUp"),
        (c"moveDown:", "ArrowDown"),
        (c"insertNewline:", "Enter"),
        (c"insertTab:", "Tab"),
        (c"cancelOperation:", "Escape"),
        (c"moveToBeginningOfDocument:", "Home"),
        (c"moveToEndOfDocument:", "End"),
    ]
    .into_iter()
    .find(|(selector, _)| sel(selector) == command)
    .map(|(_, key)| key)
}

extern "C" fn field_command(_: Id, _: Sel, control: Id, editor: Id, command: Sel) -> Bool {
    with_native(false, |native| {
        if control == native.palette_query
            && msg!(editor, c"hasMarkedText"; Bool) == (false as Bool)
            && let Some(key) = command_key(command)
        {
            native.palette_key(key);
            return true;
        }
        if control != native.find
            || command != sel(c"cancelOperation:")
            || msg!(editor, c"hasMarkedText"; Bool) != (false as Bool)
        {
            return false;
        }
        native.activate(native.close_find);
        true
    }) as Bool
}

extern "C" fn command(_: Id, _: Sel, editor: Id, command: Sel) -> Bool {
    with_native(false, |native| {
        if editor != native.composer {
            return false;
        }
        if msg!(editor, c"hasMarkedText"; Bool) != (false as Bool) {
            return false;
        }
        native.sync_caret();
        if let Some(key) = command_key(command)
            && native.completion_key(key)
        {
            return true;
        }
        if command == sel(c"insertTab:") || command == sel(c"insertBacktab:") {
            if command == sel(c"insertTab:") {
                msg!(native.window, c"selectNextKeyView:", editor => Id);
            } else {
                msg!(native.window, c"selectPreviousKeyView:", editor => Id);
            }
            return true;
        }
        if command != sel(c"insertNewline:") {
            return false;
        }
        let event = msg!(native.app, c"currentEvent"; Id);
        let flag = msg!(event, c"modifierFlags"; usize);
        if flag & (1 << 17) != 0 {
            return false;
        }
        native.refresh_snapshot();
        if native.draft.action(&native.state) == ComposerAction::Send {
            native.send();
        }
        native.render();
        true
    }) as Bool
}

extern "C" fn selection_changed(_: Id, _: Sel, notification: Id) {
    with_native((), |native| {
        if msg!(notification, c"object"; Id) != native.composer {
            return;
        }
        let caret = native.composer_caret;
        native.sync_caret();
        if caret != native.composer_caret {
            native.render();
        }
    });
}

extern "C" fn key_equivalent(this: Id, _: Sel, event: Id) -> Bool {
    if with_native(false, |native| native.shortcut(event)) {
        return true as Bool;
    }
    let parent = Super {
        receiver: this,
        class: class(c"NSWindow"),
    };
    let forward: unsafe extern "C" fn(*const Super, Sel, Id) -> Bool =
        unsafe { transmute(objc_msgSendSuper as *const ()) };
    unsafe { forward(&parent, sel(c"performKeyEquivalent:"), event) }
}

extern "C" fn closing(_: Id, _: Sel, _: Id) {
    with_native((), |native| msg!(native.app, c"stop:", NIL => Id));
}
extern "C" fn terminate(_: Id, _: Sel, _: Id) -> usize {
    with_native((), |native| msg!(native.app, c"stop:", NIL => Id));
    0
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

fn menu(app: Id, handler: Id) -> [(Id, Action); 3] {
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
        (find, Action::FindTranscript),
        (settings, Action::Dispatch(Intent::Show(Page::Settings))),
        (new_chat, Action::Dispatch(Intent::NewChat)),
    ]
}

pub fn run(application: Box<dyn Application>, layout_path: PathBuf) -> Result<(), &'static str> {
    if unsafe { pthread_main_np() } != 1 {
        return Err("Desktop must start on the main thread.");
    }
    let _pool = Pool::new();
    let app = msg!(class(c"NSApplication"), c"sharedApplication"; Id);
    if app.is_null() || msg!(app, c"setActivationPolicy:", 0isize => isize; Bool) == (false as Bool)
    {
        return Err("AppKit could not initialize Desktop.");
    }
    #[cfg(target_arch = "aarch64")]
    let (yes, delegated, keyed) = (c"B@:", c"B@:@:", c"B@:@");
    #[cfg(target_arch = "x86_64")]
    let (yes, delegated, keyed) = (c"c@:", c"c@:@:", c"c@:@");
    let box_class = subclass(
        c"NSView",
        c"YCodingDesktopContent",
        &[(c"isFlipped", flipped as *const (), yes)],
    )
    .ok_or("AppKit could not initialize Desktop views.")?;
    let window_class = subclass(
        c"NSWindow",
        c"YCodingDesktopWindow",
        &[(c"performKeyEquivalent:", key_equivalent as *const (), keyed)],
    )
    .ok_or("AppKit could not initialize the Desktop window.")?;
    let responder = subclass(
        c"NSObject",
        c"YCodingDesktopResponder",
        &[
            (c"performAction:", action as *const (), c"v@:@"),
            (c"poll:", tick as *const (), c"v@:@"),
            (c"textDidChange:", text_changed as *const (), c"v@:@"),
            (c"controlTextDidChange:", text_changed as *const (), c"v@:@"),
            (
                c"textViewDidChangeSelection:",
                selection_changed as *const (),
                c"v@:@",
            ),
            (
                c"textView:doCommandBySelector:",
                command as *const (),
                delegated,
            ),
            (
                c"control:textView:doCommandBySelector:",
                field_command as *const (),
                if cfg!(target_arch = "aarch64") {
                    c"B@:@@:"
                } else {
                    c"c@:@@:"
                },
            ),
            (c"windowWillClose:", closing as *const (), c"v@:@"),
            (
                c"applicationShouldTerminate:",
                terminate as *const (),
                c"Q@:@",
            ),
        ],
    )
    .ok_or("AppKit could not initialize Desktop actions.")?;
    let handler = msg!(responder, c"new"; Id);
    msg!(app, c"setDelegate:", handler => Id);
    let window = msg!(window_class, c"alloc"; Id);
    let window = msg!(window, c"initWithContentRect:styleMask:backing:defer:", rect(0.0, 0.0, 1360.0, 860.0) => Rect, 15usize => usize, 2usize => usize, false as Bool => Bool; Id);
    if window.is_null() {
        msg!(app, c"setDelegate:", NIL => Id);
        msg!(handler, c"release");
        return Err("AppKit could not create the Desktop window.");
    }
    msg!(window, c"setReleasedWhenClosed:", (false as Bool) => Bool);
    msg!(window, c"setContentMinSize:", Size { width: 1000.0, height: 600.0 } => Size);
    msg!(window, c"setTitle:", ns("YCoding Desktop") => Id);
    msg!(window, c"setDelegate:", handler => Id);
    let native = RefCell::new(Native::new(
        application,
        app,
        window,
        handler,
        box_class,
        layout_path,
    ));
    native.borrow_mut().actions.extend(menu(app, handler));
    ACTIVE.with(|slot| slot.set(&native));
    with_native((), |native| {
        native.apply_theme();
        native.refresh_snapshot();
        native.render();
    });
    let timer = msg!(class(c"NSTimer"), c"timerWithTimeInterval:target:selector:userInfo:repeats:", 0.08f64 => f64, handler => Id, sel(c"poll:") => Sel, NIL => Id, true as Bool => Bool; Id);
    let loop_ = msg!(class(c"NSRunLoop"), c"mainRunLoop"; Id);
    let common_modes = unsafe { NSRunLoopCommonModes };
    msg!(loop_, c"addTimer:forMode:", timer => Id, common_modes => Id);
    msg!(window, c"center");
    msg!(window, c"makeKeyAndOrderFront:", NIL => Id);
    msg!(app, c"activateIgnoringOtherApps:", (true as Bool) => Bool);
    msg!(app, c"run");
    ACTIVE.with(|slot| slot.set(null()));
    msg!(timer, c"invalidate");
    let native = native.into_inner();
    msg!(window, c"setDelegate:", NIL => Id);
    msg!(app, c"setDelegate:", NIL => Id);
    msg!(window, c"close");
    native.application.shutdown();
    msg!(window, c"release");
    msg!(handler, c"release");
    Ok(())
}

fn request_label(request: &ui::PendingRequest) -> String {
    let kind = match &request.kind {
        RequestKind::Permission { .. } => "Permission",
        RequestKind::Guardrail { .. } => "Guardrail review",
        RequestKind::Form(_) => "Form",
        RequestKind::Question(_) => "Question",
        RequestKind::Review(_) => "Deferred review",
    };
    format!(
        "{kind}: {}\nSession {} · Request {}",
        view::safe_text(&request.title),
        view::safe_text(&request.owner_session_id),
        view::safe_text(&request.id)
    )
}
