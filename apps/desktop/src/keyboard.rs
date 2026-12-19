use std::collections::BTreeMap;

use crate::slash::advertised_slash_commands;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Modifier {
    Primary,
    PrimaryShift,
    Control,
}

impl Modifier {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "primary" => Some(Self::Primary),
            "primary-shift" => Some(Self::PrimaryShift),
            "control" => Some(Self::Control),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Context {
    Global,
    Session,
    Page,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    pub key: String,
    pub modifier: Modifier,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shortcut {
    pub action: &'static str,
    pub label: &'static str,
    pub key: &'static str,
    pub modifier: Modifier,
    pub context: Context,
}

const fn shortcut(
    action: &'static str,
    label: &'static str,
    key: &'static str,
    modifier: Modifier,
    context: Context,
) -> Shortcut {
    Shortcut {
        action,
        label,
        key,
        modifier,
        context,
    }
}

pub const SHORTCUTS: [Shortcut; 16] = [
    shortcut(
        "palette",
        "Commands",
        "K",
        Modifier::Primary,
        Context::Global,
    ),
    shortcut("new", "New chat", "N", Modifier::Primary, Context::Global),
    shortcut(
        "settings",
        "Settings",
        ",",
        Modifier::Primary,
        Context::Global,
    ),
    shortcut(
        "find",
        "Find in conversation",
        "F",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "canvas",
        "Board view",
        "1",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "focus-sheet",
        "Focus view",
        "2",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "timeline",
        "Timeline view",
        "3",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "previous-view",
        "Previous view",
        "[",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "next-view",
        "Next view",
        "]",
        Modifier::Primary,
        Context::Session,
    ),
    shortcut(
        "variants",
        "Cycle reasoning effort",
        "T",
        Modifier::Control,
        Context::Page,
    ),
    shortcut(
        "parent",
        "Open parent Session",
        "ArrowUp",
        Modifier::Control,
        Context::Page,
    ),
    shortcut(
        "next-child",
        "Next subagent",
        "ArrowRight",
        Modifier::Control,
        Context::Page,
    ),
    shortcut(
        "previous-child",
        "Previous subagent",
        "ArrowLeft",
        Modifier::Control,
        Context::Page,
    ),
    shortcut(
        "sidebar",
        "Toggle Session switcher",
        "B",
        Modifier::PrimaryShift,
        Context::Page,
    ),
    shortcut(
        "companion",
        "Toggle Session companion",
        "J",
        Modifier::PrimaryShift,
        Context::Page,
    ),
    shortcut(
        "live-control",
        "Live control",
        "O",
        Modifier::PrimaryShift,
        Context::Session,
    ),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyboardAction {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub action: &'static str,
    pub binding: Binding,
    pub context: Context,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct KeyInput {
    pub key: String,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    pub repeat: bool,
    pub composing: bool,
    pub default_prevented: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Focus {
    pub editable: bool,
    pub modal: bool,
    pub palette: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Change {
    Reset,
    Unbind,
    Bind(Binding),
}

pub type Overrides = BTreeMap<&'static str, Option<Binding>>;

const ARROWS: [&str; 4] = ["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"];
const PUNCTUATION: [&str; 11] = [",", ".", "/", ";", "'", "[", "]", "\\", "`", "-", "="];
const MENU_CHORDS: [(&str, Option<&str>); 6] = [
    ("q", None),
    ("w", None),
    ("h", None),
    ("m", None),
    ("n", Some("new")),
    (",", Some("settings")),
];
const UNSUPPORTED_KEY: &str =
    "This key is not supported. Use a letter, digit, arrow or punctuation key.";

pub fn keyboard_actions() -> Vec<KeyboardAction> {
    std::iter::once(KeyboardAction {
        id: "palette",
        label: "Commands",
    })
    .chain(advertised_slash_commands().map(|command| {
        KeyboardAction {
            id: command.name,
            label: SHORTCUTS
                .iter()
                .find(|shortcut| shortcut.action == command.name)
                .map_or(command.description, |shortcut| shortcut.label),
        }
    }))
    .collect()
}

fn known(action: &str) -> Option<&'static str> {
    keyboard_actions()
        .into_iter()
        .find(|item| item.id == action)
        .map(|item| item.id)
}

fn label(action: &str) -> String {
    let name = keyboard_actions()
        .into_iter()
        .find(|item| item.id == action)
        .map_or(action, |item| item.label)
        .to_owned();
    if action == "palette" {
        name
    } else {
        format!("{name} (/{action})")
    }
}

fn context_for(action: &str) -> Context {
    if action == "palette" {
        return Context::Global;
    }
    SHORTCUTS
        .iter()
        .find(|shortcut| shortcut.action == action)
        .map_or(Context::Page, |shortcut| shortcut.context)
}

fn defaults() -> Vec<Entry> {
    SHORTCUTS
        .iter()
        .map(|shortcut| Entry {
            action: shortcut.action,
            binding: Binding {
                key: shortcut.key.into(),
                modifier: shortcut.modifier,
            },
            context: shortcut.context,
        })
        .chain(std::iter::once(Entry {
            action: "palette",
            binding: Binding {
                key: "P".into(),
                modifier: Modifier::Primary,
            },
            context: Context::Global,
        }))
        .collect()
}

fn chord(binding: &Binding) -> (String, bool) {
    (
        binding.key.to_lowercase(),
        binding.modifier == Modifier::PrimaryShift,
    )
}

fn matches(binding: &Binding, event: &KeyInput) -> bool {
    binding.key.to_lowercase() == event.key.to_lowercase()
        && match binding.modifier {
            Modifier::Control => event.ctrl && !event.shift,
            modifier => {
                (event.ctrl || event.meta) && event.shift == (modifier == Modifier::PrimaryShift)
            }
        }
}

pub fn is_standard_edit_shortcut(
    key: &str,
    meta: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> bool {
    if alt || (!meta && !ctrl) {
        return false;
    }
    let key = key.to_lowercase();
    if !shift && matches!(key.as_str(), "v" | "c" | "x" | "a" | "z") {
        return true;
    }
    if shift && key == "z" {
        return true;
    }
    !shift && ctrl && !meta && key == "y"
}

fn binding_problem(action: &str, binding: &Binding) -> Option<&'static str> {
    let key = binding.key.as_str();
    let mut chars = key.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    let letter = single.is_some_and(|ch| ch.is_ascii_uppercase());
    let digit = single.is_some_and(|ch| ch.is_ascii_digit());
    let arrow = ARROWS.contains(&key);
    if !letter && !digit && !arrow && !PUNCTUATION.contains(&key) {
        return Some(UNSUPPORTED_KEY);
    }
    let shift = binding.modifier == Modifier::PrimaryShift;
    if shift && !letter && !arrow {
        return Some(
            "Shift changes this key on many keyboard layouts. Use Shift only with letters and arrows.",
        );
    }
    if is_standard_edit_shortcut(key, false, true, false, shift)
        || binding.modifier != Modifier::Control
            && is_standard_edit_shortcut(key, true, false, false, shift)
    {
        return Some("This shortcut is reserved for text editing.");
    }
    let menu = key.to_lowercase();
    if !shift
        && MENU_CHORDS
            .iter()
            .any(|(chord, owner)| *chord == menu && *owner != Some(action))
    {
        return Some("This shortcut is reserved by the app menu.");
    }
    None
}

pub fn bindings(overrides: &Overrides) -> Vec<Entry> {
    let defaults = defaults();
    keyboard_actions()
        .into_iter()
        .flat_map(|item| match overrides.get(item.id) {
            None => defaults
                .iter()
                .filter(|entry| entry.action == item.id)
                .cloned()
                .collect(),
            Some(None) => Vec::new(),
            Some(Some(binding)) => vec![Entry {
                action: item.id,
                binding: binding.clone(),
                context: context_for(item.id),
            }],
        })
        .collect()
}

fn conflicts(overrides: &Overrides) -> Vec<&'static str> {
    let mut owners: Vec<((String, bool), Vec<&'static str>)> = Vec::new();
    for entry in bindings(overrides) {
        let key = chord(&entry.binding);
        match owners.iter_mut().find(|(owner, _)| *owner == key) {
            Some((_, actions)) => actions.push(entry.action),
            None => owners.push((key, vec![entry.action])),
        }
    }
    owners
        .into_iter()
        .filter(|(_, actions)| actions.iter().any(|action| *action != actions[0]))
        .flat_map(|(_, actions)| actions)
        .collect()
}

fn stored_binding(value: &serde_json::Value) -> Option<Binding> {
    let object = value.as_object()?;
    if object.len() != 2 {
        return None;
    }
    Some(Binding {
        key: object.get("key")?.as_str()?.to_owned(),
        modifier: Modifier::parse(object.get("modifier")?.as_str()?)?,
    })
}

pub fn parse_overrides(raw: Option<&str>) -> Overrides {
    let Some(raw) = raw.filter(|raw| raw.encode_utf16().count() <= 65_536) else {
        return Overrides::new();
    };
    let Ok(serde_json::Value::Object(parsed)) = serde_json::from_str(raw) else {
        return Overrides::new();
    };
    let mut value = Overrides::new();
    for (action, binding) in &parsed {
        let Some(action) = known(action) else {
            continue;
        };
        if binding.is_null() {
            value.insert(action, None);
        } else if let Some(binding) = stored_binding(binding)
            && binding_problem(action, &binding).is_none()
        {
            value.insert(action, Some(binding));
        }
    }
    loop {
        let clash = conflicts(&value);
        if clash.is_empty() {
            return value;
        }
        value.retain(|action, _| !clash.contains(action));
    }
}

pub fn apply_binding(value: &Overrides, action: &str, change: Change) -> Result<Overrides, String> {
    let Some(action) = known(action) else {
        return Err(format!("\"{action}\" is not a Desktop command."));
    };
    if let Change::Bind(binding) = &change
        && let Some(problem) = binding_problem(action, binding)
    {
        return Err(problem.into());
    }
    let mut next = value.clone();
    next.remove(action);
    match change {
        Change::Reset => {}
        Change::Unbind => {
            next.insert(action, None);
        }
        Change::Bind(binding) => {
            next.insert(action, Some(binding));
        }
    }
    let all = bindings(&next);
    let mine: Vec<_> = all
        .iter()
        .filter(|entry| entry.action == action)
        .map(|entry| chord(&entry.binding))
        .collect();
    if let Some(taken) = all
        .iter()
        .find(|entry| entry.action != action && mine.contains(&chord(&entry.binding)))
    {
        return Err(format!(
            "This shortcut is already assigned to {}. Change or unbind it first.",
            label(taken.action)
        ));
    }
    Ok(next)
}

pub fn binding_from_event(event: &KeyInput, mac: bool) -> Option<Result<Binding, &'static str>> {
    if ["Meta", "Control", "Shift", "Alt", "OS", "AltGraph"].contains(&event.key.as_str()) {
        return None;
    }
    let error = if event.alt {
        Some(if mac {
            "Option shortcuts are not supported."
        } else {
            "Alt shortcuts are not supported."
        })
    } else if event.ctrl && event.meta {
        Some("Use either ⌘ or Ctrl, not both.")
    } else if !event.ctrl && !event.meta {
        Some(if mac {
            "Shortcuts need ⌘ or Ctrl."
        } else {
            "Shortcuts need Ctrl."
        })
    } else if mac && event.ctrl && event.shift {
        Some("Use ⌘+Shift, or Ctrl without Shift.")
    } else {
        None
    };
    if let Some(error) = error {
        return Some(Err(error));
    }
    let key = if event.key.encode_utf16().count() == 1 {
        event.key.to_uppercase()
    } else {
        event.key.clone()
    };
    let mut chars = key.chars();
    let single = chars
        .next()
        .filter(|ch| chars.next().is_none() && (ch.is_ascii_uppercase() || ch.is_ascii_digit()));
    if single.is_none() && !ARROWS.contains(&key.as_str()) && !PUNCTUATION.contains(&key.as_str()) {
        return Some(Err(UNSUPPORTED_KEY));
    }
    let modifier = if mac && event.ctrl {
        Modifier::Control
    } else if event.shift {
        Modifier::PrimaryShift
    } else {
        Modifier::Primary
    };
    Some(Ok(Binding { key, modifier }))
}

pub fn desktop_shortcut(
    event: &KeyInput,
    focus: Focus,
    overrides: &Overrides,
) -> Option<&'static str> {
    if event.default_prevented
        || event.repeat
        || event.composing
        || event.alt
        || event.ctrl && event.meta
        || focus.modal && !focus.palette
    {
        return None;
    }
    if event.ctrl
        && !event.shift
        && event.key.eq_ignore_ascii_case("p")
        && (focus.editable || focus.palette)
        && !overrides.contains_key("palette")
    {
        return None;
    }
    let all = bindings(overrides);
    if all.iter().any(|entry| {
        entry.action == "palette"
            && entry.context == Context::Global
            && matches(&entry.binding, event)
    }) {
        return Some("palette");
    }
    if focus.palette {
        return None;
    }
    all.iter()
        .find(|entry| {
            (entry.context != Context::Page || !focus.editable) && matches(&entry.binding, event)
        })
        .map(|entry| entry.action)
}

pub fn plain_shortcut(event: &KeyInput, focus: Focus, available: bool) -> Option<&'static str> {
    if !available
        || focus.editable
        || focus.modal
        || focus.palette
        || event.default_prevented
        || event.repeat
        || event.composing
        || event.ctrl
        || event.meta
        || event.alt
        || event.shift
    {
        return None;
    }
    match event.key.as_str() {
        "1" => Some("canvas"),
        "2" => Some("focus-sheet"),
        "3" => Some("timeline"),
        "/" => Some("focus-composer"),
        _ => None,
    }
}

pub fn shortcut_label(binding: &Binding, mac: bool) -> String {
    let primary = match binding.modifier {
        Modifier::Control => "Ctrl",
        _ if mac => "⌘",
        _ => "Ctrl",
    };
    let shift = if binding.modifier == Modifier::PrimaryShift {
        "+Shift"
    } else {
        ""
    };
    format!("{primary}{shift}+{}", binding.key)
}

pub fn event_input(characters: &str, flags: usize, repeat: bool, composing: bool) -> KeyInput {
    let key = match characters {
        "\u{f700}" => "ArrowUp",
        "\u{f701}" => "ArrowDown",
        "\u{f702}" => "ArrowLeft",
        "\u{f703}" => "ArrowRight",
        "\u{1b}" => "Escape",
        "\r" | "\u{3}" => "Enter",
        "\t" | "\u{19}" => "Tab",
        other => other,
    };
    KeyInput {
        key: key.into(),
        shift: flags & (1 << 17) != 0,
        ctrl: flags & (1 << 18) != 0,
        alt: flags & (1 << 19) != 0,
        meta: flags & (1 << 20) != 0,
        repeat,
        composing,
        default_prevented: false,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn plain_escape(composing: bool, modifiers: [bool; 4]) -> bool {
    !composing && !modifiers.into_iter().any(|pressed| pressed)
}

#[cfg(test)]
#[test]
fn plain_escape_preserves_modified_and_composing_events() {
    assert!(plain_escape(false, [false; 4]));
    assert!(!plain_escape(true, [false; 4]));
    for modifier in 0..4 {
        let mut modifiers = [false; 4];
        modifiers[modifier] = true;
        assert!(!plain_escape(false, modifiers));
    }
}
