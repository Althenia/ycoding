use super::*;
use crate::{
    gpui_input::SecureInput,
    management::{
        CUSTOM_PROVIDER_LABEL, CredentialDefault, property, provider_matches, provider_registry,
        rows, service_allows, text,
    },
    ui::{AttemptAction, CredentialAction, DisplayValue, McpAction, McpSetup, ServiceChange},
};

#[derive(Clone)]
pub(super) enum Form {
    Provider(String),
    CustomProviders,
    SelectInput(String, String),
    ConnectKey(String),
    Authorize {
        integration: String,
        method: String,
        oauth: bool,
        inputs: Vec<(String, String)>,
    },
    Attempt(String, AttemptAction),
    OpenAuthorization,
    DismissAuthorization(String),
    Credential(String, CredentialAction),
    WellKnown,
    Mcp(String, McpAction),
    McpMode(bool),
    McpDisabled(bool),
    AddMcp,
}

#[derive(Default)]
pub(super) struct Editor {
    provider: Option<String>,
    custom_providers: bool,
    choices: std::collections::BTreeMap<String, String>,
    secure: Option<(String, SecureInput)>,
    remote_mcp: bool,
    disabled_mcp: bool,
    next_poll: Option<std::time::Instant>,
}

fn optional(text: String) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn active_authorization(attempt: &ui::ServiceAttempt) -> bool {
    text(&attempt.details, "status") == Some("pending")
}

impl Desktop {
    pub(super) fn reset_service_form(&mut self) {
        self.services = Editor::default();
        self.inputs
            .retain(|field, _| !field.starts_with("service-"));
    }

    fn pending_authorization(&self) -> Option<(u64, &ui::ServiceAttempt)> {
        if self.system != Some(management::Tab::Providers)
            || self.state.system_busy
            || self.dialog
            || self.state.service_review_required
        {
            return None;
        }
        let attempt = self
            .state
            .service_attempt
            .as_ref()
            .filter(|attempt| active_authorization(attempt))?;
        let revision = self.state.connection.revision()?;
        self.system_current(revision, &self.system_source())
            .then_some((revision, attempt))
    }

    pub(super) fn service_delay(&self) -> Option<Duration> {
        self.pending_authorization()?;
        Some(self.services.next_poll.map_or(Duration::ZERO, |next| {
            next.saturating_duration_since(std::time::Instant::now())
        }))
    }

    pub(super) fn service_tick(&mut self) {
        let Some((revision, attempt)) = self.pending_authorization() else {
            if self
                .state
                .service_attempt
                .as_ref()
                .is_none_or(|attempt| !active_authorization(attempt))
            {
                self.services.next_poll = None;
            }
            return;
        };
        let now = std::time::Instant::now();
        if self.services.next_poll.is_none_or(|next| now >= next) {
            let id = attempt.id.clone();
            self.services.next_poll = Some(now + Duration::from_secs(2));
            self.write(Intent::ChangeService {
                revision,
                source: self.system_source(),
                change: ServiceChange::Attempt {
                    id,
                    action: AttemptAction::Refresh,
                    code: None,
                },
            });
        }
    }

