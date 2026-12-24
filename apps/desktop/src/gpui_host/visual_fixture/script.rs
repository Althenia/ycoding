use super::*;
use crate::client::{Cancellation, ClientFactory, Endpoint, NativeClientFactory};
use gpui::{
    Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, OperatingSystem, PlatformInput,
    ScrollDelta, ScrollEvent,
};
use objc2::{
    Encode, Encoding, msg_send,
    runtime::{AnyObject, Bool, Sel},
    sel,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Target {
    id: Option<String>,
    name: Option<String>,
    #[serde(default)]
    prefix: bool,
    role: Option<String>,
    within: Option<String>,
    row: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Step {
    In {
        window: String,
        step: Box<Step>,
    },
    Open {
        screen: usize,
    },
    Press {
        target: Target,
        button: Option<String>,
    },
    Type {
        text: String,
        into: Option<Target>,
        #[serde(default)]
        focused: bool,
    },
    Key {
        keys: String,
        times: Option<usize>,
    },
    Scroll {
        target: Target,
        dy: f32,
    },
    Choose {
        target: Target,
        option: Target,
    },
    Wait {
        text: String,
        #[serde(default)]
        absent: bool,
        target: Option<Target>,
        secs: Option<u64>,
    },
    Value {
        target: Target,
        expect: std::collections::BTreeMap<String, String>,
        secs: Option<u64>,
    },
    Read {
        op: String,
        scope: Option<String>,
        input: Value,
        contains: Option<String>,
        absent: Option<String>,
        secs: Option<u64>,
    },
    Size {
        width: f32,
        height: f32,
    },
    Composer {
        text: String,
    },
    Return {
        #[serde(default)]
        shift: bool,
    },
    Reconnect,
    Picture {
        name: String,
    },
    Signal {
        name: String,
        secs: Option<u64>,
    },
}

pub(super) struct Context<'a> {
    pub origin: &'a url::Url,
    pub project_dir: &'a str,
    pub output: &'a Path,
    pub deadline: Instant,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    origin: Point,
    size: Size,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    location: usize,
    length: usize,
}

unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]);
}
unsafe impl Encode for Range {
    const ENCODING: Encoding = Encoding::Struct("_NSRange", &[usize::ENCODING, usize::ENCODING]);
}

#[derive(Clone, Debug, Default)]
struct Node {
    role: String,
    name: String,
    value: String,
    selected: bool,
    enabled: bool,
    rect: [f32; 4],
    editor: Option<usize>,
    field: Option<(String, String)>,
}

impl Node {
    fn centre(&self) -> (f32, f32) {
        (
            self.rect[0] + self.rect[2] / 2.,
            self.rect[1] + self.rect[3] / 2.,
        )
    }
}

unsafe fn responds(object: *mut AnyObject, selector: Sel) -> bool {
    let answer: Bool = unsafe { msg_send![object, respondsToSelector: selector] };
    answer.as_bool()
}

unsafe fn string(object: *mut AnyObject) -> String {
    if object.is_null() {
        return String::new();
    }
    let text: *mut AnyObject = unsafe { msg_send![object, description] };
    let bytes: *const std::ffi::c_char = unsafe { msg_send![text, UTF8String] };
    if bytes.is_null() {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(bytes) }
        .to_string_lossy()
        .into_owned()
}

unsafe fn read_string(object: *mut AnyObject, selector: Sel) -> String {
    if !unsafe { responds(object, selector) } {
        return String::new();
    }
    let value: *mut AnyObject = unsafe { msg_send![object, performSelector: selector] };
    unsafe { string(value) }
}

unsafe fn items(array: *mut AnyObject) -> Vec<*mut AnyObject> {
    if array.is_null() {
        return Vec::new();
    }
    let count: usize = unsafe { msg_send![array, count] };
    (0..count)
        .map(|index| unsafe { msg_send![array, objectAtIndex: index] })
        .collect()
}

fn native_window(desktop: &Desktop) -> Result<*mut AnyObject, String> {
    let window = desktop.composer.native_window().cast::<AnyObject>();
    if window.is_null() {
        return Err("the offscreen window has no AppKit window".into());
    }
    Ok(window)
}

