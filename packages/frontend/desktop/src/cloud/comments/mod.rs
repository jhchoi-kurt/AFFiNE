mod state;

use std::{rc::Rc, time::Duration};

use affine_client::{
    AccountAccess,
    remote::{
        CommentDocMode, CommentDraftTarget, CommentTarget, CreateCommentInput, CreateReplyInput,
        ScopedRequest,
    },
};
use affine_store::AccountScope;
use playground::CommentSelection;
use serde_json::json;
use ui::Context;

pub(crate) use super::comment_content::{comment_text, plain_text, preview_text};
use super::{
    comment_content::{body_content, with_plain_text},
    comment_rows::CommentRows,
};
pub use state::CommentContent;
pub(crate) use state::{CommentAction, Comments, Composer, Filter};
use state::{CommentDocUpdate, Response, apply_response, may_mutate, rejected};

use crate::{
    DesktopShellView, DocInspectorTab,
    split_view::{DocViewMode, PaneId},
};

const PAGE_SIZE: u32 = 20;
const SYNC_INTERVAL: Duration = Duration::from_secs(2);

impl DesktopShellView {
    fn comment_key(&self, doc: &str) -> Option<(AccountScope, CommentTarget)> {
        let (scope, workspace_id, _, _) = self.active_cloud_workspace()?;
        (self.cloud.access(&scope) == AccountAccess::Active
            && self
                .cloud
                .workspace_access
                .get(&(scope.clone(), workspace_id.clone()))
                != Some(&AccountAccess::Sealed)
            && self.state.store.get_doc(doc).is_some())
        .then(|| {
            (
                scope,
                CommentTarget {
                    workspace_id,
                    doc_id: doc.to_owned(),
                },
            )
        })
    }

    /// Whether the account, its sign-in, and the workspace of `target` are still current,
    /// whichever document the panel shows now.
    fn comment_target_current(
        &self,
        request: &ScopedRequest,
        target: &CommentTarget,
        epoch: Option<u64>,
    ) -> bool {
        epoch == self.cloud.auth_generations.get(request.scope()).copied()
            && self.comment_key(&target.doc_id).as_ref()
                == Some(&(request.scope().clone(), target.clone()))
    }

    fn live_comment_context(&self, request: &ScopedRequest, target: &CommentTarget) -> bool {
        self.state.split.active().active_route().doc_id() == Some(target.doc_id.as_str())
            && self.comment_target_current(request, target, self.cloud.comments.account_epoch)
    }

    pub(crate) fn comments_available(&self, doc: &str) -> bool {
        (self.collab_runtime.comments.is_some() || self.cloud.comments.session.request().is_some())
            && self.comment_key(doc).is_some()
    }

    pub(crate) fn comments_writable(&self, doc: &str) -> bool {
        self.comments_available(doc) && self.can_edit_doc(doc)
    }

    pub(crate) fn sync_comments_context(&mut self, cx: &mut Context<Self>) {
        let doc = self.state.split.active().active_route().doc_id();
        let open = self.state.inspector_tab == Some(DocInspectorTab::Comments);
        // Keep in-flight acknowledgements valid when just the panel closes.
        let context = (open || self.cloud.comments.session.request().is_some())
            .then(|| {
                doc.filter(|doc| self.comments_available(doc))
                    .and_then(|doc| self.comment_key(doc))
            })
            .flatten();
        let epoch = context
            .as_ref()
            .and_then(|(scope, _)| self.cloud.auth_generations.get(scope).copied());
        let comments = &mut self.cloud.comments;
        let previous = comments
            .session
            .request()
            .map(|(r, t)| (r.scope().clone(), t));
        if previous != context || comments.account_epoch != epoch {
            comments.clear_view();
            if let Some((scope, target)) = context {
                comments.account_epoch = epoch;
                comments.session.open(scope, target);
            }
        }
        let focus_needs_page = comments.has_more()
            && comments
                .focused
                .as_ref()
                .is_some_and(|id| !comments.rows.threads.iter().any(|row| &row.entry.id == id));
        if open {
            if (!comments.loaded || focus_needs_page) && comments.error.is_none() {
                self.run_comment_action(CommentAction::List, None, cx);
            }
            self.schedule_comment_sync(cx);
        } else {
            comments.focused = None;
            comments.tick = None;
        }
    }