    pub(super) fn handle_service_form(
        &mut self,
        form: Form,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let change = match form {
            Form::Provider(id) => {
                self.inputs.retain(|key, _| {
                    !key.starts_with("service-") || key == "service-provider-search"
                });
                self.services.choices.clear();
                self.services.secure = None;
                self.services.custom_providers = !management::is_builtin_provider(&id);
                self.management_console.selected_provider = Some(id.clone());
                self.services.provider = Some(id);
                return;
            }
            Form::CustomProviders => {
                self.inputs.retain(|key, _| {
                    !key.starts_with("service-") || key == "service-provider-search"
                });
                self.services.choices.clear();
                self.services.secure = None;
                self.services.provider = None;
                self.services.custom_providers = true;
                return;
            }
            Form::SelectInput(key, value) => {
                self.services.choices.insert(key, value);
                return;
            }
            Form::McpMode(remote) => {
                self.services.remote_mcp = remote;
                return;
            }
            Form::McpDisabled(disabled) => {
                self.services.disabled_mcp = disabled;
                return;
            }
            Form::OpenAuthorization => {
                if let Some(url) = self
                    .state
                    .service_attempt
                    .as_ref()
                    .filter(|attempt| active_authorization(attempt))
                    .and_then(|attempt| text(&attempt.details, "url"))
                    .and_then(|url| url::Url::parse(url).ok())
                    .filter(|url| {
                        matches!(url.scheme(), "https" | "http")
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
                {
                    cx.open_url(url.as_str());
                }
                return;
            }
            Form::DismissAuthorization(id) => {
                let Some(revision) = self.state.connection.revision() else {
                    return;
                };
                let source = self.system_source();
                let change = ServiceChange::DismissAttempt(id);
                if self.service_change_current(revision, &source, &change) {
                    self.write(Intent::ChangeService {
                        revision,
                        source,
                        change,
                    });
                }
                return;
            }
            Form::ConnectKey(integration) => {
                let Some((_, field)) = self
                    .services
                    .secure
                    .as_ref()
                    .filter(|(id, _)| *id == format!("key-{integration}"))
                else {
                    return;
                };
                let key = field.take();
                if key.trim().is_empty() {
                    field.focus(window, cx);
                    self.notice = Some("Enter an API key.".into());
                    return;
                }
                ServiceChange::Key {
                    integration,
                    key,
                    label: optional(self.field_text("service-profile")),
                }
            }
            Form::Authorize {
                integration,
                method,
                oauth,
                inputs,
            } => {
                self.services.next_poll = None;
                ServiceChange::Authorize {
                    integration,
                    method,
                    oauth,
                    label: optional(self.field_text("service-profile")),
                    inputs: inputs
                        .into_iter()
                        .map(|(key, field)| {
                            let value = self
                                .services
                                .choices
                                .get(&field)
                                .cloned()
                                .unwrap_or_else(|| self.field_text(&field));
                            (key, value)
                        })
                        .collect(),
                }
            }
            Form::Attempt(id, action) => {
                let code = if action == AttemptAction::Complete {
                    self.services
                        .secure
                        .as_ref()
                        .filter(|(key, _)| *key == format!("code-{id}"))
                        .and_then(|(_, field)| optional(field.take()))
                } else {
                    None
                };
                if action == AttemptAction::Complete
                    && code.is_none()
                    && self.state.service_attempt.as_ref().is_some_and(|attempt| {
                        matches!(
                            property(&attempt.details, "manualCode"),
                            Some(DisplayValue::Flag(true))
                        )
                    })
                {
                    self.notice = Some("Enter the authorization code.".into());
                    return;
                }
                ServiceChange::Attempt { id, action, code }
            }
            Form::Credential(id, action) => {
                let label = if action == CredentialAction::Rename {
                    let value = optional(self.field_text(&format!("service-label-{id}")));
                    if value.is_none() {
                        self.notice = Some("Enter a profile label.".into());
                        return;
                    }
                    value
                } else {
                    None
                };
                ServiceChange::Credential { id, action, label }
            }
            Form::WellKnown => {
                let url = self.field_text("service-well-known");
                let Ok(url) = crate::folders::https_url(url.trim()) else {
                    self.focus_field("service-well-known", window, cx);
                    self.notice = Some("Use an HTTPS integration URL without credentials.".into());
                    return;
                };
                ServiceChange::WellKnown(url.to_string())
            }
            Form::Mcp(name, action) => ServiceChange::Mcp { name, action },
            Form::AddMcp => {
                let Some(name) = optional(self.field_text("service-mcp-name")) else {
                    self.notice = Some("Enter a server name.".into());
                    return;
                };
                let configuration = if self.services.remote_mcp {
                    let Some(url) = optional(self.field_text("service-mcp-url")) else {
                        self.notice = Some("Enter an HTTPS server URL.".into());
                        return;
                    };
                    McpSetup::Remote { url }
                } else {
                    let command = serde_json::from_str::<Vec<String>>(
                        &self.field_text("service-mcp-command"),
                    )
                    .ok()
                    .filter(|command| command.first().is_some_and(|part| !part.trim().is_empty()));
                    let Some(command) = command else {
                        self.notice =
                            Some("Enter a JSON array with a program and its arguments.".into());
                        return;
                    };
                    McpSetup::Local {
                        command,
                        directory: optional(self.field_text("service-mcp-directory")),
                    }
                };
                ServiceChange::McpAdd {
                    name,
                    configuration,
                    disabled: self.services.disabled_mcp,
                }
            }
        };
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let source = self.system_source();
        if !self.service_change_current(revision, &source, &change) {
            self.notice = Some("Refresh the current service inventory before changing it.".into());
            return;
        }
        if matches!(
            change,
            ServiceChange::Attempt {
                action: AttemptAction::Refresh,
                ..
            }
        ) {
            self.write(Intent::ChangeService {
                revision,
                source,
                change,
            });
            return;
        }
        let message = match &change {
            ServiceChange::Key { .. } => "Connect the API key to the selected provider?",
            ServiceChange::Authorize { .. } => "Start authorization for the selected provider?",
            ServiceChange::Attempt {
                action: AttemptAction::Complete,
                ..
            } => "Complete this provider authorization?",
            ServiceChange::Attempt { .. } => "Cancel this provider authorization?",
            ServiceChange::DismissAttempt(_) => return,
            ServiceChange::WellKnown(_) => "Add this published integration?",
            ServiceChange::Credential {
                action: CredentialAction::Remove,
                ..
            } => "Remove the selected provider profile?",
            ServiceChange::Credential { .. } => "Change the selected provider profile?",
            ServiceChange::Mcp {
                action: McpAction::Remove,
                ..
            } => "Remove the selected MCP server?",
            ServiceChange::Mcp { .. } => "Change the selected MCP server connection?",
            ServiceChange::McpAdd { .. } => "Add this MCP server configuration?",
        };
        let removal = match &change {
            ServiceChange::Credential {
                id,
                action: CredentialAction::Remove,
                ..
            } => view::visible(&self.state.system, Some(revision))
                .map(|system| credential_removal_message(system, id)),
            _ => None,
        };
        let message = removal.as_deref().unwrap_or(message);
        let retained_focus = match &change {
            ServiceChange::Key { .. } => Some("service-profile"),
            ServiceChange::WellKnown(_) => Some("service-well-known"),
            _ => None,
        };
        self.prompt(
            "Confirm service action",
            message,
            &["Cancel", "Confirm"],
            window,
            cx,
            move |root, window, cx| {
                if root.service_change_current(revision, &source, &change) {
                    if let Some(field) = retained_focus {
                        root.focus_field(field, window, cx);
                    }
                    root.write(Intent::ChangeService {
                        revision,
                        source,
                        change,
                    });
                }
            },
        );
    }

    fn service_change_current(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        change: &ServiceChange,
    ) -> bool {
        self.system_current(revision, source)
            && !self.state.service_review_required
            && self.system.and_then(management::Tab::service) == Some(change.service())
            && view::visible(&self.state.system, Some(revision)).is_some_and(|system| {
                service_allows(system, self.state.service_attempt.as_ref(), change)
            })
    }

    /// A service action as accent text with no frame or fill.
    pub(super) fn service_button(
        &self,
        id: &str,
        label: &str,
        form: Form,
        enabled: bool,
        palette: presentation::ShellPalette,
    ) -> AnyElement {
        if enabled {
            let destructive = matches!(
                form,
                Form::Credential(_, CredentialAction::Remove) | Form::Mcp(_, McpAction::Remove)
            );
            shell::text_action(
                self.button(id, label, None, Action::ServiceForm(form)),
                palette,
            )
            .when(destructive, |button| {
                button.text_color(rgb(palette.danger_ink))
            })
            .into_any_element()
        } else {
            div()
                .text_color(rgb(palette.tertiary_ink))
                .child(disabled(label))
                .into_any_element()
        }
    }

    fn secure_field(
        &mut self,
        id: &str,
        label: &str,
        enabled: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if self
            .services
            .secure
            .as_ref()
            .is_none_or(|(key, _)| key != id)
        {
            match SecureInput::new(window, cx, label) {
                Ok(field) => self.services.secure = Some((id.into(), field)),
                Err(_) => {
                    self.services.secure = None;
                    return div()
                        .id("secure-field-unavailable")
                        .role(Role::Alert)
                        .child("The protected field is unavailable.")
                        .into_any_element();
                }
            }
        }
        let Some((_, field)) = &self.services.secure else {
            return div().into_any_element();
        };
        field.set_enabled(enabled);
        div()
            .h(px(29.))
            .w_full()
            .when(self.appearance_dialog.is_none(), |input| {
                input.child(field.view())
            })
            .into_any_element()
    }

    pub(super) fn provider_forms(
        &mut self,
        system: Option<&ui::SystemView>,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let palette = self.window_palette(window);
        let search = column()
            .flex_1()
            .child(panels::caps("Search providers", palette))
            .child(
                panels::field_frame(
                    self.field(
                        "service-provider-search",
                        "Search providers",
                        "",
                        None,
                        window,
                        cx,
                    ),
                    palette,
                )
                .max_w_full()
                .scene_probe("provider-search"),
            );
        let refresh = self.provider_refresh(palette);
        let header = div()
            .flex()
            .items_end()
            .gap_3()
            .child(search)
            .child(div().flex_none().child(refresh));
        let result = column().child(header);
        let Some(system) = system else { return result };
        if let Some(panel) = self.provider_authorization(window, cx) {
            return result.child(panel);
        }

        let query = self.field_text("service-provider-search").to_lowercase();
        let (built_in, custom) = provider_registry(system);
        let provider = self.services.provider.clone();
        let registry = provider_registry_panel(
            &built_in,
            &custom,
            &query,
            provider.as_deref(),
            self.services.custom_providers,
            &self.sender,
            palette,
        );
        let panel = self.provider_detail(system, provider.as_deref(), true, window, cx);
        result.child(provider_layout(registry, panel, palette))
    }

    pub(super) fn provider_connect(
        &mut self,
        system: Option<&ui::SystemView>,
        listed: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Div> {
        if let Some(panel) = self.provider_authorization(window, cx) {
            return Some(panel);
        }
        let system = system?;
        let endpoint_chosen = self.services.custom_providers && self.services.provider.is_none();
        let (built_in, custom) = provider_registry(system);
        let listed = listed
            .filter(|_| !endpoint_chosen)
            .filter(|id| selected_provider(&built_in, &custom, Some(id)).is_some());
        if listed.is_none() && !endpoint_chosen {
            return None;
        }
        let palette = self.window_palette(window);
        let panel = self.provider_detail(system, listed, false, window, cx);
        Some(shell::paper(panel, palette).gap_2().p(px(28.)))
    }

    pub(super) fn provider_refresh(&self, palette: presentation::ShellPalette) -> AnyElement {
        if self.state.system_busy {
            disabled("Refresh providers").into_any_element()
        } else {
            self.icon_button(
                "refresh-providers",
                "Refresh providers",
                super::icons::Icon::Refresh,
                palette,
                Action::RefreshSystem(management::Tab::Providers),
            )
            .into_any_element()
        }
    }

    fn provider_authorization(&mut self, window: &mut Window, cx: &mut App) -> Option<Div> {
        let enabled = !self.state.system_busy && !self.state.service_review_required;
        let palette = self.window_palette(window);
        let attempt = self.state.service_attempt.clone()?;
        let active = active_authorization(&attempt);
        let mut panel = shell::paper(column().min_w_0(), palette)
            .p_6()
            .child(panels::page_head(
                "Providers · Authorization",
                "Provider authorization",
                palette,
            ));
        for key in ["status", "instructions", "message"] {
            if let Some(value) = text(&attempt.details, key) {
                panel = panel.child(view::safe_text(value));
            }
        }
        let expires =
            property(&attempt.details, "time").and_then(|time| match property(time, "expires") {
                Some(DisplayValue::Number(expires)) => Some(*expires),
                _ => None,
            });
        if let Some(line) = authorization_expiry(expires, shell::now_ms(), local_hour_minute) {
            panel = panel.child(line);
        }
        if active && text(&attempt.details, "url").is_some() {
            panel = panel.child(self.service_button(
                "auth-open",
                "Open authorization link",
                Form::OpenAuthorization,
                enabled,
                palette,
            ));
        }
        if active && attempt.oauth {
            if matches!(
                property(&attempt.details, "manualCode"),
                Some(DisplayValue::Flag(true))
            ) {
                panel = panel.child("Authorization code").child(self.secure_field(
                    &format!("code-{}", attempt.id),
                    "Authorization code",
                    enabled,
                    window,
                    cx,
                ));
            }
            panel = panel.child(self.service_button(
                "auth-complete",
                "Complete authorization",
                Form::Attempt(attempt.id.clone(), AttemptAction::Complete),
                enabled,
                palette,
            ));
        }
        if !active {
            return Some(panel.child(self.service_button(
                "auth-dismiss",
                "Dismiss authorization",
                Form::DismissAuthorization(attempt.id),
                enabled,
                palette,
            )));
        }
        Some(
            panel
                .child(self.service_button(
                    "auth-refresh",
                    "Refresh authorization",
                    Form::Attempt(attempt.id.clone(), AttemptAction::Refresh),
                    enabled,
                    palette,
                ))
                .child(self.service_button(
                    "auth-cancel",
                    "Cancel authorization",
                    Form::Attempt(attempt.id, AttemptAction::Cancel),
                    enabled,
                    palette,
                )),
        )
    }

    fn provider_detail(
        &mut self,
        system: &ui::SystemView,
        provider: Option<&str>,
        own_registry: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let enabled = !self.state.system_busy && !self.state.service_review_required;
        let palette = self.window_palette(window);
        let query = self.field_text("service-provider-search").to_lowercase();
        let (built_in, custom) = provider_registry(system);
        let matches_custom_label = custom_label_matches(&query);
        let endpoint = match provider {
            Some(id) if !own_registry => !management::is_builtin_provider(id),
            _ => self.services.custom_providers,
        };
        let mut panel = column().min_w_0();
        let selected = selected_provider(&built_in, &custom, provider);
        if selected.is_none() {
            self.services.secure = None;
        }
        if endpoint {
            panel = panel.child(title(CUSTOM_PROVIDER_LABEL))
                .child("Add an endpoint with the terminal’s /connect command or in YCoding configuration on the backend machine. Refresh providers to manage its profiles here.");
            for row in custom.iter().filter(|row| {
                own_registry && (matches_custom_label || provider_matches(row.name, row.id, &query))
            }) {
                panel = panel.child(provider_row(
                    row,
                    self.services.provider.as_deref(),
                    &self.sender,
                    palette,
                ));
            }
        }
        if let Some(entry) = selected {
            let id = entry.id;
            let row = entry.value;
            let connected = !rows(property(row, "connections")).is_empty();
            if own_registry {
                panel = panel.child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_3()
                        .pb_4()
                        .mb_2()
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .child(
                            column()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(crate::presentation::tokens::LABEL.size))
                                        .text_color(rgb(palette.tertiary_ink))
                                        .child("PROVIDER DETAIL"),
                                )
                                .child(
                                    div()
                                        .font_family(crate::fonts::SANS_FAMILY)
                                        .text_size(px(26.))
                                        .line_height(px(34.))
                                        .text_color(rgb(palette.ink))
                                        .child(view::safe_text(entry.name)),
                                ),
                        )
                        .child(connection_state(connected, palette)),
                );
            }
            panel = panel
                .child("New profile label (optional)")
                .child(self.field("service-profile", "New profile label", "", None, window, cx));
            for (index, method) in rows(property(row, "methods")).iter().enumerate() {
                let Some(kind) = text(method, "type") else {
                    continue;
                };
                let label = text(method, "label").unwrap_or(kind);
                match kind {
                    "key" => {
                        panel = panel
                            .child(view::safe_text(label))
                            .child(self.secure_field(
                                &format!("key-{id}"),
                                "API key",
                                enabled,
                                window,
                                cx,
                            ))
                            .child(self.service_button(
                                "provider-key",
                                "Connect API key",
                                Form::ConnectKey(id.into()),
                                enabled,
                                palette,
                            ));
                    }
                    "oauth" | "command" => {
                        let Some(method_id) = text(method, "id") else {
                            continue;
                        };
                        let mut inputs = Vec::new();
                        for prompt in rows(property(method, "prompts")) {
                            let Some(key) = text(prompt, "key") else {
                                continue;
                            };
                            let field = format!("service-prompt-{id}-{method_id}-{key}");
                            let current = |key: &str| {
                                let field = format!("service-prompt-{id}-{method_id}-{key}");
                                self.services
                                    .choices
                                    .get(&field)
                                    .cloned()
                                    .unwrap_or_else(|| self.field_text(&field))
                            };
                            if let Some(condition) = property(prompt, "when")
                                && let (Some(target), Some(expected)) =
                                    (text(condition, "key"), text(condition, "value"))
                                && (current(target) == expected)
                                    != (text(condition, "op") == Some("eq"))
                            {
                                continue;
                            }
                            let label = text(prompt, "message").unwrap_or(key);
                            panel = panel.child(view::safe_text(label));
                            let options = rows(property(prompt, "options"));
                            if options.is_empty() {
                                panel = panel.child(panels::field_frame(
                                    self.field(&field, label, "", None, window, cx),
                                    palette,
                                ));
                            } else {
                                for (index, option) in options.iter().enumerate() {
                                    let Some(value) = text(option, "value") else {
                                        continue;
                                    };
                                    let active = current(key) == value;
                                    panel = panel.child(panels::choice(
                                        self.button(
                                            format!("{field}-{index}"),
                                            view::safe_text(text(option, "label").unwrap_or(value)),
                                            Some(active),
                                            Action::ServiceForm(Form::SelectInput(
                                                field.clone(),
                                                value.into(),
                                            )),
                                        ),
                                        active,
                                        palette,
                                    ));
                                }
                            }
                            inputs.push((key.into(), field));
                        }
                        panel = panel.child(self.service_button(
                            &format!("provider-authorize-{index}"),
                            &view::safe_text(label),
                            Form::Authorize {
                                integration: id.into(),
                                method: method_id.into(),
                                oauth: kind == "oauth",
                                inputs,
                            },
                            enabled,
                            palette,
                        ));
                    }
                    "env" => {
                        if let Some(names) = property(method, "names") {
                            panel = panel.child(format!("Environment · {}", view::display(names)));
                        }
                    }
                    _ => {}
                }
            }
            for connection in rows(property(row, "connections")) {
                let Some(credential) = text(connection, "id")
                    .filter(|_| text(connection, "type") == Some("credential"))
                else {
                    continue;
                };
                let label = text(connection, "label").unwrap_or("Provider credential");
                let status = CredentialDefault::from_row(connection);
                panel = panel
                    .child(title(&view::safe_text(label)))
                    .child(status.label())
                    .child(self.field(
                        &format!("service-label-{credential}"),
                        "Rename profile",
                        label,
                        None,
                        window,
                        cx,
                    ));
                for (name, action, allowed) in [
                    (
                        "Set default",
                        CredentialAction::Activate,
                        status.can_set_default(),
                    ),
                    ("Rename", CredentialAction::Rename, true),
                    (
                        "Refresh credential",
                        CredentialAction::Refresh,
                        text(connection, "kind") == Some("oauth"),
                    ),
                    ("Remove", CredentialAction::Remove, true),
                ] {
                    if allowed {
                        panel = panel.child(self.service_button(
                            &format!("credential-{credential}-{name}"),
                            name,
                            Form::Credential(credential.into(), action),
                            enabled,
                            palette,
                        ));
                    }
                }
            }
        } else if own_registry && !endpoint {
            panel = panel.child("Choose a provider to view connection methods.");
        }
        if endpoint {
            panel = panel.child(
                column()
                    .gap_2()
                    .p_3()
                    .child(title("Add published integration"))
                    .child(self.field(
                        "service-well-known",
                        "HTTPS integration URL",
                        "",
                        Some(Action::ServiceForm(Form::WellKnown)),
                        window,
                        cx,
                    ))
                    .child(self.service_button(
                        "integration-add",
                        "Add integration",
                        Form::WellKnown,
                        enabled,
                        palette,
                    )),
            );
        }
        panel
    }

