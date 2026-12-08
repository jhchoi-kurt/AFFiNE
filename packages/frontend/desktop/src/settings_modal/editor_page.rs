//! General -> Editor settings page with persisted, genuinely consumed editor controls.

use std::rc::Rc;

use affine_store::directory::DocMode;
use playground::EditorFontStyle::{Mono, Sans, Serif};
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point,
    prelude::FluentBuilder, px, svg,
};
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, control_row, focus_stop, picker, section},
    i18n::SettingsStrings,
    new_doc_default_mode,
    template_picker::toggle_switch,
};
use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette,
    state::NewDocDateTitleFormat,
    workbench::{DesktopShellView, editor_prefs},
};

const DATE_FORMAT_TRIGGER_ID: &str = "desktop.settings.editor.date_format";

#[derive(Default)]
pub(super) struct DateFormatMenuState {
    pub(super) open: bool,
    /// The item that the keyboard marks while the menu is open.
    highlight: usize,
    trigger_bottom_left: Option<ui::Point<ui::Pixels>>,
}

/// What a key on the date format trigger does to the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKey {
    /// Open the menu on the current format.
    Open,
    /// Mark another item.
    Highlight(usize),
    /// Select the marked item and close the menu.
    Select(usize),
}

/// The effect of `key` on a menu that is `open` with `highlight` marked, as the language menu
/// reads its keys.
fn date_format_menu_key(key: &str, open: bool, highlight: usize) -> Option<MenuKey> {
    let last = NewDocDateTitleFormat::ALL.len() - 1;
    match (open, key) {
        (false, "enter" | "space" | "down") => Some(MenuKey::Open),
        (true, "enter" | "space") => Some(MenuKey::Select(highlight.min(last))),
        (true, "down") => Some(MenuKey::Highlight((highlight + 1).min(last))),
        (true, "up") => Some(MenuKey::Highlight(highlight.saturating_sub(1))),
        (true, "home") => Some(MenuKey::Highlight(0)),
        (true, "end") => Some(MenuKey::Highlight(last)),
        _ => None,
    }
}

pub(super) fn date_format_menu_state(
    window: &mut Window,
    app: &mut App,
) -> Entity<DateFormatMenuState> {
    window.use_keyed_state("desktop.settings.editor.date_format.menu", app, |_, _| {
        DateFormatMenuState::default()
    })
}

pub(super) fn close_date_format_if_open(menu: &Entity<DateFormatMenuState>, app: &mut App) -> bool {
    if !menu.read(app).open {
        return false;
    }
    menu.update(app, |state, cx| {
        state.open = false;
        cx.notify();
    });
    true
}

fn update_editor_setting(
    shell: &ui::WeakEntity<DesktopShellView>,
    app: &mut App,
    mutate: impl FnOnce(&mut DesktopAppState),
) {
    let _ = shell.update(app, |view, cx| {
        mutate(&mut view.state);
        editor_prefs::save_editor_settings_to(
            view.state.prefs_path.as_deref(),
            view.state.editor_settings,
        );
        cx.notify();
    });
}

