//! Workspace preference, template, backup export, and deletion pages for `SettingsModal`.

use std::{cell::Cell, rc::Rc};

use ui::{
    App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal, WorkspaceSummary,
    account_security::retry_button,
    controls::{FocusStops, control_row, description_text, focus_stop, section, value_row},
    i18n::strings_for,
    notifications_page::error_line,
    template_picker::{TemplateTarget, menu_state, template_selector, toggle_switch},
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    workbench::DesktopShellView,
};

const JOURNAL_TEMPLATE_ID: &str = "desktop.settings.preference.journal_template";
const PAGE_TEMPLATE_TOGGLE_ID: &str = "desktop.settings.preference.page_template_toggle";
const PAGE_TEMPLATE_ID: &str = "desktop.settings.preference.page_template";
const CURRENT_DOC_TEMPLATE_ID: &str = "desktop.settings.preference.current_doc_template";
const ENABLE_CLOUD_PREF_ID: &str = "desktop.settings.preference.enable_cloud";
const RESET_SYNC_ID: &str = "desktop.settings.preference.reset_sync";
const DELETE_WORKSPACE_ID: &str = "desktop.settings.preference.delete_workspace";
const LEAVE_WORKSPACE_ID: &str = "desktop.settings.preference.leave_workspace";
const WORKSPACE_ROLE_PENDING_ID: &str = "desktop.settings.preference.workspace_access_loading";
const WORKSPACE_ROLE_RETRY_ID: &str = "desktop.settings.preference.workspace_access.retry";

pub(super) struct DeleteWorkspacePrompt {
    pub(super) open: bool,
    pub(super) leave: bool,
    pub(super) needs_focus: Cell<bool>,
    pub(super) focus: FocusHandle,
    pub(super) buttons: ConfirmFocus,
    pub(super) scroll: OverlayScroll,
    pub(super) opener: Option<FocusHandle>,
}

impl DeleteWorkspacePrompt {
    pub(super) fn keyed(window: &mut Window, app: &mut App) -> Entity<Self> {
        window.use_keyed_state("desktop.settings.delete_workspace.prompt", app, |_, cx| {
            Self {
                open: false,
                leave: false,
                needs_focus: Cell::new(false),
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
                opener: None,
            }
        })
    }

    fn open_with(
        prompt: &Entity<Self>,
        writable: bool,
        leave: bool,
        opener: FocusHandle,
        window: &mut Window,
        app: &mut App,
    ) {
        let initial = prompt.update(app, |state, cx| {
            state.open = true;
            state.leave = leave;
            state.needs_focus.set(true);
            state.opener = Some(opener);
            state.scroll = OverlayScroll::default();
            cx.notify();
            state.buttons.initial(writable).clone()
        });
        window.focus(&initial, app);
    }

    pub(super) fn close(prompt: &Entity<Self>, window: &mut Window, app: &mut App) {
        let opener = prompt.update(app, |state, cx| {
            state.open = false;
            state.leave = false;
            state.needs_focus.set(false);
            cx.notify();
            state.opener.take()
        });
        if let Some(handle) = opener {
            window.focus(&handle, app);
        }
    }
}

