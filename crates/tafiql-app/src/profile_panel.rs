//! The Connection Profile panel: saved profiles, the profile form, and the
//! live connection with its status (user stories 3, 4, 6, 7, 26).

use std::sync::Arc;

use gpui::{
    div, prelude::*, px, App, Context, Entity, Focusable, FontWeight, SharedString, Stateful, Task,
    Window,
};
use gpui_tokio_bridge::Tokio;
use tafiql_core::{
    default_profiles_path, Connection, ConnectionProfile, KeyringSecrets, ProfileStore, SslMode,
};

use crate::i18n::I18n;
use crate::message::{connect_error, Message};
use crate::status_bar::ConnectionStatus;
use crate::text_input::TextInput;
use crate::theme::Theme;

/// Where the live connection stands.
pub enum ConnectionState {
    Disconnected,
    Connecting {
        profile: String,
    },
    Connected {
        profile: ConnectionProfile,
        connection: Arc<dyn Connection>,
    },
    Failed(Message),
}

/// A notice under the form: a confirmation or a validation error.
struct Notice {
    message: Message,
    is_error: bool,
}

pub struct ProfilePanel {
    store: ProfileStore<KeyringSecrets>,
    profiles: Vec<ConnectionProfile>,
    /// The saved profile currently loaded into the form, by name.
    selected: Option<String>,
    name: Entity<TextInput>,
    host: Entity<TextInput>,
    port: Entity<TextInput>,
    user: Entity<TextInput>,
    database: Entity<TextInput>,
    password: Entity<TextInput>,
    sslmode: SslMode,
    read_only: bool,
    notice: Option<Notice>,
    state: ConnectionState,
    _connect_task: Option<Task<()>>,
}

