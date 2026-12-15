use ycoding_core::session::{autonomy, review_fold};
use ycoding_schema::{parse_json, session};
use ycoding_store::Store;

pub async fn open(store: &Store, owner: &session::Id) {
    autonomy::Service::new(store.client())
        .set_defer(owner, true)
        .await
        .unwrap();
    let session = owner.as_lossless().clone();
    store.submit(move |tx| {
        let data = parse_json(&format!(r#"{{"sessionID":"{}","itemID":"rvw_plan","kind":"question","reason":"defer_entry","origin":{{"requestID":"frm_plan"}},"payload":{{"type":"form","title":"Plan","fields":[{{"key":"plan","type":"string","required":true}}]}}}}"#,session.as_str().unwrap())).unwrap();
        ycoding_store::session::append(tx, &ycoding_store::session::NewEvent {
          id:"evt_deferred_plan".into(),aggregate_id:session,created:44,type_:"session.review.deferred.1".into(),data
        },None).map(|_|())
    }).unwrap().await.unwrap();
    assert_pending(store, owner);
}

pub fn assert_pending(store: &Store, owner: &session::Id) {
    let items =
        review_fold::fold(&store.snapshot().unwrap(), &[owner.as_lossless().clone()]).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item_id.as_lossless().as_str(), Some("rvw_plan"));
    assert!(items[0].is_open() && !items[0].consumed);
}
