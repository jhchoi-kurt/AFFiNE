#![cfg(not(target_arch = "wasm32"))]

//! Unused blob management of a cloud workspace on the Storage settings page.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    HostKind, WorkspaceSession,
    auth::AccountAccess,
    remote::{
        BlobManagementPort, BlobReceipt, BlobReceiptKind, DocumentPeer, ManagedBlob, PeerInput,
        PeerTransportAction, PushUpdate, RemoteFuture, RemoteResult, WorkspaceCapabilities,
    },
};
use affine_store::{AccountScope, DocAddress, PeerSyncEvent, PeerSyncState};
use ui_tokens::ThemeMode;
use y_octo::Any;

use super::tests::{
    NOW, ROWS, has_element, listed_rows, notice, open_session, reference_update, scroll_to_end,
};
use crate::{
    DesktopAppState, WorkspaceKind,
    cloud::{CloudBinding, DesktopCollabPorts},
    doc_store::{DocHydrationState, SessionWriter},
    settings_modal::{pages::Page, tests::Session},
};

struct ReadyPeer;

impl DocumentPeer for ReadyPeer {
    fn state(&self) -> PeerSyncState {
        PeerSyncState::Ready
    }
    fn pending_pushes(&self) -> usize {
        0
    }
    fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn discard(&mut self, _: &DocAddress) {}
    fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        Vec::new()
    }
    fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
        Ok(())
    }
    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

#[derive(Default)]
struct ServerBlobs {
    listed: Vec<ManagedBlob>,
    lists: usize,
    purged: Vec<String>,
    /// Holds each purge answer until the test clears it.
    held: bool,
    waker: Option<std::task::Waker>,
}

/// Resolves once the test stops holding the purge answers.
struct Held(Rc<RefCell<ServerBlobs>>);

impl std::future::Future for Held {
    type Output = ();

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        let mut server = self.0.borrow_mut();
        if server.held {
            server.waker = Some(cx.waker().clone());
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    }
}

struct FakeBlobPort(Rc<RefCell<ServerBlobs>>);

impl BlobManagementPort for FakeBlobPort {
    fn list_workspace_blobs<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
    ) -> RemoteFuture<'a, Vec<ManagedBlob>> {
        let mut server = self.0.borrow_mut();
        server.lists += 1;
        let listed = server.listed.clone();
        Box::pin(async move { Ok(listed) })
    }

    fn purge_blob<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let mut server = self.0.borrow_mut();
        server.purged.push(key.to_owned());
        server.listed.retain(|blob| blob.key != key);
        let held = Held(self.0.clone());
        Box::pin(async move {
            held.await;
            Ok(BlobReceipt {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
                key: key.to_owned(),
                kind: BlobReceiptKind::Deleted,
            })
        })
    }
}

fn managed(key: &str) -> ManagedBlob {
    ManagedBlob {
        key: key.into(),
        mime: "image/png".into(),
        size_bytes: 2048,
        created_at_ms: NOW,
    }
}

/// A synced cloud workspace whose server lists `used`, `unused-1`, and `unused-2`, with a
/// document that uses `used`, and the Storage settings page open.
fn cloud_storage_session() -> (Session, Rc<RefCell<ServerBlobs>>, AccountScope) {
    const REMOTE: &str = "remote-ws";
    let scope = AccountScope {
        origin: "https://example.com".parse().unwrap(),
        user_id: "lin".into(),
    };
    let server = Rc::new(RefCell::new(ServerBlobs {
        listed: ["used", "unused-1", "unused-2"].map(managed).to_vec(),
        ..Default::default()
    }));
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_settings();
    let session = open_session(state);
    session.shell(|view, _, cx| {
        let idx = view.state().store.active_workspace_idx;
        view.state_mut().store.workspaces[idx].kind = WorkspaceKind::Cloud;
        let shell_id = view.state().store.active_workspace().id.clone();
        let mut replica = WorkspaceSession::new(
            REMOTE,
            "lin",
            1,
            HostKind::Native,
            "demo",
            "https://example.com",
            NOW,
        )
        .unwrap();
        replica.bind_document_peer(Box::new(ReadyPeer)).unwrap();
        let replica = Arc::new(Mutex::new(replica));
        let editor_updates = crate::doc_store::PendingUpdates::default();
        let store = &mut view.state_mut().store;
        for entry in store.docs.values_mut() {
            entry.hydration = DocHydrationState::Hydrated;
        }
        let doc = store.docs.keys().next().unwrap().clone();
        let update = reference_update(
            91,
            "img",
            "affine:image",
            "prop:sourceId",
            Any::String("used".into()),
        );
        assert!(store.apply_stored_doc_update(&doc, &update));
        store.bind_writer(SessionWriter::new(
            shell_id.clone(),
            replica.clone(),
            editor_updates.clone(),
            NOW,
        ));
        view.cloud.active_scope = Some(scope.clone());
        view.cloud
            .access
            .insert(scope.clone(), AccountAccess::Active);
        view.cloud.auth_generations.insert(scope.clone(), 1);
        view.cloud.binding = Some(CloudBinding {
            scope: scope.clone(),
            remote_id: REMOTE.into(),
            shell_id,
            session: replica,
            editor_updates,
            doc_id: None,
            collaborators: Vec::new(),
        });
        view.collab.members.workspace = Some((scope.clone(), REMOTE.into()));
        view.collab.members.capabilities = Some(WorkspaceCapabilities {
            users_read: true,
            users_manage: true,
            administrators_manage: true,
            transfer_owner: true,
            is_owner: true,
            is_admin: false,
            seat_limit: None,
            member_count: 1,
            is_selfhosted: false,
        });
        view.attach_collab_ports(
            DesktopCollabPorts {
                blob_management: Some({
                    let server = server.clone();
                    Rc::new(move || {
                        Box::new(FakeBlobPort(server.clone())) as Box<dyn BlobManagementPort>
                    })
                }),
                ..Default::default()
            },
            cx,
        );
    });
    session.run_until_parked();
    session.click(Page::Storage.id());
    session.run_until_parked();
    scroll_to_end(&session);
    (session, server, scope)
}