impl SettingsModal {
    pub(super) fn workspace_preference_sections(
        &self,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        let shell_read = self.shell.read(app);
        let state = shell_read.state();
        let workspace = WorkspaceSummary::of(shell_read);
        let ws_meta = state.store.active_workspace().clone();
        let storage = super::WorkspaceStorage::of(shell_read);
        let can_reset_sync = shell_read.can_reset_active_workspace_sync();
        let readonly = state.store.is_readonly_sqlite();
        let mode = state.theme;
        let palette = self.palette;
        let t = strings_for(&state.display_language);
        let c = t.cloud;
        let ls = crate::i18n::local_share(crate::i18n::Locale::parse(&state.display_language));
        let template_settings = state.store.template_settings();
        let active_doc = state
            .split
            .active()
            .active_route()
            .doc_id()
            .and_then(|id| state.store.get_doc(id))
            .filter(|entry| !entry.meta.trashed)
            .map(|entry| {
                let title = if entry.meta.title.trim().is_empty() {
                    t.untitled.to_owned()
                } else {
                    entry.meta.title.clone()
                };
                (
                    entry.meta.id.clone(),
                    title,
                    state.store.doc_is_template(&entry.meta.id),
                )
            });

        let profile_row = self.workspace_profile(t, stops, window, app);
        let cloud_owner = (ws_meta.kind == crate::WorkspaceKind::Cloud)
            .then(|| super::workspace_profile::workspace_owner(self.shell.read(app)));
        let mut info_rows = vec![
            profile_row,
            value_row(t.sync_status, workspace.sync, palette),
        ];
        if ws_meta.kind == crate::WorkspaceKind::Local
            && !readonly
            && storage != super::WorkspaceStorage::Server
        {
            let enable_stop = focus_stop(ENABLE_CLOUD_PREF_ID, stops, window, app);
            let focused = enable_stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let weak_shell = self.shell.downgrade();
            let ws_id = ws_meta.id.clone();
            let click_shell = weak_shell.clone();
            let click_ws = ws_id.clone();
            let down_focus = enable_stop.handle.clone();
            let key_stop = enable_stop.clone();
            let btn = div()
                .id(ENABLE_CLOUD_PREF_ID)
                .snapshot(ENABLE_CLOUD_PREF_ID, Some(MODAL_ID))
                .snapshot_focused(focused)
                .snapshot_text(ls.enable_cloud)
                .track_focus(&enable_stop.handle)
                .relative()
                .h(px(32.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(8.0))
                .border_1()
                .border_color(if focused && keyboard {
                    palette.accent
                } else {
                    palette.border
                })
                .bg(palette.accent_soft)
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover_overlay))
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&down_focus, app);
                })
                .on_click(move |_, _, app| {
                    let _ = click_shell.update(app, |shell, cx| {
                        if shell.state().store.active_workspace().id == ws_id {
                            shell.open_enable_cloud(cx);
                        }
                    });
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        let _ = weak_shell.update(app, |shell, cx| {
                            if shell.state().store.active_workspace().id == click_ws {
                                shell.open_enable_cloud(cx);
                            }
                        });
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(ls.enable_cloud)
                .child(enable_stop.probe());
            info_rows.push(control_row(
                ls.sync_affine_cloud,
                c.enable_cloud_desc,
                btn,
                stacked,
                palette,
            ));
        }
        let info_section = section(Some(t.info_section), info_rows, palette);

        let tpl_menu = menu_state(window, app);
        let journal_picker = template_selector(
            JOURNAL_TEMPLATE_ID,
            TemplateTarget::Journal,
            template_settings.journal_template_id.as_deref(),
            readonly,
            t,
            &tpl_menu,
            &self.shell,
            palette,
            mode,
            stops,
            window,
            app,
        );
        let page_toggle = toggle_switch(
            PAGE_TEMPLATE_TOGGLE_ID,
            template_settings.enable_page_template,
            readonly,
            palette,
            stops,
            window,
            app,
            {
                let shell = self.shell.downgrade();
                Rc::new(move |next, app| {
                    let _ = shell.update(app, |view, cx| {
                        let mut current = view.state.store.template_settings();
                        current.enable_page_template = next;
                        if view.state.store.set_template_settings(current) {
                            view.flush_persistence();
                            cx.notify();
                        }
                    });
                })
            },
        );
        let mut template_rows = vec![
            control_row(
                t.journal_template,
                t.journal_template_desc,
                journal_picker,
                stacked,
                palette,
            ),
            control_row(
                t.page_template,
                t.page_template_desc,
                page_toggle,
                stacked,
                palette,
            ),
        ];
        if template_settings.enable_page_template {
            let page_picker = template_selector(
                PAGE_TEMPLATE_ID,
                TemplateTarget::Page,
                template_settings.page_template_id.as_deref(),
                readonly,
                t,
                &tpl_menu,
                &self.shell,
                palette,
                mode,
                stops,
                window,
                app,
            );
            template_rows.push(control_row(
                t.select_page_template,
                t.select_page_template_desc,
                page_picker,
                stacked,
                palette,
            ));
        }
        if let Some((doc_id, doc_title, is_tpl)) = active_doc {
            let doc_toggle = toggle_switch(
                CURRENT_DOC_TEMPLATE_ID,
                is_tpl,
                readonly,
                palette,
                stops,
                window,
                app,
                {
                    let shell = self.shell.downgrade();
                    Rc::new(move |next, app| {
                        let _ = shell.update(app, |view, cx| {
                            if view.state.store.set_doc_is_template(&doc_id, next) {
                                view.flush_persistence();
                                cx.notify();
                            }
                        });
                    })
                },
            );
            template_rows.push(control_row(
                t.current_doc_as_template,
                t.current_doc_as_template_desc,
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child({
                        let mut doc_label = div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child(doc_title);
                        doc_label.style().max_size.width = Some(px(150.0).into());
                        doc_label
                    })
                    .child(doc_toggle),
                stacked,
                palette,
            ));
        }
        let template_section = section(Some(t.template_section), template_rows, palette);

        let (storage, sharing) = match cloud_owner {
            Some(owner) => {
                self.workspace_cloud_sections(t, owner == Some(true), stacked, stops, window, app)
            }
            None => (None, None),
        };
        let role_failed = cloud_owner == Some(None) && {
            let members = &self.shell.read(app).collab.members;
            !members.is_busy() && members.error().is_some()
        };
        let (danger_id, danger_label, danger_desc, danger_fg, role_pending, is_non_owner_cloud) =
            match cloud_owner {
                Some(None) => (
                    WORKSPACE_ROLE_PENDING_ID,
                    c.checking_role,
                    c.checking_role_desc,
                    palette.text_secondary,
                    true,
                    false,
                ),
                Some(Some(false)) => (
                    LEAVE_WORKSPACE_ID,
                    c.leave_workspace,
                    c.leave_workspace_desc,
                    palette.danger,
                    false,
                    true,
                ),
                None | Some(Some(true)) => (
                    DELETE_WORKSPACE_ID,
                    t.delete_workspace,
                    t.delete_workspace_desc,
                    palette.danger,
                    false,
                    false,
                ),
            };
        let delete_row = if readonly || role_pending {
            div()
                .id(danger_id)
                .snapshot(danger_id, Some(MODAL_ID))
                .opacity(0.45)
                .cursor(ui::CursorStyle::Arrow)
        } else {
            let prompt = DeleteWorkspacePrompt::keyed(window, app);
            let stop = focus_stop(danger_id, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_prompt = prompt.clone();
            let click_opener = stop.handle.clone();
            let key_prompt = prompt.clone();
            let key_stop = stop.clone();
            div()
                .id(danger_id)
                .snapshot(danger_id, Some(MODAL_ID))
                .snapshot_focused(focused)
                .track_focus(&stop.handle)
                .relative()
                .border_1()
                .border_color(if focused && keyboard {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(palette.hover_overlay))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&click_focus, app);
                })
                .on_click(move |_, window, app| {
                    DeleteWorkspacePrompt::open_with(
                        &click_prompt,
                        true,
                        is_non_owner_cloud,
                        click_opener.clone(),
                        window,
                        app,
                    );
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        DeleteWorkspacePrompt::open_with(
                            &key_prompt,
                            true,
                            is_non_owner_cloud,
                            key_stop.handle.clone(),
                            window,
                            app,
                        );
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .child(stop.probe())
        }
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(danger_fg)
                        .child(danger_label),
                )
                .child(description_text(danger_desc, palette)),
        )
        .child(
            svg()
                .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        );

        let mut action_rows = vec![if role_failed {
            let shell = self.shell.downgrade();
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .p(px(10.0))
                .child(error_line(
                    "desktop.settings.preference.workspace_access.error",
                    c.role_failed,
                    palette,
                ))
                .child(retry_button(
                    WORKSPACE_ROLE_RETRY_ID,
                    c.retry,
                    palette,
                    stops,
                    window,
                    app,
                    move |app| {
                        let _ = shell.update(app, |view, cx| view.load_workspace_members(true, cx));
                    },
                ))
        } else {
            div().child(delete_row)
        }];
        if can_reset_sync {
            let stop = focus_stop(RESET_SYNC_ID, stops, window, app);
            let focused = stop.handle.is_focused(window);
            let keyboard = window.last_input_was_keyboard();
            let click_focus = stop.handle.clone();
            let click_shell = self.shell.downgrade();
            let key_shell = self.shell.downgrade();
            let key_stop = stop.clone();
            let reset_row = div()
                .id(RESET_SYNC_ID)
                .snapshot(RESET_SYNC_ID, Some(MODAL_ID))
                .snapshot_focused(focused)
                .track_focus(&stop.handle)
                .relative()
                .border_1()
                .border_color(if focused && keyboard {
                    palette.accent
                } else {
                    ui::transparent_black()
                })
                .hover(move |s| s.bg(palette.hover_overlay))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    window.focus(&click_focus, app);
                })
                .on_click(move |_, _, app| {
                    let _ = click_shell.update(app, |view, cx| {
                        view.reset_active_workspace_sync(cx);
                    });
                })
                .on_key_down(move |event, window, app| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space")
                        && !event.keystroke.modifiers.modified()
                    {
                        key_stop.reveal(window);
                        let _ = key_shell.update(app, |view, cx| {
                            view.reset_active_workspace_sync(cx);
                        });
                        window.prevent_default();
                        app.stop_propagation();
                    }
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .p(px(10.0))
                .rounded(px(8.0))
                .child(stop.probe())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_secondary)
                                .child(c.reset_sync),
                        )
                        .child(description_text(c.reset_sync_desc, palette)),
                )
                .child(
                    svg()
                        .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                        .size(px(16.0))
                        .flex_shrink(0.0)
                        .text_color(palette.text_secondary),
                );
            action_rows.push(div().child(reset_row));
        }

        let mut sections = vec![info_section, template_section];
        sections.extend(sharing);
        sections.push(section(None, action_rows, palette));
        sections.extend(storage);
        sections
    }
}

