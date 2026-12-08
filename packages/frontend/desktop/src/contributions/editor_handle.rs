//! The shown document editors and the narrow handle that a contribution edits a page with.

use std::{cell::RefCell, collections::BTreeMap, fmt, rc::Rc};

use blocksuite_playground_doc::{DocResult, session::PageDocSession};
use playground::{EditRejected, EditorSelection, PageEdit, PlaygroundView};
use ui::{App, Entity, EntityId, WeakEntity};

use super::DocScope;
use crate::split_view::PaneId;

/// The editor that a pane shows, as the shell saw it when it last rendered the pane.
pub(crate) struct LivePane {
    pub(crate) editor: WeakEntity<PlaygroundView>,
    pub(crate) editor_id: EntityId,
    pub(crate) scope: DocScope,
    /// The document is read-only in the pane: the account cannot edit it, it is in the trash,
    /// the workspace is a read-only file, or the pane is locked.
    pub(crate) readonly: bool,
    /// Changes each time the pane shows another document or another editor.
    pub(crate) shown: u64,
}

#[derive(Default)]
pub(crate) struct LivePanes {
    pub(crate) active: Option<PaneId>,
    pub(crate) panes: BTreeMap<PaneId, LivePane>,
    shown: u64,
}

impl LivePanes {
    /// Record what `pane_id` shows now.
    pub(crate) fn show(
        &mut self,
        pane_id: PaneId,
        editor: &Entity<PlaygroundView>,
        scope: DocScope,
        readonly: bool,
    ) {
        let editor_id = editor.entity_id();
        let shown = match self.panes.get(&pane_id) {
            Some(pane) if pane.editor_id == editor_id && pane.scope == scope => pane.shown,
            _ => {
                self.shown += 1;
                self.shown
            }
        };
        let pane = LivePane {
            editor: editor.downgrade(),
            editor_id,
            scope,
            readonly,
            shown,
        };
        self.panes.insert(pane_id, pane);
    }
}

/// Why an [`EditorHandle`] did not read or edit its page.
#[derive(Debug)]
pub enum EditorError {
    /// The pane shows another document, the pane is closed, or the editor was built again.
    Stale,
    ReadOnly,
    /// An input method composes text.
    Composing,
    Rejected(EditRejected),
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stale => f.write_str("the editor no longer shows the document"),
            Self::ReadOnly => f.write_str("the document is read-only"),
            Self::Composing => f.write_str("input method composition is active"),
            Self::Rejected(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for EditorError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(err) => Some(err),
            Self::Stale | Self::ReadOnly | Self::Composing => None,
        }
    }
}

/// The document editors of one shell.
#[derive(Clone)]
pub struct ShellEditors {
    live: Rc<RefCell<LivePanes>>,
}

impl ShellEditors {
    pub(crate) fn new(live: Rc<RefCell<LivePanes>>) -> Self {
        Self { live }
    }

    /// The editor of the active pane, when the pane shows a document.
    pub fn active(&self, cx: &App) -> Option<EditorHandle> {
        let pane = self.live.borrow().active?;
        self.pane(pane, cx)
    }

    /// An editor that shows `scope`, the editor of the active pane first.
    pub fn for_doc(&self, scope: &DocScope, cx: &App) -> Option<EditorHandle> {
        let panes: Vec<PaneId> = {
            let live = self.live.borrow();
            let shown = live.panes.iter().filter(|(_, pane)| &pane.scope == scope);
            let (active, other): (Vec<_>, Vec<_>) = shown
                .map(|(id, _)| *id)
                .partition(|id| Some(*id) == live.active);
            active.into_iter().chain(other).collect()
        };
        panes.into_iter().find_map(|pane| self.pane(pane, cx))
    }

    pub(crate) fn pane(&self, pane_id: PaneId, cx: &App) -> Option<EditorHandle> {
        let live = self.live.borrow();
        let pane = live.panes.get(&pane_id)?;
        let view = pane.editor.upgrade()?;
        let view = view.read(cx);
        (view.active_page_id() == Some(pane.scope.doc_id.as_str())).then(|| EditorHandle {
            live: self.live.clone(),
            pane_id,
            editor: pane.editor.clone(),
            shown: pane.shown,
            scope: pane.scope.clone(),
            generation: view.page_generation(),
        })
    }
}

/// Reads and edits the one document that a pane showed when the handle was made. Each call
/// fails with [`EditorError::Stale`] once the pane shows another document, closes, or builds
/// its editor again, so a handle never reaches another document.
#[derive(Clone)]
pub struct EditorHandle {
    live: Rc<RefCell<LivePanes>>,
    pane_id: PaneId,
    editor: WeakEntity<PlaygroundView>,
    shown: u64,
    scope: DocScope,
    generation: u64,
}

impl EditorHandle {
    pub fn scope(&self) -> &DocScope {
        &self.scope
    }

    /// Whether the pane still shows the document of the handle in the same editor.
    pub fn is_live(&self, cx: &App) -> bool {
        self.view(cx).is_ok()
    }

    /// The selection of the document, with read-only also set where the pane locks it.
    pub fn selection_snapshot(&self, cx: &App) -> Result<EditorSelection, EditorError> {
        let (view, pane_readonly) = self.view(cx)?;
        let mut selection = view
            .read(cx)
            .editor_selection(cx)
            .ok_or(EditorError::Stale)?;
        selection.readonly |= pane_readonly;
        Ok(selection)
    }

    /// Run `edit` as one undo step through [`PlaygroundView::edit_page`]. A read-only document
    /// or an active composition refuses it before any write.
    pub fn edit_page<R>(
        &self,
        cx: &mut App,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditorError> {
        let selection = self.selection_snapshot(cx)?;
        if selection.readonly {
            return Err(EditorError::ReadOnly);
        }
        if selection.composing {
            return Err(EditorError::Composing);
        }
        let (view, _) = self.view(cx)?;
        view.update(cx, |view, cx| view.edit_page(cx, edit))
            .map_err(EditorError::Rejected)
    }

    /// Draw a box around `block_id` for `duration_ms` without a document write. Returns
    /// `false` when the document has no such block or the editor shows Edgeless mode.
    pub fn highlight_block(
        &self,
        block_id: &str,
        duration_ms: u64,
        cx: &mut App,
    ) -> Result<bool, EditorError> {
        let (view, _) = self.view(cx)?;
        Ok(view.update(cx, |view, cx| {
            view.highlight_block(block_id, duration_ms, cx)
        }))
    }

    fn view(&self, cx: &App) -> Result<(Entity<PlaygroundView>, bool), EditorError> {
        let readonly = {
            let live = self.live.borrow();
            let pane = live.panes.get(&self.pane_id).ok_or(EditorError::Stale)?;
            if pane.shown != self.shown {
                return Err(EditorError::Stale);
            }
            pane.readonly
        };
        let view = self.editor.upgrade().ok_or(EditorError::Stale)?;
        let shown = view.read(cx);
        if shown.active_page_id() != Some(self.scope.doc_id.as_str())
            || shown.page_generation() != self.generation
        {
            return Err(EditorError::Stale);
        }
        Ok((view, readonly))
    }
}