impl ProfilePanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let path = default_profiles_path().unwrap_or_else(|| "profiles.toml".into());
        let store = ProfileStore::new(path, KeyringSecrets);
        let (profiles, notice) = match store.load() {
            Ok(profiles) => (profiles, None),
            Err(e) => (
                Vec::new(),
                Some(Notice {
                    message: Message::new("error-store").arg("detail", e),
                    is_error: true,
                }),
            ),
        };

        let mut panel = Self {
            store,
            profiles,
            selected: None,
            name: cx.new(|cx| TextInput::new("", cx)),
            host: cx.new(|cx| TextInput::new("", cx)),
            port: cx.new(|cx| TextInput::new("", cx)),
            user: cx.new(|cx| TextInput::new("", cx)),
            database: cx.new(|cx| TextInput::new("", cx)),
            password: cx.new(|cx| TextInput::new("password-placeholder", cx).masked()),
            sslmode: SslMode::default(),
            read_only: false,
            notice,
            state: ConnectionState::Disconnected,
            _connect_task: None,
        };
        match panel.profiles.first().cloned() {
            Some(first) => panel.load_into_form(&first, cx),
            None => panel.clear_form(cx),
        }
        panel
    }

    /// Where the connection stands, for the status bar.
    pub fn status(&self) -> ConnectionStatus {
        match &self.state {
            ConnectionState::Disconnected => ConnectionStatus::Disconnected,
            ConnectionState::Connecting { profile } => ConnectionStatus::Connecting {
                profile: profile.clone(),
            },
            ConnectionState::Connected { profile, .. } => ConnectionStatus::Connected {
                profile: profile.name.clone(),
                user: profile.user.clone(),
                host: profile.host.clone(),
                port: profile.port,
                read_only: profile.read_only,
            },
            ConnectionState::Failed(_) => ConnectionStatus::Failed,
        }
    }

    /// The live connection, if connected.
    pub fn connection(&self) -> Option<Arc<dyn Connection>> {
        match &self.state {
            ConnectionState::Connected { connection, .. } => Some(connection.clone()),
            _ => None,
        }
    }

    /// The field to focus when the window opens.
    pub fn initial_focus(&self, cx: &App) -> gpui::FocusHandle {
        let field = if self.profiles.is_empty() {
            &self.name
        } else {
            &self.password
        };
        field.focus_handle(cx)
    }

    fn load_into_form(&mut self, profile: &ConnectionProfile, cx: &mut Context<Self>) {
        set(&self.name, &profile.name, cx);
        set(&self.host, &profile.host, cx);
        set(&self.port, &profile.port.to_string(), cx);
        set(&self.user, &profile.user, cx);
        set(&self.database, &profile.database, cx);
        set(&self.password, "", cx);
        let stored = matches!(self.store.password(&profile.name), Ok(Some(_)));
        self.password.update(cx, |input, cx| {
            input.set_placeholder(
                if stored {
                    "password-placeholder-stored"
                } else {
                    "password-placeholder"
                },
                cx,
            )
        });
        self.sslmode = profile.sslmode;
        self.read_only = profile.read_only;
        self.selected = Some(profile.name.clone());
        cx.notify();
    }

    fn clear_form(&mut self, cx: &mut Context<Self>) {
        let blank = ConnectionProfile {
            name: String::new(),
            host: "localhost".into(),
            port: 5432,
            user: "postgres".into(),
            database: "postgres".into(),
            sslmode: SslMode::default(),
            read_only: false,
        };
        self.load_into_form(&blank, cx);
        self.selected = None;
        self.notice = None;
    }

    /// The profile described by the form, or why it is not valid.
    fn form_profile(&self, cx: &App) -> Result<ConnectionProfile, Message> {
        let text = |field: &Entity<TextInput>| field.read(cx).text().trim().to_string();
        let name = text(&self.name);
        if name.is_empty() {
            return Err(Message::new("error-name-required"));
        }
        let host = text(&self.host);
        if host.is_empty() {
            return Err(Message::new("error-host-required"));
        }
        let port = match text(&self.port).parse::<u16>() {
            Ok(port) if port > 0 => port,
            _ => return Err(Message::new("error-port-invalid")),
        };
        Ok(ConnectionProfile {
            name,
            host,
            port,
            user: text(&self.user),
            database: text(&self.database),
            sslmode: self.sslmode,
            read_only: self.read_only,
        })
    }

    /// Validate and save the form; the typed password (if any) goes to
    /// the OS keyring. Returns the saved profile.
    fn save(&mut self, cx: &mut Context<Self>) -> Option<ConnectionProfile> {
        let profile = match self.form_profile(cx) {
            Ok(profile) => profile,
            Err(message) => {
                self.notice = Some(Notice {
                    message,
                    is_error: true,
                });
                cx.notify();
                return None;
            }
        };
        let typed = self.password.read(cx).text().to_string();
        let password = (!typed.is_empty()).then_some(typed.as_str());
        let saved = self
            .store
            .save(&profile, password)
            .and_then(|()| self.store.load());
        match saved {
            Ok(profiles) => {
                self.profiles = profiles;
                self.load_into_form(&profile, cx);
                self.notice = Some(Notice {
                    message: Message::new("profile-saved"),
                    is_error: false,
                });
                Some(profile)
            }
            Err(e) => {
                self.notice = Some(Notice {
                    message: Message::new("error-store").arg("detail", e),
                    is_error: true,
                });
                cx.notify();
                None
            }
        }
    }

    /// Save the form, then connect with it on the background runtime.
    fn connect(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, ConnectionState::Connecting { .. }) {
            return;
        }
        let Some(profile) = self.save(cx) else {
            return;
        };
        let password = match self.store.password(&profile.name) {
            Ok(password) => password,
            Err(e) => {
                self.state =
                    ConnectionState::Failed(Message::new("error-connect-other").arg("detail", e));
                cx.notify();
                return;
            }
        };
        self.notice = None;
        self.state = ConnectionState::Connecting {
            profile: profile.name.clone(),
        };

        let connecting = Tokio::spawn(cx, {
            let profile = profile.clone();
            async move { tafiql_core::connect(&profile, password.as_deref()).await }
        });
        self._connect_task = Some(cx.spawn(async move |this, cx| {
            let result = connecting.await;
            this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(Ok(connection)) => ConnectionState::Connected {
                        profile,
                        connection,
                    },
                    Ok(Err(e)) => ConnectionState::Failed(connect_error(&e)),
                    Err(e) => ConnectionState::Failed(
                        Message::new("error-connect-other").arg("detail", e),
                    ),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self._connect_task = None;
        self.state = ConnectionState::Disconnected;
        cx.notify();
    }

    fn render_profile_list(
        &self,
        i18n: &I18n,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_1();
        if self.profiles.is_empty() {
            list = list.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(i18n.tr("profiles-empty")),
            );
        }
        for (ix, profile) in self.profiles.iter().enumerate() {
            let selected = self.selected.as_deref() == Some(profile.name.as_str());
            let profile_for_click = profile.clone();
            list = list.child(
                div()
                    .id(("profile", ix))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(selected, |this| this.bg(theme.selection))
                    .hover(|this| this.bg(theme.row_hover))
                    .child(profile.name.clone())
                    .when(profile.read_only, |this| {
                        this.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.warning)
                                .child(i18n.tr("field-read-only")),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.notice = None;
                        this.load_into_form(&profile_for_click, cx)
                    })),
            );
        }
        list
    }

    fn render_status(&self, i18n: &I18n, theme: &Theme) -> impl IntoElement {
        let (color, text) = match &self.state {
            ConnectionState::Disconnected => {
                (theme.muted_foreground, i18n.tr("status-disconnected"))
            }
            ConnectionState::Connecting { profile } => (
                theme.warning,
                Message::new("status-connecting")
                    .arg("profile", profile)
                    .render(i18n),
            ),
            ConnectionState::Connected { profile, .. } => (
                theme.success,
                Message::new(if profile.read_only {
                    "status-connected-read-only"
                } else {
                    "status-connected"
                })
                .arg("profile", &profile.name)
                .render(i18n),
            ),
            ConnectionState::Failed(message) => (theme.danger, message.render(i18n)),
        };
        div()
            .flex()
            .gap_2()
            .items_start()
            .text_size(px(12.))
            .child(
                div()
                    .mt(px(4.))
                    .size(px(8.))
                    .flex_none()
                    .rounded_full()
                    .bg(color),
            )
            // min_w_0 lets long messages wrap instead of overflowing the panel.
            .child(div().flex_1().min_w_0().text_color(color).child(text))
    }
}

