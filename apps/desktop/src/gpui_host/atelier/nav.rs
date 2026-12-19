use std::collections::HashMap;

use gpui::{Context, Global, Window, WindowId};
use ycoding_client::atelier::{BlockState, compile, detect_rollout_inputs};

use super::{Desktop, Pane, Root};
use crate::{
    artifact, atelier, gpui_view,
    reasoning_markdown::{self, LinkTarget},
    ui::{self, Intent, Page},
    view,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) enum NavScreen {
    Assembly = 18,
    Rollout = 19,
    Artifacts = 20,
    Interrupted = 45,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) struct FallbackInfo {
    pub prerequisite: &'static str,
    pub fallback: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) struct BlockTarget {
    pub message_id: String,
    pub part: u64,
    pub block_id: String,
    pub key: String,
}

#[derive(Default)]
struct RevealOverride(HashMap<WindowId, (String, String)>);

impl Global for RevealOverride {}

impl NavScreen {
    pub(in crate::gpui_host) fn from_id(id: usize) -> Option<Self> {
        match id {
            18 => Some(Self::Assembly),
            19 => Some(Self::Rollout),
            20 => Some(Self::Artifacts),
            45 => Some(Self::Interrupted),
            _ => None,
        }
    }

    pub(in crate::gpui_host) fn fallback(self) -> FallbackInfo {
        match self {
            Self::Assembly => FallbackInfo {
                prerequisite: "An open Session containing a valid 3D assembly (ycoding-ui scene) answer.",
                fallback: "Open a Session with a 3D assembly answer or browse Sessions.",
            },
            Self::Rollout => FallbackInfo {
                prerequisite: "An open Session containing a rollout slider simulation (people 10–500 step 10, days 1–14).",
                fallback: "Open a Session with a rollout answer or browse Sessions.",
            },
            Self::Artifacts => FallbackInfo {
                prerequisite: "An open Session with a genuine managed artifact or task folder reference.",
                fallback: "Open Workspace files (screen 96) or select an artifact link in the transcript.",
            },
            Self::Interrupted => FallbackInfo {
                prerequisite: "A live interrupted or failed ycoding-ui block update in the active Session.",
                fallback: "Recovery appears only after a real update failure; no synthetic failure is shown.",
            },
        }
    }
}

pub(in crate::gpui_host) fn set_reveal_key(
    window: &Window,
    cx: &mut gpui::App,
    session: String,
    key: Option<String>,
) {
    if !cx.has_global::<RevealOverride>() {
        cx.set_global(RevealOverride::default());
    }
    let window_id = window.window_handle().window_id();
    let global = cx.global_mut::<RevealOverride>();
    match key {
        Some(key) => {
            global.0.insert(window_id, (session, key));
        }
        None => {
            global.0.remove(&window_id);
        }
    }
}

pub(in crate::gpui_host) fn reveal_key(
    window: &Window,
    cx: &gpui::App,
    session: &str,
) -> Option<String> {
    let window_id = window.window_handle().window_id();
    let global = cx.try_global::<RevealOverride>()?;
    let (target_session, key) = global.0.get(&window_id)?;
    (target_session == session).then(|| key.clone())
}

pub(in crate::gpui_host) fn find_first_block_target(
    screen: NavScreen,
    units: &[atelier::Unit],
    store: &gpui_view::intelligent::Store,
) -> Option<BlockTarget> {
    if screen == NavScreen::Artifacts {
        return None;
    }
    for unit in units {
        if unit.blocks.is_empty() || !unit.source.contains("```ycoding-ui") {
            continue;
        }
        let compiled = compile(&unit.source);
        let mut answers: Vec<&atelier::AnswerBlock> = unit.blocks.iter().collect();
        answers.sort_by_key(|answer| answer.part);
        for answer in answers {
            let Some(block) = compiled.block(&answer.block) else {
                continue;
            };
            let matches = match screen {
                NavScreen::Assembly => {
                    !matches!(block.state, BlockState::Invalid(_)) && block.spec.scene.is_some()
                }
                NavScreen::Rollout => {
                    !matches!(block.state, BlockState::Invalid(_))
                        && detect_rollout_inputs(&block.spec).is_some()
                }
                NavScreen::Interrupted => {
                    block.issue.is_some() || matches!(block.state, BlockState::Invalid(_))
                }
                NavScreen::Artifacts => false,
            };
            if matches {
                return Some(BlockTarget {
                    message_id: answer.message.clone(),
                    part: answer.part,
                    block_id: answer.block.clone(),
                    key: store.peek_key(&answer.message, answer.part, &answer.block),
                });
            }
        }
    }
    None
}

