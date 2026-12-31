#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, div, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent, Page},
    usage::{Control, View},
};

struct Usage {
    actions: Rc<RefCell<Vec<Intent>>>,
}

impl Render for Usage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let mut state = ui::State::default();
        state.page = Page::Usage;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_view::workspace_rows(
                &state,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                None,
                None,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
                true,
            ))
    }
}

#[gpui::test]
fn usage_feature_comparison_distinguishes_no_report_from_loading(cx: &mut TestAppContext) {
    struct Overview(ui::State);

    impl Render for Overview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(gpui_view::workspace_rows(
                    &self.0,
                    Rc::new(|_| panic!("Opening feature evidence must not submit an action")),
                    None,
                    None,
                    None,
                    ycoding_desktop::presentation::shell_palette("light", false),
                    false,
                ))
        }
    }

    let (page, cx) = cx.add_window_view(|_, _| {
        let mut state = ui::State::default();
        state.page = Page::Usage;
        Overview(state)
    });
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(900.)));
    let tab = cx.debug_bounds("usage-Overview").unwrap();
    let ledger = cx.debug_bounds("usage-ledger-loading").unwrap();
    let unavailable = cx
        .debug_bounds("usage-features-unavailable")
        .expect("Overview must distinguish a missing feature report from no observations");
    assert!(unavailable.bottom() <= ledger.top());
    assert!(cx.debug_bounds("usage-features-loading").is_none());
    assert!(cx.debug_bounds("usage-feature-receipt").is_none());
    page.update(cx, |page, cx| {
        page.0.usage = ui::Read::Loading;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("usage-Overview"), Some(tab));
    assert_eq!(cx.debug_bounds("usage-ledger-loading"), Some(ledger));
    assert_eq!(cx.debug_bounds("usage-features-loading"), Some(unavailable));
    assert!(cx.debug_bounds("usage-features-unavailable").is_none());
    assert!(cx.debug_bounds("usage-feature-receipt").is_none());
    page.update(cx, |page, cx| {
        page.0.usage_query.view = View::Models;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-features-loading").is_none());
    assert!(cx.debug_bounds("usage-Models").is_some());
}

#[gpui::test]
fn usage_tabs_are_clickable_for_all_thirteen_views(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let observed = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Usage { actions: observed });
    for selector in [
        "usage-Overview",
        "usage-Usage",
        "usage-Models",
        "usage-Daily",
        "usage-Hourly",
        "usage-Monthly",
        "usage-Sessions",
        "usage-Projects",
        "usage-Stats",
        "usage-Agents",
        "usage-Prompts",
        "usage-Tasks",
        "usage-Incidents",
    ] {
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
    }
    assert_eq!(
        *actions.borrow(),
        View::ALL.map(|view| Intent::Usage(Control::Select(view)))
    );
}

#[gpui::test]
fn retained_session_and_project_rows_open_and_close_details_without_a_request(
    cx: &mut TestAppContext,
) {
    struct RetainedUsage {
        state: ui::State,
        actions: Rc<RefCell<Vec<Intent>>>,
    }

    impl Render for RetainedUsage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let actions = self.actions.clone();
            div().size_full().child(gpui_view::workspace_rows(
                &self.state,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                None,
                None,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
                true,
            ))
        }
    }

    for (view, key, label) in [
        (View::Sessions, "ses_deleted", "Session ses_deleted"),
        (View::Projects, "prj_example", "Measured project"),
    ] {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = ui::State::default();
            state.page = Page::Usage;
            state.usage_query.view = view;
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 1,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = ui::Read::Ready(ui::AtRevision {
                revision: 1,
                value: ycoding_desktop::usage::Report {
                    rows: vec![ycoding_desktop::usage::Row {
                        label: label.into(),
                        detail: Some(ycoding_desktop::usage::RowDetail {
                            key: key.into(),
                            lines: vec!["Cost $10.00 partial".into()],
                        }),
                        lines: vec![],
                        incident: None,
                        quota: None,
                        accounting: None,
                    }],
                    ..Default::default()
                },
            });
            RetainedUsage {
                state,
                actions: observe,
            }
        });
        assert!(cx.debug_bounds("usage-close-retained-details").is_none());
        let row = cx.debug_bounds("usage-retained-details-0").unwrap();
        cx.simulate_click(row.center(), Default::default());
        let close = cx.debug_bounds("usage-close-retained-details").unwrap();
        cx.simulate_click(close.center(), Default::default());
        assert!(cx.debug_bounds("usage-close-retained-details").is_none());
        assert!(actions.borrow().is_empty());
    }
}

