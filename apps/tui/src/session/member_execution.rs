use super::{Action, App, Delivery, Modal};
use crate::wire;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use ycoding_client::{Client, Scope};

impl App {
    pub(super) fn member_sandbox(&mut self, delivery: Option<Delivery>) -> Option<Action> {
        let draft = self.draft.text();
        let mut parts = draft.split_whitespace();
        let command = parts.next()?;
        if !command.eq_ignore_ascii_case("/sandbox") {
            return None;
        }
        let subcommand = parts.next()?;
        let execution = match (command, subcommand, parts.next(), parts.next()) {
            ("/sandbox", "members", Some("full_access"), None) => "full_access",
            ("/sandbox", "members", Some("sandboxed"), None) => "sandboxed",
            _ => {
                self.status("Usage: /sandbox members full_access|sandboxed", true);
                return Some(Action::None);
            }
        };
        if delivery.is_some()
            || self.draft.pasted
            || self.draft.has_attachments()
            || draft.contains(['\n', '\r'])
        {
            self.status("Type /sandbox members alone and press Enter", true);
            return Some(Action::None);
        }
        let Some(id) = self.id.as_deref().filter(|_| !self.remote_runtime) else {
            self.status(
                "Use /sandbox members in a local Project Master Session",
                true,
            );
            return Some(Action::None);
        };
        if !self.can_write() {
            self.status("Waiting for current Session state; nothing was sent", true);
            return Some(Action::None);
        }
        let master: Arc<str> = id.into();
        self.status("Checking Project membership", false);
        self.draft.clear();
        self.slash = None;
        self.text_dialog_scroll = 0;
        self.modal = Modal::MemberExecution {
            master: master.clone(),
            rows: None,
        };
        Some(Action::MemberExecution(master, execution))
    }

    pub(super) fn settle_member_execution(
        &mut self,
        owner: &Arc<str>,
        result: Result<Vec<String>, String>,
    ) {
        if let Modal::MemberExecution { master, rows } = &mut self.modal
            && Arc::ptr_eq(master, owner)
            && rows.is_none()
        {
            *rows = Some(result.unwrap_or_else(|error| vec![format!("Failed: {error}")]));
        }
    }
}

pub(super) async fn perform(
    client: &Client,
    master: &str,
    execution: &str,
) -> Result<Vec<String>, String> {
    let list = wire::read(client, "coordination.list", Scope::Machine, json!({}))
        .await
        .map_err(|error| error.to_string())?;
    let mut groups = list["data"]
        .as_array()
        .ok_or("Invalid Project list")?
        .iter()
        .filter(|item| wire::field(item, "masterSessionID") == Some(master));
    let group = groups
        .next()
        .ok_or("This Session is not a Project Master")?;
    if groups.next().is_some() {
        return Err("More than one Project has this Master".into());
    }
    let id = wire::field(group, "id").ok_or("Missing Project ID")?;
    let revision = group["revision"]
        .as_u64()
        .ok_or("Missing Project revision")?;
    let count = group["memberCount"]
        .as_u64()
        .ok_or("Missing Project member count")?;
    let result = wire::read(client, "coordination.memberExecution", Scope::Machine, json!({
        "params": {"groupID": id},
        "payload": {"masterSessionID": master, "revision": revision, "memberCount": count, "execution": execution}
    })).await.map_err(|error| format!("{error}. Not retried."))?;
    readback(&result["data"], count, master)
}

