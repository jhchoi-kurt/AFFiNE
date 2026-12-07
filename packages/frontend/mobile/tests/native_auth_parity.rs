//! Headless integration tests for native mobile sign-in parity:
//! - Three-state pre-login server version probing (`cached unsupported`, `unknown -> probe`,
//!   `probe unavailable -> fallback`).
//! - UI interactivity and `AccessibilityTree` `disabled` consistency while `native_sign_in_busy`
//!   or `cloud_request_in_flight` is active and after termination (`error`, `idle`, `signedIn`).
//! - Strict `(attempt, origin, sheet_gen)` scoping of OAuth `waiting_oauth` and cancel `idle`
//!   receipts across rapid re-submission and sheet close/reopen.

use std::{
    cell::RefCell,
    future::ready,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::{Poll, Waker},
    time::Duration,
};

use affine_client::{
    SignInStep,
    auth::CaptchaGate,
    remote::{RemoteError, RemoteFuture, ServerProbe, ServerProbePort},
};
use affine_mobile::{
    MobileA11yAction, MobileLocale, MobileSheet, MobileShellView, NativeAuthAction,
    register_mobile_fonts, seed_showcase_state, state::MobileCloudHost,
};
use affine_store::CanonicalOrigin;
use serde_json::json;
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct TestApp {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window_handle: WindowHandle<MobileShellView>,
    headless_win: ui::HeadlessWindow,
}

impl TestApp {
    fn launch_with_state(width: u32, height: u32, state: affine_mobile::MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle_cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();

        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open headless mobile window");
            *handle_out.borrow_mut() = Some(win);
        });

        let window_handle = handle_cell
            .borrow_mut()
            .take()
            .expect("window handle initialized");
        let headless_win = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window registered");

        Self {
            platform,
            app,
            window_handle,
            headless_win,
        }
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| self.window_handle.update(cx, |v, _, cx| f(v, cx)))
            .expect("update shell");
        self.platform.run_until_parked();
        out
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.window_handle.update(cx, |v, _, _| f(v)))
            .expect("read shell")
    }

    fn frame_interactive(&self, id: &str) -> bool {
        self.headless_win.request_frame();
        self.app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .get(id)
                        .is_some_and(|el| el.interactive)
                })
            })
            .expect("read frame snapshot")
    }

    fn a11y_disabled(&self, id: &str) -> bool {
        self.headless_win.request_frame();
        self.read(|v| {
            v.published_a11y_tree()
                .nodes
                .get(id)
                .unwrap_or_else(|| panic!("missing a11y node `{id}`"))
                .state
                .disabled
        })
    }

    fn click_id(&self, id: &str) {
        self.headless_win.request_frame();
        let pt = self
            .app
            .update(|cx| {
                self.window_handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap.elements.get(id).unwrap_or_else(|| {
                        panic!(
                            "element `{id}` missing from FrameSnapshot (keys: {:?})",
                            snap.elements.keys().collect::<Vec<_>>()
                        )
                    });
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .expect("read snapshot");
        self.headless_win.simulate_click(pt);
        self.platform.run_until_parked();
        self.platform.advance_clock(Duration::from_millis(400));
        self.platform.run_until_parked();
        self.headless_win.request_frame();
    }
}

struct PendingReply<T> {
    reply: Option<Result<T, RemoteError>>,
    waker: Option<Waker>,
}

impl<T: 'static> PendingReply<T> {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            reply: None,
            waker: None,
        }))
    }

    fn wait(pending: Arc<Mutex<Self>>) -> RemoteFuture<'static, T> {
        Box::pin(std::future::poll_fn(move |cx| {
            let mut guard = pending.lock().expect("pending lock");
            if let Some(res) = guard.reply.take() {
                return Poll::Ready(res);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        }))
    }

    fn resolve(pending: &Arc<Mutex<Self>>, res: Result<T, RemoteError>) {
        let waker = {
            let mut guard = pending.lock().expect("pending lock");
            guard.reply = Some(res);
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

struct MockProbeHost {
    probe_calls: Arc<AtomicUsize>,
    next_reply: Result<ServerProbe, RemoteError>,
    pending: Option<Arc<Mutex<PendingReply<ServerProbe>>>>,
}

impl ServerProbePort for MockProbeHost {
    fn probe<'a>(&'a mut self, _origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        self.probe_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(pending) = &self.pending {
            return PendingReply::wait(Arc::clone(pending));
        }
        Box::pin(ready(self.next_reply.clone()))
    }
}

impl MobileCloudHost for MockProbeHost {
    fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
        Some(self)
    }
}

