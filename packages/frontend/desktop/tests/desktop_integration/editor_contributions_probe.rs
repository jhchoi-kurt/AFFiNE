//! An app root outside the crate uses only the public contribution API: a localized sidebar
//! tab, the shell language and theme, an editor action with its anchored panel, and the
//! editor handle.

use std::{cell::RefCell, rc::Rc};

use affine_desktop::{
    CONTRIBUTED_ID_PREFIX, DesktopAppState, DesktopShellView, DocInspectorTab, EditorAction,
    EditorActionEvent, EditorError, ShellEditors, ShellLocale, SidebarTab, SidebarTabPlacement,
    WindowContributions,
    contributions::{HostAction, HostActionSurface},
    i18n::Locale,
    register_desktop_fonts,
};
use blocksuite_editor::overlays::{ActiveSelection, OverlayEvent, find_parent};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use ui::{
    AnyView, App, AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform,
    HeadlessWindow, IntoElement, Keystroke, Render, Styled, Window, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::{ThemeMode, icons};

const DOC: &str = "doc-arch";
const TAB: &str = "contrib.probe_tab";
const ACTION: &str = "contrib.probe_action";

thread_local! {
    static EDITORS: RefCell<Option<ShellEditors>> = const { RefCell::new(None) };
    static LOCALE: RefCell<Option<ShellLocale>> = const { RefCell::new(None) };
    static STARTED: RefCell<Vec<HostActionSurface>> = const { RefCell::new(Vec::new()) };
}

struct Probe;

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div().w(px(200.0)).h(px(80.0)).bg(ui::rgb(0x00ff00))
    }
}

fn tab_label(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhHans => "探针",
        _ => "Probe",
    }
}

fn configure(slots: &mut WindowContributions<'_>) {
    EDITORS.with(|kept| *kept.borrow_mut() = Some(slots.editors()));
    LOCALE.with(|kept| *kept.borrow_mut() = Some(slots.locale()));
    let _theme = slots.theme();
    let _ports = slots.stream_ports();
    assert!(TAB.starts_with(CONTRIBUTED_ID_PREFIX));
    slots.add_sidebar_tab(SidebarTab {
        id: TAB,
        label: "Probe",
        label_in: Some(tab_label),
        icon: icons::INFORMATION,
        placement: SidebarTabPlacement::AfterBuiltIn,
        visible: None,
        build: Rc::new(|_, cx| cx.new(|_| Probe).into()),
    });
    let run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>> = Rc::new(|event, cx| {
        STARTED.with(|started| started.borrow_mut().push(event.surface));
        let selection = event.editor.selection_snapshot(cx).ok()?;
        assert!(!selection.readonly && !selection.composing);
        Some(cx.new(|_| Probe).into())
    });
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: ACTION,
            label: "Probe",
            description: "Probe the page.",
            group: "Probe",
            icon: icons::INFORMATION.name,
            keywords: &[],
        },
        format_toolbar: false,
        slash_menu: false,
        empty_paragraph: true,
        run,
    });
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn open() -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> = Rc::default();
        let kept = out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("fonts");
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            };
            let handle = cx
                .open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut shell = DesktopShellView::new(state, cx);
                        shell.configure(configure);
                        shell
                    })
                })
                .expect("window");
            *kept.borrow_mut() = Some(handle);
        });
        let handle = out.borrow_mut().take().expect("handle");
        let window = platform.windows().into_iter().next().expect("window");
        let shell = Self {
            platform,
            app,
            handle,
            window,
        };
        shell.frame();
        shell
    }

    fn frame(&self) {
        self.update(|_, _, cx| cx.notify());
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("shell"))
    }

    fn has(&self, id: &str) -> bool {
        self.frame();
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn click(&self, id: &str) {
        self.frame();
        let at = self.update(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        });
        self.window.simulate_click(at);
        self.frame();
    }
}

#[test]
fn an_app_root_uses_tabs_locale_editor_actions_and_the_editor_handle_through_public_api() {
    let shell = Shell::open();
    let editors = EDITORS.with(|kept| kept.borrow().clone()).expect("editors");
    let locale = LOCALE.with(|kept| kept.borrow().clone()).expect("locale");

    // The language follows the shell without a new registration.
    for (language, expected) in [("zh-Hans", Locale::ZhHans), ("en", Locale::En)] {
        shell.update(|shell, _, cx| {
            shell.state_mut().display_language = language.into();
            cx.notify();
        });
        shell.frame();
        assert_eq!(shell.app.update(|cx| locale.get(cx)), expected);
    }

    // The contributed tab shows in the switcher.
    shell.update(|shell, _, cx| {
        shell.state_mut().inspector_tab = Some(DocInspectorTab::Contributed(TAB));
        cx.notify();
    });
    // The first frame after the change lays the sidebar out again.
    shell.frame();
    assert!(shell.has(TAB));

    // The handle edits the shown page in one step.
    let handle = shell.app.update(|cx| editors.active(cx)).expect("handle");
    assert_eq!(handle.scope().doc_id, DOC);
    let edit = shell.app.update(|cx| {
        handle.edit_page(cx, |page| {
            let snapshot = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            };
            page.add_block(
                "probe-empty",
                spec,
                Some(&parent.id),
                Some(slot as u64 + 1),
                0,
            )?;
            Ok(())
        })
    });
    assert!(
        edit.unwrap()
            .changed_blocks
            .contains(&"probe-empty".to_owned())
    );
    shell.frame();
    assert!(
        shell
            .app
            .update(|cx| handle.highlight_block("probe-empty", 500, cx))
            .unwrap()
    );

    // `Space` in the new empty paragraph starts the action and anchors its panel.
    shell.click("page.block.p-1");
    shell.update(|shell, window, cx| {
        let pane = shell.state().split.active().id;
        let editor = shell.editor_host().pane_entity(pane).expect("editor");
        editor.update(cx, |view, cx| {
            let caret = ActiveSelection::caret("probe-empty", 0);
            view.dispatch_overlay(OverlayEvent::SetSelection(Some(caret)), window, cx);
        });
    });
    shell.frame();
    shell.app.update(|cx| {
        ui::AnyWindowHandle::from(shell.handle)
            .update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("space").unwrap(), cx);
            })
            .unwrap();
    });
    shell.frame();
    assert_eq!(
        STARTED.with(|started| started.borrow().clone()),
        [HostActionSurface::EmptyParagraph]
    );
    assert!(shell.has("desktop.anchored_panel"));

    // Another document in the pane makes the handle stale.
    shell.update(|shell, _, cx| {
        let other = (shell.state().store.docs.iter())
            .find(|(id, entry)| id.as_str() != DOC && !entry.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap();
        shell.state_mut().open_doc_in_active_pane(&other);
        cx.notify();
    });
    shell.frame();
    let stale = shell.app.update(|cx| handle.selection_snapshot(cx));
    assert!(matches!(stale, Err(EditorError::Stale)), "{stale:?}");
    assert!(!shell.has("desktop.anchored_panel"));
}