fn accessible(window: *mut AnyObject, out: &mut Vec<Node>) {
    unsafe {
        let content: *mut AnyObject = msg_send![window, contentView];
        let frame: Rect = msg_send![content, frame];
        let children: *mut AnyObject = msg_send![content, accessibilityChildren];
        let mut pending = items(children);
        while let Some(object) = pending.pop() {
            if out.len() >= 4000 || !responds(object, sel!(accessibilityRole)) {
                continue;
            }
            if responds(object, sel!(accessibilityChildren)) {
                let children: *mut AnyObject = msg_send![object, accessibilityChildren];
                pending.extend(items(children));
            }
            if !responds(object, sel!(accessibilityFrame)) {
                continue;
            }
            let screen: Rect = msg_send![object, accessibilityFrame];
            let local: Rect = msg_send![window, convertRectFromScreen: screen];
            let role = read_string(object, sel!(accessibilityRole));
            let title = read_string(object, sel!(accessibilityTitle));
            let value = read_string(object, sel!(accessibilityValue));
            let selected = responds(object, sel!(isAccessibilitySelected)) && {
                let answer: Bool = msg_send![object, isAccessibilitySelected];
                answer.as_bool()
            };
            let enabled = !responds(object, sel!(isAccessibilityEnabled)) || {
                let answer: Bool = msg_send![object, isAccessibilityEnabled];
                answer.as_bool()
            };
            out.push(Node {
                role: role.trim_start_matches("AX").to_owned(),
                name: if title.is_empty() {
                    value.clone()
                } else {
                    title
                },
                value,
                selected,
                enabled,
                rect: [
                    local.origin.x as f32,
                    (frame.size.height - local.origin.y - local.size.height) as f32,
                    local.size.width as f32,
                    local.size.height as f32,
                ],
                editor: None,
                field: None,
            });
        }
    }
}

fn editors(window: *mut AnyObject, out: &mut Vec<Node>) {
    unsafe {
        let content: *mut AnyObject = msg_send![window, contentView];
        let frame: Rect = msg_send![content, frame];
        let subviews: *mut AnyObject = msg_send![content, subviews];
        let mut pending = items(subviews);
        while let Some(view) = pending.pop() {
            let hidden: Bool = msg_send![view, isHiddenOrHasHiddenAncestor];
            if hidden.as_bool() {
                continue;
            }
            let subviews: *mut AnyObject = msg_send![view, subviews];
            pending.extend(items(subviews));
            let name = read_string(view, sel!(accessibilityLabel));
            if name.is_empty()
                || !(responds(view, sel!(insertText:replacementRange:))
                    || responds(view, sel!(stringValue)))
            {
                continue;
            }
            let secure = objc2::runtime::AnyClass::get(c"NSSecureTextField").is_some_and(|class| {
                let answer: Bool = msg_send![view, isKindOfClass: class];
                answer.as_bool()
            });
            let value = if secure {
                String::new()
            } else if responds(view, sel!(string)) {
                read_string(view, sel!(string))
            } else {
                read_string(view, sel!(stringValue))
            };
            let bounds: Rect = msg_send![view, bounds];
            let local: Rect =
                msg_send![view, convertRect: bounds, toView: std::ptr::null_mut::<AnyObject>()];
            out.push(Node {
                role: "TextField".into(),
                name,
                value,
                selected: false,
                enabled: true,
                rect: [
                    local.origin.x as f32,
                    (frame.size.height - local.origin.y - local.size.height) as f32,
                    local.size.width as f32,
                    local.size.height as f32,
                ],
                editor: Some(view as usize),
                field: None,
            });
        }
    }
}

const COMPOSER_PROBE: &str = "composer-input";

fn field_probe(name: &str) -> String {
    if name == "composer" {
        COMPOSER_PROBE.to_owned()
    } else {
        format!("app-field-{name}")
    }
}

fn mirrored_inputs(desktop: &Desktop) -> Vec<(&str, &Input)> {
    if !desktop.mirror_inputs() || desktop.appearance_dialog.is_some() {
        return Vec::new();
    }
    let shown = snapshot_geometry();
    std::iter::once(("composer", &desktop.composer))
        .chain(
            desktop
                .inputs
                .iter()
                .map(|(name, field)| (name.as_str(), field)),
        )
        .filter(|(name, _)| shown.contains_key(&field_probe(name)))
        .collect()
}

