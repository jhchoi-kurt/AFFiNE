use y_octo::{Any, TextAttributes};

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

#[cfg(test)]
mod tests {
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
}
