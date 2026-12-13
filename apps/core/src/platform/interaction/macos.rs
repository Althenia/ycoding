use super::{
    Authority, ConsentError, Driver, Error, Native, Operation, now, refused, text, uuid, validation,
};
use crate::{exec::TaskHandle, platform::computer::Future};
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    pin::pin,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

pub const APPLICATION: &str = "YCoding Interaction.app";
pub const BUNDLE_ID: &str = "app.ycoding.interaction";
pub const EXECUTABLE: &str = "ycoding-interaction";
const HELPER_VERSION: u32 = 3;
pub const SIGNING_SHA1: &str = "f1e7c84dcbf980e9bfd3aa046f56111796a7d363";
pub struct IsolatedConsent {
    link: Arc<Link>,
    candidate: String,
}
impl IsolatedConsent {
    pub fn cancelled(&self) -> watch::Receiver<bool> {
        self.link.cancel.subscribe()
    }
    pub async fn bind(&self, lease: &str, cancel: watch::Receiver<bool>) -> Result<bool, Error> {
        let reply = self
            .link
            .request(
                "bindIsolated",
                json!({"candidateID":self.candidate,"lease":lease}),
                cancel,
            )
            .await?;
        Ok(
            text(&reply, "candidateID").eq_ignore_ascii_case(&self.candidate)
                && text(&reply, "lease").eq_ignore_ascii_case(lease),
        )
    }
    pub async fn close(&self) -> Result<(), Error> {
        self.link.close();
        self.link.join().await
    }
}
pub type Verify = Arc<dyn Fn(String, watch::Receiver<bool>) -> Future<'static, bool> + Send + Sync>;
pub struct Options {
    pub application: PathBuf,
    pub executable: PathBuf,
    pub verify: Verify,
}
enum Launcher {
    Bundle,
    Executable,
}
pub struct Adapter {
    options: Options,
    launcher: Launcher,
    native: Mutex<Option<Native>>,
    offers: Mutex<HashMap<String, Offer>>,
    claims: Mutex<HashMap<String, Arc<Claim>>>,
    prepared: Mutex<HashMap<String, (Arc<Claim>, Value)>>,
    identities: Mutex<HashMap<String, String>>,
    approving: Mutex<HashSet<String>>,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    cancel: watch::Sender<bool>,
}
struct Offer {
    request: Value,
    windows: HashMap<String, (Value, Value)>,
    link: Option<Arc<Link>>,
}
impl Drop for Offer {
    fn drop(&mut self) {
        if let Some(link) = self.link.take() {
            link.close();
        }
    }
}
struct Claim {
    target: Value,
    window: Value,
    lease: String,
    link: Arc<Link>,
    state: Mutex<ClaimState>,
}
#[derive(Default)]
struct ClaimState {
    last: u64,
    revision: Option<(u64, String, HashMap<String, String>)>,
    paused: Option<String>,
    confirmation: Option<(Value, u64, Value, String, u64)>,
}
impl Adapter {
    pub async fn confirm_isolated(
        self: &Arc<Self>,
        request: Value,
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<IsolatedConsent>, Error> {
        if request["expiresAt"]
            .as_u64()
            .is_none_or(|v| v <= now() || v > now() + 60000)
        {
            return Ok(None);
        }
        let Ok(link) = self.start(cancel.clone()).await else {
            return Ok(None);
        };
        let result = link
            .request("confirmIsolated", json!({"isolated":request}), cancel)
            .await;
        if result.as_ref().is_ok_and(|v| {
            v["consent"] == "approved"
                && text(v, "candidateID").eq_ignore_ascii_case(text(&request, "candidateID"))
        }) {
            return Ok(Some(IsolatedConsent {
                link,
                candidate: text(&request, "candidateID").into(),
            }));
        }
        link.close();
        link.join().await?;
        Ok(None)
    }
    pub fn installed(application: PathBuf, certificate_sha1: &str) -> Result<Arc<Self>, Error> {
        if !cfg!(target_os = "macos")
            || !application.is_absolute()
            || application.file_name().is_none_or(|n| n != APPLICATION)
            || certificate_sha1.len() != 40
            || !certificate_sha1.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(Error("unavailable"));
        }
        let requirement = format!(
            "=identifier \"{BUNDLE_ID}\" and certificate leaf = H\"{}\"",
            certificate_sha1.to_ascii_lowercase()
        );
        let verify: Verify = Arc::new(move |subject, mut cancel| {
            let requirement = requirement.clone();
            Box::pin(async move {
                crate::exec::spawn_local(async move {
                    let mut command = compio::process::Command::new("/usr/bin/codesign");
                    command.args([
                        "--verify",
                        "--strict",
                        "--verbose=1",
                        "-R",
                        &requirement,
                        &subject,
                    ]);
                    let _ = command.stdin(std::process::Stdio::null());
                    let _ = command.stdout(std::process::Stdio::null());
                    let _ = command.stderr(std::process::Stdio::null());
                    let Ok(child) = command.spawn() else {
                        return false;
                    };
                    #[cfg(unix)]
                    struct KillOnDrop(Option<u32>);
                    #[cfg(unix)]
                    impl Drop for KillOnDrop {
                        fn drop(&mut self) {
                            if let Some(pid) = self.0.take() {
                                unsafe {
                                    libc::kill(pid as i32, libc::SIGKILL);
                                }
                            }
                        }
                    }
                    #[cfg(unix)]
                    let mut guard = KillOnDrop(Some(child.id()));
                    let mut wait_fut = pin!(child.wait().fuse());
                    let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                    futures_util::select! {
                        result = wait_fut => {
                            #[cfg(unix)]
                            {
                                guard.0 = None;
                            }
                            result.is_ok_and(|s| s.success())
                        }
                        _ = cancel_fut => false,
                    }
                })
                .await
                .unwrap_or(false)
            })
        });
        let executable = application.join("Contents/MacOS").join(EXECUTABLE);
        Ok(Self::with_launcher(
            Options {
                application,
                executable,
                verify,
            },
            Launcher::Bundle,
        ))
    }
    pub fn new(options: Options) -> Arc<Self> {
        Self::with_launcher(options, Launcher::Executable)
    }
    fn with_launcher(options: Options, launcher: Launcher) -> Arc<Self> {
        Arc::new(Self {
            options,
            launcher,
            native: Mutex::new(None),
            offers: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            prepared: Mutex::new(HashMap::new()),
            identities: Mutex::new(HashMap::new()),
            approving: Mutex::new(HashSet::new()),
            tasks: Mutex::new(vec![]),
            cancel: watch::channel(false).0,
        })
    }
    pub fn mount(self: &Arc<Self>, authority: &Arc<Authority>) -> Result<Native, Error> {
        let native = authority.register("macos", Arc::new(MacDriver(Arc::downgrade(self))))?;
        let mut events = native.subscribe().ok_or(Error("unavailable"))?;
        *self.native.lock().unwrap_or_else(|e| e.into_inner()) = Some(native.clone());
        let weak = Arc::downgrade(self);
        let mut cancel = self.cancel.subscribe();
        let channel = native.clone();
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
                    LoopEvent::Event(Ok((key, request))) if key == "macos" => {
                        let Some(adapter) = weak.upgrade() else {
                            break;
                        };
                        let native = channel.clone();
                        let id = text(&request, "candidateID").to_owned();
                        let pending = crate::exec::spawn(async move {
                            let Some(scoped) = native.cancellation(&id) else {
                                return;
                            };
                            let choice = request.clone();
                            let cleanup = adapter.clone();
                            let candidate_id = id.clone();
                            native
                                .consent(&request, scoped, move |targets, scoped| async move {
                                    let selected = adapter
                                        .choose(&choice, &targets, scoped.clone())
                                        .await
                                        .map_err(|_| Error("not_chosen"))?
                                        .ok_or(Error("not_chosen"))?;
                                    if *scoped.borrow() {
                                        return Err(Error("aborted").into());
                                    }
                                    adapter.approve(&id, &selected, scoped).await
                                })
                                .await;
                            cleanup.discard_offer(&candidate_id).await;
                        });
                        if let Some(adapter) = weak.upgrade() {
                            adapter
                                .tasks
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(pending);
                        }
                    }
                    LoopEvent::Event(Ok(_)) => {}
                    LoopEvent::Event(Err(_)) => break,
                }
            }
        });
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
        Ok(native)
    }
    async fn start(self: &Arc<Self>, cancel: watch::Receiver<bool>) -> Result<Arc<Link>, Error> {
        if *self.cancel.borrow() || *cancel.borrow() {
            return Err(Error("stopped"));
        }
        let executable_path = self.options.executable.clone();
        let (_file, before) = crate::exec::spawn_blocking(move || {
            let file = std::fs::File::open(&executable_path)?;
            let metadata = file.metadata()?;
            std::io::Result::Ok((file, metadata))
        })
        .await
        .map_err(|_| Error("unavailable"))?
        .map_err(|_| Error("unavailable"))?;
        if !before.is_file()
            || !(self.options.verify)(
                self.options.application.to_string_lossy().into_owned(),
                cancel.clone(),
            )
            .await
        {
            return Err(Error("unavailable"));
        }
        let after = crate::exec::fs::metadata(&self.options.executable)
            .await
            .map_err(|_| Error("unavailable"))?;
        if !same_file(&before, &after) {
            return Err(Error("unavailable"));
        }
        let weak = Arc::downgrade(self);
        let event = Arc::new(move |event| {
            if let Some(adapter) = weak.upgrade() {
                adapter.event(event);
            }
        });
        let link = match self.launcher {
            Launcher::Executable => Link::start(&self.options.executable, event).await?,
            #[cfg(target_os = "macos")]
            Launcher::Bundle => {
                Link::launch(
                    self.options.application.clone(),
                    event,
                    cancel.clone(),
                    |args| {
                        crate::platform::computer::macos::run_status_with_timeout(
                            "/usr/bin/open",
                            args,
                            Duration::from_secs(4),
                        )
                    },
                )
                .await?
            }
            #[cfg(not(target_os = "macos"))]
            Launcher::Bundle => return Err(Error("unavailable")),
        };
        if !(self.options.verify)(link.pid.to_string(), cancel.clone()).await {
            link.close();
            link.join().await?;
            return Err(Error("unavailable"));
        }
        if let Err(error) = link
            .request(
                "hello",
                json!({"version":HELPER_VERSION,"ownerPID":std::process::id()}),
                cancel,
            )
            .await
        {
            link.close();
            link.join().await?;
            return Err(error.into());
        }
        Ok(link)
    }
    fn event(&self, event: Value) {
        let lease = text(&event, "lease").to_ascii_lowercase();
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&lease)
            .cloned();
        let native = self
            .native
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (Some(claim), Some(native)) = (claim, native) else {
            return;
        };
        match text(&event, "state") {
            "paused" => {
                let reason = text(&event, "reason");
                if validation::pause_reason(reason) {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.paused = Some(reason.into());
                    state.revision = None;
                    state.confirmation = None;
                    drop(state);
                    native.pause(&lease, reason);
                }
            }
            "resumed" => {
                claim.state.lock().unwrap_or_else(|e| e.into_inner()).paused = None;
                native.resume(&lease);
            }
            _ => {
                native.stop(
                    &lease,
                    if event["state"] == "stopped" {
                        "stopped"
                    } else {
                        "target_lost"
                    },
                );
                claim.link.close();
            }
        }
    }
    pub async fn available(self: &Arc<Self>, cancel: watch::Receiver<bool>) -> bool {
        let result = self.start(cancel).await;
        if let Ok(link) = result {
            link.close();
            link.join().await.is_ok()
        } else {
            false
        }
    }
    pub fn profile_confirmation(self: &Arc<Self>) -> super::chrome::Confirm {
        let weak = Arc::downgrade(self);
        Arc::new(move |profile, cancel| {
            let weak = weak.clone();
            Box::pin(async move {
                let Some(adapter) = weak.upgrade() else {
                    return false;
                };
                let Ok(link) = adapter.start(cancel.clone()).await else {
                    return false;
                };
                let mut profile = profile;
                profile["expiresAt"] = json!(now() + 60000);
                let result = link
                    .request("confirmChromeProfile", json!({"profile":profile}), cancel)
                    .await
                    .is_ok_and(|r| r["consent"] == "approved");
                link.close();
                result && link.join().await.is_ok()
            })
        })
    }
    async fn discard_offer(&self, candidate: &str) {
        let link = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(candidate)
            .and_then(|mut offer| offer.link.take());
        if let Some(link) = link {
            link.close();
            let _ = link.join().await;
        }
    }
    async fn take_or_start(
        self: &Arc<Self>,
        cached: Option<Arc<Link>>,
        cancel: watch::Receiver<bool>,
    ) -> Result<Arc<Link>, Error> {
        match cached {
            Some(link) if !*link.cancel.borrow() => Ok(link),
            Some(stale) => {
                stale.close();
                let _ = stale.join().await;
                self.start(cancel).await
            }
            None => self.start(cancel).await,
        }
    }
    async fn choose(
        self: &Arc<Self>,
        request: &Value,
        targets: &[Value],
        cancel: watch::Receiver<bool>,
    ) -> Result<Option<String>, Error> {
        let candidate = text(request, "candidateID");
        let (windows, cached) = {
            let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            let offer = offers.get_mut(candidate).ok_or(Error("stale"))?;
            let windows = targets
                .iter()
                .map(|t| {
                    offer
                        .windows
                        .get(text(t, "id"))
                        .map(|(_, w)| json!({"id":t["id"],"target":w}))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or(Error("stale"))?;
            let cached =
                if request["purpose"] == "confirm" || windows.is_empty() || windows.len() > 64 {
                    None
                } else {
                    offer.link.take()
                };
            (windows, cached)
        };
        if windows.is_empty() || windows.len() > 64 {
            self.discard_offer(candidate).await;
            return Ok(None);
        }
        if request["purpose"] == "confirm" {
            return Ok(windows
                .first()
                .filter(|t| t["id"] == request["targetID"])
                .map(|t| text(t, "id").into()));
        }
        let link = self.take_or_start(cached, cancel.clone()).await?;
        let result = link
            .request(
                "choose",
                json!({"choices":{"candidateID":request["candidateID"],"sessionID":request["sessionID"],"expiresAt":request["expiresAt"],"windows":windows}}),
                cancel.clone(),
            )
            .await;
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                link.close();
                link.join().await?;
                return Err(error.into());
            }
        };
        let selected = text(&reply, "selected").to_ascii_lowercase();
        let chosen = windows
            .iter()
            .any(|t| t["id"] == selected)
            .then_some(selected);
        if chosen.is_some() && !*cancel.borrow() && !*self.cancel.borrow() && !*link.cancel.borrow()
        {
            let (stored, replaced) = {
                let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(offer) = offers.get_mut(candidate) {
                    (true, offer.link.replace(link.clone()))
                } else {
                    (false, None)
                }
            };
            if let Some(prev) = replaced {
                prev.close();
                let _ = prev.join().await;
            }
            if !stored {
                link.close();
                link.join().await?;
                return Err(Error("stale"));
            }
        } else {
            link.close();
            link.join().await?;
        }
        Ok(chosen)
    }
    pub async fn approve(
        self: &Arc<Self>,
        candidate: &str,
        target_id: &str,
        cancel: watch::Receiver<bool>,
    ) -> Result<(), ConsentError> {
        let prepared = {
            let offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            offers.get(candidate).and_then(|o| {
                o.windows
                    .get(target_id)
                    .map(|(t, w)| (o.request.clone(), t.clone(), w.clone()))
            })
        };
        let Some((request, target, window)) = prepared else {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        };
        if request["expiresAt"].as_u64().is_none_or(|v| v <= now())
            || *cancel.borrow()
            || *self.cancel.borrow()
        {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        }
        let scope = super::Scope::new(
            cancel,
            Duration::from_millis(
                request["expiresAt"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_sub(now())
                    .min(60_000),
            ),
        );
        let mut cancel = scope.cancel.subscribe();
        let Some(native) = self
            .native
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        };
        if !native
            .pending()
            .iter()
            .any(|p| p["candidateID"] == candidate && p["sessionID"] == request["sessionID"])
        {
            self.discard_offer(candidate).await;
            return Err(Error("stale").into());
        }
        if !self
            .approving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(candidate.into())
        {
            return Err(Error("stale").into());
        }
        let _approval = Approval {
            adapter: self,
            candidate,
        };
        let Ok(authorization) = uuid() else {
            return Err(Error("error").into());
        };
        let proof = json!({"candidateID":candidate,"sessionID":request["sessionID"],"targetID":target_id,"authorization":authorization});
        let result: Result<(), ConsentError> = async {
            if request["purpose"] == "confirm" {
                let claim = self
                    .claims
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .find(|c| c.target["id"] == target_id)
                    .cloned()
                    .ok_or(Error("stale"))?;
                let revision = claim
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .revision
                    .clone()
                    .ok_or(Error("stale"))?;
                let (number, stamp, controls) = &revision;
                if request["revision"] != *number
                    || request["action"]["platform"] != "macos"
                    || *claim.link.cancel.borrow()
                {
                    return Err(Error("stale").into());
                }
                let mut wire = wire_action(&request["action"], controls)?;
                wire["target"] = window;
                wire["lease"] = json!(claim.lease);
                wire["revision"] = json!(stamp);
                let mut reply = claim
                    .link
                    .request("authorize", wire.clone(), cancel.clone())
                    .await;
                for delay in [100, 200, 400, 800] {
                    if !reply
                        .as_ref()
                        .is_err_and(|error| matches!(error.0.as_str(), "unverified" | "busy"))
                    {
                        break;
                    }
                    {
                        let mut sleep_fut =
                            pin!(crate::exec::sleep(Duration::from_millis(delay)).fuse());
                        let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
                        futures_util::select! {
                            () = sleep_fut => {},
                            _ = cancel_fut => return Err(Error("stale").into()),
                        }
                    }
                    if *cancel.borrow()
                        || *claim.link.cancel.borrow()
                        || claim
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .revision
                            .as_ref()
                            != Some(&revision)
                    {
                        return Err(Error("stale").into());
                    }
                    reply = claim
                        .link
                        .request("authorize", wire.clone(), cancel.clone())
                        .await;
                }
                let reply = reply?;
                if *cancel.borrow()
                    || *claim.link.cancel.borrow()
                    || claim
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .revision
                        .as_ref()
                        != Some(&revision)
                {
                    return Err(Error("stale").into());
                }
                if !validation::id(&text(&reply, "authorization").to_ascii_lowercase()) {
                    return Err(Error("invalid_reply").into());
                }
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.revision.as_ref() != Some(&revision) {
                        return Err(Error("stale").into());
                    }
                    state.confirmation = Some((
                        proof.clone(),
                        *number,
                        request["action"].clone(),
                        text(&reply, "authorization").into(),
                        request["expiresAt"].as_u64().unwrap_or(0),
                    ));
                }
                let accepted = native.approve(proof).await;
                if !accepted {
                    claim
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .confirmation = None;
                }
                return if accepted {
                    Ok(())
                } else {
                    Err(Error("authority_declined").into())
                };
            }
            let cached = self
                .offers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(candidate)
                .and_then(|o| o.link.take());
            let link = self.take_or_start(cached, cancel.clone()).await?;
            let reply = match link
                .request("attach", json!({"target":window}), cancel.clone())
                .await
            {
                Ok(reply) => reply,
                Err(error) => {
                    link.close();
                    link.join().await?;
                    return Err(error);
                }
            };
            let lease = text(&reply, "lease").to_ascii_lowercase();
            if *link.cancel.borrow() || *cancel.borrow() {
                link.close();
                link.join().await?;
                return Err(Error("stale").into());
            }
            if !validation::id(&lease) {
                link.close();
                link.join().await?;
                return Err(Error("invalid_reply").into());
            }
            let claim = Arc::new(Claim {
                target,
                window,
                lease: lease.clone(),
                link: link.clone(),
                state: Mutex::new(ClaimState::default()),
            });
            self.prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(authorization.clone(), (claim, proof.clone()));
            let accepted = native.approve(proof).await;
            self.prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&authorization);
            if !accepted {
                link.close();
                link.join().await?;
            }
            if accepted && !*link.cancel.borrow() {
                Ok(())
            } else {
                Err(Error("authority_declined").into())
            }
        }
        .await;
        result
    }
    async fn operation(
        self: &Arc<Self>,
        op: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        if op == Operation::Inventory {
            let mut windows = HashMap::new();
            let mut cached = None;
            if input["purpose"] == "confirm" {
                if let Some(claim) = self
                    .claims
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .find(|c| c.target["id"] == input["targetID"])
                    .cloned()
                {
                    windows.insert(
                        text(&claim.target, "id").to_owned(),
                        (claim.target.clone(), claim.window.clone()),
                    );
                }
            } else if input["selection"]["platform"] == "macos" {
                let link = self.start(cancel.clone()).await?;
                let result = match link.request("inventory", json!({}), cancel.clone()).await {
                    Ok(reply) => reply,
                    Err(error) => {
                        link.close();
                        link.join().await?;
                        return Err(error.into());
                    }
                };
                let Some(targets) = result["targets"].as_array().filter(|v| v.len() <= 64) else {
                    link.close();
                    link.join().await?;
                    return Err(Error("unavailable"));
                };
                for entry in targets {
                    let window = &entry["target"];
                    if !exact_window(window) || !entry["label"].is_string() {
                        continue;
                    }
                    let key = window.to_string();
                    let id = {
                        let mut identities =
                            self.identities.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(id) = identities.get(&key) {
                            Ok(id.clone())
                        } else {
                            uuid().inspect(|id| {
                                identities.insert(key, id.clone());
                            })
                        }
                    };
                    let id = match id {
                        Ok(id) => id,
                        Err(error) => {
                            link.close();
                            link.join().await?;
                            return Err(error);
                        }
                    };
                    let target = json!({"kind":"macos-window","id":id,"bundleID":window["bundleID"],"label":label(&format!("{} · Window {}",text(entry,"label"),window["windowID"]))});
                    windows.insert(id, (target, window.clone()));
                }
                if windows.is_empty()
                    || *cancel.borrow()
                    || *self.cancel.borrow()
                    || *link.cancel.borrow()
                {
                    link.close();
                    link.join().await?;
                } else {
                    cached = Some(link);
                }
            }
            let result = windows.values().map(|(t, _)| t.clone()).collect::<Vec<_>>();
            let mut stale = Vec::new();
            let candidate = text(&input, "candidateID").to_owned();
            let current = now();
            let valid_expiry = input["expiresAt"].as_u64().is_some_and(|v| v > current);
            {
                let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
                offers.retain(|_, o| {
                    let keep = o.request["expiresAt"].as_u64().is_some_and(|v| v > current);
                    if !keep && let Some(link) = o.link.take() {
                        stale.push(link);
                    }
                    keep
                });
                const MAX_OFFERS: usize = 16;
                let link = if valid_expiry
                    && (offers.contains_key(&candidate) || offers.len() < MAX_OFFERS)
                {
                    cached.take()
                } else {
                    if let Some(link) = cached.take() {
                        stale.push(link);
                    }
                    None
                };
                if let Some(mut replaced) = offers.insert(
                    candidate,
                    Offer {
                        request: input,
                        windows,
                        link,
                    },
                ) && let Some(link) = replaced.link.take()
                {
                    stale.push(link);
                }
            }
            for link in &stale {
                link.close();
            }
            for link in stale {
                let _ = link.join().await;
            }
            return Ok(json!(result));
        }
        if op == Operation::Attach {
            let proof = &input["proof"];
            let ready = self
                .prepared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(text(proof, "authorization"))
                .ok_or(Error("notAuthorized"))?;
            if ready.1 != *proof || ready.0.target != input["target"] || *cancel.borrow() {
                ready.0.link.close();
                return Err(Error("notAuthorized"));
            }
            let lease = ready.0.lease.clone();
            self.claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(lease.clone(), ready.0);
            return Ok(json!({"id":lease}));
        }
        let id = text(&input, "id");
        let claim = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or(Error("target_lost"))?;
        if op == Operation::Detach {
            self.claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(id);
            let result = claim
                .link
                .request("detach", json!({"lease":id}), cancel)
                .await;
            claim.link.close();
            claim.link.join().await?;
            return result.map_err(Error::from);
        }
        if op == Operation::Run {
            return Ok(refused("unsupported"));
        }
        if let Some(reason) = claim
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paused
            .clone()
            && !matches!(op, Operation::Resume | Operation::Preview)
        {
            return if op == Operation::Observe {
                Err(Error("paused"))
            } else {
                Ok(json!({"outcome":"paused","reason":reason}))
            };
        }
        match op {
            Operation::Observe => {
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.revision = None;
                    state.confirmation = None;
                }
                let reply = claim
                    .link
                    .request("observe", json!({"target":claim.window,"lease":id}), cancel)
                    .await?;
                let observed = &reply["observation"];
                let stamp = text(observed, "revision");
                if stamp.len() != 64 || !stamp.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error("unavailable"));
                }
                let controls = observed["controls"]
                    .as_array()
                    .filter(|v| v.len() <= 200)
                    .ok_or(Error("unavailable"))?;
                let mut mapping = HashMap::new();
                let mut elements = vec![];
                for control in controls {
                    let native = text(control, "id");
                    if native.split('.').count() > 17
                        || native.split('.').next() != Some("0")
                        || !native
                            .split('.')
                            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        || !control["role"].is_string()
                        || !control["label"].is_string()
                    {
                        return Err(Error("unavailable"));
                    }
                    let id = uuid()?;
                    mapping.insert(id.clone(), native.into());
                    let actions = control["actions"]
                        .as_array()
                        .ok_or(Error("unavailable"))?
                        .iter()
                        .map(|action| match action.as_str() {
                            Some("replaceText") => Ok("setValue"),
                            Some(name @ ("press" | "click" | "key" | "drag")) => Ok(name),
                            _ => Err(Error("unavailable")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    elements.push(json!({"id":id,"role":label(text(control,"role")),"label":label(text(control,"label")),"editable":actions.contains(&"setValue"),"actions":actions}));
                }
                let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                state.last += 1;
                let number = state.last;
                state.revision = Some((number, stamp.into(), mapping));
                Ok(json!({"revision":number,"elements":elements}))
            }
            Operation::Perform => {
                let action = &input["action"];
                let revision = input["revision"].as_u64().ok_or(Error("stale"))?;
                let (current, confirmation) = {
                    let state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    (state.revision.clone(), state.confirmation.clone())
                };
                let Some((number, stamp, controls)) = current else {
                    return Ok(refused("stale"));
                };
                if number != revision || *cancel.borrow() {
                    return Ok(refused("stale"));
                }
                let authorized = confirmation
                    .as_ref()
                    .is_some_and(|(proof, r, a, _, expires)| {
                        input["consent"] == *proof
                            && *r == revision
                            && a == action
                            && *expires > now()
                    });
                if (matches!(text(action, "type"), "press" | "click" | "drag" | "key")
                    || action["destructive"] == true)
                    && !authorized
                {
                    return Ok(refused("confirmation_required"));
                }
                let mut fields = wire_action(action, &controls)?;
                fields["target"] = claim.window.clone();
                fields["lease"] = json!(id);
                fields["revision"] = json!(stamp);
                if authorized && let Some((_, _, _, receipt, _)) = confirmation {
                    fields["authorization"] = json!(receipt);
                }
                {
                    let mut state = claim.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.revision = None;
                    state.confirmation = None;
                }
                match claim.link.request("perform", fields, cancel).await {
                    Ok(_) => Ok(json!({"outcome":"applied"})),
                    Err(error) if error.0 == "paused" => Ok(
                        json!({"outcome":"paused","reason":claim.state.lock().unwrap_or_else(|e|e.into_inner()).paused.clone().ok_or(Error("stale"))?}),
                    ),
                    Err(error) if error.0 == "uncertain" => Ok(json!({"outcome":"uncertain"})),
                    Err(error) => {
                        if error.0 == "confirmationRequired" {
                            claim
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .revision = Some((number, stamp, controls));
                        }
                        Ok(refused(refusal(&error.0)))
                    }
                }
            }
            Operation::Preview => {
                let reply = claim
                    .link
                    .request("preview", json!({"target":claim.window,"lease":id}), cancel)
                    .await?;
                let frame = json!({"mimeType":"image/jpeg","base64":reply["preview"]["image"],"width":reply["preview"]["width"],"height":reply["preview"]["height"]});
                Ok(
                    if text(&reply, "lease").eq_ignore_ascii_case(id) && validation::frame(&frame) {
                        frame
                    } else {
                        Value::Null
                    },
                )
            }
            Operation::Resume => {
                let reply = claim
                    .link
                    .request("resume", json!({"lease":id}), cancel)
                    .await?;
                let resumed = text(&reply, "lease").eq_ignore_ascii_case(id);
                if resumed {
                    claim.state.lock().unwrap_or_else(|e| e.into_inner()).paused = None;
                }
                Ok(json!(resumed))
            }
            _ => Err(Error("unsupported")),
        }
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        let _ = self.cancel.send_replace(true);
        if let Some(native) = self.native.lock().unwrap_or_else(|e| e.into_inner()).take() {
            native.disconnect();
        }
        let claims = self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for claim in &claims {
            claim.link.close();
        }
        for claim in claims {
            claim.link.join().await?;
        }
        let offer_links = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .filter_map(|(_, mut offer)| offer.link.take())
            .collect::<Vec<_>>();
        for link in &offer_links {
            link.close();
        }
        for link in offer_links {
            link.join().await?;
        }
        loop {
            let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                task.await.map_err(|_| Error("unavailable"))?;
            }
        }
        let offer_links = self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .filter_map(|(_, mut offer)| offer.link.take())
            .collect::<Vec<_>>();
        for link in &offer_links {
            link.close();
        }
        for link in offer_links {
            link.join().await?;
        }
        Ok(())
    }
}
impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
        for offer in self
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values_mut()
        {
            if let Some(link) = offer.link.take() {
                link.close();
            }
        }
        for claim in self
            .claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            claim.link.close();
        }
    }
}
struct MacDriver(Weak<Adapter>);
impl Driver for MacDriver {
    fn platform(&self) -> &'static str {
        "macos"
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        cancel: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            self.0
                .upgrade()
                .ok_or(Error("unavailable"))?
                .operation(op, input, cancel)
                .await
        })
    }
}
struct WireRequest {
    operation: String,
    body: Value,
    reply: oneshot::Sender<Result<Value, ConsentError>>,
}
struct Approval<'a> {
    adapter: &'a Adapter,
    candidate: &'a str,
}
impl Drop for Approval<'_> {
    fn drop(&mut self) {
        self.adapter
            .approving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.candidate);
        if let Some(mut offer) = self
            .adapter
            .offers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.candidate)
            && let Some(link) = offer.link.take()
        {
            link.close();
        }
    }
}
struct Link {
    pid: u32,
    requests: async_channel::Sender<WireRequest>,
    cancel: watch::Sender<bool>,
    task: maitake_sync::Mutex<Option<TaskHandle<Result<(), Error>>>>,
}
impl Link {
    #[cfg(target_os = "macos")]
    async fn launch<F: std::future::Future<Output = bool> + 'static>(
        application: PathBuf,
        event: Arc<dyn Fn(Value) + Send + Sync>,
        mut cancel: watch::Receiver<bool>,
        open: impl FnOnce(Vec<std::ffi::OsString>) -> F + 'static,
    ) -> Result<Arc<Self>, Error> {
        use std::os::unix::{fs::DirBuilderExt, io::AsRawFd};
        crate::exec::spawn_local(async move {
            let directory = PathBuf::from("/tmp").join(format!("ycoding-{}", uuid()?));
            let root = directory.clone();
            crate::exec::spawn_blocking(move || {
                std::fs::DirBuilder::new().mode(0o700).create(root)
            })
            .await
            .map_err(|_| Error("unavailable"))?
            .map_err(|_| Error("unavailable"))?;
            let path = directory.join("interaction.sock");
            let result = async {
                let listener = compio::net::UnixListener::bind(&path)
                    .await
                    .map_err(|_| Error("unavailable"))?;
                let args = vec![
                    "-n".into(),
                    "-g".into(),
                    "-a".into(),
                    application.into_os_string(),
                    "--args".into(),
                    "--interaction".into(),
                    path.clone().into_os_string(),
                    std::process::id().to_string().into(),
                ];
                let connect = async {
                    if !open(args).await {
                        return Err(Error("unavailable"));
                    }
                    let (stream, _) = listener.accept().await.map_err(|_| Error("unavailable"))?;
                    let mut pid: libc::pid_t = 0;
                    let mut size = size_of::<libc::pid_t>() as libc::socklen_t;
                    if unsafe {
                        libc::getsockopt(
                            stream.as_raw_fd(),
                            libc::SOL_LOCAL,
                            libc::LOCAL_PEERPID,
                            (&raw mut pid).cast(),
                            &mut size,
                        )
                    } != 0
                        || size as usize != size_of::<libc::pid_t>()
                        || pid <= 1
                    {
                        return Err(Error("unavailable"));
                    }
                    Ok((pid as u32, stream))
                };
                let mut ready = pin!(crate::exec::timeout(Duration::from_secs(6), connect).fuse());
                let mut stopped = pin!(cancel.wait_for(|v| *v).fuse());
                futures_util::select_biased! {
                    _ = stopped => Err(Error("stopped")),
                    result = ready => result.map_err(|_| Error("unavailable"))?,
                }
            }
            .await;
            let unlink = crate::exec::fs::remove_file(&path).await;
            crate::exec::fs::remove_dir(&directory)
                .await
                .map_err(|_| Error("cleanup"))?;
            let (pid, stream) = result?;
            unlink.map_err(|_| Error("cleanup"))?;
            let (output, input) = stream.into_split();
            Self::connected(pid, input, output, event, async { Ok(()) })
        })
        .await
        .map_err(|_| Error("unavailable"))?
    }
    async fn start(
        executable: &Path,
        event: Arc<dyn Fn(Value) + Send + Sync>,
    ) -> Result<Arc<Self>, Error> {
        let executable = executable.to_path_buf();
        crate::exec::spawn_local(async move {
            let mut command = compio::process::Command::new(&executable);
            command.env_clear();
            for key in ["HOME", "TMPDIR"] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            let _ = command.stdin(std::process::Stdio::piped());
            let _ = command.stdout(std::process::Stdio::piped());
            let _ = command.stderr(std::process::Stdio::null());
            let mut child = crate::platform::process::tree::Owned::new(
                command.spawn().map_err(|_| Error("unavailable"))?,
                false,
            );
            let pid = child.id().ok_or(Error("unavailable"))?;
            let input = child.stdin.take().ok_or(Error("unavailable"))?;
            let output = child.stdout.take().ok_or(Error("unavailable"))?;
            Self::connected(pid, input, output, event, async move {
                let killed = match child.id() {
                    None => Ok(()),
                    Some(pid) => {
                        #[cfg(unix)]
                        {
                            if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
                                let err = std::io::Error::last_os_error();
                                if err.raw_os_error() == Some(libc::ESRCH) {
                                    Ok(())
                                } else {
                                    Err(Error("cleanup"))
                                }
                            } else {
                                Ok(())
                            }
                        }
                        #[cfg(windows)]
                        {
                            let _ = pid;
                            child.start_kill().map_err(|_| Error("cleanup"))
                        }
                    }
                };
                let waited = child.wait().await.map(|_| ()).map_err(|_| Error("cleanup"));
                killed.and(waited)
            })
        })
        .await
        .map_err(|_| Error("unavailable"))?
    }
    fn connected(
        pid: u32,
        mut input: impl compio::io::AsyncWrite + 'static,
        mut output: impl compio::io::AsyncRead + 'static,
        event: Arc<dyn Fn(Value) + Send + Sync>,
        cleanup: impl std::future::Future<Output = Result<(), Error>> + 'static,
    ) -> Result<Arc<Self>, Error> {
        let generation = uuid()?;
        let (requests, receive) = async_channel::bounded::<WireRequest>(4);
        let (cancel, mut cancelled) = watch::channel(false);
        let task = {
            let ended = cancel.clone();
            crate::exec::spawn_local(async move {
                use compio::{BufResult, io::AsyncWriteExt};
                let (line_tx, line_rx) = async_channel::bounded::<Result<Vec<u8>, ()>>(4);
                let mut line_task = crate::exec::spawn_local(async move {
                    let mut buf = Vec::new();
                    let mut chunk = Vec::with_capacity(8192);
                    loop {
                        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=pos).collect();
                            if line.len() > 1048576 {
                                let _ = line_tx.send(Err(())).await;
                                return;
                            }
                            if line_tx.send(Ok(line)).await.is_err() {
                                return;
                            }
                        }
                        if buf.len() > 1048576 {
                            let _ = line_tx.send(Err(())).await;
                            return;
                        }
                        chunk.clear();
                        let BufResult(res, returned) = output.read(chunk).await;
                        chunk = returned;
                        match res {
                            Ok(0) => {
                                if !buf.is_empty() {
                                    let _ = line_tx.send(Ok(std::mem::take(&mut buf))).await;
                                }
                                return;
                            }
                            Ok(count) => buf.extend_from_slice(&chunk[..count]),
                            Err(_) => {
                                let _ = line_tx.send(Err(())).await;
                                return;
                            }
                        }
                    }
                });
                let mut next = 0u32;
                let mut waiting = HashMap::new();
                let mut lease = String::new();
                loop {
                    enum LoopEvent {
                        Cancelled,
                        Request(Result<WireRequest, async_channel::RecvError>),
                        Line(Result<Result<Vec<u8>, ()>, async_channel::RecvError>),
                    }
                    let ev = {
                        let mut cancel_fut = pin!(
                            async {
                                let _ = cancelled.wait_for(|v| *v).await;
                            }
                            .fuse()
                        );
                        let mut req_fut = pin!(receive.recv().fuse());
                        let mut line_fut = pin!(line_rx.recv().fuse());
                        futures_util::select! {
                            () = cancel_fut => LoopEvent::Cancelled,
                            request = req_fut => LoopEvent::Request(request),
                            result = line_fut => LoopEvent::Line(result),
                        }
                    };
                    match ev {
                        LoopEvent::Cancelled => break,
                        LoopEvent::Request(request) => {
                            let Ok(request) = request else {
                                break;
                            };
                            if next == u32::MAX || waiting.len() >= 4 {
                                let _ = request.reply.send(Err(Error("busy").into()));
                                continue;
                            }
                            next += 1;
                            let mut body = request.body;
                            body["id"] = json!(next);
                            body["generation"] = json!(generation);
                            body["operation"] = json!(request.operation);
                            let payload = body.to_string();
                            if payload.len() > 1048576 {
                                let _ = request.reply.send(Err(Error("invalidRequest").into()));
                                continue;
                            }
                            waiting.insert(next, (request.operation, request.reply));
                            if input
                                .write_all(format!("{payload}\n").into_bytes())
                                .await
                                .0
                                .is_err()
                            {
                                break;
                            }
                        }
                        LoopEvent::Line(result) => {
                            let Ok(Ok(line)) = result else {
                                break;
                            };
                            if line.is_empty() || line.len() > 1048576 {
                                break;
                            }
                            let Ok(reply) = serde_json::from_slice::<Value>(&line) else {
                                break;
                            };
                            if !text(&reply, "generation").eq_ignore_ascii_case(&generation) {
                                break;
                            }
                            if reply.get("id").is_none() {
                                let state = text(&reply, "state");
                                let reported = text(&reply, "lease").to_ascii_lowercase();
                                if validation::id(&reported)
                                    && (matches!(state, "stopped" | "resumed")
                                        || (state == "paused"
                                            && reported == lease
                                            && validation::pause_reason(text(&reply, "reason"))))
                                {
                                    event(reply);
                                    continue;
                                }
                                break;
                            }
                            let Some(id) = reply["id"].as_u64().and_then(|n| u32::try_from(n).ok())
                            else {
                                break;
                            };
                            let Some((op, sender)) = waiting.remove(&id) else {
                                break;
                            };
                            if op == "attach"
                                && validation::id(&text(&reply, "lease").to_ascii_lowercase())
                            {
                                lease = text(&reply, "lease").to_ascii_lowercase();
                            }
                            let result = match text(&reply, "state") {
                                "ok" => Ok(reply),
                                "paused"
                                    if validation::pause_reason(text(&reply, "reason"))
                                        && validation::id(
                                            &text(&reply, "lease").to_ascii_lowercase(),
                                        ) =>
                                {
                                    event(reply);
                                    Err(Error("paused").into())
                                }
                                "uncertain" => Err(Error("uncertain").into()),
                                "refused"
                                    if !text(&reply, "code").is_empty()
                                        && text(&reply, "code").len() <= 40
                                        && text(&reply, "code")
                                            .bytes()
                                            .all(|b| b.is_ascii_alphabetic()) =>
                                {
                                    Err(ConsentError(text(&reply, "code").into()))
                                }
                                _ => {
                                    let _ = sender.send(Err(Error(if op == "perform" {
                                        "uncertain"
                                    } else {
                                        "unavailable"
                                    })
                                    .into()));
                                    break;
                                }
                            };
                            let _ = sender.send(result);
                        }
                    }
                }
                drop(input);
                line_task.abort();
                let _ = line_task.await;
                let result = cleanup.await;
                for (_, (op, sender)) in waiting {
                    let _ = sender.send(Err(Error(if op == "perform" {
                        "uncertain"
                    } else {
                        "unavailable"
                    })
                    .into()));
                }
                let _ = ended.send_replace(true);
                event(json!({"state":"disconnected","lease":lease}));
                result
            })
        };
        Ok(Arc::new(Self {
            pid,
            requests,
            cancel,
            task: maitake_sync::Mutex::new(Some(task)),
        }))
    }
    async fn request(
        &self,
        operation: &str,
        body: Value,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Value, ConsentError> {
        if *self.cancel.borrow() || *cancel.borrow() {
            return Err(Error("stopped").into());
        }
        let mut lifetime = self.cancel.subscribe();
        let (reply, receive) = oneshot::channel();
        let request = WireRequest {
            operation: operation.into(),
            body,
            reply,
        };
        let result = {
            let mut req_fut = pin!(
                async {
                    self.requests
                        .send(request)
                        .await
                        .map_err(|_| Error("unavailable"))?;
                    receive.await.map_err(|_| Error("unavailable"))?
                }
                .fuse()
            );
            let mut cancel_fut = pin!(cancel.wait_for(|v| *v).fuse());
            let mut life_fut = pin!(lifetime.wait_for(|v| *v).fuse());
            let mut timeout_fut = pin!(
                crate::exec::sleep(Duration::from_secs(
                    if matches!(
                        operation,
                        "choose" | "authorize" | "confirmChromeProfile" | "confirmIsolated"
                    ) {
                        60
                    } else {
                        10
                    }
                ))
                .fuse()
            );
            futures_util::select_biased! {
                result = req_fut => result,
                _ = cancel_fut => Err(Error("stopped").into()),
                _ = life_fut => Err(Error(if operation == "perform" {
                    "uncertain"
                } else {
                    "unavailable"
                })
                .into()),
                () = timeout_fut => Err(Error("uncertain").into()),
            }
        };
        if result
            .as_ref()
            .is_err_and(|error| matches!(error.0.as_str(), "stopped" | "uncertain"))
        {
            self.close();
        }
        result
    }
    fn close(&self) {
        let _ = self.cancel.send_replace(true);
    }
    async fn join(&self) -> Result<(), Error> {
        if let Some(task) = self.task.lock().await.take() {
            task.await.map_err(|_| Error("unavailable"))??;
        }
        Ok(())
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
    }
}
fn wire_action(action: &Value, controls: &HashMap<String, String>) -> Result<Value, Error> {
    if action["platform"] != "macos" {
        return Err(Error("policy"));
    }
    if action["type"] == "scroll" {
        return Ok(json!({"action":"scroll","deltaY":action["deltaY"]}));
    }
    let control = controls
        .get(text(action, "elementID"))
        .ok_or(Error("staleRevision"))?;
    let mut fields = match text(action, "type") {
        verb @ ("press" | "click") => json!({"action":verb,"controlID":control}),
        "setValue" => json!({"action":"replaceText","controlID":control,"text":action["text"]}),
        "key" => json!({"action":"key","controlID":control,"key":action["key"]}),
        "drag" => {
            json!({"action":"drag","controlID":control,"positionPercent":action["positionPercent"]})
        }
        _ => return Err(Error("policy")),
    };
    if action.get("destructive").is_some() {
        fields["destructive"] = action["destructive"].clone();
    }
    Ok(fields)
}
fn exact_window(window: &Value) -> bool {
    window["pid"]
        .as_u64()
        .is_some_and(|n| (2..=2147483647).contains(&n))
        && window["windowID"]
            .as_u64()
            .is_some_and(|n| (1..=4294967295).contains(&n))
        && text(window, "started")
            .split_once(':')
            .is_some_and(|(a, b)| {
                !a.is_empty()
                    && a.len() <= 18
                    && !b.is_empty()
                    && b.len() <= 6
                    && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
            })
        && text(window, "bundleID").len() <= 256
        && text(window, "bundleID").split('.').count() > 1
        && text(window, "bundleID")
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}
fn label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}' | '\u{202e}'))
        .take(256)
        .collect()
}
impl From<ConsentError> for Error {
    fn from(error: ConsentError) -> Self {
        Self(native_code(&error.0))
    }
}
fn native_code(code: &str) -> &'static str {
    match code {
        "staleRevision" => "staleRevision",
        "stopped" => "stopped",
        "sensitive" => "sensitive",
        "captcha" => "captcha",
        "permissionMissing" => "permissionMissing",
        "notAuthorized" => "notAuthorized",
        "targetChanged" => "targetChanged",
        "unavailable" => "unavailable",
        "confirmationRequired" => "confirmationRequired",
        "busy" => "busy",
        "paused" => "paused",
        "unsupported" => "unsupported",
        "unverified" => "unverified",
        _ => "invalid",
    }
}
fn refusal(code: &str) -> &'static str {
    match code {
        "staleRevision" | "stopped" => "stale",
        "sensitive" => "sensitive",
        "captcha" => "captcha",
        "permissionMissing" | "notAuthorized" => "permission",
        "targetChanged" | "unavailable" => "target_lost",
        "confirmationRequired" => "confirmation_required",
        "busy" | "paused" => "busy",
        "unsupported" | "unverified" => "unsupported",
        _ => "policy",
    }
}
fn same_file(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn executable(source: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("ycoding-interaction-helper-{}", uuid().unwrap()));
        std::fs::write(&path, format!("#!/bin/sh\n{source}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn bundle_launch_binds_peer_pid_and_cleans_up_on_success_and_failure() {
        use compio::io::{AsyncRead, AsyncWriteExt};
        use std::os::unix::fs::PermissionsExt;
        for success in [false, true] {
            let (send, receive) = oneshot::channel();
            let result = Link::launch(
                PathBuf::from("/synthetic/YCoding Interaction.app"),
                Arc::new(|_| {}),
                super::super::signal(),
                move |args| async move {
                    assert_eq!(args.len(), 8);
                    assert_eq!(
                        args[..6],
                        [
                            "-n",
                            "-g",
                            "-a",
                            "/synthetic/YCoding Interaction.app",
                            "--args",
                            "--interaction"
                        ]
                    );
                    assert_eq!(args[7].to_str().unwrap(), std::process::id().to_string());
                    let path = PathBuf::from(&args[6]);
                    let directory = path.parent().unwrap().to_owned();
                    assert_eq!(
                        crate::exec::fs::metadata(&directory)
                            .await
                            .unwrap()
                            .permissions()
                            .mode()
                            & 0o777,
                        0o700
                    );
                    let stream = if success {
                        Some(compio::net::UnixStream::connect(path).await.unwrap())
                    } else {
                        None
                    };
                    send.send((directory, stream)).unwrap();
                    success
                },
            )
            .await;
            let (directory, stream) = receive.await.unwrap();
            assert_eq!(
                crate::exec::fs::metadata(&directory)
                    .await
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::NotFound
            );
            let Some(mut stream) = stream else {
                assert!(matches!(result, Err(Error("unavailable"))));
                continue;
            };
            let link = result.unwrap();
            assert_eq!(link.pid, std::process::id());
            let peer = crate::exec::spawn_local(async move {
                let compio::BufResult(read, bytes) = stream.read(Vec::with_capacity(1024)).await;
                let hello: Value = serde_json::from_slice(&bytes[..read.unwrap()]).unwrap();
                assert_eq!(hello["operation"], "hello");
                let reply =
                    json!({"id": hello["id"], "generation": hello["generation"], "state":"ok"});
                stream
                    .write_all(format!("{reply}\n").into_bytes())
                    .await
                    .0
                    .unwrap();
                assert_eq!(stream.read(Vec::with_capacity(1)).await.0.unwrap(), 0);
            });
            link.request(
                "hello",
                json!({"ownerPID":std::process::id(),"version":HELPER_VERSION}),
                super::super::signal(),
            )
            .await
            .unwrap();
            link.close();
            link.join().await.unwrap();
            crate::exec::timeout(Duration::from_secs(2), peer)
                .await
                .unwrap()
                .unwrap();
        }
    }
    #[compio::test]
    async fn unsolicited_takeover_pauses_only_the_attached_window() {
        let executable = executable(
            r#"while IFS= read -r line; do
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
case "$line" in *'"operation":"attach"'*) ;; *) exit 1;; esac
printf '{"id":1,"generation":"%s","state":"ok","lease":"10000000-0000-4000-8000-000000000001"}\n' "$generation"
printf '{"generation":"%s","state":"paused","lease":"10000000-0000-4000-8000-000000000001","reason":"user_takeover"}\n' "$generation"
done"#,
        );
        let (send, receive) = async_channel::unbounded();
        let link = Link::start(
            &executable,
            Arc::new(move |event| {
                let _ = send.try_send(event);
            }),
        )
        .await
        .unwrap();
        let reply = link
            .request("attach", json!({}), super::super::signal())
            .await
            .unwrap();
        let event = crate::exec::timeout(Duration::from_secs(2), receive.recv())
            .await
            .unwrap()
            .unwrap();
        link.close();
        link.join().await.unwrap();
        std::fs::remove_file(executable).unwrap();
        assert_eq!(event["lease"], reply["lease"]);
        assert_eq!(event["state"], "paused");
        assert_eq!(event["reason"], "user_takeover");
    }
    #[compio::test]
    async fn helper_disconnect_revokes_the_bound_lease_and_notifies_its_lifetime() {
        let executable = executable(
            r#"while IFS= read -r line; do
case "$line" in *'"operation":"die"'*) exit 0;; esac
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
printf '{"id":%s,"generation":"%s","state":"ok","lease":"10000000-0000-4000-8000-000000000001"}\n' "$id" "$generation"
done"#,
        );
        let (events, receive) = async_channel::unbounded();
        let link = Link::start(
            &executable,
            Arc::new(move |event| {
                events.try_send(event).unwrap();
            }),
        )
        .await
        .unwrap();
        let attached = link
            .request("attach", json!({}), super::super::signal())
            .await
            .unwrap();
        assert_eq!(attached["lease"], "10000000-0000-4000-8000-000000000001");
        assert!(
            link.request("die", json!({}), super::super::signal())
                .await
                .is_err()
        );
        link.join().await.unwrap();
        assert!(*link.cancel.borrow());
        let lost = receive.recv().await.unwrap();
        assert_eq!(lost["state"], "disconnected");
        assert_eq!(lost["lease"], attached["lease"]);
        std::fs::remove_file(executable).unwrap();
    }
    #[compio::test]
    async fn helper_identity_and_generation_are_verified_before_accepting_replies() {
        let executable = executable(
            "while IFS= read -r line; do printf '{\"id\":1,\"generation\":\"invalid\",\"state\":\"ok\"}\\n'; done",
        );
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { false })),
        });
        assert!(!adapter.available(super::super::signal()).await);
        adapter.shutdown().await.unwrap();
        let link = Link::start(&executable, Arc::new(|_| {})).await.unwrap();
        assert_eq!(
            link.request("hello", json!({}), super::super::signal())
                .await,
            Err(ConsentError("unavailable".into()))
        );
        link.join().await.unwrap();
        assert!(*link.cancel.borrow());
        std::fs::remove_file(executable).unwrap();
    }
    #[test]
    fn background_actions_are_exact_and_window_scoped() {
        let id = "10000000-0000-4000-8000-000000000004";
        let controls = HashMap::from([(id.to_owned(), "0.1".to_owned())]);
        for (action, wire) in [
            (json!({"type":"click"}), json!({"action":"click"})),
            (
                json!({"type":"drag","positionPercent":75}),
                json!({"action":"drag","positionPercent":75}),
            ),
            (
                json!({"type":"key","key":"left"}),
                json!({"action":"key","key":"left"}),
            ),
        ] {
            let mut input = action;
            input["elementID"] = json!(id);
            input["platform"] = json!("macos");
            let mut expected = wire;
            expected["controlID"] = json!("0.1");
            assert_eq!(wire_action(&input, &controls).unwrap(), expected);
            assert!(validation::valid("Action", &input));
            assert!(
                super::super::boundary::decode_input(
                    &json!({"operation":"perform","generation":id,"revision":1,"action":input})
                )
                .is_ok()
            );
            assert!(wire_action(&input, &HashMap::new()).is_err());
        }
        for mut invalid in [
            json!({"type":"key","key":"cmd+v"}),
            json!({"type":"drag","positionPercent":101}),
            json!({"type":"click","x":0,"y":0}),
        ] {
            invalid["platform"] = json!("macos");
            invalid["elementID"] = json!(id);
            assert!(!validation::valid("Action", &invalid));
            assert!(
                super::super::boundary::decode_input(
                    &json!({"operation":"confirm","generation":id,"revision":1,"action":invalid})
                )
                .is_err()
            );
        }
        assert!(
            wire_action(
                &json!({"type":"unknown","platform":"macos","elementID":id}),
                &controls
            )
            .is_err()
        );
    }
    async fn confirm_fixture(mode: &str) -> (Result<(), ConsentError>, Vec<String>) {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-consent-{}", uuid().unwrap()));
        let executable = executable(&format!(
            r#"authorized=0
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
operation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
printf '%s\n' "$operation" >> '{}'
state=ok
fields=''
case "$operation" in
inventory) fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.Example","windowID":72}},"label":"Synthetic"}}]';;
attach|resume) fields=',"lease":"10000000-0000-4000-8000-000000000001"';;
observe) fields=',"lease":"10000000-0000-4000-8000-000000000001","observation":{{"revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","controls":[{{"id":"0.1","role":"AXButton","label":"Increment","actions":["press","click"]}},{{"id":"0.2","role":"AXTextField","label":"Subject","actions":["replaceText"]}}]}}';;
perform)
if [ '{mode}' = pointer ]; then
  case "$line" in *'"action":"click"'*'"controlID":"0.1"'*) ;; *) exit 1;; esac
  case "$line" in *'"authorization":"10000000-0000-4000-8000-000000000002"'*) ;; *) exit 1;; esac
