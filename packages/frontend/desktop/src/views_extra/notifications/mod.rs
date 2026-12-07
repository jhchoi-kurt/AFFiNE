use affine_client::remote::{Notification, NotificationKind};
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView, cloud::notifications::InboxAction,
};

const ROOT: &str = "desktop.notifications";

pub(crate) fn trigger(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &shell.cloud.notifications;
    if !inbox.available() {
        return None;
    }
    let unread = inbox.unread();
    Some(
        button(
            "desktop.notifications.trigger",
            "Notifications",
            palette,
            true,
        )
        .gap(px(6.0))
        .snapshot("desktop.notifications.trigger", Some("desktop.workbench"))
        .when(unread > 0 || inbox.may_have_more_unread(), |trigger| {
            trigger.child(
                div()
                    .px(px(5.0))
                    .rounded(px(8.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_primary)
                    .bg(palette.bg_active)
                    .child(match (unread, inbox.may_have_more_unread()) {
                        (0, true) => "•".into(),
                        (count, true) => format!("{count}+"),
                        (count, false) => count.to_string(),
                    }),
            )
        })
        .on_click(cx.listener(|shell, _, _, cx| shell.toggle_notifications(cx)))
        .into_any_element(),
    )
}

pub(crate) fn popup(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    viewport: (f32, f32),
    sidebar_width: f32,
    top: f32,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    let inbox = &shell.cloud.notifications;
    if !inbox.visible || !inbox.available() {
        return None;
    }
    let width = viewport.0.min(420.0);
    let left = sidebar_width.min((viewport.0 - width - 8.0).max(0.0));
    let height = (viewport.1 - top - 12.0).clamp(0.0, 500.0);
    let mut rows = div().w_full().min_w_0().flex().flex_col();
    for entry in &inbox.entries {
        rows = rows.child(row(entry, palette, inbox.busy, cx));
    }
    if let Some(error) = &inbox.error {
        rows = rows.child(
            div()
                .p(px(12.0))
                .text_color(palette.text_secondary)
                .child(error.clone()),
        );
    } else if inbox.entries.is_empty() {
        rows = rows.child(div().p(px(20.0)).text_color(palette.text_secondary).child(
            if inbox.busy {
                "Loading notifications…"
            } else {
                "You're all caught up"
            },
        ));
    }
    if inbox.has_more() || (inbox.error.is_some() && inbox.entries.is_empty()) {
        rows = rows.child(
            button(
                "desktop.notifications.more",
                if inbox.error.is_some() && inbox.entries.is_empty() {
                    "Retry"
                } else {
                    "Load more"
                },
                palette,
                !inbox.busy,
            )
            .on_click(cx.listener(|shell, _, _, cx| shell.run_inbox_action(InboxAction::List, cx))),
        );
    }
    let can_mark_all = !inbox.busy && (inbox.unread() > 0 || inbox.may_have_more_unread());
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("desktop.notifications.dismiss")
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.cloud.notifications.visible = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id(ROOT)
                    .snapshot(ROOT, Some("desktop.shell.root"))
                    .block_mouse_except_scroll()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(height))
                    .border_1()
                    .border_color(palette.border)
                    .rounded(px(12.0))
                    .bg(palette.bg_elevated)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(ui_tokens::FONT_SANS)
                    .text_color(palette.text_primary)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(16.0))
                            .h(px(52.0))
                            .flex_shrink(0.0)
                            .border_b_1()
                            .border_color(palette.border)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Notifications"),
                            )
                            .child(
                                button(
                                    "desktop.notifications.read_all",
                                    "Mark all as read",
                                    palette,
                                    can_mark_all,
                                )
                                .snapshot("desktop.notifications.read_all", Some(ROOT))
                                .when(can_mark_all, |button| {
                                    button.on_click(cx.listener(|shell, _, _, cx| {
                                        cx.stop_propagation();
                                        shell.run_inbox_action(InboxAction::ReadAll, cx);
                                    }))
                                }),
                            ),
                    )
                    .child(vertical_scroll("desktop.notifications.scroll", rows)),
            )
            .into_any_element(),
    )
}

fn row(
    entry: &Notification,
    palette: DesktopPalette,
    busy: bool,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement {
    let entry_id = entry.id.clone();
    let read_id = entry_id.clone();
    let id = format!("desktop.notifications.entry.{entry_id}");
    let title = match entry.kind {
        NotificationKind::Comment => "New comment",
        NotificationKind::CommentMention | NotificationKind::Mention => "You were mentioned",
        NotificationKind::Invitation => "Workspace invitation",
        NotificationKind::InvitationAccepted => "Invitation accepted",
        NotificationKind::InvitationBlocked => "Invitation blocked",
        NotificationKind::InvitationRejected => "Invitation rejected",
        NotificationKind::InvitationReviewApproved => "Invitation approved",
        NotificationKind::InvitationReviewDeclined => "Invitation declined",
        NotificationKind::InvitationReviewRequest => "Invitation needs review",
        NotificationKind::Other(_) => "Notification",
    };
    let subject = entry
        .target
        .doc_title
        .as_deref()
        .filter(|title| !title.is_empty())
        .or_else(|| {
            entry
                .target
                .workspace_name
                .as_deref()
                .filter(|name| !name.is_empty())
        })
        .unwrap_or_default();
    div()
        .id(ui::SharedString::from(id.clone()))
        .snapshot(id, Some(ROOT))
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .p(px(12.0))
        .border_b_1()
        .border_color(palette.border)
        .hover(|row| row.bg(palette.bg_hover))
        .when(!entry.read, |row| row.bg(palette.bg_surface))
        .on_click(cx.listener(move |shell, _, _, cx| shell.open_notification(&entry_id, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .when(!subject.is_empty(), |row| {
                    row.child(div().text_sm().child(subject.to_owned()))
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(display_time(Some(entry.created_at_ms))),
                ),
        )
        .when(!entry.read, |row| {
            row.child(
                button(
                    format!("desktop.notifications.read.{read_id}"),
                    "Mark as read",
                    palette,
                    !busy,
                )
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    shell.run_inbox_action(InboxAction::Read(read_id.clone()), cx);
                })),
            )
        })
}
