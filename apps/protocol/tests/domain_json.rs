use prost::{Message, Name};
use ycoding_protocol::{
    domain_json::{self, Domain},
    encode_lossless, limits, v5,
};

fn text(value: &str) -> Domain {
    Domain::Text(value.encode_utf16().collect())
}

fn key(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

fn object(entries: &[(&str, Domain)]) -> Domain {
    Domain::Object(
        entries
            .iter()
            .map(|(name, value)| (key(name), value.clone()))
            .collect(),
    )
}

fn lossless(value: &str) -> v5::LosslessString {
    encode_lossless(&value.encode_utf16().collect::<Vec<_>>())
}

fn encode(name: &str, value: &Domain) -> Result<Vec<u8>, domain_json::Error> {
    domain_json::encode(name, value, limits::BULK_MESSAGE_BYTES as usize)
}

#[test]
fn continuity_request_preserves_optional_opaque_revision() {
    let name = v5::CoordinationContinuityRequest::full_name();
    for since in [None, Some(text("")), Some(Domain::Text(vec![0xd800]))] {
        let mut params = vec![("groupID", text("cgrp_fixture"))];
        params.extend(since.map(|revision| ("sinceRevision", revision)));
        let value = object(&[("params", object(&params))]);
        let bytes = encode(&name, &value).unwrap();
        assert_eq!(domain_json::decode(&name, &bytes).unwrap(), value);
    }
}

#[test]
fn continuity_result_preserves_list_presence_and_bounds_decision_snapshot_revisions() {
    let name = v5::CoordinationContinuityResult::full_name();
    let snapshot = |changed, decisions| {
        object(&[(
            "data",
            object(&[
                ("groupID", text("cgrp_fixture")),
                ("masterSessionID", text("ses_master")),
                ("groupRevision", Domain::Number(4.0)),
                ("revision", text("opaque")),
                ("active", Domain::Bool(true)),
                ("changed", Domain::Bool(changed)),
                ("truncated", Domain::Bool(false)),
                ("outcomes", Domain::List(vec![])),
                ("workers", Domain::List(vec![])),
                ("decisions", Domain::List(decisions)),
            ]),
        )])
    };
    let decision = |supersedes| {
        object(&[
            ("key", text("choice")),
            ("value", Domain::Text(vec![0xd800])),
            ("revision", Domain::Number(9_007_199_254_740_991.0)),
            ("workID", text("work-fixture")),
            ("supersedes", Domain::Number(supersedes)),
        ])
    };
    for value in [snapshot(false, vec![]), snapshot(true, vec![decision(0.0)])] {
        let bytes = encode(&name, &value).unwrap();
        assert_eq!(domain_json::decode(&name, &bytes).unwrap(), value);
    }
    for invalid in [-1.0, 0.5, 9_007_199_254_740_992.0] {
        assert!(encode(&name, &snapshot(true, vec![decision(invalid)])).is_err());
    }
}

#[test]
fn member_execution_reply_keeps_members_as_a_named_list() {
    let name = "ycoding.v5.coordination_member_execution_Reply";
    for members in [
        vec![],
        vec![
            object(&[
                ("sessionID", text("ses_changed")),
                ("execution", text("sandboxed")),
                ("changed", Domain::Bool(true)),
            ]),
            object(&[
                ("sessionID", text("ses_unavailable")),
                ("changed", Domain::Bool(false)),
                ("error", text("Effective execution unavailable")),
            ]),
        ],
    ] {
        let result = object(&[("data", object(&[("members", Domain::List(members))]))]);
        let bytes = encode(name, &result).unwrap();
        assert_eq!(domain_json::decode(name, &bytes).unwrap(), result);
    }
}

#[test]
fn admission_commands_return_content_free_receipts() {
    for (name, kind) in [
        ("ycoding.v5.session_prompt_Result", "user"),
        ("ycoding.v5.session_command_Result", "user"),
        ("ycoding.v5.session_synthetic_Result", "synthetic"),
    ] {
        let receipt = [
            ("admittedSeq", Domain::Number(7.0)),
            ("id", text("msg_admitted")),
            ("sessionID", text("ses_admission")),
            ("timeCreated", Domain::Number(100.0)),
            ("type", text(kind)),
            ("delivery", text("queue")),
        ];
        let response = object(&[("data", object(&receipt))]);
        let bytes = encode(name, &response)
            .unwrap_or_else(|error| panic!("{name} must accept a content-free receipt: {error:?}"));
        assert_eq!(domain_json::decode(name, &bytes).unwrap(), response);
        for missing in 0..receipt.len() {
            let incomplete = receipt
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != missing)
                .map(|(_, field)| field.clone())
                .collect::<Vec<_>>();
            assert!(encode(name, &object(&[("data", object(&incomplete))])).is_err());
        }
        let mut payload_bearing = receipt.to_vec();
        payload_bearing.push(("data", object(&[("text", text("obsolete input"))])));
        assert!(encode(name, &object(&[("data", object(&payload_bearing))])).is_err());
    }
}

