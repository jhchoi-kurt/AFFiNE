//! Editor actions of contributions and the panel that an action anchors at the editor.

use std::rc::Rc;

use playground::{HostAction, HostActionEvent, HostActionHandler, HostActionSurface, HostActions};
use ui::{
    AnyElement, AnyView, App, Bounds, Context, KeyDownEvent, Pixels, WeakEntity, div, prelude::*,
    px,
};

use super::{DocScope, EditorHandle, ShellEditors};
use crate::{DesktopShellView, split_view::PaneId};

/// The gap between the anchor and the panel, and the least distance of the panel from the
/// window edges.
const PANEL_GAP: f32 = 8.0;
const PANEL_MARGIN: f32 = 16.0;

/// An action on the editor surfaces of each document pane. The shell shows it where the
/// surface flags ask for it, and only on a page that the action can edit.
#[derive(Clone)]
pub struct EditorAction {
    /// `id` starts with [`super::CONTRIBUTED_ID_PREFIX`].
    pub action: HostAction,
    /// A button at the start of the formatting toolbar over selected text.
    pub format_toolbar: bool,
    /// A Slash menu row before the built-in rows.
    pub slash_menu: bool,
    /// An unmodified `Space` at the caret of an empty paragraph, when no input method composes.
    /// The first action that asks for it gets it.
    pub empty_paragraph: bool,
    /// Runs when the user starts the action. A returned view shows in a panel anchored at the
    /// selection until the user presses outside it or `Escape` in it, the pane shows another
    /// document, or [`PanelHandle::close`] runs.
    pub run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>>,
}

/// An editor action that the user started.
pub struct EditorActionEvent {
    pub id: &'static str,
    pub surface: HostActionSurface,
    /// The editor of the page that the user started the action on.
    pub editor: EditorHandle,
    /// The selection or caret box in window coordinates.
    pub anchor: Bounds<Pixels>,
    /// Closes the panel of this start of the action.
    pub panel: PanelHandle,
}

/// Closes the anchored panel of one start of an editor action.
#[derive(Clone)]
pub struct PanelHandle {
    shell: WeakEntity<DesktopShellView>,
    id: u64,
}

impl PanelHandle {
    pub fn close(&self, cx: &mut App) {
        let id = self.id;
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.close_anchored_panel(id, cx));
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.shell.upgrade().is_some_and(|shell| {
            (shell.read(cx).contributions.panel.as_ref()).is_some_and(|panel| panel.id == self.id)
        })
    }
}

pub(crate) struct AnchoredPanel {
    id: u64,
    pub(super) pane_id: PaneId,
    pub(super) scope: DocScope,
    anchor: Bounds<Pixels>,
    view: AnyView,
}

impl DesktopShellView {
    /// Record the editor that `pane_id` shows, and give it the editor actions once for each
    /// editor and each set of actions.
    pub(crate) fn connect_editor_actions(&mut self, pane_id: PaneId, cx: &mut Context<Self>) {
        let shown = self.editor_host.pane_entity(pane_id).and_then(|editor| {
            let pane = self
                .state
                .split
                .panes
                .iter()
                .find(|pane| pane.id == pane_id)?;
            let doc_id = pane.active_route().doc_id()?.to_owned();
            let readonly = self.is_pane_readonly(pane_id, pane.active_tab().id, &doc_id)
                || self.state.store.is_readonly_sqlite();
            Some((editor, self.doc_scope(&doc_id), readonly))
        });
        let panel_scope = (self.contributions.panel.as_ref())
            .filter(|panel| panel.pane_id == pane_id)
            .map(|panel| &panel.scope);
        if panel_scope.is_some() && panel_scope != shown.as_ref().map(|(_, scope, _)| scope) {
            self.contributions.panel = None;
        }
        let Some((editor, scope, readonly)) = shown else {
            self.contributions.live.borrow_mut().panes.remove(&pane_id);
            return;
        };
        let editor_id = editor.entity_id();
        (self.contributions.live.borrow_mut()).show(pane_id, &editor, scope, readonly);
        let contributions = &mut self.contributions;
        let bound = (editor_id, contributions.actions_revision);
        if contributions.actions.is_empty() || contributions.bound.get(&pane_id) == Some(&bound) {
            return;
        }
        contributions.bound.insert(pane_id, bound);
        let actions = &contributions.actions;
        let shown = |surface: fn(&EditorAction) -> bool| {
            (actions.iter().filter(|action| surface(action)))
                .map(|action| action.action)
                .collect::<Vec<_>>()
        };
        let host_actions = HostActions {
            format_toolbar: shown(|action| action.format_toolbar),
            slash_menu: shown(|action| action.slash_menu),
            empty_paragraph: shown(|action| action.empty_paragraph).first().copied(),
        };
        let shell = cx.weak_entity();
        let handler: HostActionHandler = Rc::new(move |event, cx| {
            run_editor_action(&shell, pane_id, event, cx);
        });
        editor.update(cx, |view, _| {
            view.set_host_actions(host_actions, Some(handler))
        });
    }

