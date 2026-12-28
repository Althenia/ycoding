use std::sync::{Arc, Mutex};

use async_channel::Sender;
use futures_util::{FutureExt, pin_mut, select_biased};
use gpui::{App, Context, Div, Window, div, prelude::*, px, rgb};
use ycoding_client::account::{Account, DEFAULT_RELAY, Device, DeviceState, Error, Overview};

use super::access::Identity;
use super::{Action as HostAction, Desktop, Root, column, panels, settings_pages, view};
use crate::presentation::ShellPalette;
use crate::ui::{AtRevision, DisplayValue, Intent, Read, SystemView};

const SEARCH: &str = "account-device-search";
const NAME: &str = "account-device-name";

#[derive(Clone, Debug)]
pub(super) enum Action {
    Arrived,
    Refresh,
    Retry,
    SignIn,
    CancelSignIn,
    SignOut,
    Select(String),
    SaveName(String),
    Revoke(String),
    Forget(String),
    OpenBrowser(String),
}

pub(super) enum Outcome {
    Loaded(Result<Overview, Error>),
    SignInPage(String),
    SignedIn(Result<(), Error>),
    Changed(Result<(), Error>),
}

#[derive(Debug, Default, PartialEq, Eq)]
enum Load {
    #[default]
    Idle,
    Loading,
    SignedOut,
    SigningIn,
    Ready(Overview),
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Open(String),
    Load,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Endpoint {
    relay: String,
    this_machine: Option<String>,
    host: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Relay {
    Known(Endpoint),
    Waiting,
    Unreadable(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Gate {
    Ready,
    Waiting { ask: bool },
    Unreadable(String),
}

#[derive(Default)]
pub(super) struct State {
    machine: String,
    endpoint: Option<Endpoint>,
    asked: bool,
    scope: String,
    relay: String,
    generation: u64,
    load: Load,
    selected: Option<String>,
    confirm: Option<String>,
    notice: Option<String>,
    cancel: Option<Sender<()>>,
    inbox: Arc<Mutex<Vec<(u64, Outcome)>>>,
}

impl State {
    fn clear(&mut self) -> u64 {
        self.generation += 1;
        self.load = Load::Idle;
        self.selected = None;
        self.confirm = None;
        self.notice = None;
        self.cancel = None;
        self.generation
    }

    fn enter(&mut self, machine: &str, relay: &str) -> bool {
        let scope = format!("{relay}\n{machine}");
        if self.scope == scope {
            return false;
        }
        self.scope = scope;
        self.relay = relay.to_owned();
        self.clear();
        true
    }

    fn gate(&mut self, machine: &str, relay: Relay) -> Gate {
        if self.machine != machine {
            self.machine = machine.to_owned();
            self.endpoint = None;
            self.asked = false;
            self.scope.clear();
            self.clear();
        }
        match relay {
            Relay::Known(endpoint) => {
                self.enter(machine, &endpoint.relay);
                self.endpoint = Some(endpoint);
                Gate::Ready
            }
            _ if self.endpoint.is_some() => Gate::Ready,
            Relay::Waiting => Gate::Waiting {
                ask: !std::mem::replace(&mut self.asked, true),
            },
            Relay::Unreadable(reason) => Gate::Unreadable(reason),
        }
    }

    pub(super) fn screen_scope(
        &self,
        system: &Read<AtRevision<SystemView>>,
        revision: Option<u64>,
    ) -> Option<String> {
        let Load::Ready(overview) = &self.load else {
            return None;
        };
        let Relay::Known(endpoint) = relay_of(system, revision) else {
            return None;
        };
        let id = endpoint.this_machine.as_deref()?;
        if self.relay != endpoint.relay
            || overview.account.trim().is_empty()
            || overview.session_expires_at <= crate::management::now_ms()
            || id.trim().is_empty()
            || !overview.devices.iter().any(|device| {
                device.id == id
                    && device.state != DeviceState::Revoked
                    && device.revoked_at.is_none()
            })
        {
            return None;
        }
        Some(
            serde_json::json!([
                "v3",
                super::screen_index::sanitize_endpoint(&endpoint.relay),
                overview.account,
                id
            ])
            .to_string(),
        )
    }

    fn accept(&mut self, generation: u64, outcome: Outcome) -> Option<Effect> {
        if generation != self.generation {
            return None;
        }
        match outcome {
            Outcome::Loaded(Ok(overview)) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|id| overview.devices.iter().all(|device| &device.id != id))
                {
                    self.selected = None;
                }
                self.load = Load::Ready(overview);
            }
            Outcome::Loaded(Err(Error::SignedOut)) => {
                self.clear();
                self.load = Load::SignedOut;
            }
            Outcome::Loaded(Err(error)) => {
                self.selected = None;
                self.load = Load::Failed(error.to_string());
            }
            Outcome::SignInPage(url) => return Some(Effect::Open(url)),
            Outcome::SignedIn(Ok(())) => {
                self.clear();
                return Some(Effect::Load);
            }
            Outcome::SignedIn(Err(error)) => {
                self.cancel = None;
                self.load = Load::SignedOut;
                self.notice = Some(error.to_string());
            }
            Outcome::Changed(Ok(())) => {
                self.notice = None;
                return Some(Effect::Load);
            }
            Outcome::Changed(Err(Error::SignedOut)) => {
                self.clear();
                self.load = Load::SignedOut;
            }
            Outcome::Changed(Err(error)) => self.notice = Some(error.to_string()),
        }
        None
    }
}

fn state_label(state: DeviceState) -> &'static str {
    match state {
        DeviceState::Online => "Online",
        DeviceState::Offline => "Offline",
        DeviceState::Revoked => "Revoked",
    }
}

fn summary(device: &Device, this_machine: Option<&str>) -> String {
    let mut parts = vec![state_label(device.state).to_owned()];
    if this_machine == Some(device.id.as_str()) {
        parts.push("This machine".into());
    }
    match device.last_seen_at.filter(|seen| *seen > 0) {
        Some(seen) => parts.push(format!("Last seen {}", crate::usage::utc_timestamp(seen))),
        None if device.state != DeviceState::Online => parts.push("Never seen".into()),
        None => {}
    }
    parts.join(" · ")
}

struct MachineChoice {
    id: String,
    name: String,
    detail: &'static str,
    here: bool,
}

fn machine_choices(devices: &[Device], this_machine: Option<&str>) -> Vec<MachineChoice> {
    let mut choices: Vec<_> = devices
        .iter()
        .filter(|device| device.state != DeviceState::Revoked)
        .map(|device| {
            let here = this_machine == Some(device.id.as_str());
            MachineChoice {
                id: device.id.clone(),
                name: device.display_name().to_owned(),
                detail: if here {
                    "This Mac"
                } else {
                    state_label(device.state)
                },
                here,
            }
        })
        .collect();
    choices.sort_by_key(|choice| !choice.here);
    if !choices.first().is_some_and(|choice| choice.here) {
        choices.insert(
            0,
            MachineChoice {
                id: "this-mac".into(),
                name: "This Mac".into(),
                detail: "Desktop runs here",
                here: true,
            },
        );
    }
    choices
}

fn matching<'a>(devices: &'a [Device], query: &str) -> Vec<&'a Device> {
    let query = query.trim().to_lowercase();
    devices
        .iter()
        .filter(|device| {
            [
                device.display_name(),
                &device.name,
                &device.id,
                state_label(device.state),
            ]
            .iter()
            .any(|value| value.to_lowercase().contains(&query))
        })
        .collect()
}

