use ycoding_protocol::{OPERATIONS, domain_json, v5};

#[test]
fn explicit_dots_consent_requires_the_revision_and_profile_and_is_local_only() {
    let operation = OPERATIONS
        .iter()
        .find(|operation| operation.diagnostic_name == "dots.allow")
        .expect("Local Dots consent must be available as a distinct machine operation");
    assert_eq!(operation.roles, [v5::PeerRole::LocalClient as i32]);
    assert_eq!(operation.scope, v5::ScopeKind::Machine as i32);
    assert_eq!(operation.mutation, v5::MutationClass::Mutation as i32);
    assert_eq!(operation.settlement, v5::Settlement::Completed as i32);
    let request = domain_json::message("ycoding.v5.dots_allow_Request").unwrap();
    let payload = request
        .fields
        .iter()
        .find(|field| field.name == "payload")
        .unwrap();
    assert!(payload.required);
    let payload = domain_json::message(payload.target).unwrap();
    assert_eq!(payload.fields.len(), 3);
    assert!(
        payload
            .fields
            .iter()
            .any(|field| field.name == "expectedRevision" && field.required)
    );
    assert!(
        payload
            .fields
            .iter()
            .any(|field| field.name == "expectedProfile" && field.required)
    );
    assert!(
        payload
            .fields
            .iter()
            .any(|field| field.name == "expectedBinding" && field.required)
    );
    let configuration = domain_json::message("ycoding.v5.Dots_NativeStatus_configuration").unwrap();
    assert!(
        configuration
            .fields
            .iter()
            .any(|field| field.name == "consentBinding" && !field.required)
    );
    let response = domain_json::message("ycoding.v5.dots_allow_Result").unwrap();
    assert!(response.fields.iter().any(|field| field.name == "data"
        && field.required
        && field.target == "ycoding.v5.Dots_NativeStatus"));
}
