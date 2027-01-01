use super::{
    Authority, Capabilities, Control, Driver, Error, Fence, Native, Operation, now, refused, text,
    uuid, valid, validation,
};
use crate::{exec::TaskHandle, platform::computer::Future};
use futures_channel::oneshot;
use futures_util::FutureExt;
use icu_properties::{CodePointMapData, props::GeneralCategory};
use ring::digest::{SHA256, digest};
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use url::Url;

const LIVE_CONTROL_VERSION: u64 = 3;
pub const CONNECT_PATH: &str = "/api/interaction/chrome/connect";
pub const EXTENSION_ID: &str = "gdhiogddidamidlaagllklagfnghpjmn";
pub struct Peer {
    pub url: String,
    pub origin: String,
    pub address: String,
    pub send: Arc<dyn Fn(String) -> bool + Send + Sync>,
    pub close: Arc<dyn Fn(u16) + Send + Sync>,
}
pub struct Transport {
    authority: Weak<Authority>,
    helper: Option<Weak<super::macos::Adapter>>,
    origin: String,
    profiles: Profiles,
    current: Mutex<Option<Weak<Connection>>>,
    peers: Mutex<Vec<Weak<Connection>>>,
    enrolling: AtomicBool,
    closed: AtomicBool,
}
pub struct Channel {
    connection: Arc<Connection>,
}
impl Channel {
    pub async fn receive(&self, raw: &str) {
        if self.connection.receive(raw).await.is_err() {
            self.connection.disconnect(1008);
        }
    }
    pub fn disconnect(&self) {
        self.connection.disconnect(1008);
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.disconnect();
        let tasks = std::mem::take(
            &mut *self
                .connection
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for task in tasks {
            task.await.map_err(|_| Error("unavailable"))?;
        }
        Ok(())
    }
}
impl Drop for Channel {
    fn drop(&mut self) {
        self.connection.disconnect(1008);
    }
}
impl Transport {
    pub(super) fn origin(&self) -> &str {
        &self.origin
    }
    pub fn new(
        authority: &Arc<Authority>,
        origin: &str,
        profiles: PathBuf,
    ) -> Result<Arc<Self>, Error> {
        Self::build(authority, None, origin, profiles)
    }
    pub(super) fn new_bound(
        authority: &Arc<Authority>,
        helper: &Arc<super::macos::Adapter>,
        origin: &str,
        profiles: PathBuf,
    ) -> Result<Arc<Self>, Error> {
        Self::build(authority, Some(Arc::downgrade(helper)), origin, profiles)
    }
    fn build(
        authority: &Arc<Authority>,
        helper: Option<Weak<super::macos::Adapter>>,
        origin: &str,
        profiles: PathBuf,
    ) -> Result<Arc<Self>, Error> {
        let url = Url::parse(origin).map_err(|_| Error("not_loopback"))?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error("not_loopback"));
        }
        Ok(Arc::new(Self {
            authority: Arc::downgrade(authority),
            helper,
            origin: url.origin().ascii_serialization(),
            profiles: Profiles {
                path: profiles,
                serial: maitake_sync::Mutex::new(()),
            },
            current: Mutex::new(None),
            peers: Mutex::new(vec![]),
            enrolling: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }))
    }
    pub fn admit_origin(bind_origin: &str, url: &str, origin: &str, address: &str) -> bool {
        matches!(address, "127.0.0.1" | "::ffff:127.0.0.1")
            && origin == format!("chrome-extension://{EXTENSION_ID}")
            && (url == CONNECT_PATH || url == format!("{bind_origin}{CONNECT_PATH}"))
    }
    pub fn admit(&self, url: &str, origin: &str, address: &str) -> bool {
        !self.closed.load(Ordering::Acquire)
            && Self::admit_origin(&self.origin, url, origin, address)
    }
    pub fn connect(self: &Arc<Self>, peer: Peer) -> Result<Channel, Error> {
        if !self.admit(&peer.url, &peer.origin, &peer.address) {
            return Err(Error("authentication"));
        }
        let mut peers = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        peers.retain(|p| {
            p.upgrade()
                .is_some_and(|p| !p.ended.load(Ordering::Acquire))
        });
        if peers.len() >= 4 {
            return Err(Error("busy"));
        }
        let connection = Arc::new(Connection {
            transport: Arc::downgrade(self),
            peer,
            ended: AtomicBool::new(false),
            stage: AtomicU64::new(0),
            version: AtomicU64::new(0),
            flow: AtomicBool::new(false),
            requests: AtomicU64::new(0),
            pending_count: AtomicU64::new(0),
            profile: Mutex::new(None),
            native: Mutex::new(None),
            offers: Mutex::new(HashMap::new()),
            answering: Mutex::new(HashSet::new()),
            waiting: Mutex::new(HashMap::new()),
            leases: Mutex::new(HashMap::new()),
            revoked: Mutex::new(HashSet::new()),
            cancel: watch::channel(false).0,
            tasks: Mutex::new(vec![]),
        });
        let weak = Arc::downgrade(&connection);
        let mut cancel = connection.cancel.subscribe();
        let timer = crate::exec::spawn(async move {
            let mut sleep_fut = pin!(crate::exec::sleep(Duration::from_secs(8)).fuse());
            let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
            futures_util::select! {
                () = sleep_fut => if let Some(c) = weak.upgrade() && c.stage.load(Ordering::Acquire) == 0 {
                    c.disconnect(1008);
                },
                _ = cancel_fut => {}
            }
        });
        connection
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(timer);
        peers.push(Arc::downgrade(&connection));
        Ok(Channel { connection })
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let peers = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        for peer in peers {
            peer.disconnect(1008);
        }
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.close();
    }
}
const PAIRING_FILE: &str = "interaction-chrome-pairing.json";