#[test]
fn metadata_names_every_field_and_oneof_of_a_message() {
    let message = domain_json::message("ycoding.v5.session_create_Request_payload").unwrap();
    assert_eq!(message.name, "ycoding.v5.session_create_Request_payload");
    let fields = message
        .fields
        .iter()
        .map(|field| (field.name, field.tag, field.required, field.repeated))
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            ("id", 1, false, false),
            ("parentID", 2, false, false),
            ("agent", 3, false, false),
            ("model", 4, false, false),
            ("location", 5, false, false),
            ("title", 6, false, false),
            ("scope", 7, false, false),
        ]
    );
    assert_eq!(message.fields[0].target, "ycoding.v5.LosslessString");
    let union = domain_json::message("ycoding.v5.SessionAutonomySet").unwrap();
    assert_eq!(union.oneofs, ["kind"]);
    assert!(union.fields.iter().all(|field| field.oneof == Some(0)));
    assert!(domain_json::message("ycoding.v5.Missing").is_none());
}

#[test]
fn metadata_exposes_protobuf_field_constraints() {
    let query = domain_json::message("ycoding.v5.SessionSubagentListQuery").unwrap();
    let limit = query
        .fields
        .iter()
        .find(|field| field.name == "limit")
        .unwrap();
    assert_eq!(
        limit.constraints,
        Some(ycoding_protocol::Constraints {
            integer_min: Some(1),
            integer_max: Some(10),
            ..Default::default()
        })
    );
    let cursor = query
        .fields
        .iter()
        .find(|field| field.name == "cursor")
        .unwrap();
    assert_eq!(cursor.constraints, None);

    let snapshot = domain_json::message("ycoding.v5.SessionSnapshotQuery").unwrap();
    let before = snapshot
        .fields
        .iter()
        .find(|field| field.name == "before")
        .unwrap();
    assert_eq!(
        before.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_min: Some(1),
            utf16_max: Some(256),
            ..Default::default()
        })
    );

    let ids = domain_json::message("ycoding.v5.UsageAccounting_PromptInput_inputIDs").unwrap();
    assert_eq!(
        ids.fields[0].constraints,
        Some(ycoding_protocol::Constraints {
            count_min: Some(1),
            count_max: Some(100),
            ..Default::default()
        })
    );
}

#[test]
fn conditional_snapshot_fields_are_additive_and_bounded() {
    let query = domain_json::message("ycoding.v5.SessionSnapshotQuery").unwrap();
    let known = query
        .fields
        .iter()
        .find(|field| field.name == "knownHead")
        .unwrap();
    assert_eq!(
        (known.tag, known.required, known.repeated),
        (3, false, false)
    );
    assert_eq!(
        known.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_max: Some(256),
            ..Default::default()
        })
    );
    let projection = domain_json::message("ycoding.v5.SessionProjection").unwrap();
    let token = projection
        .fields
        .iter()
        .find(|field| field.name == "headToken")
        .unwrap();
    assert_eq!(
        (token.tag, token.required, token.repeated),
        (8, false, false)
    );
    assert_eq!(
        token.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_min: Some(1),
            utf16_max: Some(256),
            ..Default::default()
        })
    );
    let unchanged = projection
        .fields
        .iter()
        .find(|field| field.name == "headUnchanged")
        .unwrap();
    assert_eq!(
        (unchanged.tag, unchanged.required, unchanged.repeated),
        (9, false, false)
    );
    for value in ["", "token"] {
        let query = object(&[("knownHead", text(value))]);
        let bytes = encode("ycoding.v5.SessionSnapshotQuery", &query).unwrap();
        assert_eq!(
            domain_json::decode("ycoding.v5.SessionSnapshotQuery", &bytes).unwrap(),
            query
        );
    }
    assert!(
        encode(
            "ycoding.v5.SessionSnapshotQuery",
            &object(&[("knownHead", text(&"x".repeat(257)))])
        )
        .is_err()
    );
}

