//! Fixed-width presentation. dBASE output is columnar; keep it deterministic.

use crate::wire::TableDef;
use std::fmt::Write as _;

/// Render a table with two spaces between columns; trailing spaces are trimmed.
pub fn format_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    format_result(headers, rows, true)
}

/// Like [`format_table`], but `heading=false` omits the header line.
pub fn format_result(headers: &[&str], rows: &[Vec<String>], heading: bool) -> String {
    if headers.is_empty() && rows.is_empty() {
        return String::new();
    }

    let mut widths: Vec<usize> = headers
        .iter()
        .map(|header| header.chars().count())
        .collect();
    for row in rows {
        if widths.len() < row.len() {
            widths.resize(row.len(), 0);
        }
        for (index, cell) in row.iter().enumerate() {
            widths[index] = widths[index].max(cell.chars().count());
        }
    }

    let mut out = String::new();
    if heading && !headers.is_empty() {
        let header_cells: Vec<String> = headers.iter().map(|header| header.to_string()).collect();
        out.push_str(&render_row(&header_cells, &widths));
        out.push('\n');
    }
    for row in rows {
        out.push_str(&render_row(row, &widths));
        out.push('\n');
    }
    out
}

fn render_row(cells: &[String], widths: &[usize]) -> String {
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        line.push_str(cell);
        if let Some(width) = widths.get(index) {
            for _ in cell.chars().count()..*width {
                line.push(' ');
            }
        }
    }
    line.trim_end().to_string()
}

pub fn format_tables(tables: &[String]) -> String {
    if tables.is_empty() {
        return "(no tables)\n".to_string();
    }
    let rows: Vec<Vec<String>> = tables.iter().map(|table| vec![table.clone()]).collect();
    format_table(&["Table"], &rows)
}

pub fn format_structure(def: &TableDef) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Structure of {}", def.table);

    let headers = ["Field", "Type", "Length", "Dec", "Role"];
    let rows: Vec<Vec<String>> = def
        .fields
        .iter()
        .map(|field| {
            vec![
                field.name.clone(),
                field.field_type.dbase_letter().to_string(),
                field.length.to_string(),
                if field.decimals > 0 {
                    field.decimals.to_string()
                } else {
                    String::new()
                },
                field.role.label().to_string(),
            ]
        })
        .collect();

    out.push_str(&format_table(&headers, &rows));
    out.push_str("Indexes:\n");
    if def.indexes.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for index in &def.indexes {
            let suffix = match (index.unique, index.descending) {
                (true, true) => " (unique, descending)",
                (true, false) => " (unique)",
                (false, true) => " (descending)",
                (false, false) => "",
            };
            let _ = writeln!(out, "  {} on {}{}", index.name, index.field, suffix);
        }
    }
    let _ = writeln!(out, "Rows: {}", def.row_count);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MockStore;
    use crate::store::TableStore;

    #[test]
    fn table_columns_align_and_trim() {
        let output = format_table(
            &["Name", "Value"],
            &[vec!["a".to_string(), "12".to_string()]],
        );
        assert_eq!(output, "Name  Value\na     12\n");
    }

    #[test]
    fn heading_can_be_omitted() {
        let output = format_result(&["Name"], &[vec!["a".to_string()]], false);
        assert_eq!(output, "a\n");
    }

    #[test]
    fn empty_table_list_is_explicit() {
        assert_eq!(format_tables(&[]), "(no tables)\n");
    }

    #[test]
    fn structure_lists_fields_and_indexes() {
        let store = MockStore::demo();
        let def = store.describe("CUSTOMERS").expect("describe");
        let output = format_structure(&def);
        assert!(output.contains("Structure of CUSTOMERS"));
        assert!(output.contains("BALANCE"));
        assert!(output.contains("CUSTOMERS_CITY on CITY"));
        assert!(output.contains("Rows: 3"));
    }
}