fn app_fields(desktop: &Desktop, out: &mut Vec<Node>) {
    let shown = snapshot_geometry();
    for (name, field) in mirrored_inputs(desktop) {
        let probe = field_probe(name);
        let Some(rect) = shown.get(&probe) else {
            continue;
        };
        out.retain(|node| {
            !(node.role == "TextField"
                && node.editor.is_none()
                && node.field.is_none()
                && node.name == field.label())
        });
        out.push(Node {
            role: "TextField".into(),
            name: field.label().to_owned(),
            value: if name == "composer" {
                desktop.draft.text().to_owned()
            } else {
                field.text()
            },
            enabled: true,
            rect: *rect,
            field: Some((name.to_owned(), probe)),
            ..Default::default()
        });
    }
}

fn input<'a>(desktop: &'a Desktop, name: &str) -> Result<&'a Input, String> {
    mirrored_inputs(desktop)
        .into_iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, field)| field)
        .ok_or_else(|| format!("the {name} field is not on screen"))
}

async fn type_into(
    name: &str,
    text: &str,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    window
        .update(cx, |root, _, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            input(desktop, name)?.type_for_fixture(text)
        })
        .map_err(|error| error.to_string())??;
    settle_frames(window, cx, 3).await;
    if name != "composer" {
        return Ok(());
    }
    window
        .update(cx, |root, _, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            let typed = desktop.composer.text();
            let held = desktop.draft.text();
            if held != typed {
                return Err(format!("the draft holds {held:?}, the editor {typed:?}"));
            }
            Ok(())
        })
        .map_err(|error| error.to_string())?
}

async fn nodes(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<Vec<Node>, String> {
    for attempt in 0..3 {
        settle_frames(window, cx, 2).await;
        let found = window
            .update(cx, |root, _, _| {
                let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                let native = native_window(desktop)?;
                let mut found = Vec::new();
                accessible(native, &mut found);
                let tree = found.len();
                editors(native, &mut found);
                app_fields(desktop, &mut found);
                Ok::<_, String>((tree, found))
            })
            .map_err(|error| error.to_string())??;
        if found.0 > 1 || attempt == 2 {
            return Ok(found.1);
        }
    }
    Ok(Vec::new())
}

fn matches_name(candidate: &str, target: &Target) -> bool {
    target.name.as_deref().is_none_or(|name| {
        if target.prefix {
            candidate.starts_with(name)
        } else {
            candidate == name
        }
    })
}

fn names(nodes: &[Node]) -> String {
    let shown = nodes
        .iter()
        .filter(|node| !node.name.is_empty())
        .take(120)
        .map(|node| format!("{} {:?}", node.role, node.name))
        .collect::<Vec<_>>()
        .join("; ");
    let ids = snapshot_geometry()
        .into_keys()
        .take(120)
        .collect::<Vec<_>>()
        .join(", ");
    format!("names on screen: {shown}. ids on screen: {ids}")
}

fn find(nodes: &[Node], target: &Target) -> Result<Vec<Node>, String> {
    let geometry = snapshot_geometry();
    let container = match &target.within {
        Some(id) => Some(
            *geometry
                .get(id)
                .ok_or_else(|| format!("no container `{id}`; {}", names(nodes)))?,
        ),
        None => None,
    };
    let inside = |rect: [f32; 4]| container.is_none_or(|outer| rect_within_bounds(rect, outer, 0.));
    if let Some(id) = &target.id {
        let fields = nodes
            .iter()
            .filter(|node| {
                node.field.as_ref().is_some_and(|(_, probe)| probe == id) && inside(node.rect)
            })
            .cloned()
            .collect::<Vec<_>>();
        if !fields.is_empty() {
            return Ok(fields);
        }
        return Ok(geometry
            .iter()
            .filter(|(name, rect)| {
                if target.prefix {
                    name.starts_with(id.as_str()) && inside(**rect)
                } else {
                    *name == id && inside(**rect)
                }
            })
            .map(|(name, rect)| Node {
                name: name.clone(),
                enabled: true,
                rect: *rect,
                ..Default::default()
            })
            .collect());
    }
    if target.name.is_none() && target.role.is_none() {
        return Err("a target needs `id`, `name` or `role`".into());
    }
    Ok(nodes
        .iter()
        .filter(|node| {
            matches_name(&node.name, target)
                && target.role.as_deref().is_none_or(|role| node.role == role)
                && inside(node.rect)
                && target.row.as_ref().is_none_or(|anchor| {
                    nodes.iter().any(|other| {
                        &other.name == anchor && (other.centre().1 - node.centre().1).abs() < 4.
                    })
                })
        })
        .cloned()
        .collect())
}

async fn one(
    target: &Target,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
) -> Result<Node, String> {
    let until = deadline.min(Instant::now() + Duration::from_secs(10));
    loop {
        let all = nodes(window, cx).await?;
        let mut found = find(&all, target)?;
        if found.len() > 1 {
            let buttons = found
                .iter()
                .filter(|node| node.role == "Button" || node.editor.is_some())
                .cloned()
                .collect::<Vec<_>>();
            if buttons.len() == 1 {
                found = buttons;
            }
        }
        if found.len() == 1 {
            return Ok(found.remove(0));
        }
        if Instant::now() >= until {
            return Err(format!(
                "{} controls match {target:?}; {}",
                found.len(),
                names(&all)
            ));
        }
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

async fn press(
    node: &Node,
    button: MouseButton,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    if !node.enabled {
        return Err(format!("`{}` is disabled", node.name));
    }
    if let Some((name, _)) = &node.field {
        window
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                window.focus(&input(desktop, name)?.focus_handle(cx), cx);
                Ok::<_, String>(())
            })
            .map_err(|error| error.to_string())??;
        settle_frames(window, cx, 3).await;
        return Ok(());
    }
    let (x, y) = node.centre();
    let editor = node.editor;
    let position = window
        .update(cx, |root, window, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            if let Some(view) = editor {
                let native = native_window(desktop)?;
                let _: Bool =
                    unsafe { msg_send![native, makeFirstResponder: view as *mut AnyObject] };
                return Ok(None);
            }
            let viewport = window.viewport_size();
            if x < 0. || y < 0. || x >= f32::from(viewport.width) || y >= f32::from(viewport.height)
            {
                return Err(format!(
                    "`{}` is outside the window; scroll first",
                    node.name
                ));
            }
            Ok::<_, String>(Some(gpui::point(px(x), px(y))))
        })
        .map_err(|error| error.to_string())??;
    if let Some(position) = position {
        dispatch_events(
            [
                PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
            ],
            window,
            cx,
        )?;
    }
    settle_frames(window, cx, 3).await;
    Ok(())
}

