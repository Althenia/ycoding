use gpui::{ElementId, FontWeight, Stateful};

use super::*;
use crate::{companion::SessionPolicy, presentation::ShellPalette, ui::SpeedTier};

const GAP: f32 = 20.;
const GAP_COMPACT: f32 = 12.;
const CHAR: f32 = 7.3;
const COMPACT_AGENT_MAX: f32 = 64.;
const COMPACT_MODEL_MAX: f32 = 96.;
const MODEL_SLOT: f32 = 196.;
const INSET: f32 = 20.;
const INSET_COMPACT: f32 = 12.;

fn compact_footer(width: f32) -> bool {
    width < 1100.
}

fn model_slot(compact: bool) -> f32 {
    if compact {
        COMPACT_MODEL_MAX
    } else {
        MODEL_SLOT
    }
}

fn empty_model_slot(items: &[Item]) -> bool {
    items.iter().any(|item| item.id == "composer-approval")
        && !items
            .iter()
            .any(|item| matches!(item.id, "composer-model" | RETRY_MODELS))
}

fn item_limit(id: &str, compact: bool) -> Option<f32> {
    match id {
        "composer-agent" if compact => Some(COMPACT_AGENT_MAX),
        "composer-model" | RETRY_MODELS => Some(model_slot(compact)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FooterMetrics {
    pub gap: f32,
    pub inset: f32,
}

pub(super) fn footer_metrics(width: f32) -> FooterMetrics {
    if compact_footer(width) {
        FooterMetrics {
            gap: GAP_COMPACT,
            inset: INSET_COMPACT,
        }
    } else {
        FooterMetrics {
            gap: GAP,
            inset: INSET,
        }
    }
}

pub(super) fn shows_footer_connection_for(
    page: Page,
    atelier_view: crate::atelier::View,
    has_session: bool,
    has_dot_thread: bool,
    tools_open: bool,
) -> bool {
    !tools_open
        && page == Page::Chat
        && (!has_session || has_dot_thread || atelier_view == crate::atelier::View::Focus)
}

const RETRY_MODELS: &str = "footer-retry-models";

fn retry_action(id: &str) -> Option<Action> {
    matches!(id, "retry-catalog" | RETRY_MODELS).then_some(Action::RetryComposer)
}

fn footer_press(
    sender: async_channel::Sender<Action>,
    id: &'static str,
    body: impl IntoElement,
    label: String,
    action: Action,
) -> Stateful<Div> {
    gpui_view::action_button_with_body(
        id.into(),
        body,
        label,
        None,
        Rc::new(move || {
            let _ = sender.try_send(action.clone());
        }),
    )
}

fn offer_model_retry(left: &mut Vec<Item>) {
    if left
        .iter()
        .all(|item| item.id != "retry-catalog" && item.id != RETRY_MODELS)
    {
        let index = if left.iter().any(|item| item.id == "composer-model") {
            0
        } else {
            left.iter()
                .position(|item| item.id == "composer-agent")
                .map_or(0, |index| index + 1)
        };
        left.insert(
            index,
            Item::new(RETRY_MODELS, None, "Retry models", Tone::Caution),
        );
    }
}

pub(super) fn visible_for_width(id: &str, width: f32) -> bool {
    match id {
        "footer-subagents" | "footer-shells" => width > 1100.,
        "footer-defer" | "composer-goal" => width > 880.,
        "composer-approval" | "composer-execution" | "footer-cache" | "footer-usage" => {
            width > 680.
        }
        _ => true,
    }
}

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
    pub activity_entry: bool,
    pub subagents: Option<u64>,
    pub shells: Option<usize>,
    pub partial_shells: bool,
    pub context: Option<u64>,
    pub cache_tenths: Option<Option<u16>>,
    pub update: Option<ui::UpdateNotice>,
}

fn auto_model_suffix(value: &str) -> Option<&str> {
    value
        .strip_prefix("Auto ")
        .filter(|rest| rest.starts_with('·'))
}

pub(crate) type Items = (Vec<Item>, Vec<Item>);

pub(crate) fn items(facts: &Facts<'_>) -> Items {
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
    let mut right = Vec::new();
    if let Some(notice) = &facts.update {
        right.push(Item::new(
            "footer-update",
            None,
            notice.label(),
            Tone::Accent,
        ));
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
            right.push(Item::new(
                "composer-goal",
                Some("Goal"),
                goal,
                if policy.goal.is_some() {
                    Tone::Accent
                } else {
                    Tone::Plain
                },
            ));
            right.push(Item::new(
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
    if facts.activity_entry && facts.subagents.is_none() && facts.shells.is_none() {
        right.push(Item::new("footer-activity", None, "Activity", Tone::Strong));
    }
    if let Some(active) = facts.subagents {
        right.push(Item::new(
            "footer-subagents",
            Some("subagents"),
            active.to_string(),
            Tone::Strong,
        ));
    }
    if let Some(shells) = facts.shells {
        right.push(Item::new(
            "footer-shells",
            Some("shells"),
            if facts.partial_shells {
                format!("{shells}+")
            } else {
                shells.to_string()
            },
            Tone::Strong,
        ));
    }
    if let Some(hit) = facts.cache_tenths {
        if let Some(percent) = facts.context {
            left.push(Item::new(
                "companion-context",
                Some("ctx"),
                format!("{percent}%"),
                Tone::Sage,
            ));
        }
        if let Some(tenths) = hit {
            left.push(Item::new(
                "footer-cache",
                Some("cache"),
                format!("{}%", tenths / 10),
                Tone::Accent,
            ));
        }
    }
    right.extend([
        Item::new("footer-usage", None, "Usage", Tone::Strong),
        Item::new("commands", None, "Commands", Tone::Strong),
    ]);
    (left, right)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    Ready,
    Responding,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Responding => "Responding",
        }
    }
}

/// The reported run state of the selected Session. An unreported status, a pending gate or a
/// closed connection shows no phase rather than an inferred one.
pub(crate) fn phase(session: Option<&ui::SessionRow>, connected: bool) -> Option<Phase> {
    let row = session.filter(|row| connected && row.status_known && !row.waiting)?;
    Some(if row.running {
        Phase::Responding
    } else {
        Phase::Ready
    })
}

const SHORTCUTS: &str = "Shortcuts";

fn connection_item(connected: bool, activity: &str) -> Item {
    if connected {
        Item::new("footer-connection", None, "Connected", Tone::Sage)
    } else {
        Item::new("footer-connection", None, activity, Tone::Caution)
    }
}

fn connection_item_action(page: Page, tools_open: bool) -> Option<Action> {
    (!tools_open && page == Page::Chat).then_some(Action::ComposerMenu(44))
}

fn fit_with_compact(
    mut left: Vec<Item>,
    right: &[Item],
    width: f32,
    gap: f32,
    inset: f32,
    compact: bool,
) -> Vec<Item> {
    let span = |items: &[Item]| {
        let anchored = items.iter().any(|item| item.id == "composer-approval");
        let item_width = |item: &Item| match item.id {
            "composer-model" | RETRY_MODELS if anchored => model_slot(compact),
            _ => item_limit(item.id, compact)
                .map_or_else(|| item.width(), |limit| item.width().min(limit)),
        };
        let reserved = if empty_model_slot(items) {
            model_slot(compact) + gap
        } else {
            0.
        };
        items.iter().map(item_width).sum::<f32>()
            + gap * items.len().saturating_sub(1) as f32
            + reserved
    };
    let budget = width - 2. * inset - span(right) - gap;
    while left.len() > 1 && span(&left) > budget {
        left.pop();
    }
    left
}

#[cfg(test)]
fn fit_with(left: Vec<Item>, right: &[Item], width: f32, gap: f32, inset: f32) -> Vec<Item> {
    fit_with_compact(left, right, width, gap, inset, false)
}

fn tool_items(state: &State, mut fresh: Items, previous: Option<&Items>) -> Items {
    if state.chat.selected_session.is_none() {
        return fresh;
    }
    if state.chat.session.is_none() {
        let failed = matches!(state.chat.transcript, Read::Failed(_));
        if !failed && let Some(items) = previous {
            return items.clone();
        }
        let label = if failed {
            "Session unavailable"
        } else {
            "Reading Session…"
        };
        fresh.0 = vec![Item::new("footer-session", None, label, Tone::Plain)];
    } else if let Some((left, right)) = previous {
        let snapshot = state.companion.as_ref();
        if snapshot.is_none_or(|data| matches!(data.context, Read::Loading | Read::Unavailable)) {
            let at = fresh
                .0
                .iter()
                .position(|item| matches!(item.id, "companion-context" | "footer-cache"))
                .unwrap_or(fresh.0.len());
            fresh.0.splice(
                at..at,
                left.iter()
                    .filter(|item| matches!(item.id, "composer-approval" | "composer-execution"))
                    .cloned(),
            );
            let at = usize::from(
                fresh
                    .1
                    .first()
                    .is_some_and(|item| item.id == "footer-update"),
            );
            fresh.1.splice(
                at..at,
                right
                    .iter()
                    .filter(|item| matches!(item.id, "composer-goal" | "footer-defer"))
                    .cloned(),
            );
        }
        if snapshot.is_none_or(|data| matches!(data.activity, Read::Loading | Read::Unavailable)) {
            let at = fresh
                .1
                .iter()
                .position(|item| item.id == "footer-usage")
                .unwrap_or(fresh.1.len());
            fresh.1.splice(
                at..at,
                right
                    .iter()
                    .filter(|item| matches!(item.id, "footer-subagents" | "footer-shells"))
                    .cloned(),
            );
        }
    }
    fresh
}

fn activity_facts(state: &State) -> Facts<'_> {
    let Some(session) = state
        .chat
        .session
        .as_ref()
        .filter(|row| state.chat.selected_session.as_ref() == Some(&row.id))
    else {
        return Facts::default();
    };
    let (active, running, partial_shells) = if state.page == Page::Chat
        && let Some(snapshot) = &state.companion
        && snapshot.owner.session == session.id
        && (matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting)
            || crate::companion::Owner::current(state).as_ref() == Some(&snapshot.owner))
        && let Read::Ready(activity) = &snapshot.activity
    {
        (
            activity.active_total,
            activity
                .shells
                .iter()
                .filter(|shell| shell.status == "running")
                .count(),
            activity.subagent_next.is_some()
                || activity.total > activity.children.len() as u64
                || activity.unattributed_shell_count > 0,
        )
    } else if state.page != Page::Chat
        && let Some(team) = view::visible(&state.team, state.connection.revision())
        && team.session_id == session.id
    {
        (
            team.active,
            team.shells
                .iter()
                .filter(|shell| shell.status == "running")
                .count(),
            team.next.is_some()
                || team.total > team.children.len() as u64
                || team.unattributed_shells > 0,
        )
    } else {
        return Facts::default();
    };
    let repository = session
        .directory
        .as_ref()
        .is_some_and(|path| !path.is_empty())
        && !state
            .chat
            .tool_session
            .as_ref()
            .is_some_and(|owner| owner.id == session.id && owner.standalone);
    Facts {
        subagents: Some(active),
        shells: (repository && (running > 0 || !partial_shells)).then_some(running),
        partial_shells,
        ..Facts::default()
    }
}

fn activity_action(id: &str, page: Page, available: bool) -> Option<Action> {
    match (id, page) {
        ("footer-activity" | "footer-subagents" | "footer-shells", Page::Chat) => available
            .then_some(Action::Companion(companion::Action::Show(
                crate::companion::Tab::Activity,
            ))),
        ("footer-subagents" | "footer-shells", _) => Some(Action::Intent(Intent::Show(Page::Team))),
        _ => None,
    }
}

impl Desktop {
    fn activity_entry_available(&self) -> bool {
        self.state.page == Page::Chat
            && self.tools.is_none()
            && self.system.is_none()
            && self.chrome_proposal.is_none()
            && self.appearance_dialog.is_none()
            && self.state.dot_thread.is_none()
            && self.state.chat.session.as_ref().is_some_and(|session| {
                self.state.chat.selected_session.as_ref() == Some(&session.id)
            })
    }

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
        let change = selected.and_then(|id| state.model_changes.get(id));
        let choice = if let Some(change) = change {
            change.choice.as_ref().or(reported.as_ref())
        } else if selected.is_some() {
            catalog
                .and_then(|catalog| catalog.next_choice())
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
                if item.identity.provider_id == "grok" {
                    return view::safe_text(&name);
                }
                view::safe_text(&format!("{provider}/{name}"))
            })
            .or_else(|| {
                choice.map(|choice| {
                    if choice.identity.provider_id == "grok" {
                        return view::safe_text(&ycoding_schema::model::grok_display_name(
                            &choice.identity.id,
                        ));
                    }
                    let provider = management::provider_display_name(
                        &choice.identity.provider_id,
                        view::visible(&state.system, state.connection.revision()),
                    );
                    view::safe_text(&format!("{provider}/{}", choice.identity.id))
                })
            });
        let model = match (change, model) {
            (Some(change), Some(name)) => {
                let label = match change.failure {
                    None => "Applying",
                    Some(
                        crate::workspace::WorkspaceError::NotConfirmed(_)
                        | crate::workspace::WorkspaceError::Reported(_),
                    ) => "Unconfirmed · Review",
                    Some(_) => "Not applied · Retry",
                };
                Some(format!("{label}: {name}"))
            }
            (_, name)
                if catalog.is_some_and(|catalog| {
                    if selected.is_some() {
                        catalog.current.is_none()
                    } else {
                        self.staged_model_choice().is_none()
                    }
                }) =>
            {
                Some(name.map_or_else(|| "Auto".into(), |name| format!("Auto · {name}")))
            }
            (_, name) => name,
        };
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
            activity_entry: self.activity_entry_available(),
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
            ..activity_facts(state)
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
            "retry-catalog" | RETRY_MODELS => return retry_action(id),
            "retry-send" => Action::Intent(Intent::RetrySend(self.state.retry_send.clone()?)),
            "composer-model" => Action::Pane(Pane::Models),
            "composer-approval" if !session => Action::Autonomy(match self.draft.autonomy {
                None => Some(ui::Autonomy::Manual),
                Some(ui::Autonomy::Manual) => Some(ui::Autonomy::ApproveForMe),
                Some(ui::Autonomy::ApproveForMe) => Some(ui::Autonomy::Auto),
                Some(ui::Autonomy::Auto) => None,
            }),
            "composer-goal" => Action::Companion(companion::Action::InspectGoal),
            "composer-approval" | "composer-execution" | "footer-defer" => context,
            "companion-context" if session => Action::Companion(companion::Action::Context),
            "footer-cache" if session => context,
            "footer-usage" => Action::Intent(Intent::Show(Page::Usage)),
            "footer-update" => Action::ShowUpdates,
            "commands" => Action::Palette,
            "footer-shortcuts" => Action::Intent(Intent::Show(Page::Settings)),
            _ => return activity_action(id, self.state.page, self.activity_entry_available()),
        })
    }

    fn footer_item(&self, item: &Item, palette: ShellPalette, compact: bool) -> AnyElement {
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
                            Bolt::Fast => palette.current_ink,
                            Bolt::Ultrafast => palette.note_graphic,
                            Bolt::Standard => palette.tertiary_ink,
                        }))
                        .child("ϟ"),
                )
            })
            .map(|row| {
                let max = item_limit(item.id, compact)
                    .map(|max| if item.bolt.is_some() { max - 18. } else { max });
                let auto = item.bolt.and_then(|_| auto_model_suffix(&item.value));
                let row = row.when(auto.is_some(), |row| {
                    row.child(div().flex_none().text_color(rgb(value_ink)).child("Auto"))
                });
                row.child(
                    div()
                        .when(item.id == "companion-context", |value| {
                            value.scene_probe("companion-context-values")
                        })
                        .when(
                            matches!(item.id, "footer-subagents" | "footer-shells"),
                            |value| value.scene_probe(&format!("{}-{}", item.id, item.value)),
                        )
                        .when_some(max, |value, max| {
                            let max = if auto.is_some() { max - 34. } else { max };
                            value.min_w_0().max_w(px(max)).truncate()
                        })
                        .text_color(rgb(value_ink))
                        .when(strong, |value| value.font_weight(FontWeight::SEMIBOLD))
                        .child(auto.map_or_else(|| item.value.clone(), str::to_owned)),
                )
            });
        let label = match item.bolt {
            Some(_) => format!("Model: {}", item.value),
            None if item.id == "footer-subagents" => {
                format!("Active direct subagents: {}", item.value)
            }
            None if item.id == "footer-shells" => match item.value.strip_suffix('+') {
                Some(count) => format!("Running shells: at least {count} in loaded activity"),
                None => format!(
                    "Running shells in this Session and its direct subagents: {}",
                    item.value
                ),
            },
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
        let activity = matches!(
            action,
            Action::Companion(companion::Action::Show(crate::companion::Tab::Activity))
        );
        let label = if activity && item.id != "footer-activity" {
            format!("Open Activity · {label}")
        } else if activity {
            "Open Activity".into()
        } else {
            label
        };
        let model_hint = (item.id == "composer-model").then(|| icons::hint(&label, palette));
        let button = footer_press(self.sender.clone(), item.id, body, label, action)
            .when_some(model_hint, |button, hint| button.tooltip(hint))
            .when(item.id == "composer-approval", |button| {
                button.track_focus(&self.approval_focus)
            })
            .flex()
            .items_center()
            .h(px(crate::presentation::tokens::STATUS_STRIP))
            .px_0()
            .py_0()
            .rounded(px(0.))
            .when(activity, |button| {
                button.aria_expanded(
                    self.inspector_open()
                        && self.companion.state.tab == crate::companion::Tab::Activity,
                )
            })
            .hover(move |style| style.text_color(rgb(palette.ink)))
            .focus_visible(move |style| style.rounded(px(4.)).shadow(shell::glow(palette)));
        if item.id == "companion-context" {
            return button
                .aria_expanded(self.companion.state.open)
                .track_focus(self.companion_toggle_focus())
                .into_any_element();
        }
        button.into_any_element()
    }

    pub(super) fn follow_tool_footer(&mut self, next: &State) {
        let prior = &self.state;
        let Some(origin) = &next.chat.restoring_origin else {
            self.restoring_footer = None;
            return;
        };
        if !self.tool_page_open()
            || next.page != Page::Chat
            || prior.settings != next.settings
            || prior.chat.selected_session != next.chat.selected_session
            || matches!(next.chat.transcript, Read::Failed(_))
            || next.companion.as_ref().is_some_and(|data| {
                matches!(data.context, Read::Ready(_) | Read::Failed(_))
                    && matches!(data.activity, Read::Ready(_) | Read::Failed(_))
            })
        {
            self.restoring_footer = None;
        } else if prior.connection.revision() != next.connection.revision() {
            self.restoring_footer = prior
                .chat
                .transcript_pages
                .as_ref()
                .filter(|history| {
                    history.page.origin.as_ref() == Some(origin)
                        && Some(&history.page.session) == next.chat.selected_session.as_ref()
                        && prior
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|row| row.id == history.page.session)
                })
                .map(|_| items(&self.footer_facts()));
        }
    }

    pub(super) fn status_footer(&self, palette: ShellPalette, width: f32) -> Stateful<Div> {
        let fresh = items(&self.footer_facts());
        let (mut left, right) = if self.tool_page_open() {
            tool_items(&self.state, fresh, self.restoring_footer.as_ref())
        } else {
            fresh
        };
        if self.state.page == Page::Chat && self.state.dot_thread.is_none() {
            let current = self.state.chat.selected_session.as_ref();
            let changing = current.is_some_and(|id| self.state.model_changes.contains_key(id));
            if changing
                && let Some(index) = left.iter().position(|item| item.id == "composer-model")
            {
                left.swap(0, index);
            }
            let sending = self
                .state
                .chat
                .outbox
                .iter()
                .any(|entry| entry.status == ui::DeliveryStatus::Sending)
                || self.state.send.as_ref().is_some_and(|result| {
                    matches!(result.outcome, ui::SendOutcome::Pending)
                        && current.is_none_or(|id| id == &result.ids.session_id)
                });
            let feedback = if (self.catalog_failed()
                || view::scoped_catalog(
                    &self.state,
                    &self.model_source(),
                    self.mention_directory(),
                )
                .is_some_and(|catalog| catalog.skill_error.is_some()))
                && self
                    .draft
                    .slash_wait(&self.state, &self.model_source(), self.mention_directory())
                    .is_some()
            {
                Some(Item::new(
                    "retry-catalog",
                    None,
                    "Retry discovery",
                    Tone::Caution,
                ))
            } else if self.state.retry_send.is_some() {
                Some(Item::new(
                    "retry-send",
                    None,
                    match self
                        .state
                        .send
                        .as_ref()
                        .filter(|result| {
                            self.state.retry_send.as_ref() == Some(&result.ids.message_id)
                        })
                        .map(|result| &result.outcome)
                    {
                        Some(ui::SendOutcome::Unconfirmed(reason)) => {
                            format!("{reason} · Retry")
                        }
                        _ => "Not sent · Retry".into(),
                    },
                    Tone::Caution,
                ))
            } else if self.companion.pending_goal.is_some()
                || self.draft.command_pending(&self.state)
                || self.state.session_action.busy
            {
                Some(Item::new(
                    "pending-command",
                    None,
                    "Submitting command…",
                    Tone::Plain,
                ))
            } else if sending {
                Some(Item::new(
                    "pending-send",
                    None,
                    if changing {
                        "Queued"
                    } else if self
                        .state
                        .send
                        .as_ref()
                        .is_some_and(|s| matches!(s.outcome, ui::SendOutcome::Unconfirmed(_)))
                    {
                        "Checking delivery…"
                    } else {
                        "Sending…"
                    },
                    Tone::Plain,
                ))
            } else {
                None
            };
            if let Some(item) = feedback {
                left.insert(usize::from(changing).min(left.len()), item);
            }
            if self.catalog_failed() {
                offer_model_retry(&mut left);
            }
        }
        let connected = self.state.connection.revision().is_some();
        let show_connection = shows_footer_connection_for(
            self.state.page,
            self.atelier_view,
            self.state.chat.session.is_some(),
            self.state.dot_thread.is_some(),
            self.tools.is_some(),
        );
        let phase = phase(
            self.state.chat.session.as_ref().filter(|_| {
                self.state.page == Page::Chat
                    && self.state.dot_thread.is_none()
                    && self.tools.is_none()
            }),
            connected,
        )
        .filter(|phase| !(show_connection && connected && *phase == Phase::Ready));
        let metrics = footer_metrics(width);
        let phase_width = phase.map_or(0., |phase| {
            13. + phase.label().chars().count() as f32 * CHAR + metrics.gap
        });
        let conn_item =
            connection_item(connected, view::connection_activity(&self.state.connection));
        let conn_width = if show_connection {
            17. + conn_item.width() + metrics.gap
        } else {
            0.
        };
        let shortcuts = Item::new("footer-shortcuts", None, SHORTCUTS, Tone::Strong);
        left.retain(|item| visible_for_width(item.id, width));
        let right: Vec<Item> = right
            .into_iter()
            .filter(|item| visible_for_width(item.id, width))
            .collect();
        let compact = compact_footer(width);
        let left = fit_with_compact(
            left,
            &right,
            width - phase_width - conn_width - shortcuts.width() - metrics.gap,
            metrics.gap,
            metrics.inset,
            compact,
        );
        let anchored = left.iter().any(|item| item.id == "composer-approval");
        let reserve_model = empty_model_slot(&left);
        div()
            .id("status-footer")
            .scene_probe("status-footer")
            .role(Role::Group)
            .aria_label("Session status")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(metrics.gap))
            .h(px(crate::presentation::tokens::STATUS_STRIP))
            .px(px(metrics.inset))
            .relative()
            .bg(rgb(palette.chrome))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(rgb(palette.divider)),
            )
            .font_family(crate::fonts::MONO_FAMILY)
            .text_size(px(12.))
            .line_height(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(metrics.gap))
                    .min_w_0()
                    .overflow_hidden()
                    .children(phase.map(|phase| self.footer_phase(phase, palette)))
                    .children(
                        show_connection
                            .then(|| self.footer_connection(&conn_item, connected, palette)),
                    )
                    .children(left.iter().flat_map(|item| {
                        let slot = (reserve_model && item.id == "composer-approval").then(|| {
                            div()
                                .flex_none()
                                .w(px(model_slot(compact)))
                                .into_any_element()
                        });
                        let control = self.footer_item(item, palette, compact);
                        let control =
                            if anchored && matches!(item.id, "composer-model" | RETRY_MODELS) {
                                div()
                                    .flex()
                                    .flex_none()
                                    .w(px(model_slot(compact)))
                                    .child(control)
                                    .into_any_element()
                            } else {
                                control
                            };
                        slot.into_iter().chain(std::iter::once(control))
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(metrics.gap))
                    .children(
                        right
                            .iter()
                            .map(|item| self.footer_item(item, palette, compact)),
                    )
                    .child(self.footer_item(&shortcuts, palette, compact)),
            )
    }

    fn footer_connection(&self, item: &Item, connected: bool, palette: ShellPalette) -> AnyElement {
        let (icon_glyph, ink) = if connected {
            (icons::Icon::Check, palette.success_ink)
        } else {
            (icons::Icon::Refresh, palette.warning_ink)
        };
        let body = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .whitespace_nowrap()
            .child(icons::icon(icon_glyph, 12., ink))
            .child(
                div()
                    .text_color(rgb(ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.value.clone()),
            );
        let Some(action) = connection_item_action(self.state.page, self.tools.is_some()) else {
            return div()
                .id(item.id)
                .scene_probe(item.id)
                .role(Role::Status)
                .aria_label(item.value.clone())
                .child(body)
                .into_any_element();
        };
        let sender = self.sender.clone();
        gpui_view::action_button_with_body(
            item.id.into(),
            body,
            format!("{}. Connection details", item.value),
            None,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
        .flex()
        .items_center()
        .flex_none()
        .h(px(crate::presentation::tokens::STATUS_STRIP))
        .px_0()
        .py_0()
        .rounded(px(0.))
        .hover(move |style| style.text_color(rgb(palette.ink)))
        .focus_visible(move |style| style.rounded(px(4.)).shadow(shell::glow(palette)))
        .into_any_element()
    }

    fn footer_phase(&self, phase: Phase, palette: ShellPalette) -> AnyElement {
        let (dot, ink) = match phase {
            Phase::Ready => (palette.success_graphic, palette.success_ink),
            Phase::Responding => (palette.accent_graphic, palette.current_ink),
        };
        let bead = div().flex_none().size(px(7.)).rounded_full();
        let bead = if phase == Phase::Responding && gpui_view::frame_motion() {
            motion::breathe(bead, ElementId::Name("footer-phase-dot".into()), Some(dot))
        } else {
            bead.bg(rgb(dot)).into_any_element()
        };
        div()
            .id("footer-phase")
            .scene_probe("footer-phase")
            .role(Role::Status)
            .aria_label(phase.label())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .whitespace_nowrap()
            .child(bead)
            .child(
                div()
                    .text_color(rgb(ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(phase.label()),
            )
            .into_any_element()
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
    fn chat_activity_entries_open_the_session_companion_without_leaving_chat() {
        for id in ["footer-subagents", "footer-shells", "footer-activity"] {
            assert!(matches!(
                activity_action(id, Page::Chat, true),
                Some(Action::Companion(companion::Action::Show(
                    crate::companion::Tab::Activity
                )))
            ));
            assert!(activity_action(id, Page::Chat, false).is_none());
        }
        assert!(matches!(
            activity_action("footer-shells", Page::Usage, false),
            Some(Action::Intent(Intent::Show(Page::Team)))
        ));
        assert!(activity_action("footer-cache", Page::Chat, true).is_none());
        let (_, right) = items(&Facts {
            activity_entry: true,
            ..Facts::default()
        });
        assert_eq!(texts(&right), ["Activity", "Usage", "Commands"]);
    }

    #[test]
    fn first_open_chat_uses_its_activity_without_visiting_team() {
        let mut state = State {
            page: Page::Chat,
            ..State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "fixture".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_first".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_first".into(),
            title: "Check the ledger".into(),
            directory: Some("/workspace/ledger".into()),
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        });
        let owner = crate::companion::Owner::current(&state).unwrap();
        let mut snapshot = crate::companion::Snapshot::new(owner.clone());
        let shell = |id: &str, status: &str| crate::workspace::Shell {
            id: id.into(),
            owner_session_id: owner.session.clone(),
            status: status.into(),
            directory: "/workspace/ledger".into(),
            pid: None,
        };
        let mut activity = crate::workspace::Activity {
            children: vec![],
            shells: vec![shell("one", "running"), shell("two", "exited")],
            total: 0,
            active_total: 0,
            subagent_next: None,
            unattributed_shell_count: 0,
        };
        let right = |state: &State| texts(&items(&activity_facts(state)).1);
        assert_eq!(right(&state), ["Usage", "Commands"]);
        snapshot.activity = Read::Loading;
        state.companion = Some(snapshot.clone());
        assert_eq!(right(&state), ["Usage", "Commands"]);
        snapshot.activity = Read::Ready(activity.clone());
        state.companion = Some(snapshot.clone());
        assert_eq!(
            right(&state),
            ["subagents 0", "shells 1", "Usage", "Commands"]
        );
        activity.children.push(crate::workspace::Child {
            run: None,
            session_id: "ses_child".into(),
            title: "Inspect ledger".into(),
            status: "running".into(),
            agent: None,
            model: None,
            provider: None,
            variant: None,
            profile: None,
            created: None,
            updated: None,
            progress: None,
            question: None,
            background: false,
        });
        activity.total = 14;
        activity.active_total = 7;
        activity.subagent_next = Some("more".into());
        snapshot.activity = Read::Ready(activity.clone());
        state.companion = Some(snapshot.clone());
        assert_eq!(
            right(&state),
            ["subagents 7", "shells 1+", "Usage", "Commands"]
        );
        activity.subagent_next = None;
        snapshot.activity = Read::Ready(activity.clone());
        state.companion = Some(snapshot.clone());
        assert_eq!(
            right(&state),
            ["subagents 7", "shells 1+", "Usage", "Commands"]
        );
        activity.subagent_next = Some("more".into());
        activity.shells.clear();
        snapshot.activity = Read::Ready(activity.clone());
        state.companion = Some(snapshot.clone());
        assert_eq!(right(&state), ["subagents 7", "Usage", "Commands"]);
        activity.children.clear();
        activity.total = 0;
        activity.active_total = 0;
        activity.subagent_next = None;
        activity.unattributed_shell_count = 1;
        snapshot.activity = Read::Ready(activity.clone());
        state.companion = Some(snapshot.clone());
        assert_eq!(right(&state), ["subagents 0", "Usage", "Commands"]);
        activity.unattributed_shell_count = 0;
        snapshot.activity = Read::Ready(activity);
        state.companion = Some(snapshot.clone());
        assert_eq!(
            right(&state),
            ["subagents 0", "shells 0", "Usage", "Commands"]
        );
        snapshot.owner.generation += 1;
        state.companion = Some(snapshot);
        assert_eq!(right(&state), ["Usage", "Commands"]);
        state.page = Page::Team;
        state.team = Read::Ready(ui::AtRevision {
            revision: 7,
            value: ui::Team {
                session_id: owner.session,
                total: 3,
                active: 3,
                children: (0..3)
                    .map(|i| ui::TeamChild {
                        session_id: format!("ses_child_{i}"),
                        status: "running".into(),
                        ..ui::TeamChild::default()
                    })
                    .collect(),
                ..ui::Team::default()
            },
        });
        assert_eq!(
            right(&state),
            ["subagents 3", "shells 0", "Usage", "Commands"]
        );
        state.page = Page::Chat;
        assert_eq!(right(&state), ["Usage", "Commands"]);
        state.page = Page::Team;
        state.chat.session.as_mut().unwrap().directory = None;
        assert_eq!(right(&state), ["subagents 3", "Usage", "Commands"]);
        state.chat.selected_session = Some("ses_second".into());
        assert_eq!(right(&state), ["Usage", "Commands"]);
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
    fn the_footer_reports_policy_resources_and_omits_missing_cache_counts() {
        let policy = policy(ui::ExecutionMode::Sandboxed, false);
        let (left, right) = items(&Facts {
            agent: Some("build".into()),
            model: Some("claude-opus".into()),
            effort: Some("high".into()),
            speed: Some(SpeedTier::Fast),
            policy: Some(&policy),
            subagents: Some(1),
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
                "ctx 33%",
            ]
        );
        assert_eq!(left[1].bolt, Some(Bolt::Fast));
        assert_eq!(left[3].tone, Tone::Sage);
        assert_eq!(
            texts(&right),
            [
                "Goal off",
                "defer off",
                "subagents 1",
                "shells 1",
                "Usage",
                "Commands",
            ]
        );
    }

    #[test]
    fn a_reloading_session_tool_never_substitutes_draft_access_or_masks_a_failure() {
        let prior = policy(ui::ExecutionMode::Sandboxed, false);
        let known = items(&Facts {
            agent: Some("reviewer".into()),
            model: Some("fixture/scripted".into()),
            policy: Some(&prior),
            subagents: Some(2),
            ..Facts::default()
        });
        let mut state = State::default();
        state.chat.selected_session = Some("ses_a".into());
        state.chat.transcript = Read::Loading;
        let pending = || {
            items(&Facts {
                draft_approval: Some("Default"),
                ..Facts::default()
            })
        };
        let restoring = tool_items(&state, pending(), Some(&known));
        assert_eq!(restoring, known);
        assert_eq!(
            texts(&restoring.0),
            [
                "reviewer",
                "ϟ fixture/scripted",
                "Approval: Always Ask",
                "Sandboxed"
            ]
        );
        let untrusted = tool_items(&state, pending(), None);
        assert_eq!(texts(&untrusted.0), ["Reading Session…"]);
        state.chat.session = Some(ui::SessionRow {
            id: "ses_a".into(),
            title: "Session".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: false,
            running: false,
            waiting: false,
        });
        let current = || {
            items(&Facts {
                agent: Some("new agent".into()),
                context: Some(12),
                cache_tenths: Some(None),
                ..Facts::default()
            })
        };
        let partly = tool_items(&state, current(), Some(&known));
        assert_eq!(
            texts(&partly.0),
            ["new agent", "Approval: Always Ask", "Sandboxed", "ctx 12%"]
        );
        assert_eq!(
            texts(&partly.1),
            ["Goal off", "defer off", "subagents 2", "Usage", "Commands"]
        );
        let mut snapshot = crate::companion::Snapshot::new(crate::companion::Owner {
            session: "ses_a".into(),
            revision: 2,
            generation: 3,
        });
        snapshot.context = Read::Failed("Could not read policy".into());
        snapshot.activity = Read::Failed("Could not read activity".into());
        state.companion = Some(snapshot);
        assert_eq!(tool_items(&state, current(), Some(&known)), current());
        state.chat.session = None;
        state.chat.transcript = Read::Failed("Disconnected".into());
        let failed = tool_items(&state, pending(), Some(&known));
        assert_eq!(texts(&failed.0), ["Session unavailable"]);
        state.chat.selected_session = None;
        assert_eq!(tool_items(&state, pending(), None), pending());
    }

    #[test]
    fn unknown_reads_are_omitted_and_never_zero() {
        let (left, right) = items(&Facts::default());
        assert_eq!(texts(&left), ["Default agent"]);
        assert!(left.iter().all(|item| item.id != "composer-model"));
        assert_eq!(texts(&right), ["Usage", "Commands"]);
        let (session, _) = items(&Facts {
            cache_tenths: Some(None),
            ..Facts::default()
        });
        assert_eq!(texts(&session), ["Default agent"]);
        assert!(session.iter().all(|item| item.id != "companion-context"));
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
        assert!(texts(&right).contains(&"defer on".to_owned()));
        assert_eq!(left.last().unwrap().text(), "cache 81%");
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
            cache_tenths: Some(Some(500)),
            ..Facts::default()
        });
        let wide = fit_with(left.clone(), &right, 1600., GAP, INSET);
        assert_eq!(wide.len(), left.len());
        let narrow = fit_with(left.clone(), &right, 900., GAP, INSET);
        assert!(narrow.len() < left.len() && !narrow.is_empty());
        assert_eq!(narrow[..], left[..narrow.len()]);
        assert_eq!(
            fit_with(left, &right, 10., GAP_COMPACT, INSET_COMPACT).len(),
            1,
            "the agent always stays"
        );
    }

    fn session(running: bool, waiting: bool, status_known: bool) -> ui::SessionRow {
        ui::SessionRow {
            id: "ses_phase".into(),
            title: "Phase".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known,
            running,
            waiting,
        }
    }

    #[test]
    fn the_footer_phase_is_ready_or_responding_only_from_a_reported_status() {
        let phase_of = |row: &ui::SessionRow, connected| phase(Some(row), connected);
        assert_eq!(
            phase_of(&session(false, false, true), true),
            Some(Phase::Ready)
        );
        assert_eq!(
            phase_of(&session(true, false, true), true),
            Some(Phase::Responding)
        );
        assert_eq!(
            phase_of(&session(true, true, true), true),
            None,
            "a pending gate"
        );
        assert_eq!(
            phase_of(&session(true, false, false), true),
            None,
            "unreported"
        );
        assert_eq!(
            phase_of(&session(false, false, true), false),
            None,
            "offline"
        );
        assert_eq!(phase(None, true), None, "no Session");
    }

    #[test]
    fn the_phase_and_shortcuts_leave_the_ordered_items_untouched() {
        let (left, right) = items(&Facts::default());
        assert_eq!(texts(&right), ["Usage", "Commands"]);
        assert!(left.iter().all(|item| item.id != "footer-shortcuts"));
        assert_eq!(Phase::Ready.label(), "Ready");
        assert_eq!(Phase::Responding.label(), "Responding");
    }

    struct Retry(async_channel::Sender<Action>);

    impl gpui::Render for Retry {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let mut left = Vec::new();
            offer_model_retry(&mut left);
            let item = &left[0];
            footer_press(
                self.0.clone(),
                item.id,
                div().child(item.value.clone()),
                item.text(),
                retry_action(item.id).unwrap(),
            )
        }
    }

    #[gpui::test]
    fn clicking_retry_models_in_the_footer_retries_the_model_list(cx: &mut gpui::TestAppContext) {
        let (sender, receiver) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Retry(sender));
        let retry = cx.debug_bounds(RETRY_MODELS).unwrap();
        cx.simulate_click(retry.center(), Default::default());
        let actions: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        assert!(matches!(actions.as_slice(), [Action::RetryComposer]));
    }

    #[test]
    fn a_failed_model_list_offers_one_retry_that_a_discovery_retry_replaces() {
        let mut left = Vec::new();
        offer_model_retry(&mut left);
        offer_model_retry(&mut left);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, RETRY_MODELS);
        assert_eq!(left[0].value, "Retry models");
        let mut discovery = vec![Item::new(
            "retry-catalog",
            None,
            "Retry discovery",
            Tone::Caution,
        )];
        offer_model_retry(&mut discovery);
        assert_eq!(discovery.len(), 1);
    }

    #[test]
    fn footer_connection_reflects_live_state_and_routes_only_on_chat() {
        let online = connection_item(true, "Offline");
        assert_eq!(online.id, "footer-connection");
        assert_eq!(online.value, "Connected");
        assert_eq!(online.tone, Tone::Sage);
        let offline = connection_item(false, "Reconnecting");
        assert_eq!(offline.value, "Reconnecting");
        assert_eq!(offline.tone, Tone::Caution);
        assert!(matches!(
            connection_item_action(Page::Chat, false),
            Some(Action::ComposerMenu(44))
        ));
        assert!(connection_item_action(Page::Chat, true).is_none());
        assert!(connection_item_action(Page::Settings, false).is_none());
    }

    #[test]
    fn footer_metrics_and_breakpoints_match_reference_stylesheet() {
        let wide = footer_metrics(1363.);
        assert_eq!((wide.gap, wide.inset), (20., 20.));
        let compact = footer_metrics(767.);
        assert_eq!((compact.gap, compact.inset), (12., 12.));

        assert!(visible_for_width("footer-subagents", 1101.));
        assert!(!visible_for_width("footer-subagents", 1100.));
        assert!(!visible_for_width("footer-shells", 1100.));

        assert!(visible_for_width("footer-defer", 881.));
        assert!(!visible_for_width("footer-defer", 880.));
        assert!(!visible_for_width("composer-goal", 880.));

        assert!(visible_for_width("composer-approval", 681.));
        assert!(!visible_for_width("composer-approval", 680.));
        assert!(!visible_for_width("composer-execution", 680.));
        assert!(!visible_for_width("footer-cache", 680.));
        assert!(!visible_for_width("footer-usage", 680.));

        for id in ["composer-agent", "commands", "footer-shortcuts"] {
            assert!(visible_for_width(id, 480.), "{id} always stays visible");
        }
    }

    #[test]
    fn footer_connection_is_confined_to_focus_while_shared_footer_stays_on_every_page() {
        assert!(shows_footer_connection_for(
            Page::Chat,
            crate::atelier::View::Focus,
            true,
            false,
            false
        ));
        assert!(shows_footer_connection_for(
            Page::Chat,
            crate::atelier::View::Canvas,
            false,
            false,
            false
        ));
        assert!(!shows_footer_connection_for(
            Page::Chat,
            crate::atelier::View::Canvas,
            true,
            false,
            false
        ));
        assert!(!shows_footer_connection_for(
            Page::Chat,
            crate::atelier::View::Timeline,
            true,
            false,
            false
        ));
        for page in [
            Page::Sessions,
            Page::Settings,
            Page::Usage,
            Page::Projects,
            Page::Workspaces,
            Page::Team,
        ] {
            assert!(
                !shows_footer_connection_for(
                    page,
                    crate::atelier::View::Focus,
                    false,
                    false,
                    false
                ),
                "{page:?} must not render the Focus-only connection item"
            );
        }
    }

    #[test]
    fn focus_footer_keeps_security_controls_accessible_at_950() {
        let policy = policy(ui::ExecutionMode::Sandboxed, false);
        for (agent, model, effort, activity_entry) in [
            ("Default agent", "gpt-5.4-mini", None, false),
            ("Default agent", "fixture/Fixture model", Some("high"), true),
        ] {
            let (mut left, mut right) = items(&Facts {
                agent: Some(agent.into()),
                model: Some(model.into()),
                effort: effort.map(str::to_owned),
                policy: Some(&policy),
                activity_entry,
                ..Facts::default()
            });
            let width = 950.;
            let metrics = footer_metrics(width);
            assert_eq!((metrics.gap, metrics.inset), (GAP_COMPACT, INSET_COMPACT));
            left.retain(|item| visible_for_width(item.id, width));
            right.retain(|item| visible_for_width(item.id, width));
            let conn = connection_item(true, "Connected");
            let conn_width = 17. + conn.width() + metrics.gap;
            let shortcuts = Item::new("footer-shortcuts", None, SHORTCUTS, Tone::Strong);
            let compact = compact_footer(width);
            let fitted = fit_with_compact(
                left,
                &right,
                width - conn_width - shortcuts.width() - metrics.gap,
                metrics.gap,
                metrics.inset,
                compact,
            );
            let ids: Vec<&str> = fitted.iter().map(|item| item.id).collect();
            let right_ids: Vec<&str> = right.iter().map(|item| item.id).collect();
            if activity_entry {
                assert!(
                    right_ids.contains(&"footer-activity"),
                    "D97 plain Activity must stay accessible on the right at 950px: {right_ids:?}"
                );
            }
            assert!(
                ids.contains(&"composer-model"),
                "Model must stay accessible at 950px: {ids:?}"
            );
            assert!(
                ids.contains(&"composer-approval"),
                "Approval must stay accessible at 950px: {ids:?}"
            );
            assert!(
                ids.contains(&"composer-execution"),
                "Execution mode (Sandboxed) must stay accessible at 950px: {ids:?}"
            );
        }
    }
}

#[cfg(test)]
mod auto_model_label_tests {
    #[test]
    fn only_an_auto_label_is_split_so_auto_stays_whole() {
        assert_eq!(
            super::auto_model_suffix("Auto · fixture/code high"),
            Some("· fixture/code high")
        );
        assert_eq!(super::auto_model_suffix("Automatic/code"), None);
        assert_eq!(super::auto_model_suffix("fixture/code"), None);
    }
}
