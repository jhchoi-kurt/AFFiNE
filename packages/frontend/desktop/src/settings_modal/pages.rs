//! Settings category pages rendered inside `SettingsModal`.

use std::rc::Rc;

use ui::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    Window, div, px,
};
use ui_tokens::icons;

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, control_row, control_section, description_text, picker, section},
    i18n::{SettingsStrings, strings_for},
};
use crate::{DesktopPalette, state::ThemePreference};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Appearance,
    Account,
    Editor,
    Shortcuts,
    Notifications,
    Preference,
    Properties,
    Members,
    Storage,
    About,
}

impl Page {
    pub(super) const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Storage,
        Self::About,
    ];
    pub(super) const ALL_CLOUD: [Self; 8] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
        Self::About,
    ];
    pub(super) const GENERAL: [Self; 3] = [Self::Appearance, Self::Editor, Self::Shortcuts];
    /// The general pages of a signed-in account, in the order of the web `0.27.5` sidebar.
    pub(super) const GENERAL_SIGNED_IN: [Self; 4] = [
        Self::Appearance,
        Self::Editor,
        Self::Shortcuts,
        Self::Notifications,
    ];
    pub(super) const WORKSPACE: [Self; 3] = [Self::Preference, Self::Properties, Self::Storage];
    pub(super) const WORKSPACE_CLOUD: [Self; 4] = [
        Self::Preference,
        Self::Properties,
        Self::Members,
        Self::Storage,
    ];

    pub(super) fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Account => ("Account", "desktop.settings.account"),
            Self::Appearance => ("Appearance", "desktop.settings.appearance"),
            Self::Editor => ("Editor", "desktop.settings.editor"),
            Self::Shortcuts => ("Shortcuts", "desktop.settings.shortcuts"),
            Self::Notifications => ("Notifications", "desktop.settings.notifications"),
            Self::Preference => ("Preference", "desktop.settings.preference"),
            Self::Properties => ("Properties", "desktop.settings.properties"),
            Self::Members => ("Members", "desktop.settings.members"),
            Self::Storage => ("Storage", "desktop.settings.storage"),
            Self::About => ("About", "desktop.settings.about"),
        }
    }

    pub(super) fn id(self) -> &'static str {
        self.labels().1
    }

    pub(super) fn nav_label(self, t: &SettingsStrings) -> &'static str {
        match self {
            Self::Account => t.account[0],
            Self::Appearance => t.nav_appearance,
            Self::Editor => t.nav_editor,
            Self::Shortcuts => t.nav_shortcuts,
            Self::Notifications => t.cloud.nav_notifications,
            Self::Preference => t.nav_preference,
            Self::Properties => t.nav_properties,
            Self::Members => t.nav_members,
            Self::Storage => t.nav_storage,
            Self::About => t.nav_about,
        }
    }

    #[cfg(test)]
    pub(super) fn title_id(self) -> String {
        format!("{}.title", self.id())
    }

    pub(super) fn icon(self) -> &'static icons::IconDef {
        match self {
            Self::Account => &icons::LOGO_1,
            Self::Appearance => &icons::APPEARANCE,
            Self::Editor => &icons::PEN,
            Self::Shortcuts => &icons::KEYBOARD,
            Self::Notifications => &icons::NOTIFICATION,
            Self::Preference => &icons::SETTINGS,
            Self::Properties => &icons::PROPERTY,
            Self::Members => &icons::COLLABORATION,
            Self::Storage => &icons::SAVE,
            Self::About => &icons::INFORMATION,
        }
    }
}

