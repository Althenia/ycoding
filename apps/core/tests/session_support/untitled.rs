use ycoding_store::{KeyPart, Store, session::SessionTable, tuple_key};

pub const TITLE: &str = "New session - 2026-01-01T00:00:00.000Z";

pub fn apply(store: &Store, id: &str) {
    let id = id.to_owned();
    store
        .submit(move |tx| {
            let key = tuple_key(&[KeyPart::String(&id.as_str().into())]);
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            row.title = TITLE.into();
            tx.put::<SessionTable>(&row)?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}
