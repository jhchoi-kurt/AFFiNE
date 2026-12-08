#![cfg(not(target_family = "wasm"))]
//! Editor actions on a mounted shell driven by keys and clicks, and the lifecycle of
//! `EditorHandle`.

use std::{cell::RefCell, rc::Rc, time::Duration};

use blocksuite_editor::overlays::{ActiveSelection, OverlayEvent, find_parent};
use blocksuite_playground_doc::{
    DocResult,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::PlaygroundView;
use ui::{
    AnyWindowHandle, ApplicationHandle, Context, Entity, EntityInputHandler, HeadlessPlatform,
    HeadlessWindow, IntoElement, Keystroke, Render, Styled, Window, WindowHandle, point, px,
};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{DesktopAppState, editor_host::tests::open_test_shell, split_view::DesktopRoute};

const DOC: &str = "doc-arch";
const ACTION: &str = "contrib.note";

struct Ui {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Ui {
    fn new() -> Self {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let ui = Self {
            platform,
            app,
            handle,
            window,
        };
        ui.frame();
        ui
    }

    fn frame(&self) {
        self.shell(|_, _, cx| cx.notify());
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| self.handle.update(cx, f).unwrap())
    }

    fn app<T>(&self, f: impl FnOnce(&mut App) -> T) -> T {
        self.app.update(f)
    }

    fn editor(&self) -> Entity<PlaygroundView> {
        self.shell(|shell, _, _| {
            let pane = shell.state.split.active().id;
            shell.editor_host().pane_entity(pane).unwrap()
        })
    }

    fn handle(&self) -> Option<EditorHandle> {
        self.shell(|shell, _, cx| ShellEditors::new(shell.contributions.live.clone()).active(cx))
    }

    fn has(&self, id: &str) -> bool {
        self.frame();
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    /// Whether the window paints the whole panel of the action.
    fn panel_shown(&self) -> bool {
        self.frame();
        self.shell(|_, window, _| {
            let image = window.render_to_image().unwrap();
            let painted = image
                .pixels()
                .filter(|pixel| pixel.0[..3] == PANEL_RGB)
                .count();
            painted == PANEL_SIZE.0 * PANEL_SIZE.1
        })
    }

    fn click(&self, id: &str) {
        self.frame();
        let at = self.shell(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        });
        self.window.simulate_click(at);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
        });
        self.frame();
    }

    /// Focus the editor and put the selection on `block`.
    fn select(&self, block: &str, start: usize, end: usize) {
        self.click("page.block.p-1");
        let editor = self.editor();
        self.shell(|_, window, cx| {
            editor.update(cx, |view, cx| {
                let selection = ActiveSelection {
                    block_id: block.into(),
                    start_utf16: start,
                    end_utf16: end,
                };
                view.dispatch_overlay(OverlayEvent::SetSelection(Some(selection)), window, cx);
            });
        });
        self.frame();
    }

    fn view<T>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> T,
    ) -> T {
        let editor = self.editor();
        self.shell(|_, window, cx| editor.update(cx, |view, cx| f(view, window, cx)))
    }

    fn text(&self, block: &str) -> String {
        self.view(|view, _, _| {
            let page = view.document().workspace.page(DOC).unwrap();
            page.read_editable_text(block).unwrap().0.plain
        })
    }

    fn state_vector(&self) -> Vec<u8> {
        self.view(|view, _, _| {
            let page = view.document().workspace.page(DOC).unwrap();
            page.encode_state_vector_v1().unwrap()
        })
    }

    /// Add an empty paragraph after `p-1` through the handle of the active pane.
    fn add_paragraph(&self, id: &'static str) {
        let handle = self.handle().unwrap();
        let edit = self.app(|cx| handle.edit_page(cx, add_paragraph(id)));
        assert_eq!(edit.unwrap().changed_blocks.contains(&id.to_owned()), true);
        self.frame();
    }
}

