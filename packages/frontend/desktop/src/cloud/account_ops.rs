//! Cloud account quota, active device sessions, and workspace sync-reset actions.

use std::{cell::RefCell, rc::Rc};

use affine_client::{
    auth::AccountAccess,
    remote::{AccountSecurity as AccountSignInMeta, Quota, RemoteError, SessionInfo},
};
use affine_store::AccountScope;
use ui::Context;

use super::{DesktopCloudServices, controller::DesktopCloud};
use crate::{DesktopShellView, doc_store::WorkspaceKind};

pub(super) fn services_mut(
    services: &mut Rc<RefCell<Box<dyn DesktopCloudServices>>>,
) -> Result<&mut (dyn DesktopCloudServices + 'static), RemoteError> {
    Rc::get_mut(services)
        .map(|services| services.get_mut().as_mut())
        .ok_or(RemoteError::TransientNetwork)
}

/// Cached quota and active-session state for one signed-in cloud account.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountSecurityState {
    pub quota: Option<Quota>,
    pub quota_loading: bool,
    pub quota_error: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub sessions_loaded: bool,
    pub sessions_loading: bool,
    pub sessions_error: Option<String>,
    pub revoking_session_id: Option<String>,
}

impl DesktopCloud {
    pub(super) fn publish_account_security(&self, state: &mut super::DesktopCloudState) {
        state.session_ids = state
            .access
            .keys()
            .filter_map(|scope| {
                self.coordinator
                    .session_id(scope)
                    .map(|id| (scope.clone(), id.to_owned()))
            })
            .collect();
        state
            .account_security
            .retain(|scope, _| self.coordinator.access(scope) != AccountAccess::SignedOut);
        state
            .settings
            .retain_active(|scope| self.coordinator.access(scope) == AccountAccess::Active);
    }

    pub(super) async fn fetch_quota(&mut self, scope: &AccountScope) -> Result<Quota, RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?.quota(scope).await
    }

    pub(super) async fn fetch_sessions(
        &mut self,
        scope: &AccountScope,
    ) -> Result<Vec<SessionInfo>, RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?.sessions(scope).await
    }

    pub(super) async fn revoke_session(
        &mut self,
        scope: &AccountScope,
        session_id: &str,
    ) -> Result<(), RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?
            .sign_out(scope, session_id)
            .await
    }
}

impl super::DesktopCloudState {
    pub(crate) fn current_session_id(&self, scope: &AccountScope) -> Option<&str> {
        self.session_ids.get(scope).map(String::as_str)
    }
}

fn format_account_security_error(error: &RemoteError) -> String {
    match error {
        RemoteError::Protocol(_) => {
            "The server returned an unexpected response. Please try again.".to_owned()
        }
        RemoteError::TransientNetwork => {
            "Network temporarily unavailable. Please try again.".to_owned()
        }
        RemoteError::RateLimited { .. } => {
            "Too many requests. Please wait a moment and try again.".to_owned()
        }
        RemoteError::SessionExpired => "Your session has expired. Please sign in again.".to_owned(),
        RemoteError::PermissionRevoked => {
            "You no longer have permission to perform this action.".to_owned()
        }
        RemoteError::ReadOnly => "This account resource is read-only.".to_owned(),
        other => other.to_string(),
    }
}

