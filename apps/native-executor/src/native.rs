use crate::{Fault, Runtime};
use async_lock::OnceCell;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use ycoding_client::{Client, Domain, Endpoint, Scope, Subscription};

pub struct Native {
    registration: PathBuf,
    workspace: PathBuf,
    client: OnceCell<Client>,
    snapshot_cache: ycoding_client::transcript::Cache,
}

impl Native {
    pub fn new(registration: PathBuf, workspace: PathBuf) -> Self {
        Self {
            registration,
            workspace,
            client: OnceCell::new(),
            snapshot_cache: Default::default(),
        }
    }
    pub async fn client(&self) -> Result<&Client, Fault> {
        self.client
            .get_or_try_init(|| async {
                let client =
                    Client::connect(Endpoint::registered(&self.registration).map_err(fault)?)
                        .await
                        .map_err(fault)?;
                if !client.has_matching_contract() {
                    client.shutdown().await.map_err(fault)?;
                    return Err(Fault::internal(
                        "Runtime protocol differs; use the matching YCoding build",
                    ));
                }
                Ok(client)
            })
            .await
    }
    pub async fn authorize(&self, id: &str) -> Result<Value, Fault> {
        self.workspace_session(id)
            .await?
            .ok_or_else(|| Fault::invalid("Thread is not in this server's workspace"))
    }
    pub async fn workspace_session(&self, id: &str) -> Result<Option<Value>, Fault> {
        let info = self
            .raw(
                "session.get",
                Scope::Session(id.into()),
                json!({"params":{"sessionID":id}}),
            )
            .await?;
        if info["id"] != id
            || info["location"]["directory"].as_str() != self.workspace.to_str()
            || !info["location"]["workspaceID"].is_null()
        {
            return Ok(None);
        }
        Ok(Some(info))
    }
    async fn raw(&self, op: &'static str, scope: Scope, body: Value) -> Result<Value, Fault> {
        let client = self.client().await?;
        let snapshot = match (&scope, op) {
            (Scope::Session(id), "session.snapshot") => Some(self.snapshot_cache.read(
                client.origin().as_str(),
                id,
                client.source_epoch(),
                body["query"]["before"].as_str(),
            )),
            _ => None,
        };
        let input = domain(&body)?;
        let input = match &snapshot {
            Some(snapshot) => snapshot.request(input).map_err(fault)?,
            None => input,
        };
        let request = client.call(op, scope, input);
        let response = if op == "native.mcp.call" {
            request.await
        } else {
            compio::time::timeout(Duration::from_secs(30), request)
                .await
                .map_err(|_| {
                    Fault::internal(
                        "Runtime deadline elapsed; outcome unknown. Reconcile before retrying.",
                    )
                })?
        }
        .map_err(|error| {
            if op.starts_with("native.mcp.")
                && let ycoding_client::Error::Server { type_name, payload } = &error
                && type_name == "ycoding.v5.InvalidRequestError"
                && let Ok(payload) = value(payload.clone())
                && let Some(message) = payload["message"].as_str()
            {
                return Fault::invalid(message);
            }
            fault(error)
        })?;
        if op == "session.attachment.read" {
            return attachment(response);
        }
        let response = match snapshot {
            Some(snapshot) => snapshot.resolve(response).map_err(fault)?,
            None => response,
        };
        let mut value = value(response)?;
        Ok(value
            .as_object_mut()
            .and_then(|v| v.remove("data"))
            .unwrap_or(value))
    }
    pub async fn stream(&self, id: &str, history: bool) -> Result<Subscription, Fault> {
        let client = self.client().await?;
        compio::time::timeout(Duration::from_secs(30), async {
            if history {
                return client.subscribe_session_log(id).await;
            }
            client.subscribe_session(id).await
        })
        .await
        .map_err(|_| Fault::internal("Runtime event subscription timed out"))?
        .map_err(fault)
    }
}

impl Runtime for Native {
    async fn call(&self, op: &'static str, scope: Scope, body: Value) -> Result<Value, Fault> {
        match &scope {
            Scope::Session(id) | Scope::Form(id) => {
                let info = self.authorize(id).await?;
                if op == "session.get" {
                    return Ok(info);
                }
            }
            Scope::Location(location)
                if Some(location.directory.as_str()) == self.workspace.to_str()
                    && location.workspace_id.is_none() => {}
            Scope::Machine if op == "session.active" => {}
            Scope::Machine
                if op == "session.list"
                    && body["query"]["directory"].as_str() == self.workspace.to_str() => {}
            _ => {
                return Err(Fault::invalid(
                    "Operation is outside the configured workspace",
                ));
            }
        }
        self.raw(op, scope, body).await
    }
}

fn domain(body: &Value) -> Result<Domain, Fault> {
    ycoding_schema::parse_json(&body.to_string())
        .map(ycoding_client::from_json)
        .map_err(|_| Fault::invalid("Invalid native JSON value"))
}
pub fn value(raw: Domain) -> Result<Value, Fault> {
    serde_json::from_str(&ycoding_schema::stringify_json(
        &ycoding_client::to_json(raw).map_err(fault)?,
    ))
    .map_err(|_| Fault::internal("Native value cannot be represented on the app-server wire"))
}
fn attachment(raw: Domain) -> Result<Value, Fault> {
    let Domain::Object(fields) = raw else {
        return Err(Fault::internal("Invalid native asset response"));
    };
    let mut metadata = None;
    let mut bytes = None;
    for (name, item) in fields {
        if name.iter().copied().eq("metadata".encode_utf16()) {
            let mut v = value(item)?;
            metadata = Some(
                v.as_object_mut()
                    .and_then(|o| o.remove("data"))
                    .unwrap_or(v),
            );
        } else if name.iter().copied().eq("bytes".encode_utf16())
            && let Domain::Bytes(data) = item
        {
            bytes = Some(data);
        }
    }
    let (Some(metadata), Some(bytes)) = (metadata, bytes) else {
        return Err(Fault::internal("Native asset is missing metadata or bytes"));
    };
    Ok(json!({"metadata":metadata,"bytes":bytes}))
}
pub fn fault(e: ycoding_client::Error) -> Fault {
    if let ycoding_client::Error::Server { type_name, .. } = &e
        && matches!(
            type_name.rsplit('.').next(),
            Some("FormInvalidAnswerError" | "InvalidRequestError")
        )
    {
        return Fault::invalid(&e.to_string());
    }
    Fault::internal(&e.to_string())
}
