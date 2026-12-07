//! What an app root adds to the shell of each window: right sidebar tabs. A public build adds
//! none, so the shell is the same as without this module.

use std::rc::Rc;

use affine_store::AccountScope;
use ui::{AnyView, App};
use ui_tokens::icons::IconDef;

use crate::{DesktopShellView, DocInspectorTab, cloud::StreamPorts};

/// The start of every contributed ID, so that it never names a built-in element.
pub const CONTRIBUTED_ID_PREFIX: &str = "contrib.";

/// The document that a contributed tab works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocScope {
    /// The signed-in account of a cloud workspace, or `None` for a local workspace.
    pub account: Option<AccountScope>,
    /// The server ID of a cloud workspace, or the ID of a local workspace.
    pub workspace_id: String,
    pub doc_id: String,
}

/// Where a contributed tab goes in the tab switcher of the right sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTabPlacement {
    BeforeBuiltIn,
    #[default]
    AfterBuiltIn,
}

/// A right sidebar tab of a document route. The shell builds its view when the tab shows a
/// document for the first time and keeps that view while the tab shows the same document.
#[derive(Clone)]
pub struct SidebarTab {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among contributed tabs. A remembered
    /// tab ID that no shown tab has shows the first built-in tab of the route.
    pub id: &'static str,
    pub label: &'static str,
    pub icon: IconDef,
    pub placement: SidebarTabPlacement,
    /// Whether the tab shows for a document. `None` shows it for every document.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs while the shell renders, so it must not update the shell.
    pub build: Rc<dyn Fn(&DocScope, &mut App) -> AnyView>,
}

/// The registration surface that [`ShellConfigure`] gets for one window. It has no access to
/// the shell view.
pub struct WindowContributions<'a> {
    shell: &'a mut DesktopShellView,
}

impl WindowContributions<'_> {
    /// Add a tab. A tab with the same ID replaces it. A tab whose ID does not start with
    /// [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_sidebar_tab(&mut self, tab: SidebarTab) {
        if !tab.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let tabs = &mut self.shell.contributions.tabs;
        tabs.retain(|(known, _)| known.id != tab.id);
        tabs.push((tab, None));
    }

    /// The maker of streamed-response ports of the signed-in accounts, or `None` when the host
    /// attached none. A tab keeps it and makes a port when it opens a stream.
    pub fn stream_ports(&self) -> Option<StreamPorts> {
        self.shell.collab_runtime.stream_ports.clone()
    }
}