static DISPATCH_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static DISPATCH_LOG: OnceLock<Mutex<Vec<(String, &'static str)>>> = OnceLock::new();
static EMAIL_CAPTCHA_LOG: OnceLock<Mutex<Vec<(String, bool)>>> = OnceLock::new();
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);

fn dispatch_guard() -> std::sync::MutexGuard<'static, ()> {
    let guard = DISPATCH_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    DISPATCH_LOG
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("dispatch log")
        .clear();
    EMAIL_CAPTCHA_LOG
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("email captcha log")
        .clear();
    NEXT_ATTEMPT.store(1, Ordering::SeqCst);
    guard
}

fn action_kind(action: &NativeAuthAction) -> &'static str {
    match action {
        NativeAuthAction::OAuth(_) => "oauth",
        NativeAuthAction::Email { .. } => "email",
        NativeAuthAction::Password(_) => "password",
        NativeAuthAction::Code(_) => "code",
        NativeAuthAction::Captcha(_) => "captcha",
        NativeAuthAction::RequestCode => "request_code",
        NativeAuthAction::RequestMagicLink => "request_magic_link",
        NativeAuthAction::Cancel => "cancel",
    }
}

fn record_dispatch(origin: CanonicalOrigin, action: NativeAuthAction) -> Option<u64> {
    if let NativeAuthAction::Email {
        captcha_required, ..
    } = &action
    {
        EMAIL_CAPTCHA_LOG
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
            .expect("email captcha log")
            .push((origin.as_str().to_owned(), *captcha_required));
    }
    let kind = action_kind(&action);
    DISPATCH_LOG
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("dispatch log")
        .push((origin.as_str().to_owned(), kind));
    Some(NEXT_ATTEMPT.fetch_add(1, Ordering::SeqCst))
}

fn take_email_captchas() -> Vec<(String, bool)> {
    let mut guard = EMAIL_CAPTCHA_LOG
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("email captcha log");
    std::mem::take(&mut *guard)
}

fn take_dispatches() -> Vec<(String, &'static str)> {
    let mut guard = DISPATCH_LOG
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .expect("dispatch log");
    std::mem::take(&mut *guard)
}