impl Render for ProfilePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::from_appearance(window.appearance());
        let i18n = cx.global::<I18n>().clone();
        let connected = matches!(self.state, ConnectionState::Connected { .. });

        let field = |label: String, input: &Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(input.clone())
        };

        let sslmodes = [
            (SslMode::Disable, "sslmode-disable"),
            (SslMode::Prefer, "sslmode-prefer"),
            (SslMode::Require, "sslmode-require"),
        ];
        let sslmode_picker =
            div()
                .flex()
                .gap_1()
                .children(sslmodes.into_iter().map(|(mode, label)| {
                    let active = self.sslmode == mode;
                    chip(("sslmode", mode as usize), i18n.tr(label), active, &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.sslmode = mode;
                            cx.notify();
                        }),
                    )
                }));

        let read_only = div()
            .id("read-only")
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .text_size(px(13.))
            .child(
                div()
                    .size(px(14.))
                    .rounded_sm()
                    .border_1()
                    .border_color(if self.read_only {
                        theme.accent
                    } else {
                        theme.border
                    })
                    .when(self.read_only, |this| this.bg(theme.accent)),
            )
            .child(i18n.tr("field-read-only"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.read_only = !this.read_only;
                cx.notify();
            }));

        let notice = self.notice.as_ref().map(|notice| {
            div()
                .w_full()
                .text_size(px(12.))
                .text_color(if notice.is_error {
                    theme.danger
                } else {
                    theme.success
                })
                .child(notice.message.render(&i18n))
        });

        let actions = div()
            .flex()
            .gap_2()
            .child(
                button("save", i18n.tr("action-save"), false, &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.save(cx);
                    },
                )),
            )
            .child(if connected {
                button("disconnect", i18n.tr("action-disconnect"), false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx)))
            } else {
                button("connect", i18n.tr("action-connect"), true, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx)))
            });

        div()
            .id("profile-panel")
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .size_full()
            .overflow_y_scroll()
            .bg(theme.panel)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(i18n.tr("profiles-heading")),
                    )
                    .child(
                        chip(
                            "new-profile",
                            format!("+ {}", i18n.tr("profile-new")),
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.clear_form(cx))),
                    ),
            )
            .child(self.render_profile_list(&i18n, &theme, cx))
            .child(div().h(px(1.)).bg(theme.border))
            .child(field(i18n.tr("field-name"), &self.name))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(field(i18n.tr("field-host"), &self.host)),
                    )
                    .child(
                        div()
                            .w(px(72.))
                            .child(field(i18n.tr("field-port"), &self.port)),
                    ),
            )
            .child(field(i18n.tr("field-user"), &self.user))
            .child(field(i18n.tr("field-database"), &self.database))
            .child(field(i18n.tr("field-password"), &self.password))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(i18n.tr("field-sslmode")),
                    )
                    .child(sslmode_picker),
            )
            .child(read_only)
            .children(notice)
            .child(actions)
            .child(self.render_status(&i18n, &theme))
    }
}

fn set(field: &Entity<TextInput>, text: &str, cx: &mut Context<ProfilePanel>) {
    field.update(cx, |input, cx| input.set_text(text, cx));
}

/// A push button; `primary` uses the accent color.
pub fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &Theme,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_md()
        .text_size(px(13.))
        .cursor_pointer()
        .border_1()
        .map(|this| {
            if primary {
                this.bg(theme.accent)
                    .border_color(theme.accent)
                    .text_color(theme.accent_foreground)
            } else {
                this.bg(theme.input).border_color(theme.border)
            }
        })
        .hover(|this| this.opacity(0.85))
        .child(label.into())
}

/// A small toggle-like button for choices.
fn chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &Theme,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .rounded_md()
        .text_size(px(12.))
        .cursor_pointer()
        .border_1()
        .border_color(if active { theme.accent } else { theme.border })
        .when(active, |this| this.bg(theme.selection))
        .hover(|this| this.bg(theme.row_hover))
        .child(label.into())
}