/// Extra composition that an app root runs on the shell of each new window after the host
/// attaches its services.
pub type ShellConfigure = fn(&mut WindowContributions<'_>);

#[derive(Default)]
pub(crate) struct Contributions {
    tabs: Vec<(SidebarTab, Option<(DocScope, AnyView)>)>,
}

impl Contributions {
    /// The tabs that show for `scope` at `placement`.
    pub(crate) fn shown_tabs<'a>(
        &'a self,
        scope: &'a DocScope,
        placement: SidebarTabPlacement,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a SidebarTab> {
        self.tabs
            .iter()
            .map(|(tab, _)| tab)
            .filter(move |tab| tab.placement == placement && shows(tab, scope, cx))
    }

    pub(crate) fn tab(&self, id: &str) -> Option<&SidebarTab> {
        self.tabs
            .iter()
            .map(|(tab, _)| tab)
            .find(|tab| tab.id == id)
    }

    /// The view of the contributed tab `tab` for `scope`, built at most once for each scope,
    /// or `None` when the tab does not show for `scope`.
    pub(crate) fn sidebar_view(
        &mut self,
        tab: DocInspectorTab,
        scope: Option<DocScope>,
        cx: &mut App,
    ) -> Option<AnyView> {
        let (DocInspectorTab::Contributed(id), Some(scope)) = (tab, scope) else {
            return None;
        };
        let (tab, view) = self.tabs.iter_mut().find(|(tab, _)| tab.id == id)?;
        if !shows(tab, &scope, cx) {
            return None;
        }
        match view {
            Some((shown, view)) if *shown == scope => Some(view.clone()),
            _ => {
                let built = (tab.build)(&scope, cx);
                *view = Some((scope, built.clone()));
                Some(built)
            }
        }
    }
}

fn shows(tab: &SidebarTab, scope: &DocScope, cx: &App) -> bool {
    tab.visible
        .as_ref()
        .is_none_or(|visible| visible(scope, cx))
}

impl DesktopShellView {
    /// Run `configure` on this window.
    pub fn configure(&mut self, configure: ShellConfigure) {
        configure(&mut WindowContributions { shell: self });
    }

    /// The scope of `doc_id` in the active workspace.
    pub(crate) fn doc_scope(&self, doc_id: &str) -> DocScope {
        let (account, workspace_id) = match self.active_cloud_workspace() {
            Some((account, workspace_id, ..)) => (Some(account), workspace_id),
            None => (None, self.state.store.active_workspace().id.clone()),
        };
        DocScope {
            account,
            workspace_id,
            doc_id: doc_id.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use ui::{AppContext as _, Context, IntoElement, Render, Styled, Window};
    use ui_tokens::{ThemeMode, icons};

    use super::*;
    use crate::{DesktopAppState, editor_host::tests::open_test_shell};

    thread_local! {
        /// The scopes that the sample tab built a view for.
        static BUILT: RefCell<Vec<DocScope>> = const { RefCell::new(Vec::new()) };
        static SAMPLE_VISIBLE: Cell<bool> = const { Cell::new(true) };
    }

    /// The sample panel fills its tab with this color, so a frame shows it also where the
    /// shell draws the clean panel again from the last frame.
    const PANEL_RGB: [u8; 3] = [0xff, 0x00, 0xff];

    struct Panel;

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            ui::div().size_full().bg(ui::rgb(0xff00ff))
        }
    }

    fn tab(id: &'static str, placement: SidebarTabPlacement) -> SidebarTab {
        SidebarTab {
            id,
            label: id,
            icon: icons::INFORMATION,
            placement,
            visible: None,
            build: Rc::new(|_, cx| cx.new(|_| Panel).into()),
        }
    }

    fn configure(slots: &mut WindowContributions<'_>) {
        slots.add_sidebar_tab(tab("contrib.first", SidebarTabPlacement::BeforeBuiltIn));
        slots.add_sidebar_tab(tab("unprefixed.tab", SidebarTabPlacement::AfterBuiltIn));
        slots.add_sidebar_tab(SidebarTab {
            visible: Some(Rc::new(|_, _| SAMPLE_VISIBLE.with(Cell::get))),
            build: Rc::new(|scope, cx| {
                BUILT.with(|built| built.borrow_mut().push(scope.clone()));
                cx.new(|_| Panel).into()
            }),
            ..tab("contrib.sample", SidebarTabPlacement::AfterBuiltIn)
        });
    }

    #[test]
    fn contributed_tabs_take_their_place_build_once_per_document_and_fall_back_to_a_built_in_tab() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let (first, second, workspace) = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    // A second registration of the same IDs replaces the first.
                    shell.configure(configure);
                    shell.configure(configure);
                    let first = shell.state.split.active().active_route().doc_id();
                    let first = first.unwrap().to_owned();
                    let second = (shell.state.store.docs.values())
                        .find(|doc| doc.meta.id != first && !doc.meta.trashed)
                        .map(|doc| doc.meta.id.clone())
                        .unwrap();
                    (
                        first,
                        second,
                        shell.state.store.active_workspace().id.clone(),
                    )
                })
                .unwrap()
        });
        let sample = DocInspectorTab::Contributed("contrib.sample");
        let missing = DocInspectorTab::Contributed("contrib.missing");
        // The open document, the tab, and whether the sample tab shows, then (builds so far,
        // the sample panel shows, the sample tab is in the switcher).
        let steps = [
            (&first, sample, true, (1, true, true)),
            (&first, sample, true, (1, true, true)),
            (&first, missing, true, (1, false, true)),
            (&second, sample, true, (2, true, true)),
            (&first, sample, true, (3, true, true)),
            (&first, sample, false, (3, false, false)),
        ];
        for (index, (doc, tab, visible, expected)) in steps.into_iter().enumerate() {
            SAMPLE_VISIBLE.with(|shown| shown.set(visible));
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.open_doc_in_active_pane(doc);
                        shell.state.inspector_tab = Some(tab);
                        cx.notify();
                    })
                    .unwrap()
            });
            window.request_frame();
            platform.run_until_parked();
            let (elements, painted) = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        let elements = window.frame_snapshot().elements.clone();
                        let inspector = elements["desktop.inspector"].bounds;
                        let frame = window.render_to_image().expect("render inspector");
                        let painted = frame.enumerate_pixels().any(|(x, y, pixel)| {
                            (x as f32) >= inspector.x
                                && (x as f32) < inspector.x + inspector.width
                                && (y as f32) >= inspector.y
                                && (y as f32) < inspector.y + inspector.height
                                && pixel.0[..3] == PANEL_RGB
                        });
                        (elements, painted)
                    })
                    .unwrap()
            });
            let shown = (
                BUILT.with(|built| built.borrow().len()),
                painted,
                elements.contains_key("contrib.sample"),
            );
            assert_eq!(shown, expected, "step {index}");
            let x = |id: &str| elements[id].bounds.x;
            assert!(
                x("contrib.first") < x("desktop.inspector.tab.info"),
                "step {index}"
            );
            assert!(!elements.contains_key("unprefixed.tab"), "step {index}");
            assert!(
                !elements.contains_key("desktop.inspector.empty"),
                "step {index}"
            );
        }
        let last = BUILT.with(|built| built.borrow().last().cloned()).unwrap();
        let expected = DocScope {
            account: None,
            workspace_id: workspace,
            doc_id: first,
        };
        assert_eq!(last, expected);
    }

    thread_local! {
        static STREAM_PORTS: RefCell<Option<StreamPorts>> = const { RefCell::new(None) };
        static MADE_PORTS: Cell<usize> = const { Cell::new(0) };
    }

    struct NoStreams;

    impl affine_client::remote::ByteStreamPort for NoStreams {
        fn open_stream<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: affine_client::remote::StreamRequest,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::ByteStream> {
            Box::pin(async { Err(affine_client::remote::RemoteError::ReadOnly) })
        }
    }

    fn keep_stream_ports(slots: &mut WindowContributions<'_>) {
        STREAM_PORTS.with(|kept| *kept.borrow_mut() = slots.stream_ports());
    }

    #[test]
    fn window_contributions_give_the_stream_ports_that_the_host_attached() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (_, app, handle, _) = open_test_shell(state, 1280, 800);
        let configured = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| shell.configure(keep_stream_ports))
                    .unwrap()
            });
            STREAM_PORTS.with(|kept| kept.borrow_mut().take())
        };
        assert!(configured().is_none());
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let ports: StreamPorts = Rc::new(|| {
                        MADE_PORTS.with(|made| made.set(made.get() + 1));
                        Box::new(NoStreams)
                    });
                    shell.attach_collab_ports(
                        crate::cloud::DesktopCollabPorts {
                            stream_ports: Some(ports),
                            ..Default::default()
                        },
                        cx,
                    );
                })
                .unwrap()
        });
        let ports = configured().expect("stream ports");
        let scope = AccountScope {
            origin: affine_store::CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        let request = affine_client::remote::StreamRequest {
            method: affine_client::remote::StreamMethod::Get,
            path: "/".into(),
            headers: Vec::new(),
            body: None,
        };
        // Each call makes a port of its own, which opens through the port of the host.
        for made in 1..=2 {
            let mut port = ports();
            let mut opened = port.open_stream(&scope, request.clone());
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            let std::task::Poll::Ready(opened) = opened.as_mut().poll(&mut cx) else {
                panic!("the port answers at once");
            };
            assert_eq!(
                opened.err(),
                Some(affine_client::remote::RemoteError::ReadOnly)
            );
            assert_eq!(MADE_PORTS.with(Cell::get), made);
        }
    }
}