fn add_paragraph(id: &'static str) -> impl FnOnce(&mut PageDocSession) -> DocResult<()> + Clone {
    move |page: &mut PageDocSession| {
        let snapshot = page.read_page_snapshot()?;
        let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        };
        page.add_block(id, spec, Some(&parent.id), Some(slot as u64 + 1), 0)?;
        Ok(())
    }
}

#[test]
fn editor_handle_edits_highlights_and_goes_stale_with_its_pane() {
    let ui = Ui::new();
    let handle = ui.handle().expect("handle of the shown document");
    assert_eq!(handle.scope().doc_id, DOC);

    // An edit is one tracked commit that reaches the store.
    ui.add_paragraph("e-1");
    ui.shell(|shell, _, _| {
        assert!(
            shell
                .state
                .store
                .get_doc(DOC)
                .unwrap()
                .snapshot
                .block("e-1")
                .is_some()
        );
    });

    // A highlight paints a box, writes nothing, and ends after its duration.
    let before = ui.state_vector();
    assert!(
        ui.app(|cx| handle.highlight_block("p-1", 2_000, cx))
            .unwrap()
    );
    assert!(
        !ui.app(|cx| handle.highlight_block("missing", 2_000, cx))
            .unwrap()
    );
    assert!(ui.has("page.host_highlight"));
    assert_eq!(ui.state_vector(), before);
    ui.platform.advance_clock(Duration::from_millis(2_000));
    assert!(!ui.has("page.host_highlight"));

    // A locked pane and an active composition refuse an edit before any write.
    let (pane, tab) = ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active();
        let ids = (pane.id, pane.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    ui.frame();
    let locked = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-locked")));
    assert!(matches!(locked, Err(EditorError::ReadOnly)), "{locked:?}");
    assert!(ui.app(|cx| handle.selection_snapshot(cx)).unwrap().readonly);
    ui.shell(|shell, _, cx| {
        assert!(!shell.toggle_pane_lock(pane, tab, DOC));
        cx.notify();
    });
    ui.select("p-1", 0, 0);
    ui.view(|view, window, cx| view.replace_and_mark_text_in_range(None, "ni", None, window, cx));
    let composing = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-ime")));
    assert!(
        matches!(composing, Err(EditorError::Composing)),
        "{composing:?}"
    );
    assert!(
        ui.app(|cx| handle.selection_snapshot(cx))
            .unwrap()
            .composing
    );
    assert_eq!(ui.state_vector(), before);
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    ui.frame();

    // Another document in the pane makes the handle stale, also after the pane comes back.
    let other = ui.shell(|shell, _, cx| {
        let other = (shell.state.store.docs.iter())
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap();
        shell.state.open_doc_in_active_pane(&other);
        cx.notify();
        other
    });
    ui.frame();
    let steps: [(&str, Option<&str>); 3] = [
        ("other document", Some(other.as_str())),
        ("first document again", Some(DOC)),
        ("no document", None),
    ];
    for (step, shown) in steps {
        ui.shell(|shell, _, cx| {
            match shown {
                Some(doc) => shell.state.open_doc_in_active_pane(doc),
                None => shell.state.navigate_active_pane(DesktopRoute::AllDocs),
            }
            cx.notify();
        });
        ui.frame();
        let stale = ui.app(|cx| handle.edit_page(cx, add_paragraph("e-stale")));
        assert!(
            matches!(stale, Err(EditorError::Stale)),
            "{step}: {stale:?}"
        );
        assert!(!ui.app(|cx| handle.is_live(cx)), "{step}");
        let fresh = ui.handle();
        assert_eq!(
            fresh.as_ref().map(|h| h.scope().doc_id.as_str()),
            shown,
            "{step}"
        );
    }
}

thread_local! {
    static STARTED: RefCell<Vec<HostActionSurface>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<PanelHandle>> = const { RefCell::new(Vec::new()) };
}

/// The action panel fills its box with this color, so a frame shows whether it is painted.
const PANEL_RGB: [u8; 3] = [0x00, 0xff, 0x00];
const PANEL_SIZE: (usize, usize) = (240, 96);

struct ActionPanel;

impl Render for ActionPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div()
            .w(px(PANEL_SIZE.0 as f32))
            .h(px(PANEL_SIZE.1 as f32))
            .bg(ui::rgb(0x00ff00))
    }
}

