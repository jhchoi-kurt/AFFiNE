use std::{ops::Range, rc::Rc};

use blocksuite_editor::rich_text::DecorationKind;
use blocksuite_playground_doc::{
    DocResult,
    comment::{comment_spans, inline_comment_key},
    session::{PageDocSession, SelectionSnapshot},
};
use ui::{Context, Pixels, Point, Window, point, px};
use y_octo::{Any, SessionCommit, TextAttributes};

use crate::{PlaygroundMode, PlaygroundView, block_flow::FlowKind};

type StartComment = Rc<dyn Fn(CommentSelection, &mut ui::App)>;
type FocusComment = Rc<dyn Fn(String, &mut ui::App)>;

#[derive(Clone)]
pub struct CommentSelection {
    pub document_id: String,
    pub block_id: String,
    pub utf16_range: Range<u64>,
    pub quote: String,
    position: SelectionSnapshot,
}

impl CommentSelection {
    /// Mark the selected text of `page` with comment `id`. Resolve the captured Y.Text
    /// positions against the live page so intervening edits cannot point it at another block.
    /// Returns `None` when the selected text no longer exists.
    pub fn attach(
        &self,
        page: &mut PageDocSession,
        id: &str,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if id.is_empty() {
            return Ok(None);
        }
        let Some(positions) = page.resolve_selection_snapshot(&self.position)? else {
            return Ok(None);
        };
        if positions.anchor.0 != self.block_id || positions.focus.0 != self.block_id {
            return Ok(None);
        }
        let start = positions.anchor.1.min(positions.focus.1);
        let end = positions.anchor.1.max(positions.focus.1);
        if start == end {
            return Ok(None);
        }
        page.format_text_untracked(
            &self.block_id,
            "prop:text",
            start,
            end - start,
            TextAttributes::from([(inline_comment_key(id), Any::True)]),
        )
    }
}

#[derive(Default)]
pub(crate) struct CommentHooks {
    pub(crate) focused: Option<Rc<str>>,
    start: Option<StartComment>,
    focus: Option<FocusComment>,
    press: Option<String>,
}

impl PlaygroundView {
    pub fn set_comment_handlers(
        &mut self,
        start: Option<StartComment>,
        focus: Option<FocusComment>,
    ) {
        self.comment_hooks.start = start;
        self.comment_hooks.focus = focus;
    }

    pub fn set_focused_comment(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if self.comment_hooks.focused.as_deref() != id {
            self.comment_hooks.focused = id.map(Rc::from);
            cx.notify();
        }
    }