    pub(super) fn window_palette(&self, window: &Window) -> presentation::ShellPalette {
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.appearance.palette(dark)
    }

    pub(super) fn mcp_forms(
        &mut self,
        system: &ui::SystemView,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let enabled = !self.state.system_busy && !self.state.service_review_required;
        let palette = self.window_palette(window);
        let label = |text: &str| {
            div()
                .pt_2()
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .text_color(rgb(palette.tertiary_ink))
                .child(text.to_uppercase())
        };
        let boxed = |field: AnyElement| {
            div()
                .min_h(px(36.))
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(palette.field_edge))
                .bg(rgb(palette.recess))
                .child(div().flex_1().min_w_0().child(field))
        };
        let toggle = |button: gpui::Stateful<Div>, active: bool| {
            button
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .font_weight(if active {
                    gpui::FontWeight::BOLD
                } else {
                    gpui::FontWeight::NORMAL
                })
                .text_color(rgb(if active {
                    palette.accent_graphic
                } else {
                    palette.secondary_ink
                }))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        };
        let servers = rows(system.sections.get("MCP servers"));
        let mut list = shell::paper(column(), palette)
            .w(gpui::relative(0.36))
            .flex_none()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(20.))
                    .py(px(12.))
                    .text_size(px(crate::presentation::tokens::LABEL.size))
                    .text_color(rgb(palette.tertiary_ink))
                    .child("CONFIGURED")
                    .child(match servers.len() {
                        1 => "1 server".to_owned(),
                        count => format!("{count} servers"),
                    }),
            );
        if servers.is_empty() {
            list = list.child(
                div()
                    .px(px(20.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .text_color(rgb(palette.secondary_ink))
                    .child("No servers reported."),
            );
        }
        for server in servers {
            let Some(name) = text(server, "name") else {
                continue;
            };
            let status = text(server, "status").unwrap_or("No status from the runtime");
            let (ink, dot) = match status.to_ascii_lowercase().as_str() {
                "connected" => (palette.success_ink, palette.success_graphic),
                "failed" | "error" | "needs_auth" | "needs_client_registration" => {
                    (palette.danger_ink, palette.danger_graphic)
                }
                _ => (palette.secondary_ink, palette.tertiary_ink),
            };
            let mut actions = div().flex().flex_wrap().items_center().gap_3().ml(px(-8.));
            for (label, action) in [
                ("Connect", McpAction::Connect),
                ("Disconnect", McpAction::Disconnect),
                ("Remove", McpAction::Remove),
            ] {
                actions = actions.child(self.service_button(
                    &format!("mcp-{name}-{label}"),
                    label,
                    Form::Mcp(name.into(), action),
                    enabled,
                    palette,
                ));
            }
            list = list.child(
                column()
                    .gap_1()
                    .px(px(20.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(15.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child(view::safe_text(name)),
                            )
                            .child(shell::state_mark(view::safe_text(status), ink, dot)),
                    )
                    .when_some(text(server, "error"), |row, error| {
                        row.child(
                            div()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(12.))
                                .text_color(rgb(palette.danger_ink))
                                .child(view::safe_text(error)),
                        )
                    })
                    .child(actions),
            );
        }
        let mut add = shell::paper(column(), palette)
            .flex_1()
            .min_w_0()
            .gap_2()
            .p(px(28.))
            .child(
                div()
                    .font_family(crate::fonts::SANS_FAMILY)
                    .text_size(px(24.))
                    .line_height(px(32.))
                    .text_color(rgb(palette.ink))
                    .child("Add MCP server"),
            )
            .child(label("Server name"))
            .child(boxed(self.field(
                "service-mcp-name",
                "MCP server name",
                "",
                None,
                window,
                cx,
            )))
            .child(label("Transport"))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .ml(px(-8.))
                    .child(toggle(
                        self.button(
                            "mcp-local",
                            "Local command",
                            Some(!self.services.remote_mcp),
                            Action::ServiceForm(Form::McpMode(false)),
                        ),
                        !self.services.remote_mcp,
                    ))
                    .child(toggle(
                        self.button(
                            "mcp-remote",
                            "Remote HTTPS",
                            Some(self.services.remote_mcp),
                            Action::ServiceForm(Form::McpMode(true)),
                        ),
                        self.services.remote_mcp,
                    )),
            );
        if self.services.remote_mcp {
            add = add.child(label("Server URL")).child(boxed(self.field(
                "service-mcp-url",
                "MCP server URL",
                "",
                None,
                window,
                cx,
            )));
        } else {
            add = add
                .child(label("Program and arguments (JSON array)"))
                .child(boxed(self.field(
                    "service-mcp-command",
                    "MCP command and arguments",
                    "",
                    None,
                    window,
                    cx,
                )))
                .child(label("Working directory (optional)"))
                .child(boxed(self.field(
                    "service-mcp-directory",
                    "MCP working directory",
                    "",
                    None,
                    window,
                    cx,
                )));
        }
        let add = add.child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_4()
                .pt_3()
                .mt_2()
                .border_t_1()
                .border_color(rgb(palette.divider))
                .child(toggle(
                    self.button(
                        "mcp-disabled",
                        "Start disabled",
                        Some(self.services.disabled_mcp),
                        Action::ServiceForm(Form::McpDisabled(!self.services.disabled_mcp)),
                    ),
                    self.services.disabled_mcp,
                ))
                .child(self.service_button(
                    "mcp-add",
                    "Add MCP server",
                    Form::AddMcp,
                    enabled,
                    palette,
                )),
        );
        div()
            .flex()
            .items_start()
            .gap_6()
            .min_w_0()
            .child(list)
            .child(add)
    }
}