#[test]
fn coordination_create_and_info_preserve_optional_utf16_bounded_outcome() {
    let create = domain_json::message("ycoding.v5.Coordination_CreateInput").unwrap();
    let create_outcome = create
        .fields
        .iter()
        .find(|field| field.name == "outcome")
        .unwrap();
    assert_eq!(
        (
            create_outcome.tag,
            create_outcome.required,
            create_outcome.repeated
        ),
        (4, false, false)
    );
    assert_eq!(
        create_outcome.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_min: Some(1),
            utf16_max: Some(2000),
            ..Default::default()
        })
    );

    let info = domain_json::message("ycoding.v5.Coordination_Info").unwrap();
    let info_outcome = info
        .fields
        .iter()
        .find(|field| field.name == "outcome")
        .unwrap();
    assert_eq!(
        (
            info_outcome.tag,
            info_outcome.required,
            info_outcome.repeated
        ),
        (10, false, false)
    );
    assert_eq!(
        info_outcome.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_min: Some(1),
            utf16_max: Some(2000),
            ..Default::default()
        })
    );

    let create_request = |outcome: Option<Domain>| {
        let mut payload = vec![
            ("name", text("Project")),
            ("masterSessionID", text("ses_master")),
            ("memberSessionIDs", Domain::List(vec![])),
        ];
        if let Some(value) = outcome {
            payload.push(("outcome", value));
        }
        object(&[("payload", object(&payload))])
    };
    let max_surrogate = text(&"😀".repeat(1000));
    let lone_surrogate = Domain::Text(vec![0xd800]);
    for outcome in [
        None,
        Some(text("Ship #82")),
        Some(max_surrogate.clone()),
        Some(lone_surrogate.clone()),
    ] {
        let value = create_request(outcome);
        let bytes = encode("ycoding.v5.coordination_create_Request", &value).unwrap();
        assert_eq!(
            domain_json::decode("ycoding.v5.coordination_create_Request", &bytes).unwrap(),
            value
        );
    }
    for invalid in [
        text(""),
        text(&"x".repeat(2001)),
        text(&format!("{}x", "😀".repeat(1000))),
    ] {
        assert!(
            encode(
                "ycoding.v5.coordination_create_Request",
                &create_request(Some(invalid))
            )
            .is_err()
        );
    }

    let participant = object(&[
        ("sessionID", text("ses_master")),
        ("title", text("Master")),
        ("location", object(&[("directory", text("/fixture"))])),
        ("state", text("idle")),
        ("lastActivity", Domain::Number(0.0)),
        ("pending", Domain::List(vec![])),
    ]);
    let info_result = |outcome: Option<Domain>| {
        let mut fields = vec![
            ("id", text("cgrp_fixture")),
            ("name", text("Project")),
            ("revision", Domain::Number(0.0)),
            ("active", Domain::Bool(false)),
            ("master", participant.clone()),
            ("members", Domain::List(vec![])),
            ("settings", object(&[("concurrency", Domain::Null)])),
            (
                "time",
                object(&[
                    ("created", Domain::Number(1.0)),
                    ("updated", Domain::Number(1.0)),
                ]),
            ),
        ];
        if let Some(value) = outcome {
            fields.push(("outcome", value));
        }
        object(&[("data", object(&fields))])
    };
    for name in [
        "ycoding.v5.coordination_create_Result",
        "ycoding.v5.coordination_get_Result",
    ] {
        for outcome in [
            None,
            Some(text("Ship #82")),
            Some(max_surrogate.clone()),
            Some(lone_surrogate.clone()),
        ] {
            let value = info_result(outcome);
            let bytes = encode(name, &value).unwrap();
            assert_eq!(domain_json::decode(name, &bytes).unwrap(), value);
        }
        for invalid in [
            text(""),
            text(&"x".repeat(2001)),
            text(&format!("{}x", "😀".repeat(1000))),
        ] {
            assert!(encode(name, &info_result(Some(invalid))).is_err());
        }
    }
}

