//! The searchable text of a page.

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    session::PageDocSession,
};

/// The ID and the plain text of each block of `page` that has searchable text, in document
/// order.
pub fn searchable_blocks(page: &PageDocSession) -> Result<Vec<(String, String)>, String> {
    let snapshot = page
        .read_page_snapshot()
        .map_err(|error| error.to_string())?;
    Ok(snapshot
        .root
        .iter()
        .flat_map(BlockNode::walk)
        .filter_map(|block| {
            let text = match &block.content {
                BlockContent::Paragraph { text, .. }
                | BlockContent::List { text, .. }
                | BlockContent::Callout { text, .. } => text.plain.clone(),
                BlockContent::Code { text, .. } => text.clone(),
                BlockContent::Table(table) => {
                    let mut text = String::new();
                    let mut key = (String::new(), String::new());
                    for row in &table.rows {
                        key.0.clear();
                        key.0.push_str(&row.row_id);
                        for column in &table.columns {
                            key.1.clear();
                            key.1.push_str(&column.column_id);
                            if let Some(cell) = table.cells.get(&key)
                                && !cell.text.plain.trim().is_empty()
                            {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(&cell.text.plain);
                            }
                        }
                    }
                    text
                }
                _ => return None,
            };
            (!text.trim().is_empty()).then(|| (block.id.clone(), text))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::BlockSpec;

    use super::*;

    #[test]
    fn table_blocks_extract_cells_in_visual_row_major_order_and_skip_deleted_axes() {
        let mut page = PageDocSession::new("doc", 1).unwrap();
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "table",
            BlockSpec::Table {
                rows: vec![
                    vec!["r0c0".into(), "r0c1".into(), "drop-col".into()],
                    vec!["r1c0".into(), "r1c1".into(), "drop-col-2".into()],
                    vec!["drop-row".into(), " ".into(), "drop-both".into()],
                ],
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();

        let table = page.read_table_block("table").unwrap().unwrap();
        let row1 = table.rows[1].row_id.clone();
        let row2 = table.rows[2].row_id.clone();
        let col1 = table.columns[1].column_id.clone();
        let col2 = table.columns[2].column_id.clone();

        page.move_table_axis("table", true, &row1, true, 4).unwrap();
        page.move_table_axis("table", false, &col1, true, 5)
            .unwrap();
        page.delete_table_row("table", &row2, 6).unwrap();
        page.delete_table_column("table", &col2, 7).unwrap();

        assert_eq!(
            searchable_blocks(&page).unwrap(),
            vec![("table".to_owned(), "r1c1\nr1c0\nr0c1\nr0c0".to_owned())]
        );
    }
}
