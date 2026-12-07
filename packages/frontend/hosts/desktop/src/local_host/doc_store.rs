//! The `LocalDocStore` of the shell over the SQLite workspace databases.

use super::*;

impl LocalDocStore for SqliteLocalStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        if workspace_id == LOCAL_REGISTRY_WORKSPACE_ID {
            let result = self.edit_index(|index| {
                let bytes = if doc_id == REGISTRY_DOC && !self.quarantined.borrow().is_empty() {
                    preserve_quarantined_registry(index, &update, &self.quarantined.borrow())
                } else {
                    None
                };
                index.registry.insert(
                    doc_id.to_owned(),
                    STANDARD.encode(bytes.as_deref().unwrap_or(&update)),
                );
            });
            self.report(result);
            return;
        }
        self.write_doc(None, workspace_id, doc_id, Some(update));
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        self.write_doc(None, workspace_id, doc_id, None);
    }

    fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
        let route = Some((workspace_id.to_owned(), doc_id.map(str::to_owned)));
        let result = self.edit_index(|index| index.route = route);
        self.report(result);
    }

    fn load_blobs(&self, workspace_id: &str) -> StoredBlobs {
        if !self.allows(workspace_id) || self.is_quarantined(workspace_id) {
            return StoredBlobs::new();
        }
        let result = self.store(workspace_id).and_then(|store| {
            self.runtime.block_on(async {
                let mut blobs = StoredBlobs::new();
                for listed in store.storage().list_blobs().await? {
                    if let Some(blob) = store.storage().get_blob(&listed.key).await? {
                        blobs.insert(blob.key, Arc::new(blob.data));
                    }
                }
                anyhow::Ok(blobs)
            })
        });
        result.unwrap_or_else(|error| {
            self.report(Err(error));
            Default::default()
        })
    }

    fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> Result<()> {
        self.allow(workspace_id)?;
        let store = self.store(workspace_id)?;
        self.runtime.block_on(store.storage().set_blob(SetBlob {
            key: blob_id.to_owned(),
            data: bytes.to_vec(),
            mime: BLOB_MIME.to_owned(),
        }))?;
        Ok(())
    }

    fn list_blob_metadata(&self, workspace_id: &str) -> Result<Vec<(String, u64)>> {
        if !self.allows(workspace_id) || self.is_quarantined(workspace_id) {
            return Ok(Vec::new());
        }
        let store = self.store(workspace_id)?;
        let listed = self.runtime.block_on(store.storage().list_blobs())?;
        Ok(listed
            .into_iter()
            .map(|blob| (blob.key, u64::try_from(blob.size).unwrap_or_default()))
            .collect())
    }

    fn delete_blob(&self, workspace_id: &str, blob_id: &str) -> Result<()> {
        ensure!(self.allows(workspace_id), "the workspace is unknown");
        let store = self.store(workspace_id)?;
        let deleted = store.storage().delete_blob(blob_id, true, 0);
        Ok(self.runtime.block_on(deleted)?)
    }

    fn set_tabs(&self, workspace_id: &str, tabs: &str) {
        let result = self.edit_index(|index| {
            match tabs {
                "" => index.tabs.remove(workspace_id),
                _ => index.tabs.insert(workspace_id.to_owned(), tabs.to_owned()),
            };
        });
        self.report(result);
    }

    fn tabs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.tabs.get(workspace_id).cloned())
    }

    fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
        let result = self.edit_index(|index| {
            match prefs {
                "" => index.explorer_prefs.remove(workspace_id),
                _ => index
                    .explorer_prefs
                    .insert(workspace_id.to_owned(), prefs.to_owned()),
            };
        });
        self.report(result);
    }

    fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
        self.latest(|index| index.explorer_prefs.get(workspace_id).cloned())
    }

    /// Forget a deleted workspace and keep a tombstone of it. Its database stays on disk, and
    /// no later start opens or imports it.
    fn clear_workspace_blobs(&self, workspace_id: &str) {
        if self.is_quarantined(workspace_id) {
            return;
        }
        self.queue
            .borrow_mut()
            .retain(|(_, write)| write.workspace() != workspace_id);
        if let Some(store) = self.stores.borrow_mut().remove(workspace_id) {
            let closed = self.runtime.block_on(async {
                let result = checkpoint(&store).await;
                store.close().await;
                result
            });
            self.report(closed);
        }
        let result = self.edit_index(|index| {
            index.workspaces.retain(|id| id != workspace_id);
            if let Some(encoded) = index.registry.get(REGISTRY_DOC)
                && let Ok(mut entries) = read_registry(Some(encoded))
            {
                entries.retain(|entry| entry["id"] != workspace_id);
                if let Ok(bytes) = serde_json::to_vec(&entries) {
                    index
                        .registry
                        .insert(REGISTRY_DOC.to_owned(), STANDARD.encode(bytes));
                }
            }
            if !index.deleted.iter().any(|id| id == workspace_id) {
                index.deleted.push(workspace_id.to_owned());
            }
            index.tabs.remove(workspace_id);
            index.explorer_prefs.remove(workspace_id);
            if index
                .route
                .as_ref()
                .is_some_and(|(id, _)| id == workspace_id)
            {
                index.route = None;
            }
        });
        self.report(result);
    }
}
