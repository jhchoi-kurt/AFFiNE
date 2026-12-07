//! Inline comment anchors written into stored documents.

use blocksuite_playground_doc::{
    comment::inline_comment_key,
    read::{BlockContent, BlockNode},
};
use playground::CommentSelection;
use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use super::{DesktopDocStore, LiveDocEntry};

impl DesktopDocStore {
    /// Mark the selected text with comment `id` in its stored document as one undo step and
    /// queue the update for the connected session. Returns whether the document changed.
    pub(crate) fn attach_comment(
        &mut self,
        selection: &CommentSelection,
        id: &str,
        now_ms: i64,
    ) -> bool {
        let doc_id = selection.document_id.as_str();
        self.commit_comment_edit(doc_id, |entry| {
            let session = &mut entry.session;
            let _ = session.stop_capturing();
            let attached = selection.attach(session, id, now_ms as u64);
            let _ = session.stop_capturing();
            matches!(attached, Ok(Some(_)))
        })
    }

    /// Update or remove all inline comment marks for `id` in the stored document and queue the
    /// diff for the connected session. Returns whether the document changed.
    pub(crate) fn update_comment_mark(
        &mut self,
        doc_id: &str,
        id: &str,
        open: Option<bool>,
        now_ms: i64,
    ) -> bool {
        let key = inline_comment_key(id);
        let value = match open {
            Some(true) => Any::True,
            Some(false) => Any::False,
            None => Any::Null,
        };
        self.commit_comment_edit(doc_id, |entry| {
            let mut spans = Vec::new();
            if let Some(root) = &entry.snapshot.root {
                comment_spans(root, &key, &value, &mut spans);
            }
            if spans.is_empty() {
                return false;
            }
            let commit = entry.session.structural_edit(now_ms as u64, |page| {
                for (block, start, length) in spans {
                    page.format_text(
                        &block,
                        "prop:text",
                        start,
                        length,
                        TextAttributes::from([(key.clone(), value.clone())]),
                        now_ms as u64,
                    )?;
                }
                Ok(())
            });
            matches!(commit, Ok(Some(_)))
        })
    }

    fn commit_comment_edit(
        &mut self,
        doc_id: &str,
        edit: impl FnOnce(&mut LiveDocEntry) -> bool,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let Some(entry) = self
            .docs
            .get_mut(doc_id)
            .filter(|entry| !entry.meta.trashed)
        else {
            return false;
        };
        let Ok(before) = entry.session.encode_state_vector_v1() else {
            return false;
        };
        if !edit(entry) {
            return false;
        }
        let Ok(snapshot) = entry.session.read_page_snapshot() else {
            return false;
        };
        entry.snapshot = snapshot;
        entry.revision = entry.session.revision();
        let delta = entry.session.encode_diff_v1(&before).ok();
        if let Some(delta) = delta {
            self.enqueue_doc_update(doc_id, delta);
        }
        true
    }
}

fn comment_spans(block: &BlockNode, key: &str, value: &Any, spans: &mut Vec<(String, u64, u64)>) {
    if let BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } = &block.content {
        let mut offset = 0;
        for operation in &text.delta {
            if let TextDeltaOp::Insert { insert, format } = operation {
                let length = match insert {
                    TextInsert::Text(text) => text.encode_utf16().count(),
                    TextInsert::Embed(embed) => embed.len(),
                } as u64;
                if let Some(old) = format.as_ref().and_then(|format| format.get(key))
                    && *old != Any::Null
                    && old != value
                {
                    spans.push((block.id.clone(), offset, length));
                }
                offset += length;
            }
        }
    }
    for child in &block.children {
        comment_spans(child, key, value, spans);
    }
}