fi
if [ '{mode}' = overwrite ]; then
  case "$line" in *'"action":"replaceText"'*'"controlID":"0.2"'*'"text":"New subject"'*) ;; *) exit 1;; esac
  case "$line" in *'"authorization":"10000000-0000-4000-8000-000000000002"'*) ;; *) state=refused; fields=',"code":"confirmationRequired"';; esac
fi;;
authorize)
if [ '{mode}' = pointer ]; then
  case "$line" in *'"action":"click"'*'"controlID":"0.1"'*) ;; *) exit 1;; esac
fi
authorized=$((authorized + 1))
if [ '{mode}' = stopped ] || [ '{mode}' = revision ]; then state=refused; fields=',"code":"unverified"'
elif [ '{mode}' = cold ] && [ "$authorized" -eq 1 ]; then state=refused; fields=',"code":"unverified"'
elif [ '{mode}' = cold ] && [ "$authorized" -eq 2 ]; then state=refused; fields=',"code":"busy"'
elif [ '{mode}' = denied ]; then state=refused; fields=',"code":"notAuthorized"'
elif [ '{mode}' = busy ]; then state=refused; fields=',"code":"busy"'
elif [ '{mode}' = invalid ]; then fields=',"authorization":"invalid"'
elif [ '{mode}' = custom ]; then state=refused; fields=',"code":"customRefusal"'
else fields=',"authorization":"10000000-0000-4000-8000-000000000002"'; fi;;
esac
printf '{{"id":%s,"generation":"%s","state":"%s"%s}}\n' "$id" "$generation" "$state" "$fields"
if [ '{mode}' = stopped ] && [ "$operation" = authorize ]; then printf '{{"generation":"%s","state":"stopped","lease":"10000000-0000-4000-8000-000000000001"}}\n' "$generation"; fi
done"#,
            log.display()
        ));
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(super::super::Options::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());
        let status = authority
            .request("ses_confirm", json!({"platform":"macos"}))
            .unwrap();
        let generation = text(&status, "generation");
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        assert_eq!(targets.len(), 1);
        adapter
            .approve(
                text(&request, "candidateID"),
                text(&targets[0], "id"),
                super::super::signal(),
            )
            .await
            .unwrap();
        let observation = authority.observe("ses_confirm", generation).await.unwrap();
        let action = if mode == "pointer" {
            assert_eq!(
                observation["elements"][0]["actions"],
                json!(["press", "click"])
            );
            let action = json!({"platform":"macos","type":"click","elementID":observation["elements"][0]["id"]});
            let first = authority
                .perform(
                    "ses_confirm",
                    generation,
                    1,
                    "10000000-0000-4000-8000-000000000004",
                    action.clone(),
                )
                .await;
            assert_eq!(first, refused("confirmation_required"));
            action
        } else if mode == "overwrite" {
            assert_eq!(observation["elements"][1]["actions"], json!(["setValue"]));
            assert_eq!(observation["elements"][1]["editable"], true);
            let action = json!({"platform":"macos","type":"setValue","elementID":observation["elements"][1]["id"],"text":"New subject"});
            let first = authority
                .perform(
                    "ses_confirm",
                    generation,
                    1,
                    "10000000-0000-4000-8000-000000000004",
                    action.clone(),
                )
                .await;
            assert_eq!(first, refused("confirmation_required"));
            action
        } else {
            json!({"platform":"macos","type":"press","elementID":observation["elements"][0]["id"],"destructive":true})
        };
        assert!(
            authority
                .confirmation("ses_confirm", generation, 1, action.clone())
                .unwrap()
                .is_none()
        );
        let request = native.pending()[0].clone();
        let targets = native.inventory(text(&request, "candidateID")).await;
        let approval = adapter.approve(
            text(&request, "candidateID"),
            text(&targets[0], "id"),
            super::super::signal(),
        );
        let approved = if mode == "revision" {
            let (approved, observed) =
                futures_util::future::join(approval, authority.observe("ses_confirm", generation))
                    .await;
            assert_eq!(observed.unwrap()["revision"], 2);
            approved
        } else {
            approval.await
        };
        let result = authority
            .perform(
                "ses_confirm",
                generation,
                1,
                "10000000-0000-4000-8000-000000000003",
                action,
            )
            .await;
        if approved.is_ok() {
            assert_eq!(result["outcome"], "applied");
        } else if matches!(mode, "stopped" | "revision") {
            assert_eq!(result["reason"], "stale");
        } else {
            assert_eq!(result["reason"], "confirmation_required");
        }
        authority.shutdown().await.unwrap();
        adapter.shutdown().await.unwrap();
        let operations = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
        (approved, operations)
    }
    #[compio::test]
    async fn targeted_click_requires_exact_confirmation_before_dispatch() {
        let (approved, operations) = confirm_fixture("pointer").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        assert_eq!(operations.iter().filter(|op| *op == "perform").count(), 1);
    }
    #[compio::test]
    async fn helper_requested_overwrite_keeps_the_exact_unflagged_action() {
        let (approved, operations) = confirm_fixture("overwrite").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        assert_eq!(operations.iter().filter(|op| *op == "perform").count(), 2);
    }
    #[compio::test]
    async fn confirmation_retries_only_pre_authentication_refusals() {
        let (approved, operations) = confirm_fixture("cold").await;
        assert_eq!(approved, Ok(()));
        assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 3);
    }
    #[compio::test]
    async fn confirmation_preserves_declined_and_invalid_receipts_without_retry() {
        for (mode, reason, attempts) in [
            ("denied", "notAuthorized", 1),
            ("invalid", "invalid_reply", 1),
            ("busy", "busy", 5),
            ("custom", "customRefusal", 1),
        ] {
            let (approved, operations) = confirm_fixture(mode).await;
            assert_eq!(approved, Err(ConsentError(reason.into())));
            assert_eq!(
                operations.iter().filter(|op| *op == "authorize").count(),
                attempts
            );
        }
    }
    #[compio::test]
    async fn confirmation_does_not_retry_after_lease_or_revision_changes() {
        for mode in ["stopped", "revision"] {
            let (approved, operations) = confirm_fixture(mode).await;
            assert_eq!(approved, Err(ConsentError("stale".into())));
            assert_eq!(operations.iter().filter(|op| *op == "authorize").count(), 1);
        }
    }
    fn process_alive(pid: i32) -> bool {
        unsafe { libc::kill(pid, 0) == 0 }
    }
    #[compio::test]
    async fn reuses_single_helper_across_inventory_choose_attach_and_cleans_up_abandoned_offers() {
        let log =
            std::env::temp_dir().join(format!("ycoding-interaction-reuse-{}", uuid().unwrap()));
        let executable = executable(&format!(
            r#"printf 'pid:%s\n' "$$" >> '{log}'
while IFS= read -r line; do
id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
operation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"operation":"\([^"]*\)".*/\1/p')
printf 'op:%s\n' "$operation" >> '{log}'
fields=''
case "$operation" in
inventory) fields=',"targets":[{{"target":{{"pid":4100,"started":"100:21","bundleID":"local.synthetic.Example","windowID":72}},"label":"Synthetic"}}]' ;;
choose)
  case "$line" in
  *'"sessionID":"ses_reject"'*) ;;
  *)
    selected=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"windows":\[{{"id":"\([^"]*\)".*/\1/p')
    fields=",\"selected\":\"$selected\""
    ;;
  esac ;;
attach) fields=',"lease":"10000000-0000-4000-8000-000000000001"' ;;
esac
printf '{{"id":%s,"generation":"%s","state":"ok"%s}}\n' "$id" "$generation" "$fields"
done"#,
            log = log.display()
        ));
        let read_log = || {
            let content = std::fs::read_to_string(&log).unwrap_or_default();
            let mut pids = Vec::new();
            let mut ops = Vec::new();
            for line in content.lines() {
                if let Some(pid) = line.strip_prefix("pid:") {
                    pids.push(pid.parse::<i32>().unwrap());
                } else if let Some(op) = line.strip_prefix("op:") {
                    ops.push(op.to_owned());
                }
            }
            (pids, ops)
        };
        let adapter = Adapter::new(Options {
            application: PathBuf::from("/synthetic/YCoding Interaction.app"),
            executable: executable.clone(),
            verify: Arc::new(|_, _| Box::pin(async { true })),
        });
        let authority = Authority::new(super::super::Options::default());
        let native = authority
            .register("macos", Arc::new(MacDriver(Arc::downgrade(&adapter))))
            .unwrap();
        *adapter.native.lock().unwrap() = Some(native.clone());

        let status = authority
            .request("ses_reuse", json!({"platform":"macos"}))
            .unwrap();
        let generation = text(&status, "generation");
        let request = native.pending()[0].clone();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let selected = adapter
            .choose(&request, &targets, super::super::signal())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(selected, text(&targets[0], "id"));
        adapter
            .approve(candidate, &selected, super::super::signal())
            .await
            .unwrap();
        assert_eq!(authority.status("ses_reuse")["state"], "active");
        let (pids, ops) = read_log();
        assert_eq!(pids.len(), 1);
        assert_eq!(ops, vec!["hello", "inventory", "choose", "attach"]);
        assert!(authority.stop("ses_reuse", generation));
        authority.drain().await.unwrap();
        assert!(!process_alive(pids[0]));

        authority
            .request("ses_reject", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_reject")
            .unwrap();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 2);
        let reject_pid = pids[1];
        assert!(process_alive(reject_pid));
        assert_eq!(
            adapter
                .choose(&request, &targets, super::super::signal())
                .await
                .unwrap(),
            None
        );
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 2);
        assert!(!process_alive(reject_pid));

        authority
            .request("ses_cancel", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_cancel")
            .unwrap();
        let candidate = text(&request, "candidateID");
        let targets = native.inventory(candidate).await;
        assert_eq!(targets.len(), 1);
        let selected = adapter
            .choose(&request, &targets, super::super::signal())
            .await
            .unwrap()
            .unwrap();
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 3);
        let cancel_pid = pids[2];
        assert!(process_alive(cancel_pid));
        let (cancel_tx, cancel_rx) = watch::channel(true);
        drop(cancel_tx);
        assert_eq!(
            adapter.approve(candidate, &selected, cancel_rx).await,
            Err(ConsentError("stale".into()))
        );
        assert!(!process_alive(cancel_pid));

        authority
            .request("ses_expire", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_expire")
            .unwrap();
        let expire_candidate = text(&request, "candidateID").to_owned();
        let targets = native.inventory(&expire_candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 4);
        let expire_pid = pids[3];
        assert!(process_alive(expire_pid));
        adapter
            .offers
            .lock()
            .unwrap()
            .get_mut(&expire_candidate)
            .unwrap()
            .request["expiresAt"] = json!(0);

        authority
            .request("ses_shutdown", json!({"platform":"macos"}))
            .unwrap();
        let request = native
            .pending()
            .into_iter()
            .find(|p| p["sessionID"] == "ses_shutdown")
            .unwrap();
        let shutdown_candidate = text(&request, "candidateID").to_owned();
        let targets = native.inventory(&shutdown_candidate).await;
        assert_eq!(targets.len(), 1);
        let (pids, _) = read_log();
        assert_eq!(pids.len(), 5);
        let shutdown_pid = pids[4];
        assert!(!process_alive(expire_pid));
        assert!(process_alive(shutdown_pid));

        adapter.shutdown().await.unwrap();
        assert!(!process_alive(shutdown_pid));
        authority.shutdown().await.unwrap();
        std::fs::remove_file(log).unwrap();
        std::fs::remove_file(executable).unwrap();
    }
}
