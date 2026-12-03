use ycoding_protocol::{OPERATIONS, domain_json, v5};

#[test]
fn exact_turn_admission_and_interruption_are_local_session_operations() {
    for (name, settlement) in [
        ("session.turn.start", v5::Settlement::DurablyAdmitted),
        ("session.turn.steer", v5::Settlement::DurablyAdmitted),
        ("session.turn.interrupt", v5::Settlement::Completed),
    ] {
        let operation = OPERATIONS
            .iter()
            .find(|operation| operation.diagnostic_name == name);
        assert!(
            operation.is_some(),
            "native runtime has no exact {name} operation"
        );
        let operation = operation.unwrap();
        assert_eq!(operation.roles, vec![v5::PeerRole::LocalClient as i32]);
        assert_eq!(operation.scope, v5::ScopeKind::Session as i32);
        assert_eq!(operation.settlement, settlement as i32);
        assert!(
            operation
                .error_types
                .iter()
                .any(|kind| kind == "ycoding.v5.ConflictError")
        );
    }
}

#[test]
fn execution_events_can_carry_native_turn_identity_without_requiring_it() {
    for (variant, tag) in [(17, 2), (18, 2), (19, 3), (20, 3)] {
        let name = format!("ycoding.v5.SessionLogItemValue{variant}_data");
        let message = domain_json::message(&name).unwrap();
        assert!(
            message
                .fields
                .iter()
                .any(|field| field.name == "appServerTurnID"
                    && field.tag == tag
                    && !field.required
                    && field.target == "ycoding.v5.LosslessString"),
            "{name} has no optional native turn identity"
        );
    }
}