#[gpui::test]
fn overview_ledger_draws_seven_day_bars_and_model_rows_and_keeps_their_geometry_while_loading(
    cx: &mut TestAppContext,
) {
    use ycoding_desktop::usage::{Ledger, ModelSpend, Report, Spend, SpendDay};

    struct Overview(ui::State);

    impl Render for Overview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(gpui_view::workspace_rows(
                    &self.0,
                    Rc::new(|_| {}),
                    None,
                    None,
                    None,
                    ycoding_desktop::presentation::shell_palette("dark", false),
                    false,
                ))
        }
    }

    let day = |date: &str, weekday: &'static str, spend: Option<Spend>| SpendDay {
        date: date.into(),
        weekday,
        spend,
        input_tokens: None,
        output_tokens: None,
        bounds: Default::default(),
    };
    let ledger = Ledger {
        steps: Some(6),
        tokens: None,
        cost: Spend::Incomplete(15.8),
        coverage: Some(ycoding_client::wording::PriceCoverage {
            priced: 4,
            total: 6,
        }),
        days: vec![
            day("2027-01-09", "Sat", Some(Spend::Priced(5.0))),
            day("2027-01-10", "Sun", None),
            day("2027-01-11", "Mon", Some(Spend::Priced(10.0))),
            day("2027-01-12", "Tue", Some(Spend::Unreported)),
            day("2027-01-13", "Wed", Some(Spend::Incomplete(2.5))),
            day("2027-01-14", "Thu", None),
            day("2027-01-15", "Fri", Some(Spend::Priced(7.5))),
        ],
        models: vec![
            ModelSpend {
                name: "openai/gpt-5.4-codex".into(),
                steps: 4,
                input: Some("780K".into()),
                output: Some("54K".into()),
                cost: Spend::Priced(2.84),
            },
            ModelSpend {
                name: "local/llama".into(),
                steps: 2,
                input: None,
                output: None,
                cost: Spend::Incomplete(0.),
            },
        ],
    };
    let state = |usage| {
        let mut state = ui::State::default();
        state.page = Page::Usage;
        state.usage = usage;
        state.usage_query.ledger_metric = ycoding_desktop::usage::LedgerMetric::Cost;
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "synthetic".into(),
            pid: 1,
        };
        state
    };
    let ready = state(ui::Read::Ready(ui::AtRevision {
        revision: 1,
        value: Report {
            ledger: Some(ledger),
            ..Default::default()
        },
    }));
    let chart = {
        let (_, cx) = cx.add_window_view(move |_, _| Overview(ready));
        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(840.)));
        let chart = cx.debug_bounds("usage-daily").unwrap();
        const TRACKS: [&str; 7] = [
            "usage-day-track-0",
            "usage-day-track-1",
            "usage-day-track-2",
            "usage-day-track-3",
            "usage-day-track-4",
            "usage-day-track-5",
            "usage-day-track-6",
        ];
        const FILLS: [&str; 7] = [
            "usage-day-fill-0",
            "usage-day-fill-1",
            "usage-day-fill-2",
            "usage-day-fill-3",
            "usage-day-fill-4",
            "usage-day-fill-5",
            "usage-day-fill-6",
        ];
        let tracks: Vec<_> = TRACKS
            .iter()
            .map(|selector| cx.debug_bounds(selector).unwrap())
            .collect();
        let fills: Vec<_> = FILLS
            .iter()
            .map(|selector| cx.debug_bounds(selector))
            .collect();
        for pair in tracks.windows(2) {
            assert_eq!(pair[0].size, pair[1].size);
            assert!(pair[1].left() > pair[0].right());
        }
        let height = |index: usize| f32::from(fills[index].unwrap().size.height);
        let full = f32::from(tracks[2].size.height);
        assert!(
            (height(2) - full).abs() < 0.5,
            "the peak day fills its track"
        );
        assert!((height(0) - full / 2.).abs() < 0.5);
        assert!((height(4) - full / 4.).abs() < 0.5);
        for empty in [1, 3, 5] {
            assert!(fills[empty].is_none(), "day {empty} has no reported spend");
        }
        let first = cx.debug_bounds("usage-model-0").unwrap();
        assert!(first.bottom() <= cx.debug_bounds("usage-model-1").unwrap().top());
        assert!(cx.debug_bounds("usage-model-1-input-unreported").is_some());
        assert!(cx.debug_bounds("usage-ledger-tokens-unreported").is_some());
        assert!(cx.debug_bounds("usage-ledger-price-coverage").is_some());
        chart
    };

    let loading = state(ui::Read::Loading);
    let (_, cx) = cx.add_window_view(move |_, _| Overview(loading));
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(840.)));
    let reserved = cx.debug_bounds("usage-ledger-loading").unwrap();
    assert_eq!(reserved.size.height, chart.size.height);
    assert!(cx.debug_bounds("usage-daily").is_none());
    assert!(cx.debug_bounds("usage-day-fill-0").is_none());
}

struct Sources {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}

impl Render for Sources {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .mx(gpui::px(40.))
                    .text_size(gpui::px(13.))
                    .line_height(gpui::px(20.))
                    .child(gpui_view::workspace_rows(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        None,
                        None,
                        None,
                        ycoding_desktop::presentation::shell_palette("dark", true),
                        false,
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "usage-test-footer".into())
                    .flex_none()
                    .h(gpui::px(78.))
                    .child("Connected"),
            )
    }
}