fn first_managed_link_in_text(text: &str, session_directory: Option<&str>) -> Option<String> {
    let (_, links) = reasoning_markdown::plain_text_links(text);
    for link in links {
        if let LinkTarget::File { path, line, .. } = link.target
            && artifact::is_managed_artifact_link(&path, line, session_directory)
        {
            return Some(path);
        }
    }
    None
}

pub(in crate::gpui_host) fn find_first_artifact_link(
    messages: &[ui::Message],
    session_directory: Option<&str>,
) -> Option<String> {
    for message in messages {
        if let Some(path) = first_managed_link_in_text(&message.text, session_directory) {
            return Some(path);
        }
        for part in &message.parts {
            let text = match part {
                ui::MessagePart::Text(text) | ui::MessagePart::Reply { text, .. } => text,
                _ => continue,
            };
            if let Some(path) = first_managed_link_in_text(text, session_directory) {
                return Some(path);
            }
        }
    }
    None
}

impl Desktop {
    pub(in crate::gpui_host) fn open_intelligent_screen(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> bool {
        let Some(screen) = NavScreen::from_id(id) else {
            return false;
        };
        self.dispatch(Intent::Show(Page::Chat));
        self.set_atelier_view(crate::atelier::View::Focus);
        self.sync_evidence_tab();
        self.pane = Pane::Transcript;

        let confirmed = view::displayable(&self.state.chat.transcript, &self.state.connection);
        let messages = confirmed.map_or(&[][..], Vec::as_slice);
        let session = self
            .state
            .chat
            .selected_session
            .as_deref()
            .unwrap_or("session")
            .to_owned();
        let fallback = screen.fallback();

        if screen == NavScreen::Artifacts {
            if self.state.chat.artifact.is_some() {
                self.files_panel.active = Some(crate::files::Screen::ArtifactViewer);
                return true;
            }
            let directory = self
                .state
                .chat
                .session
                .as_ref()
                .and_then(|row| row.directory.as_deref());
            if let (Some(path), Some(revision), Some(session_id)) = (
                find_first_artifact_link(messages, directory),
                self.state.connection.revision(),
                self.state.chat.selected_session.clone(),
            ) {
                self.files_panel.active = Some(crate::files::Screen::ArtifactViewer);
                self.dispatch(Intent::Artifact(artifact::Command::Open {
                    revision,
                    session_id,
                    path,
                }));
                self.notice = None;
            } else {
                self.files_panel.active = Some(crate::files::Screen::WorkspaceFiles);
                self.handle_companion(
                    super::super::companion::Action::Show(crate::companion::Tab::Changes),
                    window,
                    cx,
                );
                self.notice = Some(format!("{} {}", fallback.prerequisite, fallback.fallback));
            }
            return true;
        }

        let units = atelier::units(
            messages,
            self.state
                .chat
                .session
                .as_ref()
                .is_some_and(|row| row.running),
        );
        let store = gpui_view::intelligent::store(&self.transcript_ui);
        if let Some(target) = find_first_block_target(screen, &units, &store) {
            self.focus_jump = Some(target.message_id);
            set_reveal_key(window, cx, session, Some(target.key));
            self.notice = (screen == NavScreen::Interrupted).then(|| {
                "Opened the failed interactive update. Use Retry to reload the Session answer."
                    .into()
            });
        } else {
            set_reveal_key(window, cx, session, None);
            self.notice = Some(format!("{} {}", fallback.prerequisite, fallback.fallback));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIKE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");

    fn rollout_md(id: &str, people: i64, days: i64) -> String {
        let doc = serde_json::json!({
            "v": 2,
            "op": "create",
            "id": id,
            "kind": "simulator",
            "title": "Beta invitations",
            "fallback": "Rollout estimate.",
            "inputs": [
                { "id": "people", "type": "slider", "label": "People", "min": 10, "max": 500, "step": 10, "default": people },
                { "id": "days", "type": "slider", "label": "Days", "min": 1, "max": 14, "step": 1, "default": days }
            ],
            "nodes": [
                { "id": "per-day", "label": "Per day", "round": 1, "expr": { "op": "div", "args": [{ "ref": "people" }, { "ref": "days" }] } }
            ],
            "views": [
                { "id": "out", "type": "values", "items": ["per-day"] }
            ]
        });
        format!("```ycoding-ui\n{doc}\n```")
    }

    fn unit(message_id: &str, block_id: &str, source: String) -> atelier::Unit {
        atelier::Unit {
            id: message_id.to_owned(),
            prompt: None,
            attachments: Vec::new(),
            status: atelier::Status::Done,
            steps: 1,
            tools: 0,
            agent: None,
            answer: None,
            source,
            blocks: vec![atelier::AnswerBlock {
                message: message_id.to_owned(),
                part: 0,
                block: block_id.to_owned(),
                title: block_id.to_owned(),
                scenario: String::new(),
            }],
            tool_children: Vec::new(),
            shells: Vec::new(),
            recorded: Vec::new(),
            message_ids: vec![message_id.to_owned()],
            started: 0,
            ended: Some(1),
        }
    }

    fn message(id: &str, text: &str) -> ui::Message {
        ui::Message {
            id: id.to_owned(),
            created: 0,
            streaming: false,
            author: "assistant".to_owned(),
            text: text.to_owned(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: Vec::new(),
            rating: None,
        }
    }

    #[test]
    fn nav_screen_matches_only_18_19_20_and_45() {
        assert_eq!(NavScreen::from_id(18), Some(NavScreen::Assembly));
        assert_eq!(NavScreen::from_id(19), Some(NavScreen::Rollout));
        assert_eq!(NavScreen::from_id(20), Some(NavScreen::Artifacts));
        assert_eq!(NavScreen::from_id(45), Some(NavScreen::Interrupted));
        for other in [0, 17, 21, 22, 44, 46, 96, 135] {
            assert_eq!(NavScreen::from_id(other), None);
        }
    }

    #[test]
    fn assembly_target_skips_invalid_and_picks_first_live_scene() {
        let store = gpui_view::intelligent::Store::default();
        let invalid = format!(
            "{}\n```ycoding-ui\n{{\"v\":2,\"op\":\"invalidate\",\"id\":\"bike\",\"base\":1,\"reason\":\"replaced\"}}\n```",
            BIKE
        );
        let units = vec![
            unit("msg_old", "bike", invalid),
            unit("msg_first", "bike", BIKE.to_owned()),
            unit("msg_second", "bike", BIKE.to_owned()),
        ];
        let found = find_first_block_target(NavScreen::Assembly, &units, &store).unwrap();
        assert_eq!(found.message_id, "msg_first");
        assert_eq!(found.block_id, "bike");
    }

    #[test]
    fn rollout_target_picks_first_valid_rollout_block() {
        let store = gpui_view::intelligent::Store::default();
        let units = vec![
            unit("msg_bike", "bike", BIKE.to_owned()),
            unit("msg_rollout_1", "beta", rollout_md("beta", 50, 5)),
            unit("msg_rollout_2", "ga", rollout_md("ga", 120, 7)),
        ];
        let found = find_first_block_target(NavScreen::Rollout, &units, &store).unwrap();
        assert_eq!(found.message_id, "msg_rollout_1");
        assert_eq!(found.block_id, "beta");
    }

    #[test]
    fn interrupted_target_picks_first_failed_patch_or_invalid_block() {
        let store = gpui_view::intelligent::Store::default();
        let base_open = BIKE.replace(
            "{\"v\":2,\"op\":\"finalize\",\"id\":\"bike\",\"base\":1}",
            "",
        );
        let failed_patch = format!(
            "{base_open}\n```ycoding-ui\n{{\"v\":2,\"op\":\"patch\",\"id\":\"bike\",\"base\":99,\"title\":\"Broken\"}}\n```"
        );
        let units = vec![
            unit("msg_ok", "bike", BIKE.to_owned()),
            unit("msg_broken", "bike", failed_patch),
        ];
        let found = find_first_block_target(NavScreen::Interrupted, &units, &store).unwrap();
        assert_eq!(found.message_id, "msg_broken");
        assert_eq!(found.block_id, "bike");
    }

    #[test]
    fn artifact_link_skips_source_line_links_and_picks_first_managed_artifact() {
        let messages = vec![
            message("m1", "Check src/main.rs:12 and https://example.com/docs"),
            message(
                "m2",
                "Report at ~/.ycoding/data/tasks/ses_1/report.md and demo at ~/.ycoding/data/tasks/ses_1/demo.mp4",
            ),
        ];
        assert_eq!(
            find_first_artifact_link(&messages, Some("/work")),
            Some("~/.ycoding/data/tasks/ses_1/report.md".to_owned())
        );
        assert_eq!(
            find_first_artifact_link(&messages[..1], Some("/work")),
            None
        );
    }

    #[test]
    fn missing_live_targets_return_none_with_honest_fallback_copy() {
        let store = gpui_view::intelligent::Store::default();
        for screen in [
            NavScreen::Assembly,
            NavScreen::Rollout,
            NavScreen::Interrupted,
        ] {
            assert_eq!(find_first_block_target(screen, &[], &store), None);
            let info = screen.fallback();
            assert!(!info.prerequisite.is_empty());
            assert!(!info.fallback.is_empty());
        }
    }
}
