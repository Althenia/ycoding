use crate::{
    resources::{auth, credential},
    tools::registry::Failure,
};
use ycoding_ai::auth::Credential;
use ycoding_schema::{JsonValue, model, session};

fn chatgpt(info: &credential::Info) -> Option<(ycoding_schema::credential::OAuth, String)> {
    if info.integration_id().as_str() != Some("openai") {
        return None;
    }
    let ycoding_schema::credential::Value::OAuth(value) = info.secret().domain().ok()? else {
        return None;
    };
    if !matches!(
        value.method_id.as_lossless().as_str(),
        Some("chatgpt-browser" | "chatgpt-headless")
    ) {
        return None;
    }
    let JsonValue::String(account) = value.metadata.as_ref()?.get(&"accountID".into())? else {
        return None;
    };
    let account = account.as_str()?;
    if account.len() > 256
        || [account, value.access.as_str()?, value.refresh.as_str()?]
            .iter()
            .any(|field| field.is_empty() || !field.bytes().all(|b| b.is_ascii_graphic()))
    {
        return None;
    }
    let account = account.to_owned();
    Some((value, account))
}

pub(super) fn selected(
    credentials: &credential::Service,
    session_id: &session::Id,
    model: Option<&model::Ref>,
) -> Option<credential::Info> {
    let integration = "openai".into();
    let info = match model
        .filter(|model| model.provider_id.0 == integration)
        .and_then(|model| model.profile.as_ref())
    {
        Some(profile) => {
            let (info, binding) = credentials
                .resolve_session(session_id.as_lossless(), &integration, false)
                .ok()??;
            let bound = binding.domain().ok()?;
            if bound.provider_id.0 != integration || bound.profile != *profile {
                return None;
            }
            info
        }
        None => credentials.active(&integration).ok()??,
    };
    if credentials.refresh_failure(info.id()).is_some() {
        return None;
    }
    chatgpt(&info)?;
    Some(info)
}

pub(super) fn same_account(expected: &credential::Info, current: &credential::Info) -> bool {
    expected.id() == current.id()
        && expected.account_generation() == current.account_generation()
        && expected.label() == current.label()
        && chatgpt(expected).zip(chatgpt(current)).is_some_and(
            |((before, account), (after, current))| {
                before.method_id == after.method_id && account == current
            },
        )
}

fn unavailable() -> Failure {
    Failure::message(
        "ChatGPT authentication failed. Reconnect the selected profile before generating images.",
    )
}

async fn current_account(
    credentials: &credential::Service,
    expected: &credential::Info,
) -> Result<credential::Info, Failure> {
    let service = credentials.clone();
    let pin = expected.clone();
    let current = crate::exec::spawn_read_blocking(move || service.current_account(&pin))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if credentials.refresh_failure(current.id()).is_some() || !same_account(expected, &current) {
        return Err(unavailable());
    }
    Ok(current)
}