fn configure_actions(slots: &mut WindowContributions<'_>) {
    let run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>> = Rc::new(|event, cx| {
        assert_eq!(event.id, ACTION);
        assert_eq!(event.editor.scope().doc_id, DOC);
        assert!(f32::from(event.anchor.size.height) > 0.0);
        STARTED.with(|started| started.borrow_mut().push(event.surface));
        PANELS.with(|panels| panels.borrow_mut().push(event.panel.clone()));
        Some(cx.new(|_| ActionPanel).into())
    });
    let action = HostAction {
        id: ACTION,
        label: "Note",
        description: "Write a note about the page.",
        group: "Notes",
        icon: icons::INFORMATION.name,
        keywords: &["note"],
    };
    slots.add_editor_action(EditorAction {
        action,
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        run: run.clone(),
    });
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: "unprefixed.note",
            ..action
        },
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        run,
    });
}

fn started() -> Vec<HostActionSurface> {
    STARTED.with(|started| started.borrow().clone())
}

#[test]
fn editor_actions_start_from_space_slash_and_the_format_toolbar_and_anchor_a_panel() {
    let ui = Ui::new();

    // Without an action `Space` types a space in an empty paragraph.
    ui.add_paragraph("e-plain");
    ui.select("e-plain", 0, 0);
    ui.key("space");
    assert_eq!(ui.text("e-plain"), " ");
    assert!(!ui.panel_shown());

    ui.shell(|shell, _, _| shell.configure(configure_actions));
    ui.frame();
    assert_eq!(ui.shell(|shell, _, _| shell.contributions.actions.len()), 1);

    // `Space` in an empty paragraph starts the action and types nothing.
    ui.add_paragraph("e-space");
    ui.select("e-space", 0, 0);
    ui.key("space");
    assert_eq!(started(), [HostActionSurface::EmptyParagraph]);
    assert_eq!(ui.text("e-space"), "");
    assert!(ui.panel_shown());
    // A press outside closes the panel.
    ui.click("page.block.p-1");
    assert!(!ui.panel_shown());

    // `Space` during a composition and in a paragraph with text starts nothing.
    ui.select("e-space", 0, 0);
    ui.view(|view, window, cx| view.replace_and_mark_text_in_range(None, "n", None, window, cx));
    ui.key("space");
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    ui.frame();
    let p1 = ui.text("p-1");
    ui.select("p-1", p1.encode_utf16().count(), p1.encode_utf16().count());
    ui.key("space");
    assert_eq!(started(), [HostActionSurface::EmptyParagraph]);
    assert_eq!(ui.text("p-1"), format!("{p1} "));

    // The format toolbar button starts it over selected text.
    ui.select("p-1", 0, 4);
    assert!(!ui.has("overlay.format_toolbar.unprefixed.note"));
    ui.click(&format!("overlay.format_toolbar.{ACTION}"));
    assert_eq!(started().last(), Some(&HostActionSurface::FormatToolbar));
    assert!(ui.panel_shown());
    let panel = PANELS
        .with(|panels| panels.borrow().last().cloned())
        .unwrap();
    assert!(ui.app(|cx| panel.is_open(cx)));
    ui.app(|cx| panel.close(cx));
    assert!(!ui.panel_shown());

    // The Slash row removes the typed `/` and starts it.
    ui.add_paragraph("e-slash");
    ui.select("e-slash", 0, 0);
    ui.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    ui.click(&format!("overlay.slash_menu.item.{ACTION}"));
    assert_eq!(started().last(), Some(&HostActionSurface::SlashMenu));
    assert_eq!(ui.text("e-slash"), "");
    assert!(ui.panel_shown());

    // Another document in the pane closes the panel.
    ui.shell(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    assert!(!ui.panel_shown());
    assert_eq!(started().len(), 3);
}