#[test]
fn transcript_segments_are_opt_in_and_bound_cached_references() {
    let request = "ycoding.v5.SessionSnapshotQuery";
    let query = object(&[
        ("limit", Domain::Number(100.0)),
        ("transcript", object(&[])),
    ]);
    let bytes = encode(request, &query).unwrap();
    let decoded = domain_json::decode(request, &bytes).unwrap();
    assert_ne!(decoded, object(&[("limit", Domain::Number(100.0))]));
    let invalid = object(&[(
        "transcript",
        object(&[("segments", Domain::List(vec![text(&"0".repeat(64)); 513]))]),
    )]);
    assert!(encode(request, &invalid).is_err());
    let projection = domain_json::message("ycoding.v5.SessionProjection").unwrap();
    assert_eq!(
        projection
            .fields
            .iter()
            .find(|field| field.name == "transcript")
            .map(|field| (field.tag, field.required)),
        Some((10, false))
    );
}

#[test]
fn enumerations_carry_canonical_domain_labels() {
    let reply = domain_json::enumeration("ycoding.v5.Permission_Reply").unwrap();
    let values = reply
        .values
        .iter()
        .map(|value| (value.number, value.name, value.label))
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        [
            (1, "PERMISSION_REPLY_ONCE", Some("once")),
            (2, "PERMISSION_REPLY_ALWAYS", Some("always")),
            (3, "PERMISSION_REPLY_REJECT", Some("reject")),
        ]
    );
    let goal = domain_json::message("ycoding.v5.SessionAutonomySetValue1_goal").unwrap();
    let literal = goal
        .fields
        .iter()
        .map(|field| (field.name, field.literal))
        .collect::<Vec<_>>();
    assert_eq!(
        literal,
        [
            ("value_1", None),
            ("value_2", Some("true")),
            ("clear", None)
        ]
    );
}

#[test]
fn records_encode_to_the_canonical_wire_and_decode_back() {
    let value = object(&[(
        "payload",
        object(&[("id", text("ses_alpha")), ("agent", text("build"))]),
    )]);
    let bytes = encode(&v5::SessionCreateRequest::full_name(), &value).unwrap();
    let expected = v5::SessionCreateRequest {
        payload: v5::SessionCreateRequestPayload {
            id: Some(lossless("ses_alpha")),
            agent: Some(lossless("build")),
            ..Default::default()
        },
    };
    assert_eq!(bytes, expected.encode_to_vec());
    assert_eq!(
        domain_json::decode(&v5::SessionCreateRequest::full_name(), &bytes).unwrap(),
        value
    );
}