fn first_editor(native: *mut AnyObject) -> Option<*mut AnyObject> {
    unsafe {
        let content: *mut AnyObject = msg_send![native, contentView];
        let responder: *mut AnyObject = msg_send![native, firstResponder];
        (!responder.is_null()
            && responder != content
            && responder != native
            && responds(responder, sel!(insertText:replacementRange:)))
        .then_some(responder)
    }
}

fn mirrored_field(desktop: &Desktop) -> Option<(&'static str, &Input)> {
    let name = if desktop.palette.is_open() {
        "palette"
    } else if desktop.screen_index.index_open {
        screen_index::SEARCH_FIELD
    } else {
        return None;
    };
    desktop
        .inputs
        .get(name)
        .filter(|field| !field.is_native_first_responder())
        .map(|field| (name, field))
}

fn field_texts(desktop: &Desktop) -> BTreeMap<String, String> {
    desktop
        .inputs
        .iter()
        .map(|(name, field)| (name.clone(), field.text()))
        .chain([("composer".to_owned(), desktop.composer.text())])
        .collect()
}

fn mirrored_text(desktop: &Desktop, text: String) -> Result<(), String> {
    let (name, field) = mirrored_field(desktop).ok_or("the mirrored field is missing")?;
    if !field.set_text(&text) {
        return Err(format!("the {name} field is composing"));
    }
    desktop
        .sender
        .try_send(Action::Changed(name.into()))
        .map_err(|error| error.to_string())
}

fn dispatch_key(
    keystroke: Keystroke,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    gpui::AnyWindowHandle::from(window)
        .update(cx, |_, window, cx| {
            window.dispatch_keystroke(keystroke, cx);
        })
        .map_err(|error| error.to_string())
}

