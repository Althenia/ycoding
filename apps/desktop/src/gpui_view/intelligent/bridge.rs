use std::rc::Rc;

use serde_json::{Map, Value as Json, json};
use ycoding_client::atelier::{eval::State, spec::Value};

use super::{Incoming, Origin, Outgoing, store};
use crate::{
    scenario_sync::{self as wire, Action, Change, Operation},
    ui::{self, Intent},
};

fn action(origin: Origin) -> Action {
    match origin {
        Origin::Save => Action::Save,
        Origin::Fork => Action::Fork,
        Origin::Restore => Action::Restore,
    }
}

fn origin(action: Action) -> Origin {
    match action {
        Action::Save => Origin::Save,
        Action::Fork => Origin::Fork,
        Action::Restore => Origin::Restore,
    }
}

pub(crate) fn encode(values: &State, selected: Option<&str>) -> Json {
    let values: Map<String, Json> = values
        .iter()
        .map(|(id, value)| {
            let value = match value {
                Value::Number(number) => json!(number),
                Value::Bool(flag) => json!(flag),
            };
            (id.clone(), value)
        })
        .collect();
    json!({"values": values, "selected": selected})
}

pub(crate) fn decode(content: &Json) -> Option<(State, Option<String>)> {
    let values = content.get("values")?.as_object()?;
    let values = values
        .iter()
        .map(|(id, value)| {
            let value = match value {
                Json::Bool(flag) => Value::Bool(*flag),
                other => Value::Number(other.as_f64().filter(|number| number.is_finite())?),
            };
            Some((id.clone(), value))
        })
        .collect::<Option<State>>()?;
    let selected = match content.get("selected") {
        None | Some(Json::Null) => None,
        Some(Json::String(id)) => Some(id.clone()),
        Some(_) => return None,
    };
    Some((values, selected))
}

pub(crate) fn incoming(entry: &wire::Entry) -> Option<Incoming> {
    let (values, selected) = decode(&entry.content)?;
    Some(Incoming {
        id: entry.id.clone(),
        origin: origin(entry.action),
        from: entry.from.clone(),
        revision: u32::try_from(entry.revision).ok()?,
        values,
        selected,
    })
}

pub(crate) fn change(
    outgoing: &Outgoing,
    key: wire::Key,
    connection: u64,
    epoch: u64,
    session: String,
) -> Option<Change> {
    let operation = match (outgoing.origin, &outgoing.from) {
        (Origin::Save, None) => Operation::Save {
            label: outgoing.label.clone(),
            revision: u64::from(outgoing.revision),
            content: encode(&outgoing.values, outgoing.selected.as_deref()),
        },
        (branch, Some(from)) if branch != Origin::Save => Operation::Branch {
            action: action(branch),
            from: from.clone(),
            label: outgoing.label.clone(),
        },
        _ => return None,
    };
    Some(Change {
        connection,
        epoch,
        session,
        key,
        operation,
    })
}

pub fn sync_scenarios(
    ui: &super::super::TranscriptUi,
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
) {
    let store = store(ui);
    let (Some(connection), Some(session)) = (
        state.connection.revision(),
        state.chat.selected_session.clone(),
    ) else {
        store.link(None);
        return;
    };
    store.serve_remote();
    store.enter(&session);
    let epoch = state.scenarios_epoch;
    let owner = (store.clone(), submit.clone(), session.clone());
    store.link(Some(Rc::new(move |outgoing| {
        let (store, submit, session) = &owner;
        let Some(key) = store.binding(&outgoing.block) else {
            store.fail(
                &outgoing.block,
                "Not saved: this answer part cannot be identified. Your edits are kept.",
            );
            return;
        };
        if let Some(change) = change(&outgoing, key, connection, epoch, session.clone()) {
            submit(Intent::Scenario(Box::new(change)));
        }
    })));
    let ui::Read::Ready(transcript) = &state.chat.transcript else {
        return;
    };
    if store.has_interactive(&session, &transcript.value)
        && store.begin_load((connection, session.clone(), epoch))
    {
        submit(Intent::LoadScenarios {
            connection,
            epoch,
            session: session.clone(),
        });
    }
    if state.scenarios_session != session || state.scenarios_epoch != epoch {
        return;
    }
    for (block, key) in store.bound() {
        let Some(shared) = state.scenarios.get(&key) else {
            continue;
        };
        let entries = shared
            .entries
            .iter()
            .filter_map(incoming)
            .collect::<Vec<_>>();
        if !entries.is_empty() {
            store.apply_remote(&block, entries);
        }
    }
}