fn remote_field(view: Option<&crate::ui::SystemView>, name: &str) -> Option<String> {
    let DisplayValue::Fields(status) = view?.sections.get("Remote")? else {
        return None;
    };
    let DisplayValue::Fields(device) = status.get("device")? else {
        return None;
    };
    match device.get(name)? {
        DisplayValue::Text(value) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn relay_of(system: &Read<AtRevision<SystemView>>, revision: Option<u64>) -> Relay {
    if revision.is_none() {
        return Relay::Unreadable("Connect to a backend first.".into());
    }
    if let Read::Failed(reason) = system {
        return Relay::Unreadable(view::safe_text(reason));
    }
    let Some(system) = view::visible(system, revision) else {
        return Relay::Waiting;
    };
    if system.sections.contains_key("Remote") {
        return Relay::Known(Endpoint {
            relay: remote_field(Some(system), "relayOrigin")
                .unwrap_or_else(|| DEFAULT_RELAY.into()),
            this_machine: remote_field(Some(system), "deviceID"),
            host: remote_field(Some(system), "name").unwrap_or_else(|| "this Mac".into()),
        });
    }
    if system.notices.iter().any(|name| name == "Remote") {
        return Relay::Unreadable("The backend did not report its remote access status.".into());
    }
    Relay::Waiting
}

pub(super) fn pairing_page(
    system: &Read<AtRevision<SystemView>>,
    revision: Option<u64>,
) -> Option<String> {
    match relay_of(system, revision) {
        Relay::Known(endpoint) => Some(format!(
            "{}/remote/settings#screen/67",
            endpoint.relay.trim_end_matches('/')
        )),
        _ => None,
    }
}

fn directory() -> std::path::PathBuf {
    std::env::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Library/Application Support/app.ycoding.desktop/account")
}

impl Desktop {
    fn account_run<F>(&self, work: impl FnOnce(Account, Box<dyn Fn(Outcome)>) -> F + Send + 'static)
    where
        F: Future<Output = ()> + 'static,
    {
        let generation = self.account.generation;
        let relay = self.account.relay.clone();
        let inbox = self.account.inbox.clone();
        let wake = self.sender.clone();
        #[cfg(feature = "visual-fixture")]
        if super::visual_fixture::sealed() {
            if let Ok(mut inbox) = inbox.lock() {
                let sample = super::visual_fixture::sample_account();
                inbox.push((generation, Outcome::Loaded(Ok(sample))));
            }
            let _ = wake.try_send(HostAction::Account(Action::Arrived));
            return;
        }
        std::thread::spawn(move || {
            let deliver: Box<dyn Fn(Outcome)> = Box::new(move |outcome| {
                if let Ok(mut inbox) = inbox.lock() {
                    inbox.push((generation, outcome));
                }
                let _ = wake.try_send(HostAction::Account(Action::Arrived));
            });
            match (
                compio::runtime::Runtime::new(),
                Account::new("Desktop", &relay, &directory()),
            ) {
                (Ok(runtime), Ok(account)) => runtime.block_on(work(account, deliver)),
                (_, Err(error)) => deliver(Outcome::Loaded(Err(error))),
                (Err(error), _) => deliver(Outcome::Loaded(Err(Error::Refused(error.to_string())))),
            }
        });
    }

    fn account_load(&mut self) {
        if !matches!(self.account.load, Load::Ready(_)) {
            self.account.load = Load::Loading;
        }
        self.account_run(|account, deliver| async move {
            deliver(Outcome::Loaded(account.overview().await));
        });
    }

    fn account_change(&mut self, device: String, change: Change) {
        self.account.confirm = None;
        self.account_run(move |account, deliver| async move {
            let outcome = match change {
                Change::Rename(name) => account.rename(&device, name.as_deref()).await,
                Change::Revoke => account.revoke(&device).await,
                Change::Forget => account.forget(&device).await,
            };
            deliver(Outcome::Changed(outcome));
        });
    }

    pub(super) fn read_remote_status(&mut self) -> bool {
        let Some(revision) = self.state.connection.revision() else {
            return false;
        };
        if self.state.system_busy {
            return false;
        }
        let source = self.system_source();
        self.write(Intent::ReadSystem { revision, source })
    }

    pub(super) fn account_action(&mut self, action: Action, cx: &mut Context<Root>) {
        match action {
            Action::Arrived => {
                let arrived = self
                    .account
                    .inbox
                    .lock()
                    .map(|mut inbox| std::mem::take(&mut *inbox))
                    .unwrap_or_default();
                for (generation, outcome) in arrived {
                    if generation == self.account.generation
                        && matches!(outcome, Outcome::Changed(_))
                    {
                        self.inputs.remove(NAME);
                    }
                    match self.account.accept(generation, outcome) {
                        Some(Effect::Open(url)) => cx.open_url(&url),
                        Some(Effect::Load) => self.account_load(),
                        None => {}
                    }
                }
            }
            Action::OpenBrowser(url) => cx.open_url(&url),
            Action::Retry => self.account.asked = self.read_remote_status(),
            Action::Refresh => {
                self.account.notice = None;
                self.account_load();
            }
            Action::SignIn => {
                self.account.clear();
                self.account.load = Load::SigningIn;
                let (cancel, cancelled) = async_channel::bounded::<()>(1);
                self.account.cancel = Some(cancel);
                let host = self
                    .account
                    .endpoint
                    .as_ref()
                    .map_or_else(|| "this Mac".into(), |endpoint| endpoint.host.clone());
                self.account_run(move |account, deliver| async move {
                    let sign_in = match account.begin_sign_in(&host).await {
                        Ok(sign_in) => sign_in,
                        Err(error) => return deliver(Outcome::SignedIn(Err(error))),
                    };
                    deliver(Outcome::SignInPage(sign_in.url().to_owned()));
                    let finished = sign_in.finish().fuse();
                    let cancelled = cancelled.recv().fuse();
                    pin_mut!(finished, cancelled);
                    select_biased! {
                        outcome = finished => deliver(Outcome::SignedIn(outcome)),
                        _ = cancelled => {}
                    }
                });
            }
            Action::CancelSignIn => {
                self.account.clear();
                self.account.load = Load::SignedOut;
            }
            Action::SignOut => {
                self.account.clear();
                self.account.load = Load::Loading;
                self.account_run(|account, deliver| async move {
                    match account.sign_out().await {
                        Ok(()) => deliver(Outcome::Loaded(Err(Error::SignedOut))),
                        Err(error) => deliver(Outcome::Loaded(Err(error))),
                    }
                });
            }
            Action::Select(id) => {
                self.account.selected = Some(id);
                self.account.confirm = None;
                self.account.notice = None;
                self.inputs.remove(NAME);
            }
            Action::SaveName(id) => {
                let name = self.field_text(NAME).trim().to_owned();
                self.account_change(id, Change::Rename((!name.is_empty()).then_some(name)));
            }
            Action::Revoke(id) if self.account.confirm.as_ref() == Some(&id) => {
                self.account_change(id, Change::Revoke);
            }
            Action::Forget(id) if self.account.confirm.as_ref() == Some(&id) => {
                self.account_change(id, Change::Forget);
            }
            Action::Revoke(id) | Action::Forget(id) => self.account.confirm = Some(id),
        }
        cx.notify();
    }

    fn account_button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        action: Action,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        settings_pages::pref_option_button(
            self.button(id, label, None, HostAction::Account(action)),
            palette,
        )
    }

    pub(super) fn machine_picker(&mut self, compact: bool, palette: ShellPalette) -> Div {
        let unavailable = match self.account_identity() {
            Identity::SignedIn => None,
            Identity::Loading => Some("Loading\u{2026}".to_owned()),
            Identity::SignedOut | Identity::SigningIn => {
                Some("Sign in to choose another machine.".to_owned())
            }
            Identity::Failed(reason) | Identity::Unreadable(reason) => Some(reason),
        };
        let section = column().w_full();
        if let Some(detail) = unavailable {
            return section.child(settings_pages::pref_row(
                "Other machines",
                detail,
                compact,
                palette,
                self.account_button_to_devices(palette),
            ));
        }
        let Load::Ready(overview) = &self.account.load else {
            return section;
        };
        let this_machine = self
            .account
            .endpoint
            .as_ref()
            .and_then(|endpoint| endpoint.this_machine.as_deref());
        let url = format!("{}/remote/", self.account.relay);
        machine_choices(&overview.devices, this_machine)
            .into_iter()
            .fold(section, |section, choice| {
                let control = if choice.here {
                    settings_pages::pref_value_badge(
                        "settings-machine-here",
                        "Selected",
                        palette.current_ink,
                        palette,
                    )
                    .into_any_element()
                } else {
                    self.account_button(
                        format!("settings-machine-open-{}", choice.id),
                        "Open in browser",
                        Action::OpenBrowser(url.clone()),
                        palette,
                    )
                    .into_any_element()
                };
                section.child(settings_pages::pref_row(
                    choice.name,
                    choice.detail,
                    compact,
                    palette,
                    control,
                ))
            })
    }

    fn account_button_to_devices(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        settings_pages::pref_option_button(
            self.button(
                "settings-machine-account",
                "Account & devices",
                None,
                HostAction::SettingsPage(63),
            ),
            palette,
        )
    }

    pub(super) fn account_devices(
        &mut self,
        manage: bool,
        compact: bool,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let section = self.account_section(manage, compact, window, cx, palette);
        if manage || matches!(self.account.load, Load::Ready(_)) {
            return section;
        }
        section.child(registered_devices_row(None, compact, palette))
    }

    fn account_section(
        &mut self,
        manage: bool,
        compact: bool,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let machine = format!(
            "{:?} {}",
            self.connection.mode,
            self.connection.endpoint.trim()
        );
        let relay = relay_of(&self.state.system, self.state.connection.revision());
        let generation = self.account.generation;
        let gate = self.account.gate(&machine, relay);
        if self.account.generation != generation {
            self.inputs.remove(SEARCH);
            self.inputs.remove(NAME);
        }
        let waiting = match gate {
            Gate::Ready => None,
            Gate::Waiting { ask } => {
                if ask {
                    self.account.asked = self.read_remote_status();
                }
                Some(("Account", "Loading\u{2026}".to_owned(), false))
            }
            Gate::Unreadable(reason) => Some(("Account unavailable", reason, true)),
        };
        if let Some((label, detail, retry)) = waiting {
            let control = if retry {
                self.account_button("account-retry", "Retry", Action::Retry, palette)
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            return column()
                .w_full()
                .child(settings_pages::pref_heading("Account", true, palette))
                .child(settings_pages::pref_row(
                    label, detail, compact, palette, control,
                ));
        }
        if self.account.load == Load::Idle {
            self.account_load();
        }
        let relay = self.account.relay.clone();
        let this_machine = self
            .account
            .endpoint
            .as_ref()
            .and_then(|endpoint| endpoint.this_machine.clone());
        let mut section = column()
            .w_full()
            .child(settings_pages::pref_heading(
                if manage { "Account" } else { "Personal" },
                true,
                palette,
            ))
            .child(settings_pages::pref_row(
                "Profile",
                format!("Relay {relay}"),
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "account-profile",
                    "Personal",
                    palette.secondary_ink,
                    palette,
                ),
            ));
        if let Some(notice) = &self.account.notice {
            section = section.child(
                div()
                    .py(px(8.))
                    .text_size(px(14.))
                    .text_color(rgb(palette.danger_ink))
                    .child(notice.clone()),
            );
        }
        let overview = match &self.account.load {
            Load::Ready(overview) => overview.clone(),
            Load::Idle | Load::Loading => {
                return section.child(settings_pages::pref_row(
                    "Account",
                    "Reading your account…",
                    compact,
                    palette,
                    div(),
                ));
            }
            Load::SignedOut => {
                return section.child(settings_pages::pref_row(
                    "Signed out",
                    "Sign in to see your registered devices. Everything else keeps working.",
                    compact,
                    palette,
                    self.account_button("account-sign-in", "Sign in", Action::SignIn, palette),
                ));
            }
            Load::SigningIn => {
                return section.child(settings_pages::pref_row(
                    "Waiting for the browser",
                    "Press Allow on the page that opened. It expires after 5 minutes.",
                    compact,
                    palette,
                    self.account_button("account-cancel", "Cancel", Action::CancelSignIn, palette),
                ));
            }
            Load::Failed(message) => {
                return section.child(settings_pages::pref_row(
                    "Account unavailable",
                    message.clone(),
                    compact,
                    palette,
                    div()
                        .flex()
                        .gap_2()
                        .child(self.account_button(
                            "account-refresh",
                            "Refresh",
                            Action::Refresh,
                            palette,
                        ))
                        .child(self.account_button(
                            "account-sign-out",
                            "Sign out",
                            Action::SignOut,
                            palette,
                        )),
                ));
            }
        };
        let mut signed_in = Some(settings_pages::pref_row(
            "Signed in",
            format!("Account {}", overview.account),
            compact,
            palette,
            div()
                .flex()
                .gap_2()
                .child(self.account_button("account-refresh", "Refresh", Action::Refresh, palette))
                .child(self.account_button(
                    "account-sign-out",
                    "Sign out",
                    Action::SignOut,
                    palette,
                )),
        ));
        if manage {
            section = section.children(signed_in.take());
        } else {
            section = section.child(registered_devices_row(
                Some(overview.devices.len()),
                compact,
                palette,
            ));
        }
        section = section.child(settings_pages::pref_heading(
            if manage {
                "Registered devices"
            } else {
                "Devices"
            },
            false,
            palette,
        ));
        let query = if manage {
            section = section.child(panels::field_frame(
                self.field(SEARCH, "Search devices", "", None, window, cx),
                palette,
            ));
            self.field_text(SEARCH)
        } else {
            String::new()
        };
        let devices = matching(&overview.devices, &query);
        if devices.is_empty() {
            let empty = if overview.devices.is_empty() {
                "No devices are registered to this account."
            } else {
                "No device matches this search."
            };
            section = section.child(settings_pages::pref_row(
                "No devices",
                empty,
                compact,
                palette,
                div(),
            ));
        }
        for device in devices {
            let control = if manage {
                self.account_button(
                    format!("account-device-{}", device.id),
                    format!("Details for {}", device.display_name()),
                    Action::Select(device.id.clone()),
                    palette,
                )
                .into_any_element()
            } else {
                div().into_any_element()
            };
            section = section.child(settings_pages::pref_row(
                device.display_name().to_owned(),
                summary(device, this_machine.as_deref()),
                compact,
                palette,
                control,
            ));
        }
        let selected = self
            .account
            .selected
            .as_ref()
            .and_then(|id| overview.devices.iter().find(|device| &device.id == id));
        if let Some(device) = selected.filter(|_| manage) {
            section = section.child(self.account_device_detail(
                device,
                this_machine.as_deref(),
                &relay,
                compact,
                window,
                cx,
                palette,
            ));
        }
        if !manage {
            let manage_devices = settings_pages::pref_row(
                "Manage devices",
                "Search, rename and revoke devices.",
                compact,
                palette,
                settings_pages::pref_option_button(
                    self.button(
                        "account-manage",
                        "Manage devices",
                        None,
                        HostAction::OpenScreen(109),
                    ),
                    palette,
                ),
            );
            section = section.child(settings_pages::PrefMore::new(
                "settings-account-signed-in",
                std::iter::once(manage_devices)
                    .chain(signed_in.take())
                    .map(IntoElement::into_any_element)
                    .collect(),
                palette,
            ));
        }
        section
    }

    pub(super) fn account_identity(&mut self) -> Identity {
        let machine = format!(
            "{:?} {}",
            self.connection.mode,
            self.connection.endpoint.trim()
        );
        let relay = relay_of(&self.state.system, self.state.connection.revision());
        match self.account.gate(&machine, relay) {
            Gate::Ready => {}
            Gate::Waiting { ask } => {
                if ask {
                    self.account.asked = self.read_remote_status();
                }
                return Identity::Loading;
            }
            Gate::Unreadable(reason) => return Identity::Unreadable(reason),
        }
        if self.account.load == Load::Idle {
            self.account_load();
        }
        match &self.account.load {
            Load::Idle | Load::Loading => Identity::Loading,
            Load::SignedOut => Identity::SignedOut,
            Load::SigningIn => Identity::SigningIn,
            Load::Ready(_) => Identity::SignedIn,
            Load::Failed(message) => Identity::Failed(message.clone()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn account_device_detail(
        &mut self,
        device: &Device,
        this_machine: Option<&str>,
        relay: &str,
        compact: bool,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let id = device.id.clone();
        let current = this_machine == Some(device.id.as_str());
        let confirming = self.account.confirm.as_ref() == Some(&device.id);
        let mut section = column()
            .w_full()
            .child(settings_pages::pref_heading("Device", false, palette))
            .child(settings_pages::pref_row(
                device.display_name().to_owned(),
                format!(
                    "Host {} · ID {} · Registered {}",
                    device.name,
                    device.id,
                    crate::usage::utc_timestamp(device.created_at / 1000)
                ),
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "account-device-state",
                    state_label(device.state),
                    palette.secondary_ink,
                    palette,
                ),
            ));
        if device.state == DeviceState::Revoked {
            return section.child(settings_pages::pref_row(
                "Forget this device",
                "Removes the revoked device from your account.",
                compact,
                palette,
                self.account_button(
                    "account-forget",
                    if confirming {
                        "Confirm forget"
                    } else {
                        "Forget"
                    },
                    Action::Forget(id),
                    palette,
                ),
            ));
        }
        let name = panels::field_frame(
            self.field(
                NAME,
                "Device name",
                device.display_name(),
                Some(HostAction::Account(Action::SaveName(id.clone()))),
                window,
                cx,
            ),
            palette,
        );
        section = section.child(name).child(settings_pages::pref_row(
            "Name",
            "Shown to every client of this account. Empty restores the host name.",
            compact,
            palette,
            self.account_button(
                "account-save-name",
                "Save name",
                Action::SaveName(id.clone()),
                palette,
            ),
        ));
        section = if current {
            section.child(settings_pages::pref_row(
                "This machine",
                "Desktop is using this machine.",
                compact,
                palette,
                settings_pages::pref_option_button(
                    self.button(
                        "account-pair",
                        "Machine & pairing",
                        None,
                        HostAction::SettingsPage(59),
                    ),
                    palette,
                ),
            ))
        } else {
            let url = format!("{relay}/remote/");
            section.child(settings_pages::pref_row(
                "Switch to this device",
                "Desktop runs on this machine. Open another machine in the browser.",
                compact,
                palette,
                settings_pages::pref_option_button(
                    self.button(
                        "account-switch",
                        "Open in browser",
                        None,
                        HostAction::Account(Action::OpenBrowser(url)),
                    ),
                    palette,
                ),
            ))
        };
        section.child(settings_pages::pref_row(
            "Revoke access",
            "The device is disconnected and must be paired again.",
            compact,
            palette,
            self.account_button(
                "account-revoke",
                if confirming {
                    "Confirm revoke"
                } else {
                    "Revoke"
                },
                Action::Revoke(id),
                palette,
            ),
        ))
    }
}

enum Change {
    Rename(Option<String>),
    Revoke,
    Forget,
}

fn registered_devices(count: Option<usize>) -> String {
    count.map_or_else(
        || "Device list not read".to_owned(),
        |count| count.to_string(),
    )
}

fn registered_devices_row(count: Option<usize>, compact: bool, palette: ShellPalette) -> Div {
    settings_pages::pref_row(
        "Registered devices",
        "",
        compact,
        palette,
        settings_pages::pref_value_badge(
            "account-registered-devices",
            registered_devices(count),
            palette.secondary_ink,
            palette,
        ),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_code_opens_the_relays_pairing_screen_only_once_the_relay_is_reported() {
        assert_eq!(
            pairing_page(&status("https://relay.example"), Some(1)),
            Some("https://relay.example/remote/settings#screen/67".into())
        );
        assert_eq!(pairing_page(&Read::Loading, Some(1)), None);
        assert_eq!(pairing_page(&status("https://relay.example"), None), None);
    }

    #[test]
    fn an_unloaded_device_list_is_not_reported_rather_than_zero() {
        assert_eq!(super::registered_devices(None), "Device list not read");
        assert_eq!(super::registered_devices(Some(0)), "0");
        assert_eq!(super::registered_devices(Some(2)), "2");
    }

    use super::*;

    fn device(id: &str, state: DeviceState) -> Device {
        Device {
            id: id.into(),
            name: format!("{id}.local"),
            alias: None,
            state,
            created_at: 0,
            last_seen_at: None,
            revoked_at: None,
        }
    }

    #[test]
    fn a_machine_is_dated_from_its_millisecond_sighting_or_called_never_seen() {
        let mut seen = device("dev_seen", DeviceState::Offline);
        seen.last_seen_at = Some(1_798_230_000_000);
        assert_eq!(
            summary(&seen, None),
            "Offline · Last seen 2026-12-25 20:20:00 UTC"
        );
        let never = device("dev_never", DeviceState::Offline);
        assert_eq!(summary(&never, None), "Offline · Never seen");
    }

    fn overview(account: &str) -> Overview {
        Overview {
            account: account.into(),
            session_expires_at: 0,
            devices: vec![
                device("dev_offline", DeviceState::Offline),
                device("dev_revoked", DeviceState::Revoked),
            ],
        }
    }

    fn status(relay: &str) -> Read<AtRevision<SystemView>> {
        let device = [
            ("relayOrigin", relay),
            ("deviceID", "dev_here"),
            ("name", "Studio"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), DisplayValue::Text(value.to_owned())))
        .collect();
        Read::Ready(AtRevision {
            revision: 1,
            value: SystemView {
                source: crate::ui::ModelSource::Directory(None),
                sections: [(
                    "Remote".to_owned(),
                    DisplayValue::Fields(
                        [("device".to_owned(), DisplayValue::Fields(device))].into(),
                    ),
                )]
                .into(),
                notices: Vec::new(),
                pairing: None,
                dots_attachment: None,
                dots_consent_binding: None,
            },
        })
    }

    #[test]
    fn review_progress_requires_the_signed_in_owner_and_this_registered_machine() {
        let mut account = State::default();
        let system = status("https://relay.example");
        account.gate("own", relay_of(&system, Some(1)));
        assert!(account.screen_scope(&system, Some(1)).is_none());
        let mut first = overview("one");
        first.session_expires_at = u64::MAX;
        first.devices.push(device("dev_here", DeviceState::Online));
        account.accept(account.generation, Outcome::Loaded(Ok(first.clone())));
        let key = account.screen_scope(&system, Some(1)).unwrap();
        assert!(account.screen_scope(&system, Some(2)).is_none());
        assert!(
            account
                .screen_scope(&status("https://other.example"), Some(1))
                .is_none()
        );
        first.session_expires_at = 1;
        account.accept(account.generation, Outcome::Loaded(Ok(first.clone())));
        assert!(account.screen_scope(&system, Some(1)).is_none());
        first.session_expires_at = u64::MAX;
        first.account = "two".into();
        account.accept(account.generation, Outcome::Loaded(Ok(first.clone())));
        assert_ne!(account.screen_scope(&system, Some(1)).unwrap(), key);
        first.devices.clear();
        first.devices.push(device("dev_here", DeviceState::Revoked));
        account.accept(account.generation, Outcome::Loaded(Ok(first)));
        assert!(account.screen_scope(&system, Some(1)).is_none());
        account.accept(account.generation, Outcome::Loaded(Err(Error::SignedOut)));
        assert!(account.screen_scope(&system, Some(1)).is_none());
    }

    #[test]
    fn sign_in_waits_for_the_relay_this_machine_uses() {
        let mut state = State::default();
        let unread = || relay_of(&Read::Unavailable, Some(1));
        assert_eq!(state.gate("own", unread()), Gate::Waiting { ask: true });
        assert_eq!(state.gate("own", unread()), Gate::Waiting { ask: false });
        assert_eq!(state.load, Load::Idle);
        assert_eq!(
            state.gate("own", relay_of(&Read::Failed("no answer".into()), Some(1))),
            Gate::Unreadable("no answer".into())
        );
        let known = status("https://relay.self.test");
        assert_eq!(state.gate("own", relay_of(&known, Some(1))), Gate::Ready);
        assert_eq!(state.relay, "https://relay.self.test");
        assert_eq!(state.gate("own", unread()), Gate::Ready);
        assert_eq!(state.gate("other", unread()), Gate::Waiting { ask: true });
        assert_eq!(state.load, Load::Idle);
    }

    #[test]
    fn a_scope_change_clears_the_list_and_drops_the_late_reply() {
        let mut state = State::default();
        assert!(state.enter("first machine", "https://relay.test"));
        let first = state.generation;
        assert_eq!(
            state.accept(first, Outcome::Loaded(Ok(overview("one")))),
            None
        );
        assert_eq!(state.load, Load::Ready(overview("one")));
        state.selected = Some("dev_offline".into());
        assert!(!state.enter("first machine", "https://relay.test"));

        assert!(state.enter("second machine", "https://relay.test"));
        assert_eq!(state.load, Load::Idle);
        assert_eq!(state.selected, None);
        assert_eq!(
            state.accept(first, Outcome::Loaded(Ok(overview("one")))),
            None
        );
        assert_eq!(state.load, Load::Idle);

        let second = state.generation;
        state.accept(second, Outcome::Loaded(Ok(overview("two"))));
        state.accept(second, Outcome::Loaded(Err(Error::SignedOut)));
        assert_eq!(state.load, Load::SignedOut);
        assert_eq!(
            state.accept(second, Outcome::Loaded(Ok(overview("two")))),
            None
        );
        assert_eq!(state.load, Load::SignedOut);
    }

    #[test]
    fn this_mac_stays_here_and_every_other_usable_machine_opens_in_the_browser() {
        let mut devices = overview("one").devices;
        devices.push(device("dev_here", DeviceState::Online));
        let listed = |this: Option<&str>| {
            machine_choices(&devices, this)
                .into_iter()
                .map(|choice| (choice.name, choice.here))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            listed(Some("dev_here")),
            [
                ("dev_here.local".to_owned(), true),
                ("dev_offline.local".to_owned(), false)
            ]
        );
        assert_eq!(
            listed(None),
            [
                ("This Mac".to_owned(), true),
                ("dev_offline.local".to_owned(), false),
                ("dev_here.local".to_owned(), false)
            ]
        );
    }

    #[test]
    fn offline_and_revoked_devices_are_named_and_searchable() {
        let devices = overview("one").devices;
        assert_eq!(
            summary(&devices[0], Some("dev_offline")),
            "Offline · This machine · Never seen"
        );
        assert_eq!(summary(&devices[1], None), "Revoked · Never seen");
        assert_eq!(matching(&devices, "revoked"), vec![&devices[1]]);
        assert!(matching(&devices, "studio").is_empty());
    }
}
