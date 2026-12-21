use crate::palette::THEMES;
use serde::Deserialize;
use serde_json::{Value, json};

pub const COMPANION_DOCK_MIN_WIDTH: f64 = 780.0;
pub const THEME_UNLISTED: &str = "Choose a listed theme from Appearance.";

#[cfg(any(target_os = "macos", test))]
pub(crate) struct AppearanceMotion {
    pub scale: f32,
    pub offset_y: f32,
    pub opacity: f32,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn appearance_motion(progress: f32, exiting: bool) -> AppearanceMotion {
    let progress = progress.clamp(0., 1.);
    let displaced = if exiting { progress } else { 1. - progress };
    const PRESS_SCALE: f32 = 0.985;
    AppearanceMotion {
        scale: 1. - (1. - PRESS_SCALE) * displaced,
        offset_y: 8. * displaced,
        opacity: if exiting { 1. - progress } else { 1. },
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn appearance_swipe_dismisses(dx: f32, dy: f32) -> bool {
    dy > 64. && dx.abs() < dy / 2.
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn ease([x1, y1, x2, y2]: [f32; 4], time: f32) -> f32 {
    if time <= 0. || time >= 1. {
        return time.clamp(0., 1.);
    }
    let bezier = |t: f32, a: f32, b: f32| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..24 {
        let t = (low + high) * 0.5;
        if bezier(t, x1, x2) < time {
            low = t;
        } else {
            high = t;
        }
    }
    bezier((low + high) * 0.5, y1, y2)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn spring(time: f32) -> f32 {
    ease(tokens::SPRING_CURVE, time)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn shell_header_height(width: f32) -> f32 {
    if width <= 700. {
        tokens::SHELL_HEADER_NARROW
    } else {
        tokens::SHELL_HEADER
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn reading_layout(width: f32) -> (f32, f32) {
    if width >= 1600. {
        (tokens::READING_MAX_LARGE, tokens::INSPECTOR_LARGE)
    } else {
        (tokens::READING_MAX, tokens::INSPECTOR)
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn appearance_easing(time: f32, exiting: bool) -> f32 {
    if time <= 0. || time >= 1. {
        return time.clamp(0., 1.);
    }
    // Match the Bun entrance and exit cubic-bezier tokens. Both have y controls 0 and 1.
    let (x1, x2) = if exiting { (0.4, 1.) } else { (0., 0.2) };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..20 {
        let t = (low + high) * 0.5;
        let u = 1. - t;
        let x = t * (3. * u * (u * x1 + t * x2) + t * t);
        if x < time {
            low = t;
        } else {
            high = t;
        }
    }
    let t = (low + high) * 0.5;
    t * t * (3. - 2. * t)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grouping {
    Auto,
    Separate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompanionLaunch {
    Auto,
    Hide,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffView {
    Auto,
    Split,
    Unified,
}

impl DiffView {
    pub fn uses_split(self, patch_width: f32) -> bool {
        self == Self::Split || self == Self::Auto && patch_width >= 768.
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiffPreferences {
    pub view: DiffView,
    pub wrap: bool,
    pub tree: bool,
    pub single: bool,
}

impl Default for DiffPreferences {
    fn default() -> Self {
        Self {
            view: DiffView::Auto,
            wrap: true,
            tree: true,
            single: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Accent {
    #[default]
    Mint,
    Sky,
    Iris,
    Rose,
    Amber,
}

impl Accent {
    pub const ALL: [Self; 5] = [Self::Mint, Self::Sky, Self::Iris, Self::Rose, Self::Amber];

    pub fn color(self, dark: bool) -> u32 {
        let (night, day) = match self {
            Self::Mint => (0x73e3bd, 0x00664f),
            Self::Sky => (0x7bdaf2, 0x006078),
            Self::Iris => (0xbca7ff, 0x594096),
            Self::Rose => (0xff93b1, 0x912647),
            Self::Amber => (0xffbd74, 0x804400),
        };
        if dark { night } else { day }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TextSize {
    Small,
    #[default]
    Default,
    Large,
}

impl TextSize {
    pub fn points(self) -> f32 {
        match self {
            Self::Small => 14.,
            Self::Default => 16.,
            Self::Large => 18.,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Presentation {
    pub accent: Accent,
    pub compact: bool,
    pub text_size: TextSize,
    pub theme: &'static str,
    pub animations: bool,
    pub thinking: bool,
    pub compact_paste: bool,
    pub grouping: Grouping,
    pub companion: CompanionLaunch,
    pub diff: DiffPreferences,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            accent: Accent::Mint,
            compact: false,
            text_size: TextSize::Default,
            theme: "system",
            animations: true,
            thinking: false,
            compact_paste: true,
            grouping: Grouping::Auto,
            companion: CompanionLaunch::Auto,
            diff: DiffPreferences::default(),
        }
    }
}

impl Presentation {
    pub fn parse(value: Option<&Value>) -> Self {
        let fallback = Self::default();
        let Some(Value::Object(object)) = value else {
            return fallback;
        };
        let word = |key: &str| object.get(key).and_then(Value::as_str);
        let diff = match object.get("diff") {
            Some(Value::Object(diff)) => DiffPreferences {
                view: match diff.get("view").and_then(Value::as_str) {
                    Some("split") => DiffView::Split,
                    Some("unified") => DiffView::Unified,
                    _ => DiffView::Auto,
                },
                wrap: diff.get("wrap").and_then(Value::as_str) != Some("none"),
                tree: diff.get("tree").and_then(Value::as_bool).unwrap_or(true),
                single: diff.get("single").and_then(Value::as_bool).unwrap_or(false),
            },
            _ => fallback.diff,
        };
        Self {
            accent: object
                .get("accent")
                .and_then(|value| Accent::deserialize(value).ok())
                .unwrap_or_default(),
            compact: word("density") == Some("Compact"),
            text_size: object
                .get("textSize")
                .and_then(|value| TextSize::deserialize(value).ok())
                .unwrap_or_default(),
            theme: word("theme").and_then(theme_id).unwrap_or(fallback.theme),
            animations: object
                .get("animations")
                .and_then(Value::as_bool)
                .unwrap_or(fallback.animations),
            thinking: word("thinking") == Some("show"),
            compact_paste: word("paste") != Some("full"),
            grouping: if word("grouping") == Some("none") {
                Grouping::Separate
            } else {
                Grouping::Auto
            },
            companion: if word("companion") == Some("hide") {
                CompanionLaunch::Hide
            } else {
                CompanionLaunch::Auto
            },
            diff,
        }
    }

    pub fn to_json(self) -> Value {
        json!({
            "accent": self.accent,
            "density": if self.compact { "Compact" } else { "Comfortable" },
            "textSize": self.text_size,
            "theme": self.theme,
            "animations": self.animations,
            "paste": if self.compact_paste { "compact" } else { "full" },
            "thinking": if self.thinking { "show" } else { "hide" },
            "grouping": match self.grouping { Grouping::Auto => "auto", Grouping::Separate => "none" },
            "companion": match self.companion { CompanionLaunch::Auto => "auto", CompanionLaunch::Hide => "hide" },
            "diff": {
                "view": match self.diff.view { DiffView::Auto => "auto", DiffView::Split => "split", DiffView::Unified => "unified" },
                "wrap": if self.diff.wrap { "word" } else { "none" },
                "tree": self.diff.tree,
                "single": self.diff.single,
            },
        })
    }

    pub fn palette(self, system_dark: bool) -> ShellPalette {
        let mut palette = shell_palette(self.theme, system_dark);
        let (mode, scheme) = resolve_theme(self.theme, system_dark);
        if self.accent != Accent::Mint && scheme != Some("high-contrast") {
            let accent = self.accent.color(mode == Appearance::Dark);
            palette.current_ink = accent;
            palette.accent_graphic = accent;
            palette.accent_solid = accent;
            palette.accent_solid_hover = accent;
            palette.accent_line = accent;
            palette.focus = accent;
        }
        palette
    }

    pub fn startup_companion_open(&self, window_width: f64) -> bool {
        self.companion == CompanionLaunch::Auto && window_width >= COMPANION_DOCK_MIN_WIDTH
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentationChange {
    Accent(Accent),
    Compact(bool),
    TextSize(TextSize),
    ResetAppearance,
    Theme(&'static str),
    Animations(bool),
    Thinking(bool),
    CompactPaste(bool),
    Grouping(Grouping),
    Companion(bool),
    CompanionLaunch(CompanionLaunch),
    Diff(DiffPreferences),
}

impl PresentationChange {
    pub fn apply(self, current: Presentation) -> Presentation {
        match self {
            Self::Accent(accent) => Presentation { accent, ..current },
            Self::Compact(compact) => Presentation { compact, ..current },
            Self::TextSize(text_size) => Presentation {
                text_size,
                ..current
            },
            Self::ResetAppearance => Presentation {
                thinking: current.thinking,
                compact_paste: current.compact_paste,
                grouping: current.grouping,
                diff: current.diff,
                ..Presentation::default()
            },
            Self::Theme(theme) => Presentation { theme, ..current },
            Self::Animations(animations) => Presentation {
                animations,
                ..current
            },
            Self::CompactPaste(compact_paste) => Presentation {
                compact_paste,
                ..current
            },
            Self::Thinking(thinking) => Presentation {
                thinking,
                ..current
            },
            Self::Grouping(grouping) => Presentation {
                grouping,
                ..current
            },
            Self::Companion(open) => Presentation {
                companion: if open {
                    CompanionLaunch::Auto
                } else {
                    CompanionLaunch::Hide
                },
                ..current
            },
            Self::CompanionLaunch(companion) => Presentation {
                companion,
                ..current
            },
            Self::Diff(diff) => Presentation { diff, ..current },
        }
    }

    pub fn unsaved(self) -> &'static str {
        match self {
            Self::Theme(_) => "Theme changed for this window; the preference could not be saved.",
            Self::Animations(_) => {
                "Motion changed for this window; the preference could not be saved."
            }
            _ => "The display preference applies to this window but could not be saved.",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Appearance {
    Light,
    Dark,
}

pub fn theme_id(value: &str) -> Option<&'static str> {
    THEMES
        .iter()
        .find(|(id, _, _)| *id == value)
        .map(|(id, _, _)| *id)
}

pub fn resolve_theme(id: &str, system_dark: bool) -> (Appearance, Option<&'static str>) {
    let system = if system_dark {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    match id {
        "light" => (Appearance::Light, None),
        "dark" => (Appearance::Dark, None),
        "onedark-light" => (Appearance::Light, Some("onedark")),
        "onedark-dark" => (Appearance::Dark, Some("onedark")),
        "onedark-pro" => (Appearance::Dark, Some("onedark-pro")),
        "high-contrast-light" => (Appearance::Light, Some("high-contrast")),
        "high-contrast-dark" => (Appearance::Dark, Some("high-contrast")),
        _ => (system, None),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShellPalette {
    pub canvas: u32,
    pub chrome: u32,
    pub sheet: u32,
    pub recess: u32,
    pub dot: u32,
    pub terminal: u32,
    pub ink: u32,
    pub divider: u32,
    pub field_edge: u32,
    pub subtle: u32,
    pub secondary_ink: u32,
    pub tertiary_ink: u32,
    pub accent_solid: u32,
    pub accent_solid_hover: u32,
    pub on_accent: u32,
    pub warning_solid: u32,
    pub warning_solid_hover: u32,
    pub on_warning: u32,
    pub hover: u32,
    pub selected: u32,
    pub current: u32,
    pub current_ink: u32,
    pub focus: u32,
    pub accent_graphic: u32,
    pub accent_line: u32,
    pub success_graphic: u32,
    pub success_ink: u32,
    pub success_tonal: u32,
    pub success_line: u32,
    pub warning_graphic: u32,
    pub warning_tonal: u32,
    pub warning_ink: u32,
    pub danger_graphic: u32,
    pub danger_ink: u32,
    pub danger_tonal: u32,
    pub info_graphic: u32,
    pub tool_graphic: u32,
    pub note_graphic: u32,
    pub code_comment: u32,
    pub code_type: u32,
    pub code_meta: u32,
    pub code_keyword: u32,
    pub code_function: u32,
    pub code_number: u32,
    pub code_property: u32,
    pub code_string: u32,
    pub selection: u32,
}

include!(concat!(env!("OUT_DIR"), "/shell_palette.rs"));

pub mod tokens {
    pub const HAIRLINE: f32 = 1.;
    pub const TIGHT: f32 = 4.;
    pub const RELATED: f32 = 8.;
    pub const INSET: f32 = 12.;
    pub const GROUP: f32 = 16.;
    pub const EDGE: f32 = 24.;
    pub const EDGE_COMPACT: f32 = 16.;

    pub const RADIUS_DETAIL: f32 = 4.;
    pub const RADIUS_CONTROL: f32 = 6.;
    pub const RADIUS_CARD: f32 = 8.;
    pub const RADIUS_COMPOSER: f32 = 22.;
    pub const RADIUS_BUBBLE: f32 = 12.;
    pub const SEND_RADIUS: f32 = 13.;
    pub const SEND_SLOT: f32 = 37.;
    pub const SHELL_HEADER: f32 = 65.;
    pub const SHELL_HEADER_NARROW: f32 = 54.;
    pub const STATUS_STRIP: f32 = 32.;
    pub const READING_MAX: f32 = 1000.;
    pub const READING_MAX_LARGE: f32 = 1080.;
    pub const INSPECTOR: f32 = 263.;
    pub const INSPECTOR_LARGE: f32 = 282.;

    pub const ICON_DENSE: f32 = 14.;
    pub const ICON_ROW: f32 = 16.;
    pub const ICON_NAVIGATION: f32 = 20.;

    pub const CONTROL_DENSE: f32 = 28.;
    pub const CONTROL_SMALL: f32 = 32.;

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct TypeRole {
        pub size: f32,
        pub line: f32,
        pub weight: u16,
        pub tabular: bool,
    }

    const fn role(size: f32, line: f32, weight: u16, tabular: bool) -> TypeRole {
        TypeRole {
            size,
            line,
            weight,
            tabular,
        }
    }

    pub const PAGE_TITLE: TypeRole = role(22., 28., 500, false);
    pub const SECTION_HEADING: TypeRole = role(15., 20., 600, false);
    pub const BODY: TypeRole = role(13., 20., 400, false);
    pub const LABEL: TypeRole = role(12., 16., 600, false);
    pub const METADATA: TypeRole = role(12., 16., 400, false);
    pub const NUMERIC: TypeRole = role(13., 20., 400, true);

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Shadow {
        pub lift: f32,
        pub blur: f32,
        pub spread: f32,
        pub alpha: f32,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Elevation {
        pub highlight: f32,
        pub contact: Shadow,
        pub ambient: Shadow,
    }

    const fn shadow(lift: f32, blur: f32, spread: f32, alpha: f32) -> Shadow {
        Shadow {
            lift,
            blur,
            spread,
            alpha,
        }
    }

    pub const RAISED_DARK: Elevation = Elevation {
        highlight: 0.06,
        contact: shadow(1., 2., 0., 0.40),
        ambient: shadow(6., 20., -4., 0.34),
    };
    pub const RAISED_LIGHT: Elevation = Elevation {
        highlight: 0.70,
        contact: shadow(1., 2., 0., 0.12),
        ambient: shadow(6., 20., -4., 0.10),
    };
    pub const OVERLAY_DARK: Elevation = Elevation {
        highlight: 0.06,
        contact: shadow(2., 3., 0., 0.45),
        ambient: shadow(10., 26., -5., 0.40),
    };
    pub const OVERLAY_LIGHT: Elevation = Elevation {
        highlight: 0.70,
        contact: shadow(2., 3., 0., 0.14),
        ambient: shadow(10., 26., -5., 0.12),
    };
    pub const HOVER_DARK: Elevation = Elevation {
        highlight: 0.10,
        contact: shadow(2., 4., 0., 0.42),
        ambient: shadow(8., 24., -4., 0.38),
    };
    pub const HOVER_LIGHT: Elevation = Elevation {
        highlight: 0.80,
        contact: shadow(2., 4., 0., 0.14),
        ambient: shadow(8., 24., -4., 0.12),
    };

    pub const QUICK_MS: u64 = 140;
    pub const BASE_MS: u64 = 220;
    pub const SPRING_MS: u64 = 320;
    pub const STAGGER_MS: u64 = 30;
    pub const STAGGER_LIMIT: usize = 8;
    pub const SETTLE_MS: u64 = 420;
    pub const SHIMMER_MS: u64 = 1400;
    pub const SPRING_CURVE: [f32; 4] = [0.34, 1.56, 0.64, 1.];
    pub const TAB_GLIDE_MS: u64 = 380;
    pub const CONTENT_MS: u64 = 330;
    pub const VIEWER_MS: u64 = 390;
    pub const REFERENCE_CURVE: [f32; 4] = [0.2, 0.82, 0.26, 1.];
    pub const VIEWER_CURVE: [f32; 4] = [0.19, 0.84, 0.23, 1.];
}

impl ShellPalette {
    pub fn daylight(&self) -> bool {
        let channel = |shift: u32| (self.canvas >> shift) & 0xff;
        channel(16) + channel(8) + channel(0) > 3 * 127
    }

    pub fn raised(&self) -> tokens::Elevation {
        if self.daylight() {
            tokens::RAISED_LIGHT
        } else {
            tokens::RAISED_DARK
        }
    }

    pub fn overlay(&self) -> tokens::Elevation {
        if self.daylight() {
            tokens::OVERLAY_LIGHT
        } else {
            tokens::OVERLAY_DARK
        }
    }

    pub fn hovered(&self) -> tokens::Elevation {
        if self.daylight() {
            tokens::HOVER_LIGHT
        } else {
            tokens::HOVER_DARK
        }
    }

    pub fn chart_series(&self) -> [u32; 6] {
        [
            self.accent_graphic,
            self.success_graphic,
            self.warning_graphic,
            self.note_graphic,
            self.info_graphic,
            self.danger_graphic,
        ]
    }
}

pub fn shell_palette(theme: &str, system_dark: bool) -> ShellPalette {
    match resolve_theme(theme, system_dark) {
        (Appearance::Light, Some("onedark")) => ONEDARK_LIGHT,
        (Appearance::Dark, Some("onedark")) => ONEDARK_DARK,
        (Appearance::Dark, Some("onedark-pro")) => ONEDARK_PRO,
        (Appearance::Light, Some("high-contrast")) => HIGH_CONTRAST_LIGHT,
        (Appearance::Dark, Some("high-contrast")) => HIGH_CONTRAST_DARK,
        (Appearance::Light, _) => LIGHT,
        (Appearance::Dark, _) => DARK,
    }
}

pub fn theme_command(args: &str) -> Result<Option<&'static str>, &'static str> {
    let args = args.trim();
    if args.is_empty() {
        return Ok(None);
    }
    theme_id(args).map(Some).ok_or(THEME_UNLISTED)
}

pub fn theme_description(id: &str) -> Option<&'static str> {
    THEMES
        .iter()
        .find(|(theme, _, _)| *theme == id)
        .map(|(_, _, description)| *description)
}

pub fn tool_disclosures<T: Clone>(parts: &[T], grouping: Grouping) -> Vec<Vec<T>> {
    if parts.is_empty() {
        return Vec::new();
    }
    match grouping {
        Grouping::Auto => vec![parts.to_vec()],
        Grouping::Separate => parts.iter().map(|part| vec![part.clone()]).collect(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffFileNode {
    pub name: String,
    pub path: Option<String>,
    pub children: Vec<DiffFileNode>,
}

pub fn diff_file_tree(paths: &[&str]) -> Vec<DiffFileNode> {
    build_tree(
        &paths
            .iter()
            .map(|path| (*path, path.split('/').collect::<Vec<_>>()))
            .collect::<Vec<_>>(),
    )
}

fn build_tree(entries: &[(&str, Vec<&str>)]) -> Vec<DiffFileNode> {
    let mut names: Vec<&str> = entries
        .iter()
        .filter_map(|(_, parts)| parts.first().copied())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let group = entries
                .iter()
                .filter(|(_, parts)| parts.first() == Some(&name));
            DiffFileNode {
                name: name.into(),
                path: group
                    .clone()
                    .find(|(_, parts)| parts.len() == 1)
                    .map(|(path, _)| (*path).to_owned()),
                children: build_tree(
                    &group
                        .filter(|(_, parts)| parts.len() > 1)
                        .map(|(path, parts)| (*path, parts[1..].to_vec()))
                        .collect::<Vec<_>>(),
                ),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_motion_interpolates_the_pinned_scale_and_translation() {
        let start = appearance_motion(0., false);
        let open = appearance_motion(1., false);
        let exit = appearance_motion(1., true);
        assert_eq!(
            (start.scale, start.offset_y, start.opacity),
            (0.985, 8., 1.)
        );
        assert_eq!((open.scale, open.offset_y, open.opacity), (1., 0., 1.));
        assert_eq!((exit.scale, exit.offset_y, exit.opacity), (0.985, 8., 0.));
        let mid = appearance_motion(0.5, true);
        assert!((mid.scale - 0.9925).abs() < 0.000_01);
        assert_eq!((mid.offset_y, mid.opacity), (4., 0.5));
    }

    #[test]
    fn appearance_swipe_requires_a_downward_mostly_vertical_drag() {
        assert!(appearance_swipe_dismisses(0., 65.));
        assert!(appearance_swipe_dismisses(-30., 70.));
        assert!(!appearance_swipe_dismisses(0., 64.));
        assert!(!appearance_swipe_dismisses(0., -100.));
        assert!(!appearance_swipe_dismisses(40., 80.));
        assert!(!appearance_swipe_dismisses(-41., 80.));
    }

    #[test]
    fn appearance_motion_matches_desktop_cubic_bezier_tokens() {
        assert_eq!(appearance_easing(0., false), 0.);
        assert_eq!(appearance_easing(1., true), 1.);
        for (time, entrance, exit) in [
            (0.25, 0.577_573, 0.098_627),
            (0.5, 0.839_245, 0.324_815),
            (0.75, 0.964_216, 0.630_085),
        ] {
            assert!((appearance_easing(time, false) - entrance).abs() < 0.000_01);
            assert!((appearance_easing(time, true) - exit).abs() < 0.000_01);
        }
    }

    #[test]
    fn expressive_motion_tokens_match_the_desktop_design_front_matter() {
        let design = include_str!("../DESIGN.md");
        let motion = front_matter(design).split_once("\nmotion:").unwrap().1;
        let token = |group: &str, key: &str| {
            motion
                .split_once(&format!("\n  {group}:\n"))
                .unwrap_or_else(|| panic!("motion.{group}"))
                .1
                .lines()
                .take_while(|line| line.starts_with("    "))
                .find_map(|line| line.trim().strip_prefix(&format!("{key}: ")))
                .unwrap_or_else(|| panic!("motion.{group}.{key}"))
                .trim_matches('"')
                .to_owned()
        };
        for (key, value) in [
            ("quick", tokens::QUICK_MS),
            ("base", tokens::BASE_MS),
            ("spring", tokens::SPRING_MS),
            ("stagger", tokens::STAGGER_MS),
            ("settle", tokens::SETTLE_MS),
            ("shimmer", tokens::SHIMMER_MS),
        ] {
            assert_eq!(token("duration", key), format!("{value}ms"), "{key}");
        }
        let [x1, y1, x2, y2] = tokens::SPRING_CURVE;
        assert_eq!(
            token("easing", "spring"),
            format!("cubic-bezier({x1}, {y1}, {x2}, {y2})")
        );
    }

    #[test]
    fn the_spring_overshoots_once_and_comes_to_rest() {
        assert_eq!(spring(0.), 0.);
        assert_eq!(spring(1.), 1.);
        let samples: Vec<f32> = (1..100).map(|step| spring(step as f32 / 100.)).collect();
        let peak = samples.iter().copied().fold(0., f32::max);
        assert!(peak > 1.05 && peak < 1.15, "peak {peak}");
        assert!(spring(0.2) > 0.5, "springs start fast");
        assert!((spring(0.99) - 1.).abs() < 0.01, "settles at rest");
    }

    #[test]
    fn parsing_keeps_valid_fields_and_defaults_the_rest() {
        assert_eq!(Presentation::parse(None), Presentation::default());
        assert_eq!(
            Presentation::parse(Some(&json!([]))),
            Presentation::default()
        );
        let parsed = Presentation::parse(Some(&json!({
            "theme": "onedark-pro",
            "animations": false,
            "thinking": "show",
            "grouping": "none",
            "companion": "auto",
            "diff": {"view": "split", "wrap": "none", "tree": false, "single": true},
        })));
        assert_eq!(
            parsed,
            Presentation {
                theme: "onedark-pro",
                animations: false,
                thinking: true,
                compact_paste: true,
                grouping: Grouping::Separate,
                companion: CompanionLaunch::Auto,
                diff: DiffPreferences {
                    view: DiffView::Split,
                    wrap: false,
                    tree: false,
                    single: true
                },
                ..Presentation::default()
            }
        );
        assert_eq!(Presentation::parse(Some(&parsed.to_json())), parsed);
        let invalid = Presentation::parse(Some(&json!({
            "theme": "neon",
            "animations": "no",
            "thinking": true,
            "grouping": "sometimes",
            "companion": "show",
            "diff": {"view": "wide", "tree": "yes"},
        })));
        assert_eq!(invalid, Presentation::default());
    }

    #[test]
    fn first_launch_opens_context_when_dockable_and_respects_explicit_close() {
        for value in [
            None,
            Some(json!({"theme":"dark"})),
            Some(json!({"companion":"auto"})),
        ] {
            let prefs = Presentation::parse(value.as_ref());
            assert!(prefs.startup_companion_open(780.0));
            assert!(!prefs.startup_companion_open(779.99));
        }
        let closed = PresentationChange::Companion(false).apply(Presentation::default());
        assert!(!Presentation::parse(Some(&closed.to_json())).startup_companion_open(1440.0));
    }

    #[test]
    fn changing_theme_preserves_conversation_scale_density_and_accent() {
        let prefs = Presentation::parse(Some(
            &json!({"accent":"Iris", "density":"Compact", "textSize":"Large"}),
        ));
        let updated = PresentationChange::Theme("light").apply(prefs).to_json();
        assert_eq!(updated["accent"], "Iris");
        assert_eq!(updated["density"], "Compact");
        assert_eq!(updated["textSize"], "Large");
        assert_eq!(updated["theme"], "light");
    }

    #[test]
    fn changes_name_their_unsaved_notice() {
        assert_eq!(
            PresentationChange::Theme("dark").unsaved(),
            "Theme changed for this window; the preference could not be saved."
        );
        assert_eq!(
            PresentationChange::Animations(false).unsaved(),
            "Motion changed for this window; the preference could not be saved."
        );
        assert_eq!(
            PresentationChange::Thinking(true).unsaved(),
            "The display preference applies to this window but could not be saved."
        );
    }

    fn contrast(foreground: u32, background: u32) -> f64 {
        fn luminance(rgb: u32) -> f64 {
            let [r, g, b] = [16, 8, 0].map(|shift| {
                let channel = f64::from((rgb >> shift) & 255u32) / 255.;
                if channel <= 0.04045 {
                    channel / 12.92
                } else {
                    ((channel + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        let (a, b) = (luminance(foreground), luminance(background));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn daylight_success_ink_matches_sage_and_reads_on_success_tonal() {
        let palette = shell_palette("light", false);
        assert_eq!(palette.success_ink, 0x245c3e);
        assert!(contrast(palette.success_ink, palette.success_tonal) >= 4.5);
    }

    fn luminance(rgb: u32) -> f64 {
        contrast(rgb, 0) * 0.05 - 0.05
    }

    #[test]
    fn signal_planes_keep_the_web_values_and_stay_distinct_with_sheets_raised() {
        let dark = shell_palette("dark", true);
        let light = shell_palette("light", false);
        assert_eq!(
            [dark.canvas, dark.chrome, dark.sheet],
            [0x0d0e13, 0x121319, 0x181922]
        );
        assert_eq!(
            [light.canvas, light.chrome, light.sheet],
            [0xf3f3f9, 0xfcfbff, 0xffffff]
        );
        for palette in [dark, light] {
            let [chrome, canvas, sheet] =
                [palette.chrome, palette.canvas, palette.sheet].map(luminance);
            assert!(chrome != canvas && canvas < sheet, "{palette:x?}");
            assert!(luminance(palette.hover) != luminance(palette.selected));
        }
        assert!(!dark.daylight() && light.daylight());
    }

    fn front_matter(design: &str) -> &str {
        design.split("---").nth(1).unwrap()
    }

    fn front_matter_group(design: &str, group: &str) -> Vec<(String, String)> {
        front_matter(design)
            .split_once(&format!("\n{group}:\n"))
            .unwrap_or_else(|| panic!("DESIGN.md declares {group}"))
            .1
            .lines()
            .take_while(|line| line.starts_with("  "))
            .filter_map(|line| line.trim().split_once(": "))
            .map(|(key, value)| (key.to_owned(), value.trim_matches('"').to_owned()))
            .collect()
    }

    fn token(group: &[(String, String)], key: &str) -> f32 {
        let value = &group.iter().find(|(name, _)| name == key).unwrap().1;
        value.trim_end_matches("px").parse().unwrap()
    }

    fn elevation_css(elevation: tokens::Elevation) -> String {
        let layer = |shadow: tokens::Shadow| {
            let spread = if shadow.spread == 0. {
                String::new()
            } else {
                format!(" {}px", shadow.spread)
            };
            format!(
                "0 {}px {}px{spread} rgba(11, 12, 15, {:.2})",
                shadow.lift, shadow.blur, shadow.alpha
            )
        };
        format!(
            "inset 0 1px 0 rgba(255, 255, 255, {:.2}), {}, {}",
            elevation.highlight,
            layer(elevation.contact),
            layer(elevation.ambient)
        )
    }

    #[test]
    fn reference_palette_carries_the_approved_ink_and_green_accent_roles() {
        let dark = shell_palette("dark", true);
        let light = shell_palette("light", false);
        assert_eq!(
            [
                dark.hover,
                dark.ink,
                dark.secondary_ink,
                dark.accent_solid,
                dark.success_ink
            ],
            [0x22232e, 0xf2f2fa, 0xb4b6c7, 0x73e3bd, 0x73e3bd]
        );
        assert_eq!(
            [
                light.hover,
                light.ink,
                light.secondary_ink,
                light.accent_solid,
                light.success_ink
            ],
            [0xededf8, 0x191927, 0x4d5065, 0x077c60, 0x245c3e]
        );
    }

    #[test]
    fn the_shell_header_shrinks_only_at_the_narrow_breakpoint() {
        assert_eq!(shell_header_height(1363.), 65.);
        assert_eq!(shell_header_height(950.), 65.);
        assert_eq!(shell_header_height(701.), 65.);
        assert_eq!(shell_header_height(700.), 54.);
        assert_eq!(shell_header_height(480.), 54.);
    }

    #[test]
    fn the_reading_track_and_inspector_widen_together_from_1600_points() {
        assert_eq!(reading_layout(1599.), (1000., 263.));
        assert_eq!(reading_layout(1600.), (1080., 282.));
    }

    #[test]
    fn reference_geometry_and_motion_match_the_desktop_design_front_matter() {
        let design = include_str!("../DESIGN.md");
        let layout = front_matter_group(design, "layout");
        for (key, value) in [
            ("shell-header", tokens::SHELL_HEADER),
            ("shell-header-narrow", tokens::SHELL_HEADER_NARROW),
            ("status-strip", tokens::STATUS_STRIP),
            ("reading-max", tokens::READING_MAX),
            ("reading-max-large", tokens::READING_MAX_LARGE),
            ("reference-inspector", tokens::INSPECTOR),
            ("reference-inspector-large", tokens::INSPECTOR_LARGE),
            ("composer-send", tokens::SEND_SLOT),
        ] {
            assert_eq!(token(&layout, key), value, "layout.{key}");
        }
        let rounded = front_matter_group(design, "rounded");
        assert_eq!(token(&rounded, "send"), tokens::SEND_RADIUS);
        let motion = front_matter(design).split_once("\nmotion:\n").unwrap().1;
        let line = |prefix: &str| {
            motion
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix))
                .unwrap_or_else(|| panic!("motion.{prefix}"))
                .trim_matches('"')
                .to_owned()
        };
        for (key, value) in [
            ("tab-glide: ", tokens::TAB_GLIDE_MS),
            ("content: ", tokens::CONTENT_MS),
            ("viewer: ", tokens::VIEWER_MS),
        ] {
            assert_eq!(line(key), format!("{value}ms"), "{key}");
        }
        let curve = |[x1, y1, x2, y2]: [f32; 4]| format!("cubic-bezier({x1}, {y1}, {x2}, {y2})");
        assert_eq!(line("reference: "), curve(tokens::REFERENCE_CURVE));
        assert_eq!(line("viewer-flip: "), curve(tokens::VIEWER_CURVE));
    }

    #[test]
    fn the_reference_curve_decelerates_without_overshoot() {
        let samples: Vec<f32> = (0..=20)
            .map(|step| ease(tokens::REFERENCE_CURVE, step as f32 / 20.))
            .collect();
        assert_eq!((samples[0], samples[20]), (0., 1.));
        assert!(samples.windows(2).all(|pair| pair[1] >= pair[0]));
        assert!(samples.iter().all(|value| *value <= 1.0001));
        assert!(samples[4] > 0.5, "starts fast: {}", samples[4]);
    }

    #[test]
    fn shared_tokens_match_the_desktop_design_front_matter() {
        let design = include_str!("../DESIGN.md");
        let spacing = front_matter_group(design, "spacing");
        for (key, value) in [
            ("hairline", tokens::HAIRLINE),
            ("tight", tokens::TIGHT),
            ("related", tokens::RELATED),
            ("inset", tokens::INSET),
            ("group", tokens::GROUP),
            ("edge", tokens::EDGE),
            ("edge-compact", tokens::EDGE_COMPACT),
        ] {
            assert_eq!(token(&spacing, key), value, "spacing.{key}");
        }
        assert_eq!(
            spacing.len(),
            7,
            "every spacing token has a native constant"
        );
        let rounded = front_matter_group(design, "rounded");
        for (key, value) in [
            ("detail", tokens::RADIUS_DETAIL),
            ("control", tokens::RADIUS_CONTROL),
            ("card", tokens::RADIUS_CARD),
            ("composer", tokens::RADIUS_COMPOSER),
            ("bubble", tokens::RADIUS_BUBBLE),
        ] {
            assert_eq!(token(&rounded, key), value, "rounded.{key}");
        }
        let icons = front_matter_group(design, "icons");
        for (key, value) in [
            ("dense", tokens::ICON_DENSE),
            ("row", tokens::ICON_ROW),
            ("navigation", tokens::ICON_NAVIGATION),
        ] {
            assert_eq!(token(&icons, key), value, "icons.{key}");
        }
        let controls = front_matter_group(design, "controls");
        assert_eq!(token(&controls, "height-dense"), tokens::CONTROL_DENSE);
        assert_eq!(token(&controls, "height-sm"), tokens::CONTROL_SMALL);
        let typography = front_matter(design)
            .split_once("\ntypography:\n")
            .unwrap()
            .1;
        for (name, role) in [
            ("page-title", tokens::PAGE_TITLE),
            ("section-heading", tokens::SECTION_HEADING),
            ("body", tokens::BODY),
            ("label", tokens::LABEL),
            ("metadata", tokens::METADATA),
            ("numeric", tokens::NUMERIC),
        ] {
            let block: Vec<String> = format!("\n{typography}")
                .split_once(&format!("\n  {name}:\n"))
                .unwrap_or_else(|| panic!("typography.{name}"))
                .1
                .lines()
                .take_while(|line| line.starts_with("    "))
                .map(|line| line.trim().to_owned())
                .collect();
            let has = |line: String| block.contains(&line);
            assert!(has(format!("fontSize: \"{}px\"", role.size)), "{name} size");
            assert!(
                has(format!("lineHeight: \"{}px\"", role.line)),
                "{name} line"
            );
            assert_eq!(
                has(format!("fontWeight: {}", role.weight)),
                role.weight != 400,
                "{name} weight"
            );
            assert_eq!(
                has("fontFeature: \"tnum\"".into()),
                role.tabular,
                "{name} figures"
            );
        }
        let elevation = front_matter_group(design, "elevation");
        let css = |key: &str| {
            elevation
                .iter()
                .find(|(name, _)| name == key)
                .unwrap()
                .1
                .clone()
        };
        assert_eq!(css("raised"), elevation_css(tokens::RAISED_DARK));
        assert_eq!(css("overlay"), elevation_css(tokens::OVERLAY_DARK));
        assert_eq!(css("hover"), elevation_css(tokens::HOVER_DARK));
        let light = front_matter(design)
            .split_once("\n  light:\n")
            .unwrap()
            .1
            .split_once("\n    elevation:\n")
            .unwrap()
            .1;
        for (key, value) in [
            ("raised", tokens::RAISED_LIGHT),
            ("overlay", tokens::OVERLAY_LIGHT),
            ("hover", tokens::HOVER_LIGHT),
        ] {
            let expected = format!("{key}: \"{}\"", elevation_css(value));
            assert!(
                light
                    .lines()
                    .take_while(|line| line.starts_with("      "))
                    .any(|line| line.trim() == expected),
                "light elevation.{key}"
            );
        }
        let palette = shell_palette("dark", true);
        let roles = [
            ("accent-graphic", palette.accent_graphic),
            ("success-graphic", palette.success_graphic),
            ("warning-graphic", palette.warning_graphic),
            ("note-graphic", palette.note_graphic),
            ("info-graphic", palette.info_graphic),
            ("danger-graphic", palette.danger_graphic),
        ];
        for (index, color) in palette.chart_series().into_iter().enumerate() {
            let reference = front_matter(design)
                .split_once(&format!("\n  chart-series-{}:\n", index + 1))
                .unwrap_or_else(|| panic!("chart-series-{}", index + 1))
                .1
                .lines()
                .next()
                .unwrap()
                .trim()
                .to_owned();
            let (role, value) = roles[index];
            assert_eq!(color, value, "chart-series-{}", index + 1);
            assert_eq!(reference, format!("backgroundColor: \"{{colors.{role}}}\""));
        }
    }

    #[test]
    fn signal_text_and_action_contrast_hold_across_the_paper_stack() {
        for palette in [DARK, LIGHT] {
            for plane in [
                palette.canvas,
                palette.chrome,
                palette.sheet,
                palette.recess,
                palette.hover,
                palette.selected,
                palette.current,
            ] {
                for text in [
                    palette.ink,
                    palette.secondary_ink,
                    palette.tertiary_ink,
                    palette.current_ink,
                    palette.success_ink,
                    palette.warning_ink,
                    palette.danger_ink,
                ] {
                    assert!(contrast(text, plane) >= 4.5, "{text:06x} on {plane:06x}");
                }
                for mark in [
                    palette.accent_graphic,
                    palette.success_graphic,
                    palette.danger_graphic,
                    palette.focus,
                ] {
                    assert!(contrast(mark, plane) >= 3., "{mark:06x} on {plane:06x}");
                }
            }
            assert!(contrast(palette.on_accent, palette.accent_solid) >= 4.5);
        }
    }

    #[test]
    fn shell_palette_matches_all_desktop_design_roles() {
        let design = include_str!("../DESIGN.md");
        let themes = [
            ("light", Some("light")),
            ("dark", None),
            ("onedark-light", Some("onedark-light")),
            ("onedark-dark", Some("onedark-dark")),
            ("onedark-pro", Some("onedark-pro-dark")),
            ("high-contrast-light", Some("high-contrast-light")),
            ("high-contrast-dark", Some("high-contrast-dark")),
        ];
        for (theme, heading) in themes {
            let (colors, indentation) = if let Some(heading) = heading {
                (
                    design
                        .split_once(&format!("  {heading}:\n    colors:\n"))
                        .unwrap()
                        .1,
                    "      ",
                )
            } else {
                (design.split_once("colors:\n").unwrap().1, "  ")
            };
            let palette = shell_palette(theme, false);
            assert_eq!(palette, shell_palette(theme, true));
            for (role, value) in [
                ("plane-canvas", palette.canvas),
                ("plane-chrome", palette.chrome),
                ("line-field", palette.field_edge),
                ("plane-sheet", palette.sheet),
                ("plane-recess", palette.recess),
                ("line-dot", palette.dot),
                ("ink", palette.ink),
                ("line-divider", palette.divider),
                ("line-subtle", palette.subtle),
                ("ink-secondary", palette.secondary_ink),
                ("ink-tertiary", palette.tertiary_ink),
                ("accent-solid", palette.accent_solid),
                ("accent-solid-hover", palette.accent_solid_hover),
                ("on-accent", palette.on_accent),
                ("warning-solid", palette.warning_solid),
                ("warning-solid-hover", palette.warning_solid_hover),
                ("on-warning", palette.on_warning),
                ("plane-hover", palette.hover),
                ("plane-selected", palette.selected),
                ("accent-tonal", palette.current),
                ("accent-ink", palette.current_ink),
                ("focus", palette.focus),
                ("accent-graphic", palette.accent_graphic),
                ("accent-line", palette.accent_line),
                ("success-graphic", palette.success_graphic),
                ("success-ink", palette.success_ink),
                ("success-tonal", palette.success_tonal),
                ("success-line", palette.success_line),
                ("warning-graphic", palette.warning_graphic),
                ("warning-tonal", palette.warning_tonal),
                ("warning-ink", palette.warning_ink),
                ("danger-graphic", palette.danger_graphic),
                ("danger-tonal", palette.danger_tonal),
                ("danger-ink", palette.danger_ink),
            ] {
                let expected = format!("{indentation}{role}: \"#{value:06x}\"");
                assert!(
                    colors
                        .lines()
                        .take_while(|line| line.starts_with(indentation))
                        .any(|line| line == expected),
                    "{theme} must use the documented {role}"
                );
            }
            let selection = palette.selection;
            let prefix = format!(
                "{indentation}selection: \"rgba({}, {}, {}, ",
                (selection >> 24) & 0xff,
                (selection >> 16) & 0xff,
                (selection >> 8) & 0xff
            );
            let alpha = colors
                .lines()
                .take_while(|line| line.starts_with(indentation))
                .find_map(|line| line.strip_prefix(&prefix)?.strip_suffix(")\""))
                .and_then(|alpha| alpha.parse::<f32>().ok())
                .unwrap_or_else(|| panic!("{theme} must use the documented selection"));
            assert_eq!((alpha * 255.).round() as u32, selection & 0xff);
        }
        assert_eq!(
            shell_palette("system", false),
            shell_palette("light", false)
        );
        assert_eq!(shell_palette("system", true), shell_palette("dark", true));
    }

    #[test]
    fn themes_resolve_and_commands_accept_only_listed_ids() {
        assert_eq!(resolve_theme("system", true), (Appearance::Dark, None));
        assert_eq!(resolve_theme("system", false), (Appearance::Light, None));
        assert_eq!(
            resolve_theme("high-contrast-light", true),
            (Appearance::Light, Some("high-contrast"))
        );
        assert_eq!(
            resolve_theme("onedark-pro", false),
            (Appearance::Dark, Some("onedark-pro"))
        );
        assert_eq!(theme_command("  "), Ok(None));
        assert_eq!(theme_command("onedark-dark"), Ok(Some("onedark-dark")));
        assert_eq!(theme_command("neon"), Err(THEME_UNLISTED));
        assert_eq!(theme_description("light"), Some("Default light palette."));
    }

    #[test]
    fn tool_calls_group_or_separate() {
        assert!(tool_disclosures::<u8>(&[], Grouping::Auto).is_empty());
        assert_eq!(tool_disclosures(&[1, 2], Grouping::Auto), vec![vec![1, 2]]);
        assert_eq!(
            tool_disclosures(&[1, 2], Grouping::Separate),
            vec![vec![1], vec![2]]
        );
    }

    #[test]
    fn diff_paths_form_a_sorted_tree() {
        let tree = diff_file_tree(&["src/b.rs", "README.md", "src/a.rs", "src"]);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, "README.md");
        assert_eq!(tree[0].path.as_deref(), Some("README.md"));
        assert_eq!(tree[1].name, "src");
        assert_eq!(tree[1].path.as_deref(), Some("src"));
        let children: Vec<_> = tree[1]
            .children
            .iter()
            .map(|node| (node.name.as_str(), node.path.as_deref()))
            .collect();
        assert_eq!(
            children,
            vec![("a.rs", Some("src/a.rs")), ("b.rs", Some("src/b.rs"))]
        );
    }
}
