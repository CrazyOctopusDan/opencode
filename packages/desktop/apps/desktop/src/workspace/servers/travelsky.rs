//! Company login is a second gate, after OpenCode's own server authentication.
//! Keep credentials out of plugin storage, the session model and the command line.
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use opencode_kit::client::Server;
use rune::{El, SecretInput, TextEdit, Tx, col, text};
use rune_kit::{ButtonVariant, TextInput};
use rune_sha::Sha256;
use serde_json::json;

use super::runtime;
use crate::App;
use crate::jobs::Apply;
use crate::palette::{Pal, kit};

pub(crate) static GATE: opencode_kernel::Slot<Gate> = opencode_kernel::Slot::new();

const STATUS: &str = "/api/experimental/travelsky/status";
const LOGIN: &str = "/api/experimental/travelsky/login";
const LOGOUT: &str = "/api/experimental/travelsky/logout";

pub(crate) struct Gate {
    server: Option<Server>,
    epoch: u64,
    state: State,
    username: TextEdit,
    password: SecretInput,
    remember: bool,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            server: None,
            epoch: 0,
            state: State::Initial,
            username: TextEdit::default(),
            password: SecretInput::empty(),
            remember: false,
        }
    }
}

enum State {
    Initial,
    Checking,
    Ready,
    Refreshing,
    Form(Option<&'static str>),
    Submitting,
    Offline,
    Remote,
    Disabled,
}

enum Event {
    Check,
    Submit,
    SignOut,
    Complete(State),
}

impl Gate {
    fn step(&mut self, event: Event) -> bool {
        self.state = match (&self.state, event) {
            (State::Initial | State::Offline | State::Remote, Event::Check) => State::Checking,
            (State::Ready, Event::Check) => State::Refreshing,
            (State::Form(_), Event::Submit) | (State::Ready | State::Refreshing, Event::SignOut) => State::Submitting,
            (State::Checking | State::Refreshing | State::Submitting, Event::Complete(next)) => next,
            _ => return false,
        };
        self.epoch = self.epoch.wrapping_add(1);
        true
    }

    fn matches(&self, server: &Server) -> bool {
        self.server.as_ref().is_some_and(|old| {
            old.base == server.base && old.auth_header() == server.auth_header() && old.is_local() == server.is_local()
        })
    }
}

pub(crate) fn allowed(s: &App) -> bool {
    let Some(server) = s.live_server_ref() else { return true };
    let gate = s.kernel.slots.get(&GATE);
    gate.matches(server) && matches!(gate.state, State::Ready | State::Refreshing | State::Disabled)
}

pub(crate) fn signed_in(s: &App) -> bool {
    allowed(s) && matches!(s.kernel.slots.get(&GATE).state, State::Ready | State::Refreshing)
}

pub(crate) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let Some(server) = s.live_server_ref() else {
        return false;
    };
    let gate = s.kernel.slots.untracked(&GATE);
    if gate.matches(server) || super::connect_screen::should_show(s) {
        return false;
    }
    let epoch = gate.epoch;
    let server = server.clone();
    *s.kernel.slots.get_mut(&GATE) = Gate {
        server: Some(server),
        epoch,
        ..Gate::default()
    };
    run(s, Event::Check, tx);
    true
}

fn submit(s: &mut App, tx: &mut Tx) {
    let gate = s.kernel.slots.untracked(&GATE);
    if gate.username.text.trim().is_empty() || gate.password.is_empty() {
        return;
    }
    run(s, Event::Submit, tx);
}

pub(crate) fn logout(s: &mut App, tx: &mut Tx) {
    run(s, Event::SignOut, tx);
}

fn run(s: &mut App, event: Event, tx: &mut Tx) {
    let Some(server) = s.live_server_cloned() else { return };
    let local = server.is_local() && server.auth_header().is_some() && !cfg!(target_arch = "wasm32");
    let managed = runtime::active(s).is_sidecar() && super::has_local_server_slot();
    let gate = s.kernel.slots.get_mut(&GATE);
    let submit = matches!(event, Event::Submit);
    let logout = matches!(event, Event::SignOut);
    if !gate.matches(&server) || !gate.step(event) {
        return;
    }
    tx.instant();
    let epoch = gate.epoch;
    let input = (submit && local).then(|| {
        let password = gate.password.expose_secret(|pw| rune::edit::Wiped(pw.to_owned()));
        (gate.username.text.trim().to_owned(), password)
    });
    gate.password.clear_and_hide();
    let remember = gate.remember;
    let deliver = s.deliverer();
    let store = rune::credentials::Credentials::system();
    crate::plugin_host::tasks::run_foreground_async(async move {
        // Managed service ports rotate. Isolate portable data roots and explicit servers.
        let identity = if managed {
            format!("sidecar:{:?}", std::env::var_os("XDG_DATA_HOME"))
        } else {
            server.base.clone()
        };
        let digest = rune_sha::hex_lower(&Sha256::digest(identity.as_bytes()));
        let service = format!("opencode.travelsky.{digest}");
        let mut warning = false;
        let next = if logout {
            if local {
                warning = store.delete(&service).is_err();
            }
            match server.write("POST", LOGOUT, None).await {
                Ok(reply) if reply["data"]["authenticated"] == false => {
                    if local {
                        State::Form(None)
                    } else {
                        State::Remote
                    }
                }
                _ => State::Offline,
            }
        } else if let Some((username, password)) = input {
            let result = login(&server, &username, &password.0).await;
            if matches!(result, State::Ready) {
                warning = if remember {
                    store.write(&service, &username, password.0.as_bytes()).is_err()
                } else {
                    store.delete(&service).is_err()
                };
            }
            result
        } else {
            match server.get_within(STATUS, Duration::from_secs(15)).await {
                Ok(reply) if reply["data"]["enabled"] == false => State::Disabled,
                Ok(reply) if reply["data"]["enabled"] == true && reply["data"]["authenticated"] == true => State::Ready,
                Ok(reply) if reply["data"]["enabled"] == true && reply["data"]["authenticated"] == false => {
                    if !local {
                        State::Remote
                    } else {
                        restore(&server, &store, &service).await
                    }
                }
                _ => State::Offline,
            }
        };
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
            let gate = s.kernel.slots.get_mut(&GATE);
            if gate.epoch != epoch || !gate.matches(&server) {
                return;
            }

            if !gate.step(Event::Complete(next)) {
                return;
            }
            tx.instant();
            let epoch = gate.epoch;
            let interval = match gate.state {
                State::Ready => Some(60),
                State::Offline | State::Remote => Some(4),
                _ => None,
            };
            if warning && matches!(gate.state, State::Form(_)) {
                gate.state = State::Form(Some("系统密钥环不可用，请检查保存的密码。"));
            } else if warning {
                crate::status_toast::fail(s, "系统密钥环不可用", "请检查系统密钥环中的登录信息。");
            }
            if let Some(seconds) = interval {
                let deliver = s.deliverer();
                let _ = rune::task::spawn_after("travelsky-status", Duration::from_secs(seconds), move || {
                    deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
                        if s.kernel.slots.untracked(&GATE).epoch == epoch {
                            run(s, Event::Check, tx);
                        }
                    }) as Apply);
                });
            }
            if signed_in(s) {
                s.sync_catalogs(None);
            }
        }) as Apply);
    });
}

