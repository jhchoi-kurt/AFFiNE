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
    trigger_bottom_left: Option<ui::Point<ui::Pixels>>,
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

fn date_format_label(format: NewDocDateTitleFormat) -> &'static str {
    match format {
        NewDocDateTitleFormat::DayMonthYear => "DD-MM-YYYY",
        NewDocDateTitleFormat::MonthDayYear => "MM-DD-YYYY",
        NewDocDateTitleFormat::YearMonthDay => "YYYY-MM-DD",
        NewDocDateTitleFormat::Journal => "Journal",
    }
}

fn date_format_selector(
    shell: &Entity<DesktopShellView>,
    current: NewDocDateTitleFormat,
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
    let trigger_bottom_left = menu_state.trigger_bottom_left;

    let toggle_menu = {
        let menu = menu.clone();
        move |app: &mut App| {
            menu.update(app, |state, cx| {
                state.open = !state.open;
                cx.notify();
            });
        }
    };
    let key_toggle = toggle_menu.clone();
    let down_focus = stop.handle.clone();
    let probe_menu = menu.clone();
    let trigger = div()
        .id(DATE_FORMAT_TRIGGER_ID)
        .snapshot(DATE_FORMAT_TRIGGER_ID, Some(MODAL_ID))
        .snapshot_focused(focused)
        .snapshot_text(date_format_label(current))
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
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !event.keystroke.modifiers.modified()
            {
                key_toggle(app);
                window.prevent_default();
                app.stop_propagation();
            }
        })
        .child(date_format_label(current))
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
        let panel = div()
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
            .children(NewDocDateTitleFormat::ALL.into_iter().map(|format| {
                let selected = format == current;
                let item_id = format!("desktop.settings.editor.date_format.{}", format.as_str());
                let label = date_format_label(format);
                let item_shell = weak_shell.clone();
                let item_menu = menu.clone();
                div()
                    .id(SharedString::from(item_id.clone()))
                    .snapshot(SharedString::from(item_id), Some(MODAL_ID))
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
                    .bg(if selected {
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
            }));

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
                        ("desktop.settings.font.sans", "Sans", Sans),
                        ("desktop.settings.font.serif", "Serif", Serif),
                        ("desktop.settings.font.mono", "Mono", Mono),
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
                "Auto-title new doc with current date",
                "Automatically set the current date as the title of newly created docs.",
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
                "New doc date format",
                "Date format used when creating auto-titled docs.",
                date_format_selector(
                    &self.shell,
                    editor_settings.new_doc_date_title_format,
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
            "Show line numbers in code blocks by default",
            "Display line numbers automatically for code blocks.",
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
                "Display doc info",
                "Show document properties below the page title.",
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
                "Display bi-directional links",
                "Show linked pages panel at the bottom of page documents.",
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
