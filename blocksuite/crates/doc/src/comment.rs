use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

use crate::read::{BlockContent, BlockNode};

/// The inline comment attribute recognized by the BlockSuite Web editor.
pub fn inline_comment_key(id: &str) -> String {
    format!("comment-{id}")
}

/// Read open and resolved anchors without changing the text delta.
pub fn inline_comments(attrs: &TextAttributes) -> impl Iterator<Item = (&str, bool)> {
    attrs.iter().filter_map(|(key, value)| {
        let id = key.strip_prefix("comment-").filter(|id| !id.is_empty())?;
        match value {
            Any::True => Some((id, true)),
            Any::False => Some((id, false)),
            _ => None,
        }
    })
}

/// Collect `(block_id, utf16_offset, utf16_length)` spans in `block` and its descendants
/// where inline attribute `key` exists, is not `Any::Null`, and differs from `value`.
pub fn comment_spans(block: &BlockNode, key: &str, value: &Any) -> Vec<(String, u64, u64)> {
    let mut spans = Vec::new();
    collect_comment_spans(block, key, value, &mut spans);
    spans
}

fn collect_comment_spans(
    block: &BlockNode,
    key: &str,
    value: &Any,
    spans: &mut Vec<(String, u64, u64)>,
) {
    if let BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } = &block.content {
        let mut offset = 0;
        for operation in &text.delta {
            if let TextDeltaOp::Insert { insert, format } = operation {
                let length = match insert {
                    TextInsert::Text(text) => text.encode_utf16().count(),
                    TextInsert::Embed(embed) => embed.len(),
                } as u64;
                if let Some(old) = format.as_ref().and_then(|format| format.get(key))
                    && *old != Any::Null
                    && old != value
                {
                    spans.push((block.id.clone(), offset, length));
                }
                offset += length;
            }
        }
    }
    for child in &block.children {
        collect_comment_spans(child, key, value, spans);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{
        read::RichText,
        schema::{ListType, ParagraphType},
    };

    use super::*;

    #[test]
    fn inline_comments_read_web_anchors_with_resolution() {
        let web_key = inline_comment_key("open");
        assert_eq!(web_key, "comment-open");
        let attrs = TextAttributes::from([
            (web_key, Any::True),
            ("comment-resolved".into(), Any::False),
            ("comment-".into(), Any::True),
            ("comment-invalid".into(), Any::Null),
            ("bold".into(), Any::True),
        ]);
        let mut anchors: Vec<_> = inline_comments(&attrs).collect();
        anchors.sort_unstable();
        assert_eq!(anchors, [("open", true), ("resolved", false)]);
    }

    #[test]
    fn comment_spans_skips_null_and_matching_values_across_children() {
        let key = inline_comment_key("t1");
        let node = BlockNode {
            id: "root-para".into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            props: BTreeMap::new(),
            content: BlockContent::Paragraph {
                kind: ParagraphType::Text,
                collapsed: false,
                text_align: None,
                text: RichText {
                    plain: String::new(),
                    delta: vec![
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("a".into()),
                            format: Some(TextAttributes::from([
                                (key.clone(), Any::Null),
                                ("bold".into(), Any::True),
                            ])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Embed(vec![Any::Object(Default::default())]),
                            format: Some(TextAttributes::from([(key.clone(), Any::False)])),
                        },
                        TextDeltaOp::Insert {
                            insert: TextInsert::Text("😀".into()),
                            format: Some(TextAttributes::from([(key.clone(), Any::True)])),
                        },
                    ],
                },
            },
            children: vec![BlockNode {
                id: "child-list".into(),
                flavour: "affine:list".into(),
                version: Some(1),
                props: BTreeMap::new(),
                content: BlockContent::List {
                    kind: ListType::Bulleted,
                    checked: false,
                    collapsed: false,
                    order: None,
                    numbered_index: None,
                    text_align: None,
                    text: RichText {
                        plain: "item".into(),
                        delta: vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text("item".into()),
                            format: Some(TextAttributes::from([(key.clone(), Any::True)])),
                        }],
                    },
                },
                children: Vec::new(),
            }],
        };

        let cases = [
            (
                Any::False,
                vec![
                    ("root-para".to_string(), 2_u64, 2_u64),
                    ("child-list".to_string(), 0, 4),
                ],
            ),
            (Any::True, vec![("root-para".to_string(), 1_u64, 1_u64)]),
            (
                Any::Null,
                vec![
                    ("root-para".to_string(), 1_u64, 1_u64),
                    ("root-para".to_string(), 2, 2),
                    ("child-list".to_string(), 0, 4),
                ],
            ),
        ];

        for (target, expected) in cases {
            assert_eq!(
                comment_spans(&node, &key, &target),
                expected,
                "target={target:?}"
            );
        }
    }
}