pub fn issue_pairing(state: &Path, origin: &str, pid: u32) -> Result<String, Error> {
    use std::io::Write;
    let id = secret_value()?;
    let staged = state.join(format!("interaction-pairing-{}.tmp", uuid()?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staged).map_err(|_| Error("pairing"))?;
    let record = json!({"digest":hash(&id),"origin":origin,"pid":pid,"expires":now()+30_000});
    if file
        .write_all(record.to_string().as_bytes())
        .and_then(|_| std::fs::rename(&staged, state.join(PAIRING_FILE)))
        .is_err()
    {
        let _ = std::fs::remove_file(staged);
        return Err(Error("pairing"));
    }
    Ok(id)
}

struct Profiles {
    path: PathBuf,
    serial: maitake_sync::Mutex<()>,
}
impl Profiles {
    async fn consume_pairing(&self, id: &str, origin: &str) -> bool {
        let Some(state) = self.path.parent() else {
            return false;
        };
        let path = state.join(PAIRING_FILE);
        let Ok(bytes) = crate::exec::fs::read(&path).await else {
            return false;
        };
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else {
            return false;
        };
        let valid = |record: &Value| {
            let time = now();
            record["pid"] == std::process::id()
                && record["origin"] == origin
                && record["expires"]
                    .as_u64()
                    .is_some_and(|end| end > time && end - time <= 30_000)
                && constant_equal(text(record, "digest").as_bytes(), hash(id).as_bytes())
        };
        if !valid(&record) {
            return false;
        }
        let Ok(token) = uuid() else { return false };
        let claimed = state.join(format!("interaction-pairing-{token}.claimed"));
        if crate::exec::fs::rename(&path, &claimed).await.is_err() {
            return false;
        }
        let matches = crate::exec::fs::read(&claimed)
            .await
            .is_ok_and(|content| content == bytes);
        crate::exec::fs::remove_file(claimed).await.is_ok() && matches && valid(&record)
    }

    async fn read(&self) -> Result<Vec<Value>, Error> {
        match crate::exec::fs::read(&self.path).await {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| Error("profiles"))?;
                if value["version"] != 1 {
                    return Err(Error("profiles"));
                }
                value["profiles"]
                    .as_array()
                    .filter(|v| v.len() <= 32)
                    .cloned()
                    .ok_or(Error("profiles"))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(_) => Err(Error("profiles")),
        }
    }
    async fn get(&self, id: &str) -> Result<Option<Value>, Error> {
        let _serial = self.serial.lock().await;
        Ok(self
            .read()
            .await?
            .into_iter()
            .find(|p| p["profileID"] == id))
    }
    async fn update(&self, id: &str, profile: Option<Value>) -> Result<(), Error> {
        let _serial = self.serial.lock().await;
        let mut profiles = self.read().await?;
        profiles.retain(|p| p["profileID"] != id);
        if let Some(profile) = profile {
            if profiles.len() >= 32 {
                profiles.remove(0);
            }
            profiles.push(profile);
        }
        let parent = self.path.parent().ok_or(Error("profiles"))?;
        crate::exec::fs::create_dir_all(parent)
            .await
            .map_err(|_| Error("profiles"))?;
        let staged = parent.join(format!("interaction-profiles-{}.tmp", uuid()?));
        let payload = json!({"version":1,"profiles":profiles})
            .to_string()
            .into_bytes();
        let staged_write = staged.clone();
        let written = crate::exec::spawn_blocking(move || {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&staged_write)?;
            file.write_all(&payload)?;
            file.flush()
        })
        .await
        .map_err(|_| Error("profiles"))?;
        let result = match written {
            Ok(()) => crate::exec::fs::rename(&staged, &self.path).await,
            Err(error) => Err(error),
        };
        if result.is_err() {
            let _ = crate::exec::fs::remove_file(&staged).await;
            return Err(Error("profiles"));
        }
        Ok(())
    }
}
type Reply = oneshot::Sender<Result<Value, Error>>;
struct Lease {
    input: Value,
    awaiting: bool,
    intent: u64,
    inhibited_until: u64,
}
struct Offer {
    session: String,
    expires: u64,
    inventoried: async_channel::Receiver<()>,
}
struct Connection {
    transport: Weak<Transport>,
    peer: Peer,
    ended: AtomicBool,
    stage: AtomicU64,
    version: AtomicU64,
    flow: AtomicBool,
    requests: AtomicU64,
    pending_count: AtomicU64,
    profile: Mutex<Option<String>>,
    native: Mutex<Option<Native>>,
    offers: Mutex<HashMap<String, Offer>>,
    answering: Mutex<HashSet<String>>,
    waiting: Mutex<HashMap<String, Reply>>,
    leases: Mutex<HashMap<String, Lease>>,
    revoked: Mutex<HashSet<String>>,
    cancel: watch::Sender<bool>,
    tasks: Mutex<Vec<TaskHandle<()>>>,
}
impl Connection {
    fn live(&self) -> bool {
        self.version.load(Ordering::Acquire) >= LIVE_CONTROL_VERSION
    }
    fn native(&self) -> Result<Native, Error> {
        self.native
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(Error("unavailable"))
    }
    fn send(&self, value: Value) -> bool {
        if self.ended.load(Ordering::Acquire) {
            return false;
        }
        let text = value.to_string();
        if text.len() > 262144 || !(self.peer.send)(text) {
            self.disconnect(1008);
            return false;
        }
        true
    }
    fn disconnect(&self, code: u16) {
        if self.ended.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.cancel.send_replace(true);
        if let Some(native) = self.native.lock().unwrap_or_else(|e| e.into_inner()).take() {
            native.disconnect();
        }
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap_or_else(|e| e.into_inner()));
        for reply in waiting.into_values() {
            let _ = reply.send(Err(Error("disconnected")));
        }
        self.offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.leases
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        (self.peer.close)(code);
    }
    async fn invoke(
        &self,
        op: &str,
        input: Value,
        mut cancel: watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<Value, Error> {
        if self.ended.load(Ordering::Acquire)
            || self.stage.load(Ordering::Acquire) != 2
            || *cancel.borrow()
            || self.requests.fetch_add(1, Ordering::AcqRel) >= 2048
        {
            return Err(Error("unavailable"));
        }
        let id = uuid()?;
        let (send, receive) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if waiting.len() >= 16 {
                return Err(Error("busy"));
            }
            waiting.insert(id.clone(), send);
        }
        let _pending = Pending {
            connection: self,
            id: id.clone(),
        };
        if !self.send(json!({"type":"request","id":id,"op":op,"input":input,"deadline":now()+timeout.as_millis() as u64})){return Err(Error("disconnected"));}
        let mut recv_fut = pin!(crate::exec::timeout(timeout, receive).fuse());
        let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
        futures_util::select! {
            result = recv_fut => result.map_err(|_| Error("uncertain"))?.map_err(|_| Error("disconnected"))?,
            _ = cancel_fut => Err(Error("uncertain")),
        }
    }
    async fn handshake(self: &Arc<Self>, frame: Value) -> Result<(), Error> {
        if self
            .stage
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error("authentication"));
        }
        let transport = self.transport.upgrade().ok_or(Error("disconnected"))?;
        let id = text(&frame, "profileID");
        let version = frame["version"].as_u64().filter(|v| matches!(v, 2 | 3));
        let (Some(version), true) = (version, secret(id)) else {
            return Err(Error("authentication"));
        };
        self.version.store(version, Ordering::Release);
        self.flow.store(
            version == LIVE_CONTROL_VERSION && frame["flowVersion"] == 1,
            Ordering::Release,
        );
        let (credential, authority) = match text(&frame, "type") {
            "enroll" => {
                let label = text(&frame, "profileLabel");
                if !valid_profile_label(label) {
                    return Err(Error("invalid"));
                }
                if transport.enrolling.swap(true, Ordering::AcqRel) {
                    self.disconnect(4409);
                    return Ok(());
                }
                let _enrolling = Enrolling(&transport.enrolling);
                let allowed = transport
                    .profiles
                    .consume_pairing(id, &transport.origin)
                    .await;
                if !allowed || self.ended.load(Ordering::Acquire) {
                    self.disconnect(4401);
                    return Ok(());
                }
                let live = transport.authority.upgrade().ok_or(Error("unavailable"))?;
                if let Some(helper) = &transport.helper {
                    let Some(helper) = helper.upgrade() else {
                        self.disconnect(1011);
                        return Ok(());
                    };
                    if !live.verify_native_helper(&helper).await
                        || self.ended.load(Ordering::Acquire)
                    {
                        self.disconnect(1011);
                        return Ok(());
                    }
                }
                let credential = secret_value()?;
                transport.profiles.update(id,Some(json!({"profileID":id,"digest":hash(&credential),"label":label,"created":now()}))).await?;
                if self.ended.load(Ordering::Acquire) {
                    transport.profiles.update(id, None).await?;
                    return Ok(());
                }
                (Some(credential), live)
            }
            "authenticate" | "forget" => {
                let credential = text(&frame, "credential");
                let stored = transport.profiles.get(id).await?;
                let matched = frame["extensionID"] == EXTENSION_ID
                    && secret(credential)
                    && stored.as_ref().is_some_and(|p| {
                        constant_equal(text(p, "digest").as_bytes(), hash(credential).as_bytes())
                    });
                if frame["type"] == "forget" {
                    if matched {
                        transport.profiles.update(id, None).await?;
                    }
                    self.disconnect(4401);
                    return Ok(());
                }
                if !matched {
                    self.disconnect(4401);
                    return Ok(());
                }
                let live = transport.authority.upgrade().ok_or(Error("unavailable"))?;
                if let Some(helper) = &transport.helper {
                    let Some(helper) = helper.upgrade() else {
                        self.disconnect(1011);
                        return Ok(());
                    };
                    if !live.verify_native_helper(&helper).await
                        || self.ended.load(Ordering::Acquire)
                    {
                        self.disconnect(1011);
                        return Ok(());
                    }
                }
                (None, live)
            }
            _ => return Err(Error("authentication")),
        };
        if self.ended.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut current = transport.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prior) = current.as_ref().and_then(Weak::upgrade)
            && !prior.ended.load(Ordering::Acquire)
        {
            if prior
                .profile
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref()
                != Some(id)
            {
                self.disconnect(4409);
                return Ok(());
            }
            prior.disconnect(1008);
        }
        let native = authority.register("chrome", Arc::new(ChromeDriver(Arc::downgrade(self))))?;
        let mut events = native.subscribe().ok_or(Error("unavailable"))?;
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = Some(native.clone());
        *self.profile.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.into());
        *current = Some(Arc::downgrade(self));
        drop(current);
        self.stage.store(2, Ordering::Release);
        let mut response = json!({"type":"authenticated","version":version});
        if self.live() {
            response["capabilities"] =
                json!({"modes":["background","attended","show_me"],"overlay":true});
        }
        if let Some(credential) = credential {
            response["credential"] = json!(credential);
        }
        if !self.send(response) {
            return Ok(());
        }
        let weak = Arc::downgrade(self);
        let mut cancel = self.cancel.subscribe();
        let task = crate::exec::spawn(async move {
            loop {
                enum LoopEvent {
                    Cancel,
                    Event(Result<(String, Value), async_broadcast::RecvError>),
                }
                let event = {
                    let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                    let mut recv_fut = pin!(events.recv().fuse());
                    futures_util::select! {
                        _ = cancel_fut => LoopEvent::Cancel,
                        event = recv_fut => LoopEvent::Event(event),
                    }
                };
                match event {
                    LoopEvent::Cancel => break,
                    LoopEvent::Event(Ok((key, request))) if key == "chrome" => {
                        if let Some(connection) = weak.upgrade() {
                            connection.tell_pending(request);
                        }
                    }
                    LoopEvent::Event(Ok(_)) => {}
                    LoopEvent::Event(Err(_)) => {
                        if let Some(connection) = weak.upgrade() {
                            connection.disconnect(1008);
                        }
                        break;
                    }
                }
            }
        });
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
        for pending in native.pending() {
            self.tell_pending(pending);
        }
        Ok(())
    }
    fn tell_pending(self: &Arc<Self>, mut request: Value) {
        let id = text(&request, "candidateID").to_owned();
        let Some(expires) = request["expiresAt"].as_u64() else {
            return;
        };
        let control = [&request["control"], &request["selection"]["control"]]
            .into_iter()
            .find_map(Value::as_str)
            .map(|raw| Control::parse(raw).ok_or(Error("invalid")))
            .transpose();
        let control = match control {
            Ok(control) if control.is_none_or(|c| c == Control::Background || self.live()) => {
                control.filter(|c| *c != Control::Background)
            }
            _ => {
                if let Ok(native) = self.native() {
                    native.reject(&id);
                }
                return;
            }
        };
        if let Some(fields) = request.as_object_mut() {
            fields.remove("control");
        }
        if let Some(selection) = request["selection"].as_object_mut() {
            selection.remove("control");
            if let Some(control) = control {
                selection.insert("control".into(), json!(control.as_str()));
            }
        }
        let (inventory, inventoried) = async_channel::bounded(1);
        {
            let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            let time = now();
            offers.retain(|_, offer| offer.expires > time);
            if expires <= time || offers.len() >= 8 || offers.contains_key(&id) {
                return;
            }
            offers.insert(
                id.clone(),
                Offer {
                    session: text(&request, "sessionID").to_owned(),
                    expires,
                    inventoried,
                },
            );
        }
        if !self.send(json!({"type":"pending","input":request})) {
            return;
        }
        let Ok(native) = self.native() else {
            return;
        };
        let weak = Arc::downgrade(self);
        let task = crate::exec::spawn(async move {
            native.inventory(&id).await;
            if let Some(c) = weak.upgrade()
                && c.ended.load(Ordering::Acquire)
            {
                native.reject(&id);
            }
            drop(inventory);
        });
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
    }
    async fn receive(self: &Arc<Self>, raw: &str) -> Result<(), Error> {
        if self.ended.load(Ordering::Acquire) {
            return Ok(());
        }
        if raw.len() > 262144 {
            return Err(Error("invalid"));
        }
        let _count = Count(&self.pending_count);
        if self.pending_count.fetch_add(1, Ordering::AcqRel) >= 16 {
            return Err(Error("busy"));
        }
        let frame: Value = serde_json::from_str(raw).map_err(|_| Error("invalid"))?;
        if !frame.is_object() {
            return Err(Error("invalid"));
        }
        if self.stage.load(Ordering::Acquire) == 0 {
            return self.handshake(frame).await;
        }
        if self.stage.load(Ordering::Acquire) != 2 {
            return Err(Error("disconnected"));
        }
        let native = self.native()?;
        match text(&frame, "type") {
            "ping" => {}
            "result" | "error" => {
                let id = text(&frame, "id");
                if !validation::id(id) {
                    return Err(Error("invalid"));
                }
                if let Some(reply) = self
                    .waiting
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id)
                {
                    let _ = reply.send(if frame["type"] == "result" {
                        Ok(frame["result"].clone())
                    } else {
                        Err(Error(error_code(text(&frame, "code"))))
                    });
                }
            }
            "approved" => {
                let proof = &frame["proof"];
                if !validation::proof(proof) {
                    return Err(Error("invalid"));
                }
                let id = text(proof, "candidateID").to_owned();
                let inventory = self
                    .offers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&id)
                    .filter(|offer| {
                        offer.session == text(proof, "sessionID") && offer.expires > now()
                    })
                    .map(|offer| offer.inventoried.clone());
                let Some(inventory) = inventory else {
                    return Ok(());
                };
                if !self
                    .answering
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id.clone())
                {
                    return Ok(());
                }
                let _ = inventory.recv().await;
                if !native.approve(proof.clone()).await {
                    self.send(json!({"type":"cancel","input":{"candidateID":id,"sessionID":proof["sessionID"]}}));
                }
                self.offers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                self.answering
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
            }
            "rejected" => {
                let id = text(&frame, "candidateID");
                if self
                    .offers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id)
                    .is_some()
                {
                    native.reject(id);
                }
            }
            "revoked" => {
                let id = text(&frame, "leaseID");
                if !validation::id(id) {
                    return Err(Error("invalid"));
                }
                let leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(lease) = leases.get(id)
                    && lease.input["epoch"] != frame["epoch"]
                {
                    return Ok(());
                }
                let live = leases.contains_key(id);
                drop(leases);
                let mut revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
                if revoked.len() >= 2048 {
                    return Err(Error("invalid"));
                }
                revoked.insert(id.into());
                drop(revoked);
                if live {
                    native.stop(
                        id,
                        if frame["reason"] == "stopped" {
                            "stopped"
                        } else {
                            "target_lost"
                        },
                    );
                }
            }
            "paused" | "resumed" | "capture" => {
                let id = text(&frame, "leaseID");
                let live = self
                    .leases
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id)
                    .is_some_and(|l| l.input["epoch"] == frame["epoch"]);
                if !live {
                    return Ok(());
                }
                match text(&frame, "type") {
                    "paused" => {
                        let reason = text(&frame, "reason");
                        if !validation::pause_reason(reason) {
                            return Err(Error("invalid"));
                        }
                        if let Some(lease) = self
                            .leases
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(id)
                        {
                            lease.awaiting = true;
                        }
                        native.pause(id, reason);
                    }
                    "resumed" => {
                        native.resume(id);
                    }
                    _ => {
                        native.capture(id, frame["capture"].clone()).await;
                    }
                }
            }
            _ => return Err(Error("invalid")),
        }
        Ok(())
    }
}
struct Pending<'a> {
    connection: &'a Connection,
    id: String,
}
struct Attaching {
    connection: Arc<Connection>,
    proof: Value,
    committed: bool,
}
impl Drop for Attaching {
    fn drop(&mut self) {
        if !self.committed {
            self.connection.send(json!({"type":"cancel","input":{"candidateID":self.proof["candidateID"],"sessionID":self.proof["sessionID"]}}));
        }
    }
}
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.connection
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}
struct Enrolling<'a>(&'a AtomicBool);
impl Drop for Enrolling<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
struct Count<'a>(&'a AtomicU64);
impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
struct ChromeDriver(Weak<Connection>);
impl ChromeDriver {
    fn live(&self) -> Option<Arc<Connection>> {
        self.0.upgrade().filter(|c| c.live())
    }
}
impl Driver for ChromeDriver {
    fn platform(&self) -> &'static str {
        "chrome"
    }
    fn supports_flow(&self) -> bool {
        self.live().is_some_and(|c| c.flow.load(Ordering::Acquire))
    }
    fn flow(
        &self,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            let c = self
                .live()
                .filter(|c| c.flow.load(Ordering::Acquire))
                .ok_or(Error("unsupported"))?;
            let id = text(&input, "id");
            let mut wire = {
                let leases = c.leases.lock().unwrap_or_else(|e| e.into_inner());
                let lease = leases.get(id).ok_or(Error("target_lost"))?;
                if lease.awaiting
                    || lease.input["revision"] != input["revision"]
                    || now() < lease.inhibited_until
                    || *cancel.borrow()
                {
                    return Err(Error("stale"));
                }
                lease.input.clone()
            };
            wire["flow"] = input["flow"].clone();
            let result = c
                .invoke("flow", wire, cancel, Duration::from_secs(8))
                .await?;
            if let Some(path) = result.get("pathname") {
                if input["flow"]["kind"] != "prepare"
                    || result["state"] != "preparing"
                    || !path.as_str().is_some_and(super::flow::project_path)
                {
                    return Err(Error("invalid"));
                }
                let mut leases = c.leases.lock().unwrap_or_else(|e| e.into_inner());
                let lease = leases
                    .get_mut(id)
                    .filter(|l| l.input["revision"] == input["revision"])
                    .ok_or(Error("stale"))?;
                lease.input["pathname"] = path.clone();
                lease.awaiting = true;
            }
            Ok(result)
        })
    }
    fn capabilities(&self) -> Capabilities {
        let live = self.live().is_some();
        Capabilities {
            attended: live,
            show_me: live,
            overlay: live,
            ..Capabilities::default()
        }
    }
    fn fence(&self, lease: &str, fence: Fence) {
        let Some(c) = self.0.upgrade() else {
            return;
        };
        let wire = {
            let mut leases = c.leases.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = leases.get_mut(lease) else {
                return;
            };
            let mut wire = json!({"leaseID":entry.input["leaseID"],"sessionID":entry.input["sessionID"],"epoch":entry.input["epoch"]});
            match fence {
                Fence::Intent(intent) => {
                    if intent <= entry.intent {
                        return;
                    }
                    entry.intent = intent;
                    wire["intent"] = json!(intent);
                }
                Fence::Block => entry.awaiting = true,
                Fence::Inhibit { intent, until } => {
                    if intent >= entry.intent {
                        entry.inhibited_until = entry.inhibited_until.max(until);
                    }
                    return;
                }
            }
            wire
        };
        if c.live() {
            let kind = if fence == Fence::Block {
                "block"
            } else {
                "fence"
            };
            c.send(json!({"type":kind,"input":wire}));
        }
    }
    fn present(
        &self,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            let c = self.live().ok_or(Error("unsupported"))?;
            let mut wire = {
                let leases = c.leases.lock().unwrap_or_else(|e| e.into_inner());
                let lease = leases.get(text(&input, "id")).ok_or(Error("target_lost"))?;
                if lease.awaiting || input["revision"] != lease.input["revision"] {
                    return Err(Error("stale"));
                }
                lease.input.clone()
            };
            wire["overlay"] = input["overlay"].clone();
            let result = c
                .invoke("present", wire, cancel, Duration::from_secs(8))
                .await?;
            if result["shown"] == true || result["cleared"] == true {
                Ok(result)
            } else {
                Err(Error("invalid"))
            }
        })
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            let c = self.0.upgrade().ok_or(Error("disconnected"))?;
            let timeout = Duration::from_secs(8);
            if op == Operation::Inventory {
                return c.invoke("inventory", input, cancel, timeout).await;
            }
            if op == Operation::Attach {
                let target = &input["target"];
                let proof = &input["proof"];
                if !matches!(text(target, "kind"), "chrome-tab" | "chrome-owned") {
                    return Err(Error("invalid"));
                }
                let mut attaching = Attaching {
                    connection: c.clone(),
                    proof: proof.clone(),
                    committed: false,
                };
                let result = c.invoke("attach", input.clone(), cancel, timeout).await;
                let valid = result.as_ref().is_ok_and(|v| {
                    validation::id(text(v, "leaseID"))
                        && v["sessionID"] == proof["sessionID"]
                        && v["targetID"] == proof["targetID"]
                        && v["pathname"] == target["pathname"]
                        && v["epoch"].as_u64().is_some_and(|n| n > 0)
                        && v["revision"] == 1
                        && !c
                            .revoked
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(text(v, "leaseID"))
                });
                if !valid {
                    return Err(Error("invalid"));
                }
                let reply = result?;
                let id = text(&reply, "leaseID").to_owned();
                c.leases.lock().unwrap_or_else(|e|e.into_inner()).insert(id.clone(),Lease {input:json!({"leaseID":id,"sessionID":proof["sessionID"],"epoch":reply["epoch"],"revision":1,"pathname":target["pathname"]}),awaiting:false,intent:0,inhibited_until:0});
                attaching.committed = true;
                return Ok(json!({"id":id}));
            }
            let id = text(&input, "id");
            let (mut wire, awaiting, intent) = {
                let leases = c.leases.lock().unwrap_or_else(|e| e.into_inner());
                let lease = leases.get(id).ok_or(Error("target_lost"))?;
                (lease.input.clone(), lease.awaiting, lease.intent)
            };
            if op == Operation::Detach {
                c.leases
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id);
                wire["reason"] = input["reason"].clone();
                return c.invoke("detach", wire, cancel, timeout).await;
            }
            if op == Operation::Observe {
                if let Some(job) = input.get("flowJobID") {
                    wire["flowJobID"] = job.clone();
                }
                if let Some(check) = input.get("check") {
                    wire["check"] = check.clone();
                }
                let mut observed = c.invoke("observe", wire.clone(), cancel, timeout).await?;
                let evidence = observed
                    .as_object_mut()
                    .and_then(|observation| observation.remove("postcondition"));
                if !valid("Observation", &observed)
                    || observed["revision"].as_u64() <= wire["revision"].as_u64()
                    || observed["pathname"] != wire["pathname"]
                {
                    return Err(Error("stale"));
                }
                if let Some(lease) = c
                    .leases
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(id)
                {
                    lease.input["revision"] = observed["revision"].clone();
                    lease.awaiting = false;
                }
                if let Some(evidence) = evidence {
                    observed["postcondition"] = evidence;
                }
                return Ok(observed);
            }
            if op == Operation::Perform || op == Operation::Run {
                if awaiting
                    || (op == Operation::Perform && input["revision"] != wire["revision"])
                    || input["intent"].as_u64().is_some_and(|n| n < intent)
                    || *cancel.borrow()
                {
                    return Ok(refused("stale"));
                }
                if let Some(lease) = c
                    .leases
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(id)
                {
                    if now() < lease.inhibited_until {
                        return Ok(refused("busy"));
                    }
                    if op == Operation::Run || input["action"]["type"] == "navigate" {
                        lease.awaiting = true;
                    }
                }
                for (key, value) in input.as_object().ok_or(Error("invalid"))? {
                    if key != "id" && key != "script" {
                        wire[key] = value.clone();
                    }
                }
                let wait = if op == Operation::Run {
                    let script = &input["script"];
                    for key in ["mode", "source", "timeoutMs"] {
                        wire[key] = script[key].clone();
                    }
                    wire["runID"] = json!(uuid()?);
                    Duration::from_millis(script["timeoutMs"].as_u64().unwrap_or(10000)) + timeout
                } else {
                    timeout
                };
                let result = c.invoke(op.as_str(), wire, cancel, wait).await;
                match result {
                    Ok(result) => {
                        if result["outcome"] == "paused" {
                            c.native()?.pause(id, text(&result, "reason"));
                        }
                        Ok(result)
                    }
                    Err(error) if matches!(error.0, "disconnected" | "uncertain") => {
                        if op == Operation::Perform {
                            Ok(json!({"outcome":"uncertain"}))
                        } else {
                            Err(error)
                        }
                    }
                    Err(error) => Ok(refused(match error.0 {
                        "consent" => "confirmation_required",
                        "ownership" | "stopped" => "target_lost",
                        "invalid" | "unavailable" => "unsupported",
                        "paused" => "busy",
                        other => other,
                    })),
                }
            } else {
                let result = c.invoke(op.as_str(), wire, cancel, timeout).await?;
                if op == Operation::Preview {
                    return Ok(
                        if result["status"] == "ready" && validation::frame(&result["frame"]) {
                            result["frame"].clone()
                        } else {
                            Value::Null
                        },
                    );
                }
                if op == Operation::Resume
                    && result == true
                    && let Some(lease) = c
                        .leases
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(id)
                {
                    lease.awaiting = true;
                }
                Ok(result)
            }
        })
    }
}
fn error_code(code: &str) -> &'static str {
    match code {
        "stale" => "stale",
        "sensitive" => "sensitive",
        "captcha" => "captcha",
        "policy" => "policy",
        "permission" => "permission",
        "target_lost" => "target_lost",
        "confirmation_required" => "confirmation_required",
        "busy" => "busy",
        "consent" => "consent",
        "ownership" => "ownership",
        "stopped" => "stopped",
        "unavailable" => "unavailable",
        "paused" => "paused",
        "uncertain" => "uncertain",
        "disconnected" => "disconnected",
        _ => "invalid",
    }
}
fn valid_profile_label(label: &str) -> bool {
    if label.is_empty() || label.encode_utf16().count() > 64 || label.trim() != label {
        return false;
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    !label.chars().any(|character| {
        matches!(
            categories.get(character),
            GeneralCategory::Control | GeneralCategory::Format
        )
    })
}
fn secret(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
fn secret_value() -> Result<String, Error> {
    let bytes = super::super::random::<32>().map_err(|_| Error("unavailable"))?;
    Ok(crate::meeting::pcm::encode_base64(&bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_"))
}
fn hash(value: &str) -> String {
    digest(&SHA256, value.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn constant_equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}
#[cfg(test)]
mod tests {
    use super::valid_profile_label;

    #[test]
    fn chrome_enrollment_validates_profile_labels_before_consent() {
        for label in ["A".repeat(64), "😀".repeat(32), "Chrome · Équipe".into()] {
            assert!(valid_profile_label(&label), "{label:?}");
        }
        for label in [
            "A".repeat(65),
            "😀".repeat(33),
            "Work\u{00ad}Profile".into(),
            "Work\u{200d}Profile".into(),
            "Work\u{0085}Profile".into(),
            " Work".into(),
            "".into(),
        ] {
            assert!(!valid_profile_label(&label), "{label:?}");
        }
    }
}