#[test]
fn session_archive_request_time_and_log_item_preserve_optional_removed_without_input_alias() {
    let request_meta = domain_json::message("ycoding.v5.session_archive_Request").unwrap();
    let request_fields = request_meta
        .fields
        .iter()
        .map(|field| {
            (
                field.name,
                field.tag,
                field.required,
                field.repeated,
                field.target,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        request_fields,
        [
            (
                "params",
                1,
                true,
                false,
                "ycoding.v5.session_archive_Request_params"
            ),
            (
                "payload",
                2,
                false,
                false,
                "ycoding.v5.session_archive_Request_payload"
            ),
        ]
    );
    let payload_meta = domain_json::message("ycoding.v5.session_archive_Request_payload").unwrap();
    assert_eq!(
        payload_meta
            .fields
            .iter()
            .map(|field| (field.name, field.tag, field.required, field.repeated))
            .collect::<Vec<_>>(),
        [("removed", 1, false, false)]
    );
    let time_meta = domain_json::message("ycoding.v5.Session_Info_time").unwrap();
    assert_eq!(
        time_meta
            .fields
            .iter()
            .find(|field| field.name == "removed")
            .map(|field| (field.tag, field.required, field.repeated)),
        Some((6, false, false))
    );
    let log_meta = domain_json::message("ycoding.v5.SessionLogItemValue9_data").unwrap();
    assert_eq!(
        log_meta
            .fields
            .iter()
            .find(|field| field.name == "removed")
            .map(|field| (field.tag, field.required, field.repeated)),
        Some((2, false, false))
    );

    let archive_name = v5::SessionArchiveRequest::full_name();
    let params = object(&[("sessionID", text("ses_archive"))]);
    for (value, expected) in [
        (
            object(&[("params", params.clone())]),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: lossless("ses_archive"),
                },
                payload: None,
            },
        ),
        (
            object(&[("params", params.clone()), ("payload", object(&[]))]),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: lossless("ses_archive"),
                },
                payload: Some(v5::SessionArchiveRequestPayload { removed: None }),
            },
        ),
        (
            object(&[
                ("params", params.clone()),
                ("payload", object(&[("removed", Domain::Bool(false))])),
            ]),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: lossless("ses_archive"),
                },
                payload: Some(v5::SessionArchiveRequestPayload {
                    removed: Some(false),
                }),
            },
        ),
        (
            object(&[
                ("params", params.clone()),
                ("payload", object(&[("removed", Domain::Bool(true))])),
            ]),
            v5::SessionArchiveRequest {
                params: v5::SessionArchiveRequestParams {
                    session_id: lossless("ses_archive"),
                },
                payload: Some(v5::SessionArchiveRequestPayload {
                    removed: Some(true),
                }),
            },
        ),
    ] {
        let bytes = encode(&archive_name, &value).unwrap();
        assert_eq!(bytes, expected.encode_to_vec());
        assert_eq!(domain_json::decode(&archive_name, &bytes).unwrap(), value);
    }
    for invalid in [
        object(&[
            ("params", params.clone()),
            ("input", object(&[("removed", Domain::Bool(true))])),
        ]),
        object(&[
            ("params", params.clone()),
            ("payload", object(&[("removed", text("true"))])),
        ]),
        object(&[
            ("params", params),
            (
                "payload",
                object(&[
                    ("removed", Domain::Bool(true)),
                    ("extra", Domain::Bool(false)),
                ]),
            ),
        ]),
    ] {
        assert!(encode(&archive_name, &invalid).is_err());
    }

    let time_name = v5::SessionInfoTime::full_name();
    for value in [
        object(&[
            ("created", Domain::Number(10.0)),
            ("updated", Domain::Number(20.0)),
            ("archived", Domain::Number(30.0)),
        ]),
        object(&[
            ("created", Domain::Number(10.0)),
            ("updated", Domain::Number(20.0)),
            ("archived", Domain::Number(30.0)),
            ("removed", Domain::Number(40.0)),
        ]),
    ] {
        let bytes = encode(&time_name, &value).unwrap();
        assert_eq!(domain_json::decode(&time_name, &bytes).unwrap(), value);
    }

    let log_name = v5::SessionLogItemValue9Data::full_name();
    for value in [
        object(&[("sessionID", text("ses_archive"))]),
        object(&[
            ("sessionID", text("ses_archive")),
            ("removed", Domain::Bool(false)),
        ]),
        object(&[
            ("sessionID", text("ses_archive")),
            ("removed", Domain::Bool(true)),
        ]),
    ] {
        let bytes = encode(&log_name, &value).unwrap();
        assert_eq!(domain_json::decode(&log_name, &bytes).unwrap(), value);
    }
    assert!(
        encode(
            &log_name,
            &object(&[("sessionID", text("ses_archive")), ("removed", text("yes"))]),
        )
        .is_err()
    );
}

#[test]
fn lossless_strings_preserve_lone_surrogates() {
    let lone = Domain::Text(vec![0x61, 0xd800]);
    let value = object(&[("payload", object(&[("agent", lone.clone())]))]);
    let bytes = encode(&v5::SessionCreateRequest::full_name(), &value).unwrap();
    let decoded = v5::SessionCreateRequest::decode(bytes.as_slice()).unwrap();
    assert_eq!(
        decoded.payload.agent,
        Some(encode_lossless(&[0x61, 0xd800]))
    );
    assert_eq!(
        domain_json::decode(&v5::SessionCreateRequest::full_name(), &bytes).unwrap(),
        value
    );
}

#[test]
fn enums_encode_from_and_decode_to_labels_only() {
    let name = v5::SessionPermissionReplyRequestPayload::full_name();
    let bytes = encode(&name, &object(&[("reply", text("always"))])).unwrap();
    assert_eq!(
        v5::SessionPermissionReplyRequestPayload::decode(bytes.as_slice())
            .unwrap()
            .reply,
        2
    );
    assert_eq!(
        domain_json::decode(&name, &bytes).unwrap(),
        object(&[("reply", text("always"))])
    );
    assert!(
        encode(
            &name,
            &object(&[("reply", text("PERMISSION_REPLY_ALWAYS"))])
        )
        .is_err()
    );
    assert!(encode(&name, &object(&[("reply", Domain::Number(2.0))])).is_err());
}

