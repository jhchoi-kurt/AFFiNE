//! `WorkspacePropertiesTable` below the title (`components/properties/table.tsx`). The sizes are
//! those of `table.css.ts`, `property.css.ts`, and `tag.css.ts`.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::LazyLock,
};

use affine_store::directory::DocMode;
use playground::PageSlot;
use ui::{
    AnyElement, Bounds, Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, canvas, div, fill,
    prelude::FluentBuilder as _, px, size, svg,
};
use ui_tokens::icons;

use super::{
    HeaderTarget, PageHeaderOverlayKind, PropertiesTableState,
    property_rows::{PropertyRow, RowValue, property_rows},
};
use crate::{
    DesktopFlexExt, DocInspectorTab,
    doc_store::{DesktopDocStore, PageWidth},
    theme_color, theme_shadow, theme_tokens_for,
    workbench::DesktopShellView,
};

const ROW_HEIGHT: f32 = 30.0;
const ROW_GAP: f32 = 8.0;
const NAME_WIDTH: f32 = 160.0;
const CELL_PADDING: f32 = 4.0;
/// Space of the 0.5 px web line, on the pixel grid.
const DIVIDER_HEIGHT: f32 = 1.0;
/// `Info` label row, gap, divider, and gap.
const HEADER_HEIGHT: f32 = ROW_HEIGHT + ROW_GAP + DIVIDER_HEIGHT + ROW_GAP;
const BOTTOM_PADDING: f32 = 18.0;
const TAG_HEIGHT: f32 = 22.0;
const TAG_MAX_WIDTH: f32 = 128.0;
const TAG_REMOVE_SIZE: f32 = 24.0;

/// `ToggleDownIcon` with the 90 degree turn that the web table gives a closed section.
static TOGGLE_CLOSED: LazyLock<String> = LazyLock::new(|| {
    icons::TOGGLE_DOWN
        .svg
        .replacen("<path ", "<path transform=\"rotate(90 12 12)\" ", 1)
});

type Edit = Rc<dyn Fn(&mut DesktopDocStore, &str) -> bool>;

/// Height of a table whose values all fit on one line.
fn expected_height(state: Option<PropertiesTableState>, rows: &[PropertyRow]) -> f32 {
    let Some(state) = state else {
        return HEADER_HEIGHT + BOTTOM_PADDING;
    };
    let mut section = ROW_HEIGHT;
    if !state.section_collapsed {
        let hidden = rows.iter().filter(|row| row.hidden).count();
        let show_all = state.show_hidden || hidden == 0;
        let shown = if show_all {
            rows.len()
        } else {
            rows.len() - hidden
        };
        section += (shown + usize::from(hidden > 0)) as f32 * (ROW_HEIGHT + ROW_GAP);
        if show_all {
            section += 2.0 + ROW_HEIGHT + ROW_GAP;
        }
    }
    HEADER_HEIGHT + section + 2.0 * ROW_GAP + DIVIDER_HEIGHT + BOTTOM_PADDING
}

pub(super) fn slot(
    target: &HeaderTarget,
    shell: &mut DesktopShellView,
    cx: &Context<DesktopShellView>,
) -> (PageSlot, bool) {
    let state = shell.properties_table(target.pane_id, target.tab_id, &target.doc_id);
    let (rows, settled) = if state.is_some_and(|state| !state.section_collapsed) {
        let today = shell.state.today_date.clone();
        let cache = shell
            .page_header_property_rows
            .entry(target.doc_id.clone())
            .or_default();
        let local_zone = &shell.local_zone;
        property_rows(&shell.state.store, cache, &target.doc_id, &today, &|ms| {
            local_zone.offset_minutes(ms)
        })
    } else {
        (Vec::new(), true)
    };
    let height = expected_height(state, &rows);
    let content = content_key(&shell.state.store, target, &rows);
    let slot = target.slot(height, content, cx, move |target, shell, cx| {
        Table::new(target, shell, cx).render(state, &rows)
    });
    (slot, settled)
}