#[test]
fn native_auth_server_version_gate_covers_cached_unknown_and_unavailable() {
    let _guard = dispatch_guard();

    enum ProbeOutcome {
        CachedUnsupported,
        UnsupportedProbe,
        SupportedProbe,
        UnavailableProbe,
    }

    let triggers = [
        ("oauth", "mobile.sheet.sign_in.oauth.google", "oauth"),
        ("email", "mobile.sheet.sign_in.continue_btn", "email"),
    ];
    let outcomes = [
        (
            "cached unsupported",
            ProbeOutcome::CachedUnsupported,
            0,
            0,
            true,
        ),
        (
            "unknown probed unsupported",
            ProbeOutcome::UnsupportedProbe,
            1,
            0,
            true,
        ),
        (
            "unknown probed supported",
            ProbeOutcome::SupportedProbe,
            1,
            1,
            false,
        ),
        (
            "probe unavailable fallback",
            ProbeOutcome::UnavailableProbe,
            1,
            1,
            false,
        ),
    ];

    for (trigger_name, btn_id, expected_dispatch) in triggers {
        for (case_name, outcome, expected_probes, expected_dispatches, expect_error) in &outcomes {
            let _ = take_dispatches();
            let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
            let server_id = "self-1";
            let config = match outcome {
                ProbeOutcome::CachedUnsupported => Some(json!({ "version": "0.27.4" })),
                _ => None,
            };
            state
                .cloud
                .registry
                .add_self_hosted_server(server_id, "https://self.example.com", config)
                .expect("add server");
            state.cloud.select_server(server_id);
            state.cloud.email_field.set("lin@example.com");
            state.open_sign_in_sheet(None, None, None, 0.0);
            state.settle_animations(500.0);

            let probe_calls = Arc::new(AtomicUsize::new(0));
            let next_reply = match outcome {
                ProbeOutcome::UnsupportedProbe => Ok(ServerProbe {
                    name: "Self-Hosted".to_owned(),
                    version: "0.27.4".to_owned(),
                    captcha_required: false,
                    config: None,
                }),
                ProbeOutcome::SupportedProbe | ProbeOutcome::CachedUnsupported => Ok(ServerProbe {
                    name: "Self-Hosted".to_owned(),
                    version: "0.28.0".to_owned(),
                    captcha_required: false,
                    config: None,
                }),
                ProbeOutcome::UnavailableProbe => Err(RemoteError::TransientNetwork),
            };

            let app = TestApp::launch_with_state(390, 844, state);
            app.update(|v, _| {
                v.set_native_auth_dispatch(record_dispatch);
                v.set_cloud_host(Box::new(MockProbeHost {
                    probe_calls: Arc::clone(&probe_calls),
                    next_reply,
                    pending: None,
                }));
            });

            app.click_id(btn_id);

            let label = format!("{trigger_name} / {case_name}");
            assert_eq!(
                probe_calls.load(Ordering::SeqCst),
                *expected_probes,
                "{label}"
            );
            let dispatches = take_dispatches();
            assert_eq!(
                dispatches.len(),
                *expected_dispatches,
                "{label}: {dispatches:?}"
            );
            if *expected_dispatches > 0 {
                assert_eq!(dispatches[0].1, expected_dispatch, "{label}");
            }
            app.read(|v| {
                assert_eq!(
                    v.state.cloud.sign_in_error.is_some(),
                    *expect_error,
                    "{label}"
                );
                if *expect_error {
                    assert!(!v.state.cloud.native_sign_in_busy, "{label}");
                } else {
                    assert!(v.state.cloud.native_sign_in_busy, "{label}");
                }
            });

            // A supported probe caches the version so a retry does not re-probe.
            if matches!(outcome, ProbeOutcome::SupportedProbe) {
                let origin = "https://self.example.com";
                let err_event = json!({
                    "type": "error",
                    "command": if expected_dispatch == "oauth" { "startOAuth" } else { "signIn" },
                    "origin": origin,
                    "attempt": NEXT_ATTEMPT.load(Ordering::SeqCst) - 1,
                    "message": "temporary failure",
                })
                .to_string();
                app.update(|v, cx| {
                    assert!(v.apply_native_cloud_event(&err_event, cx));
                });
                app.click_id(btn_id);
                assert_eq!(probe_calls.load(Ordering::SeqCst), 1, "{label} cached");
                assert_eq!(take_dispatches().len(), 1, "{label} re-dispatch");
            }
        }
    }

    // Closing the sheet while an unknown-version probe is pending drops the stale probe reply.
    let _ = take_dispatches();
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
    state
        .cloud
        .registry
        .add_self_hosted_server("self-pending", "https://pending.example.com", None)
        .expect("add server");
    state.cloud.select_server("self-pending");
    state.cloud.email_field.set("lin@example.com");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let pending_probe = PendingReply::new();
    let probe_calls = Arc::new(AtomicUsize::new(0));
    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, _| {
        v.set_native_auth_dispatch(record_dispatch);
        v.set_cloud_host(Box::new(MockProbeHost {
            probe_calls: Arc::clone(&probe_calls),
            next_reply: Err(RemoteError::TransientNetwork),
            pending: Some(Arc::clone(&pending_probe)),
        }));
    });
    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1);
    assert!(app.a11y_disabled("mobile.sheet.sign_in.continue_btn"));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.continue_btn"));

    app.update(|v, cx| {
        v.state.close_sheet(500.0);
        v.state.settle_animations(900.0);
        cx.notify();
    });
    app.headless_win.request_frame();
    PendingReply::resolve(
        &pending_probe,
        Ok(ServerProbe {
            name: "Self-Hosted".to_owned(),
            version: "0.28.0".to_owned(),
            captcha_required: false,
            config: None,
        }),
    );
    app.platform.run_until_parked();
    assert!(take_dispatches().is_empty());
    assert!(!app.read(|v| v.state.cloud.native_sign_in_busy));

    // Switching servers mid-probe clears busy state and lets the newly selected server dispatch.
    let _ = take_dispatches();
    let mut switch_state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
    switch_state
        .cloud
        .registry
        .add_self_hosted_server("self-switch-a", "https://switch-a.example.com", None)
        .expect("add server a");
    switch_state
        .cloud
        .registry
        .add_self_hosted_server(
            "self-switch-b",
            "https://switch-b.example.com",
            Some(json!({ "version": "0.28.0", "oauthProviders": ["Google"] })),
        )
        .expect("add server b");
    switch_state.cloud.select_server("self-switch-a");
    switch_state
        .cloud
        .record_server_version("self-switch-b", "0.28.0".to_owned());
    switch_state.open_sign_in_sheet(None, None, None, 0.0);
    switch_state.settle_animations(500.0);

    let pending_switch = PendingReply::new();
    let switch_probe_calls = Arc::new(AtomicUsize::new(0));
    let switch_app = TestApp::launch_with_state(390, 844, switch_state);
    switch_app.update(|v, _| {
        v.set_native_auth_dispatch(record_dispatch);
        v.set_cloud_host(Box::new(MockProbeHost {
            probe_calls: Arc::clone(&switch_probe_calls),
            next_reply: Err(RemoteError::TransientNetwork),
            pending: Some(Arc::clone(&pending_switch)),
        }));
    });
    switch_app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(switch_probe_calls.load(Ordering::SeqCst), 1);
    assert!(switch_app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));

    switch_app.update(|v, cx| {
        v.state.cloud.select_server("self-switch-b");
        cx.notify();
    });
    PendingReply::resolve(
        &pending_switch,
        Ok(ServerProbe {
            name: "Self-Hosted A".to_owned(),
            version: "0.28.0".to_owned(),
            captcha_required: false,
            config: None,
        }),
    );
    switch_app.platform.run_until_parked();
    assert!(take_dispatches().is_empty());
    assert!(!switch_app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(switch_app.frame_interactive("mobile.sheet.sign_in.oauth.google"));
    assert!(!switch_app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));
    switch_app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(
        take_dispatches(),
        vec![("https://switch-b.example.com".to_owned(), "oauth")]
    );
}

