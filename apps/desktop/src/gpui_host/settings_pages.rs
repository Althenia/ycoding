use super::*;
use presentation::ShellPalette;

const SEARCH: &str = "settings-search";
const MATCH: usize = usize::MAX;
pub(super) const CLEAR: usize = usize::MAX - 1;

#[derive(Debug, Eq, PartialEq)]
struct SearchItem {
    page_id: usize,
    label: &'static str,
    detail: &'static str,
}

const SEARCH_ITEMS: &[SearchItem] = &[
    SearchItem {
        page_id: 49,
        label: "Theme",
        detail: "color scheme dark light system follow your device",
    },
    SearchItem {
        page_id: 49,
        label: "Accent color",
        detail: "mint sky iris rose amber selected controls links highlights",
    },
    SearchItem {
        page_id: 49,
        label: "Density",
        detail: "interface comfortable compact spacing settings lists",
    },
    SearchItem {
        page_id: 49,
        label: "Text size",
        detail: "interface small default large conversation",
    },
    SearchItem {
        page_id: 49,
        label: "Animations",
        detail: "interface transitions glow motion effects",
    },
    SearchItem {
        page_id: 49,
        label: "Panel position",
        detail: "side panel left right dock conversation",
    },
    SearchItem {
        page_id: 49,
        label: "Open at launch",
        detail: "side panel startup dock",
    },
    SearchItem {
        page_id: 49,
        label: "Additional color schemes",
        detail: "one dark high contrast appearance",
    },
    SearchItem {
        page_id: 50,
        label: "Autonomy",
        detail: "session defaults continue working between steps",
    },
    SearchItem {
        page_id: 50,
        label: "Sandbox",
        detail: "protected isolate commands host",
    },
    SearchItem {
        page_id: 50,
        label: "Session goal",
        detail: "update current objective",
    },
    SearchItem {
        page_id: 50,
        label: "Defer unresolved decisions",
        detail: "keep ordinary decisions review session",
    },
    SearchItem {
        page_id: 50,
        label: "Tool calls",
        detail: "conversation grouped separate activity transcript",
    },
    SearchItem {
        page_id: 50,
        label: "Collapse long pastes",
        detail: "5 lines 10 lines 25 lines never editable",
    },
    SearchItem {
        page_id: 50,
        label: "Model & reasoning",
        detail: "variant link",
    },
    SearchItem {
        page_id: 50,
        label: "Workspaces",
        detail: "working directory location project",
    },
    SearchItem {
        page_id: 50,
        label: "Thinking",
        detail: "reasoning show hide transcript",
    },
    SearchItem {
        page_id: 51,
        label: "Enable attention",
        detail: "questions finishes errors waiting",
    },
    SearchItem {
        page_id: 51,
        label: "Needs your input",
        detail: "attention focus questions decisions waiting",
    },
    SearchItem {
        page_id: 51,
        label: "Task complete",
        detail: "attention finish",
    },
    SearchItem {
        page_id: 51,
        label: "Task failed",
        detail: "attention errors",
    },
    SearchItem {
        page_id: 51,
        label: "Attention sound",
        detail: "delivery audio cue volume",
    },
    SearchItem {
        page_id: 51,
        label: "Audio cue",
        detail: "event glass felt alert sounds",
    },
    SearchItem {
        page_id: 51,
        label: "Notification access",
        detail: "macOS permissions system settings check access",
    },
    SearchItem {
        page_id: 51,
        label: "Sound volume",
        detail: "playback level 0 25 50 75 100",
    },
    SearchItem {
        page_id: 51,
        label: "System alerts",
        detail: "delivery push notifications outside ycoding",
    },
    SearchItem {
        page_id: 51,
        label: "Notification content",
        detail: "external status only session title and status lock screen",
    },
    SearchItem {
        page_id: 51,
        label: "Voice & audio",
        detail: "voice chat and Live Control alert sounds",
    },
    SearchItem {
        page_id: 52,
        label: "Record shortcut",
        detail: "edit binding stop recording",
    },
    SearchItem {
        page_id: 52,
        label: "Unbind",
        detail: "remove shortcut binding",
    },
    SearchItem {
        page_id: 52,
        label: "Use default",
        detail: "reset all shortcuts",
    },
    SearchItem {
        page_id: 52,
        label: "Commands",
        detail: "workspace shortcut binding keys",
    },
    SearchItem {
        page_id: 52,
        label: "New session",
        detail: "workspace shortcut binding keys",
    },
    SearchItem {
        page_id: 52,
        label: "Settings",
        detail: "workspace shortcut binding keys",
    },
    SearchItem {
        page_id: 52,
        label: "Focus view",
        detail: "workspace shortcut binding keys",
    },
    SearchItem {
        page_id: 52,
        label: "Stop immediately",
        detail: "live control esc reserved interrupting",
    },
    SearchItem {
        page_id: 53,
        label: "Start view",
        detail: "workspace conversation office default",
    },
    SearchItem {
        page_id: 53,
        label: "Character labels",
        detail: "office label",
    },
    SearchItem {
        page_id: 53,
        label: "Follow selected character",
        detail: "office tracking",
    },
    SearchItem {
        page_id: 53,
        label: "Speech bubbles",
        detail: "office status completed text",
    },
    SearchItem {
        page_id: 53,
        label: "Rendering quality",
        detail: "office performance standard battery saver",
    },
    SearchItem {
        page_id: 53,
        label: "Open Office floor",
        detail: "live activity floor",
    },
    SearchItem {
        page_id: 54,
        label: "Providers & accounts",
        detail: "configured providers accounts models",
    },
    SearchItem {
        page_id: 54,
        label: "Default model",
        detail: "conversation auto openai gemini claude local custom",
    },
    SearchItem {
        page_id: 54,
        label: "Reasoning",
        detail: "effort low medium high variant",
    },
    SearchItem {
        page_id: 54,
        label: "Provider profile",
        detail: "personal studio requests",
    },
    SearchItem {
        page_id: 54,
        label: "Refresh provider quotas",
        detail: "usage 1 minute 5 minutes 10 minutes 30 minutes background",
    },
    SearchItem {
        page_id: 54,
        label: "Usage & limits",
        detail: "spend provider quotas",
    },
    SearchItem {
        page_id: 55,
        label: "Default agent",
        detail: "architect builder reviewer",
    },
    SearchItem {
        page_id: 55,
        label: "Skill activation",
        detail: "manual automatic",
    },
    SearchItem {
        page_id: 55,
        label: "Project memory",
        detail: "include relevant notes next turn",
    },
    SearchItem {
        page_id: 55,
        label: "Active skills",
        detail: "session skills conflicts loaded catalog",
    },
    SearchItem {
        page_id: 55,
        label: "Team tree",
        detail: "trace agent running processes",
    },
    SearchItem {
        page_id: 55,
        label: "Workspace",
        detail: "autonomy sandbox session goal",
    },
    SearchItem {
        page_id: 56,
        label: "Voice preview",
        detail: "current voice audition",
    },
    SearchItem {
        page_id: 56,
        label: "Choose a voice",
        detail: "gemini live openai realtime voice lab",
    },
    SearchItem {
        page_id: 56,
        label: "Persona",
        detail: "voice chat live control direct guide coach",
    },
    SearchItem {
        page_id: 56,
        label: "Sounds",
        detail: "tone start pause end cues glass felt off",
    },
    SearchItem {
        page_id: 56,
        label: "Output device",
        detail: "system audio route",
    },
    SearchItem {
        page_id: 57,
        label: "Audio source",
        detail: "recording defaults system audio meet tab",
    },
    SearchItem {
        page_id: 57,
        label: "Include my microphone",
        detail: "recording defaults micro",
    },
    SearchItem {
        page_id: 57,
        label: "Transcript language",
        detail: "english thai transcription",
    },
    SearchItem {
        page_id: 57,
        label: "Follow latest speech",
        detail: "recording defaults follow",
    },
    SearchItem {
        page_id: 57,
        label: "Meetings",
        detail: "history start reopen recap",
    },
    SearchItem {
        page_id: 58,
        label: "Pill position",
        detail: "control pill recenter top center custom mac setup",
    },
    SearchItem {
        page_id: 58,
        label: "Pause when I take over",
        detail: "takeover stop automated input typing",
    },
    SearchItem {
        page_id: 58,
        label: "Screen highlights",
        detail: "annotations show where ycoding working",
    },
    SearchItem {
        page_id: 58,
        label: "System access",
        detail: "accessibility screen capture microphone browser",
    },
    SearchItem {
        page_id: 58,
        label: "Stop immediately",
        detail: "reserved interrupting control esc",
    },
    SearchItem {
        page_id: 58,
        label: "Browser targets",
        detail: "chrome mac access",
    },
    SearchItem {
        page_id: 58,
        label: "Open Live Control",
        detail: "move pill draw editor",
    },
    SearchItem {
        page_id: 59,
        label: "Active machine",
        detail: "connection host endpoint",
    },
    SearchItem {
        page_id: 59,
        label: "Backend",
        detail: "shared own dedicated runtime",
    },
    SearchItem {
        page_id: 59,
        label: "Keep machine awake",
        detail: "wake connected",
    },
    SearchItem {
        page_id: 59,
        label: "Remote access",
        detail: "pairing other devices",
    },
    SearchItem {
        page_id: 59,
        label: "Remote & pairing",
        detail: "paired devices register revoke",
    },
    SearchItem {
        page_id: 59,
        label: "Shared backend endpoint",
        detail: "connect disconnect discovery",
    },
    SearchItem {
        page_id: 60,
        label: "Plugins",
        detail: "connections expose tools enabled",
    },
    SearchItem {
        page_id: 60,
        label: "MCP servers",
        detail: "connections allow configured servers",
    },
    SearchItem {
        page_id: 60,
        label: "Dots",
        detail: "connections personal assistants workspace",
    },
    SearchItem {
        page_id: 60,
        label: "Browser profile",
        detail: "isolated current",
    },
    SearchItem {
        page_id: 60,
        label: "Saved permissions",
        detail: "review access device",
    },
    SearchItem {
        page_id: 61,
        label: "Accessibility",
        detail: "mac keyboard pointer control grants consent",
    },
    SearchItem {
        page_id: 61,
        label: "Screen & system audio",
        detail: "mac visual context capture grants consent",
    },
    SearchItem {
        page_id: 61,
        label: "Microphone",
        detail: "mac voice chat meeting audio grants consent",
    },
    SearchItem {
        page_id: 61,
        label: "Save local measurements",
        detail: "data telemetry timing without prompts replies",
    },
    SearchItem {
        page_id: 61,
        label: "Saved permissions",
        detail: "rules remembered workspace",
    },
    SearchItem {
        page_id: 61,
        label: "Diagnostics",
        detail: "connection latency details",
    },
    SearchItem {
        page_id: 61,
        label: "Manage browser access",
        detail: "browser permissions",
    },
    SearchItem {
        page_id: 62,
        label: "Check for updates",
        detail: "application releases automatically",
    },
    SearchItem {
        page_id: 62,
        label: "App mode",
        detail: "application mode runtime",
    },
    SearchItem {
        page_id: 62,
        label: "Machine status",
        detail: "connection background runtime",
    },
    SearchItem {
        page_id: 62,
        label: "Updates",
        detail: "relaunch release",
    },
    SearchItem {
        page_id: 62,
        label: "Operational monitoring",
        detail: "health monitoring",
    },
    SearchItem {
        page_id: 62,
        label: "Show connection details",
        detail: "diagnostics latency transport monitoring",
    },
    SearchItem {
        page_id: 62,
        label: "Latency report",
        detail: "diagnostics provider connection",
    },
    SearchItem {
        page_id: 62,
        label: "Privacy & permissions",
        detail: "diagnostic data storage",
    },
    SearchItem {
        page_id: 63,
        label: "Profile",
        detail: "personal studio",
    },
    SearchItem {
        page_id: 63,
        label: "Registered devices",
        detail: "paired mac windows account",
    },
    SearchItem {
        page_id: 63,
        label: "Machine & pairing",
        detail: "choose machine remote pairing",
    },
    SearchItem {
        page_id: 63,
        label: "Remote & pairing",
        detail: "offline revoked devices",
    },
];