    fn comment_range(&self) -> Option<(&str, Range<u64>)> {
        if self.mode != PlaygroundMode::Page || self.page_readonly || self.editor.preedit.is_some()
        {
            return None;
        }
        let selection = self.editor.selection.as_ref()?;
        if selection.anchor.block_id != selection.focus.block_id || selection.empty() {
            return None;
        }
        let id = selection.anchor.block_id.as_str();
        let layout = self.flow_layout()?;
        let block = layout.block(id)?;
        if !matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_)) {
            return None;
        }
        let a = selection.anchor.offset();
        let b = selection.focus.offset();
        Some((id, a.min(b)..a.max(b)))
    }

    pub(crate) fn can_comment_selection(&self) -> bool {
        self.comment_hooks.start.is_some() && self.comment_range().is_some()
    }

    pub(crate) fn request_comment_selection(&self, cx: &mut Context<Self>) {
        let Some((block_id, utf16_range)) = self.comment_range() else {
            return;
        };
        if let Some(start) = &self.comment_hooks.start
            && let Some(document_id) = &self.page_id
            && let Some(position) = self.selection_snapshot()
            && let Some((text, _)) = self
                .page()
                .and_then(|page| page.read_editable_text(block_id).ok())
        {
            let quote = String::from_utf16_lossy(
                &text
                    .plain
                    .encode_utf16()
                    .skip(utf16_range.start as usize)
                    .take((utf16_range.end - utf16_range.start) as usize)
                    .collect::<Vec<_>>(),
            );
            start(
                CommentSelection {
                    document_id: document_id.clone(),
                    block_id: block_id.to_owned(),
                    utf16_range,
                    position,
                    quote,
                },
                cx,
            );
        }
    }

    /// Apply the mark after the server has created the comment without adding an undo step.
    pub fn attach_comment(
        &mut self,
        selection: &CommentSelection,
        id: &str,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.page_readonly
            || self.mode != PlaygroundMode::Page
            || self.page_id.as_deref() != Some(selection.document_id.as_str())
        {
            return Ok(false);
        }
        let page = self.page_mut()?;
        let commit = selection.attach(page, id)?;
        if let Some(commit) = commit {
            self.send_page_update(&selection.document_id, commit.update);
            self.refresh_document();
            cx.notify();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn update_comment_mark(
        &mut self,
        document_id: &str,
        id: &str,
        open: Option<bool>,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if self.page_readonly || self.page_id.as_deref() != Some(document_id) {
            return Ok(false);
        }
        let key = inline_comment_key(id);
        let value = match open {
            Some(true) => Any::True,
            Some(false) => Any::False,
            None => Any::Null,
        };
        let spans = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.root.as_ref())
            .map(|root| comment_spans(root, &key, &value))
            .unwrap_or_default();
        if spans.is_empty() {
            return Ok(false);
        }
        let commit = self.page_mut()?.untracked_edit(|page| {
            for (block, start, length) in &spans {
                page.format_text_untracked(
                    block,
                    "prop:text",
                    *start,
                    *length,
                    TextAttributes::from([(key.clone(), value.clone())]),
                )?;
            }
            Ok(())
        })?;
        if let Some(commit) = commit {
            self.send_page_update(document_id, commit.update);
            self.refresh_document();
            cx.notify();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn scroll_to_comment(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(block_id) = self.flow_layout().and_then(|layout| {
            layout.blocks.iter().find_map(|block| {
                let text = block.body.text.as_ref()?;
                text.layout
                    .decorations()
                    .iter()
                    .any(|decoration| {
                        matches!(&decoration.kind, DecorationKind::Comment(anchors)
                        if anchors.iter().any(|(anchor, _)| anchor == id))
                    })
                    .then(|| block.block_id.clone())
            })
        }) else {
            return false;
        };
        self.set_focused_comment(Some(id), cx);
        self.scroll_to_block(&block_id, cx)
    }

    fn comment_hit(&self, position: Point<Pixels>, window: &Window) -> Option<String> {
        let layout = self.flow_layout()?;
        let (_, size) = self.canvas_rect(window);
        let geometry = self.current_page_geometry(f32::from(size.width));
        let (x, y) = self.window_to_page_world(position, geometry.column_x);
        let block = layout
            .blocks
            .iter()
            .find(|block| block.rect().contains(x, y))?;
        let text = block.body.text.as_ref()?;
        let local = point(px(x - block.x - text.x), px(y - block.y - text.y));
        let anchors = text.layout.decorations().iter().find_map(|decoration| {
            if let DecorationKind::Comment(anchors) = &decoration.kind
                && decoration.bounds.contains(&local)
            {
                Some(anchors)
            } else {
                None
            }
        })?;
        let focused = self.comment_hooks.focused.as_deref();
        let mut open = anchors.iter().filter(|(_, open)| *open);
        let first = open.next()?;
        let next = if let Some(focused) = focused {
            if first.0 == focused || open.by_ref().any(|(id, _)| id == focused) {
                open.next().unwrap_or(first)
            } else {
                first
            }
        } else {
            first
        };
        Some(next.0.clone())
    }

    pub(crate) fn press_comment(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        enabled: bool,
    ) {
        self.comment_hooks.press = (enabled && self.comment_hooks.focus.is_some())
            .then(|| self.comment_hit(position, window))
            .flatten();
    }

    pub(crate) fn release_comment(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pressed) = self.comment_hooks.press.take()
            && !self.editor.drag_moved
            && self.mode == PlaygroundMode::Page
            && self.comment_hit(position, window).as_ref() == Some(&pressed)
            && let Some(focus) = self.comment_hooks.focus.clone()
        {
            self.set_focused_comment(Some(&pressed), cx);
            focus(pressed, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        comment::inline_comments,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{AppContext as _, Application, HeadlessPlatform};
    use y_octo::{TextDeltaOp, TextInsert};

    use super::*;

    #[test]
    fn comment_selection_writes_only_on_attach_and_undo_preserves_bold() {
        let app =
            Application::with_platform(HeadlessPlatform::new(32, 32, 1.0)).run_embedded(|_| {});
        app.update(|cx| {
            let view = cx.new(PlaygroundView::new);
            view.update(cx, |view, cx| {
                let doc_id = view.page_id.clone().expect("showcase page");
                let page = view.page_mut().expect("page");
                let snapshot = page.read_page_snapshot().expect("page snapshot");
                let root = snapshot.root.as_ref().expect("root");
                let note = root
                    .children
                    .iter()
                    .find(|child| {
                        matches!(
                            child.content,
                            blocksuite_playground_doc::read::BlockContent::Note { .. }
                        )
                    })
                    .expect("showcase note");
                let id = "comment-test-anchor";
                page.add_block(
                    id,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "a😀b".into(),
                    },
                    Some(&note.id),
                    None,
                    1,
                )
                .expect("add anchor paragraph");
                page.format_text(
                    id,
                    "prop:text",
                    0,
                    4,
                    TextAttributes::from([("bold".into(), Any::True)]),
                    2,
                )
                .expect("format test paragraph");
                page.stop_capturing().expect("isolate setup");
                page.insert_text(id, "prop:text", 4, "!", 3)
                    .expect("tracked edit after setup");

                let before = page.encode_update_v1().expect("state before draft");
                let selection = CommentSelection {
                    document_id: doc_id.clone(),
                    block_id: id.into(),
                    utf16_range: 1..3,
                    quote: "😀".into(),
                    position: page
                        .capture_selection_snapshot(id, 1, id, 3)
                        .expect("draft position"),
                };
                assert_eq!(page.encode_update_v1().expect("state after draft"), before);
                assert!(
                    view.attach_comment(&selection, "thread", cx)
                        .expect("attach")
                );
                let page = view.page_mut().expect("page");
                let (rich, _) = page.read_editable_text(id).expect("anchored text");
                let inserts: Vec<_> = rich
                    .delta
                    .iter()
                    .filter_map(|operation| {
                        if let TextDeltaOp::Insert {
                            insert: TextInsert::Text(text),
                            format: Some(attrs),
                        } = operation
                        {
                            Some((
                                text.as_str(),
                                attrs.get("bold"),
                                inline_comments(attrs).collect::<Vec<_>>(),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(
                    inserts,
                    [
                        ("a", Some(&Any::True), vec![]),
                        ("😀", Some(&Any::True), vec![("thread", true)]),
                        ("b!", Some(&Any::True), vec![]),
                    ]
                );
                // Untracked attach skips the undo stack, so undo reverts the tracked "!" edit
                // while preserving both bold and the attached comment mark.
                assert!(page.undo().expect("undo").is_some());
                let (rich, _) = page.read_editable_text(id).expect("after undo");
                assert_eq!(rich.plain, "a😀b");
                assert_eq!(
                    rich.delta,
                    vec![
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("a".into()),
                            format: Some(TextAttributes::from([("bold".into(), Any::True)])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("😀".into()),
                            format: Some(TextAttributes::from([
                                ("bold".into(), Any::True),
                                (inline_comment_key("thread"), Any::True),
                            ])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("b".into()),
                            format: Some(TextAttributes::from([("bold".into(), Any::True)])),
                        },
                    ]
                );
                assert!(page.can_redo());

                for (open, expected) in [(Some(false), vec![("thread", false)]), (None, vec![])] {
                    assert!(
                        view.update_comment_mark(&doc_id, "thread", open, cx)
                            .expect("update mark")
                    );
                    let page = view.page().expect("page");
                    assert!(page.can_redo());
                    let (rich, _) = page.read_editable_text(id).expect("updated text");
                    let found: Vec<_> = rich
                        .delta
                        .iter()
                        .filter_map(|op| match op {
                            TextDeltaOp::Insert {
                                format: Some(attrs),
                                ..
                            } => Some(inline_comments(attrs).collect::<Vec<_>>()),
                            _ => None,
                        })
                        .flatten()
                        .collect();
                    assert_eq!(found, expected);
                }

                let page = view.page_mut().expect("page");
                assert!(page.redo().expect("redo").is_some());
                let (rich, _) = page.read_editable_text(id).expect("after redo");
                assert_eq!(rich.plain, "a😀b!");
            });
        });
    }
}
