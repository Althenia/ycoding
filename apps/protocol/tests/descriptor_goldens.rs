use ycoding_protocol::{WireConnection, WireError, v5};

#[test]
fn response_stream_source_ordinal_preserves_existing_wire_numbers() {
    for (name, ordinal) in [
        ("PROVIDERUSAGE_SOURCE_PROVIDER_API", 1),
        ("PROVIDERUSAGE_SOURCE_LOCAL_CLIENT_RPC", 2),
        ("PROVIDERUSAGE_SOURCE_RESPONSE_HEADERS", 3),
        ("PROVIDERUSAGE_SOURCE_PROVIDER_INTERNAL_API", 4),
        ("PROVIDERUSAGE_SOURCE_LOCAL_SESSION", 5),
        ("PROVIDERUSAGE_SOURCE_RESPONSE_STREAM", 6),
    ] {
        let source = v5::ProviderUsageSource::from_str_name(name).unwrap();
        assert_eq!(source as i32, ordinal);
        assert_eq!(
            v5::ProviderUsageSource::try_from(ordinal)
                .unwrap()
                .as_str_name(),
            name
        );
    }
    assert!(v5::ProviderUsageSource::try_from(7).is_err());
}

#[test]
fn digest_bearing_negatives_keep_specific_rejection_reasons() {
    let manifest = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/ycoding/v5/testdata/manifest.tsv"),
    )
    .unwrap();
    for (name, reason) in [
        ("both-frame-bodies", "duplicate oneof"),
        ("concatenated-frame", "duplicate singular"),
        ("duplicate-command", "duplicate singular"),
        ("hello-epoch", "Hello epoch"),
        ("hello-ledger", "handshake ledger"),
        ("unknown-command", "unknown field"),
    ] {
        let hex = manifest
            .lines()
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .find(|row| row[0] == name)
            .unwrap()[4];
        assert_eq!(hex.len() % 2, 0);
        let bytes: Vec<_> = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
            .collect();
        let result = WireConnection::new(v5::PeerRole::LocalClient, v5::PeerRole::Server)
            .unwrap()
            .observe(&bytes, v5::PeerRole::LocalClient, 0);
        assert_eq!(result.unwrap_err(), WireError(reason), "{name}");
    }
}

#[test]
fn prepared_features_and_partial_charges_extend_the_current_usage_contract() {
    use ycoding_protocol::domain_json::message;
    for (name, field, tag, required) in [
        ("UsageDashboard_Ready", "features", 11, false),
        ("UsageAccounting_Cost", "partialRequests", 6, false),
        ("FeatureValue_Report", "rows", 8, true),
        ("FeatureValue_Row", "receipt", 7, true),
        ("FeatureValue_Row", "cacheReadTokens", 46, false),
        ("FeatureValue_Row", "cacheWriteTokens", 47, false),
        ("FeatureValue_Arm", "observations", 2, true),
        ("FeatureValue_Point", "from", 1, true),
    ] {
        let subject = message(&format!("ycoding.v5.{name}")).expect("published message");
        let found = subject
            .fields
            .iter()
            .find(|v| v.name == field)
            .unwrap_or_else(|| panic!("missing {name}.{field}"));
        assert_eq!(
            (found.tag, found.required),
            (tag, required),
            "{name}.{field}"
        );
    }
}

#[test]
fn step_settlements_preserve_cost_coverage_on_the_wire() {
    use ycoding_protocol::domain_json::message;
    let mut missing = Vec::new();
    for name in ["SessionLogItemValue31_data", "SessionLogItemValue32_data"] {
        let settlement = message(&format!("ycoding.v5.{name}")).expect("Step settlement");
        let price = settlement.fields.iter().find(|v| v.name == "cost").unwrap();
        assert_eq!(price.tag, 4);
        if !settlement
            .fields
            .iter()
            .any(|v| v.name == "costReported" && v.tag == 12 && !v.required)
        {
            missing.push(name);
        }
    }
    assert!(
        missing.is_empty(),
        "wire loses Step price coverage: {missing:?}"
    );
}
