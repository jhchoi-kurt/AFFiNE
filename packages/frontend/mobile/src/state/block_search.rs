//! Block hits of the `Search` route.
//!
//! The native hosts give the shell a block search source for each workspace that their
//! `HostSyncBridge` mounts. Without a source (Web, previews, the showcase) the route shows the
//! title hits only.

use std::{future::Future, pin::Pin, rc::Rc};

use affine_client::{
    ClientResult,
    search::{BlockSearchHit, SnippetPart},
};

use super::MobileAppState;

/// The answer of a [`BlockSearch`].
pub type BlockSearchFuture = Pin<Box<dyn Future<Output = ClientResult<Vec<BlockSearchHit>>>>>;

/// Searches the blocks of the workspace that the source belongs to.
pub type BlockSearch = Rc<dyn Fn(String) -> BlockSearchFuture>;

/// The most block hits that the route shows.
pub const BLOCK_HIT_LIMIT: usize = 20;

/// The block search of the shown workspace and the hits of its last answer.
#[derive(Default)]
pub struct BlockSearchState {
    pub(crate) source: Option<BlockSearch>,
    /// The workspace and the query of the last search sent.
    pub(crate) sent: Option<(String, String)>,
    /// The workspace and the query that `hits` answer.
    pub(crate) answered: Option<(String, String)>,
    pub(crate) hits: Vec<BlockSearchHit>,
}

impl BlockSearchState {
    /// Replace the source. The hits of the old source leave.
    pub fn set_source(&mut self, source: Option<BlockSearch>) {
        *self = Self {
            source,
            ..Self::default()
        };
    }

    /// Forget the last query and its answer. A search that waits or runs shows no answer.
    pub(crate) fn clear_answer(&mut self) {
        self.sent = None;
        self.answered = None;
        self.hits.clear();
    }

    /// The query to send to the source now: a non-empty query that differs from the last one
    /// sent for `workspace`.
    pub(crate) fn next_query(&self, workspace: &str, query: &str) -> Option<String> {
        let query = query.trim();
        let sent = self
            .sent
            .as_ref()
            .is_some_and(|(ws, q)| ws == workspace && q == query);
        (self.source.is_some() && !query.is_empty() && !sent).then(|| query.to_owned())
    }

    /// Show `hits` as the answer to `query` in `workspace`.
    pub fn apply_answer(&mut self, workspace: String, query: String, hits: Vec<BlockSearchHit>) {
        self.answered = Some((workspace, query));
        self.hits = hits;
    }

    /// The hits to show for `query` in `workspace`. An answer to an earlier query of the same
    /// workspace stays until its successor arrives, so the list does not flicker while typing.
    pub(crate) fn hits_for(&self, workspace: &str, query: &str) -> &[BlockSearchHit] {
        match &self.answered {
            Some((ws, _)) if ws == workspace && !query.trim().is_empty() => &self.hits,
            _ => &[],
        }
    }
}

/// One block hit of a document that the workspace lists outside the trash.
pub(crate) struct BlockRow {
    /// Element and accessibility node ID.
    pub(crate) id: String,
    pub(crate) doc_id: String,
    pub(crate) block_id: String,
    /// Title of the document, or `untitled`.
    pub(crate) title: String,
    /// The snippet on one line.
    pub(crate) text: String,
    /// UTF-16 spans of the matched text in `text`.
    pub(crate) spans: Vec<(usize, usize)>,
}