/// What the rows show, as far as it can wrap: values, tag names, and the edit controls.
fn content_key(store: &DesktopDocStore, target: &HeaderTarget, rows: &[PropertyRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    target.readonly.hash(&mut hasher);
    for row in rows {
        (&row.id, &row.label, &row.value, row.hidden).hash(&mut hasher);
    }
    if !rows.is_empty()
        && let Some(entry) = store.get_doc(&target.doc_id)
    {
        let views = store.views();
        for tag in &entry.meta.tags {
            views.tag_label(tag).hash(&mut hasher);
        }
    }
    hasher.finish()
}

struct Table<'a, 'b> {
    target: &'a HeaderTarget,
    shell: &'a DesktopShellView,
    cx: &'a Context<'b, DesktopShellView>,
    text_secondary: Hsla,
    text_tertiary: Hsla,
    icon_primary: Hsla,
    icon_secondary: Hsla,
    divider: Hsla,
}

impl<'a, 'b> Table<'a, 'b> {
    fn new(
        target: &'a HeaderTarget,
        shell: &'a DesktopShellView,
        cx: &'a Context<'b, DesktopShellView>,
    ) -> Self {
        let tokens = theme_tokens_for(shell.state.theme);
        let color = |name| theme_color(tokens, name, tokens.text_secondary);
        Self {
            target,
            shell,
            cx,
            text_secondary: color("--affine-v2-text-secondary"),
            text_tertiary: color("--affine-v2-text-tertiary"),
            icon_primary: color("--affine-v2-icon-primary"),
            icon_secondary: color("--affine-v2-icon-secondary"),
            divider: color("--affine-v2-layer-insideBorder-border"),
        }
    }

    fn render(&self, state: Option<PropertiesTableState>, rows: &[PropertyRow]) -> AnyElement {
        let mut root = div()
            .flex()
            .flex_col()
            .w_full()
            .pb(px(BOTTOM_PADDING))
            .text_size(px(14.0))
            .line_height(px(22.0))
            .text_color(self.target.palette.text_primary)
            .child(self.header(state));
        if let Some(state) = state {
            let body = self.target.snapshot("properties");
            root = root
                .child(
                    div()
                        .id(body.clone())
                        .snapshot(body, Some("desktop.workbench"))
                        .flex()
                        .flex_col()
                        .w_full()
                        .gap(px(ROW_GAP))
                        .child(self.section_header(state))
                        .children((!state.section_collapsed).then(|| self.section(state, rows))),
                )
                .child(self.divider().mt(px(ROW_GAP)));
        }
        root.into_any_element()
    }

    /// A line of one device pixel and the gap below it.
    fn divider(&self) -> Div {
        let color = self.divider;
        div()
            .w_full()
            .h(px(DIVIDER_HEIGHT))
            .flex_shrink(0.0)
            .mb(px(ROW_GAP))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let height = px(1.0 / window.scale_factor());
                        let line = Bounds::new(bounds.origin, size(bounds.size.width, height));
                        window.paint_quad(fill(line, color));
                    },
                )
                .size_full(),
            )
    }

    /// An element with a pane-scoped ID that takes part in frame snapshots.
    fn part(&self, part: &str) -> Stateful<Div> {
        let id = self.target.snapshot(part);
        div()
            .id(id.clone())
            .snapshot(id.clone(), Some("desktop.workbench"))
    }

    /// Store `next` as the table state on a click.
    fn set_state_on_click(
        &self,
        element: Stateful<Div>,
        next: Option<PropertiesTableState>,
    ) -> Stateful<Div> {
        let target = self.target.clone();
        element
            .cursor_pointer()
            .on_click(self.cx.listener(move |this, _, _, cx| {
                this.set_properties_table(target.pane_id, target.tab_id, &target.doc_id, next);
                cx.notify();
            }))
    }

    /// Change the document on a click, unless the page became read-only.
    fn edit_on_click(&self, element: Stateful<Div>, edit: Edit) -> Stateful<Div> {
        let target = self.target.clone();
        element
            .cursor_pointer()
            .on_click(self.cx.listener(move |this, _, _, cx| {
                if this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id) {
                    return;
                }
                this.sync_editors(cx);
                if edit(&mut this.state.store, &target.doc_id) {
                    this.flush_persistence();
                    cx.notify();
                }
            }))
    }

    fn open_sidebar_on_click(&self, element: Stateful<Div>) -> Stateful<Div> {
        let pane_id = self.target.pane_id;
        element
            .cursor_pointer()
            .on_click(self.cx.listener(move |this, _, _, cx| {
                let split = &mut this.state.split;
                if let Some(index) = split.panes.iter().position(|pane| pane.id == pane_id) {
                    split.active_pane = index;
                }
                this.state.inspector_tab = Some(DocInspectorTab::Info);
                cx.notify();
            }))
    }

    fn header(&self, state: Option<PropertiesTableState>) -> AnyElement {
        let toggle = self
            .part("properties_toggle")
            .snapshot_text("Info")
            .flex()
            .flex_col()
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(ROW_HEIGHT))
                    .p(px(CELL_PADDING))
                    .mb(px(ROW_GAP))
                    .text_size(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.text_secondary)
                    .child("Info")
                    .child(toggle_icon(state.is_some(), self.text_secondary)),
            )
            .child(self.divider());
        let next = match state {
            Some(_) => None,
            None => Some(PropertiesTableState::default()),
        };
        self.set_state_on_click(toggle, next).into_any_element()
    }

    fn section_header(&self, state: PropertiesTableState) -> AnyElement {
        let open = !state.section_collapsed;
        let (text, icon) = if open {
            (self.target.palette.text_primary, self.icon_primary)
        } else {
            (self.text_secondary, self.icon_secondary)
        };
        let header = self
            .part("properties.section")
            .flex()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .font_weight(FontWeight::MEDIUM)
            .text_color(text)
            .child("Workspace properties")
            .child(toggle_icon(open, icon));
        let next = PropertiesTableState {
            section_collapsed: open,
            ..state
        };
        self.set_state_on_click(header, Some(next))
            .into_any_element()
    }

    fn section(&self, state: PropertiesTableState, rows: &[PropertyRow]) -> Div {
        let hidden = rows.iter().filter(|row| row.hidden).count();
        let show_all = state.show_hidden || hidden == 0;
        let mut section = div().flex().flex_col().w_full().gap(px(ROW_GAP)).children(
            rows.iter()
                .filter(|row| show_all || !row.hidden)
                .map(|row| self.row(row)),
        );
        if show_all {
            section = section.child(self.actions());
        }
        if hidden > 0 {
            let noun = if hidden == 1 {
                "property"
            } else {
                "properties"
            };
            let (label, icon) = if show_all {
                (format!("hide {hidden} {noun}"), icons::ARROW_UP_SMALL)
            } else {
                (format!("{hidden} more {noun}"), icons::ARROW_DOWN_SMALL)
            };
            let button = self.action_button("properties.more", label, icon);
            let next = PropertiesTableState {
                show_hidden: !state.show_hidden,
                ..state
            };
            section = section.child(
                div()
                    .flex()
                    .child(self.set_state_on_click(button, Some(next))),
            );
        }
        section
    }

    fn action_button(&self, part: &str, label: String, icon: icons::IconDef) -> Stateful<Div> {
        let hover = self.target.palette.hover_overlay;
        self.part(part)
            .snapshot_text(label.clone())
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(6.0))
            .h(px(ROW_HEIGHT))
            .pl(px(CELL_PADDING))
            .pr(px(8.0))
            .rounded(px(4.0))
            .text_color(self.text_tertiary)
            .hover(move |style| style.bg(hover))
            .child(row_icon(icon, self.icon_secondary))
            .child(label)
    }

    /// Both actions open the properties sidebar, which creates and arranges properties.
    fn actions(&self) -> Div {
        const GROUP: &str = "page-header-property-actions";
        let mut actions = div().group(GROUP).flex().w_full().pt(px(2.0));
        if !self.target.readonly {
            let add = self
                .action_button("properties.add", "Add property".into(), icons::PLUS)
                .w(px(NAME_WIDTH));
            actions = actions.child(self.open_sidebar_on_click(add));
        }
        let config = self
            .action_button(
                "properties.config",
                "Config properties".into(),
                icons::PROPERTY,
            )
            .w(px(NAME_WIDTH))
            .opacity(0.0)
            .group_hover(GROUP, |style| style.opacity(1.0));
        actions.child(self.open_sidebar_on_click(config))
    }

    fn row(&self, row: &PropertyRow) -> Div {
        let name = div()
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(6.0))
            .w(px(NAME_WIDTH))
            .h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .text_color(self.text_tertiary)
            .child(row_icon(row.icon, self.icon_secondary))
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()));
        let id = self.target.snapshot(&format!("prop.{}", row.id));
        div()
            .snapshot(id.clone(), Some("desktop.workbench"))
            .flex()
            .items_start()
            .gap(px(4.0))
            .w_full()
            .min_h(px(ROW_HEIGHT))
            .child(name)
            .child(self.value(row))
    }

    fn value(&self, row: &PropertyRow) -> AnyElement {
        let editable = !self.target.readonly;
        let part = format!("prop.{}.value", row.id);
        // As `DesktopTagsInlineEditor`, the whole value of an editable Tags row opens the picker.
        let cell = if editable && row.value == RowValue::Tags {
            self.target
                .picker_trigger(&part, PageHeaderOverlayKind::Tag, self.cx)
                .flex_shrink(1.0)
                .cursor_default()
        } else {
            self.part(&part)
        };
        let cell = cell
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.0))
            .min_h(px(ROW_HEIGHT))
            .p(px(CELL_PADDING))
            .rounded(px(4.0));
        let hover = self.target.palette.hover_overlay;
        let hoverable = |cell: Stateful<Div>| cell.hover(move |style| style.bg(hover));
        match &row.value {
            RowValue::Tags => {
                // The picker trigger of an editable row has the hover style already.
                let cell = if editable { cell } else { hoverable(cell) };
                cell.flex_wrap().children(self.tags()).into_any_element()
            }
            RowValue::Text(text) => hoverable(cell)
                .child(self.text_or_empty(text))
                .into_any_element(),
            RowValue::Custom(text) => {
                let cell = hoverable(cell).child(self.text_or_empty(text));
                if editable {
                    self.open_sidebar_on_click(cell).into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::Journal(date) => hoverable(cell)
                .child(self.checkbox(date.is_some()))
                .children(date.clone())
                .into_any_element(),
            RowValue::Template(checked) => {
                let next = !checked;
                let cell = hoverable(cell).child(self.checkbox(*checked));
                let edit: Edit = Rc::new(move |store, doc| store.set_doc_is_template(doc, next));
                if editable {
                    self.edit_on_click(cell, edit).into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::Checkbox(checked) => {
                let (next, id) = ((!checked).to_string(), row.id.clone());
                let cell = hoverable(cell).child(self.checkbox(*checked));
                let edit: Edit =
                    Rc::new(move |store, doc| store.set_custom_property_value(doc, &id, &next));
                if editable {
                    self.edit_on_click(cell, edit).into_any_element()
                } else {
                    cell.into_any_element()
                }
            }
            RowValue::DocMode => {
                let current = self
                    .shell
                    .state
                    .store
                    .get_doc(&self.target.doc_id)
                    .map(|entry| entry.meta.default_mode);
                let option = |part, label, mode| {
                    let edit: Edit =
                        Rc::new(move |store, doc| store.set_doc_default_mode(doc, mode));
                    (part, label, current == Some(mode), edit)
                };
                cell.p(px(3.0))
                    .px(px(CELL_PADDING))
                    .child(self.radio_group([
                        option("prop.doc_mode.page", "Page", DocMode::Page),
                        option("prop.doc_mode.edgeless", "Edgeless", DocMode::Edgeless),
                    ]))
                    .into_any_element()
            }
            RowValue::PageWidth => {
                let full = self
                    .shell
                    .state
                    .store
                    .effective_page_full_width(&self.target.doc_id);
                let option = |part, label, width| {
                    let edit: Edit =
                        Rc::new(move |store, doc| store.set_doc_page_width(doc, width));
                    (part, label, full == (width == PageWidth::Full), edit)
                };
                cell.p(px(3.0))
                    .px(px(CELL_PADDING))
                    .child(self.radio_group([
                        option("prop.width.standard", "Standard", PageWidth::Standard),
                        option("prop.width.full", "Full width", PageWidth::Full),
                    ]))
                    .into_any_element()
            }
        }
    }

    fn text_or_empty(&self, text: &str) -> Div {
        let value = div().flex_1().min_w_0();
        if text.is_empty() {
            value.text_color(self.text_tertiary).child("Empty")
        } else {
            value.child(text.to_owned())
        }
    }

    fn checkbox(&self, checked: bool) -> impl IntoElement + use<> {
        let (icon, color) = if checked {
            (icons::CHECKBOX_CHECKED_SOLID, self.target.palette.accent)
        } else {
            (icons::CHECKBOX_UNCHECKED, self.icon_primary)
        };
        svg()
            .data(icon.svg.as_bytes())
            .size(px(22.0))
            .flex_shrink(0.0)
            .text_color(color)
    }

    /// `PropertyRadioGroup`: 20 px options in a 194 px track.
    fn radio_group(&self, options: [(&'static str, &'static str, bool, Edit); 2]) -> Div {
        let mode = self.shell.state.theme;
        let tokens = theme_tokens_for(mode);
        let color = |name| theme_color(tokens, name, tokens.text_primary);
        let active = color("--affine-v2-switch-buttonBackground-active");
        let hover = color("--affine-v2-switch-buttonBackground-hover");
        let text = color("--affine-v2-switch-fontColor-tertiary");
        let text_selected = color("--affine-v2-switch-fontColor-primary");
        let mut track = div()
            .flex()
            .w(px(194.0))
            .h(px(24.0))
            .px(px(2.0))
            .gap(px(4.0))
            .rounded(px(8.0))
            .bg(color("--affine-v2-switch-switchBackground-background"));
        track.style().max_size.width = Some(ui::relative(1.0).into());
        for (part, label, selected, edit) in options {
            let editable = !self.target.readonly && !selected;
            let group = self.target.snapshot(part);
            let pill = div()
                .flex()
                .flex_1()
                .min_w_0()
                .h(px(20.0))
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .text_size(px(12.0))
                .whitespace_nowrap()
                .text_color(if selected { text_selected } else { text })
                .when(selected, |pill| {
                    pill.bg(active)
                        .shadow(theme_shadow(mode, "--affine-button-shadow"))
                })
                .when(editable, |pill| {
                    pill.group_hover(group.clone(), move |style| style.bg(hover))
                })
                .child(label);
            let option = self
                .part(part)
                .snapshot_text(label)
                .group(group)
                .flex()
                .flex_1()
                .min_w_0()
                .h(px(24.0))
                .items_center()
                .child(pill);
            track = track.child(if editable {
                self.edit_on_click(option, edit)
            } else {
                option
            });
        }
        track
    }

    fn tags(&self) -> Vec<AnyElement> {
        let store = &self.shell.state.store;
        let Some(entry) = store.get_doc(&self.target.doc_id) else {
            return Vec::new();
        };
        let mut tags: Vec<AnyElement> = entry
            .meta
            .tags
            .iter()
            .map(|tag| self.tag(tag).into_any_element())
            .collect();
        if !self.target.readonly {
            let hover = self.target.palette.hover_overlay;
            // The click goes on to the value cell, which opens the picker.
            tags.push(
                self.part("add_tag")
                    .snapshot_text("+ Tag")
                    .flex_shrink(0.0)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .h(px(24.0))
                    // The 24 px target keeps the 22 px line of the tags.
                    .my(px(-1.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .text_color(self.text_tertiary)
                    .child("+ Tag")
                    .into_any_element(),
            );
        } else if tags.is_empty() {
            tags.push(self.text_or_empty("").into_any_element());
        }
        tags
    }

    fn tag(&self, tag: &str) -> Stateful<Div> {
        let palette = self.target.palette;
        let store = &self.shell.state.store;
        let views = store.views();
        let color = views
            .tag(tag)
            .map(|tag| tag.color(theme_tokens_for(self.shell.state.theme)))
            .or_else(|| store.tag_colors.get(tag).copied())
            .unwrap_or(DesktopDocStore::FALLBACK_TAG_RGB);
        let label: SharedString = views.tag_label(tag).to_owned().into();
        let mut pill = self
            .part(&format!("tag.{tag}"))
            .snapshot_text(label.clone())
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .gap(px(4.0))
            .h(px(TAG_HEIGHT))
            .pl(px(8.0))
            .pr(px(if self.target.readonly { 8.0 } else { 0.0 }))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .child(
                div()
                    .size(px(8.0))
                    .flex_shrink(0.0)
                    .rounded(px(4.0))
                    .bg(ui::rgb(color)),
            )
            .child(div().min_w_0().truncate().child(label));
        let remove_width = if self.target.readonly {
            0.0
        } else {
            TAG_REMOVE_SIZE
        };
        pill.style().max_size.width = Some(px(TAG_MAX_WIDTH + remove_width).into());
        if self.target.readonly {
            return pill;
        }
        let target = self.target.clone();
        let removed = tag.to_owned();
        pill.child(
            self.part(&format!("tag.remove.{tag}"))
                .size(px(TAG_REMOVE_SIZE))
                .flex_shrink(0.0)
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(12.0))
                .cursor_pointer()
                .hover(move |style| style.bg(palette.hover_color))
                .child(
                    svg()
                        .data(icons::CLOSE.svg.as_bytes())
                        .size(px(12.0))
                        .text_color(self.icon_primary),
                )
                .on_click(self.cx.listener(move |this, _, _, cx| {
                    // The value cell around the tag opens the picker on a click.
                    cx.stop_propagation();
                    if !this.is_pane_readonly(target.pane_id, target.tab_id, &target.doc_id)
                        && this.toggle_doc_tag(&target.doc_id, &removed)
                    {
                        this.flush_persistence();
                        cx.notify();
                    }
                })),
        )
    }
}

fn toggle_icon(open: bool, color: Hsla) -> impl IntoElement {
    svg()
        .data(if open {
            icons::TOGGLE_DOWN.svg.as_bytes()
        } else {
            TOGGLE_CLOSED.as_bytes()
        })
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(color)
}

fn row_icon(icon: icons::IconDef, color: Hsla) -> impl IntoElement {
    svg()
        .data(icon.svg.as_bytes())
        .size(px(16.0))
        .flex_shrink(0.0)
        .text_color(color)
}
