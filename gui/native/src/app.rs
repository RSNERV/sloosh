//! The app's window: first run, the lock screen and, once unlocked, the
//! unlock methods. Release 1 adds hosts and settings around it. The layout
//! follows the app prototype.

use std::future::Future;
use std::time::Duration;

use nsh_base::theme;
use nsh_core::{
    element::desktop::{restart, window},
    prelude::*,
};
use sloosh::client::{DaemonClient, daemon_was_replaced, stop_daemon};
use sloosh::daemon::vault;
use sloosh::daemon_discovery::daemon_executable;
use sloosh::local_approval::{PinStatus, PinStore};
use sloosh::native_approval::{self, NativeApprovalError};
use sloosh::proto::{Request, Response, SecretString};
use sloosh::transport::unix::resolve_socket_path;

use crate::ui::{Emphasis, action, icon, icon_action, icons};

const REFRESH: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
enum Service {
    Starting,
    Running,
    /// An upgrade replaced the running daemon's program or, with `app`, this
    /// app's own. The helper refuses a replaced app, so it can't unlock.
    Replaced {
        app: bool,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Vault {
    Missing,
    Locked,
    Unlocked {
        hosts: usize,
        pin: bool,
        touch_id: bool,
    },
}

/// Whether Touch ID unlocks the vault. Linux has no biometric unlock.
async fn touch_id_enrolled() -> bool {
    cfg!(target_os = "macos")
        && native_approval::status()
            .await
            .is_ok_and(|status| status.touch_id_enrolled)
}

type Outcome<T> = Result<T, String>;
type Work = std::pin::Pin<Box<dyn Future<Output = Outcome<Vault>> + Send>>;

/// What the window says about a failed action. Cancelling is not a failure,
/// so it says nothing.
fn describe(error: NativeApprovalError) -> String {
    match error {
        NativeApprovalError::Cancelled => String::new(),
        NativeApprovalError::Vault(vault::VaultError::WrongPassword) => {
            "Wrong Master Password. Try again.".into()
        }
        NativeApprovalError::Helper(message) => message,
        error => error.to_string(),
    }
}

fn client() -> anyhow::Result<DaemonClient> {
    Ok(DaemonClient::new(
        resolve_socket_path(),
        daemon_executable()?,
    ))
}

/// Whether an upgrade put a new program where this one started from.
fn app_was_replaced() -> bool {
    cfg!(target_os = "linux")
        && std::env::current_exe().is_ok_and(|running| !running.exists())
        && nsh_core::restart::program_path().is_ok_and(|installed| installed.exists())
}

async fn service() -> Service {
    if app_was_replaced() {
        return Service::Replaced { app: true };
    }
    let status = async { client()?.status().await }.await;
    match status {
        Ok(_) => Service::Running,
        Err(error) if daemon_was_replaced(&error) => Service::Replaced { app: false },
        Err(error) => Service::Failed(format!("{error:#}")),
    }
}

/// Stop a replaced daemon and start the installed one. A daemon that is
/// already the new one keeps running, with its sessions.
async fn update_service() -> Outcome<()> {
    let client = client().map_err(|error| format!("{error:#}"))?;
    for attempt in 0..50 {
        match client.status().await {
            Err(error) if daemon_was_replaced(&error) => {}
            // The window reports any other failure.
            _ => return Ok(()),
        }
        if attempt == 0 {
            stop_daemon(&resolve_socket_path())
                .await
                .map_err(|error| format!("{error:#}"))?;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("The old service didn\u{2019}t stop. Try again.".into())
}

/// Open the vault. Argon2id runs on a blocking thread, never on the window's.
async fn open(password: SecretString) -> Outcome<Vault> {
    let hosts = tokio::task::spawn_blocking(move || {
        vault::list_entries(password.expose_secret().as_bytes())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| describe(error.into()))?;
    let pin = matches!(
        PinStore::current_user().status(),
        Ok(PinStatus::Ready | PinStatus::Locked { .. })
    );
    Ok(Vault::Unlocked {
        hosts: hosts.len(),
        pin,
        touch_id: touch_id_enrolled().await,
    })
}

/// Unlock by Touch ID, then PIN, when they are on. Cancelling Touch ID moves
/// on to PIN. PIN needs the stored credential, so without it the Master
/// Password takes over and the window says why.
async fn unlock() -> Outcome<Vault> {
    if touch_id_enrolled().await {
        match native_approval::unlock_with_touch_id().await {
            Ok(password) => return open(password).await,
            // Helper covers Touch ID failing or changed fingerprints.
            Err(
                NativeApprovalError::Cancelled
                | NativeApprovalError::NotEnrolled
                | NativeApprovalError::Helper(_),
            ) => {}
            Err(error) => return Err(describe(error)),
        }
    }
    let mut purpose = "Unlock sloosh";
    if matches!(PinStore::current_user().status(), Ok(PinStatus::Ready)) {
        match native_approval::unlock_with_pin().await {
            Ok(password) => return open(password).await,
            Err(NativeApprovalError::CredentialStoreLocked) => purpose = "Keyring is locked",
            Err(NativeApprovalError::CredentialStore(_)) => purpose = "Keyring is unavailable",
            // Cancelling the PIN window leaves the Master Password.
            Err(NativeApprovalError::NotEnrolled | NativeApprovalError::Cancelled) => {}
            Err(error) => return Err(describe(error)),
        }
    }
    let password = native_approval::prompt_master_password(purpose, false)
        .await
        .map_err(describe)?;
    open(password).await
}

async fn unlock_with_master_password() -> Outcome<Vault> {
    let password = native_approval::prompt_master_password("Unlock sloosh", false)
        .await
        .map_err(describe)?;
    open(password).await
}

async fn create() -> Outcome<Vault> {
    let password = native_approval::prompt_master_password("Create vault", true)
        .await
        .map_err(describe)?;
    let response = async {
        client()?
            .request(&Request::InitVault {
                master_password: password.clone(),
            })
            .await
    }
    .await
    .map_err(|error| format!("{error:#}"))?;
    match response {
        Response::Ok => open(password).await,
        Response::Error { message } => Err(message),
        _ => Err("unexpected reply while creating the vault".into()),
    }
}

async fn turn_on_pin() -> Outcome<Vault> {
    let password = native_approval::prompt_master_password("Turn on PIN", false)
        .await
        .map_err(describe)?;
    open(password.clone()).await?;
    let pin = native_approval::prompt_pin().await.map_err(describe)?;
    native_approval::store_pin_credential(&password)
        .await
        .map_err(describe)?;
    let enrolled = tokio::task::spawn_blocking(move || PinStore::current_user().enroll(&pin))
        .await
        .map_err(|error| error.to_string())?;
    if let Err(error) = enrolled {
        let _ = native_approval::remove_pin_credential().await;
        return Err(error.to_string());
    }
    open(password).await
}

async fn turn_on_touch_id() -> Outcome<Vault> {
    let password = native_approval::prompt_master_password("Turn on Touch ID", false)
        .await
        .map_err(describe)?;
    // Enrolling checks the password against the vault before Touch ID asks.
    native_approval::enroll(&password).await.map_err(describe)?;
    open(password).await
}

#[component]
pub fn App() -> impl IntoElement {
    window()
        .id("main")
        .title("sloosh")
        .default_size(size(px(560.0), px(420.0)))
        .content(content)
}

/// How the lock screen offers to unlock, from the PIN file and Touch ID.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Quick {
    None,
    TouchId,
    Pin,
    PinWait(u64),
    PinLockedOut,
}

fn quick(touch_id: bool, pin: &Result<PinStatus, String>) -> Quick {
    match pin {
        _ if touch_id => Quick::TouchId,
        Ok(PinStatus::Ready) => Quick::Pin,
        Ok(PinStatus::Locked { remaining_secs }) => Quick::PinWait(*remaining_secs),
        Ok(PinStatus::Disabled) => Quick::PinLockedOut,
        _ => Quick::None,
    }
}

fn mmss(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The prototype's round badge: a muted circle with an icon in the middle.
fn badge(paths: &'static str) -> impl IntoElement {
    view()
        .w(px(44.0))
        .h(px(44.0))
        .rounded_full()
        .items_center()
        .justify_center()
        .bg(move || theme().muted)
        .text_color(move || theme().foreground)
        .child(icon(paths, 18.0))
}

fn title(value: impl Fn() -> &'static str + 'static) -> impl IntoElement {
    text(value)
        .text_size(px(15.0))
        .line_height(px(22.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().foreground)
}

fn note(value: impl Fn() -> String + 'static, color: fn() -> AdaptiveColor) -> impl IntoElement {
    text(value)
        .max_w(px(360.0))
        .text_center()
        .text_size(px(12.0))
        .line_height(px(18.0))
        .text_color(color)
}

fn muted() -> AdaptiveColor {
    theme().muted_foreground
}

fn destructive() -> AdaptiveColor {
    theme().destructive
}

fn content() -> impl IntoElement {
    let running = signal(Service::Starting);
    let opened = signal(if vault::exists() {
        Vault::Locked
    } else {
        Vault::Missing
    });
    let busy = signal(false);
    let problem = signal(None::<String>);
    // Why the vault is locked. Locking by hand needs no reason.
    let reason = signal("Sloosh started");
    let touch_id = signal(false);
    let pin = signal(Ok::<PinStatus, String>(PinStatus::NotConfigured));

    spawn(async move {
        loop {
            // `background` runs on NSH's own Tokio runtime.
            if let Ok(service) = background(service()).await {
                running.set(service);
            }
            timer(REFRESH).await;
        }
    });
    // Touch ID status asks the helper, so it is read once and after changes.
    spawn(async move {
        if let Ok(enrolled) = background(touch_id_enrolled()).await {
            touch_id.set(enrolled);
        }
    });
    // The PIN file is small and local; reading it every second keeps the
    // PIN wait counting down.
    spawn(async move {
        loop {
            let read = background(async {
                PinStore::current_user()
                    .status()
                    .map_err(|error| error.to_string())
            })
            .await;
            if let Ok(status) = read {
                pin.set(status);
            }
            timer(Duration::from_secs(1)).await;
        }
    });

    #[derive(Clone, Copy)]
    struct State {
        busy: Signal<bool>,
        problem: Signal<Option<String>>,
        opened: Signal<Vault>,
        touch_id: Signal<bool>,
    }
    let state = State {
        busy,
        problem,
        opened,
        touch_id,
    };

    fn start<F>(state: State, work: F)
    where
        F: Future<Output = Outcome<Vault>> + Send + 'static,
    {
        state.busy.set(true);
        state.problem.set(None);
        spawn(async move {
            match background(work).await {
                Ok(Ok(vault)) => {
                    if let Vault::Unlocked { touch_id, .. } = vault {
                        state.touch_id.set(touch_id);
                    }
                    state.opened.set(vault)
                }
                Ok(Err(error)) => state.problem.set(Some(error).filter(|e| !e.is_empty())),
                Err(error) => state.problem.set(Some(error.to_string())),
            }
            state.busy.set(false);
        });
    }

    // A replaced app can't unlock until it restarts.
    let blocked = computed(move || busy.get() || running.get() == Service::Replaced { app: true });
    let confirming = signal(false);
    let update = move || {
        busy.set(true);
        problem.set(None);
        spawn(async move {
            match background(update_service()).await {
                Ok(Ok(())) if app_was_replaced() => return restart(),
                Ok(Ok(())) => {
                    if let Ok(service) = background(service()).await {
                        running.set(service);
                    }
                }
                Ok(Err(error)) => problem.set(Some(error)),
                Err(error) => problem.set(Some(error.to_string())),
            }
            confirming.set(false);
            busy.set(false);
        });
    };

    let way = computed(move || quick(touch_id.get(), &pin.get()));
    let error_line = move || {
        when(
            move || problem.get().is_some(),
            move || note(move || problem.get().unwrap_or_default(), destructive),
        )
    };

    let first_run = move || {
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .child(badge(icons::LOCK))
            .child(title(|| "Create your vault"))
            .child(note(
                || {
                    "Hosts, passwords and keys are encrypted with a Master Password. \
                     It can\u{2019}t be recovered."
                        .into()
                },
                muted,
            ))
            .child(view().h(px(4.0)))
            .child(icon_action(
                Some(icons::LOCK),
                || "Create vault".into(),
                Emphasis::Solid,
                move || blocked.get(),
                move || start(state, create()),
            ))
            .child(error_line())
    };

    let lock_screen = move || {
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .child(badge(icons::LOCK))
            .child(title(move || match way.get() {
                Quick::PinLockedOut => "PIN locked",
                _ => "Locked",
            }))
            .child(when(
                move || !reason.get().is_empty() || way.get() == Quick::PinLockedOut,
                move || {
                    note(
                        move || match way.get() {
                            Quick::PinLockedOut => {
                                "Too many wrong PINs. Unlock with the Master Password, \
                                 then turn PIN on again."
                                    .into()
                            }
                            _ => reason.get().into(),
                        },
                        muted,
                    )
                },
            ))
            .child(view().h(px(4.0)))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.0))
                    .child(when(
                        move || way.get() == Quick::TouchId,
                        move || {
                            icon_action(
                                Some(icons::FINGER),
                                || "Unlock with Touch ID".into(),
                                Emphasis::Solid,
                                move || blocked.get(),
                                move || start(state, unlock()),
                            )
                        },
                    ))
                    .child(when(
                        move || matches!(way.get(), Quick::Pin | Quick::PinWait(_)),
                        move || {
                            icon_action(
                                Some(icons::LOCK),
                                move || match way.get() {
                                    Quick::PinWait(secs) => format!("PIN in {}", mmss(secs)),
                                    _ => "Unlock with PIN".into(),
                                },
                                Emphasis::Solid,
                                move || blocked.get() || matches!(way.get(), Quick::PinWait(_)),
                                move || start(state, unlock()),
                            )
                        },
                    ))
                    .child(when(
                        move || matches!(way.get(), Quick::None | Quick::PinLockedOut),
                        move || {
                            icon_action(
                                Some(icons::LOCK),
                                || "Unlock with Master Password".into(),
                                Emphasis::Solid,
                                move || blocked.get(),
                                move || start(state, unlock_with_master_password()),
                            )
                        },
                    ))
                    .child(when(
                        move || {
                            matches!(way.get(), Quick::TouchId | Quick::Pin | Quick::PinWait(_))
                        },
                        move || {
                            action(
                                || "Use Master Password",
                                Emphasis::Outline,
                                move || blocked.get(),
                                move || start(state, unlock_with_master_password()),
                            )
                        },
                    )),
            )
            .child(error_line())
    };

    // One row of the Unlock section: a name, then On or a button.
    let method = move |name: &'static str, on: Memo<bool>, turn_on: fn() -> Work| {
        view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .min_h(px(44.0))
            .border_t_1()
            .border_color(move || theme().border)
            .child(
                text(name)
                    .flex_1()
                    .text_size(px(13.0))
                    .text_color(move || theme().foreground),
            )
            .child(when(
                move || on.get(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .text_color(muted)
                        .child(icon(icons::CHECK, 14.0))
                        .child(text("On").text_size(px(12.0)).text_color(muted))
                },
            ))
            .child(when(
                move || !on.get(),
                move || {
                    action(
                        || "Turn on",
                        Emphasis::Outline,
                        move || blocked.get(),
                        move || start(state, turn_on()),
                    )
                },
            ))
    };

    let unlocked = move || {
        let hosts = computed(move || match opened.get() {
            Vault::Unlocked { hosts, .. } => hosts,
            _ => 0,
        });
        let touch_on =
            computed(move || matches!(opened.get(), Vault::Unlocked { touch_id: true, .. }));
        let pin_on = computed(move || matches!(opened.get(), Vault::Unlocked { pin: true, .. }));
        view()
            .flex_1()
            .w_full()
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .h(px(44.0))
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(move || theme().border)
                    .child(
                        text(move || match hosts.get() {
                            1 => "1 host".to_owned(),
                            n => format!("{n} hosts"),
                        })
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(move || theme().foreground),
                    )
                    .child(icon_action(
                        Some(icons::LOCK),
                        || "Lock".into(),
                        Emphasis::Outline,
                        move || busy.get(),
                        move || {
                            problem.set(None);
                            reason.set("");
                            opened.set(Vault::Locked)
                        },
                    )),
            )
            .child(
                view()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .child(badge(icons::SERVER))
                    .child(title(move || {
                        if hosts.get() == 0 {
                            "No hosts"
                        } else {
                            "Hosts"
                        }
                    }))
                    .child(note(|| "Hosts come with release 1.".into(), muted)),
            )
            .child(
                view()
                    .w_full()
                    .max_w(px(420.0))
                    .self_center()
                    .px(px(16.0))
                    .pb(px(16.0))
                    .child(
                        text("Unlock")
                            .text_size(px(13.0))
                            .line_height(px(28.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || theme().foreground),
                    )
                    .child(when(
                        || cfg!(target_os = "macos"),
                        move || method("Touch ID", touch_on, || Box::pin(turn_on_touch_id())),
                    ))
                    .child(method("PIN", pin_on, || Box::pin(turn_on_pin())))
                    .child(error_line()),
            )
    };

    view()
        .flex_1()
        .w_full()
        .bg(move || theme().background)
        .child(when(
            move || matches!(running.get(), Service::Failed(_)),
            move || {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .py(px(8.0))
                    .text_color(destructive)
                    .child(icon(icons::ALERT, 16.0))
                    .child(
                        text(move || match running.get() {
                            Service::Failed(error) => error,
                            _ => String::new(),
                        })
                        .flex_1()
                        .text_size(px(12.0))
                        .text_color(destructive),
                    )
            },
        ))
        .child(when(
            move || matches!(running.get(), Service::Replaced { .. }),
            move || {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(16.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(move || theme().border)
                    .child(
                        text(move || {
                            if confirming.get() {
                                "May interrupt sessions and forwards"
                            } else {
                                "Sloosh was updated"
                            }
                        })
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(move || theme().foreground),
                    )
                    .child(when(
                        move || confirming.get(),
                        move || {
                            action(
                                || "Later",
                                Emphasis::Outline,
                                move || busy.get(),
                                move || confirming.set(false),
                            )
                        },
                    ))
                    .child(action(
                        move || {
                            if confirming.get() {
                                "Restart now"
                            } else {
                                "Restart to update"
                            }
                        },
                        Emphasis::Solid,
                        move || busy.get(),
                        move || {
                            if confirming.get_untracked() {
                                update()
                            } else {
                                confirming.set(true)
                            }
                        },
                    ))
            },
        ))
        .child(when(move || opened.get() == Vault::Missing, first_run))
        .child(when(move || opened.get() == Vault::Locked, lock_screen))
        .child(when(
            move || matches!(opened.get(), Vault::Unlocked { .. }),
            unlocked,
        ))
}