fn custom_label_matches(query: &str) -> bool {
    provider_matches(CUSTOM_PROVIDER_LABEL, "custom-openai-endpoint", query)
}

fn selected_provider<'a, 'b>(
    built_in: &'a [management::ProviderEntry<'b>],
    custom: &'a [management::ProviderEntry<'b>],
    selected: Option<&str>,
) -> Option<&'a management::ProviderEntry<'b>> {
    built_in
        .iter()
        .chain(custom)
        .find(|row| selected == Some(row.id))
}

fn provider_registry_panel(
    built_in: &[management::ProviderEntry<'_>],
    custom: &[management::ProviderEntry<'_>],
    query: &str,
    selected: Option<&str>,
    custom_open: bool,
    sender: &Sender<Action>,
    palette: presentation::ShellPalette,
) -> Div {
    let shown = built_in
        .iter()
        .filter(|row| provider_matches(row.name, row.id, query))
        .collect::<Vec<_>>();
    let mut registry = shell::paper(column(), palette)
        .w(gpui::relative(0.33))
        .flex_none()
        .overflow_hidden()
        .scene_probe("provider-registry")
        .debug_selector(|| "provider-registry".into())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(20.))
                .py(px(12.))
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .text_color(rgb(palette.tertiary_ink))
                .child("REGISTRY")
                .child(match shown.len() {
                    1 => "1 provider".to_owned(),
                    count => format!("{count} providers"),
                }),
        );
    for row in &shown {
        registry = registry.child(provider_row(row, selected, sender, palette));
    }
    if custom_label_matches(query)
        || custom
            .iter()
            .any(|row| provider_matches(row.name, row.id, query))
    {
        let sender = sender.clone();
        registry = registry.child(
            registry_row(
                gpui_view::action_button(
                    "custom-provider".into(),
                    CUSTOM_PROVIDER_LABEL.into(),
                    CUSTOM_PROVIDER_LABEL.into(),
                    Some(custom_open),
                    Rc::new(move || {
                        let _ = sender.try_send(Action::ServiceForm(Form::CustomProviders));
                    }),
                ),
                custom_open,
                palette,
            )
            .text_size(px(15.)),
        );
    } else if shown.is_empty() {
        registry = registry.child(
            div()
                .px(px(20.))
                .py(px(12.))
                .border_t_1()
                .border_color(rgb(palette.divider))
                .text_color(rgb(palette.secondary_ink))
                .child("No providers match this search."),
        );
    }
    registry
}

