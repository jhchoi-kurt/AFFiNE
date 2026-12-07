use std::time::Duration;

use affine_client::{
    AccountAccess,
    remote::{
        InviteToken, Notification, NotificationDocMode, NotificationInboxSession, NotificationKind,
        Page, PageQuery, RemoteError,
    },
};
use affine_store::AccountScope;
use ui::Context;

use crate::{
    DesktopShellView,
    split_view::{DesktopRoute, DocViewMode},
};

const PAGE_SIZE: u32 = 20;
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Inbox {
    session: NotificationInboxSession,
    pub(crate) visible: bool,
    pub(crate) entries: Vec<Notification>,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    started: bool,
    loaded: bool,
    account_epoch: Option<u64>,
    marked_all: bool,
    /// Unread notifications that were opened while another request ran. They are marked as
    /// read when it settles. A new account or sign-in drops the whole inbox with them.
    pending_reads: Vec<String>,
    pending_target: Option<PendingTarget>,
    refresh_tick: Option<ui::Task<()>>,
}

/// Where an opened notification leads once its workspace is active.
struct PendingTarget {
    scope: AccountScope,
    workspace: String,
    open: PendingOpen,
}

enum PendingOpen {
    Document(PendingDocument),
    Members,
    AllDocs,
}

struct PendingDocument {
    id: String,
    comment: Option<String>,
    mode: Option<DocViewMode>,
    block: Option<String>,
    element: Option<String>,
}

impl PendingTarget {
    fn from_notification(scope: AccountScope, notification: &Notification) -> Option<Self> {
        let target = &notification.target;
        let mode = target.doc_mode.map(|mode| match mode {
            NotificationDocMode::Page => DocViewMode::Page,
            NotificationDocMode::Edgeless => DocViewMode::Edgeless,
        });
        // Notifications without a document lead where they do in `0.27.5`.
        let open = match (target.doc_id.clone(), &notification.kind) {
            (Some(id), _) => PendingOpen::Document(PendingDocument {
                id,
                comment: target.comment_id.clone(),
                mode,
                block: target.block_id.clone(),
                element: target.element_id.clone(),
            }),
            (
                None,
                NotificationKind::InvitationAccepted
                | NotificationKind::InvitationReviewRequest
                | NotificationKind::InvitationBlocked,
            ) => PendingOpen::Members,
            (None, NotificationKind::InvitationReviewApproved) => PendingOpen::AllDocs,
            (None, _) => return None,
        };
        Some(Self {
            scope,
            workspace: target.workspace_id.clone()?,
            open,
        })
    }
}

impl Inbox {
    pub(crate) fn available(&self) -> bool {
        self.session.request().is_some()
    }

    pub(crate) fn has_more(&self) -> bool {
        self.loaded && self.session.list_query(PAGE_SIZE).is_some()
    }

    pub(crate) fn may_have_more_unread(&self) -> bool {
        self.has_more() && !self.marked_all
    }

    pub(crate) fn unread(&self) -> usize {
        self.entries
            .iter()
            .filter(|notification| !notification.read)
            .count()
    }
}

#[derive(Clone)]
pub(crate) enum InboxAction {
    List,
    Read(String),
    ReadAll,
}

enum Receipt {
    Page(Page<Notification>),
    Read(bool),
}

impl DesktopShellView {
    fn inbox_scope(&self) -> Option<&AccountScope> {
        self.cloud
            .active_scope
            .as_ref()
            .filter(|scope| self.cloud.access(scope) == AccountAccess::Active)
    }

    pub(crate) fn sync_notification_inbox(&mut self, cx: &mut Context<Self>) {
        let scope = self.inbox_scope().cloned();
        let epoch = scope
            .as_ref()
            .and_then(|scope| self.cloud.auth_generations.get(scope).copied());
        let inbox = &mut self.cloud.notifications;
        if inbox.session.request().as_ref().map(|r| r.scope()) != scope.as_ref()
            || inbox.account_epoch != epoch
        {
            *inbox = Inbox::default();
        }
        if !inbox.available()
            && self.collab_runtime.notifications.is_some()
            && let Some(scope) = scope
        {
            inbox.account_epoch = epoch;
            inbox.session.open(scope);
        }
        if !inbox.started {
            self.run_inbox_action(InboxAction::List, cx);
        }
        self.schedule_notification_refresh(cx);
        self.reveal_pending_notification(cx);
    }