async fn restore(server: &Server, store: &rune::credentials::Credentials, service: &str) -> State {
    // Multiple windows can expire together. Only one submits the saved password. The other
    // windows recheck the service status after the in-flight request.
    static RESTORING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if !RESTORING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(service.to_owned())
    {
        return State::Offline;
    }
    let next = if let Some(saved) = store.read(service).ok().flatten()
        && let Ok(password) = std::str::from_utf8(saved.secret())
        && !saved.account().is_empty()
        && !password.is_empty()
    {
        let result = login(server, saved.account(), password).await;
        if !matches!(result, State::Ready) {
            let _ = store.delete(service);
        }
        result
    } else {
        State::Form(None)
    };
    RESTORING.lock().unwrap_or_else(PoisonError::into_inner).remove(service);
    next
}

async fn login(server: &Server, username: &str, password: &str) -> State {
    let input = json!({ "username": username, "password": password });
    match server.write("POST", LOGIN, Some(input)).await {
        Ok(reply) if reply["data"]["authenticated"] == true => State::Ready,
        _ => State::Form(Some("登录失败，请检查账号、密码和网络后重试。")),
    }
}

pub(crate) fn view(s: &App, p: &Pal) -> El {
    let gate = s.kernel.slots.get(&GATE);
    let k = &kit(p);
    let mut panel = col()
        .w_full()
        .max_w(360.0)
        .gap(16.0)
        .child(text("OpenCode").font(rune::TextStyle::new(24.0, 600.0)).color(p.text));
    let state = if s.live_server_ref().is_some_and(|server| gate.matches(server)) {
        &gate.state
    } else {
        &State::Checking
    };
    match *state {
        State::Form(error) => {
            let username = TextInput::new(&gate.username)
                .large()
                .width(None)
                .placeholder("用户名".to_owned())
                .label("用户名".to_owned())
                .selection_style(p.field_selection)
                .on_edit(|s: &mut App| &mut s.kernel.slots.get_mut(&GATE).username)
                .on_submit(submit)
                .build(k)
                .w_full()
                .min_h(44.0)
                .key("travelsky-username");
            let password = super::dialog::secret_field(
                k,
                p.field_selection,
                &gate.password,
                "密码",
                "密码",
                false,
                "travelsky-password",
                |s| &mut s.kernel.slots.get_mut(&GATE).password,
                |_, _| {},
                submit,
            )
            .w_full()
            .min_h(44.0);
            panel = panel.child(username).child(password);
            if let Some(message) = error {
                panel = panel.child(text(message).role("alert").color(p.danger).wrap());
            }
            panel = panel
                .child(
                    crate::widgets::button(
                        if gate.remember {
                            "☑ 记住密码"
                        } else {
                            "☐ 记住密码"
                        },
                        ButtonVariant::GhostMuted,
                    )
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        let g = s.kernel.slots.get_mut(&GATE);
                        g.remember = !g.remember;
                        tx.instant();
                    })
                    .build(k)
                    .key("travelsky-remember"),
                )
                .child(
                    crate::widgets::button("登录", ButtonVariant::Contrast)
                        .on_press(submit)
                        .build(k)
                        .w_full()
                        .min_h(44.0)
                        .key("travelsky-login"),
                );
        }
        State::Offline => {
            panel = panel
                .child(text("暂时无法连接登录服务，正在重试…").color(p.muted).wrap())
                .child(
                    crate::widgets::button("重试", ButtonVariant::Neutral)
                        .on_press(|s: &mut App, tx: &mut Tx| run(s, Event::Check, tx))
                        .build(k)
                        .key("travelsky-retry"),
                );
        }
        State::Remote => {
            panel = panel.child(text("请在服务所在机器上通过 CLI 登录公司账号。").color(p.text).wrap());
        }
        _ => panel = panel.child(text("正在检查登录状态…").color(p.muted)),
    }
    col()
        .key("zoom")
        .w_full()
        .h_full()
        .px(24.0)
        .fill(p.bg_base)
        .items_center()
        .justify_center()
        .child(panel)
}