fn readback(data: &Value, count: u64, master: &str) -> Result<Vec<String>, String> {
    let members = data["members"]
        .as_array()
        .ok_or("Missing member readback")?;
    if members.len() as u64 != count {
        return Err(format!(
            "Expected {count} member results, received {}",
            members.len()
        ));
    }
    if members.is_empty() {
        return Ok(vec!["No current members".into()]);
    }
    let mut seen = BTreeSet::new();
    members
        .iter()
        .map(|member| {
            let id = wire::field(member, "sessionID").ok_or("Missing member Session ID")?;
            if id == master || !seen.insert(id) {
                return Err("Invalid member Session in readback".into());
            }
            let changed = if member["changed"]
                .as_bool()
                .ok_or("Missing member change status")?
            {
                "changed"
            } else {
                "unchanged"
            };
            let mode = wire::field(member, "execution");
            let execution = mode.unwrap_or("execution mode not provided");
            Ok(match wire::field(member, "error") {
                Some(error) => format!("{id} · failed · {execution} · {changed}: {error}"),
                None if mode.is_none() => {
                    format!("{id} · failed · {changed}: missing execution readback")
                }
                None => format!("{id} · {execution} · {changed}"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{browse, terminal::Key, view};

    const SIZE: (usize, usize) = (110, 30);

    fn screen(app: &App) -> String {
        view::frame(app, SIZE)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn member_sandbox_is_discoverable_and_separate_from_the_family_toggle() {
        let mut app = browse::sample();
        app.modal = Modal::Help;
        assert!(screen(&app).contains("/sandbox members full_access|sandboxed"));
        app.edit(Key::Escape, SIZE);
        app.edit(Key::Char('i'), SIZE);
        for ch in "/sandbox".chars() {
            app.edit(Key::Char(ch), SIZE);
        }
        assert!(screen(&app).contains("/sandbox members full_access|sandboxed"));
        let Action::Control(_, call, _) = app.edit(Key::Enter, SIZE) else {
            panic!("expected family toggle")
        };
        assert_eq!(call.operation, "session.autonomy.set");
        assert_eq!(call.request["payload"], json!({"execution":"full_access"}));

        for mode in ["full_access", "sandboxed"] {
            let mut app = browse::sample();
            app.edit(Key::Char('i'), SIZE);
            for ch in format!("/sandbox members {mode}").chars() {
                app.edit(Key::Char(ch), SIZE);
            }
            let Action::MemberExecution(master, execution) = app.edit(Key::Enter, SIZE) else {
                panic!("expected member execution")
            };
            assert_eq!(Some(&*master), app.id.as_deref());
            assert_eq!(execution, mode);
            assert!(app.draft.text().is_empty() && !app.has_local_submissions());
            assert!(matches!(app.edit(Key::Enter, SIZE), Action::None));
        }
    }

    #[test]
    fn member_sandbox_rejects_invalid_or_indirect_input_locally() {
        for input in [
            "/sandbox members",
            "/sandbox members FULL_ACCESS",
            "/sandbox members sandboxed extra",
            "/sandbox full_access",
            "/sandbox members\nfull_access",
        ] {
            let mut app = browse::sample();
            app.commands = vec![json!({"name":"sandbox"})];
            app.edit(Key::Char('i'), SIZE);
            app.draft.insert(input);
            assert!(
                matches!(app.edit(Key::Enter, SIZE), Action::None),
                "{input}"
            );
            assert!(app.danger && !app.has_local_submissions(), "{input}");
        }
        for case in ["paste", "home", "remote", "loading", "queue", "steer"] {
            let mut app = browse::sample();
            let text = "/sandbox members full_access";
            if case == "paste" {
                app.edit(Key::Paste(text.into()), SIZE);
            } else {
                app.draft.insert(text);
            }
            let mut delivery = None;
            match case {
                "home" => app.id = None,
                "remote" => app.remote_runtime = true,
                "loading" => app.fresh = false,
                "queue" => delivery = Some(Delivery::Queue),
                "steer" => delivery = Some(Delivery::Steer),
                _ => {}
            }
            assert!(
                matches!(app.submit_prompt(delivery), Action::None),
                "{case}"
            );
            assert!(app.danger && !app.has_local_submissions(), "{case}");
        }
    }

    fn summary(id: &str, master: &str, revision: u64) -> Value {
        json!({"id":id,"name":"Example","revision":revision,"active":true,"masterSessionID":master,
            "memberCount":3,"settings":{"concurrency":2},"time":{"created":1,"updated":2}})
    }

    #[compio::test]
    async fn member_execution_shows_effective_results_and_failures() {
        let mut app = browse::sample();
        let before = app.autonomy.clone();
        app.edit(Key::Char('i'), SIZE);
        app.draft.insert("/sandbox members full_access");
        let Action::MemberExecution(master, mode) = app.edit(Key::Enter, SIZE) else {
            panic!("expected member execution")
        };
        let (client, mut peer) = crate::testing::peer().await;
        let (result, ()) = futures_util::join!(perform(&client, &master, mode), async {
            let groups = json!({"data":[summary("cgrp_other", "ses_palette_keyboard_child", 9), summary("cgrp_current", &master, 17)]});
            assert_eq!(
                peer.answer(groups).await,
                ("coordination.list".into(), json!({}))
            );
            let receipt = json!({"data":{"members":[
                {"sessionID":"ses_one","execution":"full_access","changed":true},
                {"sessionID":"ses_two","execution":"sandboxed","changed":false},
                {"sessionID":"ses_three","changed":false,"error":"Unable to read\u{1b}"}
            ]}});
            assert_eq!(
                peer.answer(receipt).await,
                (
                    "coordination.memberExecution".into(),
                    json!({
                        "params":{"groupID":"cgrp_current"},
                        "payload":{"masterSessionID":"ses_palette_keyboard","revision":17,"memberCount":3,"execution":"full_access"}
                    })
                )
            );
        });
        client.shutdown().await.unwrap();
        app.settle_member_execution(&master, result);
        let panel = screen(&app);
        for line in [
            "ses_one · full_access · changed",
            "ses_two · sandboxed · unchanged",
            r"ses_three · failed · execution mode not provided · unchanged: Unable to read\u{1b}",
        ] {
            assert!(panel.contains(line), "{panel}");
        }
        assert_eq!(app.autonomy, before);
        assert!(!app.has_local_submissions());
        app.edit(Key::Escape, SIZE);
        assert!(matches!(app.modal, Modal::None));
    }

    #[compio::test]
    async fn member_execution_requires_exact_master_and_never_retries_stale_revision() {
        let (client, mut peer) = crate::testing::peer().await;
        let groups = json!({"data":[summary("cgrp_current", "ses_master", 31)]});
        let (result, request) = futures_util::join!(
            perform(&client, "ses_master_child", "full_access"),
            peer.answer(groups.clone())
        );
        assert_eq!(request.0, "coordination.list");
        assert!(result.unwrap_err().contains("not a Project Master"));
        let (result, ()) = futures_util::join!(
            perform(&client, "ses_master", "sandboxed"),
            async {
                assert_eq!(peer.answer(groups).await.0, "coordination.list");
                let refusal = json!({"_tag":"CoordinationError","reason":"stale","message":"Project revision changed"});
                assert_eq!(
                    peer.reject("ycoding.v5.CoordinationError", refusal).await,
                    (
                        "coordination.memberExecution".into(),
                        json!({"params":{"groupID":"cgrp_current"},
                "payload":{"masterSessionID":"ses_master","revision":31,"memberCount":3,"execution":"sandboxed"}})
                    )
                );
            }
        );
        assert!(result.unwrap_err().contains("Project revision changed"));
        client.shutdown().await.unwrap();
    }

    #[test]
    fn member_execution_scrolls_to_the_last_member_and_wraps_its_error() {
        let mut app = browse::sample();
        if !app.sheets.composing {
            app.edit(Key::Char('i'), SIZE);
        }
        app.draft.insert("/sandbox members sandboxed");
        let Action::MemberExecution(master, _) = app.edit(Key::Enter, SIZE) else {
            panic!("expected member execution")
        };
        let mut rows = (1..=40)
            .map(|index| format!("ses_{index} · sandboxed · unchanged"))
            .collect::<Vec<_>>();
        rows.push(format!(
            "ses_last · failed: {}readback unavailable",
            "detail ".repeat(14)
        ));
        app.settle_member_execution(&master, Ok(rows));
        assert!(!screen(&app).contains("ses_last"));
        app.edit(Key::End, SIZE);
        let end = screen(&app);
        assert!(
            end.contains("ses_last · failed") && end.contains("readback unavailable"),
            "{end}"
        );
    }

    #[test]
    fn member_execution_requires_complete_readback_and_ignores_obsolete_receipts() {
        let empty = json!({"members":[]});
        assert!(readback(&empty, 1, "ses_master").is_err());
        assert_eq!(
            readback(&empty, 0, "ses_master").unwrap(),
            ["No current members"]
        );
        let mut app = browse::sample();
        let run = |app: &mut App| {
            if !app.sheets.composing {
                app.edit(Key::Char('i'), SIZE);
            }
            app.draft.insert("/sandbox members sandboxed");
            let Action::MemberExecution(owner, _) = app.edit(Key::Enter, SIZE) else {
                panic!("expected member execution")
            };
            owner
        };
        let previous = run(&mut app);
        app.edit(Key::Escape, SIZE);
        let current = run(&mut app);
        app.settle_member_execution(&previous, Err("old response".into()));
        assert!(screen(&app).contains("Updating members"));
        app.disconnected("Connection closed");
        app.settle_member_execution(&current, Ok(vec!["late success".into()]));
        let panel = screen(&app);
        assert!(panel.contains("outcome unknown; not retried"), "{panel}");
        assert!(!panel.contains("late success"));
    }
}