#[test]
fn unions_select_the_first_branch_that_encodes_and_validates() {
    let name = v5::SessionAutonomySet::full_name();
    let goal = object(&[
        ("goal", text("ship the release")),
        ("maxNoProgress", Domain::Number(3.0)),
    ]);
    let bytes = encode(&name, &goal).unwrap();
    let expected = v5::SessionAutonomySet {
        kind: Some(v5::session_autonomy_set::Kind::Value1(
            v5::SessionAutonomySetValue1 {
                expected_revision: None,
                generation: None,
                goal: v5::SessionAutonomySetValue1Goal {
                    kind: Some(v5::session_autonomy_set_value1_goal::Kind::Value1(
                        lossless("ship the release"),
                    )),
                },
                max_no_progress: Some(3),
            },
        )),
    };
    assert_eq!(bytes, expected.encode_to_vec());
    assert_eq!(domain_json::decode(&name, &bytes).unwrap(), goal);

    let cleared = object(&[("goal", Domain::Null)]);
    let bytes = encode(&name, &cleared).unwrap();
    let Some(v5::session_autonomy_set::Kind::Value1(value)) =
        v5::SessionAutonomySet::decode(bytes.as_slice())
            .unwrap()
            .kind
    else {
        panic!("goal clear must use the goal branch")
    };
    assert_eq!(
        value.goal.kind,
        Some(v5::session_autonomy_set_value1_goal::Kind::Clear(
            v5::Empty {}
        ))
    );
    assert_eq!(domain_json::decode(&name, &bytes).unwrap(), cleared);

    let literal = object(&[("goal", Domain::Bool(true))]);
    let bytes = encode(&name, &literal).unwrap();
    let Some(v5::session_autonomy_set::Kind::Value1(value)) =
        v5::SessionAutonomySet::decode(bytes.as_slice())
            .unwrap()
            .kind
    else {
        panic!("goal literal must use the goal branch")
    };
    assert_eq!(
        value.goal.kind,
        Some(v5::session_autonomy_set_value1_goal::Kind::Value2(true))
    );
    assert!(encode(&name, &object(&[("goal", Domain::Bool(false))])).is_err());

    let defer = object(&[("defer", Domain::Bool(true))]);
    let bytes = encode(&name, &defer).unwrap();
    assert!(matches!(
        v5::SessionAutonomySet::decode(bytes.as_slice())
            .unwrap()
            .kind,
        Some(v5::session_autonomy_set::Kind::Value3(_))
    ));
}

#[test]
fn encoding_applies_descriptor_constraints_before_returning_bytes() {
    let name = v5::SessionAutonomySet::full_name();
    let zero = object(&[("goal", text("x")), ("maxNoProgress", Domain::Number(0.0))]);
    assert!(encode(&name, &zero).is_err());
    let empty = object(&[("goal", text(""))]);
    assert!(encode(&name, &empty).is_err());
}

#[test]
fn records_reject_unknown_missing_and_mistyped_fields() {
    let name = v5::SessionCreateRequest::full_name();
    assert!(encode(&name, &object(&[])).is_err());
    assert!(
        encode(
            &name,
            &object(&[("payload", object(&[("unknown", text("x"))]))])
        )
        .is_err()
    );
    assert!(
        encode(
            &name,
            &object(&[("payload", object(&[("agent", Domain::Null)]))])
        )
        .is_err()
    );
    assert!(
        encode(
            &name,
            &object(&[("payload", object(&[("agent", Domain::Number(1.0))]))])
        )
        .is_err()
    );
    assert!(encode(&name, &text("payload")).is_err());
    assert!(encode("ycoding.v5.Missing", &object(&[])).is_err());
}

#[test]
fn integers_must_be_safe_and_in_range() {
    let name = v5::SessionAutonomySet::full_name();
    let number = |value: f64| {
        object(&[
            ("goal", text("x")),
            ("maxNoProgress", Domain::Number(value)),
        ])
    };
    assert!(encode(&name, &number(9_007_199_254_740_991.0)).is_ok());
    assert!(encode(&name, &number(9_007_199_254_740_992.0)).is_err());
    assert!(encode(&name, &number(1.5)).is_err());
    assert!(encode(&name, &number(-1.0)).is_err());
}

#[test]
fn open_values_round_trip_through_value_messages() {
    let value = object(&[
        ("text", text("x")),
        ("number", Domain::Number(1.25)),
        ("flag", Domain::Bool(false)),
        ("none", Domain::Null),
        ("items", Domain::List(vec![Domain::Number(1.0), text("y")])),
    ]);
    let bytes = encode("ycoding.v5.Value", &value).unwrap();
    assert_eq!(
        domain_json::decode("ycoding.v5.Value", &bytes).unwrap(),
        value
    );
}

