use std::rc::Rc;

use affine_client::remote::{
    Comment, CommentDraftTarget, CommentEntry, comment_plain_text, comment_quote, comment_text,
};
use ui::{
    AnyElement, App, AppContext as _, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::{button, display_time, vertical_scroll};
use crate::{
    DesktopFlexExt as _, DesktopPalette, DesktopShellView,
    cloud::{
        comments::{CommentAction, Composer, Filter},
        input::CloudTextInput,
    },
};

const ROOT: &str = "desktop.comments";

pub(super) struct CommentsPanel {
    pub(super) shell: Entity<DesktopShellView>,
    pub(super) doc: String,
    pub(super) palette: DesktopPalette,
}

impl RenderOnce for CommentsPanel {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let delete_focus = window
            .use_keyed_state(
                ElementId::Name(SharedString::from(format!(
                    "desktop.comments.delete_focus.{}",
                    self.doc
                ))),
                app,
                |_, cx| cx.focus_handle(),
            )
            .read(app)
            .clone();
        let shell = self.shell.read(app);
        let state = &shell.cloud.comments;
        let palette = self.palette;
        let writable = shell.comments_writable(&self.doc);
        let busy = state.busy;
        let mut filter_bar = div().flex().gap(px(6.0)).p(px(12.0)).flex_shrink(0.0);
        for (filter, label, key) in [
            (Filter::All, "All", "desktop.comments.filter.all"),
            (Filter::Open, "Open", "desktop.comments.filter.open"),
            (
                Filter::Resolved,
                "Resolved",
                "desktop.comments.filter.resolved",
            ),
        ] {
            let shell = self.shell.clone();
            filter_bar = filter_bar.child(
                button(key, label, palette, true)
                    .snapshot(key, Some(ROOT))
                    .snapshot_focused(filter == state.filter)
                    .when(filter == state.filter, |button| {
                        button.bg(palette.bg_active)
                    })
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell.cloud.comments.filter = filter;
                            cx.notify();
                        });
                    }),
            );
        }

        let user = state
            .session
            .request()
            .map(|(request, _)| request.scope().user_id.clone());
        let mut threads = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px(px(12.0));
        let visible: Vec<_> = state
            .rows
            .threads
            .iter()
            .filter(|row| state.filter.shows(row))
            .collect();
        if visible.is_empty() && state.error.is_none() {
            threads = threads.child(
                div()
                    .p(px(12.0))
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(if state.waiting_for_first_page() {
                        "Loading comments…"
                    } else {
                        "No comments"
                    }),
            );
        }
        let focused = state.focused.clone();
        let focus = focused.as_deref();
        let thread_actionable = writable && !busy;
        let pending_delete = state.pending_delete.clone();
        for row in visible
            .iter()
            .copied()
            .filter(|row| Some(row.entry.id.as_str()) == focus)
            .chain(
                visible
                    .iter()
                    .copied()
                    .filter(|row| Some(row.entry.id.as_str()) != focus),
            )
        {
            threads = threads.child(thread(
                row,
                user.as_deref(),
                thread_actionable,
                focus,
                pending_delete.as_ref(),
                &delete_focus,
                &self.shell,
                palette,
            ));
        }
        if let Some(error) = &state.error {
            let shell = self.shell.clone();
            threads = threads
                .child(
                    div()
                        .p(px(8.0))
                        .text_color(palette.danger)
                        .child(error.clone()),
                )
                .child(
                    button("desktop.comments.retry", "Retry", palette, !busy).on_click(
                        move |_, _, app| {
                            shell.update(app, |shell, cx| shell.retry_comment_action(cx))
                        },
                    ),
                );
        }
        if state.has_more() {
            let shell = self.shell.clone();
            threads = threads.child(
                button("desktop.comments.more", "Load more", palette, !busy).on_click(
                    move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell.run_comment_action(CommentAction::List, None, cx);
                        })
                    },
                ),
            );
        }
        let composer = writable
            .then(|| self.render_composer(window, app))
            .flatten();
        div()
            .snapshot(ROOT, Some("desktop.inspector"))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .text_color(palette.text_primary)
            .child(filter_bar)
            .child(vertical_scroll(
                format!("desktop.comments.list.{}.{focus:?}", self.doc),
                threads,
            ))
            .children(composer)
    }
}