pub fn sync_meshes(
    ui: &super::super::TranscriptUi,
    state: &ui::State,
    submit: &Rc<dyn Fn(Intent)>,
) {
    let store = store(ui);
    let Some(connection) = state.connection.revision() else {
        store.set_meshes(&Default::default());
        store.forget_mesh_request();
        return;
    };
    let session = state.chat.selected_session.clone().unwrap_or_default();
    let wanted = store.wanted_meshes();
    if store.begin_mesh_request((connection, session.clone(), wanted.clone())) {
        submit(Intent::LoadMeshes {
            connection,
            session: session.clone(),
            artifacts: wanted,
        });
    }
    let held = if state.meshes_connection == connection && state.meshes_session == session {
        state.meshes.clone()
    } else {
        Default::default()
    };
    store.set_meshes(&held);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn key() -> wire::Key {
        wire::Key {
            message: "msg_a".into(),
            part: 2,
            block: "cooler".into(),
        }
    }

    fn outgoing(origin: Origin, from: Option<&str>) -> Outgoing {
        Outgoing {
            block: "msg_a-cooler".into(),
            origin,
            from: from.map(str::to_owned),
            label: "Saved 65.8 °C".into(),
            revision: 3,
            values: BTreeMap::from([
                ("power".to_owned(), Value::Number(80.)),
                ("fan".to_owned(), Value::Bool(true)),
            ]),
            selected: Some("plate".into()),
        }
    }

    #[test]
    fn content_round_trips_values_and_selection() {
        let sent = outgoing(Origin::Save, None);
        let content = encode(&sent.values, sent.selected.as_deref());
        assert_eq!(decode(&content), Some((sent.values, sent.selected)));
    }

    #[test]
    fn malformed_content_and_out_of_range_revisions_are_dropped() {
        for bad in [
            json!({}),
            json!({"values": [1]}),
            json!({"values": {"power": "high"}}),
            json!({"values": {}, "selected": 4}),
        ] {
            assert_eq!(decode(&bad), None, "{bad}");
        }
        let entry = |revision: u64, content: Json| wire::Entry {
            id: "scn_1".into(),
            action: Action::Save,
            from: None,
            label: "x".into(),
            revision,
            content,
            created: 1,
        };
        let good = json!({"values": {"power": 80.0}, "selected": null});
        assert!(incoming(&entry(1, good.clone())).is_some());
        assert!(incoming(&entry(u64::MAX, good)).is_none());
        assert!(incoming(&entry(1, json!("nope"))).is_none());
    }

    #[test]
    fn a_save_carries_its_content_and_a_branch_names_its_source_entry() {
        let save = change(&outgoing(Origin::Save, None), key(), 7, 4, "ses_a".into()).unwrap();
        let Operation::Save {
            revision, content, ..
        } = &save.operation
        else {
            panic!("save expected");
        };
        assert_eq!((save.connection, save.epoch, *revision), (7, 4, 3));
        assert_eq!(content["selected"], "plate");
        let fork = change(
            &outgoing(Origin::Fork, Some("scn_1")),
            key(),
            7,
            4,
            "ses_a".into(),
        )
        .unwrap();
        assert!(matches!(
            fork.operation,
            Operation::Branch { action: Action::Fork, ref from, .. } if from == "scn_1"
        ));
        assert!(
            change(
                &outgoing(Origin::Restore, None),
                key(),
                7,
                4,
                "ses_a".into()
            )
            .is_none()
        );
    }

    #[test]
    fn web_content_with_inputs_and_a_null_selection_decodes_to_the_same_values() {
        let web = json!({
            "values": {"stop": 13, "rays": true},
            "selected": "iris",
            "inputs": [{"id": "stop", "label": "Stop", "text": "f/8"}]
        });
        let (values, selected) = decode(&web).unwrap();
        assert_eq!(values.get("stop"), Some(&Value::Number(13.)));
        assert_eq!(values.get("rays"), Some(&Value::Bool(true)));
        assert_eq!(selected.as_deref(), Some("iris"));
        let cleared = json!({"values": {"stop": 4}, "selected": null, "inputs": []});
        assert_eq!(decode(&cleared).unwrap().1, None);
    }
}
