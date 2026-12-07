//! The block hits of `Search`: the queries that go to the block search source of the host, and
//! one row for each block, with the title of its document above the highlighted snippet of the
//! block text.

use std::{rc::Rc, time::Duration};

use affine_client::{DirectKind, Origin};
use ui::{
    Context, Direction, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    px, svg,
};
use ui_tokens::icons;

use crate::state::{BlockRow, BlockSearch, MobileAppState};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    highlight::{render_highlighted_line, snippet_window_utf16},
    row_dir,
};

/// Height of one block row: the document title line and the snippet line.
pub(super) const BLOCK_ROW_H: f32 = 64.0;
/// The most UTF-16 units of a snippet line.
const SNIPPET_UTF16: usize = 44;

/// The pause after the last keystroke before a query goes to the source.
const QUERY_PAUSE: Duration = Duration::from_millis(120);

/// Send the query of the `Search` route to the block search source when it changed. The answer
/// applies only while the source, the workspace, and the query are still those it answers.
pub(super) fn query_search_blocks(state: &mut MobileAppState, cx: &mut Context<MobileShellView>) {
    let workspace = state.active_workspace().scope.workspace_id.clone();
    let blocks = &mut state.block_search;
    if state.search_query.trim().is_empty() {
        blocks.clear_answer();
        return;
    }
    let (Some(query), Some(search)) = (
        blocks.next_query(&workspace, &state.search_query),
        blocks.source.clone(),
    ) else {
        return;
    };
    let key = (workspace, query);
    blocks.sent = Some(key.clone());
    let is_current =
        move |shell: &MobileShellView, search: &BlockSearch, key: &(String, String)| {
            let blocks = &shell.state.block_search;
            blocks.sent.as_ref() == Some(key)
                && blocks
                    .source
                    .as_ref()
                    .is_some_and(|active| Rc::ptr_eq(active, search))
        };
    let pause = cx.background_executor().timer(QUERY_PAUSE);
    cx.spawn(async move |view, cx| {
        pause.await;
        if !view
            .update(cx, |shell, _| is_current(shell, &search, &key))
            .unwrap_or(false)
        {
            return;
        }
        let answer = search(key.1.clone()).await;
        let _ = view.update(cx, |shell, cx| {
            if !is_current(shell, &search, &key) {
                return;
            }
            let blocks = &mut shell.state.block_search;
            let Ok(hits) = answer else {
                // The hits of the last answer stay. `sent` stays too: a memory warning can end the
                // search, and a retry from the next frame would build the index again at once. A
                // new query or a return to `Search` sends again.
                return;
            };
            let (workspace, query) = key;
            blocks.apply_answer(workspace, query, hits);
            cx.notify();
        });
    })
    .detach();
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_block_list(
    rows: Vec<BlockRow>,
    start_y: f32,
    scroll_y: f32,
    avail_h: f32,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::Div {
    let mut list = div()
        .w_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, row) in rows.into_iter().enumerate() {
        let row_y = start_y + idx as f32 * BLOCK_ROW_H;
        let in_view = row_y >= scroll_y - 0.5 && row_y + BLOCK_ROW_H <= scroll_y + avail_h - 12.0;
        let BlockRow {
            id: row_id,
            doc_id,
            block_id,
            title,
            text,
            spans,
        } = row;
        let (text, spans) = snippet_window_utf16(&text, &spans, SNIPPET_UTF16);
        let mut item = div()
            .id(row_id.clone())
            .relative()
            .w_full()
            .h(px(BLOCK_ROW_H))
            .flex_shrink(0.0)
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                let origin = Origin::Direct(DirectKind::Search);
                this.state.open_doc_block(&doc_id, &block_id, origin);
                cx.notify();
            }))
            .child(a11y_bounds_probe(row_id.clone(), a11y_bounds.clone()))
            .child(
                row_dir(dir)
                    .w_full()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(
                        svg()
                            .data(icons::PAGE.svg.as_bytes())
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .align_start_for(dir)
                            .child(title),
                    ),
            )
            .child(render_highlighted_line(
                &text,
                &spans,
                14.0,
                palette.text_primary,
                palette.accent,
                palette.accent_soft,
                dir,
            ));
        if in_view {
            item = item.snapshot(row_id, Some("mobile.shell.root"));
        }
        if idx > 0 {
            item = item.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(item);
    }
    list
}
