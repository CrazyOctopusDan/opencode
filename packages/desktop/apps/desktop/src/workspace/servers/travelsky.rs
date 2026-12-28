//! Company login is a second gate, after OpenCode's own server authentication.
//! Keep credentials out of plugin storage, the session model and the command line.
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use opencode_kit::client::Server;
use opencode_kit::wire_error::WireKind;
use rune::{El, SecretInput, TextEdit, Tx, col, text};
use rune_kit::{ButtonVariant, TextInput};
use rune_sha::Sha256;
use serde_json::{Value, json};

use super::runtime;
use crate::App;
use crate::jobs::Apply;
use crate::palette::{Pal, kit};

pub(crate) static GATE: opencode_kernel::Slot<Gate> = opencode_kernel::Slot::new();

const MAX_RETRIES: u8 = 5;
const STATUS: &str = "/api/experimental/travelsky/status";
const LOGIN: &str = "/api/experimental/travelsky/login";
const LOGOUT: &str = "/api/experimental/travelsky/logout";

pub(crate) struct Gate {
    server: Option<Server>,
    epoch: u64,
    failures: u8,
    restore_allowed: bool,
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
            failures: 0,
            restore_allowed: true,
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
    Form(Option<String>),
    Submitting,
    Offline(String),
    Restoring,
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
            (State::Initial | State::Offline(_) | State::Restoring | State::Remote, Event::Check) => State::Checking,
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
    // Until the first reads land, the managed slot can still point at the default port.
    if runtime::active(s).is_sidecar() && super::has_local_server_slot() && crate::launch::waiting(s) {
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

fn retry(s: &mut App, tx: &mut Tx) {
    s.kernel.slots.get_mut(&GATE).failures = 0;
    reconnect(s, tx);
}

fn reconnect(s: &mut App, tx: &mut Tx) {
    if runtime::active(s).is_sidecar() && super::has_local_server_slot() {
        Server::wake_reconnects();
        super::health::nudge(s, &opencode_kit::servers::ServerKey::sidecar(), tx);
        if crate::launch::offline(s) {
            crate::launch::retry(s, tx);
        }
    }
    run(s, Event::Check, tx);
}

fn flags(reply: &Value) -> Option<(bool, bool)> {
    let data = &reply["data"];
    Some((data["enabled"].as_bool()?, data["authenticated"].as_bool()?))
}

// Never display raw transport errors: they may contain URLs or server-supplied text.
fn diagnostic(error: WireKind) -> String {
    match error {
        WireKind::Unreachable(_) => "UNREACHABLE".into(),
        WireKind::TimedOut => "TIMEOUT".into(),
        WireKind::Dropped(_) => "DISCONNECTED".into(),
        WireKind::Tls(_) => "TLS".into(),
        WireKind::Redirected { status, .. } => format!("REDIRECT-{status}"),
        WireKind::NotOpenCode { status, .. } => format!("INVALID-JSON-{status}"),
        WireKind::Status { status, .. } => format!("HTTP-{status}"),
        WireKind::Shape(_) => "INVALID-STATUS".into(),
        WireKind::TooLarge { .. } => "TOO-LARGE".into(),
        WireKind::PartialOutput { .. } | WireKind::Other(_) => "TRANSPORT".into(),
    }
}

fn registered(server: &Server) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    { super::sidecar::admission::registered_local(server) }
    #[cfg(target_arch = "wasm32")]
    { let _ = server; false }
}

fn credential_name(identity: &str) -> String {
    let digest = rune_sha::hex_lower(&Sha256::digest(identity.as_bytes()));
    format!("opencode.travelsky.{digest}")
}

// Keep the OS credential scoped to the bootstrap across drive changes. Import only a
// previous key derived from this installation, never a key named by a relocation file.
fn credential(store: &rune::credentials::Credentials, forget: bool) -> (String, bool) {
    let old = credential_name(&format!("sidecar:{:?}", std::env::var_os("XDG_DATA_HOME")));
    #[cfg(windows)]
    if let Some((identity, upgrade, generation)) = crate::dirs::credential_profile() {
        let key = credential_name(&identity);
        if forget { return (key, cancel_upgrade(store)); }
        if upgrade.is_file() {
            // After an interrupted keyring upgrade, never derive a legacy key from a different drive.
            if std::fs::read_to_string(&upgrade).ok().as_deref() != Some(generation) {
                return (key, true);
            }
            let migrate = || -> Option<()> {
                if let Some(saved) = store.read(&old).ok()? {
                    if store.read(&key).ok()?.is_none() {
                        store.write(&key, saved.account(), saved.secret()).ok()?;
                    }
                    let copy = store.read(&key).ok()??;
                    if copy.account() != saved.account() || copy.secret() != saved.secret() { return None; }
                    store.delete(&old).ok()?;
                }
                std::fs::remove_file(upgrade).ok()
            };
            let warning = migrate().is_none();
            return (key, warning);
        }
        return (key, false);
    }
    let _ = (store, forget);
    (old, false)
}

// An explicit login choice supersedes a pending upgrade, even if the keyring was
// offline. Retire the marker first so an old password cannot be imported later.
#[cfg(windows)]
fn cancel_upgrade(store: &rune::credentials::Credentials) -> bool {
    let Some((_, file, generation)) = crate::dirs::credential_profile() else { return false };
    if !file.is_file() { return false; }
    let same = std::fs::read_to_string(&file).ok().as_deref() == Some(generation);
    let failed = std::fs::remove_file(file).is_err();
    let old = credential_name(&format!("sidecar:{:?}", std::env::var_os("XDG_DATA_HOME")));
    (same && store.delete(&old).is_err()) || failed
}

/// The recovery entry point can run before the first login screen after an upgrade.
/// Re-key a legacy entry locally while the previous data root is still selected.
#[cfg(windows)]
pub(crate) fn prepare_credential_move() -> bool {
    !credential(&rune::credentials::Credentials::system(), false).1
}

fn run(s: &mut App, event: Event, tx: &mut Tx) {
    let Some(server) = s.live_server_cloned() else { return };
    let managed = runtime::active(s).is_sidecar() && super::has_local_server_slot();
    let local = managed && server.is_local() && server.auth_header().is_some();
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
    if logout || submit {
        gate.restore_allowed = false;
    }
    let restore_allowed = gate.restore_allowed;
    let remember = gate.remember;
    let deliver = s.deliverer();
    let store = rune::credentials::Credentials::system();
    crate::plugin_host::tasks::run_foreground_async(async move {
        let trusted = local && registered(&server);
        let (service, mut warning) = if trusted || (logout && managed) {
            credential(&store, logout)
        } else {
            (String::new(), false)
        };
        if logout && managed {
            warning |= store.delete(&service).is_err();
        }
        let next = if managed && !local {
            State::Offline("LOCAL-AUTH-MISSING".into())
        } else if managed && !trusted {
            State::Offline("LOCAL-REGISTRATION-CHANGED".into())
        } else if logout {
            match server.write("POST", LOGOUT, None).await {
                Ok(reply) if flags(&reply) == Some((true, false)) => {
                    if local {
                        State::Form(None)
                    } else {
                        State::Remote
                    }
                }
                Ok(_) => State::Offline("LOGOUT-INVALID-STATUS".into()),
                Err(error) => State::Offline(format!("LOGOUT-{}", diagnostic(error.kind))),
            }
        } else if let Some((username, password)) = input {
            let result = login(&server, &username, &password.0).await;
            if matches!(result, State::Ready) {
                #[cfg(windows)]
                { warning |= cancel_upgrade(&store); }
                warning |= if remember {
                    store.write(&service, &username, password.0.as_bytes()).is_err()
                } else {
                    store.delete(&service).is_err()
                };
            }
            result
        } else {
            // The gate owns the retry budget, including 503 responses. Do not nest a second
            // retry loop while the registered endpoint may already have changed.
            match server.get_within(STATUS, Duration::from_secs(15)).await {
                Ok(reply) if flags(&reply) == Some((false, false)) => State::Disabled,
                Ok(reply) if flags(&reply) == Some((true, true)) => State::Ready,
                Ok(reply) if flags(&reply) == Some((true, false)) => {
                    if !local {
                        State::Remote
                    } else if !restore_allowed {
                        State::Form(None)
                    } else {
                        restore(&server, &store, &service).await
                    }
                }
                Ok(_) => State::Offline("STATUS-SHAPE".into()),
                Err(error) => State::Offline(format!("STATUS-{}", diagnostic(error.kind))),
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
            if let State::Offline(code) = &gate.state
                && crate::flag("--launch-marks")
            {
                eprintln!("OpenCode login check: {code}");
            }
            tx.instant();
            let epoch = gate.epoch;
            if submit && matches!(gate.state, State::Ready) {
                gate.restore_allowed = remember;
            }
            if !matches!(gate.state, State::Offline(_)) {
                gate.failures = 0;
            }
            let interval = match gate.state {
                State::Ready => Some(60),
                State::Offline(_) => {
                    gate.failures = gate.failures.saturating_add(1);
                    (gate.failures <= MAX_RETRIES).then(|| 1_u64 << (gate.failures - 1))
                }
                State::Restoring | State::Remote => Some(4),
                _ => None,
            };
            if warning && matches!(gate.state, State::Form(_)) {
                gate.state = State::Form(Some("系统密钥环不可用，请检查保存的密码。".into()));
            } else if warning {
                crate::status_toast::fail(s, "系统密钥环不可用", "请检查系统密钥环中的登录信息。");
            }
            if let Some(seconds) = interval {
                let deliver = s.deliverer();
                let _ = rune::task::spawn_after("travelsky-status", Duration::from_secs(seconds), move || {
                    deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
                        let gate = s.kernel.slots.untracked(&GATE);
                        if gate.epoch != epoch { return; }
                        if matches!(gate.state, State::Offline(_)) {
                            reconnect(s, tx);
                        } else {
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
        return State::Restoring;
    }
    let next = if let Some(saved) = store.read(service).ok().flatten()
        && let Ok(password) = std::str::from_utf8(saved.secret())
        && !saved.account().is_empty()
        && !password.is_empty()
    {
        login(server, saved.account(), password).await
    } else {
        State::Form(None)
    };
    RESTORING.lock().unwrap_or_else(PoisonError::into_inner).remove(service);
    next
}

async fn login(server: &Server, username: &str, password: &str) -> State {
    if !registered(server) {
        return State::Offline("LOCAL-REGISTRATION-CHANGED".into());
    }
    let input = json!({ "username": username, "password": password });
    match server.write("POST", LOGIN, Some(input)).await {
        Ok(reply) if flags(&reply) == Some((true, true)) => State::Ready,
        Err(error) if error.status() == Some(400) => {
            State::Form(Some("公司登录未完成，请检查账号、密码和内网连接后重试。".into()))
        }
        Err(error) => State::Form(Some(format!(
            "本机 OpenCode 服务请求失败（LOGIN-{}）。",
            diagnostic(error.kind)
        ))),
        Ok(_) => State::Form(Some("本机 OpenCode 服务返回异常（LOGIN-INVALID-STATUS）。".into())),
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
    match state {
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
                panel = panel.child(text(message.clone()).role("alert").color(p.danger).wrap());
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
        State::Offline(code) => {
            let target = if gate.server.as_ref().is_some_and(Server::is_local) {
                "本机"
            } else {
                "远程"
            };
            #[cfg(not(target_arch = "wasm32"))]
            let code: &str = if code.starts_with("LOCAL-") {
                super::sidecar::admission::failure().unwrap_or(code.as_str())
            } else {
                code.as_str()
            };
            let action = if gate.failures > MAX_RETRIES {
                "自动重试已暂停。"
            } else {
                "正在重新连接…"
            };
            let hint = match &code[..] {
                "LOCAL-CLI-MISSING" | "LOCAL-VERSION-MISMATCH" => "请完整解压同一版本的程序、DLL 和 opencode-cli.exe。",
                "LOCAL-CLI-STAGING" | "LOCAL-STORAGE" => "请检查数据盘是否已连接、可写并有足够空间。",
                "LOCAL-PORT" => "请检查手动设置的后台服务端口是否被占用。",
                "LOCAL-STOP-FAILED" => "请先退出旧版 OpenCode 和 CLI。",
                "LOCAL-AUTH-MISSING" | "LOCAL-REGISTRATION-CHANGED" | "STATUS-HTTP-401" => "正在等待本机后台完成认证。可退出旧版后重试。",
                _ => "未能读取登录状态，请检查 OpenCode 服务后重试。",
            };
            panel = panel
                .child(
                    text(format!("{target} OpenCode 服务检查失败。{action}"))
                        .color(p.muted)
                        .wrap(),
                )
                .child(text(hint).color(p.muted).wrap())
                .child(text(format!("诊断码 {code}")).color(p.muted).wrap())
                .child(
                    crate::widgets::button("重试", ButtonVariant::Neutral)
                        .on_press(retry)
                        .build(k)
                        .key("travelsky-retry"),
                );
        }
        State::Remote => {
            panel = panel.child(text("请在服务所在机器上通过 CLI 登录公司账号。").color(p.text).wrap());
        }
        State::Restoring => panel = panel.child(text("正在恢复已保存的登录…").color(p.muted)),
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