#[test]
fn native_sign_in_busy_aligns_ui_interactivity_and_a11y_disabled_state() {
    let _guard = dispatch_guard();
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
    state
        .cloud
        .registry
        .add_self_hosted_server(
            "self-busy",
            "https://busy.example.com",
            Some(json!({ "version": "0.28.0", "oauthProviders": ["Google"] })),
        )
        .expect("add server");
    state.cloud.select_server("self-busy");
    state
        .cloud
        .record_server_version("self-busy", "0.28.0".to_owned());
    state.cloud.email_field.set("lin@example.com");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, _| {
        v.set_native_auth_dispatch(record_dispatch);
    });

    // Idle state: both UI and A11y controls are enabled.
    assert!(app.frame_interactive("mobile.sheet.sign_in.oauth.google"));
    assert!(app.frame_interactive("mobile.sheet.sign_in.continue_btn"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.continue_btn"));

    // Click continue: enters busy state -> UI non-interactive + A11y disabled, repeat click ignored.
    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert_eq!(take_dispatches().len(), 1);
    assert!(app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.oauth.google"));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.continue_btn"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.continue_btn"));

    app.click_id("mobile.sheet.sign_in.continue_btn");
    app.click_id("mobile.sheet.sign_in.oauth.google");
    app.update(|v, cx| {
        v.perform_a11y_action(
            "mobile.sheet.sign_in.continue_btn",
            MobileA11yAction::Activate,
            cx,
        );
    });
    assert!(take_dispatches().is_empty());

    // EnteringPassword step restores interactivity; password submit disables submit + forgot_password.
    let origin = "https://busy.example.com";
    let step_pw = json!({
        "type": "signInStep",
        "step": "entering_password",
        "origin": origin,
        "attempt": 1,
        "resendDelayMs": 0
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&step_pw, cx));
        v.state.cloud.password_field.set("secret-pass");
        cx.notify();
    });
    assert!(!app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(app.frame_interactive("mobile.sheet.sign_in.submit_btn"));
    assert!(app.frame_interactive("mobile.sheet.sign_in.forgot_password_btn"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.submit_btn"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.forgot_password_btn"));

    app.click_id("mobile.sheet.sign_in.submit_btn");
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "password")]);
    assert!(!app.frame_interactive("mobile.sheet.sign_in.submit_btn"));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.forgot_password_btn"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.submit_btn"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.forgot_password_btn"));

    // Error terminates busy state and restores interaction.
    let err_pw = json!({
        "type": "error",
        "command": "signIn",
        "origin": origin,
        "attempt": 2,
        "message": "Invalid password"
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&err_pw, cx));
    });
    assert!(!app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(app.frame_interactive("mobile.sheet.sign_in.submit_btn"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.submit_btn"));

    // Captcha gate preserves MagicLink vs VerificationCode.
    let step_captcha = json!({
        "type": "signInStep",
        "step": "solving_captcha",
        "captchaGate": "magic_link",
        "origin": origin,
        "attempt": 2,
        "resendDelayMs": 0
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&step_captcha, cx));
    });
    assert!(app.read(|v| matches!(
        v.state.cloud.sign_in_step(),
        Some(SignInStep::SolvingCaptcha {
            gate: CaptchaGate::MagicLink { .. },
            ..
        })
    )));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.submit_btn"));

    // SignedIn clears busy state and closes the sheet cleanly.
    let signed_in = json!({
        "type": "signedIn",
        "origin": origin,
        "userId": "u1",
        "access": "active",
        "attempt": 2
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&signed_in, cx));
    });
    app.read(|v| {
        assert!(!v.state.cloud.native_sign_in_busy);
        assert_eq!(v.state.active_sheet, MobileSheet::None);
    });
}

