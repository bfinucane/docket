//! In-memory store for the M0 scaffold and the transcript tests.
//!
//! It is deliberately small: enough to exercise `.tables`, `.structure`, scans,
//! seeks, appends and merges. The real semantics arrive with M1.

use crate::error::{DocketError, Result};
use crate::store::{RowValues, TableStore};
use crate::wire::{FieldDef, FieldRole, FieldType, IndexDef, Page, Row, TableDef, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
struct MockTable {
    def: TableDef,
    rows: Vec<Row>,
    deleted: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MockStore {
    tables: BTreeMap<String, MockTable>,
}

impl MockStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn demo() -> Self {
        let mut store = Self::new();
        store.add_customers();
        store.add_orders();
        store
    }

    fn add_customers(&mut self) {
        let def = TableDef {
            table: "CUSTOMERS".to_string(),
            key: "ROWID".to_string(),
            fields: vec![
                FieldDef::new("ROWID", FieldType::Character, 10, 0, FieldRole::Key),
                FieldDef::new("CUSTNO", FieldType::Character, 6, 0, FieldRole::Attribute),
                FieldDef::new("NAME", FieldType::Character, 20, 0, FieldRole::Attribute),
                FieldDef::new("CITY", FieldType::Character, 15, 0, FieldRole::Attribute),
                FieldDef::new("BALANCE", FieldType::Numeric, 10, 2, FieldRole::Measure),
            ],
            indexes: vec![
                IndexDef::new("CUSTOMERS_ID", "ROWID", true),
                IndexDef::new("CUSTOMERS_CITY", "CITY", false),
            ],
            row_count: 0,
            deleted_count: 0,
        };

        let rows = vec![
            Row::new("1")
                .with("ROWID", Value::Char("1".to_string()))
                .with("CUSTNO", Value::Char("1001".to_string()))
                .with("NAME", Value::Char("Smith".to_string()))
                .with("CITY", Value::Char("Berlin".to_string()))
                .with("BALANCE", Value::Num(120.50)),
            Row::new("2")
                .with("ROWID", Value::Char("2".to_string()))
                .with("CUSTNO", Value::Char("1002".to_string()))
                .with("NAME", Value::Char("Jones".to_string()))
                .with("CITY", Value::Char("Munich".to_string()))
                .with("BALANCE", Value::Num(0.0)),
            Row::new("3")
                .with("ROWID", Value::Char("3".to_string()))
                .with("CUSTNO", Value::Char("1003".to_string()))
                .with("NAME", Value::Char("Adams".to_string()))
                .with("CITY", Value::Char("Berlin".to_string())),
        ];

        self.add(def, rows);
    }

    fn add_orders(&mut self) {
        let def = TableDef {
            table: "ORDERS".to_string(),
            key: "ROWID".to_string(),
            fields: vec![
                FieldDef::new("ROWID", FieldType::Character, 10, 0, FieldRole::Key),
                FieldDef::new("CUSTNO", FieldType::Character, 6, 0, FieldRole::Attribute),
                FieldDef::new("AMOUNT", FieldType::Numeric, 10, 2, FieldRole::Measure),
                FieldDef::new("QTY", FieldType::Numeric, 6, 0, FieldRole::Measure),
            ],
            indexes: vec![
                IndexDef::new("ORDERS_ID", "ROWID", true),
                IndexDef::new("ORDERS_CUSTNO", "CUSTNO", false),
            ],
            row_count: 0,
            deleted_count: 0,
        };

        let rows = vec![
            Row::new("1")
                .with("ROWID", Value::Char("1".to_string()))
                .with("CUSTNO", Value::Char("1001".to_string()))
                .with("AMOUNT", Value::Num(50.0))
                .with("QTY", Value::Num(2.0)),
            Row::new("2")
                .with("ROWID", Value::Char("2".to_string()))
                .with("CUSTNO", Value::Char("1002".to_string()))
                .with("AMOUNT", Value::Num(25.0))
                .with("QTY", Value::Num(1.0)),
            Row::new("3")
                .with("ROWID", Value::Char("3".to_string()))
                .with("CUSTNO", Value::Char("1001".to_string()))
                .with("AMOUNT", Value::Num(75.0))
                .with("QTY", Value::Num(3.0)),
        ];

        self.add(def, rows);
    }

    fn add(&mut self, def: TableDef, rows: Vec<Row>) {
        let mut table = MockTable {
            def,
            rows,
            deleted: BTreeSet::new(),
        };
        refresh_counts(&mut table);
        let key = table.def.table.to_ascii_uppercase();
        self.tables.insert(key, table);
    }

    fn table(&self, name: &str) -> Result<&MockTable> {
        self.tables
            .get(&name.to_ascii_uppercase())
            .ok_or_else(|| DocketError::new("not_found", format!("File does not exist: {}", name)))
    }

    fn table_mut(&mut self, name: &str) -> Result<&mut MockTable> {
        self.tables
            .get_mut(&name.to_ascii_uppercase())
            .ok_or_else(|| DocketError::new("not_found", format!("File does not exist: {}", name)))
    }
}

fn refresh_counts(table: &mut MockTable) {
    table.def.row_count = table.rows.len() as u64;
    table.def.deleted_count = table.deleted.len() as u64;
}

fn compare_text(left: &str, right: &str) -> Ordering {
    match (left.parse::<f64>(), right.parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        _ => left.cmp(right),
    }
}

fn next_key(table: &MockTable) -> String {
    let max = table
        .rows
        .iter()
        .filter_map(|row| row.key.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    (max + 1).to_string()
}

fn order_field(table: &MockTable, order: &str) -> Result<String> {
    if order.is_empty() || order.eq_ignore_ascii_case(&table.def.key) {
        return Ok(table.def.key.clone());
    }
    if let Some(index) = table
        .def
        .indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(order))
    {
        return Ok(index.field.clone());
    }
    if table.def.field(order).is_some() {
        return Ok(order.to_string());
    }
    Err(DocketError::new(
        "invalid_argument",
        format!("Order is not set: {}", order),
    ))
}

impl TableStore for MockStore {
    fn list_tables(&self) -> Result<Vec<String>> {
        Ok(self
            .tables
            .values()
            .map(|table| table.def.table.clone())
            .collect())
    }

    fn describe(&self, table: &str) -> Result<TableDef> {
        let table = self.table(table)?;
        let mut def = table.def.clone();
        def.row_count = table.rows.len() as u64;
        def.deleted_count = table.deleted.len() as u64;
        Ok(def)
    }

    fn scan(
        &self,
        table: &str,
        order: &str,
        after: Option<&str>,
        limit: usize,
        include_deleted: bool,
    ) -> Result<Page> {
        let table = self.table(table)?;
        let field = order_field(table, order)?;
        let field_is_key = field.eq_ignore_ascii_case(&table.def.key);

        let mut rows: Vec<Row> = table
            .rows
            .iter()
            .filter(|row| include_deleted || !table.deleted.contains(&row.key))
            .cloned()
            .collect();
        for row in &mut rows {
            row.deleted = table.deleted.contains(&row.key);
        }

        rows.sort_by(|left, right| {
            let left_value = if field_is_key {
                left.key.clone()
            } else {
                left.text(&field)
            };
            let right_value = if field_is_key {
                right.key.clone()
            } else {
                right.text(&field)
            };
            compare_text(&left_value, &right_value)
                .then_with(|| compare_text(&left.key, &right.key))
        });

        if let Some(after) = after {
            if let Some(position) = rows.iter().position(|row| row.key == after) {
                rows.drain(0..=position);
            }
        }

        let total = rows.len();
        let take = if limit == 0 { total } else { limit.min(total) };
        let truncated = take < total;
        let rows: Vec<Row> = rows.into_iter().take(take).collect();
        let next = if truncated {
            rows.last().map(|row| row.key.clone())
        } else {
            None
        };

        Ok(Page {
            rows,
            columns: table.def.column_names(),
            next,
            truncated,
        })
    }

    fn seek_after(
        &self,
        table: &str,
        index: &str,
        value: &Value,
        after: Option<&str>,
    ) -> Result<Option<(Row, Option<String>)>> {
        let table = self.table(table)?;
        let field = order_field(table, index)?;
        let field_is_key = field.eq_ignore_ascii_case(&table.def.key);
        let wanted = value.text();

        let mut rows: Vec<&Row> = table
            .rows
            .iter()
            .filter(|row| {
                let row_value = if field_is_key {
                    row.key.clone()
                } else {
                    row.text(&field)
                };
                row_value == wanted
            })
            .collect();
        rows.sort_by(|left, right| {
            let left_value = if field_is_key {
                left.key.clone()
            } else {
                left.text(&field)
            };
            let right_value = if field_is_key {
                right.key.clone()
            } else {
                right.text(&field)
            };
            compare_text(&left_value, &right_value)
                .then_with(|| compare_text(&left.key, &right.key))
        });

        if let Some(after) = after {
            if let Some(position) = rows.iter().position(|row| row.key == after) {
                rows.drain(0..=position);
            }
        }

        let Some(first) = rows.first() else {
            return Ok(None);
        };
        let next = rows.get(1).map(|row| row.key.clone());
        Ok(Some(((*first).clone(), next)))
    }

    fn append(&mut self, table: &str, values: &RowValues) -> Result<String> {
        let table = self.table_mut(table)?;
        let key_field = table.def.key.clone();

        let supplied = values
            .get(&key_field)
            .or_else(|| {
                values
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(&key_field))
                    .map(|(_, value)| value)
            })
            .cloned();

        let key = match supplied {
            Some(Value::Char(text)) if !text.is_empty() => text,
            Some(Value::Num(number)) => crate::wire::format_number(number),
            Some(Value::Blank) | None => next_key(table),
            Some(_) => next_key(table),
        };

        if table.rows.iter().any(|row| row.key == key) {
            return Err(DocketError::new(
                "duplicate_key",
                format!("Duplicate key: {}", key),
            ));
        }

        let mut row = Row::new(key.clone());
        for (name, value) in values {
            if table.def.field(name).is_none() {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Variable not found: {}", name),
                ));
            }
            row.values.insert(name.clone(), value.clone());
        }
        if !row
            .values
            .keys()
            .any(|name| name.eq_ignore_ascii_case(&key_field))
        {
            row.values.insert(key_field, Value::Char(key.clone()));
        }

        table.rows.push(row);
        refresh_counts(table);
        Ok(key)
    }

    fn merge(&mut self, table: &str, key: &str, values: &RowValues) -> Result<()> {
        let table = self.table_mut(table)?;
        let key_field = table.def.key.clone();
        let Some(position) = table.rows.iter().position(|row| row.key == key) else {
            return Err(DocketError::new(
                "not_found",
                format!("Record is out of range: {}", key),
            ));
        };

        for (name, value) in values {
            if name.eq_ignore_ascii_case(&key_field) {
                return Err(DocketError::new(
                    "invalid_argument",
                    "Cannot change the row key.",
                ));
            }
            if table.def.field(name).is_none() {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Variable not found: {}", name),
                ));
            }
            table.rows[position]
                .values
                .insert(name.clone(), value.clone());
        }
        refresh_counts(table);
        Ok(())
    }

    fn delete_row(&mut self, table: &str, key: &str) -> Result<()> {
        let table = self.table_mut(table)?;
        if !table.rows.iter().any(|row| row.key == key) {
            return Err(DocketError::new(
                "not_found",
                format!("Record is out of range: {}", key),
            ));
        }
        table.deleted.insert(key.to_string());
        refresh_counts(table);
        Ok(())
    }

    fn recall_row(&mut self, table: &str, key: &str) -> Result<()> {
        let table = self.table_mut(table)?;
        if !table.rows.iter().any(|row| row.key == key) {
            return Err(DocketError::new(
                "not_found",
                format!("Record is out of range: {}", key),
            ));
        }
        table.deleted.remove(key);
        refresh_counts(table);
        Ok(())
    }

    fn create_index(&mut self, table: &str, name: &str, field: &str) -> Result<()> {
        let table = self.table_mut(table)?;
        if table.def.field(field).is_none() {
            return Err(DocketError::new(
                "invalid_argument",
                format!("Variable not found: {}", field),
            ));
        }
        if table
            .def
            .indexes
            .iter()
            .any(|index| index.name.eq_ignore_ascii_case(name))
        {
            return Err(DocketError::new(
                "invalid_argument",
                format!("Index already exists: {}", name),
            ));
        }
        table.def.indexes.push(IndexDef::new(name, field, false));
        Ok(())
    }

    fn drop_index(&mut self, table: &str, name: &str) -> Result<()> {
        let table = self.table_mut(table)?;
        let Some(position) = table
            .def
            .indexes
            .iter()
            .position(|index| index.name.eq_ignore_ascii_case(name))
        else {
            return Err(DocketError::new(
                "not_found",
                format!("Index not found: {}", name),
            ));
        };
        table.def.indexes.remove(position);
        Ok(())
    }

    fn fork(&self) -> Box<dyn TableStore> {
        Box::new(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_lists_both_tables() {
        let store = MockStore::demo();
        assert_eq!(
            store.list_tables().expect("tables"),
            vec!["CUSTOMERS".to_string(), "ORDERS".to_string()]
        );
    }

    #[test]
    fn scan_uses_key_order_and_limit() {
        let store = MockStore::demo();
        let page = store.scan("CUSTOMERS", "", None, 2, true).expect("scan");
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.rows[0].key, "1");
        assert!(page.truncated);
        assert_eq!(page.next.as_deref(), Some("2"));
    }

    #[test]
    fn seek_by_city() {
        let store = MockStore::demo();
        let row = store
            .seek(
                "CUSTOMERS",
                "CUSTOMERS_CITY",
                &Value::Char("Berlin".to_string()),
            )
            .expect("seek")
            .expect("row");
        assert_eq!(row.text("NAME"), "Smith");
    }

    #[test]
    fn append_allocates_the_next_key() {
        let mut store = MockStore::demo();
        let key = store
            .append(
                "CUSTOMERS",
                &BTreeMap::from([("NAME".to_string(), Value::Char("Brown".to_string()))]),
            )
            .expect("append");
        assert_eq!(key, "4");
        assert_eq!(store.describe("CUSTOMERS").expect("describe").row_count, 4);
    }
}