fn provider_layout(registry: Div, detail: Div, palette: presentation::ShellPalette) -> Div {
    div()
        .flex()
        .items_start()
        .gap_6()
        .min_w_0()
        .scene_probe("provider-discovery")
        .debug_selector(|| "provider-discovery".into())
        .child(registry.bg(rgb(palette.chrome)).rounded(px(8.)))
        .child(
            shell::paper(detail, palette)
                .flex_1()
                .gap_2()
                .p(px(28.))
                .scene_probe("provider-detail")
                .debug_selector(|| "provider-detail".into()),
        )
}

/// A provider's connection state as text: sage when a credential is connected.
fn connection_state(connected: bool, palette: presentation::ShellPalette) -> Div {
    let (word, ink, dot) = if connected {
        ("Connected", palette.success_ink, palette.success_graphic)
    } else {
        ("Not connected", palette.secondary_ink, palette.tertiary_ink)
    };
    shell::state_mark(word, ink, dot)
}

/// A registry row: a hairline above, the current one with an accent bar and the hover plane.
fn registry_row(
    button: gpui::Stateful<Div>,
    selected: bool,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    button
        .w_full()
        .min_w_0()
        .pl(px(if selected { 17. } else { 20. }))
        .pr(px(20.))
        .py(px(12.))
        .rounded_none()
        .border_t_1()
        .border_color(rgb(palette.divider))
        .font_weight(gpui::FontWeight::NORMAL)
        .when(selected, |row| {
            row.bg(rgb(palette.current))
                .border_l(px(3.))
                .border_color(rgb(palette.accent_graphic))
        })
        .when(!selected, |row| {
            row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
        })
}