impl SettingsModal {
    pub(super) fn render_page(
        &self,
        page: Page,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> impl IntoElement + use<> {
        let palette = self.palette;
        let t = strings_for(&self.shell.read(app).state().display_language);
        let (title, description, sections) = match page {
            Page::Account => (
                t.account[0],
                t.account[1],
                self.account_sections(t, stops, window, app),
            ),
            Page::Appearance => (
                t.appearance_title,
                t.appearance_desc,
                self.appearance(t, stacked, stops, window, app),
            ),
            Page::Editor => (
                t.editor_title,
                t.editor_desc,
                self.editor_sections(t, stacked, stops, window, app),
            ),
            Page::Shortcuts => (
                t.shortcuts_title,
                t.shortcuts_desc,
                super::shortcuts_page::shortcuts(app.platform_info().is_mac(), t, palette),
            ),
            Page::Notifications => (
                t.cloud.nav_notifications,
                t.cloud.notifications_desc,
                self.notification_sections(t, stacked, stops, window, app),
            ),
            Page::Preference => (
                t.preference_title,
                t.preference_desc,
                self.workspace_preference_sections(stacked, stops, window, app),
            ),
            Page::Properties => (
                t.properties_title,
                t.properties_desc,
                self.workspace_properties_sections(stops, window, app),
            ),
            Page::Members => (
                "Members",
                "Invite collaborators, manage roles, and control workspace access",
                self.workspace_members_sections(stops, window, app),
            ),
            Page::Storage => (
                t.storage_title,
                self.storage_description(t, app),
                self.workspace_storage_sections(stacked, stops, window, app),
            ),
            Page::About => (
                t.about_title,
                t.about_desc,
                self.about_sections(t, stops, window, app),
            ),
        };
        let mut content = div().w_full();
        content.style().max_size.width = Some(px(560.0).into());
        let title = div()
            .snapshot(ui::snap_id!("{}.title", page.id()), Some(MODAL_ID))
            .snapshot_text(title)
            .text_size(px(16.0))
            .line_height(px(24.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title);
        let header = div().flex().flex_col().gap(px(4.0)).child(title).child(
            description_text(description, palette)
                .snapshot(ui::snap_id!("{}.description", page.id()), Some(MODAL_ID))
                .snapshot_text(description),
        );
        content
            .text_size(px(14.0))
            .line_height(px(22.0))
            .flex()
            .flex_col()
            .gap(px(24.0))
            .child(header)
            .children(sections)
    }

    fn storage_description(&self, t: &SettingsStrings, app: &App) -> &'static str {
        #[cfg(not(target_arch = "wasm32"))]
        if super::storage_page::can_export_backup(self.shell.read(app)) {
            return t.storage_desc;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (t.storage_desc, app);
        "View storage for the current workspace."
    }

    fn appearance(
        &self,
        t: &SettingsStrings,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        use ThemePreference::{Dark, Light, System};
        let palette = self.palette;
        let mode = self.shell.read(app).state().theme;
        let scheme = [
            ("desktop.settings.theme.light", t.theme_light, Light),
            ("desktop.settings.theme.dark", t.theme_dark, Dark),
            ("desktop.settings.theme.system", t.theme_system, System),
        ];
        let scheme = picker(
            &self.shell,
            palette,
            scheme,
            self.pref,
            |state, pref| state.set_theme_preference(pref),
            stops,
            window,
            app,
        );
        let rows = div()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(control_row(
                t.color_scheme,
                t.color_scheme_desc,
                scheme,
                stacked,
                palette,
            ))
            .child(control_row(
                t.display_language,
                t.display_language_desc,
                super::language::selector(&self.shell, palette, mode, stops, window, app),
                stacked,
                palette,
            ));
        let show_linked = self
            .shell
            .read(app)
            .state()
            .sidebar
            .show_linked_doc_in_sidebar();
        let shell = self.shell.downgrade();
        let show_linked = super::template_picker::toggle_switch(
            "desktop.settings.appearance.show_linked_doc",
            show_linked,
            false,
            palette,
            stops,
            window,
            app,
            Rc::new(move |show, app| {
                let _ = shell.update(app, |view, cx| {
                    view.state.sidebar.set_show_linked_doc_in_sidebar(show);
                    cx.notify();
                });
            }),
        );
        vec![
            section(Some(t.theme_section), [rows], palette),
            control_section(
                t.sidebar_section,
                t.show_linked_doc,
                t.show_linked_doc_desc,
                show_linked,
                stacked,
                palette,
            ),
        ]
    }
}

/// The web `0.27.5` build that this shell matches. The web app reports its package version as
/// both the app version and the editor version.
/// A web `SettingRow` without a control: a 14px semibold name over a 12px secondary description.
pub(super) fn setting_row(
    name: impl Into<SharedString>,
    desc: impl Into<SharedString>,
    palette: DesktopPalette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(name.into()))
        .child(
            div()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(palette.text_secondary)
                .child(desc.into()),
        )
}
