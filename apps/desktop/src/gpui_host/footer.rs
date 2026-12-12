//! The status footer: one quiet row under every page that carries the Session's agent, model,
//! autonomy and resource state on the left and its context, cache, Usage and Commands on the
//! right. Every value comes from a reported read; a missing value is omitted or `unreported`.

use gpui::{FontWeight, Stateful};

use super::*;
use crate::{
    companion::SessionPolicy,
    presentation::ShellPalette,
    ui::{SpeedTier, TeamChild},
};

const GAP: f32 = 24.;
const CHAR: f32 = 7.3;
const INSET: f32 = 20.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Tone {
    Strong,
    Plain,
    Sage,
    Caution,
    Accent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Bolt {
    Standard,
    Fast,
    Ultrafast,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Item {
    pub id: &'static str,
    pub key: Option<&'static str>,
    pub value: String,
    pub tone: Tone,
    pub bolt: Option<Bolt>,
}

impl Item {
    fn new(
        id: &'static str,
        key: Option<&'static str>,
        value: impl Into<String>,
        tone: Tone,
    ) -> Self {
        Self {
            id,
            key,
            value: value.into(),
            tone,
            bolt: None,
        }
    }

    pub(crate) fn text(&self) -> String {
        match (self.key, self.bolt) {
            (Some(key), _) => format!("{key} {}", self.value),
            (None, Some(_)) => format!("ϟ {}", self.value),
            (None, None) => self.value.clone(),
        }
    }

    fn width(&self) -> f32 {
        self.text().chars().count() as f32 * CHAR
    }
}

/// What the footer can report, gathered from resident state.
#[derive(Default)]
pub(crate) struct Facts<'a> {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<SpeedTier>,
    pub policy: Option<&'a SessionPolicy>,
    pub draft_approval: Option<&'static str>,
    pub children: Option<&'a [TeamChild]>,
    pub shells: Option<usize>,
    pub context: Option<u64>,
    pub cache_tenths: Option<Option<u16>>,
    pub update: Option<ui::UpdateNotice>,
}

/// Left and right footer items. The left side lists agent, model, approval, execution, Goal,
/// defer, subagents and shells; the right side lists context, cache, Usage and Commands.
pub(crate) fn items(facts: &Facts<'_>) -> (Vec<Item>, Vec<Item>) {
    let mut left = vec![Item::new(
        "composer-agent",
        None,
        facts
            .agent
            .clone()
            .unwrap_or_else(|| "Default agent".into()),
        Tone::Strong,
    )];
    if let Some(name) = &facts.model {
        let mut model = Item::new(
            "composer-model",
            None,
            facts
                .effort
                .as_ref()
                .map_or_else(|| name.clone(), |effort| format!("{name} {effort}")),
            Tone::Plain,
        );
        model.bolt = Some(match facts.speed {
            Some(SpeedTier::Fast) => Bolt::Fast,
            Some(SpeedTier::Ultrafast) => Bolt::Ultrafast,
            None => Bolt::Standard,
        });
        left.push(model);
    }
    match facts.policy {
        Some(policy) => {
            let (goal, approval, _) = SessionPolicy::labels(Some(policy));
            left.push(Item::new(
                "composer-approval",
                Some("Approval:"),
                approval,
                Tone::Strong,
            ));
            left.push(Item::new(
                "composer-execution",
                None,
                policy.execution.label(),
                if policy.execution == ui::ExecutionMode::Sandboxed {
                    Tone::Sage
                } else {
                    Tone::Caution
                },
            ));
            let goal = goal.strip_prefix("Goal · ").unwrap_or(&goal).to_lowercase();
            left.push(Item::new(
                "composer-goal",
                Some("Goal"),
                goal,
                if policy.goal.is_some() {
                    Tone::Accent
                } else {
                    Tone::Plain
                },
            ));
            left.push(Item::new(
                "footer-defer",
                Some("defer"),
                if policy.deferred { "on" } else { "off" },
                if policy.deferred {
                    Tone::Accent
                } else {
                    Tone::Plain
                },
            ));
        }
        None => {
            if let Some(approval) = facts.draft_approval {
                left.push(Item::new(
                    "composer-approval",
                    Some("Approval:"),
                    approval,
                    Tone::Strong,
                ));
            }
        }
    }
    if let Some(children) = facts.children {
        let active = children
            .iter()
            .filter(|child| matches!(child.status.as_str(), "running" | "busy" | "pending"))
            .count();
        left.push(Item::new(
            "footer-subagents",
            Some("subagents"),
            active.to_string(),
            Tone::Strong,
        ));
    }
    if let Some(shells) = facts.shells {
        left.push(Item::new(
            "footer-shells",
            Some("shells"),
            shells.to_string(),
            Tone::Strong,
        ));
    }
    let mut right = Vec::new();
    if let Some(notice) = &facts.update {
        right.push(Item::new(
            "footer-update",
            None,
            notice.label(),
            Tone::Accent,
        ));
    }
    if let Some(hit) = facts.cache_tenths {
        right.extend([
            Item::new(
                "companion-context",
                Some("ctx"),
                facts
                    .context
                    .map_or_else(|| "unreported".into(), |percent| format!("{percent}%")),
                if facts.context.is_some() {
                    Tone::Sage
                } else {
                    Tone::Plain
                },
            ),
            Item::new(
                "footer-cache",
                Some("cache"),
                match hit {
                    Some(tenths) => format!("{}%", tenths / 10),
                    _ => "unreported".into(),
                },
                if hit.is_some() {
                    Tone::Accent
                } else {
                    Tone::Plain
                },
            ),
        ]);
    }
    right.extend([
        Item::new("footer-usage", None, "Usage", Tone::Strong),
        Item::new("commands", None, "Commands", Tone::Strong),
    ]);
    (left, right)
}

/// Drops left items from the tail until both sides fit `width` with their fixed gaps; the gaps
/// themselves never shrink.
pub(crate) fn fit(mut left: Vec<Item>, right: &[Item], width: f32) -> Vec<Item> {
    let span = |items: &[Item]| {
        items.iter().map(Item::width).sum::<f32>() + GAP * items.len().saturating_sub(1) as f32
    };
    let budget = width - 2. * INSET - span(right) - GAP;
    while left.len() > 1 && span(&left) > budget {
        left.pop();
    }
    left
}

impl Desktop {
    pub(super) fn footer_facts(&self) -> Facts<'_> {
        let state = &self.state;
        let selected = state.chat.session.as_ref().map(|row| row.id.as_str());
        let context = view::displayable(&state.chat.context, &state.connection)
            .and_then(Option::as_ref)
            .filter(|report| report.stale.is_none());
        let catalog = view::displayable(&state.models, &state.connection)
            .filter(|catalog| catalog.source == self.model_source());
        let reported = context
            .filter(|report| selected.is_some() && !report.model.is_empty())
            .map(|report| ui::ModelChoice {
                identity: ui::ModelIdentity {
                    id: report.model.clone(),
                    provider_id: report.provider.clone(),
                },
                profile: None,
                variant: report.variant.clone(),
            });
        let choice = if selected.is_some() {
            catalog
                .and_then(|catalog| catalog.current.as_ref())
                .or(reported.as_ref())
        } else {
            self.staged_model_choice()
                .or_else(|| catalog.and_then(|catalog| catalog.default.as_ref()))
        };
        let selected_model = choice.and_then(|choice| {
            let catalog = catalog?;
            let item = catalog
                .items
                .iter()
                .find(|item| item.identity == choice.identity)?;
            Some((catalog, item))
        });
        let model = selected_model
            .map(|(catalog, item)| {
                let provider = management::provider_display_name(
                    &item.identity.provider_id,
                    view::visible(&state.system, state.connection.revision()),
                );
                let name = crate::model_picker::display_name(&catalog.items, item);
                view::safe_text(&format!("{provider}/{name}"))
            })
            .or_else(|| {
                choice.map(|choice| {
                    let provider = management::provider_display_name(
                        &choice.identity.provider_id,
                        view::visible(&state.system, state.connection.revision()),
                    );
                    view::safe_text(&format!("{provider}/{}", choice.identity.id))
                })
            });
        let speed =
            selected_model.and_then(|(_, item)| item.speed.as_ref().map(|speed| speed.tier));
        let agent = view::displayable(&state.chat.transcript, &state.connection)
            .filter(|_| selected.is_some())
            .and_then(|messages| {
                messages
                    .iter()
                    .rev()
                    .find(|message| !message.from_user && !message.author.is_empty())
                    .map(|message| view::safe_text(&message.author))
            });
        let team = view::displayable(&state.team, &state.connection)
            .filter(|team| selected == Some(team.session_id.as_str()));
        let draft_approval = (selected.is_none() && state.connection.revision().is_some())
            .then_some(match self.draft.autonomy {
                None => "Default",
                Some(ui::Autonomy::Manual) => "Always Ask",
                Some(ui::Autonomy::ApproveForMe) => "Approve for me",
                Some(ui::Autonomy::Auto) => "Auto",
            });
        Facts {
            agent,
            model,
            effort: choice
                .and_then(|choice| choice.variant.as_deref())
                .map(view::safe_text),
            speed,
            policy: selected.and(self.current_companion_policy()),
            draft_approval,
            children: team.map(|team| team.children.as_slice()),
            shells: team.map(|team| {
                team.shells
                    .iter()
                    .filter(|shell| shell.status == "running")
                    .count()
            }),
            context: context.and_then(|report| {
                crate::companion::context_meter(report.used, report.limit)
                    .map(|(_, percent, _)| percent)
            }),
            cache_tenths: selected.map(|_| {
                view::displayable(&state.chat.context_transcript, &state.connection)
                    .and_then(|transcript| transcript.cache.as_ref())
                    .and_then(|cache| cache.hit_tenths)
            }),
            update: state.desktop_update.notice(),
        }
    }

    fn footer_action(&self, id: &str) -> Option<Action> {
        if self.tools.is_some() {
            return None;
        }
        let session = self.state.chat.session.is_some();
        let context = Action::Companion(companion::Action::Show(crate::companion::Tab::Context));
        Some(match id {
            "composer-agent" => Action::System(management::Tab::AgentsSkills),
            "composer-model" => Action::Pane(Pane::Models),
            "composer-approval" if !session => Action::Autonomy(match self.draft.autonomy {
                None => Some(ui::Autonomy::Manual),
                Some(ui::Autonomy::Manual) => Some(ui::Autonomy::ApproveForMe),
                Some(ui::Autonomy::ApproveForMe) => Some(ui::Autonomy::Auto),
                Some(ui::Autonomy::Auto) => None,
            }),
            "composer-approval" | "composer-execution" | "composer-goal" | "footer-defer" => {
                context
            }
            "footer-subagents" | "footer-shells" => Action::Intent(Intent::Show(Page::Team)),
            "companion-context" if session => Action::Companion(companion::Action::Context),
            "footer-cache" if session => context,
            "footer-usage" => Action::Intent(Intent::Show(Page::Usage)),
            "footer-update" => Action::ShowUpdates,
            "commands" => Action::Palette,
            _ => return None,
        })
    }

    fn footer_item(&self, item: &Item, palette: ShellPalette) -> AnyElement {
        let value_ink = match item.tone {
            Tone::Strong => palette.ink,
            Tone::Plain => palette.secondary_ink,
            Tone::Sage => palette.success_ink,
            Tone::Caution => palette.warning_ink,
            Tone::Accent => palette.current_ink,
        };
        let strong = matches!(item.tone, Tone::Strong | Tone::Sage | Tone::Caution);
        let body = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .whitespace_nowrap()
            .when_some(item.key, |row, key| {
                row.child(div().text_color(rgb(palette.tertiary_ink)).child(key))
            })
            .when_some(item.bolt, |row, bolt| {
                row.child(
                    div()
                        .text_color(rgb(match bolt {
                            Bolt::Fast => palette.accent_graphic,
                            Bolt::Ultrafast => palette.note_graphic,
                            Bolt::Standard => palette.tertiary_ink,
                        }))
                        .child("ϟ"),
                )
            })
            .child(
                div()
                    .when(item.id == "companion-context", |value| {
                        value.scene_probe("companion-context-values")
                    })
                    .text_color(rgb(value_ink))
                    .when(strong, |value| value.font_weight(FontWeight::SEMIBOLD))
                    .child(item.value.clone()),
            );
        let label = match item.bolt {
            Some(_) => format!("Model: {}", item.value),
            None => item.text(),
        };
        let Some(action) = self.footer_action(item.id) else {
            return div()
                .id(item.id)
                .scene_probe(item.id)
                .role(Role::Status)
                .aria_label(label)
                .child(body)
                .into_any_element();
        };
        let sender = self.sender.clone();
        let button: Stateful<Div> = gpui_view::action_button_with_body(
            item.id.into(),
            body,
            label,
            None,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
        .flex()
        .items_center()
        .h(px(24.))
        .px_1()
        .py_0()
        .rounded(px(4.))
        .hover(move |style| style.bg(rgb(palette.hover)))
        .focus_visible(move |style| style.shadow(shell::glow(palette)));
        if item.id == "companion-context" {
            return button
                .aria_expanded(self.companion.state.open)
                .track_focus(self.companion_toggle_focus())
                .into_any_element();
        }
        button.into_any_element()
    }

    pub(super) fn status_footer(&self, palette: ShellPalette, width: f32) -> Stateful<Div> {
        let (left, right) = items(&self.footer_facts());
        let left = fit(left, &right, width);
        div()
            .id("status-footer")
            .scene_probe("status-footer")
            .role(Role::Group)
            .aria_label("Session status")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(36.))
            .px(px(INSET - 4.))
            .bg(rgb(palette.canvas))
            .border_t_1()
            .border_color(rgb(palette.divider))
            .font_family("Menlo")
            .text_size(px(12.))
            .line_height(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(GAP - 8.))
                    .min_w_0()
                    .overflow_hidden()
                    .children(left.iter().map(|item| self.footer_item(item, palette))),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(GAP - 8.))
                    .children(right.iter().map(|item| self.footer_item(item, palette))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(execution: ui::ExecutionMode, deferred: bool) -> SessionPolicy {
        SessionPolicy {
            configured_modes: None,
            goal: None,
            goal_accepted: None,
            goal_request: None,
            revision: Some(1),
            permissions: "manual".into(),
            guardrails: "manual".into(),
            answers: "manual".into(),
            deferred,
            execution,
        }
    }

    fn texts(items: &[Item]) -> Vec<String> {
        items.iter().map(Item::text).collect()
    }

    #[test]
    fn an_update_notice_leads_the_right_side_only_while_reported() {
        let (_, right) = items(&Facts::default());
        assert!(right.iter().all(|item| item.id != "footer-update"));
        let (_, right) = items(&Facts {
            update: Some(ui::UpdateNotice::Available("8.0.0".into())),
            ..Facts::default()
        });
        assert_eq!(right[0].id, "footer-update");
        assert_eq!(right[0].text(), "Update 8.0.0");
    }

    #[test]
    fn the_footer_reports_policy_resources_and_leaves_missing_telemetry_unreported() {
        let policy = policy(ui::ExecutionMode::Sandboxed, false);
        let children = vec![
            TeamChild {
                status: "running".into(),
                ..TeamChild::default()
            },
            TeamChild {
                status: "completed".into(),
                ..TeamChild::default()
            },
        ];
        let (left, right) = items(&Facts {
            agent: Some("build".into()),
            model: Some("claude-opus".into()),
            effort: Some("high".into()),
            speed: Some(SpeedTier::Fast),
            policy: Some(&policy),
            children: Some(&children),
            shells: Some(1),
            context: Some(33),
            cache_tenths: Some(None),
            ..Facts::default()
        });
        assert_eq!(
            texts(&left),
            [
                "build",
                "ϟ claude-opus high",
                "Approval: Always Ask",
                "Sandboxed",
                "Goal off",
                "defer off",
                "subagents 1",
                "shells 1",
            ]
        );
        assert_eq!(left[1].bolt, Some(Bolt::Fast));
        assert_eq!(left[3].tone, Tone::Sage);
        assert_eq!(
            texts(&right),
            ["ctx 33%", "cache unreported", "Usage", "Commands"]
        );
    }

    #[test]
    fn unknown_reads_are_omitted_or_unreported_and_never_zero() {
        let (left, right) = items(&Facts::default());
        assert_eq!(texts(&left), ["Default agent"]);
        assert!(left.iter().all(|item| item.id != "composer-model"));
        assert_eq!(texts(&right), ["Usage", "Commands"]);
        let (_, session) = items(&Facts {
            cache_tenths: Some(None),
            ..Facts::default()
        });
        assert_eq!(
            texts(&session),
            ["ctx unreported", "cache unreported", "Usage", "Commands"]
        );
        assert!(
            texts(&left)
                .iter()
                .chain(texts(&right).iter())
                .all(|text| !text.ends_with(" 0") && !text.ends_with(" 0%"))
        );
    }

    #[test]
    fn a_full_access_session_reads_as_caution_and_a_cache_ratio_reads_in_whole_percent() {
        let policy = policy(ui::ExecutionMode::FullAccess, true);
        let (left, right) = items(&Facts {
            policy: Some(&policy),
            cache_tenths: Some(Some(816)),
            ..Facts::default()
        });
        let execution = left.iter().find(|item| item.id == "composer-execution");
        assert_eq!(execution.map(|item| item.tone), Some(Tone::Caution));
        assert!(texts(&left).contains(&"defer on".to_owned()));
        assert_eq!(right[1].text(), "cache 81%");
    }

    #[test]
    fn narrow_windows_drop_left_items_from_the_tail_and_keep_the_right_side() {
        let policy = policy(ui::ExecutionMode::Sandboxed, false);
        let (left, right) = items(&Facts {
            agent: Some("build".into()),
            model: Some("claude-opus".into()),
            policy: Some(&policy),
            shells: Some(2),
            context: Some(10),
            cache_tenths: Some(None),
            ..Facts::default()
        });
        let wide = fit(left.clone(), &right, 1600.);
        assert_eq!(wide.len(), left.len());
        let narrow = fit(left.clone(), &right, 900.);
        assert!(narrow.len() < left.len() && !narrow.is_empty());
        assert_eq!(narrow[..], left[..narrow.len()]);
        assert_eq!(fit(left, &right, 10.).len(), 1, "the agent always stays");
    }
}