fn sources(view: View, keys: &[&str]) -> Sources {
    use ycoding_desktop::usage::{Report, ReportBar, ReportSummary, Row, RowDetail, Spend};
    let mut state = ui::State::default();
    state.page = Page::Usage;
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "synthetic".into(),
        pid: 1,
    };
    state.usage_query.view = view;
    let report = Report {
        summary: Some(ReportSummary {
            primary_caption: view.label().into(),
            primary_value: keys.len().to_string(),
            primary_note: Some("4 steps".into()),
            secondary_caption: "Total spend".into(),
            secondary_value: "$0.00".into(),
            secondary_note: None,
        }),
        bars: keys
            .iter()
            .map(|&key| ReportBar {
                label: "Same visible title".into(),
                input_tokens: 8500,
                output_tokens: 2000,
                bounds: Default::default(),
                total_tokens: 10500,
                tokens_reported: true,
                cost: Spend::Priced(0.),
                requests: 4,
                key: Some(key.into()),
                workspace: None,
                session_id: (view == View::Sessions).then(|| key.into()),
            })
            .collect(),
        rows: keys
            .iter()
            .map(|&key| Row {
                label: "Same visible title".into(),
                lines: vec![],
                incident: None,
                quota: None,
                accounting: None,
                detail: Some(RowDetail {
                    key: key.into(),
                    lines: vec!["Cost $0.00".into()],
                }),
            })
            .collect(),
        ..Default::default()
    };
    state.usage = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: report,
    });
    Sources {
        state,
        actions: Default::default(),
    }
}

#[gpui::test]
fn usage_source_action_is_visible_above_the_footer_and_opens_the_exact_session(
    cx: &mut TestAppContext,
) {
    let scene = sources(View::Sessions, &["ses_exact"]);
    let actions = scene.actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| scene);
    cx.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(746.)));
    cx.run_until_parked();
    let open = cx.debug_bounds("usage-chart-open-session").unwrap();
    let footer = cx.debug_bounds("usage-test-footer").unwrap();
    assert!(
        open.bottom() <= footer.top(),
        "source action {open:?} under footer {footer:?}"
    );
    cx.simulate_click(open.center(), Default::default());
    assert_eq!(
        *actions.borrow(),
        [Intent::SelectSession {
            revision: 7,
            session_id: "ses_exact".into()
        }]
    );
}

#[gpui::test]
fn usage_source_retains_the_selected_session_across_resort_and_disables_stale_data(
    cx: &mut TestAppContext,
) {
    let scene = sources(View::Sessions, &["ses_one", "ses_two"]);
    let actions = scene.actions.clone();
    let (page, cx) = cx.add_window_view(move |_, _| scene);
    cx.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(1050.)));
    cx.run_until_parked();
    let first = cx.debug_bounds("usage-report-bar-0").unwrap();
    cx.simulate_click(first.center(), Default::default());
    page.update(cx, |view, cx| {
        let ui::Read::Ready(report) = &mut view.state.usage else {
            unreachable!()
        };
        report.value.bars.reverse();
        cx.notify();
    });
    cx.run_until_parked();
    let selected = cx.debug_bounds("usage-chart-open-session").unwrap();
    cx.simulate_click(selected.center(), Default::default());
    assert_eq!(
        *actions.borrow(),
        [Intent::SelectSession {
            revision: 7,
            session_id: "ses_one".into()
        }]
    );
    page.update(cx, |view, cx| {
        let ui::Read::Ready(report) = &mut view.state.usage else {
            unreachable!()
        };
        report.value.bars.pop();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-chart-open-session").is_none());
    let remaining = cx.debug_bounds("usage-report-bar-0").unwrap();
    cx.simulate_click(remaining.center(), Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-chart-open-session").is_some());
    page.update(cx, |view, cx| {
        let ui::Read::Ready(report) = &mut view.state.usage else {
            unreachable!()
        };
        report.revision = 6;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("usage-chart-open-session").is_none());
}

#[gpui::test]
fn usage_source_global_and_regrouped_rows_never_offer_project_navigation(cx: &mut TestAppContext) {
    for (key, group) in [("global", None), ("not-a-project", Some("model"))] {
        let mut scene = sources(View::Projects, &[key]);
        scene.state.usage_query.group = group;
        let actions = scene.actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| scene);
        cx.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(1500.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("usage-chart-open-project").is_none());
        let detail = cx.debug_bounds("usage-retained-details-0").unwrap();
        cx.simulate_click(detail.center(), Default::default());
        assert!(cx.debug_bounds("usage-close-retained-details").is_some());
        assert!(cx.debug_bounds("usage-open-project").is_none());
        assert!(actions.borrow().is_empty());
    }
}

#[gpui::test]
fn usage_source_repository_identity_opens_projects_without_registering_a_directory(
    cx: &mut TestAppContext,
) {
    let scene = sources(View::Projects, &["prj_123"]);
    let actions = scene.actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| scene);
    cx.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(1500.)));
    cx.run_until_parked();
    for id in [
        "usage-chart-open-project",
        "usage-retained-details-0",
        "usage-open-project",
    ] {
        let target = cx.debug_bounds(id).unwrap();
        cx.simulate_click(target.center(), Default::default());
        cx.run_until_parked();
    }
    assert_eq!(
        *actions.borrow(),
        [Intent::Show(Page::Projects), Intent::Show(Page::Projects)]
    );
}
