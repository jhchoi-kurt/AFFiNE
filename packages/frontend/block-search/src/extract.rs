//! The searchable text of a page.

use std::collections::HashSet;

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
                    let rows: HashSet<_> = table.rows.iter().map(|row| &row.row_id).collect();
                    let columns: HashSet<_> = table
                        .columns
                        .iter()
                        .map(|column| &column.column_id)
                        .collect();
                    table
                        .cells
                        .iter()
                        .filter(|((row, column), _)| rows.contains(row) && columns.contains(column))
                        .map(|(_, cell)| cell.text.plain.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                _ => return None,
            };
            (!text.trim().is_empty()).then(|| (block.id.clone(), text))
        })
        .collect())
}
