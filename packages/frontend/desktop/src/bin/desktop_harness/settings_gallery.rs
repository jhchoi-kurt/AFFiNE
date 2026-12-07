//! Offscreen `1280x800` Light & Dark screenshot generator for Desktop Settings panels.

use std::path::PathBuf;

use affine_client::host::PlatformKind;
use affine_desktop::{
    DesktopAppState,
    cloud::{DesktopCloud, DesktopCollabPorts},
};
use anyhow::Result;
use ui::px;
use ui_tokens::ThemeMode;

use super::{
    collab_gallery_ports::{GalleryCloud, GalleryMembers, build_snapshot, demo_origin, demo_scope},
    start_session,
};

fn click_snap(session: &super::DesktopSession, id: &str) -> Result<()> {
    let snap = session.frame()?;
    if let Some(el) = snap.elements.get(id) {
        let b = el.bounds;
        session
            .headless_win
            .simulate_click(ui::point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
        session.platform.run_until_parked();
    }
    Ok(())
}

pub(super) fn run_settings_gallery(out_dir: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&out_dir)?;
    let live_doc = build_snapshot(
        "doc-spec",
        "Settings Preview Doc",
        &["Settings verification document."],
    );

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        // 1. Signed-in Cloud Session: Account (Quota + Devices), Preference (Non-owner Leave + Reset Sync), Editor, Shortcuts
        let cloud = GalleryCloud {
            signed_in: true,
            live_doc_bytes: live_doc.clone(),
        };
        let mut cloud_state = DesktopAppState::seed_showcase(theme, "2026-12-08");
        cloud_state.editor_settings.auto_title_new_doc = true;
        let session = start_session(1280, 800, 1.0, cloud_state)?;
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        demo_origin(),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                        Box::new(cloud.clone()),
                    ),
                    cx,
                );
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        members: Some(Box::new(GalleryMembers)),
                        ..Default::default()
                    },
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.select_cloud_workspace(
                    demo_scope(),
                    "ws-collab".into(),
                    "Product Design".into(),
                    cx,
                );
            })
        })?;
        session.platform.run_until_parked();
        session.app.update(|cx| {
            session.window_handle.update(cx, |view, _, cx| {
                view.state_mut().open_settings();
                view.load_workspace_members(true, cx);
                cx.notify();
            })
        })?;
        session.platform.run_until_parked();

        // Account page (Quota + Devices)
        click_snap(&session, "desktop.settings.account")?;
        session.frame()?;
        session.platform.run_until_parked();
        session.render_png(&out_dir.join(format!("settings-account-{tag}.png")))?;

        // Editor page (Auto-title + date format + Code line numbers + Page toggles)
        click_snap(&session, "desktop.settings.editor")?;
        session.render_png(&out_dir.join(format!("settings-editor-{tag}.png")))?;

        // Shortcuts page
        click_snap(&session, "desktop.settings.shortcuts")?;
        session.render_png(&out_dir.join(format!("settings-shortcuts-{tag}.png")))?;

        // Cloud Preference page (Non-owner Leave Workspace + Reset Sync Status)
        click_snap(&session, "desktop.settings.preference")?;
        session.render_png(&out_dir.join(format!("settings-preference-cloud-{tag}.png")))?;

        // 2. Local Workspace Preference page (Enable AFFiNE Cloud)
        let local = start_session(
            1280,
            800,
            1.0,
            DesktopAppState::seed_showcase(theme, "2026-12-08"),
        )?;
        local.app.update(|cx| {
            local.window_handle.update(cx, |view, _, cx| {
                view.state_mut().open_settings();
                cx.notify();
            })
        })?;
        local.platform.run_until_parked();
        click_snap(&local, "desktop.settings.preference")?;
        local.render_png(&out_dir.join(format!("settings-preference-local-{tag}.png")))?;
    }

    Ok(())
}