fn category_group(id: usize) -> Option<&'static str> {
    match id {
        49 => Some("Preferences"),
        54 => Some("Intelligence"),
        59 => Some("System"),
        101 => Some("Management"),
        _ => None,
    }
}

pub(super) const PREF_TOGGLE_WIDTH: f32 = 40.;
pub(super) const PREF_TOGGLE_HEIGHT: f32 = 23.;
pub(super) const PREF_TOGGLE_THUMB: f32 = 16.;
pub(super) const PREF_ROW_MIN_HEIGHT: f32 = 70.;
pub(super) const PREF_ROW_COMPACT_MIN_HEIGHT: f32 = 54.;
pub(super) const PREF_SEGMENT_HEIGHT: f32 = 37.;
pub(super) const PREF_VOLUME_PRESETS: [u8; 5] = [0, 25, 50, 75, 100];

pub(super) fn is_flat_settings_page(id: usize) -> bool {
    (49..=55).contains(&id) || (59..=63).contains(&id)
}

pub(super) fn category_icon(id: usize) -> icons::Icon {
    match id {
        49 => icons::Icon::Sun,
        50 => icons::Icon::Inspector,
        51 => icons::Icon::Activity,
        52 => icons::Icon::Terminal,
        53 => icons::Icon::Grid,
        54 => icons::Icon::Gauge,
        55 => icons::Icon::Bot,
        56 => icons::Icon::Microphone,
        57 => icons::Icon::Chart,
        58 => icons::Icon::Hand,
        59 => icons::Icon::Sessions,
        60 => icons::Icon::Plus,
        61 => icons::Icon::Pin,
        62 => icons::Icon::Sliders,
        _ => management_console::Page::from_screen(id)
            .map_or(icons::Icon::People, |page| page.icon()),
    }
}

fn matches_query(haystack: &str, query: &str) -> bool {
    let lower = haystack.to_lowercase();
    query
        .trim()
        .to_lowercase()
        .split_whitespace()
        .all(|word| lower.contains(word))
}

const MAX_SAVED_SCROLL_ENTRIES: usize = 64;

#[derive(Default)]
struct SettingsNavState {
    scroll_offsets: HashMap<(gpui::WindowId, usize), gpui::Point<gpui::Pixels>>,
}

impl gpui::Global for SettingsNavState {}