fn date_format_label(format: NewDocDateTitleFormat, journal: &'static str) -> &'static str {
    match format {
        NewDocDateTitleFormat::DayMonthYear => "DD-MM-YYYY",
        NewDocDateTitleFormat::MonthDayYear => "MM-DD-YYYY",
        NewDocDateTitleFormat::YearMonthDay => "YYYY-MM-DD",
        NewDocDateTitleFormat::Journal => journal,
    }
}

fn date_format_selector(
    shell: &Entity<DesktopShellView>,
    current: NewDocDateTitleFormat,
    journal: &'static str,
    palette: DesktopPalette,
    mode: ThemeMode,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let stop = focus_stop(DATE_FORMAT_TRIGGER_ID, stops, window, app);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let menu_state = menu.read(app);
    let open = menu_state.open;
    let highlight = menu_state.highlight;
    let trigger_bottom_left = menu_state.trigger_bottom_left;

    let current_index = NewDocDateTitleFormat::ALL
        .iter()
        .position(|format| *format == current)
        .unwrap_or(0);
    let toggle_menu = {
        let menu = menu.clone();
        move |app: &mut App| {
            menu.update(app, |state, cx| {
                state.open = !state.open;
                state.highlight = current_index;
                cx.notify();
            });
        }
    };
    let key_menu = menu.clone();
    let key_shell = shell.downgrade();
    let down_focus = stop.handle.clone();
    let probe_menu = menu.clone();
    let trigger = div()
        .id(DATE_FORMAT_TRIGGER_ID)
        .snapshot(DATE_FORMAT_TRIGGER_ID, Some(MODAL_ID))
        .snapshot_focused(focused)
        .snapshot_text(date_format_label(current, journal))
        .track_focus(&stop.handle)
        .h(px(32.0))
        .min_w(px(150.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if focused && keyboard {
            palette.accent
        } else {
            palette.border
        })
        .bg(palette.bg_surface)
        .text_size(px(13.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, _, app| toggle_menu(app))
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let state = key_menu.read(app);
            let Some(effect) =
                date_format_menu_key(event.keystroke.key.as_str(), state.open, state.highlight)
            else {
                return;
            };
            match effect {
                MenuKey::Open | MenuKey::Highlight(_) => key_menu.update(app, |state, cx| {
                    state.open = true;
                    state.highlight = match effect {
                        MenuKey::Highlight(index) => index,
                        _ => current_index,
                    };
                    cx.notify();
                }),
                MenuKey::Select(index) => {
                    let format = NewDocDateTitleFormat::ALL[index];
                    update_editor_setting(&key_shell, app, |state| {
                        state.editor_settings.new_doc_date_title_format = format;
                    });
                    close_date_format_if_open(&key_menu, app);
                }
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(date_format_label(current, journal))
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(14.0))
                .text_color(palette.text_secondary),
        )
        .child(stop.probe())
        .child(
            ui::canvas(
                move |bounds, _, app| {
                    let pt = bounds.bottom_left();
                    if probe_menu.read(app).trigger_bottom_left != Some(pt) {
                        probe_menu.update(app, |state, _| state.trigger_bottom_left = Some(pt));
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );

    let mut wrapper = div().relative().child(trigger);
    if open {
        let origin = trigger_bottom_left.unwrap_or(point(px(0.0), px(36.0)));
        let close_backdrop = menu.clone();
        let tokens = crate::theme_tokens_for(mode);
        let bg = crate::rgba_to_hsla(tokens.background_overlay_panel);
        let weak_shell = shell.downgrade();
        let panel =
            div()
                .id("desktop.settings.editor.date_format.menu")
                .snapshot("desktop.settings.editor.date_format.menu", Some(MODAL_ID))
                .occlude()
                .w(px(176.0))
                .p(px(6.0))
                .rounded(px(8.0))
                .bg(bg)
                .border_1()
                .border_color(palette.border)
                .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(NewDocDateTitleFormat::ALL.into_iter().enumerate().map(
                    |(index, format)| {
                        let selected = format == current;
                        let marked = index == highlight;
                        let item_id =
                            format!("desktop.settings.editor.date_format.{}", format.as_str());
                        let label = date_format_label(format, journal);
                        let item_shell = weak_shell.clone();
                        let item_menu = menu.clone();
                        div()
                            .id(SharedString::from(item_id.clone()))
                            .snapshot(SharedString::from(item_id), Some(MODAL_ID))
                            .snapshot_focused(marked)
                            .snapshot_text(label)
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .bg(if marked {
                                palette.hover_overlay
                            } else if selected {
                                palette.hover_color
                            } else {
                                ui::transparent_black()
                            })
                            .hover(move |s| s.bg(palette.hover_overlay))
                            .cursor_pointer()
                            .on_click(move |_, _, app| {
                                update_editor_setting(&item_shell, app, |state| {
                                    state.editor_settings.new_doc_date_title_format = format;
                                });
                                close_date_format_if_open(&item_menu, app);
                            })
                            .child(label)
                            .when(selected, |el| {
                                el.child(
                                    svg()
                                        .data(icons::DONE.svg.as_bytes())
                                        .size(px(14.0))
                                        .text_color(palette.accent),
                                )
                            })
                    },
                ));

        let menu_layer = deferred(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("desktop.settings.editor.date_format.backdrop")
                        .size_full()
                        .on_mouse_down(MouseButton::Left, move |_, _, app| {
                            close_date_format_if_open(&close_backdrop, app);
                        }),
                )
                .child(
                    anchored()
                        .position(point(origin.x, origin.y + px(4.0)))
                        .child(panel),
                ),
        )
        .priority(10);
        wrapper = wrapper.child(menu_layer);
    }
    wrapper
}

impl SettingsModal {
    pub(super) fn editor_sections(
        &self,
        t: &SettingsStrings,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        use DocMode::{Edgeless, Page as PageMode};

        let palette = self.palette;
        let state = self.shell.read(app).state();
        let mode = state.theme;
        let default_mode = new_doc_default_mode(state);
        let font_style = state.editor_font.style;
        let font_size = state.editor_font.size();
        let full_width = state.full_width_layout();
        let editor_settings = state.editor_settings;
        let weak_shell = self.shell.downgrade();

        let mut general_rows = vec![
            control_row(
                t.new_doc_default_mode,
                t.new_doc_default_mode_desc,
                picker(
                    &self.shell,
                    palette,
                    [
                        ("desktop.settings.mode.page", t.mode_page, PageMode),
                        ("desktop.settings.mode.edgeless", t.mode_edgeless, Edgeless),
                    ],
                    default_mode,
                    |state, mode| state.default_doc_mode = mode,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ),
            control_row(
                t.font_style,
                t.font_style_desc,
                picker(
                    &self.shell,
                    palette,
                    [
                        ("desktop.settings.font.sans", t.rows.font_sans, Sans),
                        ("desktop.settings.font.serif", t.rows.font_serif, Serif),
                        ("desktop.settings.font.mono", t.rows.font_mono, Mono),
                    ],
                    font_style,
                    |state, style| state.editor_font.style = style,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ),
            control_row(
                t.font_size,
                t.font_size_desc,
                super::font_size::slider(&self.shell, font_size, palette, stops, window, app),
                stacked,
                palette,
            ),
            control_row(
                t.rows.auto_title,
                t.rows.auto_title_desc,
                {
                    let auto_title_shell = weak_shell.clone();
                    toggle_switch(
                        "desktop.settings.editor.auto_title_new_doc",
                        editor_settings.auto_title_new_doc,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&auto_title_shell, app, |state| {
                                state.editor_settings.auto_title_new_doc = enabled;
                            });
                        }),
                    )
                },
                stacked,
                palette,
            ),
        ];

        if editor_settings.auto_title_new_doc {
            let menu = date_format_menu_state(window, app);
            general_rows.push(control_row(
                t.rows.date_format,
                t.rows.date_format_desc,
                date_format_selector(
                    &self.shell,
                    editor_settings.new_doc_date_title_format,
                    t.rows.journal,
                    palette,
                    mode,
                    &menu,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ));
        }

        general_rows.push(control_row(
            t.rows.line_numbers,
            t.rows.line_numbers_desc,
            {
                let line_numbers_shell = weak_shell.clone();
                toggle_switch(
                    "desktop.settings.editor.code_line_numbers",
                    editor_settings.code_block_line_numbers,
                    false,
                    palette,
                    stops,
                    window,
                    app,
                    Rc::new(move |enabled, app| {
                        update_editor_setting(&line_numbers_shell, app, |state| {
                            state.editor_settings.code_block_line_numbers = enabled;
                        });
                    }),
                )
            },
            stacked,
            palette,
        ));

        let page_rows = vec![
            control_row(
                t.default_page_width,
                t.default_page_width_desc,
                picker(
                    &self.shell,
                    palette,
                    [
                        (
                            "desktop.settings.page_width.standard",
                            t.page_width_standard,
                            false,
                        ),
                        ("desktop.settings.page_width.full", t.page_width_full, true),
                    ],
                    full_width,
                    DesktopAppState::set_full_width_layout,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ),
            control_row(
                t.rows.doc_info,
                t.rows.doc_info_desc,
                {
                    let doc_info_shell = weak_shell.clone();
                    toggle_switch(
                        "desktop.settings.editor.display_doc_info",
                        editor_settings.display_doc_info,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&doc_info_shell, app, |state| {
                                state.editor_settings.display_doc_info = enabled;
                            });
                        }),
                    )
                },
                stacked,
                palette,
            ),
            control_row(
                t.rows.bi_links,
                t.rows.bi_links_desc,
                {
                    let backlinks_shell = weak_shell;
                    toggle_switch(
                        "desktop.settings.editor.display_bi_directional_link",
                        editor_settings.display_bi_directional_link,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&backlinks_shell, app, |state| {
                                state.editor_settings.display_bi_directional_link = enabled;
                            });
                        }),
                    )
                },
                stacked,
                palette,
            ),
        ];

        vec![
            section(Some(t.editor_general_section), general_rows, palette),
            section(Some(t.page_section), page_rows, palette),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuKey, date_format_menu_key};

    #[test]
    fn date_format_menu_keys_open_move_and_select_like_the_language_menu() {
        let last = 3;
        for (key, open, highlight, effect) in [
            ("enter", false, 0, Some(MenuKey::Open)),
            ("space", false, 2, Some(MenuKey::Open)),
            ("down", false, 1, Some(MenuKey::Open)),
            ("up", false, 1, None),
            ("down", true, 0, Some(MenuKey::Highlight(1))),
            ("down", true, last, Some(MenuKey::Highlight(last))),
            ("up", true, 2, Some(MenuKey::Highlight(1))),
            ("up", true, 0, Some(MenuKey::Highlight(0))),
            ("home", true, 2, Some(MenuKey::Highlight(0))),
            ("end", true, 0, Some(MenuKey::Highlight(last))),
            ("enter", true, 2, Some(MenuKey::Select(2))),
            ("space", true, 1, Some(MenuKey::Select(1))),
            ("a", true, 1, None),
        ] {
            assert_eq!(
                date_format_menu_key(key, open, highlight),
                effect,
                "{key} open={open} highlight={highlight}"
            );
        }
    }
}