impl MobileAppState {
    /// The block rows for the query of the `Search` route, in the order of the source.
    pub(crate) fn search_block_rows(&self, untitled: &str) -> Vec<BlockRow> {
        let workspace = &self.active_workspace().scope.workspace_id;
        self.block_search
            .hits_for(workspace, &self.search_query)
            .iter()
            .filter_map(|hit| {
                let doc = self.doc_by_id(&hit.doc_id).filter(|doc| !doc.trashed)?;
                let (text, spans) = snippet_text(&hit.snippet);
                let title = doc.title.trim();
                Some(BlockRow {
                    id: format!("mobile.search.block.{}.{}", hit.doc_id, hit.block_id),
                    doc_id: hit.doc_id.clone(),
                    block_id: hit.block_id.clone(),
                    title: if title.is_empty() { untitled } else { title }.to_owned(),
                    text,
                    spans,
                })
            })
            .take(BLOCK_HIT_LIMIT)
            .collect()
    }
}

/// The text of a snippet on one line and the UTF-16 spans of its matched parts.
fn snippet_text(parts: &[SnippetPart]) -> (String, Vec<(usize, usize)>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut at = 0;
    for part in parts {
        let piece = part.text.replace(['\n', '\r'], " ");
        let len = piece.encode_utf16().count();
        if part.matched && len > 0 {
            spans.push((at, at + len));
        }
        at += len;
        text.push_str(&piece);
    }
    (text, spans)
}

impl std::fmt::Debug for BlockSearchState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockSearchState")
            .field("source", &self.source.is_some())
            .field("sent", &self.sent)
            .field("answered", &self.answered)
            .field("hits", &self.hits.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{MobileLocale, showcase::seed_showcase_state};

    #[test]
    fn snippet_text_joins_parts_into_one_line_with_utf16_spans() {
        let part = |text: &str, matched| SnippetPart {
            text: text.into(),
            matched,
        };
        let cases: [(Vec<SnippetPart>, &str, Vec<(usize, usize)>); 3] = [
            (
                vec![part("violet ", false), part("quasar", true)],
                "violet quasar",
                vec![(7, 13)],
            ),
            (
                vec![part("看𝒳", false), part("星星", true), part("\nend", false)],
                "看𝒳星星 end",
                vec![(3, 5)],
            ),
            (vec![part("", true), part("plain", false)], "plain", vec![]),
        ];
        for (parts, text, spans) in cases {
            assert_eq!(snippet_text(&parts), (text.to_owned(), spans), "{text}");
        }
    }

    #[test]
    fn queries_go_once_per_change_and_rows_skip_trashed_documents() {
        let mut s = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
        let ws = s.active_workspace().scope.workspace_id.clone();
        let blocks = &mut s.block_search;
        // Without a source no query goes out.
        assert_eq!(blocks.next_query(&ws, "quasar"), None);
        let source: BlockSearch =
            Rc::new(|_| -> BlockSearchFuture { Box::pin(async { Ok(Vec::new()) }) });
        blocks.set_source(Some(source));
        assert_eq!(blocks.next_query(&ws, "  "), None);
        assert_eq!(blocks.next_query(&ws, " quasar "), Some("quasar".into()));
        blocks.sent = Some((ws.clone(), "quasar".into()));
        assert_eq!(blocks.next_query(&ws, "quasar"), None);
        assert_eq!(
            blocks.next_query("ws-other", "quasar"),
            Some("quasar".into())
        );

        let hit = |doc: &str| BlockSearchHit {
            doc_id: doc.into(),
            block_id: "b".into(),
            snippet: vec![SnippetPart {
                text: "quasar".into(),
                matched: true,
            }],
        };
        let hits = vec![hit("doc-arch"), hit("doc-trash"), hit("doc-missing")];
        blocks.apply_answer(ws.clone(), "quasar".into(), hits);
        s.search_query = "quasar".into();
        let rows = s.search_block_rows("Untitled");
        let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["mobile.search.block.doc-arch.b"]);
        assert_eq!(rows[0].spans, [(0, 6)]);
        // An empty query and another source show no block rows.
        s.search_query.clear();
        assert!(s.search_block_rows("Untitled").is_empty());
        s.search_query = "quasar".into();
        s.block_search.set_source(None);
        assert!(s.search_block_rows("Untitled").is_empty());
    }
}