impl CommentsPanel {
    fn render_composer(&self, window: &mut Window, app: &mut App) -> Option<AnyElement> {
        let state = &self.shell.read(app).cloud.comments;
        let palette = self.palette;
        let mut area = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .p(px(12.0))
            .border_t_1()
            .border_color(palette.border);
        let Some(composer) = state.composer.clone() else {
            let shell = self.shell.clone();
            return Some(
                area.child(
                    button(
                        "desktop.comments.new",
                        "Add a comment",
                        palette,
                        !state.busy,
                    )
                    .on_click(move |_, _, app| {
                        shell.update(app, |shell, cx| {
                            shell
                                .open_comment_composer(Composer::New(CommentDraftTarget::Root), cx);
                        })
                    }),
                )
                .into_any_element(),
            );
        };
        let (request, _) = state.session.request()?;
        let revision = state.composer_revision;
        let text = state.composer_text();
        let busy = state.busy;
        let quote = if composer == Composer::New(CommentDraftTarget::Root) {
            state.quote().map(str::to_owned)
        } else {
            None
        };
        let placeholder = match &composer {
            Composer::New(CommentDraftTarget::Reply(_)) => "Write a reply",
            Composer::New(CommentDraftTarget::Root) => "Write a comment",
            Composer::Edit { .. } => "Edit comment",
        };
        let entry = window.use_keyed_state(
            ElementId::NamedInteger(
                SharedString::from(format!("desktop.comments.input.{}", self.doc)),
                revision,
            ),
            app,
            |_, cx| {
                (
                    cx.new(|cx| {
                        CloudTextInput::new(
                            "desktop.comments.input".into(),
                            ui::snap_id!("desktop.comments.input"),
                            &text,
                            placeholder,
                            false,
                            palette,
                            cx,
                        )
                    }),
                    true,
                )
            },
        );
        let (input, focus) = entry.read(app).clone();
        if focus {
            let handle = input.read(app).focus().clone();
            window.focus(&handle, app);
            entry.update(app, |entry, _| entry.1 = false);
        }

        let draft = match composer {
            Composer::New(target) => Some(target),
            Composer::Edit { .. } => None,
        };
        let submit_request = request.clone();
        let button_request = request.clone();
        let edit_shell = self.shell.clone();
        let submit_shell = self.shell.clone();
        let button_shell = self.shell.clone();
        let cancel_shell = self.shell.clone();
        let submit_input = input.clone();
        input.update(app, |input, _| {
            input.sync_sign_in(
                busy,
                palette,
                placeholder,
                false,
                Rc::new(move |text, _, app| {
                    submit_shell.update(app, |shell, cx| {
                        if shell.cloud.comments.session.accepts(&submit_request)
                            && shell.cloud.comments.composer_revision == revision
                        {
                            shell.run_comment_action(CommentAction::Submit, Some(text), cx);
                        }
                    });
                }),
                Rc::new(move |text, _, app| {
                    if let Some(target) = &draft {
                        edit_shell.update(app, |shell, _| {
                            shell.set_comment_draft(&request, target.clone(), text)
                        });
                    }
                }),
            )
        });
        if let Some(quote) = quote {
            area = area.child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(quote),
            );
        }
        Some(
            area.child(input)
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(div().flex_1())
                        .child(
                            button("desktop.comments.cancel", "Cancel", palette, !busy).on_click(
                                move |_, _, app| {
                                    cancel_shell.update(app, |shell, cx| {
                                        if !shell.cloud.comments.busy {
                                            shell.cancel_comment_composer(cx);
                                        }
                                    })
                                },
                            ),
                        )
                        .child(
                            button("desktop.comments.send", "Send", palette, !busy).on_click(
                                move |_, _, app| {
                                    let text = submit_input.read(app).text().to_owned();
                                    button_shell.update(app, |shell, cx| {
                                        if shell.cloud.comments.session.accepts(&button_request)
                                            && shell.cloud.comments.composer_revision == revision
                                        {
                                            shell.run_comment_action(
                                                CommentAction::Submit,
                                                Some(text),
                                                cx,
                                            );
                                        }
                                    });
                                },
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn thread(
    comment: &Comment,
    user: Option<&str>,
    writable: bool,
    focused: Option<&str>,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
) -> impl IntoElement {
    let thread_id = &comment.entry.id;
    let focus = Some(thread_id.as_str()) == focused;
    let mut card = div()
        .snapshot(format!("desktop.comments.thread.{thread_id}"), Some(ROOT))
        .snapshot_focused(focus)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if focus {
            palette.accent
        } else {
            palette.border
        })
        .bg(if focus {
            palette.accent_soft
        } else {
            palette.bg_canvas
        });
    if let Some(quote) = comment_quote(&comment.entry.content) {
        let id = thread_id.clone();
        let action_shell = shell.clone();
        card = card.child(
            div()
                .id(SharedString::from(format!(
                    "desktop.comments.anchor.{thread_id}"
                )))
                .snapshot(format!("desktop.comments.anchor.{thread_id}"), Some(ROOT))
                .border_l_1()
                .border_color(palette.accent)
                .pl(px(8.0))
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .cursor_pointer()
                .child(quote.to_owned())
                .on_click(move |_, _, app| {
                    action_shell.update(app, |shell, cx| shell.reveal_comment(&id, cx))
                }),
        );
    }
    card = card.child(entry(
        &comment.entry,
        None,
        user,
        writable,
        pending_delete,
        delete_focus,
        shell,
        palette,
    ));
    for reply in &comment.replies {
        card = card.child(
            div()
                .border_l_1()
                .border_color(palette.border)
                .pl(px(8.0))
                .child(entry(
                    &reply.entry,
                    Some(thread_id),
                    user,
                    writable,
                    pending_delete,
                    delete_focus,
                    shell,
                    palette,
                )),
        );
    }
    if writable {
        let reply_shell = shell.clone();
        let resolve_shell = shell.clone();
        let reply_id = thread_id.clone();
        let resolve_id = thread_id.clone();
        let resolved = comment.resolved;
        card = card.child(
            div()
                .flex()
                .gap(px(4.0))
                .child(
                    button(
                        SharedString::from(format!("desktop.comments.reply.{thread_id}")),
                        "Reply",
                        palette,
                        !resolved,
                    )
                    .when(!resolved, |button| {
                        button.on_click(move |_, _, app| {
                            reply_shell.update(app, |shell, cx| {
                                shell.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Reply(reply_id.clone())),
                                    cx,
                                );
                            })
                        })
                    }),
                )
                .child(
                    button(
                        SharedString::from(format!("desktop.comments.resolve.{thread_id}")),
                        if resolved { "Unresolve" } else { "Resolve" },
                        palette,
                        true,
                    )
                    .snapshot(
                        SharedString::from(format!("desktop.comments.resolve.{thread_id}")),
                        Some(ROOT),
                    )
                    .on_click(move |_, _, app| {
                        resolve_shell.update(app, |shell, cx| {
                            shell.run_comment_action(
                                CommentAction::Resolve(resolve_id.clone(), !resolved),
                                None,
                                cx,
                            );
                        })
                    }),
                ),
        );
    }
    card
}

fn entry(
    entry: &CommentEntry,
    parent: Option<&str>,
    user: Option<&str>,
    writable: bool,
    pending_delete: Option<&(String, Option<String>)>,
    delete_focus: &FocusHandle,
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
) -> impl IntoElement {
    let author = entry.author.as_ref();
    let mut row = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .snapshot(format!("desktop.comments.entry.{}", entry.id), Some(ROOT))
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            author
                                .map(|user| user.name.as_str())
                                .unwrap_or("Unknown user")
                                .to_owned(),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_secondary)
                        .child(display_time(Some(entry.created_at_ms))),
                ),
        )
        .child(
            div()
                .text_size(px(13.0))
                .child(comment_text(&entry.content)),
        );
    if writable && author.is_some_and(|author| Some(author.id.as_str()) == user) {
        let confirming =
            pending_delete.is_some_and(|(id, p)| id == &entry.id && p.as_deref() == parent);
        let parent_owned = parent.map(str::to_owned);
        if confirming {
            let delete = CommentAction::Delete {
                id: entry.id.clone(),
                parent: parent_owned,
            };
            let confirm_shell = shell.clone();
            let cancel_shell = shell.clone();
            let esc_shell = shell.clone();
            let bar_id = SharedString::from(format!("desktop.comments.delete.bar.{}", entry.id));
            let confirm_id =
                SharedString::from(format!("desktop.comments.delete.confirm.{}", entry.id));
            let cancel_id =
                SharedString::from(format!("desktop.comments.delete.cancel.{}", entry.id));
            row = row.child(
                div()
                    .id(bar_id.clone())
                    .snapshot(bar_id, Some(ROOT))
                    .track_focus(delete_focus)
                    .on_key_down(move |event: &KeyDownEvent, window, app| {
                        if event.keystroke.key == "escape" {
                            esc_shell.update(app, |shell, cx| {
                                if shell.cloud.comments.pending_delete.take().is_some() {
                                    cx.notify();
                                }
                            });
                            window.prevent_default();
                            app.stop_propagation();
                        }
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .child("Delete?"),
                    )
                    .child(
                        button(confirm_id.clone(), "Delete", palette, true)
                            .snapshot(confirm_id, Some(ROOT))
                            .text_color(palette.danger)
                            .on_click(move |_, _, app| {
                                confirm_shell.update(app, |shell, cx| {
                                    shell.cloud.comments.pending_delete = None;
                                    shell.run_comment_action(delete.clone(), None, cx);
                                })
                            }),
                    )
                    .child(
                        button(cancel_id.clone(), "Cancel", palette, true)
                            .snapshot(cancel_id, Some(ROOT))
                            .on_click(move |_, _, app| {
                                cancel_shell.update(app, |shell, cx| {
                                    shell.cloud.comments.pending_delete = None;
                                    cx.notify();
                                })
                            }),
                    ),
            );
        } else {
            let edit = comment_plain_text(&entry.content)
                .is_some()
                .then(|| Composer::Edit {
                    id: entry.id.clone(),
                    parent: parent_owned.clone(),
                    original: entry.content.clone(),
                });
            let pending = (entry.id.clone(), parent_owned);
            let edit_shell = shell.clone();
            let delete_shell = shell.clone();
            let focus = delete_focus.clone();
            let edit_id = SharedString::from(format!("desktop.comments.edit.{}", entry.id));
            let delete_id = SharedString::from(format!("desktop.comments.delete.{}", entry.id));
            row = row.child(
                div()
                    .flex()
                    .gap(px(4.0))
                    // A plain text editor would drop the formatting and blocks of a rich body.
                    .when_some(edit, |actions, edit| {
                        actions.child(
                            button(edit_id.clone(), "Edit", palette, true)
                                .snapshot(edit_id, Some(ROOT))
                                .on_click(move |_, _, app| {
                                    edit_shell.update(app, |shell, cx| {
                                        shell.open_comment_composer(edit.clone(), cx);
                                    })
                                }),
                        )
                    })
                    .child(
                        button(delete_id.clone(), "Delete", palette, true)
                            .snapshot(delete_id, Some(ROOT))
                            .on_click(move |_, window, app| {
                                delete_shell.update(app, |shell, cx| {
                                    shell.cloud.comments.pending_delete = Some(pending.clone());
                                    cx.notify();
                                });
                                window.focus(&focus, app);
                            }),
                    ),
            );
        }
    }
    row
}
