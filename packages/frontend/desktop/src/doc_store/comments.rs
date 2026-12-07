//! Inline comment anchors written into stored documents.

use playground::CommentSelection;

use super::DesktopDocStore;

impl DesktopDocStore {
    /// Mark the selected text with comment `id` in its stored document as one undo step and
    /// queue the update for the connected session. Returns whether the document changed.
    pub(crate) fn attach_comment(
        &mut self,
        selection: &CommentSelection,
        id: &str,
        now_ms: i64,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let doc_id = selection.document_id.as_str();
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
        let session = &mut entry.session;
        let _ = session.stop_capturing();
        let attached = selection.attach(session, id, now_ms as u64);
        let _ = session.stop_capturing();
        if !matches!(attached, Ok(Some(_))) {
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
