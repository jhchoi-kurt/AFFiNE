//! Blob reads and deletes of the local store for the workspace storage settings.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{Result, anyhow};

use super::{DesktopShellView, LocalBlobs, StoredBlobs};
use crate::editor_host::DesktopEditorHost;

impl DesktopShellView {
    /// The key and byte size of each blob that the local store keeps for `workspace_id`.
    pub(crate) fn stored_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        match &self.local {
            Some(local) => local.workspaces.store.list_blob_metadata(workspace_id),
            None => Ok(Vec::new()),
        }
    }

    /// Whether a local store keeps the blobs of the local workspaces.
    pub(crate) fn has_local_store(&self) -> bool {
        self.local.is_some()
    }

    /// Delete the blob `key` of `workspace_id` for good, from the local store and the shell.
    pub(crate) fn delete_stored_blob(&mut self, workspace_id: &str, key: &str) -> Result<()> {
        let local = self
            .local
            .as_ref()
            .ok_or_else(|| anyhow!("This workspace has no local storage"))?;
        if let Some(session) = local.workspaces.sessions.borrow().get(workspace_id) {
            let mut blobs = session.blobs.borrow_mut();
            blobs.pending.remove(key);
            blobs.submitted.remove(key);
        }
        local.workspaces.store.delete_blob(workspace_id, key)?;
        self.editor_host.remove_workspace_blob(workspace_id, key);
        Ok(())
    }
}

/// Apply the blob changes that other windows stored. New bytes go to the editors. A deleted
/// blob leaves the editors and the writes of this window, unless this window writes it again.
pub(super) fn apply_stored_blobs(
    editor_host: &mut DesktopEditorHost,
    workspace: &str,
    state: &mut LocalBlobs,
    blobs: BTreeMap<String, Option<Arc<Vec<u8>>>>,
) {
    let mut written = StoredBlobs::new();
    for (id, bytes) in blobs {
        if state.pending.contains_key(&id) {
            continue;
        }
        match bytes {
            Some(bytes) => {
                state.submitted.insert(id.clone(), Arc::downgrade(&bytes));
                written.insert(id, bytes);
            }
            None => {
                state.submitted.remove(&id);
                editor_host.remove_workspace_blob(workspace, &id);
            }
        }
    }
    editor_host.seed_workspace_blobs(workspace, &written);
}