fn dispatch_events(
    events: impl IntoIterator<Item = PlatformInput>,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    for event in events {
        gpui::AnyWindowHandle::from(window)
            .update(cx, |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn insert_text(editor: *mut AnyObject, text: &str) -> Result<(), String> {
    unsafe {
        let class = objc2::runtime::AnyClass::get(c"NSString").ok_or("NSString is missing")?;
        let bytes = std::ffi::CString::new(text).map_err(|error| error.to_string())?;
        let value: *mut AnyObject = msg_send![class, stringWithUTF8String: bytes.as_ptr()];
        let range = Range {
            location: isize::MAX as usize,
            length: 0,
        };
        let _: () = msg_send![editor, insertText: value, replacementRange: range];
    }
    Ok(())
}

async fn type_text(
    text: &str,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let focused = window
        .update(cx, |root, window, cx| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            if mirrored_field(desktop).is_some() {
                return Ok(None);
            }
            Ok::<_, String>(
                mirrored_inputs(desktop)
                    .into_iter()
                    .find(|(_, field)| field.focus_handle(cx).is_focused(window))
                    .map(|(name, _)| name.to_owned()),
            )
        })
        .map_err(|error| error.to_string())??;
    if let Some(name) = focused {
        return type_into(&name, text, window, cx).await;
    }
    let (mirrored, keystrokes) = window
        .update(cx, |root, _, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            if let Some((name, field)) = mirrored_field(desktop) {
                let before = field_texts(desktop);
                let typed = format!("{}{text}", field.text());
                mirrored_text(desktop, typed.clone())?;
                return Ok((Some((name, before, typed)), Vec::new()));
            }
            if let Some(editor) = first_editor(native_window(desktop)?) {
                insert_text(editor, text)?;
                return Ok((None, Vec::new()));
            }
            let keystrokes = text
                .chars()
                .map(|character| Keystroke {
                    key: character.to_lowercase().to_string(),
                    key_char: Some(character.to_string()),
                    modifiers: Default::default(),
                })
                .collect::<Vec<_>>();
            Ok::<_, String>((None, keystrokes))
        })
        .map_err(|error| error.to_string())??;
    for keystroke in keystrokes {
        dispatch_key(keystroke, window, cx)?;
    }
    settle_frames(window, cx, 3).await;
    let Some((name, before, typed)) = mirrored else {
        return Ok(());
    };
    window
        .update(cx, |root, _, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            if let Some((other, _)) = field_texts(desktop)
                .into_iter()
                .find(|(other, value)| other != name && before.get(other) != Some(value))
            {
                return Err(format!("typed text reached the {other} field"));
            }
            let query = if name == "palette" {
                &desktop.palette.query
            } else {
                &desktop.screen_index.query
            };
            if *query != typed {
                return Err(format!("the {name} query is {query:?}, expected {typed:?}"));
            }
            Ok(())
        })
        .map_err(|error| error.to_string())?
}

async fn key(
    keys: &str,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let keystroke =
        Keystroke::parse_with_os(keys, OperatingSystem::Mac).map_err(|error| error.to_string())?;
    let unhandled = window
        .update(cx, |root, window, cx| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            let modifiers = keystroke.modifiers;
            let command = match keystroke.key.as_str() {
                "enter" if !modifiers.shift => Some(sel!(insertNewline:)),
                "escape" => Some(sel!(cancelOperation:)),
                "tab" if modifiers.shift => Some(sel!(insertBacktab:)),
                "tab" => Some(sel!(insertTab:)),
                "up" => Some(sel!(moveUp:)),
                "down" => Some(sel!(moveDown:)),
                "backspace" => Some(sel!(deleteBackward:)),
                _ => None,
            };
            if let Some((name, field)) = mirrored_field(desktop)
                && !modifiers.platform
                && !modifiers.control
            {
                let palette = name == "palette";
                let action = match keystroke.key.as_str() {
                    "enter" if palette => Action::PaletteKey(InputCommand::Enter),
                    "escape" if palette => Action::PaletteKey(InputCommand::Escape),
                    "up" if palette => Action::PaletteKey(InputCommand::Up),
                    "down" if palette => Action::PaletteKey(InputCommand::Down),
                    "home" if palette => Action::PaletteKey(InputCommand::Home),
                    "end" if palette => Action::PaletteKey(InputCommand::End),
                    "enter" => Action::ScreenIndex(screen_index::Action::JumpFirstMatch),
                    "escape" => Action::ScreenIndex(screen_index::Action::Close),
                    "tab" => Action::Traverse(modifiers.shift),
                    "backspace" => {
                        let mut text = field.text();
                        text.pop();
                        mirrored_text(desktop, text)?;
                        return Ok(None);
                    }
                    _ => return Ok(Some(keystroke.clone())),
                };
                desktop
                    .sender
                    .try_send(action)
                    .map_err(|error| error.to_string())?;
                return Ok(None);
            }
            match (
                first_editor(native_window(desktop)?),
                command.filter(|_| !modifiers.platform && !modifiers.control),
            ) {
                (Some(editor), Some(command)) => {
                    let _: () = unsafe { msg_send![editor, doCommandBySelector: command] };
                    Ok(None)
                }
                (None, Some(command)) => {
                    match mirrored_inputs(desktop)
                        .into_iter()
                        .find(|(_, field)| field.focus_handle(cx).is_focused(window))
                    {
                        Some((_, field)) => {
                            field.command_for_fixture(command);
                            Ok(None)
                        }
                        None => Ok(Some(keystroke.clone())),
                    }
                }
                _ => Ok::<_, String>(Some(keystroke.clone())),
            }
        })
        .map_err(|error| error.to_string())??;
    if let Some(keystroke) = unhandled {
        dispatch_key(keystroke, window, cx)?;
    }
    settle_frames(window, cx, 3).await;
    Ok(())
}

