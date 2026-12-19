use std::{collections::BTreeSet, rc::Rc};

use serde_json::{Map, Value as Json, json};
use ycoding_client::atelier::{
    eval::{self, State},
    spec::{Spec, Value, ViewBody},
};

use super::{
    Incoming, Origin, Outgoing, Store,
    assembly::{SceneState, valid_camera},
    raster, store,
};
use crate::{
    scenario_sync::{self as wire, Action, Change, Operation},
    ui::{self, Intent},
};

fn normalize_zero(value: f32) -> f32 {
    if value == 0. { 0. } else { value }
}

fn decode_f32(value: &Json) -> Option<f32> {
    let number = value.as_f64().filter(|number| number.is_finite())?;
    let cast = number as f32;
    cast.is_finite().then_some(cast)
}

pub(super) fn encode_scene_into(map: &mut Map<String, Json>, scene: &SceneState) {
    if let Some(selected) = &scene.selected {
        map.insert("selected".into(), json!(selected));
    }
    if let Some(hidden) = &scene.hidden {
        map.insert("hidden".into(), json!(hidden));
    }
    if let Some(isolated) = scene.isolated {
        map.insert("isolated".into(), json!(isolated));
    }
    if let Some(explode) = scene.explode.filter(|value| value.is_finite()) {
        map.insert(
            "explode".into(),
            json!(normalize_zero(explode.clamp(0., 1.))),
        );
    }
    if let Some(camera) = scene.camera {
        let value = match camera.filter(|camera| valid_camera(*camera)) {
            None => Json::Null,
            Some(camera) => json!({
                "target": [
                    normalize_zero(camera.target[0]),
                    normalize_zero(camera.target[1]),
                    normalize_zero(camera.target[2]),
                ],
                "yaw": normalize_zero(camera.yaw),
                "pitch": normalize_zero(camera.pitch),
                "distance": normalize_zero(camera.distance),
            }),
        };
        map.insert("camera".into(), value);
    }
}

pub(super) fn decode_scene(map: &Map<String, Json>) -> Option<SceneState> {
    let selected = match map.get("selected") {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::String(id)) => Some(Some(id.clone())),
        Some(_) => return None,
    };
    let hidden = match map.get("hidden") {
        None => None,
        Some(Json::Array(items)) => Some(
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<BTreeSet<String>>>()?,
        ),
        Some(_) => return None,
    };
    let isolated = match map.get("isolated") {
        None => None,
        Some(Json::Bool(flag)) => Some(*flag),
        Some(_) => return None,
    };
    let explode = match map.get("explode") {
        None => None,
        Some(value) => {
            let number = decode_f32(value)?;
            Some((0. ..=1.).contains(&number).then_some(number)?)
        }
    };
    let camera = match map.get("camera") {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::Object(object)) => {
            let target = object.get("target")?.as_array()?;
            if target.len() != 3 {
                return None;
            }
            let target = [
                decode_f32(&target[0])?,
                decode_f32(&target[1])?,
                decode_f32(&target[2])?,
            ];
            let yaw = decode_f32(object.get("yaw")?)?;
            let pitch = decode_f32(object.get("pitch")?)?;
            let distance = decode_f32(object.get("distance")?)?;
            if distance <= 0. {
                return None;
            }
            let camera = raster::Camera {
                target,
                distance,
                yaw,
                pitch,
                field_of_view: raster::FIELD_OF_VIEW,
            };
            Some(valid_camera(camera).then_some(Some(camera))?)
        }
        Some(_) => return None,
    };
    Some(SceneState {
        selected,
        hidden,
        isolated,
        explode,
        camera,
    })
}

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

pub(crate) fn encode(values: &State, scene: &SceneState) -> Json {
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
    let mut content = Map::new();
    content.insert("values".into(), Json::Object(values));
    encode_scene_into(&mut content, scene);
    Json::Object(content)
}

pub(super) fn snapshot(spec: &Spec, values: &State, scene: &SceneState) -> Json {
    let mut content = encode(values, scene);
    let evaluation = eval::evaluate(spec, values);
    content["inputs"] = Json::Array(
        spec.inputs
            .iter()
            .map(|input| {
                let text = eval::display(spec, values, &evaluation, &input.id)
                    .unwrap_or_else(|| "unavailable".into());
                json!({"id": input.id, "label": input.label, "text": text})
            })
            .collect(),
    );
    if let Some(id) = spec.views.iter().find_map(|view| match &view.body {
        ViewBody::Values { items } => items.first(),
        _ => None,
    }) {
        let label = spec
            .nodes
            .iter()
            .find(|node| node.id == *id)
            .map_or(id, |node| &node.label);
        let value =
            eval::display(spec, values, &evaluation, id).unwrap_or_else(|| "unavailable".into());
        let mut result = json!({"id": id, "label": label, "value": value});
        if let Some(amount) = super::compare::number(values, &evaluation, id) {
            result["amount"] = json!(amount);
        }
        content["result"] = result;
    }
    content
}

pub(crate) fn decode(content: &Json) -> Option<(State, SceneState)> {
    let object = content.as_object()?;
    let values = object.get("values")?.as_object()?;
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
    let scene = decode_scene(object)?;
    Some((values, scene))
}