#[test]
fn native_oauth_cancel_completion_is_scoped_to_attempt_origin_and_sheet_gen() {
    let _guard = dispatch_guard();
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
    state
        .cloud
        .registry
        .add_self_hosted_server(
            "self-oauth",
            "https://oauth.example.com",
            Some(json!({ "version": "0.28.0", "oauthProviders": ["Google", "Apple"] })),
        )
        .expect("add server");
    state.cloud.select_server("self-oauth");
    state
        .cloud
        .record_server_version("self-oauth", "0.28.0".to_owned());
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, _| {
        v.set_native_auth_dispatch(record_dispatch);
    });

    // 1. Start OAuth A (attempt = 1) -> enters WaitingOAuth; cancel receipt for A returns to Idle
    //    and lets the user immediately start a fresh attempt.
    let origin = "https://oauth.example.com";
    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "oauth")]);
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));

    let waiting_a = json!({
        "type": "signInStep",
        "step": "waiting_oauth",
        "provider": "google",
        "origin": origin,
        "attempt": 1,
        "resendDelayMs": 0
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&waiting_a, cx));
    });
    app.read(|v| {
        assert!(v.state.cloud.native_sign_in_busy);
        assert!(matches!(
            v.state.cloud.sign_in_step(),
            Some(SignInStep::WaitingOAuth { .. })
        ));
    });
    assert!(!app.frame_interactive("mobile.sheet.sign_in.oauth.google"));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.oauth.apple"));
    assert!(!app.frame_interactive("mobile.sheet.sign_in.continue_btn"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.continue_btn"));
    app.click_id("mobile.sheet.sign_in.oauth.apple");
    app.click_id("mobile.sheet.sign_in.oauth.google");
    app.click_id("mobile.sheet.sign_in.continue_btn");
    assert!(take_dispatches().is_empty());

    let cancel_a = json!({
        "type": "signInStep",
        "step": "idle",
        "origin": origin,
        "attempt": 1,
        "resendDelayMs": 0
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&cancel_a, cx));
    });
    app.read(|v| {
        assert!(!v.state.cloud.native_sign_in_busy);
        assert_eq!(v.state.cloud.sign_in_step(), Some(&SignInStep::Idle));
    });
    assert!(app.frame_interactive("mobile.sheet.sign_in.oauth.apple"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));

    // An error emitted during WaitingOAuth also clears busy state and restores UI + A11y.
    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "oauth")]);
    let waiting_err = json!({
        "type": "signInStep",
        "step": "waiting_oauth",
        "provider": "google",
        "origin": origin,
        "attempt": 2,
        "resendDelayMs": 0
    })
    .to_string();
    let oauth_err = json!({
        "type": "error",
        "command": "startOAuth",
        "origin": origin,
        "attempt": 2,
        "message": "OAuth cancelled"
    })
    .to_string();
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&waiting_err, cx));
    });
    assert!(app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));
    app.update(|v, cx| {
        assert!(v.apply_native_cloud_event(&oauth_err, cx));
    });
    assert!(!app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(app.frame_interactive("mobile.sheet.sign_in.oauth.apple"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));

    // 2. Start OAuth B (attempt = 3); late events from A (attempt = 1) or wrong origin MUST NOT
    //    clear B's busy state!
    app.click_id("mobile.sheet.sign_in.oauth.apple");
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "oauth")]);
    assert!(app.read(|v| v.state.cloud.native_sign_in_busy));
    assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));

    let wrong_origin_cancel = json!({
        "type": "signInStep",
        "step": "idle",
        "origin": "https://other.example.com",
        "attempt": 3,
        "resendDelayMs": 0
    })
    .to_string();
    for stale in [&waiting_a, &cancel_a, &wrong_origin_cancel] {
        app.update(|v, cx| {
            assert!(!v.apply_native_cloud_event(stale, cx));
        });
        assert!(
            app.read(|v| v.state.cloud.native_sign_in_busy),
            "stale event `{stale}` cleared B's busy state"
        );
        assert!(app.a11y_disabled("mobile.sheet.sign_in.oauth.apple"));
    }

    // 3. Close and reopen the sheet on the same origin (sheet_gen increments):
    //    reconcile cancels B, reopened sheet is clean, and late receipts from B are ignored.
    app.update(|v, cx| {
        v.state.close_sheet(500.0);
        v.state.settle_animations(900.0);
        cx.notify();
    });
    app.headless_win.request_frame();
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "cancel")]);

    app.update(|v, cx| {
        v.state.open_sign_in_sheet(None, None, None, 1000.0);
        v.state.settle_animations(1500.0);
        cx.notify();
    });
    let late_b = json!({
        "type": "signInStep",
        "step": "waiting_oauth",
        "origin": origin,
        "attempt": 3,
        "resendDelayMs": 0
    })
    .to_string();
    let late_b_idle = json!({
        "type": "signInStep",
        "step": "idle",
        "origin": origin,
        "attempt": 3,
        "resendDelayMs": 0
    })
    .to_string();
    for stale in [&late_b, &late_b_idle] {
        app.update(|v, cx| {
            assert!(!v.apply_native_cloud_event(stale, cx));
        });
    }
    app.read(|v| {
        assert!(!v.state.cloud.native_sign_in_busy);
        assert_eq!(v.state.cloud.sign_in_step(), Some(&SignInStep::Idle));
    });
    assert!(app.frame_interactive("mobile.sheet.sign_in.oauth.google"));
    assert!(!app.a11y_disabled("mobile.sheet.sign_in.oauth.google"));

    // Re-tapping on the reopened sheet immediately dispatches a new request.
    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(take_dispatches(), vec![(origin.to_owned(), "oauth")]);
    assert!(app.read(|v| v.state.cloud.native_sign_in_busy));
}