async fn runtime_read(
    context: &Context<'_>,
    op: &str,
    scope: Option<&str>,
    input: &Value,
) -> Result<String, String> {
    let origin = context.origin.clone();
    let name: &'static str = Box::leak(op.to_owned().into_boxed_str());
    let input = input.clone();
    let target = match scope.unwrap_or("machine") {
        "machine" => crate::workspace::machine(),
        "location" => crate::workspace::location_scope(context.project_dir),
        "session" => crate::workspace::session_scope(
            input["params"]["sessionID"]
                .as_str()
                .ok_or("a session read needs input.params.sessionID")?,
        ),
        other => return Err(format!("unknown scope `{other}`")),
    };
    let worker = std::thread::spawn(move || {
        compio::runtime::Runtime::new()
            .map_err(|error| error.to_string())?
            .block_on(async move {
                let acquired = NativeClientFactory::new()
                    .acquire(
                        &Endpoint::Explicit {
                            origin,
                            password: std::env::var("YCODING_PASSWORD").ok(),
                        },
                        Cancellation::default(),
                    )
                    .await
                    .map_err(|error| format!("{error:?}"))?;
                let workspace = crate::workspace::Workspace::default();
                workspace
                    .connect(1, acquired.client.clone())
                    .map_err(|error| error.to_string())?;
                let lease = workspace
                    .lease(Some(1), false)
                    .map_err(|error| error.to_string())?;
                let value = workspace
                    .read(&lease, name, target, input)
                    .await
                    .map_err(|error| error.to_string());
                workspace.disconnect();
                let _ = acquired.client.close().await;
                value.map(|value| value.to_string())
            })
    });
    worker
        .join()
        .map_err(|_| "the runtime read stopped".to_owned())?
}

async fn focus_composer(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
) -> Result<(), String> {
    let until = deadline.min(Instant::now() + Duration::from_secs(10));
    loop {
        let focused = window
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                if desktop.composer.is_native_first_responder() {
                    return Ok::<_, String>(true);
                }
                window.focus(&desktop.composer.focus_handle(cx), cx);
                Ok(false)
            })
            .map_err(|error| error.to_string())??;
        if focused {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err("the composer editor did not become first responder".into());
        }
        settle_frames(window, cx, 3).await;
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

fn until(context: &Context<'_>, secs: Option<u64>) -> Instant {
    context
        .deadline
        .min(Instant::now() + Duration::from_secs(secs.unwrap_or(20)))
}

