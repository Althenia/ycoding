use crate::{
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
    ptr::{null, null_mut},
    sync::Arc,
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
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityAnnouncementKey: Id;
    static NSAccessibilityPriorityKey: Id;
    static NSAccessibilityAnnouncementRequestedNotification: Id;
    static NSAppearanceNameDarkAqua: Id;
    static NSAppearanceNameAqua: Id;
    static NSRunLoopCommonModes: Id;
    fn NSAccessibilityPostNotificationWithUserInfo(element: Id, notification: Id, user_info: Id);
}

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
    FindModel,
    PickModel(Vec<ui::ModelIdentity>),
    PickProfile(Vec<String>),
    PickVariant(Vec<String>),
    SwitchModel(u64, String, ui::ModelChoice),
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
    Transcript(u64, Vec<ui::Message>),
    Rows {
        revision: u64,
        rows: Vec<ui::DisplayRow>,
        empty: &'static str,
    },
    Requests {
        revision: u64,
        requests: Vec<ui::PendingRequest>,
    },
    Request(RequestKey, ui::PendingRequest),
    Models(u64, ui::ModelCatalog, ModelEditor),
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
);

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
}

impl Native {
    fn new(
        application: Box<dyn Application>,
        app: Id,
        window: Id,
        handler: Id,
        box_class: Id,
    ) -> Self {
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
        msg!(composer, c"setHorizontallyResizable:", (true as Bool) => Bool);
        let container = msg!(composer, c"textContainer"; Id);
        msg!(container, c"setWidthTracksTextView:", (false as Bool) => Bool);
        msg!(container, c"setContainerSize:", Size { width: 1e7, height: 1e7 } => Size);
        name(
            composer,
            "Message draft. Enter sends. Shift-Enter inserts a line break.",
        );
        msg!(composer_scroll, c"setBorderType:", 1usize => usize);
        msg!(composer_scroll, c"setDocumentView:", composer => Id);
        add(root, composer_scroll);
        let directory = popup(
            root,
            handler,
            "New chat workspace",
            &["Server default workspace"],
        );
        let choose_folder = button(root, handler, "Choose folder…");
        let compose = button(root, handler, "Send");

        actions.extend([
            (new_chat, Action::Dispatch(Intent::NewChat)),
            (search, Action::Search),
            (refresh, Action::Dispatch(Intent::Refresh)),
            (pane_picker, Action::Pane),
            (mode, Action::Mode),
            (endpoint, Action::Connect),
            (connect, Action::Connect),
            (disconnect, Action::Dispatch(Intent::Disconnect)),
            (compose, Action::Compose),
            (directory, Action::Directory),
            (choose_folder, Action::ChooseFolder),
        ]);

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
            local_notice: None,
            prior_rail: None,
            prior_panel: None,
            prior_size: None,
            prior_colors: None,
            announced: String::new(),
            prior_revision: None,
            prior_page: None,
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
        let snapshot = self.application.snapshot();
        if !Arc::ptr_eq(&self.state, &snapshot) {
            self.state = snapshot;
            self.draft.sync(&self.state);
        }
        let revision = self.state.connection.revision();
        if self.prior_revision != revision {
            self.sent_requests.clear();
            self.selected_request = None;
            self.prior_revision = revision;
            self.requested_models = None;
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
                if matches!(intent, Intent::SelectSession { .. } | Intent::NewChat) {
                    self.pane = Pane::Transcript;
                    self.selected_request = None;
                }
                if matches!(intent, Intent::Refresh)
                    && matches!(self.state.chat.requests, Read::Ready(_))
                {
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
                if object == self.refresh && self.pane == Pane::Models {
                    self.request_models(true);
                }
            }
            Action::Mode => {
                self.settings.mode = if choice_index(self.mode) == Some(1) {
                    Mode::Own
                } else {
                    Mode::Shared
                };
                self.settings.changed = true;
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
                    let search = field_value(self.search);
                    let search = search.trim();
                    if search.len() <= 256 {
                        self.write_intent(Intent::FindSessions(search.to_owned()));
                    } else {
                        self.local_notice =
                            Some("Session search is limited to 256 UTF-8 bytes.".into());
                    }
                }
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
        if state.page == Page::Settings {
            return Panel::Text(String::new());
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
                Some(messages) => Panel::Transcript(revision.unwrap_or_default(), messages.clone()),
                None if matches!(state.chat.transcript, Read::Loading)
                    && matches!(prior, Some(Panel::Transcript(old, _)) if Some(*old) == revision) =>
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
        let Some(results) = view::visible(&self.state.sessions, revision) else {
            self.rail
                .text(&view::unavailable(&self.state.sessions, "Sessions"), false);
            return;
        };
        if results.items.is_empty() {
            self.rail.text("No Sessions found.", false);
        }
        let revision = revision.unwrap_or_default();
        for row in &results.items {
            let selected = self
                .state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.id == row.id);
            let label = view::safe_text(&row.title);
            let control = button(self.rail.document, self.handler, &label);
            let mut description = label;
            for (enabled, status) in [
                (selected, "selected"),
                (row.waiting, "waiting for an answer"),
                (row.running, "running"),
                (row.pinned, "pinned"),
            ] {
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
            if let Some(directory) = &row.directory {
                self.rail.text(&view::safe_text(directory), false);
            }
        }
        if let Some(cursor) = &results.next {
            let control = button(self.rail.document, self.handler, "More Sessions");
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
    }

    fn panel_button(&mut self, title: &str, action: Action) -> Id {
        let control = button(self.panel.document, self.handler, title);
        self.panel.control(control, 32.0);
        self.panel.action(control, action, &mut self.actions);
        control
    }

    fn draw_panel(&mut self, panel: &Panel) {
        match panel {
            Panel::Text(text) => self.panel.text(text, false),
            Panel::Transcript(_, messages) => {
                if messages.is_empty() {
                    self.panel.text("No messages in this Session.", false);
                }
                self.draw_messages(messages);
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
        let ui::ModelSource::Session(session) = &catalog.source else {
            self.panel.text(
                "New chats use the backend default model. Open a Session to switch it.",
                false,
            );
            return;
        };
        if catalog.running {
            self.panel
                .text("Stop the chat before switching models.", false);
        }
        let choice = ui::ModelChoice {
            identity: item.identity.clone(),
            profile: editor.profile.clone(),
            variant: editor.variant.clone(),
        };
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

    fn draw_messages(&mut self, messages: &[ui::Message]) {
        for (index, message) in messages.iter().enumerate() {
            let body = view::safe_text(&message.text);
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
        self.request_models(false);
        let state = &self.state;
        let page = state.page;
        let settings = page == Page::Settings;
        let chat = page == Page::Chat;
        let shared = self.settings.mode == Mode::Shared;
        let revision = state.connection.revision();
        let session = state.chat.session.as_ref().filter(|_| revision.is_some());
        let phase = &state.connection.phase;
        let connected = revision.is_some();
        let status = view::connection_status(&state.connection);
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
            .or_else(|| state.notice.as_deref().map(view::safe_text))
            .unwrap_or_default();
        let reference = session.map(|session| session.id.clone());
        let marked = self.prior_page != Some(page);
        let rail = (revision, state.sessions.clone(), reference.clone());
        let panel = self.panel();
        let panel_stamp = (page, self.pane, reference.clone(), panel);
        let palette = Palette::current(self.root);
        let size = geometry(self.root, c"bounds").size;
        let width = size.width.max(1000.0);
        let height = size.height.max(600.0);
        let rail_width = if width <= 1180.0 { 256.0 } else { 280.0 };
        let left = 80.0 + rail_width;
        let track_width = (width - left - 48.0).min(1024.0);
        let track = left + ((width - left) - track_width) / 2.0;
        let rail_rect = rect(80.0, 90.0, rail_width, height - 90.0);
        let panel_rect = rect(
            track,
            80.0,
            track_width,
            height - if chat { 207.0 } else { 96.0 },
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
        hide(self.endpoint, !settings || !shared);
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
        hide(self.panel.scroll, settings);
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
        set_frame(self.mode, rect(track, 86.0, 234.0, 32.0));
        set_frame(
            self.endpoint,
            rect(track, 128.0, track_width.min(540.0), 32.0),
        );
        set_frame(
            self.settings_hint,
            rect(track, 165.0, track_width.min(540.0), 40.0),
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
            rect(track, if shared { 211.0 } else { 166.0 }, 160.0, 32.0),
        );
        set_frame(
            self.disconnect,
            rect(
                track + 170.0,
                if shared { 211.0 } else { 166.0 },
                122.0,
                32.0,
            ),
        );
        set_frame(
            self.composer_scroll,
            rect(track, height - 94.0, track_width, 44.0),
        );
        if self.prior_size != Some(size) {
            set_frame(self.composer, rect(0.0, 0.0, track_width - 2.0, 44.0));
        }
        let placement_width = (track_width - 260.0).min(342.0);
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
        let panel_changed = self.prior_panel.as_ref() != Some(&panel_stamp);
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
        if panel_changed || resized {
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
                let extend_transcript = same_pane
                    && self.prior_panel.as_ref().is_some_and(|(_, _, _, old)| {
                        match (old, &panel_stamp.3) {
                            (Panel::Transcript(old_rev, old), Panel::Transcript(new_rev, new)) => {
                                old_rev == new_rev
                                    && !old.is_empty()
                                    && old.len() <= new.len()
                                    && old
                                        .iter()
                                        .zip(new)
                                        .all(|(a, b)| a.id == b.id && a.from_user == b.from_user)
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
        let announcement = if notice.is_empty() { status } else { notice };
        if self.announced != announcement {
            announce(self.app, &announcement, error);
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
        let snapshot = Arc::clone(&native.state);
        native.refresh_snapshot();
        let size = geometry(native.root, c"bounds").size;
        let palette = Palette::current(native.root);
        if !Arc::ptr_eq(&snapshot, &native.state)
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

extern "C" fn command(_: Id, _: Sel, editor: Id, command: Sel) -> Bool {
    with_native(false, |native| {
        if editor != native.composer {
            return false;
        }
        if msg!(editor, c"hasMarkedText"; Bool) != (false as Bool) {
            return false;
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

fn menu(app: Id) {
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
    let application = submenu(main, "YCoding");
    entry(application, "Quit YCoding", sel(c"terminate:"), "q");
    let edit = submenu(main, "Edit");
    for (title, action, key) in [
        ("Undo", c"undo:", "z"),
        ("Cut", c"cut:", "x"),
        ("Copy", c"copy:", "c"),
        ("Paste", c"paste:", "v"),
        ("Select All", c"selectAll:", "a"),
    ] {
        entry(edit, title, sel(action), key);
    }
    let window = submenu(main, "Window");
    entry(window, "Minimize", sel(c"performMiniaturize:"), "m");
    msg!(app, c"setWindowsMenu:", window => Id);
    msg!(app, c"setMainMenu:", main => Id);
    msg!(main, c"release");
}

pub fn run(application: Box<dyn Application>) -> Result<(), &'static str> {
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
    let (yes, delegated) = (c"B@:", c"B@:@:");
    #[cfg(target_arch = "x86_64")]
    let (yes, delegated) = (c"c@:", c"c@:@:");
    let box_class = subclass(
        c"NSView",
        c"YCodingDesktopContent",
        &[(c"isFlipped", flipped as *const (), yes)],
    )
    .ok_or("AppKit could not initialize Desktop views.")?;
    let responder = subclass(
        c"NSObject",
        c"YCodingDesktopResponder",
        &[
            (c"performAction:", action as *const (), c"v@:@"),
            (c"poll:", tick as *const (), c"v@:@"),
            (c"textDidChange:", text_changed as *const (), c"v@:@"),
            (c"controlTextDidChange:", text_changed as *const (), c"v@:@"),
            (
                c"textView:doCommandBySelector:",
                command as *const (),
                delegated,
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
    menu(app);
    let window = msg!(class(c"NSWindow"), c"alloc"; Id);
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
    let native = RefCell::new(Native::new(application, app, window, handler, box_class));
    ACTIVE.with(|slot| slot.set(&native));
    with_native((), |native| {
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