fn store_scroll_offset<W: Eq + std::hash::Hash + Copy>(
    offsets: &mut HashMap<(W, usize), gpui::Point<gpui::Pixels>>,
    window_id: W,
    page_id: usize,
    offset: gpui::Point<gpui::Pixels>,
) {
    let key = (window_id, page_id);
    if !offsets.contains_key(&key) && offsets.len() >= MAX_SAVED_SCROLL_ENTRIES {
        offsets.retain(|(id, _), _| *id == window_id);
        if offsets.len() >= MAX_SAVED_SCROLL_ENTRIES {
            offsets.clear();
        }
    }
    offsets.insert(key, offset);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ClearOutcome {
    ClearQuery,
    CloseList,
    FocusBody,
}

fn clear_outcome(query: &str, list_open: bool) -> ClearOutcome {
    if !query.is_empty() {
        ClearOutcome::ClearQuery
    } else if list_open {
        ClearOutcome::CloseList
    } else {
        ClearOutcome::FocusBody
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SearchResult {
    Category(&'static screen_index::ScreenEntry),
    Item(&'static SearchItem),
}

impl SearchResult {
    fn page_id(self) -> usize {
        match self {
            Self::Category(entry) => entry.id,
            Self::Item(item) => item.page_id,
        }
    }
}

fn navigation_pages() -> impl Iterator<Item = &'static screen_index::ScreenEntry> {
    (49..=63).chain(101..=111).filter_map(screen_index::entry)
}

fn search_results(query: &str) -> Vec<SearchResult> {
    let search = query.trim();
    if search.is_empty() {
        return Vec::new();
    }
    let mut pages = navigation_pages()
        .filter(|entry| matches_query(entry.label, search))
        .collect::<Vec<_>>();
    pages.sort_by_key(|entry| !entry.label.eq_ignore_ascii_case(search));
    let mut results = pages
        .into_iter()
        .map(SearchResult::Category)
        .collect::<Vec<_>>();
    for item in search_hits(search) {
        results.push(SearchResult::Item(item));
    }
    results
}

fn search_hits(query: &str) -> Vec<&'static SearchItem> {
    let search = query.trim().to_lowercase();
    if search.is_empty() {
        return Vec::new();
    }
    SEARCH_ITEMS
        .iter()
        .filter(|item| {
            let category = screen_index::entry(item.page_id).map_or("", |entry| entry.label);
            matches_query(
                &format!("{category} {} {}", item.label, item.detail),
                &search,
            )
        })
        .collect()
}

fn first_match_page(query: &str) -> Option<usize> {
    search_results(query)
        .first()
        .copied()
        .map(SearchResult::page_id)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AppearanceMetrics {
    theme_gap: f32,
    theme_aspect: f32,
    theme_radius: f32,
    theme_caption_gap: f32,
    theme_label_size: f32,
    swatch_size: f32,
    swatch_gap: f32,
    seg_min_width: f32,
    seg_height: f32,
}

fn appearance_metrics(width: f32) -> AppearanceMetrics {
    let width = if width > 0. { width } else { 1363. };
    if width <= 760. {
        AppearanceMetrics {
            theme_gap: 14.,
            theme_aspect: 1.4,
            theme_radius: 9.,
            theme_caption_gap: 5.,
            theme_label_size: 14.,
            swatch_size: 22.,
            swatch_gap: 10.,
            seg_min_width: 186.,
            seg_height: 40.,
        }
    } else if width <= 1000. {
        AppearanceMetrics {
            theme_gap: 14.,
            theme_aspect: 1.82,
            theme_radius: 14.,
            theme_caption_gap: 9.,
            theme_label_size: 15.,
            swatch_size: 24.,
            swatch_gap: 9.,
            seg_min_width: 166.,
            seg_height: PREF_SEGMENT_HEIGHT,
        }
    } else {
        AppearanceMetrics {
            theme_gap: 17.,
            theme_aspect: 1.82,
            theme_radius: 14.,
            theme_caption_gap: 9.,
            theme_label_size: 15.,
            swatch_size: 24.,
            swatch_gap: 12.,
            seg_min_width: 230.,
            seg_height: PREF_SEGMENT_HEIGHT,
        }
    }
}

fn is_dark_canvas(palette: ShellPalette) -> bool {
    let r = (palette.canvas >> 16) & 0xff;
    let g = (palette.canvas >> 8) & 0xff;
    let b = palette.canvas & 0xff;
    r * 299 + g * 587 + b * 114 < 128_000
}

pub(super) fn chevron_right(dimension: f32, color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let scale = dimension / 16.;
            let p = |x: f32, y: f32| origin + gpui::point(px(x * scale), px(y * scale));
            let mut path = gpui::PathBuilder::stroke(px(1.5 * scale.max(0.75)));
            path.move_to(p(6., 3.5));
            path.line_to(p(10.5, 8.));
            path.line_to(p(6., 12.5));
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .flex_none()
    .size(px(dimension))
}

pub(super) fn pref_heading(
    label: &'static str,
    first: bool,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    div()
        .id(gpui::SharedString::from(format!("pref-heading-{label}")))
        .role(gpui::Role::Heading)
        .aria_label(label)
        .mt(px(if first { 4. } else { 30. }))
        .mb(px(10.))
        .text_size(px(18.))
        .line_height(px(26.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(rgb(palette.ink))
        .child(label)
}

pub(super) fn pref_row(
    label: impl Into<gpui::SharedString>,
    hint: impl Into<gpui::SharedString>,
    compact: bool,
    palette: ShellPalette,
    control: impl IntoElement,
) -> Div {
    let label = label.into();
    let hint = hint.into();
    let mut copy = column().flex_1().min_w(px(136.)).gap(px(4.)).child(
        div()
            .text_size(px(16.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(palette.ink))
            .child(super::panels::spoken(
                gpui::Role::Label,
                label.clone(),
                label,
            )),
    );
    if !hint.is_empty() {
        copy = copy.child(
            div()
                .text_color(rgb(palette.secondary_ink))
                .text_size(px(14.))
                .child(super::panels::spoken(gpui::Role::Label, hint.clone(), hint)),
        );
    }
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(22.))
        .w_full()
        .min_h(px(if compact {
            PREF_ROW_COMPACT_MIN_HEIGHT
        } else {
            PREF_ROW_MIN_HEIGHT
        }))
        .border_t_1()
        .border_color(rgb(palette.divider))
        .py(px(if compact { 10. } else { 16. }))
        .child(copy)
        .child(control)
}

pub(super) fn pref_segmented_group(
    id: &'static str,
    role: Role,
    aria_label: &'static str,
    min_width: f32,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .scene_probe(id)
        .role(role)
        .aria_label(aria_label)
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .min_w(px(min_width))
        .h(px(PREF_SEGMENT_HEIGHT))
        .rounded(px(10.))
        .bg(rgb(palette.chrome))
        .border_1()
        .border_color(rgb(palette.divider))
}

pub(super) fn pref_segment_button(
    button: gpui::Stateful<Div>,
    selected: bool,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    button
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(0.))
        .h(px(29.))
        .px(px(10.))
        .rounded(px(7.))
        .text_size(px(14.))
        .whitespace_nowrap()
        .font_weight(if selected {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(rgb(if selected {
            palette.ink
        } else {
            palette.secondary_ink
        }))
        .bg(if selected {
            rgb(palette.recess).into()
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if selected {
            rgb(palette.divider).into()
        } else {
            gpui::transparent_black()
        })
        .shadow(Vec::new())
}

pub(super) fn pref_toggle_button(
    id: String,
    label: String,
    on: bool,
    enabled: bool,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> gpui::Stateful<Div> {
    let thumb = div()
        .size(px(PREF_TOGGLE_THUMB))
        .rounded_full()
        .bg(rgb(if on { palette.on_accent } else { palette.ink }));
    if enabled {
        gpui_view::action_button_with_body(id, thumb, label, Some(on), activate)
            .role(Role::Switch)
            .flex()
            .items_center()
            .w(px(PREF_TOGGLE_WIDTH))
            .h(px(PREF_TOGGLE_HEIGHT))
            .px(px(3.))
            .py_0()
            .rounded_full()
            .bg(rgb(if on {
                palette.accent_solid
            } else {
                palette.divider
            }))
            .border_1()
            .border_color(rgb(if on {
                palette.accent_solid
            } else {
                palette.field_edge
            }))
            .shadow(Vec::new())
            .when(on, |switch| switch.justify_end())
            .hover(move |style| {
                style.bg(rgb(if on {
                    palette.accent_solid_hover
                } else {
                    palette.hover
                }))
            })
    } else {
        let disabled_id = format!("disabled-{id}");
        div()
            .id(disabled_id.clone())
            .debug_selector(move || disabled_id.clone())
            .scene_probe(&format!("disabled-{id}"))
            .role(Role::Switch)
            .aria_label(format!("{label}, unavailable"))
            .flex()
            .items_center()
            .w(px(PREF_TOGGLE_WIDTH))
            .h(px(PREF_TOGGLE_HEIGHT))
            .px(px(3.))
            .rounded_full()
            .bg(rgb(if on {
                palette.accent_solid
            } else {
                palette.divider
            }))
            .border_1()
            .border_color(rgb(if on {
                palette.accent_solid
            } else {
                palette.field_edge
            }))
            .opacity(0.55)
            .when(on, |switch| switch.justify_end())
            .child(thumb)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn pref_switch_row(
    id: String,
    label: &'static str,
    hint: impl Into<gpui::SharedString>,
    on: bool,
    enabled: bool,
    compact: bool,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> Div {
    pref_row(
        label,
        hint,
        compact,
        palette,
        pref_toggle_button(id, label.to_owned(), on, enabled, palette, activate).into_any_element(),
    )
}

pub(super) fn pref_option_button(
    button: gpui::Stateful<Div>,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    button
        .min_h(px(36.))
        .px(px(12.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .text_size(px(14.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(palette.ink))
        .shadow(Vec::new())
        .hover(move |style| style.border_color(rgb(palette.secondary_ink)))
}

pub(super) fn pref_plain_link(
    id: String,
    text: String,
    label: String,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> gpui::Stateful<Div> {
    gpui_view::action_button_with_body(
        id,
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(text)
            .child(chevron_right(16., palette.current_ink)),
        label,
        None,
        activate,
    )
    .min_h(px(36.))
    .px(px(10.))
    .py(px(6.))
    .rounded(px(8.))
    .bg(gpui::transparent_black())
    .text_size(px(14.))
    .font_weight(gpui::FontWeight::SEMIBOLD)
    .text_color(rgb(palette.current_ink))
    .shadow(Vec::new())
    .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
}

pub(super) fn pref_link_row(
    id: String,
    label: &'static str,
    hint: impl Into<gpui::SharedString>,
    action_label: &'static str,
    compact: bool,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> Div {
    pref_row(
        label,
        hint,
        compact,
        palette,
        gpui_view::action_button_with_body(
            id,
            chevron_right(16., palette.current_ink),
            action_label.to_owned(),
            None,
            activate,
        )
        .px(px(11.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(gpui::transparent_black())
        .shadow(Vec::new())
        .hover(move |style| style.bg(rgb(palette.hover))),
    )
}

pub(super) fn pref_header_action(
    id: String,
    label: &'static str,
    icon: Option<icons::Icon>,
    palette: ShellPalette,
    activate: Rc<dyn Fn()>,
) -> gpui::Stateful<Div> {
    let mut body = div().flex().items_center().gap(px(6.));
    if let Some(icon) = icon {
        body = body.child(icons::icon(icon, 15., palette.secondary_ink));
    }
    body = body.child(label);
    gpui_view::action_button_with_body(id, body, label.to_owned(), None, activate)
        .min_h(px(36.))
        .px(px(11.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(gpui::transparent_black())
        .text_size(px(14.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(palette.secondary_ink))
        .shadow(Vec::new())
        .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
}

type PrefChoice = (String, String, bool, Rc<dyn Fn()>);

fn disclosure(id: String, label: String, open: gpui::Entity<bool>) -> gpui::Stateful<Div> {
    let selector = id.clone();
    let keyboard = open.clone();
    let assistive = open.clone();
    let toggle = |open: &gpui::Entity<bool>, cx: &mut App| {
        open.update(cx, |open, cx| {
            *open = !*open;
            cx.notify();
        });
    };
    div()
        .id(gpui::SharedString::from(id.clone()))
        .debug_selector(move || selector.clone())
        .scene_probe(&id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
            toggle(&assistive, cx);
        })
        .on_key_down(move |event, _, cx| {
            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                toggle(&keyboard, cx);
                cx.stop_propagation();
            }
        })
        .on_click(move |event, _, cx| {
            if !event.is_keyboard() {
                toggle(&open, cx);
            }
            cx.stop_propagation();
        })
}

#[derive(gpui::IntoElement)]
pub(super) struct PrefMenu {
    id: String,
    name: &'static str,
    current: String,
    choices: Vec<PrefChoice>,
    palette: ShellPalette,
}

impl PrefMenu {
    pub(super) fn new(
        id: impl Into<String>,
        name: &'static str,
        current: impl Into<String>,
        choices: Vec<PrefChoice>,
        palette: ShellPalette,
    ) -> Self {
        Self {
            id: id.into(),
            name,
            current: current.into(),
            choices,
            palette,
        }
    }
}

impl gpui::RenderOnce for PrefMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            name,
            current,
            choices,
            palette,
        } = self;
        let open = window.use_keyed_state(gpui::SharedString::from(id.clone()), cx, |_, _| false);
        let trigger = disclosure(id.clone(), format!("{name}: {current}"), open.clone())
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(36.))
            .px(px(12.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.sheet))
            .text_size(px(14.))
            .text_color(rgb(palette.ink))
            .child(current)
            .child("\u{25be}");
        let list = (*open.read(cx)).then(|| {
            let mut list = div()
                .absolute()
                .top(px(40.))
                .right_0()
                .flex()
                .flex_col()
                .min_w(px(180.))
                .p(px(4.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet))
                .occlude();
            for (choice_id, label, selected, activate) in choices {
                let open = open.clone();
                let keyboard = activate.clone();
                let keyboard_open = open.clone();
                let selector = choice_id.clone();
                list = list.child(
                    div()
                        .id(gpui::SharedString::from(choice_id))
                        .debug_selector(move || selector.clone())
                        .role(gpui::Role::MenuItem)
                        .aria_label(label.clone())
                        .aria_selected(selected)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .text_size(px(14.))
                        .text_color(rgb(palette.ink))
                        .when(selected, |item| item.bg(rgb(palette.current)))
                        .hover(move |style| style.bg(rgb(palette.hover)))
                        .on_key_down(move |event, _, cx| {
                            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                                keyboard();
                                keyboard_open.update(cx, |open, cx| {
                                    *open = false;
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }
                        })
                        .on_click(move |event, _, cx| {
                            if !event.is_keyboard() {
                                activate();
                                open.update(cx, |open, cx| {
                                    *open = false;
                                    cx.notify();
                                });
                            }
                            cx.stop_propagation();
                        })
                        .child(label),
                );
            }
            gpui::deferred(list).with_priority(1)
        });
        div().relative().child(trigger).children(list)
    }
}

#[derive(gpui::IntoElement)]
pub(super) struct PrefMore {
    id: &'static str,
    label: &'static str,
    content: Vec<gpui::AnyElement>,
    palette: ShellPalette,
}

impl PrefMore {
    pub(super) fn new(
        id: &'static str,
        content: Vec<gpui::AnyElement>,
        palette: ShellPalette,
    ) -> Self {
        Self {
            id,
            label: "More",
            content,
            palette,
        }
    }

    pub(super) fn labelled(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }
}

impl gpui::RenderOnce for PrefMore {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            label,
            content,
            palette,
        } = self;
        let open = window.use_keyed_state(id, cx, |_, _| false);
        let shown = *open.read(cx);
        div()
            .flex()
            .flex_col()
            .w_full()
            .child(
                disclosure(id.to_owned(), label.to_owned(), open)
                    .self_start()
                    .my(px(10.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(8.))
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(if shown {
                        "\u{2318} Less".to_owned()
                    } else {
                        format!("\u{2318} {label}")
                    }),
            )
            .when(shown, |more| more.children(content))
    }
}

pub(super) fn pref_value_badge(
    id: impl Into<String>,
    text: impl Into<gpui::SharedString>,
    ink: u32,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let text = text.into();
    let selector = id.clone();
    div()
        .id(gpui::SharedString::from(id.clone()))
        .debug_selector(move || selector.clone())
        .scene_probe(&id)
        .role(Role::Group)
        .aria_label(text.clone())
        .flex_none()
        .px(px(8.))
        .py(px(4.))
        .rounded(px(6.))
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .font_family(crate::fonts::MONO_FAMILY)
        .text_size(px(13.))
        .text_color(rgb(ink))
        .child(text)
}

#[derive(Debug, Eq, PartialEq)]
enum Navigation {
    Stay,
    List,
    ClearQuery,
    FocusManagement,
    FocusSettings,
    Management(management_console::Page),
    LeaveManagement(usize),
    Settings(usize),
}

fn navigation_action(
    id: usize,
    query: &str,
    list_open: bool,
    current: Option<management_console::Page>,
) -> Navigation {
    if id == 0 {
        return Navigation::List;
    }
    if id == CLEAR {
        return match clear_outcome(query, list_open) {
            ClearOutcome::ClearQuery => Navigation::ClearQuery,
            _ if current.is_some() => Navigation::FocusManagement,
            _ => Navigation::FocusSettings,
        };
    }
    let page = if id == MATCH {
        let Some(first) = first_match_page(query) else {
            return Navigation::Stay;
        };
        first
    } else {
        id
    };
    if let Some(destination) = management_console::Page::from_screen(page) {
        return Navigation::Management(destination);
    }
    match page {
        49..=63 if current.is_some() => Navigation::LeaveManagement(page),
        49..=63 => Navigation::Settings(page),
        _ => Navigation::Stay,
    }
}

impl Desktop {
    pub(super) fn open_settings_page(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let action = navigation_action(
            id,
            &self.field_text(SEARCH),
            self.settings_list_open,
            self.management_console.open,
        );
        let page = match action {
            Navigation::Stay => return,
            Navigation::List => {
                self.management_console.rail_page = None;
                self.settings_list_open = true;
                self.focus_field(SEARCH, window, cx);
                return;
            }
            Navigation::ClearQuery => {
                if let Some(input) = self.inputs.get(SEARCH) {
                    input.set_text("");
                }
                self.management_console.rail_page = None;
                self.focus_field(SEARCH, window, cx);
                return;
            }
            Navigation::FocusSettings | Navigation::FocusManagement => {
                self.settings_list_open = false;
                let target = if action == Navigation::FocusManagement {
                    &self.system_close_focus
                } else {
                    &self.settings_body_focus
                };
                window.focus(target, cx);
                return;
            }
            Navigation::Management(destination) => {
                self.open_management_screen(destination.screen_id(), window, cx);
                return;
            }
            Navigation::LeaveManagement(page) => {
                self.close_management(window, cx);
                page
            }
            Navigation::Settings(page) => page,
        };
        self.access_card = None;
        if page == 51 {
            self.attention_output.check_access(false);
        }
        let prev_page = self.settings_page;
        let window_id = window.window_handle().window_id();
        let restored = if page != prev_page {
            let current_offset = self.settings_scroll.offset();
            if !cx.has_global::<SettingsNavState>() {
                cx.set_global(SettingsNavState::default());
            }
            let nav = cx.global_mut::<SettingsNavState>();
            store_scroll_offset(
                &mut nav.scroll_offsets,
                window_id,
                prev_page,
                current_offset,
            );
            nav.scroll_offsets
                .get(&(window_id, page))
                .copied()
                .unwrap_or_else(|| gpui::point(px(0.), px(0.)))
        } else {
            self.settings_scroll.offset()
        };
        self.settings_page = page;
        self.settings_list_open = false;
        self.settings_scroll.set_offset(restored);
        if self.state.page != Page::Settings {
            self.dispatch(Intent::Show(Page::Settings));
        } else {
            window.focus(&self.settings_body_focus, cx);
        }
    }

    pub(super) fn settings_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let width = f32::from(window.viewport_size().width);
        let narrow = width <= 760.;
        if !narrow {
            self.settings_list_open = false;
        }
        let compact = self.appearance.compact;
        let management = self.management_console.open;
        let selected = management.map_or(self.settings_page, management_console::Page::screen_id);
        let field = self.field(
            SEARCH,
            "Search settings",
            "",
            Some(Action::SettingsPage(MATCH)),
            window,
            cx,
        );
        let query = self.field_text(SEARCH);
        let trimmed = query.trim().to_owned();
        let search_trailing = if trimmed.is_empty() {
            div()
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .bg(rgb(palette.recess))
                .border_1()
                .border_color(rgb(palette.divider))
                .font_family(crate::fonts::MONO_FAMILY)
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("/")
                .into_any_element()
        } else {
            let sender = self.sender.clone();
            gpui_view::action_button_with_body(
                "settings-search-clear".into(),
                icons::icon(icons::Icon::Close, 14., palette.secondary_ink),
                "Clear search".into(),
                None,
                Rc::new(move || {
                    let _ = sender.try_send(Action::SettingsPage(CLEAR));
                }),
            )
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(24.))
            .p_0()
            .rounded(px(6.))
            .bg(gpui::transparent_black())
            .shadow(Vec::new())
            .hover(move |style| style.bg(rgb(palette.hover)))
            .into_any_element()
        };
        let mut rail = column()
            .id("settings-index")
            .scene_probe("settings-index")
            .flex_none()
            .min_h_0()
            .w(px(if narrow {
                width
            } else {
                (width * 0.22).clamp(240., 304.)
            }))
            .bg(rgb(palette.chrome))
            .border_r_1()
            .border_color(rgb(palette.divider))
            .pt(px(if narrow { 16. } else { 18. }))
            .px(px(if narrow {
                18.
            } else if width <= 1000. {
                10.
            } else {
                15.
            }))
            .child(
                div()
                    .scene_probe(SEARCH)
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(px(38.))
                    .mx(px(4.))
                    .mb(px(10.))
                    .px(px(12.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.canvas))
                    .child(icons::icon(icons::Icon::Search, 16., palette.secondary_ink))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(search_trailing),
            );
        let mut list = column()
            .id("settings-sections")
            .track_scroll(&self.management_console.rail)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(1.))
            .pb(px(6.));
        let account = screen_index::entry(63).map(|page| {
            let active = selected == 63;
            let sender = self.sender.clone();
            let id = if trimmed.is_empty() {
                "settings-category-63"
            } else {
                "settings-account-footer"
            };
            let avatar = div()
                .flex_none()
                .size(px(34.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::linear_gradient(
                    145.,
                    gpui::linear_color_stop(rgb(0xccbdfe), 0.),
                    gpui::linear_color_stop(rgb(0x82d4e2), 1.),
                ))
                .text_size(px(15.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(0x131927))
                .child("P");
            let body = div()
                .flex()
                .items_center()
                .gap(px(11.))
                .w_full()
                .child(avatar)
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .gap_0()
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(if active {
                                    palette.current_ink
                                } else {
                                    palette.ink
                                }))
                                .truncate()
                                .child("Personal"),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(rgb(palette.secondary_ink))
                                .truncate()
                                .child(page.label),
                        ),
                )
                .child(chevron_right(
                    16.,
                    if active {
                        palette.current_ink
                    } else {
                        palette.secondary_ink
                    },
                ));
            gpui_view::action_button_with_body(
                id.into(),
                body,
                page.label.into(),
                Some(active),
                Rc::new(move || {
                    let _ = sender.try_send(Action::SettingsPage(63));
                }),
            )
            .scene_probe("settings-account")
            .flex_none()
            .w_full()
            .px(px(10.))
            .py(px(10.))
            .rounded_none()
            .bg(rgb(if active {
                palette.current
            } else {
                palette.chrome
            }))
            .shadow(Vec::new())
            .border_t_1()
            .border_color(rgb(palette.divider))
            .hover(move |style| style.bg(rgb(palette.hover)))
        });
        let row_height = if narrow {
            40.
        } else if compact {
            32.
        } else {
            36.
        };
        let reveal = self.management_console.rail_page != Some(selected);
        self.management_console.rail_page = Some(selected);
        if trimmed.is_empty() {
            let mut index = 0;
            for page in navigation_pages() {
                if let Some(group) = category_group(page.id) {
                    index += 1;
                    list = list.child(
                        panels::caps(group, palette)
                            .px(px(12.))
                            .pt(px(if page.id == 49 { 4. } else { 14. }))
                            .pb(px(5.)),
                    );
                }
                if page.id == 63 {
                    continue;
                }
                let active = page.id == selected;
                if active && reveal {
                    self.management_console.rail.scroll_to_item(index);
                }
                index += 1;
                let id = format!("settings-category-{}", page.id);
                let sender = self.sender.clone();
                let target = page.id;
                let probe = id.clone();
                let row = gpui_view::action_button_with_body(
                    id,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .w_full()
                        .min_w_0()
                        .child(icons::icon(
                            category_icon(page.id),
                            16.,
                            if active {
                                palette.current_ink
                            } else {
                                palette.secondary_ink
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(if management.is_some() {
                                    14.5
                                } else if narrow {
                                    16.
                                } else {
                                    15.
                                }))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(rgb(if active {
                                    palette.current_ink
                                } else {
                                    palette.secondary_ink
                                }))
                                .child(page.label),
                        ),
                    page.label.into(),
                    Some(active),
                    Rc::new(move || {
                        let _ = sender.try_send(Action::SettingsPage(target));
                    }),
                )
                .scene_probe(&probe)
                .flex_none()
                .flex()
                .items_center()
                .justify_start()
                .w_full()
                .h(px(row_height))
                .px(px(12.))
                .mb(px(2.))
                .rounded(px(10.))
                .bg(if active {
                    rgb(palette.current).into()
                } else {
                    gpui::transparent_black()
                })
                .shadow(Vec::new())
                .hover(move |style| {
                    style.bg(rgb(if active {
                        palette.current
                    } else {
                        palette.hover
                    }))
                });
                list = list.child(row);
            }
        } else {
            let results = search_results(&trimmed);
            let empty = results.is_empty();
            for (index, result) in results.into_iter().enumerate() {
                let row = match result {
                    SearchResult::Category(entry) => {
                        let active = entry.id == selected;
                        if active && reveal {
                            self.management_console.rail.scroll_to_item(index);
                        }
                        let id = format!("settings-category-{}", entry.id);
                        let sender = self.sender.clone();
                        let target = entry.id;
                        gpui_view::action_button_with_body(
                            id,
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .w_full()
                                .min_w_0()
                                .child(icons::icon(
                                    category_icon(entry.id),
                                    16.,
                                    if active {
                                        palette.current_ink
                                    } else {
                                        palette.secondary_ink
                                    },
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(15.))
                                        .font_weight(if active {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(rgb(if active {
                                            palette.current_ink
                                        } else {
                                            palette.ink
                                        }))
                                        .child(entry.label),
                                ),
                            entry.label.into(),
                            Some(active),
                            Rc::new(move || {
                                let _ = sender.try_send(Action::SettingsPage(target));
                            }),
                        )
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_start()
                        .w_full()
                        .min_h(px(48.))
                        .px(px(12.))
                        .py(px(7.))
                        .mb(px(2.))
                        .rounded(px(10.))
                        .bg(if active {
                            rgb(palette.current).into()
                        } else {
                            gpui::transparent_black()
                        })
                        .shadow(Vec::new())
                        .hover(move |style| style.bg(rgb(palette.hover)))
                    }
                    SearchResult::Item(hit) => {
                        let category =
                            screen_index::entry(hit.page_id).map_or("", |entry| entry.label);
                        let label = format!("{category} · {}", hit.label);
                        let sender = self.sender.clone();
                        let target = hit.page_id;
                        gpui_view::action_button_with_body(
                            format!("settings-hit-{}-{index}", hit.page_id),
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .w_full()
                                .min_w_0()
                                .child(icons::icon(
                                    category_icon(hit.page_id),
                                    16.,
                                    palette.secondary_ink,
                                ))
                                .child(
                                    column()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(rgb(palette.secondary_ink))
                                                .truncate()
                                                .child(category),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(15.))
                                                .text_color(rgb(palette.ink))
                                                .truncate()
                                                .child(hit.label),
                                        ),
                                ),
                            label,
                            None,
                            Rc::new(move || {
                                let _ = sender.try_send(Action::SettingsPage(target));
                            }),
                        )
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_start()
                        .w_full()
                        .min_h(px(48.))
                        .px(px(12.))
                        .py(px(7.))
                        .mb(px(2.))
                        .rounded(px(10.))
                        .bg(gpui::transparent_black())
                        .shadow(Vec::new())
                        .hover(move |style| style.bg(rgb(palette.hover)))
                    }
                };
                list = list.child(row);
            }
            if empty {
                list = list
                    .child(
                        div()
                            .px(px(12.))
                            .pt(px(18.))
                            .pb(px(10.))
                            .text_size(px(14.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("No matching settings."),
                    )
                    .child(
                        self.button(
                            "settings-clear-search",
                            "Clear search",
                            None,
                            Action::SettingsPage(CLEAR),
                        )
                        .mx(px(12.))
                        .h(px(34.))
                        .px(px(12.))
                        .rounded(px(8.))
                        .bg(rgb(palette.recess))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .text_size(px(14.))
                        .text_color(rgb(palette.ink))
                        .shadow(Vec::new()),
                    );
            }
        }
        rail = rail.child(list);
        rail.children(account)
    }
}

pub(super) fn scheme_art() -> &'static [Arc<gpui::Image>; 3] {
    static IMAGES: std::sync::LazyLock<[Arc<gpui::Image>; 3]> = std::sync::LazyLock::new(|| {
        [
            include_bytes!("../../../../assets/appearance/dark.svg").as_slice(),
            include_bytes!("../../../../assets/appearance/light.svg").as_slice(),
            include_bytes!("../../../../assets/appearance/system.svg").as_slice(),
        ]
        .map(|bytes| {
            Arc::new(gpui::Image::from_bytes(
                gpui::ImageFormat::Svg,
                bytes.to_vec(),
            ))
        })
    });
    &IMAGES
}

impl Desktop {
    pub(super) fn appearance_settings(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        use crate::workbench::{Command, Edge, PanelId, Placement};
        use presentation::{Accent, CompanionLaunch, TextSize};
        let display = self.appearance;
        let metrics = appearance_metrics(self.viewport.get().0);
        let dark_canvas = is_dark_canvas(palette);
        let heading = |label: &'static str, first: bool| pref_heading(label, first, palette);
        let row = |label: &'static str, hint: &'static str, controls: AnyElement| {
            pref_row(label, hint, display.compact, palette, controls)
        };
        let segmented = || {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .p(px(3.))
                .min_w(px(metrics.seg_min_width))
                .h(px(metrics.seg_height))
                .rounded(px(10.))
                .bg(rgb(palette.chrome))
                .border_1()
                .border_color(rgb(palette.divider))
        };
        let seg_button = |id: String, label: String, selected: bool, action: Action| {
            pref_segment_button(
                self.button(id, label, Some(selected), action),
                selected,
                palette,
            )
            .h_full()
            .overflow_hidden()
        };
        let toggle = |id: &'static str, label: &'static str, on: bool, change| {
            let sender = self.sender.clone();
            pref_toggle_button(
                id.into(),
                label.into(),
                on,
                true,
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(Action::Presentation(change));
                }),
            )
        };
        let cards = div()
            .flex()
            .gap(px(metrics.theme_gap))
            .mb(px(8.))
            .w_full()
            .children(
                [("dark", "Dark"), ("light", "Light"), ("system", "System")]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (id, label))| {
                        let selected = display.theme == id;
                        let sender = self.sender.clone();
                        let image = div()
                            .w_full()
                            .aspect_ratio(metrics.theme_aspect)
                            .rounded(px(metrics.theme_radius))
                            .overflow_hidden()
                            .border_2()
                            .border_color(rgb(if selected {
                                palette.accent_graphic
                            } else {
                                palette.divider
                            }))
                            .hover(move |style| {
                                style.border_color(rgb(if selected {
                                    palette.accent_graphic
                                } else {
                                    palette.field_edge
                                }))
                            })
                            .child(
                                gpui::img(scheme_art()[index].clone())
                                    .size_full()
                                    .rounded(px(metrics.theme_radius - 2.))
                                    .object_fit(gpui::ObjectFit::Cover),
                            );
                        let caption = div()
                            .flex()
                            .items_center()
                            .gap(px(metrics.theme_caption_gap))
                            .px(px(2.))
                            .text_size(px(metrics.theme_label_size))
                            .font_weight(if selected {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(rgb(if selected {
                                palette.ink
                            } else {
                                palette.secondary_ink
                            }))
                            .child(
                                div()
                                    .size(px(17.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(rgb(if selected {
                                        palette.accent_graphic
                                    } else {
                                        palette.secondary_ink
                                    }))
                                    .when(selected, |mark| {
                                        mark.bg(rgb(palette.accent_solid)).child(icons::icon(
                                            icons::Icon::Check,
                                            13.,
                                            palette.on_accent,
                                        ))
                                    }),
                            )
                            .child(label);
                        gpui_view::action_button_with_body(
                            format!("appearance-{id}"),
                            column().w_full().gap(px(11.)).child(image).child(caption),
                            label.into(),
                            Some(selected),
                            Rc::new(move || {
                                let _ = sender
                                    .try_send(Action::Presentation(PresentationChange::Theme(id)));
                            }),
                        )
                        .flex_1()
                        .min_w_0()
                        .p_0()
                        .bg(rgb(palette.canvas))
                        .shadow(Vec::new())
                        .text_color(rgb(palette.ink))
                    }),
            );
        let swatches = div()
            .flex()
            .items_center()
            .gap(px(metrics.swatch_gap))
            .p(px(5.))
            .children(Accent::ALL.into_iter().map(|accent| {
                let selected = display.accent == accent;
                let sender = self.sender.clone();
                let mark = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .size(px(metrics.swatch_size))
                    .bg(rgb(accent.color(true)))
                    .when(selected, |dot| {
                        dot.child(icons::icon(icons::Icon::Check, 15., 0x0c2621))
                    });
                gpui_view::action_button_with_body(
                    format!("accent-{accent:?}"),
                    mark,
                    format!("{accent:?}"),
                    Some(selected),
                    Rc::new(move || {
                        let _ = sender
                            .try_send(Action::Presentation(PresentationChange::Accent(accent)));
                    }),
                )
                .p(px(2.))
                .rounded_full()
                .bg(rgb(palette.canvas))
                .shadow(Vec::new())
                .border_1()
                .border_color(rgb(if selected {
                    accent.color(dark_canvas)
                } else {
                    palette.canvas
                }))
            }));
        let density = segmented()
            .min_w(px(metrics.seg_min_width.max(236.)))
            .children([("Comfortable", false), ("Compact", true)].into_iter().map(
                |(label, compact)| {
                    seg_button(
                        format!("density-{label}"),
                        label.into(),
                        display.compact == compact,
                        Action::Presentation(PresentationChange::Compact(compact)),
                    )
                },
            ));
        let sizes = PrefMenu::new(
            "text-size",
            "Text size",
            format!("{:?}", display.text_size),
            [TextSize::Small, TextSize::Default, TextSize::Large]
                .into_iter()
                .map(|size| {
                    let sender = self.sender.clone();
                    let activate: Rc<dyn Fn()> = Rc::new(move || {
                        let _ = sender
                            .try_send(Action::Presentation(PresentationChange::TextSize(size)));
                    });
                    (
                        format!("text-size-{size:?}"),
                        format!("{size:?}"),
                        display.text_size == size,
                        activate,
                    )
                })
                .collect(),
            palette,
        );
        let sides = segmented().children([Edge::Left, Edge::Right].into_iter().map(|edge| {
            let selected =
                self.workbench.state.layout.companion.placement == Placement::Docked { edge };
            seg_button(
                format!("panel-{edge:?}"),
                format!("{edge:?}"),
                selected,
                Action::Workbench(Command::Side(PanelId::Companion, edge)),
            )
        }));
        let auto = display.companion == CompanionLaunch::Auto;
        column()
            .id("settings-appearance")
            .scene_probe("settings-appearance")
            .w_full()
            .text_color(rgb(palette.ink))
            .when_some(self.presentation_notice, |page, notice| {
                page.child(
                    div()
                        .id("presentation-notice")
                        .role(Role::Alert)
                        .text_color(rgb(palette.danger_ink))
                        .child(notice),
                )
            })
            .child(heading("Color scheme", true))
            .child(cards)
            .child(row(
                "Accent color",
                "Selected controls, links and highlights.",
                swatches.into_any_element(),
            ))
            .child(heading("Interface", false))
            .child(row(
                "Density",
                "Spacing between settings and lists.",
                density.into_any_element(),
            ))
            .child(row(
                "Text size",
                "Text in the conversation.",
                sizes.into_any_element(),
            ))
            .child(row(
                "Animations",
                "Transitions, glow and motion effects.",
                toggle(
                    "animations",
                    "Animations",
                    display.animations,
                    PresentationChange::Animations(!display.animations),
                )
                .track_focus(&self.settings_motion_focus)
                .into_any_element(),
            ))
            .child(heading("Side panel", false))
            .child(row(
                "Panel position",
                "Dock the panel beside your conversation.",
                sides.into_any_element(),
            ))
            .child(row(
                "Open at launch",
                "Only when there’s room to dock.",
                toggle(
                    "launch-panel",
                    "Open at launch",
                    auto,
                    PresentationChange::CompanionLaunch(if auto {
                        CompanionLaunch::Hide
                    } else {
                        CompanionLaunch::Auto
                    }),
                )
                .into_any_element(),
            ))
            .child(row(
                "Additional color schemes",
                "One Dark and high contrast.",
                {
                    let sender = self.sender.clone();
                    pref_plain_link(
                        "open-appearance".into(),
                        "Open Appearance".into(),
                        "Open Appearance".into(),
                        palette,
                        Rc::new(move || {
                            let _ = sender.try_send(Action::OpenAppearance);
                        }),
                    )
                    .track_focus(&self.settings_appearance_focus)
                    .into_any_element()
                },
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_returns_all_fifteen_v3_categories_in_group_order() {
        let ids = (49..=63)
            .filter_map(screen_index::entry)
            .map(|entry| entry.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, (49..=63).collect::<Vec<_>>());
        assert_eq!(category_group(49), Some("Preferences"));
        assert_eq!(category_group(50), None);
        assert_eq!(category_group(54), Some("Intelligence"));
        assert_eq!(category_group(59), Some("System"));
        assert_eq!(category_group(63), None);
        for id in 49..=63 {
            let _ = category_icon(id);
        }
    }

    #[test]
    fn search_hits_find_row_labels_and_descriptions_and_exclude_unrelated_queries() {
        let hits = search_hits("lock screen");
        assert!(
            hits.iter()
                .any(|hit| hit.page_id == 51 && hit.label == "Notification content"),
            "expected Notification content row hit for lock screen, got {hits:?}"
        );
        let hits = search_hits("battery saver");
        assert!(
            hits.iter()
                .any(|hit| hit.page_id == 53 && hit.label == "Rendering quality"),
            "expected Rendering quality row hit for battery saver, got {hits:?}"
        );
        let hits = search_hits("thai");
        assert!(
            hits.iter()
                .any(|hit| hit.page_id == 57 && hit.label == "Transcript language"),
            "expected Transcript language row hit for thai, got {hits:?}"
        );
        assert!(search_hits("zzzz-no-such-setting").is_empty());
        assert_eq!(first_match_page("battery saver"), Some(53));
        assert_eq!(first_match_page("zzzz-no-such-setting"), None);
    }

    #[test]
    fn settings_search_opens_management_by_title_without_displacing_preferences() {
        for page in management_console::Page::ALL {
            let id = page.screen_id();
            assert_eq!(first_match_page(page.label()), Some(id), "{}", page.label());
        }
        assert_eq!(first_match_page("machine"), Some(59));
        assert_eq!(first_match_page("providers"), Some(54));
        assert_eq!(first_match_page("battery saver"), Some(53));
        assert_eq!(first_match_page(""), None);
        assert_eq!(category_group(101), Some("Management"));
    }

    #[test]
    fn search_clear_sentinel_does_not_collide_with_pages_or_match_sentinel() {
        assert_ne!(CLEAR, MATCH);
        assert!(!(49..=63).contains(&CLEAR));
        assert_ne!(CLEAR, 0);
    }

    #[test]
    fn row_search_hits_match_v3_keywords_for_every_settings_page() {
        let cases = [
            (49, "accent color", "Accent color"),
            (50, "collapse long pastes", "Collapse long pastes"),
            (50, "defer unresolved", "Defer unresolved decisions"),
            (51, "attention sound", "Attention sound"),
            (51, "felt", "Audio cue"),
            (51, "session title", "Notification content"),
            (52, "stop immediately", "Stop immediately"),
            (53, "speech bubbles", "Speech bubbles"),
            (54, "refresh provider quotas", "Refresh provider quotas"),
            (55, "project memory", "Project memory"),
            (55, "active skills", "Active skills"),
            (56, "voice preview", "Voice preview"),
            (57, "follow latest speech", "Follow latest speech"),
            (58, "screen highlights", "Screen highlights"),
            (59, "keep machine awake", "Keep machine awake"),
            (60, "browser profile", "Browser profile"),
            (61, "local measurements", "Save local measurements"),
            (62, "check for updates", "Check for updates"),
            (63, "registered devices", "Registered devices"),
        ];
        for (expected_page, query, expected_label) in cases {
            let hits = search_hits(query);
            assert!(
                hits.iter()
                    .any(|hit| hit.page_id == expected_page && hit.label == expected_label),
                "missing hit ({expected_page}, {expected_label}) for query {query:?}: {hits:?}"
            );
        }
    }

    #[test]
    fn flat_settings_geometry_and_page_scope_match_v3() {
        assert_eq!(PREF_TOGGLE_WIDTH, 40.);
        assert_eq!(PREF_TOGGLE_HEIGHT, 23.);
        assert_eq!(PREF_TOGGLE_THUMB, 16.);
        assert_eq!(PREF_ROW_MIN_HEIGHT, 70.);
        assert_eq!(PREF_ROW_COMPACT_MIN_HEIGHT, 54.);
        assert_eq!(PREF_SEGMENT_HEIGHT, 37.);
        assert_eq!(PREF_VOLUME_PRESETS, [0, 25, 50, 75, 100]);
        for id in 49..=55 {
            assert!(
                is_flat_settings_page(id),
                "expected page {id} to use flat layout"
            );
        }
        for id in 56..=58 {
            assert!(
                !is_flat_settings_page(id),
                "expected page {id} to remain on existing layout"
            );
        }
        for id in 59..=63 {
            assert!(
                is_flat_settings_page(id),
                "expected system page {id} to use flat v3 layout"
            );
        }
    }

    #[gpui::test]
    fn pref_switch_row_renders_pill_toggle_and_emits_toggle_action(cx: &mut gpui::TestAppContext) {
        struct Fixture {
            sender: Sender<bool>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                let enabled_tx = self.sender.clone();
                let disabled_tx = self.sender.clone();
                column()
                    .child(pref_switch_row(
                        "test-switch-on".into(),
                        "Attention sound",
                        "Use the selected audio cue.",
                        true,
                        true,
                        false,
                        palette,
                        Rc::new(move || {
                            let _ = enabled_tx.try_send(true);
                        }),
                    ))
                    .child(pref_switch_row(
                        "test-switch-off".into(),
                        "System alerts",
                        "Show alerts outside YCoding.",
                        false,
                        false,
                        false,
                        palette,
                        Rc::new(move || {
                            let _ = disabled_tx.try_send(false);
                        }),
                    ))
            }
        }

        let (sender, events) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture { sender });
        let on_bounds = cx.debug_bounds("test-switch-on").unwrap();
        assert!((f32::from(on_bounds.size.width) - 40.).abs() <= 1.);
        assert!((f32::from(on_bounds.size.height) - 23.).abs() <= 1.);
        cx.simulate_click(on_bounds.center(), Default::default());
        assert_eq!(events.try_recv(), Ok(true));

        let off_bounds = cx.debug_bounds("disabled-test-switch-off").unwrap();
        cx.simulate_click(off_bounds.center(), Default::default());
        assert!(events.try_recv().is_err());
    }

    #[gpui::test]
    fn pref_row_accepts_owned_dynamic_labels(cx: &mut gpui::TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                let dynamic = String::from("Alpha workspace");
                pref_row(
                    dynamic,
                    "/work/alpha",
                    false,
                    palette,
                    div().child("Selected"),
                )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.update(|_, _| {});
    }

    #[test]
    fn search_hits_cover_all_real_native_and_v3_controls_on_49_to_63() {
        let cases = [
            (49, "follow your device", "Theme"),
            (50, "working directory", "Workspaces"),
            (50, "reasoning", "Thinking"),
            (51, "enable attention", "Enable attention"),
            (51, "system alerts", "System alerts"),
            (51, "sound volume", "Sound volume"),
            (51, "alert sounds", "Audio cue"),
            (51, "alert sounds", "Voice & audio"),
            (51, "Live Control sounds", "Voice & audio"),
            (52, "record shortcut", "Record shortcut"),
            (52, "unbind", "Unbind"),
            (52, "use default", "Use default"),
            (53, "open office floor", "Open Office floor"),
            (54, "providers & accounts", "Providers & accounts"),
            (55, "session goal", "Workspace"),
            (56, "gemini live", "Choose a voice"),
            (56, "coach", "Persona"),
            (56, "felt", "Sounds"),
            (58, "stop immediately", "Stop immediately"),
            (58, "browser targets", "Browser targets"),
            (58, "open live control", "Open Live Control"),
            (59, "remote & pairing", "Remote & pairing"),
            (59, "shared backend endpoint", "Shared backend endpoint"),
            (60, "saved permissions", "Saved permissions"),
            (61, "diagnostics", "Diagnostics"),
            (61, "manage browser access", "Manage browser access"),
            (62, "app mode", "App mode"),
            (62, "machine status", "Machine status"),
            (62, "updates", "Updates"),
            (62, "operational monitoring", "Operational monitoring"),
            (62, "diagnostic data", "Privacy & permissions"),
            (63, "machine & pairing", "Machine & pairing"),
            (63, "offline revoked", "Remote & pairing"),
        ];
        for (expected_page, query, expected_label) in cases {
            let hits = search_hits(query);
            assert!(
                hits.iter()
                    .any(|hit| hit.page_id == expected_page && hit.label == expected_label),
                "missing hit ({expected_page}, {expected_label}) for query {query:?}: {hits:?}"
            );
        }
    }

    #[test]
    fn first_match_page_prefers_category_over_link_row_for_v3_titles() {
        for (query, expected) in [
            ("appearance", Some(49)),
            ("workspace", Some(50)),
            ("notifications", Some(51)),
            ("voice", Some(56)),
            ("meetings", Some(57)),
            ("machine", Some(59)),
            ("privacy", Some(61)),
            ("account", Some(63)),
        ] {
            let results = search_results(query);
            assert_eq!(
                results.first().copied().map(SearchResult::page_id),
                expected,
                "first rendered search result for {query:?} must match Enter target {expected:?}"
            );
            assert_eq!(
                first_match_page(query),
                expected,
                "first_match_page({query:?}) must prefer category {expected:?}"
            );
        }
    }

    #[test]
    fn clear_outcome_clears_query_then_closes_list_then_focuses_body() {
        assert_eq!(clear_outcome("accent", true), ClearOutcome::ClearQuery);
        assert_eq!(clear_outcome("accent", false), ClearOutcome::ClearQuery);
        assert_eq!(clear_outcome("", true), ClearOutcome::CloseList);
        assert_eq!(clear_outcome("", false), ClearOutcome::FocusBody);
    }

    #[test]
    fn management_escape_keeps_the_system_page_until_a_valid_destination_is_selected() {
        use management_console::Page as Management;
        let current = Some(Management::ProviderRegistry);
        assert_eq!(
            navigation_action(CLEAR, "accounts", true, current),
            Navigation::ClearQuery
        );
        assert_eq!(
            navigation_action(CLEAR, "", true, current),
            Navigation::FocusManagement
        );
        assert_eq!(
            navigation_action(CLEAR, "", false, current),
            Navigation::FocusManagement
        );
        assert_eq!(
            navigation_action(MATCH, "zz-no-page", false, current),
            Navigation::Stay
        );
        assert_eq!(
            navigation_action(MATCH, "Provider accounts", false, current),
            Navigation::Management(Management::ProviderAccounts)
        );
        assert_eq!(
            navigation_action(MATCH, "Appearance", false, current),
            Navigation::LeaveManagement(49)
        );
        assert_eq!(
            navigation_action(111, "accounts", false, current),
            Navigation::Management(Management::Updates)
        );
        assert_eq!(
            navigation_action(49, "accounts", false, None),
            Navigation::Settings(49)
        );
    }

    #[test]
    fn settings_nav_state_restores_and_bounds_scroll_offsets() {
        let mut offsets = HashMap::new();
        let offset_a = gpui::point(px(0.), px(-260.));
        let offset_b = gpui::point(px(0.), px(-120.));
        store_scroll_offset(&mut offsets, 1u64, 49, offset_a);
        store_scroll_offset(&mut offsets, 1u64, 59, offset_b);
        assert_eq!(offsets.get(&(1u64, 49)), Some(&offset_a));
        assert_eq!(offsets.get(&(1u64, 59)), Some(&offset_b));
        for window_id in 2u64..80u64 {
            store_scroll_offset(&mut offsets, window_id, 49, gpui::point(px(0.), px(-10.)));
        }
        assert!(offsets.len() <= MAX_SAVED_SCROLL_ENTRIES);
    }

    #[test]
    fn appearance_metrics_match_v3_breakpoints_and_canvas_luminance() {
        let desktop = appearance_metrics(1363.);
        assert_eq!(desktop.theme_gap, 17.);
        assert_eq!(desktop.theme_aspect, 1.82);
        assert_eq!(desktop.swatch_size, 24.);
        assert_eq!(desktop.swatch_gap, 12.);
        assert_eq!(desktop.seg_min_width, 230.);
        assert_eq!(desktop.seg_height, 37.);
        assert_eq!(appearance_metrics(0.), desktop);

        let medium = appearance_metrics(1000.);
        assert_eq!(medium.theme_gap, 14.);
        assert_eq!(medium.swatch_gap, 9.);
        assert_eq!(medium.seg_min_width, 166.);
        assert_eq!(medium.seg_height, 37.);

        let narrow = appearance_metrics(760.);
        assert_eq!(narrow.theme_aspect, 1.4);
        assert_eq!(narrow.theme_radius, 9.);
        assert_eq!(narrow.theme_caption_gap, 5.);
        assert_eq!(narrow.theme_label_size, 14.);
        assert_eq!(narrow.swatch_size, 22.);
        assert_eq!(narrow.swatch_gap, 10.);
        assert_eq!(narrow.seg_min_width, 186.);
        assert_eq!(narrow.seg_height, 40.);

        assert!(is_dark_canvas(presentation::shell_palette("dark", true)));
        assert!(!is_dark_canvas(presentation::shell_palette("light", false)));
    }
}

#[cfg(test)]
mod heading_tests {
    use super::*;

    #[test]
    fn defaults_active_skills_and_team_are_exposed_as_headings() {
        let palette = presentation::shell_palette("dark", true);
        for label in ["Defaults", "Active skills", "Team"] {
            assert_eq!(
                pref_heading(label, false, palette)
                    .into_element()
                    .a11y_role(),
                Some(gpui::Role::Heading),
                "{label}"
            );
        }
    }
}
