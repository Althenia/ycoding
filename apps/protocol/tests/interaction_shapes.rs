use ycoding_protocol::{domain_json::message, validate_compatible};

const RELEASED_0_4_6: &[(&str, &[u32])] = &[
    ("Interaction_Capabilities", &[1, 2, 3, 4, 5]),
    ("Interaction_CapabilityReport", &[1, 2, 3, 4]),
    ("Interaction_ControlRequest", &[1, 2, 3, 4, 5]),
    ("Interaction_Destination", &[1, 2]),
    ("Interaction_Destinations", &[1, 2]),
    ("Interaction_Fence", &[1]),
    ("Interaction_Frame", &[1, 2, 3, 4]),
    ("Interaction_PillAudio", &[1, 2, 3, 4]),
    ("Interaction_Preview", &[1, 2]),
    ("Interaction_PreviewValue1", &[1, 2]),
    ("Interaction_PreviewValue2", &[1, 2, 3]),
    ("Interaction_Request", &[1, 2, 3]),
    ("Interaction_RequestValue1", &[1, 2]),
    ("Interaction_RequestValue2", &[1, 2, 3]),
    ("Interaction_RequestValue3", &[1, 2, 3]),
    ("Interaction_Speech", &[1, 2, 3, 4, 5, 6]),
    ("Interaction_Status", &[1, 2, 3, 4, 5]),
    ("Interaction_StatusValue1", &[1, 2]),
    ("Interaction_StatusValue2", &[1, 2, 3, 4]),
    ("Interaction_StatusValue3", &[1, 2, 3, 4, 5, 6, 7]),
    ("Interaction_StatusValue4", &[1, 2, 3, 4, 5, 6, 7, 8]),
    ("Interaction_StatusValue5", &[1, 2, 3, 4, 5, 6, 7]),
    ("Interaction_Task", &[1, 2, 3, 4, 5, 6, 7]),
    ("Interaction_Task_Anchor", &[1, 2]),
    ("session_interaction_capabilities_Request", &[1]),
    ("session_interaction_capabilities_Request_params", &[1]),
    ("session_interaction_capabilities_Result", &[1]),
    ("session_interaction_control_Request", &[1, 2]),
    ("session_interaction_control_Request_params", &[1]),
    ("session_interaction_control_Result", &[1]),
    ("session_interaction_preview_Request", &[1, 2]),
    ("session_interaction_preview_Request_params", &[1]),
    ("session_interaction_preview_Result", &[1]),
    ("session_interaction_request_Request", &[1, 2, 3, 4, 5]),
    ("session_interaction_request_Request_params", &[1]),
    ("session_interaction_request_Result", &[1]),
    ("session_interaction_resume_Request", &[1, 2]),
    ("session_interaction_resume_Request_params", &[1]),
    ("session_interaction_resume_Result", &[1]),
    ("session_interaction_status_Request", &[1]),
    ("session_interaction_status_Request_params", &[1]),
    ("session_interaction_status_Result", &[1]),
    ("session_interaction_stop_Request", &[1, 2]),
    ("session_interaction_stop_Request_params", &[1]),
    ("session_interaction_stop_Result", &[1]),
];

#[test]
fn interaction_messages_keep_the_field_numbers_a_0_4_6_client_accepts() {
    for (name, released) in RELEASED_0_4_6 {
        let name = format!("ycoding.v5.{name}");
        let current = message(&name).unwrap_or_else(|| panic!("{name} is missing"));
        let mut tags = current
            .fields
            .iter()
            .map(|field| field.tag)
            .collect::<Vec<_>>();
        tags.sort_unstable();
        assert_eq!(&tags, released, "{name}");
    }
}

const ADDITION_REQUESTS: &[(&str, &[u32], u32)] = &[
    ("model_list_Request", &[1], 2),
    ("session_team_shell_list_Request", &[], 1),
    ("incident_recent_Request", &[1], 2),
    ("usage_report_Request", &[1], 2),
    ("session_usageReport_Request", &[1, 2], 3),
];

#[test]
fn the_additions_field_is_new_to_0_4_6_and_the_current_message_carries_it() {
    for (name, released, added) in ADDITION_REQUESTS {
        let current = message(&format!("ycoding.v5.{name}")).unwrap();
        assert!(!released.contains(added), "{name}");
        assert!(
            current
                .fields
                .iter()
                .any(|field| field.tag == *added && field.name == "additions"),
            "{name}"
        );
    }
}

#[test]
fn a_compatible_reader_ignores_a_request_field_it_does_not_know() {
    validate_compatible(
        "ycoding.v5.session_team_shell_list_Request",
        &[0x98, 0x06, 0x01],
    )
    .unwrap();
}
