//! `DocIconPicker` above the title (`doc-icon-picker.tsx`).

use playground::PageSlot;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled, div,
    px, svg,
};
use ui_tokens::icons;

use super::{HeaderTarget, PageHeaderOverlayKind, emoji_font};
use crate::{
    doc_store::ExplorerIconData, playground_theme_for, theme_color, theme_tokens_for,
    workbench::DesktopShellView,
};

const ICON_SIZE: f32 = 64.0;
const GLYPH_SIZE: f32 = 60.0;
const ADD_ICON_HEIGHT: f32 = 28.0;
/// Padding below the icon. The title has no top padding of its own.
const BOTTOM_PADDING: f32 = 8.0;

/// `None` on a read-only page without an icon.
pub(super) fn slot(
    target: &HeaderTarget,
    shell: &DesktopShellView,
    cx: &Context<DesktopShellView>,
) -> Option<PageSlot> {
    let has_icon = shell.state.store.doc_icon(&target.doc_id).is_some();
    let height = match (has_icon, target.readonly) {
        (true, _) => ICON_SIZE,
        (false, false) => ADD_ICON_HEIGHT,
        (false, true) => return None,
    };
    Some(target.slot(height + BOTTOM_PADDING, 0, cx, render))
}

fn render(
    target: &HeaderTarget,
    shell: &mut DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let content = match shell.state.store.doc_icon(&target.doc_id) {
        Some(icon) => render_icon(target, shell, &icon, cx),
        None => render_add_icon(target, shell, cx),
    };
    div()
        .flex()
        .pb(px(BOTTOM_PADDING))
        .child(content)
        .into_any_element()
}

fn render_icon(
    target: &HeaderTarget,
    shell: &DesktopShellView,
    icon: &ExplorerIconData,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    let glyph = match icon {
        ExplorerIconData::Emoji(emoji) => div()
            .font(emoji_font())
            .text_size(px(GLYPH_SIZE))
            .line_height(px(GLYPH_SIZE))
            .child(emoji.clone())
            .into_any_element(),
        ExplorerIconData::AffineIcon { name, color } => {
            let icon = icons::icon_by_name(&format!("{name}Icon")).unwrap_or(&icons::PAGE);
            svg()
                .data(icon.svg.as_bytes())
                .size(px(GLYPH_SIZE))
                .text_color(
                    playground_theme_for(shell.state.theme)
                        .css_color(color)
                        .unwrap_or(target.palette.text_secondary),
                )
                .into_any_element()
        }
        ExplorerIconData::Other(_) => svg()
            .data(icons::PAGE.svg.as_bytes())
            .size(px(GLYPH_SIZE))
            .text_color(target.palette.text_secondary)
            .into_any_element(),
    };
    let label = icon.display_glyph().unwrap_or_default().to_owned();
    if target.readonly {
        let id = target.snapshot("icon");
        div()
            .snapshot(id.clone(), Some("desktop.workbench"))
            .snapshot_text(label)
            .size(px(ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph)
            .into_any_element()
    } else {
        target
            .picker_trigger("icon", PageHeaderOverlayKind::Icon, cx)
            .snapshot_text(label)
            .size(px(ICON_SIZE))
            .justify_center()
            .rounded(px(8.0))
            .child(glyph)
            .into_any_element()
    }
}

fn render_add_icon(
    target: &HeaderTarget,
    shell: &DesktopShellView,
    cx: &Context<DesktopShellView>,
) -> AnyElement {
    let tokens = theme_tokens_for(shell.state.theme);
    target
        .picker_trigger("add_icon", PageHeaderOverlayKind::Icon, cx)
        .snapshot_text("Add icon")
        .h(px(ADD_ICON_HEIGHT))
        .px(px(4.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme_color(
            tokens,
            "--affine-v2-text-secondary",
            tokens.text_secondary,
        ))
        .child(
            svg()
                .data(icons::SMILE_SOLID.svg.as_bytes())
                .size(px(16.0))
                .text_color(theme_color(
                    tokens,
                    "--affine-v2-icon-secondary",
                    tokens.text_secondary,
                )),
        )
        .child("Add icon")
        .into_any_element()
}