    pub(crate) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        inbox.visible = !inbox.visible;
        if inbox.visible
            && !inbox.busy
            && let Some(request) = inbox.session.request()
        {
            inbox.session.open(request.scope().clone());
            inbox.entries.clear();
            inbox.loaded = false;
            inbox.marked_all = false;
            inbox.started = false;
            self.run_inbox_action(InboxAction::List, cx);
        }
        cx.notify();
    }

    fn reveal_pending_notification(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.cloud.notifications.pending_target.as_ref() else {
            return;
        };
        let Some((scope, workspace, shell_workspace, _)) = self.active_cloud_workspace() else {
            return;
        };
        if target.scope != scope
            || target.workspace != workspace
            || matches!(&target.open, PendingOpen::Document(doc)
                if self.state.store.get_doc(&doc.id).is_none())
        {
            return;
        }
        let Some(target) = self.cloud.notifications.pending_target.take() else {
            return;
        };
        let doc = match target.open {
            PendingOpen::Document(doc) => doc,
            PendingOpen::Members => {
                self.state.open_workspace_members();
                cx.notify();
                return;
            }
            PendingOpen::AllDocs => {
                self.state.navigate_active_pane(DesktopRoute::AllDocs);
                cx.notify();
                return;
            }
        };
        self.state
            .open_doc_in_active_pane_with_mode(&doc.id, doc.mode);
        if self.state.split.active().active_route().doc_id() != Some(&doc.id) {
            return;
        }
        if let Some(comment) = doc.comment {
            self.focus_comment(&doc.id, comment, cx);
        } else if doc.block.is_some() || doc.element.is_some() {
            let edgeless = self.state.split.active().active_mode() == DocViewMode::Edgeless;
            self.reveal_link_targets(
                shell_workspace,
                doc.id,
                doc.block.into_iter().collect(),
                doc.element.into_iter().collect(),
                edgeless,
            );
        }
    }

    pub(crate) fn run_inbox_action(&mut self, action: InboxAction, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if inbox.busy {
            return;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let query = inbox.session.list_query(PAGE_SIZE);
        if matches!(action, InboxAction::List) && query.is_none() {
            return;
        }
        let Some(mut port) = self.collab_runtime.notifications.take() else {
            return;
        };
        inbox.started = true;
        inbox.busy = true;
        inbox.error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = request
                .run(|| async {
                    match &action {
                        InboxAction::List => match &query {
                            Some(query) => port
                                .list_notifications(request.scope(), query)
                                .await
                                .map(Receipt::Page),
                            None => Err(RemoteError::Protocol("Missing inbox page query".into())),
                        },
                        InboxAction::Read(id) => port
                            .read_notification(request.scope(), id)
                            .await
                            .map(Receipt::Read),
                        InboxAction::ReadAll => port
                            .read_all_notifications(request.scope())
                            .await
                            .map(Receipt::Read),
                    }
                })
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.notifications.get_or_insert(port);
                let active_scope = this.inbox_scope() == Some(request.scope())
                    && this.cloud.notifications.account_epoch
                        == this.cloud.auth_generations.get(request.scope()).copied();
                let inbox = &mut this.cloud.notifications;
                if active_scope && inbox.session.accepts(&request) {
                    inbox.busy = false;
                    match result {
                        Some(Ok(Receipt::Page(page))) => {
                            if let Some(query) = &query
                                && inbox.session.accept_list_page(&request, query, &page)
                            {
                                inbox.loaded = true;
                                for entry in page.items {
                                    if let Some(previous) =
                                        inbox.entries.iter_mut().find(|n| n.id == entry.id)
                                    {
                                        *previous = entry;
                                    } else {
                                        inbox.entries.push(entry);
                                    }
                                }
                            }
                        }
                        Some(Ok(Receipt::Read(true))) => match &action {
                            InboxAction::Read(id) => {
                                if let Some(entry) = inbox.entries.iter_mut().find(|n| &n.id == id)
                                {
                                    entry.read = true;
                                }
                            }
                            InboxAction::ReadAll => {
                                inbox.marked_all = true;
                                for entry in &mut inbox.entries {
                                    entry.read = true;
                                }
                            }
                            InboxAction::List => {}
                        },
                        Some(Err(error)) => inbox.error = Some(error.to_string()),
                        Some(Ok(Receipt::Read(false))) => {
                            inbox.error = Some("Could not mark notifications as read.".into())
                        }
                        None => {}
                    }
                    let entries = &inbox.entries;
                    inbox
                        .pending_reads
                        .retain(|id| entries.iter().any(|entry| &entry.id == id && !entry.read));
                    if !inbox.pending_reads.is_empty() {
                        let id = inbox.pending_reads.remove(0);
                        this.run_inbox_action(InboxAction::Read(id), cx);
                    }
                    this.schedule_notification_refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_notification_refresh(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if !inbox.available() || !inbox.started || inbox.refresh_tick.is_some() {
            return;
        }
        let timer = self.cloud_clock.0.timer(REFRESH_INTERVAL);
        inbox.refresh_tick = Some(cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |this, cx| {
                this.cloud.notifications.refresh_tick = None;
                if this.cloud.notifications.busy {
                    this.schedule_notification_refresh(cx);
                } else {
                    this.refresh_notification_inbox(cx);
                }
            });
        }));
    }

    fn refresh_notification_inbox(&mut self, cx: &mut Context<Self>) {
        let inbox = &mut self.cloud.notifications;
        if inbox.busy || !inbox.available() {
            return;
        }
        let Some(request) = inbox.session.request() else {
            return;
        };
        let Some(mut port) = self.collab_runtime.notifications.take() else {
            return;
        };
        let query = PageQuery::new(None, PAGE_SIZE);
        inbox.busy = true;
        cx.spawn(async move |shell, cx| {
            let result = request
                .run(|| async { port.list_notifications(request.scope(), &query).await })
                .await;
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.notifications.get_or_insert(port);
                let active_scope = this.inbox_scope() == Some(request.scope())
                    && this.cloud.notifications.account_epoch
                        == this.cloud.auth_generations.get(request.scope()).copied();
                let inbox = &mut this.cloud.notifications;
                let mut changed = false;
                let visible = inbox.visible;
                if active_scope && inbox.session.accepts(&request) {
                    inbox.busy = false;
                    if let Some(Ok(page)) = result {
                        let was_loaded = inbox.loaded;
                        let was_marked_all = inbox.marked_all;
                        let was_may_have_more_unread = inbox.may_have_more_unread();
                        if !inbox.loaded {
                            let _ = inbox.session.accept_list_page(&request, &query, &page);
                            inbox.loaded = true;
                        }
                        let mut merged = page.items;
                        for previous in &inbox.entries {
                            if !merged.iter().any(|entry| entry.id == previous.id) {
                                merged.push(previous.clone());
                            }
                        }
                        if merged.iter().any(|entry| !entry.read) {
                            inbox.marked_all = false;
                        }
                        if merged != inbox.entries
                            || was_loaded != inbox.loaded
                            || was_marked_all != inbox.marked_all
                            || was_may_have_more_unread != inbox.may_have_more_unread()
                        {
                            inbox.entries = merged;
                            changed = true;
                        }
                    }
                    let entries = &inbox.entries;
                    inbox
                        .pending_reads
                        .retain(|id| entries.iter().any(|entry| &entry.id == id && !entry.read));
                    if !inbox.pending_reads.is_empty() {
                        let id = inbox.pending_reads.remove(0);
                        this.run_inbox_action(InboxAction::Read(id), cx);
                    }
                    this.schedule_notification_refresh(cx);
                }
                if changed || visible {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open_notification(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(scope) = self.inbox_scope().cloned() else {
            return;
        };
        let inbox = &self.cloud.notifications;
        if inbox
            .session
            .request()
            .as_ref()
            .is_none_or(|request| request.scope() != &scope)
        {
            return;
        }
        let Some(notification) = inbox.entries.iter().find(|n| n.id == id).cloned() else {
            return;
        };
        if !notification.read {
            let inbox = &mut self.cloud.notifications;
            if !inbox.busy {
                self.run_inbox_action(InboxAction::Read(id.to_owned()), cx);
            } else if !inbox.pending_reads.iter().any(|pending| pending == id) {
                inbox.pending_reads.push(id.to_owned());
            }
        }
        if notification.kind == NotificationKind::Invitation
            && let Some(invite) = notification.target.invite_id.as_deref()
        {
            self.cloud.notifications.visible = false;
            self.open_invite(scope.origin, InviteToken::new(invite), cx);
        } else if let Some(target) = PendingTarget::from_notification(scope.clone(), &notification)
        {
            let active = self
                .active_cloud_workspace()
                .is_some_and(|(current, remote, _, _)| {
                    scope == current && target.workspace == remote
                });
            let remote = self
                .cloud
                .accounts
                .get(&scope)
                .and_then(|account| {
                    account
                        .workspaces
                        .iter()
                        .find(|entry| entry.id == target.workspace)
                })
                .cloned();
            if active || remote.is_some() {
                self.cloud.notifications.visible = false;
                self.cloud.notifications.pending_target = Some(target);
                if !active && let Some(remote) = remote {
                    self.select_cloud_workspace(scope, remote.id, remote.name, cx);
                }
                self.reveal_pending_notification(cx);
            }
        }
        cx.notify();
    }
}
