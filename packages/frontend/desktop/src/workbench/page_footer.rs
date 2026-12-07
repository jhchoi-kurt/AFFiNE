//! Bottom-of-page bi-directional links footer rendered via `PlaygroundView::set_page_footer_slot`.

use std::{
    collections::{BTreeMap, BTreeSet},
    hash::Hasher,
    rc::Rc,
};

use affine_store::directory::DocMode;
use playground::PageSlot;
use ui::{
    App, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};

use super::{DesktopShellView, search_input};
use crate::{
    DOC_ICON_SVG, DesktopFlexExt, DesktopPalette, EDGELESS_ICON_SVG, JOURNAL_ICON_SVG,
    doc_store::{DatabaseBacklink, DatabaseBacklinks},
};

const COLLAPSED_HEIGHT: f32 = 46.0;
const SECTION_HEADER_HEIGHT: f32 = 24.0;
const LINK_ROW_HEIGHT: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FooterLinkKind {
    Doc,
    Edgeless,
    Journal,
}

impl FooterLinkKind {
    fn from_meta(meta: &crate::doc_store::DesktopDocMeta) -> Self {
        if meta.journal_date.is_some() {
            Self::Journal
        } else if meta.default_mode == DocMode::Edgeless {
            Self::Edgeless
        } else {
            Self::Doc
        }
    }

