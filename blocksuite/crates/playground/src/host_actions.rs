//! Host actions on the formatting toolbar, the Slash menu, and `Space` in an empty paragraph,
//! the read-only selection view of a host, and the paint-only block highlight.

use std::{rc::Rc, time::Duration};

use blocksuite_editor::{
    block_flow::{FlowKind, FlowLayout, FlowRect, PageViewport},
    overlays::HostActionRequest,
    theme::Palette,
};
use ui::{App, Bounds, Context, KeyDownEvent, Pixels, Task, Window, div, prelude::*, px, size};

pub use blocksuite_editor::overlays::{HostAction, HostActionSurface};

use crate::{PlaygroundMode, PlaygroundView, editor_session::DocPoint};

/// A host action that the user started on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct HostActionEvent {
    pub id: &'static str,
    pub surface: HostActionSurface,
    pub page_id: String,
    /// The block of the caret or of the selection focus.
    pub block_id: Option<String>,
    /// The selection or caret box in window coordinates, to place a panel of the action at.
    pub anchor: Bounds<Pixels>,
}

/// Runs after the view update that started the action, so it can read and update the view.
pub type HostActionHandler = Rc<dyn Fn(HostActionEvent, &mut App)>;

/// The actions that a host adds to the editor surfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostActions {
    pub format_toolbar: Vec<HostAction>,
    pub slash_menu: Vec<HostAction>,
    /// Runs on an unmodified `Space` at the caret of an empty paragraph, when no input method
    /// composes. Without it `Space` types a space.
    pub empty_paragraph: Option<HostAction>,
}

/// The selection of a page as a host reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorSelection {
    pub page_id: String,
    /// `(block ID, UTF-16 offset)` of the anchor and the focus, `None` without a text selection.
    pub anchor: Option<(String, u64)>,
    pub focus: Option<(String, u64)>,
    /// The whole-block selection.
    pub blocks: Vec<String>,
    pub text: String,
    pub readonly: bool,
    pub composing: bool,
}

#[derive(Default)]
pub(crate) struct HostActionState {
    actions: HostActions,
    handler: Option<HostActionHandler>,
    page_generation: u64,
    highlight: Option<String>,
    highlight_timer: Option<Task<()>>,
}

impl PlaygroundView {
    /// Show `actions` and report each started action to `handler`. Without a handler the
    /// editor shows no host action.
    pub fn set_host_actions(&mut self, actions: HostActions, handler: Option<HostActionHandler>) {
        let shown = if handler.is_some() {
            actions
        } else {
            HostActions::default()
        };
        self.overlays
            .set_host_actions(shown.format_toolbar.clone(), shown.slash_menu.clone());
        self.host_actions.actions = shown;
        self.host_actions.handler = handler;
    }

    /// Changes each time the view shows another page, so a host can tell a page that it showed
    /// before from the page shown now.
    pub fn page_generation(&self) -> u64 {
        self.host_actions.page_generation
    }

    pub(crate) fn bump_page_generation(&mut self) {
        self.host_actions.page_generation = self.host_actions.page_generation.wrapping_add(1);
        self.clear_block_highlight();
    }

    /// The selection of the shown page, or `None` without a page.
    pub fn editor_selection(&self, cx: &App) -> Option<EditorSelection> {
        let page_id = self.page_id.clone()?;
        let selection = self.editor.selection.as_ref();
        let point = |point: &DocPoint| (point.block_id.clone(), point.offset());
        Some(EditorSelection {
            page_id,
            anchor: selection.map(|sel| point(&sel.anchor)),
            focus: selection.map(|sel| point(&sel.focus)),
            blocks: self.editor.block_selection.clone(),
            text: self.selected_plain_text(),
            readonly: self.page_readonly
                || (self.mode == PlaygroundMode::Edgeless && self.edgeless_readonly),
            composing: self.has_active_ime_composition(cx),
        })
    }

