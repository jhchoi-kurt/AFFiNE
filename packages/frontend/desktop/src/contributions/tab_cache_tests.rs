#![cfg(not(target_family = "wasm"))]
//! The kept views of contributed tabs: least recently shown first out, dropped for a closed
//! document and for a new sign-in of the account.

use std::cell::Cell;

use affine_store::CanonicalOrigin;
use ui::{Context, IntoElement, Render, Window};
use ui_tokens::icons;

use super::*;
use crate::{DesktopAppState, editor_host::tests::open_test_shell};

struct Panel;

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div()
    }
}

const TAB: DocInspectorTab = DocInspectorTab::Contributed("contrib.cache");

#[test]
fn tab_views_keep_eight_documents_and_drop_closed_documents_and_new_sign_ins() {
    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let (_platform, app, handle, _window) = open_test_shell(state, 1280, 800);
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let builds = Rc::new(Cell::new(0));
                let counted = builds.clone();
                shell.contributions.tabs.push((
                    SidebarTab {
                        id: "contrib.cache",
                        label: "Cache",
                        label_in: None,
                        icon: icons::INFORMATION,
                        placement: SidebarTabPlacement::AfterBuiltIn,
                        visible: None,
                        build: Rc::new(move |_, cx| {
                            counted.set(counted.get() + 1);
                            cx.new(|_| Panel).into()
                        }),
                    },
                    Vec::new(),
                ));
                let local = shell.doc_scope("");
                let scope = |doc: &str| DocScope {
                    doc_id: doc.into(),
                    ..local.clone()
                };
                let show = |shell: &mut DesktopShellView,
                            scope: DocScope,
                            epoch: Option<u64>,
                            cx: &mut Context<DesktopShellView>| {
                    shell
                        .contributions
                        .sidebar_view(TAB, Some(scope), epoch, cx)
                        .unwrap()
                        .entity_id()
                };

                // docA -> docB -> docA shows the first view of docA again.
                let a = show(shell, scope("a"), None, cx);
                show(shell, scope("b"), None, cx);
                assert_eq!(show(shell, scope("a"), None, cx), a);
                assert_eq!(builds.get(), 2);

                // Seven more documents keep docA (shown last) and drop docB first.
                for doc in 0..7 {
                    show(shell, scope(&format!("d{doc}")), None, cx);
                }
                assert_eq!(builds.get(), 9);
                assert_eq!(show(shell, scope("a"), None, cx), a);
                show(shell, scope("b"), None, cx);
                assert_eq!(builds.get(), 10);
                let kept = shell.contributions.tabs[0].1.len();
                assert_eq!(kept, TAB_VIEWS_PER_TAB);

                // A document in the trash or no longer in the store loses its view.
                let doc = (shell.state.store.docs.iter())
                    .find(|(_, entry)| !entry.meta.trashed)
                    .map(|(id, _)| id.clone())
                    .unwrap();
                let shown = show(shell, scope(&doc), None, cx);
                shell.sync_contributions(cx);
                assert_eq!(show(shell, scope(&doc), None, cx), shown);
                assert!(shell.state.store.trash_doc(&doc, 1));
                shell.sync_contributions(cx);
                assert_ne!(show(shell, scope(&doc), None, cx), shown);
                let views = &shell.contributions.tabs[0].1;
                assert!(
                    views.iter().all(|view| view.scope.doc_id == doc),
                    "{}",
                    views.len()
                );

                // A view of an account goes when it signs out or signs in again.
                let account = AccountScope {
                    origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    user_id: "alice".into(),
                };
                let remote = DocScope {
                    account: Some(account.clone()),
                    workspace_id: "remote".into(),
                    doc_id: "r".into(),
                };
                let generations = [(Some(1), true), (Some(2), false), (None, false)];
                shell.cloud.auth_generations.insert(account.clone(), 1);
                let mut view = show(shell, remote.clone(), Some(1), cx);
                for (generation, kept) in generations {
                    match generation {
                        Some(generation) => {
                            shell
                                .cloud
                                .auth_generations
                                .insert(account.clone(), generation);
                        }
                        None => {
                            shell.cloud.auth_generations.remove(&account);
                        }
                    }
                    shell.sync_contributions(cx);
                    let epoch = shell.scope_epoch(&remote);
                    assert_eq!(epoch, generation);
                    let shown = show(shell, remote.clone(), epoch, cx);
                    assert_eq!(shown == view, kept, "{generation:?}");
                    view = shown;
                }
            })
            .unwrap()
    });
}
