use crate::palette::THEMES;
use serde_json::{Value, json};

pub const COMPANION_DOCK_MIN_WIDTH: f64 = 1181.0;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Presentation {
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
            theme: "system",
            animations: true,
            thinking: false,
            compact_paste: true,
            grouping: Grouping::Auto,
            companion: CompanionLaunch::Hide,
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
            companion: if word("companion") == Some("auto") {
                CompanionLaunch::Auto
            } else {
                CompanionLaunch::Hide
            },
            diff,
        }
    }

    pub fn to_json(self) -> Value {
        json!({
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

    pub fn startup_companion_open(&self, window_width: f64) -> bool {
        self.companion == CompanionLaunch::Auto && window_width >= COMPANION_DOCK_MIN_WIDTH
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresentationChange {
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
    pub on_accent: u32,
    pub warning_solid: u32,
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
    fn companion_opens_at_launch_only_when_docked_and_saved_open() {
        let saved = PresentationChange::Companion(true).apply(Presentation::default());
        assert_eq!(saved.companion, CompanionLaunch::Auto);
        assert!(saved.startup_companion_open(1181.0));
        assert!(!saved.startup_companion_open(1180.0));
        assert!(!Presentation::default().startup_companion_open(1440.0));
        let closed = PresentationChange::Companion(false).apply(saved);
        assert_eq!(closed.companion, CompanionLaunch::Hide);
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
                ("on-accent", palette.on_accent),
                ("warning-solid", palette.warning_solid),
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