#[test]
fn cloud_unused_blobs_list_purge_and_stop_after_the_account_generation_changes() {
    let (session, server, scope) = cloud_storage_session();
    assert_eq!(listed_rows(&session), ["unused-1", "unused-2"]);

    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1"]);
    assert_eq!(notice(&session).as_deref(), Some("Deleted 1 blobs."));
    assert_eq!(listed_rows(&session), ["unused-2"]);

    // A sign-out and a new sign-in of the account between the list and the delete.
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    let lists = server.borrow().lists;
    session.shell(|view, _, _| {
        view.cloud.auth_generations.insert(scope.clone(), 2);
    });
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1"]);
    // The list of the earlier sign-in is dropped and read again.
    assert!(server.borrow().lists > lists);
    assert_eq!(listed_rows(&session), ["unused-2"]);
}

#[test]
fn a_delete_that_ends_after_a_new_sign_in_leaves_the_new_list_alone() {
    let (session, server, scope) = cloud_storage_session();
    server.borrow_mut().held = true;
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1"]);
    // The list and its delete button stay while the server holds the answer.
    assert_eq!(listed_rows(&session), ["unused-1", "unused-2"]);
    assert!(has_element(
        &session,
        "desktop.settings.storage.unused_blobs.delete"
    ));
    // The account signs in again while the server still holds the answer.
    session.shell(|view, window, _| {
        view.cloud.auth_generations.insert(scope.clone(), 2);
        window.refresh();
    });
    session.run_until_parked();
    let waker = {
        let mut server = server.borrow_mut();
        server.held = false;
        server.waker.take()
    };
    waker.unwrap().wake();
    session.run_until_parked();
    scroll_to_end(&session);
    assert_eq!(notice(&session), None);
    assert_eq!(listed_rows(&session), ["unused-2"]);
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    session.click("desktop.settings.storage.unused_blobs.confirm_delete");
    session.run_until_parked();
    assert_eq!(server.borrow().purged, ["unused-1", "unused-2"]);
    assert_eq!(notice(&session).as_deref(), Some("Deleted 1 blobs."));
}

#[test]
fn a_blocked_cloud_workspace_drops_the_selection_and_reads_the_list_again() {
    let (session, server, scope) = cloud_storage_session();
    session.click(&format!("{ROWS}.0"));
    session.click("desktop.settings.storage.unused_blobs.delete");
    scroll_to_end(&session);
    assert!(has_element(
        &session,
        "desktop.settings.storage.unused_blobs.confirm"
    ));
    let set_access = |access| {
        session.shell(|view, window, _| {
            view.cloud.access.insert(scope.clone(), access);
            window.refresh();
        });
        session.run_until_parked();
        scroll_to_end(&session);
    };
    set_access(AccountAccess::SignedOut);
    assert!(listed_rows(&session).is_empty());
    assert!(!has_element(
        &session,
        "desktop.settings.storage.unused_blobs.confirm"
    ));
    let lists = server.borrow().lists;
    set_access(AccountAccess::Active);
    assert_eq!(server.borrow().lists, lists + 1);
    assert_eq!(listed_rows(&session), ["unused-1", "unused-2"]);
    assert!(!has_element(
        &session,
        "desktop.settings.storage.unused_blobs.delete"
    ));
    assert!(!has_element(
        &session,
        "desktop.settings.storage.unused_blobs.confirm"
    ));
    assert!(server.borrow().purged.is_empty());
}