    pub(crate) fn connect_comment_editor(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let Some(editor) = self.editor_host.pane_entity(pane_id) else {
            return;
        };
        let Some(pane) = self
            .state
            .split
            .panes
            .iter()
            .find(|pane| pane.id == pane_id)
        else {
            return;
        };
        let doc = pane.active_route().doc_id().map(str::to_owned);
        let Some(doc) = doc.filter(|doc| self.comments_available(doc)) else {
            editor.update(cx, |view, cx| {
                view.set_comment_handlers(None, None);
                view.set_focused_comment(None, cx);
            });
            return;
        };
        let workspace = self.state.store.active_workspace().id.clone();
        let start_shell = cx.weak_entity();
        let focus_shell = start_shell.clone();
        let focus_doc = doc.clone();
        let focused = self
            .cloud
            .comments
            .session
            .request()
            .filter(|(_, target)| target.doc_id == doc)
            .and(self.cloud.comments.focused.as_deref());
        let writable = self.comments_writable(&doc);
        let focus_workspace = workspace.clone();
        editor.update(cx, |view, cx| {
            view.set_comment_handlers(
                writable.then(|| {
                    Rc::new(move |selection: CommentSelection, app: &mut ui::App| {
                        let _ = start_shell.update(app, |shell, cx| {
                            if shell.state.store.active_workspace().id != workspace
                                || shell.state.split.active().id != pane_id
                                || !shell.comments_writable(&selection.document_id)
                            {
                                return;
                            }
                            shell.state.inspector_tab = Some(DocInspectorTab::Comments);
                            shell.sync_comments_context(cx);
                            if let Some((request, target)) = shell.cloud.comments.session.request()
                            {
                                shell
                                    .cloud
                                    .comments
                                    .anchors
                                    .insert((request.scope().clone(), target), selection);
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Root),
                                    cx,
                                );
                            }
                        });
                    }) as _
                }),
                Some(Rc::new(move |id, app| {
                    let _ = focus_shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id == focus_workspace
                            && shell.state.split.active().id == pane_id
                        {
                            shell.focus_comment(&focus_doc, id, cx);
                        }
                    });
                })),
            );
            view.set_focused_comment(focused, cx);
        });
    }

    pub(crate) fn focus_comment(&mut self, doc: &str, id: String, cx: &mut Context<Self>) {
        if self.state.split.active().active_route().doc_id() != Some(doc)
            || !self.comments_available(doc)
        {
            return;
        }
        self.state.inspector_tab = Some(DocInspectorTab::Comments);
        self.sync_comments_context(cx);
        self.cloud.comments.filter = Filter::All;
        self.cloud.comments.focused = Some(id);
        cx.notify();
    }

    pub(crate) fn reveal_comment(&mut self, id: &str, cx: &mut Context<Self>) {
        self.cloud.comments.focused = Some(id.to_owned());
        if let Some(editor) = self.editor_host.pane_entity(self.state.split.active().id) {
            editor.update(cx, |view, cx| {
                view.scroll_to_comment(id, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn open_comment_composer(&mut self, composer: Composer, cx: &mut Context<Self>) {
        let Some((_, target)) = self.cloud.comments.session.request() else {
            return;
        };
        let lossless = match &composer {
            Composer::Edit { original, .. } => plain_text(original).is_some(),
            Composer::New(_) => true,
        };
        if lossless && self.comments_writable(&target.doc_id) {
            self.cloud.comments.composer_revision += 1;
            self.cloud.comments.composer = Some(composer);
            self.cloud.comments.pending_delete = None;
            self.cloud.comments.error = None;
            cx.notify();
        }
    }

    pub(crate) fn set_comment_draft(
        &mut self,
        request: &ScopedRequest,
        target: CommentDraftTarget,
        text: &str,
    ) {
        self.cloud
            .comments
            .session
            .set_draft(request, target, Some(json!(text)));
    }

    pub(crate) fn cancel_comment_composer(&mut self, cx: &mut Context<Self>) {
        let comments = &mut self.cloud.comments;
        if let Some((request, target)) = comments.session.request()
            && let Some(Composer::New(draft)) = comments.composer.take()
        {
            if draft == CommentDraftTarget::Root {
                comments.anchors.remove(&(request.scope().clone(), target));
            }
            comments.session.set_draft(&request, draft, None);
        }
        comments.composer = None;
        comments.error = None;
        comments.retry = None;
        cx.notify();
    }

    pub(crate) fn retry_comment_action(&mut self, cx: &mut Context<Self>) {
        if let Some((action, text)) = self.cloud.comments.retry.clone() {
            self.run_comment_action(action, text, cx);
        }
    }

    pub(crate) fn run_comment_action(
        &mut self,
        action: CommentAction,
        edit_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = &self.cloud.comments;
        let Some((request, target)) = state.session.request() else {
            return;
        };
        if state.busy
            || self.state.inspector_tab != Some(DocInspectorTab::Comments)
            || !self.live_comment_context(&request, &target)
        {
            return;
        }
        let composer = state.composer.clone();
        let in_inbox = matches!(action, CommentAction::List | CommentAction::Sync);
        if !in_inbox
            && (!self.comments_writable(&target.doc_id)
                || !may_mutate(state, request.scope(), &action, composer.as_ref()))
        {
            return;
        }
        let retry_text = edit_text.clone();
        let body = edit_text.unwrap_or_else(|| state.composer_text());
        if matches!(action, CommentAction::Submit) && body.trim().is_empty() {
            return;
        }
        // An edit replaces only the text of a plain body and never sends a rewritten body. It
        // also never overwrites a body that changed since the editor opened.
        let edited = match (&action, composer.as_ref()) {
            (
                CommentAction::Submit,
                Some(Composer::Edit {
                    id,
                    parent,
                    original,
                }),
            ) => {
                let current = state.rows.entry(id, parent.as_deref());
                match with_plain_text(original, &body) {
                    Some(edited) if current.is_some_and(|entry| entry.content == *original) => {
                        Some(edited)
                    }
                    _ => {
                        self.cloud.comments.error = Some(
                            "This comment changed after you started to edit it. Cancel and edit \
                             it again."
                                .into(),
                        );
                        cx.notify();
                        return;
                    }
                }
            }
            _ => None,
        };
        let quote = state.quote().map(str::to_owned);
        let selection = state
            .anchors
            .get(&(request.scope().clone(), target.clone()))
            .cloned();
        let query = state.session.list_query(PAGE_SIZE);
        if matches!(action, CommentAction::List) && query.is_none() {
            return;
        }
        if matches!(action, CommentAction::Sync) && state.session.changes_query(PAGE_SIZE).is_none()
        {
            return;
        }
        let Some(mut port) = self.collab_runtime.comments.take() else {
            return;
        };
        let doc_title = self
            .state
            .store
            .get_doc(&target.doc_id)
            .map(|entry| entry.meta.title.clone())
            .unwrap_or_default();
        let doc_mode = match self.state.split.active().active_mode() {
            DocViewMode::Edgeless => CommentDocMode::Edgeless,
            _ => CommentDocMode::Page,
        };
        let draft_revision = state.composer_revision;
        let epoch = state.account_epoch;
        if !in_inbox {
            self.cloud.comments.pending_delete = None;
        }
        self.cloud.comments.busy = true;
        self.cloud.comments.error = None;
        cx.notify();
        cx.spawn(async move |shell, cx| {
            let result = if matches!(action, CommentAction::Sync) {
                match shell.update(cx, |this, _| {
                    let session = &this.cloud.comments.session;
                    (this.live_comment_context(&request, &target) && session.accepts(&request))
                        .then(|| session.sync_changes(&mut *port, PAGE_SIZE))
                }) {
                    Ok(Some(sync)) => sync.await.map(|receipt| receipt.map(Response::Sync)),
                    _ => None,
                }
            } else {
                let work = async {
                    match &action {
                        CommentAction::List => {
                            let Some(query) = query else {
                                return Err(rejected());
                            };
                            port.list_comments(request.scope(), &target, &query)
                                .await
                                .map(|page| Response::List(query, page))
                        }
                        CommentAction::Submit => {
                            let Some(composer) = &composer else {
                                return Err(rejected());
                            };
                            let content = body_content(&body, quote.as_deref(), doc_mode);
                            match composer {
                                Composer::New(CommentDraftTarget::Root) => port
                                    .create_comment(
                                        request.scope(),
                                        &CreateCommentInput {
                                            doc_id: target.doc_id.clone(),
                                            workspace_id: target.workspace_id.clone(),
                                            doc_title,
                                            doc_mode,
                                            content,
                                            mentions: None,
                                        },
                                    )
                                    .await
                                    .map(|comment| Response::NewComment(comment, selection)),
                                Composer::New(CommentDraftTarget::Reply(id)) => port
                                    .create_reply(
                                        request.scope(),
                                        &CreateReplyInput {
                                            comment_id: id.clone(),
                                            doc_title,
                                            doc_mode,
                                            content: body_content(&body, None, doc_mode),
                                            mentions: None,
                                        },
                                    )
                                    .await
                                    .map(Response::NewReply),
                                Composer::Edit { id, parent, .. } => {
                                    let Some(content) = edited.clone() else {
                                        return Err(rejected());
                                    };
                                    let ok = if parent.is_some() {
                                        port.update_reply(request.scope(), id, &content).await?
                                    } else {
                                        port.update_comment(request.scope(), id, &content).await?
                                    };
                                    ok.then(|| Response::Edit(id.clone(), parent.clone(), content))
                                        .ok_or_else(rejected)
                                }
                            }
                        }
                        CommentAction::Resolve(id, value) => port
                            .resolve_comment(request.scope(), id, *value)
                            .await?
                            .then(|| Response::Resolve(id.clone(), *value))
                            .ok_or_else(rejected),
                        CommentAction::Delete { id, parent } => {
                            let ok = if parent.is_some() {
                                port.delete_reply(request.scope(), id).await?
                            } else {
                                port.delete_comment(request.scope(), id).await?
                            };
                            ok.then(|| Response::Delete(id.clone(), parent.clone()))
                                .ok_or_else(rejected)
                        }
                        CommentAction::Sync => Err(rejected()),
                    }
                };
                // A mutation reports its result even after the panel moved to another
                // document, so the receipt can still settle the work that it started.
                if matches!(action, CommentAction::List) {
                    request.run(|| work).await
                } else {
                    Some(work.await)
                }
            };
            let _ = shell.update(cx, |this, cx| {
                this.collab_runtime.comments.get_or_insert(port);
                let current = this.comment_target_current(&request, &target, epoch);
                // The server holds the comment mutation now: sync the anchor or mark in its own
                // document even when locked or when the panel moved to another document meanwhile.
                if current && this.can_edit_doc(&target.doc_id) {
                    let doc_update = match &result {
                        Some(Ok(Response::NewComment(c, Some(sel)))) => Some((
                            sel.document_id.as_str(),
                            CommentDocUpdate::Attach(sel, &c.entry.id),
                        )),
                        Some(Ok(Response::Resolve(id, resolved))) => Some((
                            target.doc_id.as_str(),
                            CommentDocUpdate::Mark(id, Some(!resolved)),
                        )),
                        Some(Ok(Response::Delete(id, None))) => {
                            Some((target.doc_id.as_str(), CommentDocUpdate::Mark(id, None)))
                        }
                        _ => None,
                    };
                    if let Some((doc_id, update)) = doc_update {
                        this.sync_comment_doc_mark(doc_id, update, cx);
                    }
                }
                if !this.live_comment_context(&request, &target)
                    || !this.cloud.comments.session.accepts(&request)
                {
                    if current
                        && let Some(Ok(Response::NewComment(..) | Response::NewReply(..))) = &result
                        && let Some(Composer::New(draft)) = &composer
                    {
                        let comments = &mut this.cloud.comments;
                        if *draft == CommentDraftTarget::Root {
                            comments
                                .anchors
                                .remove(&(request.scope().clone(), target.clone()));
                        }
                        comments.session.discard_submitted_draft(
                            request.scope(),
                            &target,
                            draft,
                            &json!(body),
                        );
                    }
                    cx.notify();
                    return;
                }
                this.cloud.comments.busy = false;
                match result {
                    Some(Ok(response)) => {
                        this.cloud.comments.retry = None;
                        apply_response(
                            &mut this.cloud.comments,
                            response,
                            &request,
                            &target,
                            composer.as_ref(),
                            draft_revision,
                        );
                    }
                    Some(Err(error)) => {
                        this.cloud.comments.error = Some(error.to_string());
                        this.cloud.comments.tick = None;
                        this.cloud.comments.retry = Some((action, retry_text));
                    }
                    None => {}
                }
                this.schedule_comment_sync(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Apply a comment anchor or mark in the open unlocked editor, or fall back to the stored
    /// document when the pane is locked or another document is shown.
    fn sync_comment_doc_mark(
        &mut self,
        doc_id: &str,
        update: CommentDocUpdate<'_>,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        let editors: Vec<_> = self
            .state
            .split
            .panes
            .iter()
            .filter(|pane| pane.active_route().doc_id() == Some(doc_id))
            .filter_map(|pane| self.editor_host.pane_entity(pane.id))
            .collect();
        let handled = editors.into_iter().any(|editor| {
            editor.update(cx, |view, cx| {
                match update {
                    CommentDocUpdate::Attach(sel, id) => view.attach_comment(sel, id, cx),
                    CommentDocUpdate::Mark(id, open) => {
                        view.update_comment_mark(doc_id, id, open, cx)
                    }
                }
                .unwrap_or(false)
            })
        });
        let now = self.state.logical_clock_ms;
        let stored = handled
            || match update {
                CommentDocUpdate::Attach(sel, id) => self.state.store.attach_comment(sel, id, now),
                CommentDocUpdate::Mark(id, open) => {
                    self.state.store.update_comment_mark(doc_id, id, open, now)
                }
            };
        if stored {
            self.sync_editors(cx);
            self.flush_persistence();
        }
    }

    fn schedule_comment_sync(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.cloud.comments;
        if self.state.inspector_tab != Some(DocInspectorTab::Comments)
            || state.tick.is_some()
            || state.error.is_some()
            || !state.loaded
        {
            return;
        }
        let timer = self.cloud_clock.0.timer(SYNC_INTERVAL);
        state.tick = Some(cx.spawn(async move |shell, cx| {
            timer.await;
            let _ = shell.update(cx, |this, cx| {
                this.cloud.comments.tick = None;
                if this.cloud.comments.busy {
                    this.schedule_comment_sync(cx);
                } else {
                    this.run_comment_action(CommentAction::Sync, None, cx);
                }
            });
        }));
    }
}