#[test]
fn byte_depth_and_field_budgets_fail_closed() {
    let name = v5::SessionCreateRequest::full_name();
    let value = object(&[("payload", object(&[("agent", text(&"a".repeat(64)))]))]);
    assert_eq!(
        domain_json::encode(&name, &value, 16),
        Err(domain_json::Error("domain byte limit"))
    );
    let mut nested = Domain::Null;
    for _ in 0..300 {
        nested = Domain::List(vec![nested]);
    }
    assert_eq!(
        encode("ycoding.v5.Value", &nested),
        Err(domain_json::Error("domain depth limit"))
    );
    let wide = Domain::List(vec![Domain::Null; limits::TOTAL_FIELDS as usize + 1]);
    assert_eq!(
        encode("ycoding.v5.Value", &wide),
        Err(domain_json::Error("domain field limit"))
    );
}

#[test]
fn decoding_validates_the_wire_before_projection() {
    let name = v5::SessionCreateRequest::full_name();
    assert!(domain_json::decode(&name, &[0xff]).is_err());
    let foreign = v5::SessionAutonomySetValue3 { defer: true }.encode_to_vec();
    assert!(domain_json::decode(&name, &foreign).is_err());
}

#[test]
fn provider_auth_profile_fields_are_additive_and_bounded() {
    let profile = domain_json::message("ycoding.v5.Connector_AuthInfo_profilesItem").unwrap();
    let kind = profile
        .fields
        .iter()
        .find(|field| field.name == "kind")
        .expect("Connector_AuthInfo_profilesItem.kind");
    assert_eq!((kind.tag, kind.required, kind.repeated), (3, false, false));
    let status = profile
        .fields
        .iter()
        .find(|field| field.name == "status")
        .expect("Connector_AuthInfo_profilesItem.status");
    assert_eq!(
        (status.tag, status.required, status.repeated),
        (4, false, false)
    );
    let message = profile
        .fields
        .iter()
        .find(|field| field.name == "message")
        .expect("Connector_AuthInfo_profilesItem.message");
    assert_eq!(
        (message.tag, message.required, message.repeated),
        (5, false, false)
    );
    assert_eq!(
        message.constraints,
        Some(ycoding_protocol::Constraints {
            utf16_min: Some(0),
            utf16_max: Some(2048),
            ..Default::default()
        })
    );
    let name = v5::ConnectorAuthInfoProfilesItem::full_name();
    for value in [
        object(&[("name", text("Legacy")), ("active", Domain::Bool(false))]),
        object(&[
            ("name", text("KeyWork")),
            ("active", Domain::Bool(true)),
            ("kind", text("key")),
            ("status", text("connected")),
        ]),
        object(&[
            ("name", text("OAuthLive")),
            ("active", Domain::Bool(false)),
            ("kind", text("oauth")),
            ("status", text("connected")),
        ]),
        object(&[
            ("name", text("OAuthExpired")),
            ("active", Domain::Bool(false)),
            ("kind", text("oauth")),
            ("status", text("expired")),
        ]),
        object(&[
            ("name", text("OAuthFailed")),
            ("active", Domain::Bool(false)),
            ("kind", text("oauth")),
            ("status", text("refresh_failed")),
            ("message", text(&"x".repeat(2048))),
        ]),
    ] {
        let bytes = encode(&name, &value).unwrap();
        assert_eq!(domain_json::decode(&name, &bytes).unwrap(), value);
    }
    let over = object(&[
        ("name", text("OAuthFailed")),
        ("active", Domain::Bool(false)),
        ("kind", text("oauth")),
        ("status", text("refresh_failed")),
        ("message", text(&"x".repeat(2049))),
    ]);
    assert!(encode(&name, &over).is_err());
    let invalid_kind = object(&[
        ("name", text("BadKind")),
        ("active", Domain::Bool(false)),
        ("kind", text("env")),
        ("status", text("connected")),
    ]);
    assert!(encode(&name, &invalid_kind).is_err());
    let invalid_status = object(&[
        ("name", text("BadStatus")),
        ("active", Domain::Bool(false)),
        ("kind", text("oauth")),
        ("status", text("pending")),
    ]);
    assert!(encode(&name, &invalid_status).is_err());
}
