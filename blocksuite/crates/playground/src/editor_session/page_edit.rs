use std::{cell::RefCell, collections::BTreeSet, fmt, rc::Rc};

use blocksuite_editor::directory::{EditorDocId, WorkspaceDocDirectory};
use blocksuite_playground_doc::{
    DocError, DocResult,
    session::{PageDocSession, SelectionSnapshot},
};
use ui::Context;
use y_octo::{PathSegment, SessionCommit};

use super::{DocPoint, DocumentSelection, text_content};
use crate::PlaygroundView;

/// Outcome of a committed [`PlaygroundView::edit_page`] compound edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageEdit<R> {
    pub value: R,
    pub changed_blocks: Vec<String>,
}

/// Reason [`PlaygroundView::edit_page`] rejected a compound page edit.
#[derive(Debug)]
pub enum EditRejected {
    ReadOnly,
    ActiveComposition,
    MissingPage,
    Doc(DocError),
}

impl fmt::Display for EditRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnly => f.write_str("page is read-only"),
            Self::ActiveComposition => f.write_str("input method composition is active"),
            Self::MissingPage => f.write_str("no active page"),
            Self::Doc(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for EditRejected {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Doc(err) => Some(err),
            Self::ReadOnly | Self::ActiveComposition | Self::MissingPage => None,
        }
    }
}

impl From<DocError> for EditRejected {
    fn from(err: DocError) -> Self {
        Self::Doc(err)
    }
}

fn read_root_title(page: &PageDocSession, root_id: Option<&str>) -> DocResult<String> {
    match root_id {
        Some(id) => Ok(page.read_editable_text(id)?.0.plain),
        None => Ok(page.read_page_snapshot()?.title().to_string()),
    }
}

fn changed_block_ids(commit: &SessionCommit<SelectionSnapshot>) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for change in &commit.changed {
        let Some(path) = &change.path else {
            continue;
        };
        if path.root != "blocks" {
            continue;
        }
        match path.segments.first() {
            None => ids.extend(change.keys.iter().cloned()),
            Some(PathSegment::Key(id)) => {
                ids.insert(id.clone());
            }
            Some(_) => {}
        }
    }
    ids.into_iter().collect()
}

impl PlaygroundView {
    pub(crate) fn has_active_ime_composition(&self, cx: &Context<Self>) -> bool {
        self.editor.composing()
            || self.has_inline_preedit()
            || self
                .caption_editor
                .as_ref()
                .is_some_and(|ed| ed.input.composing())
            || self
                .overlays
                .active_text_field()
                .is_some_and(crate::overlays::LinkBar::composing)
            || self
                .overlays
                .card_alias_prompt()
                .is_some_and(|(p, e)| p.active_input().composing() || e.description.composing())
            || self
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(|ed| ed.composing())
            || self
                .edgeless_link_picker_query()
                .is_some_and(|q| q.composing())
            || self.has_edgeless_label_link_composition(cx)
            || self.page_find.as_ref().is_some_and(|f| {
                f.input.read(cx).composing()
                    || f.replacement
                        .as_ref()
                        .is_some_and(|r| r.read(cx).composing())
            })
    }

