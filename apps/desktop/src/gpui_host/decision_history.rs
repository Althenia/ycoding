use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, prelude::*, px, rgb};

use super::icons::{Icon, icon};
use super::{Desktop, Root};
use crate::companion::{GuardrailDecision, GuardrailDecisionMaker, Owner, Query, Request};
use crate::presentation::ShellPalette;
use crate::ui::{Intent, Read};
use crate::view;

pub(super) const SCREEN_ID: usize = 94;

fn subtitle(maker: Option<GuardrailDecisionMaker>, scope: Option<&str>) -> String {
    let maker = match maker {
        Some(GuardrailDecisionMaker::Manual) => "Recorded",
        Some(GuardrailDecisionMaker::DecisionModel) => "Automatic",
        Some(GuardrailDecisionMaker::Coordinator) => "Coordinator",
        None => "Decision maker unrecorded",
    };
    let scope = scope.map_or_else(|| "Scope unrecorded".to_owned(), view::safe_text);
    format!("{maker} \u{b7} {scope}")
}

fn details(row: &GuardrailDecision) -> Vec<(&'static str, String)> {
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .map_or_else(|| "Unrecorded".to_owned(), view::safe_text)
    };
    let list = |values: &[String]| {
        if values.is_empty() {
            "Unrecorded".to_owned()
        } else {
            view::safe_text(&values.join(", "))
        }
    };
    vec![
        ("Outcome", row.outcome.to_owned()),
        (
            "Time",
            row.created
                .map_or_else(|| "Unrecorded".to_owned(), crate::usage::utc_timestamp),
        ),
        ("Scope", text(&row.scope)),
        ("Rule", list(&row.rules)),
        ("Resources", list(&row.resources)),
        ("Session", text(&row.session)),
        ("Request", text(&row.request)),
        ("Authority", text(&row.authority)),
        ("Source message", text(&row.source_message)),
        ("Tool call", text(&row.tool_call)),
    ]
}

impl Desktop {
    pub(super) fn open_decision_history(&mut self) {
        let Some(owner) = Owner::current(&self.state) else {
            self.notice = Some("Open a Session to inspect its decision history.".into());
            return;
        };
        self.management_console.open = None;
        self.system = None;
        self.decision_history = Some(owner.session.clone());
        self.write(Intent::ReadCompanion(Request {
            owner,
            query: Query::Context,
        }));
    }

    pub(super) fn decision_history_visible(&self) -> bool {
        self.management_console.open.is_none()
            && self.system.is_none()
            && self.decision_history.is_some()
            && self.decision_history == self.state.chat.selected_session
    }

    pub(super) fn decision_history_panel(
        &self,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let session = self.decision_history.as_deref().unwrap_or_default();
        let expanded = window.use_keyed_state(
            SharedString::from(format!("decision-history-open-{session}")),
            cx,
            |_, _| Option::<usize>::None,
        );
        let context = self
            .state
            .companion
            .as_ref()
            .filter(|data| data.owner.session == session)
            .map(|data| &data.context);
        let rows: Result<&[GuardrailDecision], String> = match context {
            Some(Read::Ready(context)) => match &context.guardrails {
                Ok(history) => history
                    .decisions
                    .as_deref()
                    .ok_or_else(|| "Decision history is not reported.".to_owned()),
                Err(error) => Err(view::safe_text(error)),
            },
            Some(Read::Failed(error)) => Err(view::safe_text(error)),
            _ => Err("Loading decision history\u{2026}".to_owned()),
        };
        let page = div()
            .id("decision-history-page")
            .debug_selector(|| "decision-history-page".into())
            .role(Role::Region)
            .aria_label("Decision history")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .p(px(40.))
            .gap(px(8.))
            .bg(rgb(palette.canvas))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("DECISIONS & RECOVERY"),
            )
            .child(
                div()
                    .id("decision-history-title")
                    .role(Role::Heading)
                    .text_size(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child("Decision history"),
            );
        let message = |text: String| div().text_color(rgb(palette.secondary_ink)).child(text);
        let rows = match rows {
            Ok(rows) => rows,
            Err(text) => return page.child(message(text)).into_any_element(),
        };
        if rows.is_empty() {
            return page
                .child(message("No recorded decisions.".to_owned()))
                .into_any_element();
        }
        let shown = *expanded.read(cx);
        page.children(rows.iter().enumerate().map(|(index, row)| {
            let open = shown == Some(index);
            let title = row
                .action
                .as_deref()
                .map_or_else(|| "Action unrecorded".to_owned(), view::safe_text);
            let line = subtitle(row.decided_by, row.scope.as_deref());
            let toggle = expanded.clone();
            div()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(
                    div()
                        .id(("decision-history-row", index))
                        .debug_selector(move || format!("decision-history-row-{index}"))
                        .role(Role::Button)
                        .aria_label(format!("{title} \u{b7} {line}"))
                        .aria_expanded(open)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .py(px(12.))
                        .on_click(move |_, _, cx| {
                            toggle.update(cx, |slot, cx| {
                                *slot = (*slot != Some(index)).then_some(index);
                                cx.notify();
                            });
                        })
                        .child(icon(Icon::Check, 18., palette.success_ink))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_color(rgb(palette.ink)).child(title.clone()))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(line.clone()),
                                ),
                        )
                        .child(icon(Icon::ChevronRight, 16., palette.secondary_ink)),
                )
                .when(open, |card| {
                    card.children(details(row).into_iter().map(|(label, value)| {
                        div()
                            .pl(px(32.))
                            .pb_1()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(format!("{label}: {value}"))
                    }))
                })
        }))
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_row_says_who_decided_and_its_scope_without_inventing_either() {
        assert_eq!(
            subtitle(
                Some(GuardrailDecisionMaker::Manual),
                Some("Meeting preferences")
            ),
            "Recorded \u{b7} Meeting preferences"
        );
        assert_eq!(
            subtitle(
                Some(GuardrailDecisionMaker::DecisionModel),
                Some("Project scope")
            ),
            "Automatic \u{b7} Project scope"
        );
        assert_eq!(
            subtitle(None, None),
            "Decision maker unrecorded \u{b7} Scope unrecorded"
        );
    }
}