pub(super) async fn prepare(
    credentials: &credential::Service,
    auth: &auth::Preparation,
    stored: &credential::Info,
) -> Result<(Credential, String), Failure> {
    let mut current = current_account(credentials, stored).await?;
    let now = chrono::Utc::now().timestamp_millis();
    if current.needs_refresh(now).map_err(|_| unavailable())? {
        auth.prepare_value(credentials, current, now, None)
            .await
            .map_err(|_| unavailable())?;
        current = current_account(credentials, stored).await?;
    }
    let (value, account) = chatgpt(&current).ok_or_else(unavailable)?;
    if value.expires.get() <= chrono::Utc::now().timestamp_millis() {
        return Err(unavailable());
    }
    let credential = Credential::value(value.access.as_str().ok_or_else(unavailable)?);
    Ok((credential, account))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use serde_json::{Value, json};
    use ycoding_schema::{parse_json, provider};
    use ycoding_store::{
        resources::Secret,
        session::{Document, SessionTable},
    };

    fn oauth(method: &str, account: &str, access: &str) -> Value {
        json!({
            "type": "oauth", "methodID": method, "access": access, "refresh": "private-refresh",
            "expires": 9_000_000_000_000_i64, "metadata": {"accountID": account}
        })
    }

    fn browser() -> Value {
        oauth("chatgpt-browser", "private-account", "private-access")
    }

    fn secret(value: Value) -> Secret {
        Secret::new(parse_json(&value.to_string()).unwrap()).unwrap()
    }

    fn model(provider: &str, profile: Option<&str>) -> model::Ref {
        model::Ref {
            id: "coding".into(),
            provider_id: provider::Id(provider.into()),
            variant: None,
            profile: profile.map(|name| model::ProfileName(name.into())),
        }
    }

    async fn profile(
        credentials: &credential::Service,
        label: &str,
        value: Value,
        time: i64,
    ) -> credential::Info {
        credentials
            .create(
                format!("private-id-{time}").into(),
                "openai".into(),
                Some(label.into()),
                secret(value),
                time,
            )
            .await
            .unwrap()
    }

    async fn rejected(credentials: &credential::Service, info: &credential::Info) {
        let Err(Failure::Tool {
            message,
            error: None,
        }) = prepare(credentials, &auth::Preparation::default(), info).await
        else {
            panic!("expected a local ChatGPT credential rejection");
        };
        assert!(message.contains("ChatGPT") && !message.contains("private-"));
    }

    async fn prepared(
        credentials: &credential::Service,
        info: &credential::Info,
        account: &str,
        token: &str,
    ) {
        let (credential, account_id) = prepare(credentials, &auth::Preparation::default(), info)
            .await
            .unwrap();
        let request = ycoding_ai::codex_images::Request {
            credential,
            account_id,
            turn_id: "test-turn".into(),
            prompt: "test".into(),
            transparent: false,
            images: vec![],
        }
        .prepare()
        .unwrap();
        assert!(request.headers["chatgpt-account-id"] == account);
        assert!(
            request.headers["authorization"].as_bytes() == format!("Bearer {token}").as_bytes()
        );
        assert!(request.headers["chatgpt-account-id"].is_sensitive());
        assert!(request.headers["authorization"].is_sensitive());
    }

    #[compio::test]
    async fn named_session_pins_its_account_without_activating_or_rebinding_it() {
        let store = test_support::store();
        let credentials = credential::Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let work = profile(&credentials, "Work", browser(), 1).await;
        let personal = profile(
            &credentials,
            "Personal",
            oauth("chatgpt-headless", "private-other", "private-other-access"),
            2,
        )
        .await;
        let coding = model("openai", Some("Work"));
        let binding = credentials
            .bind("openai".into(), "openai".into(), "Work".into())
            .unwrap();
        let mut row = test_support::record("ses_one");
        row.model = Some(Document::from_domain(&coding).unwrap());
        row.profile_binding = Some(Document::from_domain(&binding.domain().unwrap()).unwrap());
        store
            .submit(move |tx| SessionTable::put(tx, &row))
            .unwrap()
            .await
            .unwrap();
        let pinned = selected(&credentials, &id, Some(&coding)).unwrap();
        assert_eq!(pinned.id(), work.id());
        assert!(!pinned.active());
        assert!(same_account(&work, &pinned));
        prepared(&credentials, &pinned, "private-account", "private-access").await;
        assert_eq!(
            credentials.active(&"openai".into()).unwrap(),
            Some(personal)
        );
        assert!(selected(&credentials, &id, Some(&model("openai", Some("Personal")))).is_none());
        assert!(
            selected(
                &credentials,
                &session::Id::new("ses_missing").unwrap(),
                Some(&coding)
            )
            .is_none()
        );
        let replacement = profile(&credentials, "Work", browser(), 3).await;
        assert_eq!(replacement.id(), pinned.id());
        assert_ne!(
            replacement.account_generation(),
            pinned.account_generation()
        );
        assert!(!same_account(&pinned, &replacement));
        assert!(selected(&credentials, &id, Some(&coding)).is_none());
        rejected(&credentials, &pinned).await;
        credentials
            .remove(replacement.id().clone(), 4)
            .await
            .unwrap();
        assert!(selected(&credentials, &id, Some(&coding)).is_none());
        rejected(&credentials, &replacement).await;
        let recreated = profile(&credentials, "Work", browser(), 5).await;
        assert!(!same_account(&pinned, &recreated));
        assert!(selected(&credentials, &id, Some(&coding)).is_none());
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn unrelated_coding_profile_uses_only_the_active_openai_default() {
        let store = test_support::store();
        let credentials = credential::Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        assert!(selected(&credentials, &id, None).is_none());
        let unrelated = credentials
            .create(
                "private-other".into(),
                "antigravity".into(),
                Some("Work".into()),
                secret(browser()),
                1,
            )
            .await
            .unwrap();
        assert!(selected(&credentials, &id, None).is_none());
        rejected(&credentials, &unrelated).await;
        profile(&credentials, "Work", browser(), 2).await;
        let effective = profile(
            &credentials,
            "Personal",
            oauth("chatgpt-headless", "private-default", "private-token"),
            3,
        )
        .await;
        let before = credentials.all().unwrap();
        for coding in [
            None,
            Some(model("openai", None)),
            Some(model("antigravity", Some("Work"))),
        ] {
            let chosen = selected(&credentials, &id, coding.as_ref()).unwrap();
            assert_eq!(chosen, effective);
            prepared(&credentials, &chosen, "private-default", "private-token").await;
        }
        assert_eq!(credentials.all().unwrap(), before);
        let key = profile(&credentials, "API", json!({"type":"key", "key":"private-platform", "metadata":{"accountID":"private-default"}}), 4).await;
        assert!(selected(&credentials, &id, None).is_none());
        rejected(&credentials, &key).await;
        assert_eq!(credentials.active(&"openai".into()).unwrap(), Some(key));
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn malformed_or_unrelated_credentials_are_ineligible_before_preparation() {
        let store = test_support::store();
        let credentials = credential::Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let mut missing_metadata = browser();
        missing_metadata.as_object_mut().unwrap().remove("metadata");
        let mut invalid = vec![missing_metadata];
        for (field, value) in [
            ("methodID", json!("other")),
            ("metadata", json!({"accountId":"private-misspelled"})),
            ("metadata", json!({"accountID":false})),
            ("metadata", json!({"accountID":""})),
            ("metadata", json!({"accountID":"private-account\r\n"})),
            ("metadata", json!({"accountID":"x".repeat(257)})),
            ("access", json!("")),
            ("access", json!("private-invalid token")),
            ("refresh", json!("")),
            ("refresh", json!("private-invalid\r\n")),
        ] {
            let mut input = browser();
            input[field] = value;
            invalid.push(input);
        }
        for (index, input) in invalid.into_iter().enumerate() {
            let stored = profile(&credentials, "private-label", input, index as i64 + 1).await;
            assert!(selected(&credentials, &id, None).is_none(), "case {index}");
            assert!(!same_account(&stored, &stored), "case {index}");
            rejected(&credentials, &stored).await;
            assert_eq!(credentials.get(stored.id()).unwrap(), Some(stored));
        }
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn failed_refresh_blocks_all_use_until_a_same_account_refresh_succeeds() {
        let store = test_support::store();
        let credentials = credential::Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let original = profile(&credentials, "Work", browser(), 1).await;
        assert_eq!(
            credentials
                .refresh(original.clone(), 2, async {
                    Err(credential::Error::Rejected)
                })
                .await,
            Err(credential::Error::Rejected)
        );
        assert!(selected(&credentials, &id, None).is_none());
        rejected(&credentials, &original).await;
        assert_eq!(
            credentials.get(original.id()).unwrap(),
            Some(original.clone())
        );
        let rotated = credentials
            .refresh(original.clone(), 3, async {
                Ok(secret(oauth(
                    "chatgpt-browser",
                    "private-account",
                    "private-new-access",
                )))
            })
            .await
            .unwrap()
            .unwrap();
        assert!(same_account(&original, &rotated));
        assert_ne!(original.generation(), rotated.generation());
        assert_eq!(selected(&credentials, &id, None), Some(rotated));
        prepared(
            &credentials,
            &original,
            "private-account",
            "private-new-access",
        )
        .await;
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn label_account_or_method_drift_invalidates_the_original_even_without_generation_change()
    {
        let store = test_support::store();
        let credentials = credential::Service::new(store.client());
        let original = profile(&credentials, "Work", browser(), 1).await;
        credentials
            .update(original.id().clone(), Some("Renamed".into()), None, 2)
            .await
            .unwrap();
        let renamed = credentials.get(original.id()).unwrap().unwrap();
        assert_eq!(original.account_generation(), renamed.account_generation());
        assert!(!same_account(&original, &renamed));
        rejected(&credentials, &original).await;
        let mut current = renamed.clone();
        for (method, account) in [
            ("chatgpt-browser", "private-changed"),
            ("chatgpt-headless", "private-account"),
        ] {
            current = credentials
                .refresh(current, 3, async move {
                    Ok(secret(oauth(method, account, "private-new-access")))
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(renamed.account_generation(), current.account_generation());
            assert!(!same_account(&renamed, &current));
            rejected(&credentials, &renamed).await;
        }
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}