fn provider_row(
    row: &management::ProviderEntry<'_>,
    selected: Option<&str>,
    sender: &Sender<Action>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let connected = !rows(property(row.value, "connections")).is_empty();
    let body = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .min_w_0()
        .child(
            column()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette.ink))
                        .child(view::safe_text(row.name)),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(12.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(view::safe_text(row.id)),
                ),
        )
        .when(connected, |line| {
            line.child(connection_state(true, palette))
        });
    let sender = sender.clone();
    let id = row.id.to_owned();
    let current = selected == Some(row.id);
    registry_row(
        gpui_view::action_button_with_body(
            format!("provider-{id}"),
            body,
            view::safe_text(&format!("{} {id}", row.name)),
            Some(current),
            Rc::new(move || {
                let _ = sender.try_send(Action::ServiceForm(Form::Provider(id.clone())));
            }),
        ),
        current,
        palette,
    )
}

pub(super) fn confirms(answer: Option<usize>) -> bool {
    answer == Some(1)
}

fn credential_removal_message(system: &ui::SystemView, credential: &str) -> String {
    let (provider, profile) = rows(system.sections.get("Providers"))
        .iter()
        .find_map(|provider| {
            let connection = rows(property(provider, "connections"))
                .iter()
                .find(|connection| text(connection, "id") == Some(credential))?;
            let provider = management::provider_display_name(
                text(provider, "id").unwrap_or_default(),
                Some(system),
            );
            let profile = text(connection, "label")
                .filter(|label| !label.trim().is_empty())
                .unwrap_or(credential);
            Some((provider.to_owned(), profile.to_owned()))
        })
        .unwrap_or_else(|| ("its provider".into(), credential.to_owned()));
    format!(
        "Disconnect {} from {}? Its stored sign-in is removed from this machine. You have to sign in again to reconnect.",
        view::safe_text(&profile),
        view::safe_text(&provider)
    )
}