    /// Run a compound structural page edit in one tracked transaction with read-only and
    /// active-composition guards, single-step undo isolation, and full view refresh.
    pub fn edit_page<R>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut PageDocSession) -> DocResult<R> + Clone,
    ) -> Result<PageEdit<R>, EditRejected> {
        if self.page_readonly {
            return Err(EditRejected::ReadOnly);
        }
        if self.has_active_ime_composition(cx) {
            return Err(EditRejected::ActiveComposition);
        }
        let page_id = self.page_id.clone().ok_or(EditRejected::MissingPage)?;
        let before_sel = self.selection_snapshot();
        let prev_reveal = self.editor.reveal;
        let now_ms = self.now_ms(cx) as u64;
        let (root_id, snapshot_title) = match self.snapshot.as_ref().and_then(|s| s.root.as_ref()) {
            Some(root) => (Some(root.id.clone()), text_content(root).map(str::to_owned)),
            None => (None, None),
        };
        let page = self
            .state
            .workspace
            .page_mut(&page_id)
            .ok_or(EditRejected::MissingPage)?;
        let previous_title = match snapshot_title {
            Some(title) => title,
            None => read_root_title(page, root_id.as_deref())?,
        };
        let dir: &mut dyn WorkspaceDocDirectory = match self.custom_doc_directory.as_deref_mut() {
            Some(custom) => custom,
            None => &mut self.default_doc_directory,
        };
        let title_check = Rc::new(RefCell::new(Some((dir, &mut self.preflight_renamed_title))));
        let output = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&output);
        let root_id_ref = root_id.as_deref();
        let commit = page
            .structural_edit(now_ms, move |page| {
                let value = edit(page)?;
                if let Some((dir, preflight_slot)) = title_check.borrow_mut().take() {
                    let next_title = read_root_title(page, root_id_ref)?;
                    if next_title != previous_title {
                        let summary = dir
                            .rename_doc_title(&EditorDocId::new(&page_id), &next_title)
                            .map_err(|err| {
                                DocError::InvalidState(format!("title update rejected: {err}"))
                            })?;
                        *preflight_slot = Some((page_id, summary.title));
                    }
                }
                *slot.borrow_mut() = Some(value);
                Ok(())
            })
            .map_err(EditRejected::Doc)?;
        let value = output.borrow_mut().take().ok_or_else(|| {
            EditRejected::Doc(DocError::InvalidState("missing edit output".into()))
        })?;
        let changed_blocks = commit.as_ref().map_or_else(Vec::new, changed_block_ids);
        if let Some(commit) = commit {
            if let Some(before) = before_sel
                && let Some(page) = self.page()
            {
                let selection = page.resolve_selection_snapshot(&before)?;
                page.set_undo_selection_snapshot(before)?;
                self.editor.selection = selection.map(|selection| DocumentSelection {
                    anchor: DocPoint::new(selection.anchor.0, selection.anchor.1),
                    focus: DocPoint::new(selection.focus.0, selection.focus.1),
                });
            }
            self.editor.last_typing = None;
            self.capture_reading_anchor();
            self.did_edit_in(Some(commit), None, None, cx);
            self.editor.reveal = prev_reveal;
            self.prune_dangling_selection(None, cx);
            self.sync_equation_target();
        }
        Ok(PageEdit {
            value,
            changed_blocks,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use blocksuite_editor::directory::{
        DirectoryError, DocQueryPage, DocQueryRequest, EditorDocId, EditorDocMode,
        EditorDocSummary, WorkspaceDocDirectory,
    };
    use blocksuite_playground_doc::{
        DocError,
        schema::{BlockSpec, ParagraphType},
    };
    use ui::EntityInputHandler as _;

    use super::*;
    use crate::{
        PlaygroundMode, PlaygroundOptions,
        overlays::{ActiveSelection, FormatAction, OverlayEvent},
        tests::{open, set_caret, type_text},
    };

    fn page_paragraph_ids(view: &PlaygroundView) -> Vec<(String, String)> {
        let snap = view.page_snapshot().unwrap();
        let note = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|n| n.flavour == "affine:note")
            .unwrap();
        note.children
            .iter()
            .map(|n| (n.id.clone(), text_content(n).unwrap_or("").to_string()))
            .collect()
    }

    #[test]
    fn edit_page_guards_readonly_and_active_ime_with_zero_writes() {
        #[derive(Clone, Copy)]
        enum GuardCase {
            ReadOnly,
            BodyComposition,
            LinkBarComposition,
            EdgelessLabelLinkComposition,
            MissingPage,
        }

        let cases = [
            ("read_only", GuardCase::ReadOnly),
            ("body_composition", GuardCase::BodyComposition),
            ("link_bar_composition", GuardCase::LinkBarComposition),
            (
                "edgeless_label_link_composition",
                GuardCase::EdgelessLabelLinkComposition,
            ),
            ("missing_page", GuardCase::MissingPage),
        ];

        for (name, case) in cases {
            let session = open(1280, 800, PlaygroundOptions::default());
            let _ = session.frame();
            let first_id = session.view(|v, _| page_paragraph_ids(v)[0].0.clone());

            match case {
                GuardCase::ReadOnly => {
                    session.view(|v, cx| v.set_page_readonly(true, cx));
                }
                GuardCase::BodyComposition => {
                    set_caret(&session, &first_id, 0);
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::LinkBarComposition => {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.dispatch_overlay(
                                    OverlayEvent::SetSelection(Some(ActiveSelection {
                                        block_id: first_id.clone(),
                                        start_utf16: 0,
                                        end_utf16: 2,
                                    })),
                                    w,
                                    cx,
                                );
                                v.dispatch_overlay(OverlayEvent::Format(FormatAction::Link), w, cx);
                                v.replace_and_mark_text_in_range(None, "ni", None, w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::EdgelessLabelLinkComposition => {
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                v.set_mode(PlaygroundMode::Edgeless, w, cx);
                            })
                            .unwrap();
                    });
                    let _ = session.frame();
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                assert!(v.edgeless_begin_inline_edit("collect", w, cx));
                                v.edgeless_label_input(w, cx, |ed| ed.select(0..2));
                                assert!(v.edgeless_format_label(FormatAction::Link, w, cx));
                                v.mark_edgeless_label_link_preedit("ni", w, cx);
                            })
                            .unwrap();
                    });
                }
                GuardCase::MissingPage => {
                    session.view(|v, _| v.page_id = None);
                }
            }

            let (rev_before, sv_before, can_undo_before) = session.view(|v, _| {
                (
                    v.doc_rev(),
                    v.page()
                        .map(|p| p.encode_state_vector_v1().unwrap())
                        .unwrap_or_default(),
                    v.page().is_some_and(|p| p.can_undo()),
                )
            });

            let result = session.view(|v, cx| {
                v.edit_page(cx, |page| {
                    page.insert_text(&first_id, "prop:text", 0, "X", 10)
                })
            });

            match case {
                GuardCase::ReadOnly => {
                    assert!(matches!(result, Err(EditRejected::ReadOnly)), "{name}")
                }
                GuardCase::BodyComposition
                | GuardCase::LinkBarComposition
                | GuardCase::EdgelessLabelLinkComposition => {
                    assert!(
                        matches!(result, Err(EditRejected::ActiveComposition)),
                        "{name}"
                    )
                }
                GuardCase::MissingPage => {
                    assert!(matches!(result, Err(EditRejected::MissingPage)), "{name}")
                }
            }

            let (rev_after, sv_after, can_undo_after) = session.view(|v, _| {
                (
                    v.doc_rev(),
                    v.page()
                        .map(|p| p.encode_state_vector_v1().unwrap())
                        .unwrap_or_default(),
                    v.page().is_some_and(|p| p.can_undo()),
                )
            });
            assert_eq!(rev_after, rev_before, "{name}: doc_rev unchanged");
            assert_eq!(sv_after, sv_before, "{name}: CRDT unchanged");
            assert_eq!(
                can_undo_after, can_undo_before,
                "{name}: undo stack unchanged"
            );
        }
    }

    #[test]
    fn edit_page_commits_single_undo_with_changed_blocks_and_rolls_back_on_error() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();

        let (note_id, first_id, first_text) = session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            let note = snap
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| n.flavour == "affine:note")
                .unwrap();
            let first = &note.children[0];
            (
                note.id.clone(),
                first.id.clone(),
                text_content(first).unwrap_or("").to_string(),
            )
        });
        let (rev0, sv0) = session.view(|v, _| {
            (
                v.doc_rev(),
                v.page().unwrap().encode_state_vector_v1().unwrap(),
            )
        });

        // Partial mutation followed by Err must write 0 bytes and 0 undo steps.
        let nid = note_id.clone();
        let fid = first_id.clone();
        let failed = session.view(|v, cx| {
            v.edit_page(cx, move |page| {
                page.insert_text(&fid, "prop:text", 0, "PARTIAL ", 10)?;
                page.add_block(
                    "tmp-block",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "tmp".into(),
                    },
                    Some(&nid),
                    None,
                    10,
                )?;
                Err::<(), _>(DocError::InvalidState("abort batch".into()))
            })
        });
        assert!(matches!(
            failed,
            Err(EditRejected::Doc(DocError::InvalidState(_)))
        ));
        session.view(|v, _| {
            assert_eq!(v.doc_rev(), rev0);
            assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
            assert!(!v.page().unwrap().can_undo());
        });

        // Successful compound edit across two blocks produces 1 commit and 1 Undo step.
        let nid = note_id.clone();
        let fid = first_id.clone();
        let edit = session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 0, "PREFIX ", 20)?;
                    page.add_block(
                        "added-p",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "added".into(),
                        },
                        Some(&nid),
                        None,
                        20,
                    )?;
                    Ok("ok-val")
                })
            })
            .unwrap();
        assert_eq!(edit.value, "ok-val");
        assert_eq!(
            edit.changed_blocks,
            vec!["added-p".to_string(), first_id.clone(), note_id.clone()]
        );

        session.view(|v, _| {
            assert_eq!(v.doc_rev(), rev0 + 1);
            let blocks = page_paragraph_ids(v);
            assert!(
                blocks
                    .iter()
                    .any(|(id, t)| id == &first_id && t == &format!("PREFIX {first_text}"))
            );
            assert!(blocks.iter().any(|(id, t)| id == "added-p" && t == "added"));

            let page = v.page_mut().unwrap();
            assert!(page.can_undo());
            assert!(page.undo().unwrap().is_some());
            assert!(!page.can_undo());
        });
        session.view(|v, cx| v.edit_document(cx, |_| {}));
        let blocks_after_undo = session.view(|v, _| page_paragraph_ids(v));
        assert!(blocks_after_undo.iter().all(|(id, _)| id != "added-p"));
        assert!(
            blocks_after_undo
                .iter()
                .any(|(id, t)| id == &first_id && t == &first_text)
        );
    }

    #[test]
    fn edit_page_preserves_reveal_restores_undo_selection_and_prunes_deleted_selection() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();
        let (note_id, first_id, second_id) = session.view(|v, _| {
            let paras = page_paragraph_ids(v);
            let snap = v.page_snapshot().unwrap();
            let note = snap
                .root
                .as_ref()
                .unwrap()
                .children
                .iter()
                .find(|n| n.flavour == "affine:note")
                .unwrap();
            (note.id.clone(), paras[0].0.clone(), paras[1].0.clone())
        });

        // 1. Editing before caret preserves `editor.reveal == false`, shifts live selection,
        //    and stores pre-edit selection on the undo stack for Cmd/Ctrl+Z restoration.
        set_caret(&session, &first_id, 4);
        session.view(|v, _| v.editor.reveal = false);
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 0, "AB", 10)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert!(!v.editor.reveal, "edit_page must preserve prev_reveal");
            let sel = v.editor.selection.as_ref().unwrap();
            assert_eq!(sel.focus.block_id, first_id);
            assert_eq!(sel.focus.offset(), 6);
            let undo = v.page_mut().unwrap().undo().unwrap().unwrap();
            let restored = v
                .page()
                .unwrap()
                .resolve_selection_snapshot(undo.selection_meta.as_ref().unwrap())
                .unwrap()
                .unwrap();
            assert_eq!(restored.anchor, (first_id.clone(), 4));
            assert_eq!(restored.focus, (first_id.clone(), 4));
        });

        // 2. Deleting the block under the current caret prunes the dangling selection cleanly.
        session.view(|v, cx| v.edit_document(cx, |_| {}));
        set_caret(&session, &second_id, 1);
        let sid = second_id.clone();
        let nid = note_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.delete_block_subtree(&nid, &sid, 20)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert!(
                v.editor.selection.is_none(),
                "deleted target block must prune editor.selection"
            );
        });

        // 3. Shortening text before the caret tracks the relative offset instead of clamping
        //    the stale offset to the new paragraph end ("Hello worl|d" -> "Hi |d" at offset 3).
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    let len = page
                        .read_editable_text(&fid)?
                        .0
                        .plain
                        .encode_utf16()
                        .count();
                    page.splice_editable_text(&fid, &[(0..len, "Hello world")], 25)?;
                    Ok(())
                })
            })
            .unwrap();
        set_caret(&session, &first_id, 10);
        let fid = first_id.clone();
        session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.splice_editable_text(&fid, &[(0..10, "Hi ")], 30)?;
                    Ok(())
                })
            })
            .unwrap();
        session.view(|v, _| {
            assert_eq!(
                v.page()
                    .unwrap()
                    .read_editable_text(&first_id)
                    .unwrap()
                    .0
                    .plain,
                "Hi d"
            );
            let sel = v.editor.selection.as_ref().unwrap();
            assert_eq!(sel.focus.block_id, first_id);
            assert_eq!(sel.focus.offset(), 3);
        });
    }

    #[test]
    fn edit_page_preflights_title_change_and_aborts_on_directory_rejection() {
        struct TitleDirectory {
            accepts: bool,
            calls: Rc<RefCell<Vec<String>>>,
        }

        impl WorkspaceDocDirectory for TitleDirectory {
            fn query_linked_docs(
                &self,
                _: &DocQueryRequest,
            ) -> Result<DocQueryPage, DirectoryError> {
                Ok(DocQueryPage::default())
            }

            fn rename_doc_title(
                &mut self,
                id: &EditorDocId,
                title: &str,
            ) -> Result<EditorDocSummary, DirectoryError> {
                self.calls.borrow_mut().push(title.to_string());
                if self.accepts {
                    Ok(EditorDocSummary {
                        id: id.clone(),
                        title: title.trim().to_string(),
                        mode: EditorDocMode::Page,
                        updated_at_ms: 0,
                    })
                } else {
                    Err(DirectoryError::Other("title rejected".into()))
                }
            }

            fn create_linked_doc(
                &mut self,
                _: &str,
                _: EditorDocMode,
                _: Option<&str>,
            ) -> Result<EditorDocSummary, DirectoryError> {
                Err(DirectoryError::Other("creation disabled".into()))
            }

            fn has_create_intent(&self, _: &str) -> bool {
                false
            }

            fn is_create_intent_linked(&self, _: &str) -> bool {
                false
            }

            fn mark_create_intent_linked(&mut self, _: &str) {}
            fn mark_doc_root_registered(&mut self, _: &EditorDocId) {}
        }

        for accepts in [false, true] {
            let session = open(1280, 800, PlaygroundOptions::default());
            let _ = session.frame();
            let calls = Rc::new(RefCell::new(Vec::new()));
            let (root_id, old_title, sv0, rev0) = session.view(|v, _cx| {
                v.set_doc_directory(Box::new(TitleDirectory {
                    accepts,
                    calls: Rc::clone(&calls),
                }));
                let snap = v.page_snapshot().unwrap();
                (
                    snap.root.as_ref().unwrap().id.clone(),
                    snap.title().to_string(),
                    v.page().unwrap().encode_state_vector_v1().unwrap(),
                    v.doc_rev(),
                )
            });

            let rid = root_id.clone();
            let old_len = old_title.encode_utf16().count() as u64;
            let res = session.view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.remove_text(&rid, "prop:title", 0, old_len, 10)?;
                    page.insert_text(&rid, "prop:title", 0, "  Updated Title  ", 10)?;
                    Ok(())
                })
            });

            assert_eq!(calls.borrow().as_slice(), ["  Updated Title  "]);
            if accepts {
                let edit = res.expect("accepted title edit must commit");
                assert_eq!(edit.changed_blocks, vec![root_id.clone()]);
                session.view(|v, _| {
                    let page_id = v.active_doc_id().unwrap().to_string();
                    assert_eq!(
                        v.page_titles.get(&page_id).map(String::as_str),
                        Some("Updated Title")
                    );
                    assert_eq!(v.doc_rev(), rev0 + 1);
                });
            } else {
                assert!(matches!(
                    res,
                    Err(EditRejected::Doc(DocError::InvalidState(_)))
                ));
                session.view(|v, _| {
                    assert_eq!(v.page().unwrap().encode_state_vector_v1().unwrap(), sv0);
                    assert_eq!(v.page_snapshot().unwrap().title(), old_title);
                    assert!(!v.page().unwrap().can_undo());
                    assert_eq!(v.doc_rev(), rev0);
                });
            }
        }
    }

    #[test]
    fn edit_page_never_coalesces_with_typing_within_500ms_window() {
        let session = open(1280, 800, PlaygroundOptions::default());
        let _ = session.frame();
        let (first_id, initial) = session.view(|v, _| page_paragraph_ids(v)[0].clone());

        set_caret(&session, &first_id, 0);
        session.advance_clock(Duration::from_millis(100));
        type_text(&session, "A");

        session.advance_clock(Duration::from_millis(100));
        let fid = first_id.clone();
        let res = session
            .view(|v, cx| {
                v.edit_page(cx, move |page| {
                    page.insert_text(&fid, "prop:text", 1, "B", 200)?;
                    Ok(())
                })
            })
            .unwrap();
        assert_eq!(res.changed_blocks, vec![first_id.clone()]);

        session.advance_clock(Duration::from_millis(100));
        type_text(&session, "C");

        assert_eq!(
            session.view(|v, _| page_paragraph_ids(v)[0].1.clone()),
            format!("ABC{initial}")
        );

        // Three distinct undo steps even though all three edits happened inside 300ms (< 500ms).
        session.view(|v, _| {
            let page = v.page_mut().unwrap();
            assert!(page.undo().unwrap().is_some());
            assert_eq!(
                page.read_editable_text(&first_id).unwrap().0.plain,
                format!("AB{initial}")
            );
            assert!(page.undo().unwrap().is_some());
            assert_eq!(
                page.read_editable_text(&first_id).unwrap().0.plain,
                format!("A{initial}")
            );
            assert!(page.undo().unwrap().is_some());
            assert_eq!(page.read_editable_text(&first_id).unwrap().0.plain, initial);
            assert!(!page.can_undo());
        });
    }
}
