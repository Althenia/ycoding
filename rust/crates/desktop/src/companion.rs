use crate::presentation::{COMPANION_DOCK_MIN_WIDTH, Presentation, PresentationChange};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Tab {
    Activity,
    Running,
    Changes,
    #[default]
    Context,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Running => "Running",
            Self::Changes => "Changes",
            Self::Context => "Context",
        }
    }

    pub fn tabs(running: bool) -> Vec<Self> {
        [Self::Activity, Self::Running, Self::Changes, Self::Context]
            .into_iter()
            .filter(|tab| running || *tab != Self::Running)
            .collect()
    }

    pub fn new_chat_text(self) -> &'static str {
        match self {
            Self::Activity | Self::Running => "Activity is available after a Session starts.",
            Self::Changes => "No Session changes are available yet.",
            Self::Context => "Context is not reported until a response is available.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Companion {
    pub open: bool,
    pub tab: Tab,
}

impl Companion {
    pub fn startup(presentation: &Presentation, window_width: f64) -> Self {
        Self {
            open: presentation.startup_companion_open(window_width),
            tab: Tab::Context,
        }
    }

    pub fn docked(window_width: f64) -> bool {
        window_width >= COMPANION_DOCK_MIN_WIDTH
    }

    pub fn set_open(&mut self, open: bool) -> PresentationChange {
        self.open = open;
        PresentationChange::Companion(open)
    }

    pub fn toggle(&mut self) -> PresentationChange {
        self.set_open(!self.open)
    }

    pub fn show(&mut self, tab: Tab) -> PresentationChange {
        self.tab = tab;
        self.set_open(true)
    }

    pub fn context(&mut self) -> PresentationChange {
        let closing = self.open && self.tab == Tab::Context;
        self.tab = Tab::Context;
        self.set_open(!closing)
    }

    pub fn select(&mut self, tab: Tab, running: bool) -> bool {
        if !Tab::tabs(running).contains(&tab) {
            return false;
        }
        self.tab = tab;
        true
    }

    pub fn visible_tab(&self, running: bool) -> Tab {
        if self.tab == Tab::Running && !running {
            Tab::Activity
        } else {
            self.tab
        }
    }

    pub fn toggle_label(&self) -> &'static str {
        if self.open {
            "Close Session companion"
        } else {
            "Open Session companion"
        }
    }
}

pub fn context_label(used: u64, limit: u64) -> String {
    if limit == 0 {
        return "Unknown".into();
    }
    format!(
        "{} · {}%",
        compact(used),
        (used as f64 * 100.0 / limit as f64).round() as u64
    )
}

fn compact(value: u64) -> String {
    let (scaled, suffix) = match value {
        0..1_000 => return value.to_string(),
        1_000..1_000_000 => (value as f64 / 1_000.0, "K"),
        1_000_000..1_000_000_000 => (value as f64 / 1_000_000.0, "M"),
        _ => (value as f64 / 1_000_000_000.0, "B"),
    };
    let text = format!("{scaled:.1}");
    format!("{}{suffix}", text.strip_suffix(".0").unwrap_or(&text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::CompanionLaunch;

    #[test]
    fn toggles_persist_the_launch_choice_and_the_ring_targets_context() {
        let mut companion = Companion::default();
        assert_eq!(companion.toggle(), PresentationChange::Companion(true));
        assert!(companion.open);
        assert_eq!(companion.toggle_label(), "Close Session companion");
        assert_eq!(companion.context(), PresentationChange::Companion(false));
        assert!(!companion.open);
        assert_eq!(
            companion.show(Tab::Changes),
            PresentationChange::Companion(true)
        );
        assert_eq!(companion.tab, Tab::Changes);
        assert_eq!(companion.context(), PresentationChange::Companion(true));
        assert_eq!(companion.tab, Tab::Context);
        assert_eq!(companion.context(), PresentationChange::Companion(false));
        let launched = Presentation {
            companion: CompanionLaunch::Auto,
            ..Presentation::default()
        };
        assert!(Companion::startup(&launched, 1440.0).open);
        assert!(!Companion::startup(&launched, 1000.0).open);
        assert!(!Companion::docked(1180.0));
    }

    #[test]
    fn running_tab_appears_only_while_running() {
        assert_eq!(
            Tab::tabs(false),
            vec![Tab::Activity, Tab::Changes, Tab::Context]
        );
        assert_eq!(Tab::tabs(true).len(), 4);
        let mut companion = Companion::default();
        assert!(!companion.select(Tab::Running, false));
        assert!(companion.select(Tab::Running, true));
        assert_eq!(companion.visible_tab(false), Tab::Activity);
        assert_eq!(
            Tab::Changes.new_chat_text(),
            "No Session changes are available yet."
        );
        assert_eq!(
            Tab::Context.new_chat_text(),
            "Context is not reported until a response is available."
        );
    }

    #[test]
    fn context_labels_compact_counts() {
        assert_eq!(context_label(10, 0), "Unknown");
        assert_eq!(context_label(950, 1_000), "950 · 95%");
        assert_eq!(context_label(12_345, 200_000), "12.3K · 6%");
        assert_eq!(context_label(2_000_000, 4_000_000), "2M · 50%");
    }
}