pub(crate) fn incoming(entry: &wire::Entry) -> Option<Incoming> {
    let (values, scene) = decode(&entry.content)?;
    Some(Incoming {
        id: entry.id.clone(),
        origin: origin(entry.action),
        from: entry.from.clone(),
        revision: u32::try_from(entry.revision).ok()?,
        values,
        scene,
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
            content: outgoing.content.clone(),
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
    let owner = (Rc::downgrade(&store.0), submit.clone(), session.clone());
    store.link(Some(Rc::new(move |outgoing| {
        let (weak, submit, session) = &owner;
        let Some(store) = weak.upgrade().map(Store) else {
            return;
        };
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

pub fn sync_retry(ui: &super::super::TranscriptUi, state: &ui::State, submit: &Rc<dyn Fn(Intent)>) {
    let store = store(ui);
    wire_retry_hook(&store, state, submit);
}

fn wire_retry_hook(store: &Store, state: &ui::State, submit: &Rc<dyn Fn(Intent)>) {
    let (Some(connection), Some(session)) = (
        state.connection.revision(),
        state.chat.selected_session.clone(),
    ) else {
        store.set_retry_hook(None);
        return;
    };
    let epoch = state.scenarios_epoch;
    let submit = submit.clone();
    store.set_retry_hook(Some(Rc::new(move |_key| {
        submit(Intent::Refresh);
        submit(Intent::LoadScenarios {
            connection,
            epoch,
            session: session.clone(),
        });
    })));
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap};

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
            content: json!({"values": {"power": 80., "fan": true}, "selected": "plate"}),
        }
    }

    #[test]
    fn content_round_trips_values_and_selection() {
        let values = BTreeMap::from([
            ("power".to_owned(), Value::Number(80.)),
            ("fan".to_owned(), Value::Bool(true)),
        ]);
        let scene = SceneState {
            selected: Some(Some("plate".into())),
            hidden: Some(BTreeSet::from(["fin".into()])),
            isolated: Some(true),
            explode: Some(0.5),
            camera: Some(Some(raster::Camera {
                target: [1., 2., 3.],
                distance: 8.,
                yaw: -0.5,
                pitch: 0.4,
                field_of_view: raster::FIELD_OF_VIEW,
            })),
        };
        let content = encode(&values, &scene);
        assert_eq!(decode(&content), Some((values, scene)));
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
        let (values, scene) = decode(&web).unwrap();
        assert_eq!(values.get("stop"), Some(&Value::Number(13.)));
        assert_eq!(values.get("rays"), Some(&Value::Bool(true)));
        assert_eq!(scene.selected, Some(Some("iris".into())));
        let cleared = json!({"values": {"stop": 4}, "selected": null, "inputs": []});
        assert_eq!(decode(&cleared).unwrap().1.selected, Some(None));
        let omitted = json!({"values": {"stop": 4}, "inputs": []});
        assert_eq!(decode(&omitted).unwrap().1.selected, None);
    }

    #[test]
    fn malformed_scene_fields_are_rejected_while_legacy_and_omitted_stay_valid() {
        for bad in [
            json!({"values": {}, "hidden": null}),
            json!({"values": {}, "hidden": "plate"}),
            json!({"values": {}, "hidden": [1]}),
            json!({"values": {}, "isolated": null}),
            json!({"values": {}, "isolated": "yes"}),
            json!({"values": {}, "isolated": 1}),
            json!({"values": {}, "explode": null}),
            json!({"values": {}, "explode": -0.01}),
            json!({"values": {}, "explode": 1.01}),
            json!({"values": {}, "explode": "0.5"}),
            json!({"values": {}, "explode": true}),
            json!({"values": {}, "camera": []}),
            json!({"values": {}, "camera": "home"}),
            json!({"values": {}, "camera": {"target": [0, 0], "yaw": 0, "pitch": 0, "distance": 5}}),
            json!({"values": {}, "camera": {"target": [0, "x", 0], "yaw": 0, "pitch": 0, "distance": 5}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": "0", "pitch": 0, "distance": 5}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": null, "distance": 5}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": 0, "distance": 0}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": 0, "distance": -3}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": 0}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": 0, "distance": 1e308}}),
            json!({"values": {}, "camera": {"target": [0, 0, 0], "yaw": 0, "pitch": 0, "distance": 1e-46}}),
        ] {
            assert!(decode(&bad).is_none(), "expected rejection for {bad}");
        }
    }

    #[test]
    fn retry_hook_clears_when_unscoped_and_dispatches_refresh_and_scoped_load_when_connected() {
        let store = Store::default();
        let sent: Rc<RefCell<Vec<Intent>>> = Rc::default();
        let captured = sent.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            captured.borrow_mut().push(intent);
        });

        let disconnected = ui::State::default();
        wire_retry_hook(&store, &disconnected, &submit);
        store.retry_update("msg_45-bike");
        assert!(sent.borrow().is_empty());
        assert!(
            store
                .notice("msg_45-bike")
                .is_some_and(|text| text.contains("Retry"))
        );

        let mut connected = ui::State::default();
        connected.connection.phase = ui::ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 1,
        };
        connected.chat.selected_session = Some("ses_45".into());
        connected.scenarios_epoch = 3;
        assert!(store.begin_load((9, "ses_45".into(), 3)));

        wire_retry_hook(&store, &connected, &submit);
        store.retry_update("msg_45-bike");
        assert!(store.notice("msg_45-bike").is_none());
        assert!(
            !store.begin_load((9, "ses_45".into(), 3)),
            "a repaint must not dispatch the retry twice"
        );
        let emitted = sent.borrow().clone();
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[0], Intent::Refresh);
        assert_eq!(
            emitted[1],
            Intent::LoadScenarios {
                connection: 9,
                epoch: 3,
                session: "ses_45".into(),
            }
        );
        let transcript = super::super::super::TranscriptUi::default();
        sync_scenarios(&transcript, &connected, &submit);
        let released = Rc::downgrade(&submit);
        drop(submit);
        drop(store);
        drop(transcript);
        assert!(
            released.upgrade().is_none(),
            "closed transcript retained retry callback"
        );
    }
}