fn confirm_delete_or_leave(
    prompt: &Entity<DeleteWorkspacePrompt>,
    selection: &Entity<super::pages::Page>,
    shell: &Entity<DesktopShellView>,
    is_leave: bool,
    window: &mut Window,
    app: &mut App,
) {
    DeleteWorkspacePrompt::close(prompt, window, app);
    if is_leave {
        shell.update(app, |view, cx| {
            view.request_leave_workspace(cx);
        });
        selection.update(app, |page, cx| {
            *page = super::pages::Page::Members;
            cx.notify();
        });
    } else {
        let deleted = shell.update(app, |view, cx| view.delete_active_workspace(cx));
        if deleted {
            shell.update(app, |view, cx| view.dismiss_modal(window, cx));
        }
    }
}

pub(super) fn render_delete_confirm_overlay(
    prompt: &Entity<DeleteWorkspacePrompt>,
    selection: &Entity<super::pages::Page>,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ThemeMode,
    window: &mut Window,
    app: &mut App,
) -> Option<ui::AnyElement> {
    let writable = !shell.read(app).state.store.is_readonly_sqlite();
    let initial = {
        let state = prompt.read(app);
        if !state.open {
            return None;
        }
        state
            .needs_focus
            .take()
            .then(|| state.buttons.initial(writable).clone())
    };
    if let Some(handle) = initial {
        // Re-apply after `DesktopShellView::update_shell_focus` resets unmounted modal sub-focus.
        window.focus(&handle, app);
    }
    let state = prompt.read(app);
    let leave = state.leave;
    let shell_read = shell.read(app);
    let t = strings_for(&shell_read.state().display_language);
    let ws_name = shell_read.state.store.active_workspace().name.clone();
    let dismiss: ConfirmAction = {
        let prompt = prompt.clone();
        Rc::new(move |window, app| {
            DeleteWorkspacePrompt::close(&prompt, window, app);
        })
    };
    let accept: ConfirmAction = {
        let (prompt, selection, shell) = (prompt.clone(), selection.clone(), shell.clone());
        Rc::new(move |window, app| {
            confirm_delete_or_leave(&prompt, &selection, &shell, leave, window, app);
        })
    };
    let keys = {
        let (prompt, selection, shell) = (prompt.clone(), selection.clone(), shell.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            let writable = !shell.read(app).state.store.is_readonly_sqlite();
            let buttons = prompt.read(app).buttons.clone();
            match confirm_key(&buttons, writable, event, window, app) {
                Some(ConfirmKey::Dismiss) => {
                    DeleteWorkspacePrompt::close(&prompt, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
                Some(ConfirmKey::Confirm) => {
                    let is_leave = prompt.read(app).leave;
                    confirm_delete_or_leave(&prompt, &selection, &shell, is_leave, window, app);
                    window.prevent_default();
                    app.stop_propagation();
                }
                None if event.keystroke.key == "tab" => {
                    window.prevent_default();
                    app.stop_propagation();
                }
                None => {}
            }
        }
    };
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.settings.delete_workspace_confirm",
            close: "desktop.settings.delete_workspace_confirm.close",
            cancel: "desktop.settings.delete_workspace_confirm.cancel",
            confirm: "desktop.settings.delete_workspace_confirm.confirm",
            close_icon: ui::snap_id!("desktop.settings.delete_workspace_confirm.close.icon"),
            title: ui::snap_id!("desktop.settings.delete_workspace_confirm.title"),
            body: ui::snap_id!("desktop.settings.delete_workspace_confirm.body"),
            description: ui::snap_id!("desktop.settings.delete_workspace_confirm.description"),
        },
        title: if leave {
            t.cloud.leave_title.into()
        } else {
            t.delete_workspace_title.into()
        },
        description: if leave {
            t.cloud.leave_workspace_desc.into()
        } else {
            t.delete_workspace_confirm_desc(&ws_name).into()
        },
        confirm_label: if leave { t.cloud.leave } else { t.delete },
        language: &shell_read.state().display_language,
        writable,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme: mode,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render(Some(window));
    let layer = div()
        .id("desktop.settings.delete_workspace_confirm.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.settings.delete_workspace_confirm.backdrop",
        card,
        (palette, viewport),
        &dismiss,
    ))
}
