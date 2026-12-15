use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue,
    meeting::{Mode, Phase},
};

#[test]
fn direct_join_defaults_to_when_addressed_not_active() {
    let mode = Mode::DEFAULT;
    assert_eq!(mode.encode(), JsonValue::String("when-addressed".into()));
    assert_eq!(Mode::decode(&mode.encode()).unwrap(), Mode::WhenAddressed);
}

#[test]
fn speaking_is_not_implied_by_a_valid_mode() {
    for mode in [
        Mode::Listen,
        Mode::Private,
        Mode::WhenAddressed,
        Mode::Active,
    ] {
        assert_eq!(Mode::decode(&mode.encode()).unwrap(), mode);
    }
    assert!(Mode::decode(&JsonValue::String("always".into())).is_err());
    assert_eq!(Mode::WhenAddressed.as_str(), "when-addressed");
    assert_eq!(Phase::Denied.as_str(), "denied");
}