fn authorization_expiry(
    expires: Option<f64>,
    now_ms: u64,
    local: impl FnOnce(i64) -> (u32, u32),
) -> Option<String> {
    let expires = expires.filter(|expires| expires.is_finite() && *expires >= 1.)? as u64;
    let (hour, minute) = local((expires / 1000) as i64);
    let verb = if now_ms > expires {
        "Expired"
    } else {
        "Expires"
    };
    Some(format!("{verb} at {hour:02}:{minute:02}"))
}

fn local_hour_minute(seconds: i64) -> (u32, u32) {
    let time = seconds as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&time, &mut local) };
    (local.tm_hour as u32, local.tm_min as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn sign_in_expiry_reads_as_local_24_hour_time_and_is_omitted_without_a_time() {
        let utc_plus_7 = |seconds: i64| {
            let day = (seconds + 7 * 3600).rem_euclid(86_400) as u32;
            (day / 3600, day % 3600 / 60)
        };
        let expires = 1_800_050_700_000_u64;
        let line = |time: Option<f64>, now: u64| authorization_expiry(time, now, utc_plus_7);
        assert_eq!(
            line(Some(expires as f64), expires - 1).as_deref(),
            Some("Expires at 05:05")
        );
        assert_eq!(
            line(Some(expires as f64), expires + 1).as_deref(),
            Some("Expired at 05:05")
        );
        for missing in [
            None,
            Some(0.),
            Some(-1.),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert_eq!(line(missing, expires), None);
        }
    }

    #[test]
    fn removing_a_stored_sign_in_names_it_and_cancel_does_not_confirm() {
        let fields = |pairs: Vec<(&str, DisplayValue)>| {
            DisplayValue::Fields(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        let value = |value: &str| DisplayValue::Text(value.to_owned());
        let system = ui::SystemView {
            source: ui::ModelSource::Directory(None),
            sections: BTreeMap::from([(
                "Providers".to_owned(),
                DisplayValue::List(vec![fields(vec![
                    ("id", value("synthetic")),
                    (
                        "connections",
                        DisplayValue::List(vec![fields(vec![
                            ("id", value("cred-1")),
                            ("label", value("Work")),
                        ])]),
                    ),
                ])]),
            )]),
            notices: Vec::new(),
            pairing: None,
            dots_attachment: None,
            dots_consent_binding: None,
        };
        let provider = management::provider_display_name("synthetic", Some(&system)).to_owned();
        assert_eq!(
            credential_removal_message(&system, "cred-1"),
            format!(
                "Disconnect Work from {provider}? Its stored sign-in is removed from this machine. You have to sign in again to reconnect."
            )
        );
        assert!(!confirms(Some(0)));
        assert!(!confirms(None));
        assert!(confirms(Some(1)));
    }

    struct ProviderFixture {
        system: ui::SystemView,
        search: String,
        selected: Option<String>,
        sender: Sender<Action>,
    }

    impl Render for ProviderFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let (built_in, custom) = provider_registry(&self.system);
            let selected = self.selected.as_deref();
            let palette = presentation::shell_palette("dark", true);
            let registry = provider_registry_panel(
                &built_in,
                &custom,
                &self.search,
                selected,
                false,
                &self.sender,
                palette,
            );
            let detail = selected_provider(&built_in, &custom, selected).map_or_else(
                || column().child("Choose a provider"),
                |provider| {
                    let id = format!("selected-{}", provider.id);
                    column().child(
                        div()
                            .debug_selector(|| id)
                            .child(view::safe_text(provider.name)),
                    )
                },
            );
            provider_layout(registry, detail, palette).w_full()
        }
    }

    #[gpui::test]
    fn provider_discovery_keeps_columns_and_selection_at_narrow_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let provider = |id: &str, name: &str| {
            DisplayValue::Fields(BTreeMap::from([
                ("id".into(), DisplayValue::Text(id.into())),
                ("name".into(), DisplayValue::Text(name.into())),
            ]))
        };
        let (sender, actions) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, _| ProviderFixture {
            system: ui::SystemView {
                source: ui::ModelSource::Directory(None),
                sections: BTreeMap::from([(
                    "Providers".into(),
                    DisplayValue::List(vec![
                        provider("openrouter", "Router"),
                        provider("custom-east", "East compatibility gateway"),
                        provider("openai", "OpenAI"),
                    ]),
                )]),
                notices: Vec::new(),
                pairing: None,
                dots_attachment: None,
                dots_consent_binding: None,
            },
            search: String::new(),
            selected: None,
            sender,
        });
        for width in [860., 360.] {
            cx.simulate_resize(size(px(width), px(600.)));
            let layout = cx.debug_bounds("provider-discovery").unwrap();
            let registry = cx.debug_bounds("provider-registry").unwrap();
            let detail = cx.debug_bounds("provider-detail").unwrap();
            assert_eq!(registry.top(), detail.top());
            assert!(registry.right() < detail.left());
            assert!(detail.size.width > registry.size.width);
            assert!(detail.right() <= layout.right());
            for id in ["provider-openai", "provider-openrouter", "custom-provider"] {
                let choice = cx.debug_bounds(id).unwrap();
                assert!(choice.left() >= registry.left());
                assert!(choice.right() <= registry.right());
            }
        }

        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        let Ok(Action::ServiceForm(Form::Provider(id))) = actions.try_recv() else {
            panic!("keyboard must activate the first registry row");
        };
        assert_eq!(id, "openai");
        cx.update(|_, cx| {
            fixture.update(cx, |fixture, cx| {
                fixture.selected = Some(id);
                fixture.search = "east".into();
                cx.notify();
            });
        });

        assert!(cx.debug_bounds("provider-openai").is_none());
        assert!(cx.debug_bounds("provider-openrouter").is_none());
        assert!(cx.debug_bounds("selected-openai").is_some());
        let custom = cx.debug_bounds("custom-provider").unwrap();
        cx.simulate_click(custom.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::ServiceForm(Form::CustomProviders))
        ));
        assert!(actions.try_recv().is_err());
    }
}