struct OriginRoutingProbeHost {
    calls: Arc<AtomicUsize>,
    hang_origin: String,
    hang_pending: Arc<Mutex<PendingReply<ServerProbe>>>,
    captcha_config: Option<serde_json::Value>,
}

impl ServerProbePort for OriginRoutingProbeHost {
    fn probe<'a>(&'a mut self, origin: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if origin.as_str() == self.hang_origin {
            return PendingReply::wait(Arc::clone(&self.hang_pending));
        }
        if origin.as_str() == "https://captcha.example.com" {
            return Box::pin(ready(Ok(ServerProbe {
                name: "Captcha Server".to_owned(),
                version: "0.28.0".to_owned(),
                captcha_required: true,
                config: self.captcha_config.clone(),
            })));
        }
        Box::pin(ready(Ok(ServerProbe {
            name: "Unsupported Server".to_owned(),
            version: "0.27.4".to_owned(),
            captcha_required: false,
            config: None,
        })))
    }
}

impl MobileCloudHost for OriginRoutingProbeHost {
    fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
        Some(self)
    }
}

#[test]
fn native_probe_checkout_contention_fails_closed_and_propagates_captcha() {
    let _guard = dispatch_guard();

    // Repro 1: Server A holds HostCheckout -> switching to unprobed 0.27.4 Server B MUST fail
    // closed instead of bypassing the pre-login version gate (`dispatches_on_unsupported_0_27_4 == 0`).
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
    state
        .cloud
        .registry
        .add_self_hosted_server("hang-a", "https://hang-a.example.com", None)
        .expect("add hang-a");
    state
        .cloud
        .registry
        .add_self_hosted_server("unsupported-b", "https://unsupported-b.example.com", None)
        .expect("add unsupported-b");
    state.cloud.select_server("hang-a");
    state.open_sign_in_sheet(None, None, None, 0.0);
    state.settle_animations(500.0);

    let calls = Arc::new(AtomicUsize::new(0));
    let hang_pending = PendingReply::new();
    let app = TestApp::launch_with_state(390, 844, state);
    app.update(|v, _| {
        v.set_native_auth_dispatch(record_dispatch);
        v.set_cloud_host(Box::new(OriginRoutingProbeHost {
            calls: Arc::clone(&calls),
            hang_origin: "https://hang-a.example.com".to_owned(),
            hang_pending: Arc::clone(&hang_pending),
            captcha_config: None,
        }));
    });

    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(take_dispatches().is_empty());

    app.update(|v, cx| {
        v.state.cloud.select_server("unsupported-b");
        cx.notify();
    });
    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert!(
        take_dispatches().is_empty(),
        "unprobed 0.27.4 server bypassed version check while HostCheckout busy"
    );
    app.read(|v| {
        assert_eq!(
            v.state.cloud.sign_in_error.as_deref(),
            Some("Server port is busy.")
        );
        assert!(!v.state.cloud.native_sign_in_busy);
    });

    // Once HostCheckout returns, retrying Server B probes 0.27.4 and blocks unsupported version.
    PendingReply::resolve(
        &hang_pending,
        Ok(ServerProbe {
            name: "Hang A".to_owned(),
            version: "0.28.0".to_owned(),
            captcha_required: false,
            config: None,
        }),
    );
    app.platform.run_until_parked();
    app.click_id("mobile.sheet.sign_in.oauth.google");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(take_dispatches().is_empty());
    app.read(|v| {
        assert_eq!(
            v.state.cloud.sign_in_error.as_deref(),
            Some(v.state.locale().strings().server_unsupported_version_error)
        );
        assert!(!v.state.cloud.native_sign_in_busy);
    });

    // Repro 2: Unknown-version 0.28.0 server with Captcha propagates `captcha_required == true`
    // on the very first email submission (both with and without embedded config JSON).
    for config in [
        Some(json!({ "version": "0.28.0", "features": ["Captcha"] })),
        None,
    ] {
        let _ = take_dispatches();
        let _ = take_email_captchas();
        let mut state2 = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-07");
        state2
            .cloud
            .registry
            .add_self_hosted_server("captcha-srv", "https://captcha.example.com", None)
            .expect("add captcha server");
        state2.cloud.select_server("captcha-srv");
        state2.cloud.email_field.set("lin@example.com");
        state2.open_sign_in_sheet(None, None, None, 0.0);
        state2.settle_animations(500.0);

        let calls2 = Arc::new(AtomicUsize::new(0));
        let app2 = TestApp::launch_with_state(390, 844, state2);
        app2.update(|v, _| {
            v.set_native_auth_dispatch(record_dispatch);
            v.set_cloud_host(Box::new(OriginRoutingProbeHost {
                calls: Arc::clone(&calls2),
                hang_origin: "https://unused-hang.example.com".to_owned(),
                hang_pending: PendingReply::new(),
                captcha_config: config,
            }));
        });

        app2.click_id("mobile.sheet.sign_in.continue_btn");
        assert_eq!(calls2.load(Ordering::SeqCst), 1);
        assert_eq!(
            take_email_captchas(),
            vec![("https://captcha.example.com".to_owned(), true)],
            "first email dispatch must propagate probe captcha_required=true"
        );
        // Subsequent retry uses cached probed_captcha_servers without re-probing.
        let err_event = json!({
            "type": "error",
            "command": "signIn",
            "origin": "https://captcha.example.com",
            "attempt": NEXT_ATTEMPT.load(Ordering::SeqCst) - 1,
            "message": "temporary failure",
        })
        .to_string();
        app2.update(|v, cx| {
            assert!(v.apply_native_cloud_event(&err_event, cx));
        });
        app2.click_id("mobile.sheet.sign_in.continue_btn");
        assert_eq!(calls2.load(Ordering::SeqCst), 1);
        assert_eq!(
            take_email_captchas(),
            vec![("https://captcha.example.com".to_owned(), true)],
            "cached retry must preserve captcha_required=true"
        );
    }
}
