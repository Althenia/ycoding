use serde_json::Value;
use std::sync::{Arc, Mutex};
use ycoding_desktop::client::{Cancellation, Client, ClientError, ClientEvent, ClientFuture};
use ycoding_protocol::{
    OPERATIONS,
    domain_json::{self, Domain},
    v5,
};

type Reply = ClientFuture<'static, Result<v5::Result, ClientError>>;

pub struct Script {
    calls: Mutex<Vec<v5::Request>>,
    handle: Box<dyn Fn(v5::Request) -> Reply + Send + Sync>,
    pub snapshot_source: Option<(url::Url, String)>,
    pub conditional: bool,
    pub matching_contract: bool,
}

impl Script {
    pub fn new(handle: impl Fn(v5::Request) -> Reply + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(vec![]),
            handle: Box::new(handle),
            snapshot_source: None,
            conditional: true,
            matching_contract: false,
        })
    }

    pub fn calls(&self) -> Vec<v5::Request> {
        self.calls.lock().unwrap().clone()
    }
}

impl Client for Script {
    fn has_matching_contract(&self) -> bool {
        self.matching_contract
    }

    fn snapshot_head_source(&self) -> Option<(&url::Url, &str)> {
        self.snapshot_source().filter(|_| self.conditional)
    }

    fn snapshot_source(&self) -> Option<(&url::Url, &str)> {
        self.snapshot_source
            .as_ref()
            .map(|(url, epoch)| (url, epoch.as_str()))
    }

    fn read_attachment<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Cancellation,
    ) -> ClientFuture<'a, Result<ycoding_desktop::client::AttachmentAsset, ClientError>> {
        panic!("unexpected attachment read")
    }
    fn request(
        &self,
        request: v5::Request,
        _: Cancellation,
    ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
        self.calls.lock().unwrap().push(request.clone());
        (self.handle)(request)
    }
    fn next_event(
        &self,
        _: Cancellation,
    ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
        Box::pin(async { Ok(None) })
    }
    fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
        Box::pin(async { Ok(()) })
    }
}

pub fn operation(request: &v5::Request) -> &'static v5::OperationDescriptor {
    OPERATIONS
        .iter()
        .find(|op| op.operation_id == request.operation_id)
        .unwrap()
}

pub fn request_data(request: &v5::Request) -> Domain {
    domain_json::decode(&operation(request).request_type, &request.payload).unwrap()
}

#[allow(dead_code)]
pub fn assert_request_data(request: &v5::Request, expected: Value) {
    let ty = &operation(request).request_type;
    let bytes = domain_json::encode(ty, &json_domain(expected), 1024 * 1024).unwrap();
    assert_eq!(
        request_data(request),
        domain_json::decode(ty, &bytes).unwrap()
    );
}

pub fn get<'a>(domain: &'a Domain, key: &str) -> &'a Domain {
    let Domain::Object(fields) = domain else {
        panic!("expected object")
    };
    let key: Vec<_> = key.encode_utf16().collect();
    &fields.iter().find(|(name, _)| name == &key).unwrap().1
}

pub fn success(request: v5::Request, data: Value) -> v5::Result {
    let op = operation(&request);
    let payload = domain_json::encode(&op.result_type, &json_domain(data), 1024 * 1024)
        .unwrap_or_else(|e| panic!("{} fixture: {e:?}", op.diagnostic_name));
    v5::Result {
        request_id: request.request_id,
        operation_id: op.operation_id,
        settlement: op.settlement,
        outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: op.result_type.clone(),
            payload,
        })),
    }
}

pub fn json_domain(value: Value) -> Domain {
    match value {
        Value::Null => Domain::Null,
        Value::Bool(value) => Domain::Bool(value),
        Value::Number(number) => Domain::Number(number.as_f64().unwrap()),
        Value::String(value) => Domain::Text(value.encode_utf16().collect()),
        Value::Array(items) => Domain::List(items.into_iter().map(json_domain).collect()),
        Value::Object(entries) => Domain::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.encode_utf16().collect(), json_domain(value)))
                .collect(),
        ),
    }
}