    pub(crate) fn close_anchored_panel(&mut self, id: u64, cx: &mut Context<Self>) {
        if self
            .contributions
            .panel
            .as_ref()
            .is_some_and(|panel| panel.id == id)
        {
            self.contributions.panel = None;
            cx.notify();
        }
    }
}

/// Run the editor action of `event` outside every shell update, so the action can read and
/// edit through its handle, then show the panel that it returns.
fn run_editor_action(
    shell: &WeakEntity<DesktopShellView>,
    pane_id: PaneId,
    event: HostActionEvent,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let prepared = entity.update(cx, |shell, _| {
        let contributions = &mut shell.contributions;
        let action = (contributions.actions.iter()).find(|action| action.action.id == event.id)?;
        let run = action.run.clone();
        contributions.panel_ids += 1;
        Some((run, contributions.live.clone(), contributions.panel_ids))
    });
    let Some((run, live, id)) = prepared else {
        return;
    };
    let Some(editor) = ShellEditors::new(live).pane(pane_id, cx) else {
        return;
    };
    if editor.scope().doc_id != event.page_id {
        return;
    }
    let started = EditorActionEvent {
        id: event.id,
        surface: event.surface,
        editor,
        anchor: event.anchor,
        panel: PanelHandle {
            shell: shell.clone(),
            id,
        },
    };
    let Some(view) = run(&started, cx) else {
        return;
    };
    entity.update(cx, |shell, cx| {
        shell.contributions.panel = Some(AnchoredPanel {
            id,
            pane_id,
            scope: started.editor.scope().clone(),
            anchor: started.anchor,
            view,
        });
        cx.notify();
    });
}

/// The anchored panel of an editor action: below the anchor, or above it when the window
/// has less room below than above.
pub(crate) fn render_anchored_panel(
    shell: &DesktopShellView,
    (vp_w, vp_h): (f32, f32),
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let panel = shell.contributions.panel.as_ref()?;
    let id = panel.id;
    let anchor_top = f32::from(panel.anchor.origin.y);
    let anchor_bottom = anchor_top + f32::from(panel.anchor.size.height);
    let left = f32::from(panel.anchor.origin.x)
        .min(vp_w - 2.0 * PANEL_MARGIN)
        .max(PANEL_MARGIN);
    let below = vp_h - anchor_bottom;
    let el = div()
        .id("desktop.anchored_panel")
        .absolute()
        .left(px(left))
        .occlude()
        .snapshot("desktop.anchored_panel", Some("desktop.shell.root"))
        .on_mouse_down_out(cx.listener(move |shell, _, _, cx| {
            shell.close_anchored_panel(id, cx);
        }))
        .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" {
                shell.close_anchored_panel(id, cx);
                cx.stop_propagation();
            }
        }))
        .child(panel.view.clone());
    let el = if below >= anchor_top {
        el.top(px(anchor_bottom + PANEL_GAP))
    } else {
        el.bottom(px(vp_h - anchor_top + PANEL_GAP))
    };
    Some(el.into_any_element())
}