pub(super) async fn resolve<'a>(
    step: &'a Step,
    main: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
) -> Result<(&'a Step, gpui::WindowHandle<Root>), String> {
    let Step::In { window, step } = step else {
        return Ok((step, main));
    };
    if window != "meeting" {
        return Err(format!(
            "unknown window `{window}`; only `meeting` can be named"
        ));
    }
    let until = deadline.min(Instant::now() + Duration::from_secs(10));
    loop {
        let found = main
            .update(cx, |root, _, _| {
                root.0.as_ref().and_then(|desktop| desktop.meeting_window)
            })
            .map_err(|error| error.to_string())?;
        if let Some(found) = found {
            return Ok((step, found));
        }
        if Instant::now() >= until {
            return Err("no meeting window is open".into());
        }
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

pub(super) async fn run(
    step: &Step,
    context: &Context<'_>,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(Value, Option<String>), String> {
    let deadline = context.deadline;
    let done = |value: Value| -> Result<(Value, Option<String>), String> { Ok((value, None)) };
    match step {
        Step::In { .. } => Err("a step names one window".into()),
        Step::Open { screen } => {
            let target = |name: &str| Target {
                name: Some(name.into()),
                prefix: true,
                ..Default::default()
            };
            let commands = one(&target("Commands"), window, cx, deadline).await?;
            press(&commands, MouseButton::Left, window, cx).await?;
            type_text("Screen index", window, cx).await?;
            key("enter", window, cx).await?;
            type_text(&format!("{screen:02}"), window, cx).await?;
            let row = Target {
                id: Some(format!("screen-index-jump-{screen}")),
                ..Default::default()
            };
            let row = one(&row, window, cx, deadline).await?;
            press(&row, MouseButton::Left, window, cx).await?;
            done(json!({"screen": screen}))
        }
        Step::Press { target, button } => {
            let node = one(target, window, cx, deadline).await?;
            let button = if button.as_deref() == Some("right") {
                MouseButton::Right
            } else {
                MouseButton::Left
            };
            press(&node, button, window, cx).await?;
            done(json!({"pressed": node.name}))
        }
        Step::Type {
            text,
            into,
            focused,
        } => {
            let mut field = None;
            if let Some(into) = into {
                let node = one(into, window, cx, deadline).await?;
                press(&node, MouseButton::Left, window, cx).await?;
                field = node.field;
            }
            if *focused {
                window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let editor = first_editor(native_window(desktop)?)
                            .ok_or("no text editor is first responder")?;
                        insert_text(editor, text)
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 3).await;
            } else if let Some((name, _)) = field {
                type_into(&name, text, window, cx).await?;
            } else {
                type_text(text, window, cx).await?;
            }
            done(json!({"typed": text.chars().count()}))
        }
        Step::Key { keys, times } => {
            for _ in 0..times.unwrap_or(1) {
                key(keys, window, cx).await?;
            }
            done(json!({"keys": keys}))
        }
        Step::Composer { text } => {
            focus_composer(window, cx, deadline).await?;
            let until = until(context, None);
            loop {
                let (typed, draft) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        Ok::<_, String>((desktop.composer.text(), desktop.draft.text().to_owned()))
                    })
                    .map_err(|error| error.to_string())??;
                if typed == *text && draft == *text {
                    return done(json!({"composer": typed}));
                }
                if Instant::now() >= until {
                    return Err(format!(
                        "the composer holds {typed:?} and the draft {draft:?}, expected {text:?}"
                    ));
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }
        Step::Return { shift } => {
            focus_composer(window, cx, deadline).await?;
            window
                .update(cx, |root, _, _| {
                    let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                    desktop.composer.return_for_fixture(*shift);
                    Ok::<_, String>(())
                })
                .map_err(|error| error.to_string())??;
            settle_frames(window, cx, 3).await;
            done(json!({"return": true, "shift": shift}))
        }
        Step::Scroll { target, dy } => {
            let node = one(target, window, cx, deadline).await?;
            let (x, y) = node.centre();
            let dy = *dy;
            dispatch_events(
                [PlatformInput::Scroll(ScrollEvent {
                    position: gpui::point(px(x), px(y)),
                    delta: ScrollDelta::Pixels(gpui::point(px(0.), px(dy))),
                    ..Default::default()
                })],
                window,
                cx,
            )?;
            settle_frames(window, cx, 3).await;
            done(json!({"scrolled": dy}))
        }
        Step::Choose { target, option } => {
            let node = one(target, window, cx, deadline).await?;
            press(&node, MouseButton::Left, window, cx).await?;
            let choice = one(option, window, cx, deadline).await?;
            press(&choice, MouseButton::Left, window, cx).await?;
            done(json!({"chose": choice.name}))
        }
        Step::Wait {
            text,
            absent,
            target,
            secs,
        } => {
            let until = until(context, *secs);
            loop {
                let all = nodes(window, cx).await?;
                let searched = match target {
                    Some(target) => find(&all, target)?,
                    None => all.clone(),
                };
                let present = searched
                    .iter()
                    .any(|node| node.name.contains(text) || node.value.contains(text));
                if present != *absent {
                    return done(json!({"text": text, "absent": absent}));
                }
                if Instant::now() >= until {
                    return Err(format!(
                        "text {text:?} is still {}; {}",
                        if *absent { "there" } else { "missing" },
                        names(&all)
                    ));
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }
        Step::Value {
            target,
            expect,
            secs,
        } => {
            let until = until(context, *secs);
            loop {
                let node = one(target, window, cx, deadline).await?;
                let read = |field: &str| match field {
                    "value" => Some(node.value.clone()),
                    "label" => Some(node.name.clone()),
                    "selected" => Some(node.selected.to_string()),
                    "toggled" => Some(match node.value.as_str() {
                        "1" => "True".to_owned(),
                        "0" => "False".to_owned(),
                        other => other.to_owned(),
                    }),
                    _ => None,
                };
                let actual = expect
                    .keys()
                    .map(|field| Some((field.clone(), read(field)?)))
                    .collect::<Option<std::collections::BTreeMap<_, _>>>()
                    .ok_or("expect takes value, label, selected or toggled")?;
                if &actual == expect {
                    return done(json!({"value": actual}));
                }
                if Instant::now() >= until {
                    return Err(format!("expected {expect:?}, the control has {actual:?}"));
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }
        Step::Read {
            op,
            scope,
            input,
            contains,
            absent,
            secs,
        } => {
            let until = until(context, *secs);
            loop {
                let read = runtime_read(context, op, scope.as_deref(), input).await;
                if let Ok(value) = &read
                    && contains.as_ref().is_none_or(|text| value.contains(text))
                    && absent.as_ref().is_none_or(|text| !value.contains(text))
                {
                    return done(json!({"op": op, "bytes": value.len()}));
                }
                if Instant::now() >= until {
                    let shown = read.map(|value| value.chars().take(600).collect::<String>());
                    return Err(format!("{op} did not match: {shown:?}"));
                }
                settle_frames(window, cx, 4).await;
            }
        }
        Step::Size { width, height } => {
            let (width, height) = (*width, *height);
            window
                .update(cx, |_, window, _| {
                    window.resize(size(px(width), px(height)))
                })
                .map_err(|error| error.to_string())?;
            settle_frames(window, cx, 6).await;
            done(json!({"width": width, "height": height}))
        }
        Step::Reconnect => {
            let before = window
                .update(cx, |root, window, cx| {
                    let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                    let before = desktop.state.connection.generation;
                    desktop.handle(Action::Intent(Intent::Disconnect), window, cx);
                    Ok::<_, String>(before)
                })
                .map_err(|error| error.to_string())??;
            wait_until(window, cx, deadline, "disconnect", |desktop, _, _| {
                Ok(desktop.state.connection.revision().is_none())
            })
            .await?;
            window
                .update(cx, |root, window, cx| {
                    let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                    desktop.handle(Action::Intent(Intent::RetryConnection), window, cx);
                    Ok::<_, String>(())
                })
                .map_err(|error| error.to_string())??;
            wait_for_connection_after(window, cx, deadline, before).await?;
            done(json!({"reconnected": true}))
        }
        Step::Picture { name } => {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                return Err("a picture name takes letters, digits, - and _".into());
            }
            settle_frames(window, cx, 3).await;
            Ok((json!({"picture": name}), Some(name.clone())))
        }
        Step::Signal { name, secs } => {
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            {
                return Err("a signal name takes letters, digits, - and _".into());
            }
            let ask = context.output.join(format!("signal-{name}.ask"));
            let answer = context.output.join(format!("signal-{name}.done"));
            std::fs::write(&ask, b"").map_err(|error| error.to_string())?;
            let until = until(context, *secs);
            while !answer.exists() {
                if Instant::now() >= until {
                    return Err(format!("signal `{name}` was not answered"));
                }
                settle_frames(window, cx, 2).await;
            }
            done(json!({"signal": name}))
        }
    }
}
