use super::{key, prompt_cache::sha256, store::Service};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, ObjectEncoder, session};
use ycoding_store::{
    Error,
    resources::{KvTable, claude_binding_key, get_kv, set_kv},
    session::{Document, SessionTable},
};

fn identity(
    provider: &LosslessString,
    model: &LosslessString,
    account: &LosslessString,
) -> LosslessString {
    sha256(&ycoding_schema::stringify_json(
        &ObjectEncoder::new()
            .field("provider", provider)
            .field("model", model)
            .field("account", account)
            .finish(),
    ))
    .into()
}

impl Service {
    pub(crate) fn claude_binding(
        &self,
        session: &session::Id,
        provider: &LosslessString,
        model: &LosslessString,
        account: &LosslessString,
    ) -> Result<bool, Error> {
        let snapshot = self.client.snapshot()?;
        let row = get_kv(&snapshot, &claude_binding_key(session.as_lossless()))?;
        Ok(row.is_some_and(|row| {
            matches!(
                row.value(),
                JsonValue::Object(entries)
                    if entries.get(&identity(provider, model, account)).is_some()
            )
        }))
    }

    pub(crate) async fn remember_claude_binding(
        &self,
        session: &session::Id,
        provider: &LosslessString,
        model: &LosslessString,
        account: &LosslessString,
    ) -> Result<(), Error> {
        let id = session.as_lossless().clone();
        let identity = identity(provider, model, account);
        let now = chrono::Utc::now().timestamp_millis();
        self.client
            .submit(move |tx| {
                if tx.get::<SessionTable>(&key(&id))?.is_none() {
                    return Err(tx.reject(Error::Rejected("Session does not exist")));
                }
                let row = claude_binding_key(&id);
                let mut entries = match tx.get::<KvTable>(&key(&row))? {
                    Some(existing) => match existing.value.value() {
                        JsonValue::Object(entries) => entries.clone(),
                        _ => JsonObject::new(),
                    },
                    None => JsonObject::new(),
                };
                entries.insert(identity.clone(), JsonValue::Bool(true));
                set_kv(tx, &row, &Document::new(JsonValue::Object(entries))?, now)
            })?
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_store::session::SessionTable as Sessions;

    async fn insert(store: &ycoding_store::Store, id: &session::Id) {
        let mut row = crate::test_support::record("ses_fixture");
        row.id = id.as_lossless().clone();
        store
            .submit(move |tx| Sessions::insert(tx, &row))
            .unwrap()
            .await
            .unwrap();
    }

    async fn delete(store: &ycoding_store::Store, id: &session::Id) {
        let id = id.as_lossless().clone();
        store
            .submit(move |tx| ycoding_store::session::delete(tx, &id))
            .unwrap()
            .await
            .unwrap();
    }

    #[test]
    fn identities_are_scoped_to_provider_model_and_account() {
        let provider = "anthropic".into();
        let model = "claude-opus-5-5".into();
        let account = "account-one".into();
        let first = identity(&provider, &model, &account);
        assert_ne!(first, identity(&"other-provider".into(), &model, &account));
        assert_ne!(first, identity(&provider, &"other-model".into(), &account));
        assert_ne!(first, identity(&provider, &model, &"account-two".into()));
    }

    #[compio::test]
    async fn identities_of_one_session_coexist_and_never_cross_sessions() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let one = session::Id::new("ses_one").unwrap();
        let two = session::Id::new("ses_one:more").unwrap();
        insert(&store, &two).await;
        let provider = "anthropic".into();
        let model = "claude-opus-5-5".into();
        let first = "account-one".into();
        let second = "account-two".into();
        service
            .remember_claude_binding(&one, &provider, &model, &first)
            .await
            .unwrap();
        service
            .remember_claude_binding(&one, &provider, &model, &second)
            .await
            .unwrap();
        assert!(
            service
                .claude_binding(&one, &provider, &model, &first)
                .unwrap()
        );
        assert!(
            service
                .claude_binding(&one, &provider, &model, &second)
                .unwrap()
        );
        assert!(
            !service
                .claude_binding(&one, &provider, &"other-model".into(), &first)
                .unwrap()
        );
        assert!(
            !service
                .claude_binding(&two, &provider, &model, &first)
                .unwrap()
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn remembering_requires_an_existing_session() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let missing = session::Id::new("ses_missing").unwrap();
        let provider = "anthropic".into();
        let model = "claude-opus-5-5".into();
        let account = "account-one".into();
        assert!(
            service
                .remember_claude_binding(&missing, &provider, &model, &account)
                .await
                .is_err()
        );
        assert!(
            !service
                .claude_binding(&missing, &provider, &model, &account)
                .unwrap()
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn deleting_a_session_removes_only_its_binding() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let one = session::Id::new("ses_one").unwrap();
        let two = session::Id::new("ses_one:more").unwrap();
        insert(&store, &two).await;
        let provider = "anthropic".into();
        let model = "claude-opus-5-5".into();
        let account = "account-one".into();
        for id in [&one, &two] {
            service
                .remember_claude_binding(id, &provider, &model, &account)
                .await
                .unwrap();
        }
        delete(&store, &one).await;
        assert!(
            !service
                .claude_binding(&one, &provider, &model, &account)
                .unwrap()
        );
        assert!(
            service
                .claude_binding(&two, &provider, &model, &account)
                .unwrap()
        );
        insert(&store, &one).await;
        assert!(
            !service
                .claude_binding(&one, &provider, &model, &account)
                .unwrap()
        );
        store.shutdown().unwrap();
    }

    #[test]
    fn session_ids_with_unpaired_surrogates_have_distinct_keys() {
        let id = |unit| {
            session::Id::new(LosslessString::from_utf16(vec![
                0x73, 0x65, 0x73, 0x5f, unit,
            ]))
            .unwrap()
        };
        let first = claude_binding_key(id(0xd800).as_lossless());
        let second = claude_binding_key(id(0xd801).as_lossless());
        assert_ne!(first, second);
        assert_ne!(
            first,
            claude_binding_key(session::Id::new("ses_").unwrap().as_lossless())
        );
    }
}