impl DesktopShellView {
    pub(crate) fn apply_account_security_result(
        &mut self,
        scope: AccountScope,
        expected_generation: Option<u64>,
        quota: Option<Result<Quota, RemoteError>>,
        sessions: Option<Result<Vec<SessionInfo>, RemoteError>>,
        sign_in: Option<Result<AccountSignInMeta, RemoteError>>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.access(&scope) != AccountAccess::Active
            || self.cloud.auth_generation(&scope) != expected_generation
        {
            self.cloud.account_security.remove(&scope);
            self.cloud.settings.forget(&scope);
            cx.notify();
            return;
        }
        if let Some(result) = sign_in {
            self.cloud.settings.apply_sign_in(&scope, result);
        }
        let entry = self.cloud.account_security.entry(scope).or_default();
        if let Some(res) = quota {
            entry.quota_loading = false;
            match res {
                Ok(q) => {
                    entry.quota = Some(q);
                    entry.quota_error = None;
                }
                Err(error) => entry.quota_error = Some(format_account_security_error(&error)),
            }
        }
        if let Some(res) = sessions {
            entry.sessions_loading = false;
            match res {
                Ok(list) => {
                    entry.sessions = list;
                    entry.sessions_loaded = true;
                    entry.sessions_error = None;
                }
                Err(error) => {
                    entry.sessions_error = Some(format_account_security_error(&error));
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn apply_revoke_session_result(
        &mut self,
        scope: AccountScope,
        session_id: &str,
        expected_generation: Option<u64>,
        result: Result<(), RemoteError>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.access(&scope) != AccountAccess::Active
            || self.cloud.auth_generation(&scope) != expected_generation
        {
            self.cloud.account_security.remove(&scope);
            cx.notify();
            return;
        }
        let entry = self.cloud.account_security.entry(scope).or_default();
        entry.revoking_session_id = None;
        match result {
            Ok(()) => {
                entry.sessions.retain(|s| s.id != session_id);
                entry.sessions_error = None;
            }
            Err(error) => {
                entry.sessions_error = Some(format_account_security_error(&error));
            }
        }
        cx.notify();
    }

    /// Load missing quota, active-device sessions, and sign-in facts (email and password state)
    /// for `scope` inside one `run_cloud` pass so concurrent initial requests never contend on
    /// `cloud_runtime`.
    pub fn fetch_account_security(
        &mut self,
        scope: AccountScope,
        want_quota: bool,
        want_sessions: bool,
        want_sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud_available() || self.cloud.access(&scope) != AccountAccess::Active {
            return;
        }
        if self.cloud_runtime.is_none() {
            // Another account action holds the runtime. Clearing the asked errors lets the page
            // load them again once the runtime is back, so a Retry is never lost.
            let state = self
                .cloud
                .account_security
                .entry(scope.clone())
                .or_default();
            let mut cleared = want_quota && state.quota_error.take().is_some();
            cleared |= want_sessions && state.sessions_error.take().is_some();
            cleared |= want_sign_in && self.cloud.settings.clear_sign_in_error(&scope);
            if cleared {
                cx.notify();
            }
            return;
        }
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        let need_quota = want_quota && !state.quota_loading;
        let need_sessions = want_sessions && !state.sessions_loading;
        let need_sign_in = want_sign_in && self.cloud.settings.begin_sign_in(&scope);
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        if !need_quota && !need_sessions && !need_sign_in {
            return;
        }
        if need_quota {
            state.quota_loading = true;
            state.quota_error = None;
        }
        if need_sessions {
            state.sessions_loading = true;
            state.sessions_error = None;
        }
        let expected_generation = self.cloud.auth_generation(&scope);
        cx.notify();
        let task_scope = scope.clone();
        self.cloud.background_read = true;
        self.run_cloud(
            async move |cloud| {
                let quota = if need_quota {
                    Some(cloud.fetch_quota(&task_scope).await)
                } else {
                    None
                };
                let sessions = if need_sessions {
                    Some(cloud.fetch_sessions(&task_scope).await)
                } else {
                    None
                };
                let sign_in = if need_sign_in {
                    Some(cloud.sign_in_meta(&task_scope).await)
                } else {
                    None
                };
                Ok((quota, sessions, sign_in))
            },
            move |this, (quota, sessions, sign_in), cx| {
                this.cloud.background_read = false;
                this.apply_account_security_result(
                    scope,
                    expected_generation,
                    quota,
                    sessions,
                    sign_in,
                    cx,
                );
                if let Some(scope) = this.deferred_sign_out().cloned() {
                    this.sign_out_cloud(scope, None, cx);
                }
                this.cloud.deferred_sign_out = None;
            },
            cx,
        );
    }

    /// Whether an account action that the user starts has to wait for another one. The read of
    /// the account settings facts makes no action wait.
    pub(crate) fn cloud_action_busy(&self) -> bool {
        (self.cloud.busy && !self.cloud.background_read) || self.deferred_sign_out().is_some()
    }

    /// The account of the sign-out that waits for the runtime, while that account stays signed in
    /// with the same sign-in. An expired session or a new sign-in drops the sign-out.
    fn deferred_sign_out(&self) -> Option<&AccountScope> {
        self.cloud
            .deferred_sign_out
            .as_ref()
            .filter(|(scope, generation)| {
                self.cloud.access(scope) == AccountAccess::Active
                    && self.cloud.auth_generation(scope) == *generation
            })
            .map(|(scope, _)| scope)
    }

    /// Sign `scope` out now, or as soon as the read of the account settings facts gives the
    /// runtime back.
    pub(crate) fn request_sign_out(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        if self.cloud_runtime.is_none() && self.cloud.background_read {
            let generation = self.cloud.auth_generation(&scope);
            self.cloud.deferred_sign_out = Some((scope, generation));
            cx.notify();
        } else {
            self.sign_out_cloud(scope, None, cx);
        }
    }

    /// Load storage quota for `scope` unless it is already loading.
    pub fn fetch_account_quota(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.fetch_account_security(scope, true, false, false, cx);
    }

    /// Load signed-in sessions / devices for `scope` unless already loading.
    pub fn fetch_account_sessions(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.fetch_account_security(scope, false, true, false, cx);
    }

    /// Revoke one device session. If `session_id` matches the active local session, route through
    /// the standard `sign_out_cloud` flow so unsynced changes and local credentials clear cleanly.
    pub fn revoke_account_session(
        &mut self,
        scope: AccountScope,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.current_session_id(&scope) == Some(session_id.as_str()) {
            self.request_sign_out(scope, cx);
            return;
        }
        if !self.cloud_available() || self.cloud.access(&scope) != AccountAccess::Active {
            return;
        }
        if self.cloud_runtime.is_none() {
            let state = self.cloud.account_security.entry(scope).or_default();
            state.sessions_error =
                Some("Another account operation is in progress. Please try again.".to_owned());
            cx.notify();
            return;
        }
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        if state.revoking_session_id.is_some() {
            return;
        }
        state.revoking_session_id = Some(session_id.clone());
        state.sessions_error = None;
        let expected_generation = self.cloud.auth_generation(&scope);
        cx.notify();
        let task_scope = scope.clone();
        let task_id = session_id.clone();
        self.run_cloud(
            async move |cloud| Ok(cloud.revoke_session(&task_scope, &task_id).await),
            move |this, result, cx| {
                this.apply_revoke_session_result(
                    scope,
                    &session_id,
                    expected_generation,
                    result,
                    cx,
                );
            },
            cx,
        );
    }

    /// Whether the active workspace is a cloud workspace whose host sync session can be reset.
    pub(crate) fn can_reset_active_workspace_sync(&self) -> bool {
        if self.state.store.is_readonly_sqlite()
            || self.state.store.active_workspace().kind != WorkspaceKind::Cloud
        {
            return false;
        }
        let ws_id = &self.state.store.active_workspace().id;
        self.cloud.active_cloud_binding(ws_id).is_some()
    }

    /// Reset per-document sync tracking on the active cloud workspace session and trigger a fresh
    /// remote inventory & document sync pull without dropping unsynced local writes.
    pub fn reset_active_workspace_sync(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_reset_active_workspace_sync() {
            return false;
        }
        self.sync_editors(cx);
        let now_ms = self.cloud_now_ms();
        let active_ws_id = self.state.store.active_workspace().id.clone();
        let mut visible_docs: Vec<String> = self
            .state
            .split
            .panes
            .iter()
            .filter_map(|pane| pane.active_route().doc_id().map(str::to_owned))
            .collect();
        if let Some(peek_doc) = &self.state.peek_view.doc_id {
            visible_docs.push(peek_doc.clone());
        }
        let Some(binding) = self
            .cloud
            .binding
            .as_mut()
            .filter(|b| b.shell_id == active_ws_id)
        else {
            return false;
        };
        let Ok(mut session) = binding.session.lock() else {
            return false;
        };
        if session.reset_sync(&visible_docs, now_ms).is_err() {
            return false;
        }
        drop(session);
        #[cfg(target_arch = "wasm32")]
        {
            binding.web_root_revision = None;
            binding.web_doc_revisions.clear();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cloud.projected = Default::default();
        }
        self.state.modal = None;
        crate::workbench::show_sync_reset_toast(cx);
        cx.notify();
        true
    }
}