    fn icon_svg(self) -> &'static [u8] {
        match self {
            Self::Journal => JOURNAL_ICON_SVG,
            Self::Edgeless => EDGELESS_ICON_SVG,
            Self::Doc => DOC_ICON_SVG,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FooterLinkItem {
    id: String,
    title: String,
    kind: FooterLinkKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FooterLinksKey {
    workspace_idx: usize,
    meta_rev: u64,
    link_index_rev: u64,
}

struct CachedFooterEntry {
    key: FooterLinksKey,
    db_rows: Rc<[DatabaseBacklink]>,
    backlinks: Rc<[FooterLinkItem]>,
    outgoing: Rc<[FooterLinkItem]>,
}

#[derive(Default)]
struct DocFooterCache {
    db_cache: DatabaseBacklinks,
    cached: Option<CachedFooterEntry>,
    builds: u64,
}

/// Per-document backlink and outgoing-link cache retained across steady-state frames.
#[derive(Default)]
pub(crate) struct PageFooterCache {
    workspace_id: String,
    docs: BTreeMap<String, DocFooterCache>,
}

impl PageFooterCache {
    #[cfg(test)]
    pub(crate) fn builds_for(&self, ws_id: &str, doc_id: &str) -> u64 {
        if self.workspace_id != ws_id {
            return 0;
        }
        self.docs.get(doc_id).map_or(0, |doc| doc.builds)
    }
}

pub(crate) fn show_sync_reset_toast(cx: &mut Context<DesktopShellView>) {
    search_input::show_shell_toast("Sync status reset", cx);
}

pub(crate) fn show_workspace_move_complete(cx: &mut Context<DesktopShellView>) {
    search_input::show_shell_toast("Workspace is now on AFFiNE Cloud", cx);
}

impl DesktopShellView {
    pub(crate) fn show_copied_link_toast(cx: &mut Context<Self>) {
        search_input::show_shell_toast("Copied link to clipboard", cx);
    }

    pub(crate) fn set_modal_focus(
        &mut self,
        modal: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_shell_focus(modal, window, cx);
    }

    pub(crate) fn prepare_page_footer_slot(
        &self,
        pane_idx: usize,
        doc_id: &str,
        palette: DesktopPalette,
        cx: &Context<Self>,
    ) -> (Option<PageSlot>, bool) {
        slot(pane_idx, doc_id, self, palette, cx)
    }
}

pub(crate) fn slot(
    pane_idx: usize,
    doc_id: &str,
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &Context<DesktopShellView>,
) -> (Option<PageSlot>, bool) {
    let Some(entry) = shell.state.store.get_doc(doc_id) else {
        return (None, true);
    };
    let ws_id = shell.state.store.active_workspace().id.clone();
    let expanded = shell
        .page_footer_expanded
        .contains(&(ws_id.clone(), doc_id.to_owned()));
    let (backlink_ids, outgoing_ids, settled) = if expanded {
        resolve_links(shell, &ws_id, doc_id, &entry.meta.outgoing_refs)
    } else {
        (Rc::from([]), Rc::from([]), true)
    };

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(
        &(
            pane_idx,
            &ws_id,
            doc_id,
            expanded,
            &*backlink_ids,
            &*outgoing_ids,
            shell.state.theme == ui_tokens::ThemeMode::Dark,
        ),
        &mut hasher,
    );
    let content_key = hasher.finish();

    let expected_height = if !expanded {
        COLLAPSED_HEIGHT
    } else {
        let bl_rows = backlink_ids.len().max(1);
        let out_rows = outgoing_ids.len().max(1);
        COLLAPSED_HEIGHT
            + 16.0
            + (SECTION_HEADER_HEIGHT * 2.0)
            + ((bl_rows + out_rows) as f32 * LINK_ROW_HEIGHT)
            + 12.0
    };

    let doc_id = doc_id.to_owned();
    let shell = cx.weak_entity();
    let slot = PageSlot::new(expected_height, content_key, move |_, app| {
        let Some(entity) = shell.upgrade() else {
            return div().into_any_element();
        };
        render_footer(
            pane_idx,
            &ws_id,
            &doc_id,
            &backlink_ids,
            &outgoing_ids,
            palette,
            &entity,
            app,
        )
    });
    (Some(slot), settled)
}

fn resolve_links(
    shell: &DesktopShellView,
    ws_id: &str,
    doc_id: &str,
    outgoing_refs: &[String],
) -> (Rc<[FooterLinkItem]>, Rc<[FooterLinkItem]>, bool) {
    let store = &shell.state.store;
    let key = FooterLinksKey {
        workspace_idx: store.active_workspace_idx,
        meta_rev: store.derived.meta_rev,
        link_index_rev: store.derived_work().link_index_updates,
    };
    let mut cache = shell.page_footer_cache.borrow_mut();
    if cache.workspace_id != ws_id {
        cache.docs.clear();
        cache.workspace_id = ws_id.to_owned();
    }
    let doc_cache = cache.docs.entry(doc_id.to_owned()).or_default();
    let (db_rows, settled) = store.database_backlink_rows(doc_id, &mut doc_cache.db_cache);
    if let Some(cached) = doc_cache
        .cached
        .as_ref()
        .filter(|cached| cached.key == key && Rc::ptr_eq(&cached.db_rows, &db_rows))
    {
        return (
            Rc::clone(&cached.backlinks),
            Rc::clone(&cached.outgoing),
            settled,
        );
    }

    let backlinks: Rc<[FooterLinkItem]> = collect_backlink_items(shell, doc_id, &db_rows).into();
    let outgoing: Rc<[FooterLinkItem]> = collect_outgoing_items(shell, outgoing_refs).into();
    doc_cache.builds += 1;
    doc_cache.cached = Some(CachedFooterEntry {
        key,
        db_rows,
        backlinks: Rc::clone(&backlinks),
        outgoing: Rc::clone(&outgoing),
    });
    (backlinks, outgoing, settled)
}

fn collect_backlink_items(
    shell: &DesktopShellView,
    doc_id: &str,
    db_rows: &[DatabaseBacklink],
) -> Vec<FooterLinkItem> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let store = &shell.state.store;
    for meta in store.backlinks_for(doc_id) {
        if seen.insert(meta.id.clone()) {
            rows.push(FooterLinkItem {
                id: meta.id.clone(),
                title: meta.title.clone(),
                kind: FooterLinkKind::from_meta(meta),
            });
        }
    }
    for db_row in db_rows {
        if seen.insert(db_row.doc_id.clone())
            && let Some(entry) = store.get_doc(&db_row.doc_id)
            && !entry.meta.trashed
        {
            rows.push(FooterLinkItem {
                id: entry.meta.id.clone(),
                title: entry.meta.title.clone(),
                kind: FooterLinkKind::from_meta(&entry.meta),
            });
        }
    }
    rows
}

fn collect_outgoing_items(shell: &DesktopShellView, refs: &[String]) -> Vec<FooterLinkItem> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let store = &shell.state.store;
    for id in refs {
        if seen.insert(id.clone())
            && let Some(entry) = store.get_doc(id)
            && !entry.meta.trashed
        {
            rows.push(FooterLinkItem {
                id: entry.meta.id.clone(),
                title: entry.meta.title.clone(),
                kind: FooterLinkKind::from_meta(&entry.meta),
            });
        }
    }
    rows
}

fn footer_snapshot(pane_idx: usize, part: &str) -> SharedString {
    if pane_idx == 0 {
        format!("desktop.page_footer.{part}").into()
    } else {
        format!("desktop.pane.{pane_idx}.page_footer.{part}").into()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_footer(
    pane_idx: usize,
    ws_id: &str,
    doc_id: &str,
    backlinks: &[FooterLinkItem],
    outgoing: &[FooterLinkItem],
    palette: DesktopPalette,
    shell_entity: &ui::Entity<DesktopShellView>,
    app: &App,
) -> ui::AnyElement {
    let shell = shell_entity.read(app);
    let expanded = shell
        .page_footer_expanded
        .contains(&(ws_id.to_owned(), doc_id.to_owned()));

    let root_id: SharedString = if pane_idx == 0 {
        "desktop.page_footer".into()
    } else {
        format!("desktop.pane.{pane_idx}.page_footer").into()
    };
    let toggle_label = if expanded { "Hide" } else { "Show" };
    let toggle_shell = shell_entity.downgrade();
    let toggle_ws = ws_id.to_owned();
    let toggle_doc = doc_id.to_owned();

    let mut container = div()
        .id(ui::ElementId::Name(root_id.clone()))
        .snapshot(root_id.clone(), Some("desktop.workbench"))
        .w_full()
        .pt(px(12.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if !expanded {
        container = container.child(div().w_full().h(px(1.0)).bg(palette.border));
    }

    container = container.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .child("Bi-Directional Links"),
            )
            .child(
                div()
                    .id(ui::ElementId::Name(footer_snapshot(pane_idx, "toggle")))
                    .snapshot(
                        footer_snapshot(pane_idx, "toggle"),
                        Some("desktop.workbench"),
                    )
                    .snapshot_text(toggle_label)
                    .min_h(px(24.0))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .hover(move |s| s.bg(palette.hover_overlay))
                    .cursor_pointer()
                    .on_click(move |_, _, app| {
                        let key = (toggle_ws.clone(), toggle_doc.clone());
                        let _ = toggle_shell.update(app, |view, cx| {
                            if !view.page_footer_expanded.remove(&key) {
                                view.page_footer_expanded.insert(key);
                            }
                            cx.notify();
                        });
                    })
                    .child(toggle_label),
            ),
    );

    if expanded {
        container = container
            .child(div().w_full().h(px(1.0)).bg(palette.border))
            .child(render_link_group(
                "Backlinks",
                "backlinks",
                backlinks,
                ws_id,
                palette,
                shell_entity,
            ))
            .child(render_link_group(
                "Outgoing links",
                "outgoing",
                outgoing,
                ws_id,
                palette,
                shell_entity,
            ));
    }

    container.into_any_element()
}

fn render_link_group(
    title: &'static str,
    group_key: &'static str,
    links: &[FooterLinkItem],
    ws_id: &str,
    palette: DesktopPalette,
    shell_entity: &ui::Entity<DesktopShellView>,
) -> ui::Div {
    let mut section = div().flex().flex_col().gap(px(2.0)).child(
        div()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_muted)
            .py(px(2.0))
            .child(format!("{title} · {}", links.len())),
    );
    if links.is_empty() {
        return section.child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .px(px(6.0))
                .py(px(4.0))
                .child(if group_key == "backlinks" {
                    "No backlinks"
                } else {
                    "No outgoing links"
                }),
        );
    }
    for item in links {
        let id = &item.id;
        let label: SharedString = if item.title.trim().is_empty() {
            SharedString::new_static("Untitled")
        } else {
            item.title.clone().into()
        };
        let icon = item.kind.icon_svg();
        let click_shell = shell_entity.downgrade();
        let target_ws = ws_id.to_owned();
        let target_id = id.clone();
        section = section.child(
            div()
                .id(ui::ElementId::NamedInteger(
                    SharedString::new_static("page-footer-link"),
                    ui::hash(&(group_key, id.as_str())),
                ))
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_h(px(LINK_ROW_HEIGHT))
                .px(px(6.0))
                .rounded(px(6.0))
                .text_size(px(13.0))
                .text_color(palette.text_primary)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_click(move |event, _, app| {
                    let modifiers = event.modifiers();
                    let _ = click_shell.update(app, |shell, cx| {
                        if shell.state.store.active_workspace().id != target_ws {
                            return;
                        }
                        if modifiers.shift {
                            shell.state.open_peek_view_with_mode(&target_id, None);
                        } else if modifiers.platform || modifiers.control {
                            shell.state.open_header_doc_in_new_tab(&target_id);
                        } else {
                            shell.state.open_doc_in_active_pane(&target_id);
                        }
                        cx.notify();
                    });
                })
                .child(
                    svg()
                        .data(icon)
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_muted),
                )
                .child(div().min_w_0().truncate().child(label)),
        );
    }
    section
}