    /// Draw a box around `block_id` for `duration_ms` without changing the document. Returns
    /// `false` when the shown page has no such block.
    pub fn highlight_block(
        &mut self,
        block_id: &str,
        duration_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != PlaygroundMode::Page
            || self
                .snapshot
                .as_ref()
                .and_then(|s| s.block(block_id))
                .is_none()
        {
            return false;
        }
        self.host_actions.highlight = Some(block_id.to_owned());
        self.host_actions.highlight_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(duration_ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.host_actions.highlight = None;
                cx.notify();
            });
        }));
        cx.notify();
        true
    }

    /// The block that [`Self::highlight_block`] boxes now.
    pub fn highlighted_block(&self) -> Option<&str> {
        self.host_actions.highlight.as_deref()
    }

    fn clear_block_highlight(&mut self) {
        self.host_actions.highlight = None;
        self.host_actions.highlight_timer = None;
    }

    pub(crate) fn host_highlight_element(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        palette: &Palette,
    ) -> Option<ui::AnyElement> {
        let r = layout
            .block(self.host_actions.highlight.as_deref()?)?
            .rect();
        if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(px(v.column_x + r.x - 4.0))
                .top(px(r.y - v.scroll_y - 2.0))
                .w(px(r.w + 8.0))
                .h(px(r.h + 4.0))
                .rounded(px(4.0))
                .border_2()
                .border_color(palette.brand)
                .bg(palette.brand.opacity(0.08))
                .snapshot(
                    "page.host_highlight",
                    Some(crate::block_flow::PAGE_SURFACE_ID),
                )
                .into_any_element(),
        )
    }

    /// Report a host action of the overlays.
    pub(crate) fn run_host_action_request(
        &mut self,
        request: HostActionRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(request.id, request.surface, window, cx);
    }

    /// Report the Slash host action with `key`, after the typed `/filter` is removed.
    pub(crate) fn run_slash_host_action(
        &mut self,
        key: u64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let found =
            (self.host_actions.actions.slash_menu.iter()).find(|action| action.key() == key);
        if let Some(action) = found.copied() {
            self.dispatch_host_action(action.id, HostActionSurface::SlashMenu, window, cx);
        }
    }

    /// Take an unmodified `Space` at the caret of an empty paragraph for the host action of
    /// [`HostActions::empty_paragraph`]. Returns whether it took the key.
    pub(crate) fn take_empty_paragraph_space(
        &mut self,
        e: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self.host_actions.actions.empty_paragraph else {
            return false;
        };
        if e.keystroke.key != "space"
            || e.keystroke.modifiers.number_of_modifiers() != 0
            || self.mode != PlaygroundMode::Page
            || self.page_readonly
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let Some(selection) = self.editor.selection.as_ref().filter(|sel| sel.empty()) else {
            return false;
        };
        let empty_paragraph = self.flow_layout().is_some_and(|layout| {
            layout
                .block(&selection.focus.block_id)
                .is_some_and(|block| {
                    matches!(block.body.kind, FlowKind::Paragraph(_)) && block.body.plain.is_empty()
                })
        });
        if empty_paragraph {
            self.dispatch_host_action(action.id, HostActionSurface::EmptyParagraph, window, cx);
        }
        empty_paragraph
    }

    fn dispatch_host_action(
        &mut self,
        id: &'static str,
        surface: HostActionSurface,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(handler), Some(page_id)) =
            (self.host_actions.handler.clone(), self.page_id.clone())
        else {
            return;
        };
        let block_id = (self.editor.selection.as_ref()).map(|sel| sel.focus.block_id.clone());
        let event = HostActionEvent {
            id,
            surface,
            page_id,
            block_id,
            anchor: self.host_action_anchor(window),
        };
        cx.defer(move |cx| handler(event, cx));
    }

    /// The selection box, or the caret box, in window coordinates. Outside Page mode it is the
    /// origin of the canvas.
    fn host_action_anchor(&self, window: &Window) -> Bounds<Pixels> {
        let rects = match (
            self.mode,
            self.editor.selection.as_ref(),
            self.flow_layout(),
        ) {
            (PlaygroundMode::Page, Some(sel), Some(layout)) => {
                let mut rects = Self::selection_rects_for(sel, &layout);
                if rects.is_empty()
                    && let Some(caret) = (layout.block(&sel.focus.block_id))
                        .and_then(|b| b.caret_rect(sel.focus.caret))
                {
                    rects.push(caret);
                }
                rects
            }
            _ => Vec::new(),
        };
        match rects.into_iter().reduce(|a, b| union(a, b)) {
            Some(rect) => self.screen_rect(rect, window),
            None => Bounds::new(self.canvas_origin(), size(px(0.0), px(0.0))),
        }
    }
}

fn union(a: FlowRect, b: FlowRect) -> FlowRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    FlowRect::new(
        x,
        y,
        a.right().max(b.right()) - x,
        a.bottom().max(b.bottom()) - y,
    )
}
