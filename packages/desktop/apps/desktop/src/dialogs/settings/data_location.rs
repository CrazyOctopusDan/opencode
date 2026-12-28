//! Windows data root shared by the desktop and its local service.
use std::path::{Path, PathBuf};

use opencode_kernel::Slot;
use opencode_ui::style::UI;
use rune::{El, FileDialogOptions, Tx, col, row, text};
use rune_kit::ButtonVariant;

use crate::App;
use crate::jobs::Apply;
use crate::palette::{Pal, kit};
use crate::{dirs, settings, widgets};

pub(super) static LOCATION: Slot<State> = Slot::new();

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    Picking,
    Checking,
    Confirm(PathBuf, bool),
    Quitting,
    Failed(String),
}

enum Event {
    Choose,
    Picked(PathBuf),
    Validated(PathBuf, bool),
    Confirm,
    Cancel,
    Failed(String),
}

enum Effect {
    Refresh,
    Pick,
    Validate(PathBuf),
    RequestQuit(PathBuf),
}

impl State {
    fn step(&mut self, event: Event) -> Option<Effect> {
        let (next, effect) = match (&*self, event) {
            (Self::Idle | Self::Failed(_), Event::Choose) => (Self::Picking, Effect::Pick),
            (Self::Picking, Event::Picked(parent)) => (Self::Checking, Effect::Validate(parent.join("OpenCodeData"))),
            (Self::Checking, Event::Validated(target, saved)) => (Self::Confirm(target, saved), Effect::Refresh),
            (Self::Confirm(target, _), Event::Confirm) => (Self::Quitting, Effect::RequestQuit(target.clone())),
            (Self::Picking | Self::Confirm(..) | Self::Failed(_), Event::Cancel) => (Self::Idle, Effect::Refresh),
            (Self::Picking | Self::Checking | Self::Quitting, Event::Failed(message)) => (Self::Failed(message), Effect::Refresh),
            _ => return None,
        };
        *self = next;
        Some(effect)
    }
}

pub(super) fn reset(s: &mut App) {
    let _ = s.kernel.slots.get_mut(&LOCATION).step(Event::Cancel);
}

fn dispatch(s: &mut App, tx: &mut Tx, event: Event) {
    let Some(effect) = s.kernel.slots.get_mut(&LOCATION).step(event) else { return };
    tx.instant();
    match effect {
        Effect::Refresh => {}
        Effect::Pick => {
            let options = FileDialogOptions {
                title: "选择父目录，OpenCode 将在其中新建 OpenCodeData".to_owned(),
                ..Default::default()
            };
            tx.open_folder(options, |s: &mut App, result, tx| {
                let event = match result {
                    Ok(Some(parent)) => Event::Picked(parent),
                    Ok(None) => Event::Cancel,
                    Err(error) => Event::Failed(format!("无法选择文件夹。{error}")),
                };
                dispatch(s, tx, event);
            });
        }
        Effect::Validate(target) => {
            let deliver = s.deliverer();
            let spawned = rune::task::spawn("check-data-location", move || {
                let event = match dirs::validate_data_location(&target) {
                    Ok(()) => Event::Validated(target, crate::servers::travelsky::prepare_credential_move()),
                    Err(error) => Event::Failed(error),
                };
                deliver(Box::new(move |s: &mut App, tx: &mut Tx| dispatch(s, tx, event)) as Apply);
            });
            if let Err(error) = spawned {
                dispatch(s, tx, Event::Failed(format!("无法检查新目录。{error}")));
            }
        }
        Effect::RequestQuit(target) => {
            let Some(handle) = crate::windows::any_app_handle() else {
                return dispatch(s, tx, Event::Failed("无法请求退出，请稍后重试。".to_owned()));
            };
            let app = handle.clone();
            let deliver = s.deliverer();
            // Consent keeps every window alive. The helper waits for process exit before copying.
            handle.request_quit_then(rune::QuitReason::User, move |approved| {
                let message = if approved {
                    match dirs::start_data_migration(&target) {
                        Ok(()) => return app.quit(),
                        Err(error) => {
                            app.cancel_quit();
                            format!("无法启动迁移。{error}")
                        }
                    }
                } else {
                    "已取消退出，数据位置未更改。".to_owned()
                };
                deliver(Box::new(move |s: &mut App, tx: &mut Tx| dispatch(s, tx, Event::Failed(message))) as Apply);
            });
        }
    }
}

fn path_label(p: &Pal, path: &Path) -> El {
    text(path.display().to_string())
        .font(UI)
        .color(p.muted)
        .wrap_anywhere()
        .selectable(true)
        .selection_style(p.field_selection)
}

pub(super) fn view(s: &App, p: &Pal) -> El {
    let k = &kit(p);
    let state = s.kernel.slots.get(&LOCATION);
    let open = widgets::button("打开目录", ButtonVariant::Neutral)
        .on_press(|s: &mut App| {
            if let Err(error) = crate::view::location_card::reveal(&dirs::data_location().to_string_lossy()) {
                crate::status_toast::fail(s, "无法打开数据目录", error);
            }
        })
        .build(k)
        .key("data-location-open");
    let title = if dirs::legacy_storage() { "当前版本使用系统默认目录，以下为主数据路径" } else { "当前目录" };
    let current = settings::setting_with(p, "data-current", title, path_label(p, &dirs::data_location()), open, true);
    let change = match state {
        State::Confirm(target, saved) => {
            let cancel = widgets::button("取消", ButtonVariant::Neutral)
                .on_press(|s: &mut App, tx: &mut Tx| dispatch(s, tx, Event::Cancel))
                .build(k)
                .key("data-location-cancel");
            let confirm = widgets::button("退出并迁移", ButtonVariant::Contrast)
                .on_press(|s: &mut App, tx: &mut Tx| dispatch(s, tx, Event::Confirm))
                .build(k)
                .key("data-location-confirm");
            let warning = "请先保存工作并退出其他窗口和 CLI。OpenCode 将停服、复制并校验数据，成功后重启。原数据会保留，项目和 Git 工作树仍在原址，请勿删除旧目录。记住的密码仍由系统保管。";
            let about = col().w_full().gap(8.0)
                .child(path_label(p, target))
                .child(text(warning).font(UI).color(p.text).wrap());
            let about = if *saved { about } else {
                about.child(text("暂时无法更新系统凭据，迁移后可能需要重新登录。").font(UI).color(p.danger).wrap())
            };
            let actions = row().gap(8.0).child(cancel).child(confirm);
            settings::setting_with(p, "data-confirm", "确认迁移到以下目录？", about, actions, true)
        }
        _ => {
            let busy = !matches!(state, State::Idle | State::Failed(_));
            let choose = widgets::button("选择新目录", ButtonVariant::Neutral)
                .disabled(busy)
                .on_press(|s: &mut App, tx: &mut Tx| dispatch(s, tx, Event::Choose))
                .build(k)
                .key("data-location-choose");
            let about = match state {
                State::Failed(message) => text(message.clone()).role("alert").font(UI).color(p.danger).wrap_anywhere(),
                _ => text(match state {
                    State::Quitting => "正在等待所有窗口确认退出…",
                    State::Checking => "正在检查新目录…",
                    _ => "选择一个文件夹，在其中新建 OpenCodeData。确认后才会迁移。",
                }).font(UI).color(p.muted).wrap(),
            };
            settings::setting_with(p, "data-move", "迁移数据", about, choose, true)
        }
    };
    let card = settings::list(p, "data-location-list", vec![current, change]);
    settings::pages::section(p, "settings-data-location", Some("数据存放位置"), card)
}
