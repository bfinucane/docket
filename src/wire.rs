//! Wire DTOs for the record-table surface (handoff 032).
//!
//! These are Docket's own types. The engine's internal types are not imported;
//! the contract is the boundary.

use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Character,
    Numeric,
    Date,
    Logical,
    Memo,
}

impl FieldType {
    pub fn dbase_letter(self) -> char {
        match self {
            FieldType::Character => 'C',
            FieldType::Numeric => 'N',
            FieldType::Date => 'D',
            FieldType::Logical => 'L',
            FieldType::Memo => 'M',
        }
    }

    pub fn from_dbase_letter(letter: char) -> Option<Self> {
        match letter.to_ascii_uppercase() {
            'C' => Some(FieldType::Character),
            'N' => Some(FieldType::Numeric),
            'D' => Some(FieldType::Date),
            'L' => Some(FieldType::Logical),
            'M' => Some(FieldType::Memo),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldRole {
    Key,
    Measure,
    Attribute,
}

impl FieldRole {
    pub fn label(self) -> &'static str {
        match self {
            FieldRole::Key => "key",
            FieldRole::Measure => "measure",
            FieldRole::Attribute => "attribute",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "key" => Some(FieldRole::Key),
            "measure" => Some(FieldRole::Measure),
            "attribute" => Some(FieldRole::Attribute),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    pub length: u32,
    pub decimals: u32,
    pub role: FieldRole,
}

impl FieldDef {
    pub fn new(
        name: &str,
        field_type: FieldType,
        length: u32,
        decimals: u32,
        role: FieldRole,
    ) -> Self {
        Self {
            name: name.to_string(),
            field_type,
            length,
            decimals,
            role,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDef {
    pub name: String,
    pub field: String,
    pub unique: bool,
    pub descending: bool,
}

impl IndexDef {
    pub fn new(name: &str, field: &str, unique: bool) -> Self {
        Self {
            name: name.to_string(),
            field: field.to_string(),
            unique,
            descending: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDef {
    pub table: String,
    pub key: String,
    pub fields: Vec<FieldDef>,
    pub indexes: Vec<IndexDef>,
    pub row_count: u64,
    pub deleted_count: u64,
}

impl TableDef {
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields
            .iter()
            .find(|field| field.name.eq_ignore_ascii_case(name))
    }

    pub fn column_names(&self) -> Vec<String> {
        self.fields.iter().map(|field| field.name.clone()).collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Char(String),
    Num(f64),
    Date(String),
    Logical(bool),
    Blank,
}

impl Value {
    pub fn text(&self) -> String {
        match self {
            Value::Char(text) => text.clone(),
            Value::Num(number) => format_number(*number),
            Value::Date(date) => date.clone(),
            Value::Logical(flag) => {
                if *flag {
                    "T".to_string()
                } else {
                    "F".to_string()
                }
            }
            Value::Blank => String::new(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text())
    }
}

pub fn format_number(number: f64) -> String {
    if !number.is_finite() {
        return number.to_string();
    }
    if number.fract() == 0.0 && number.abs() < 1e15 {
        return format!("{}", number as i64);
    }
    let mut text = format!("{}", number);
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub deleted: bool,
    pub values: BTreeMap<String, Value>,
}

impl Row {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            deleted: false,
            values: BTreeMap::new(),
        }
    }

    pub fn with(mut self, name: &str, value: Value) -> Self {
        self.values.insert(name.to_string(), value);
        self
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(name).or_else(|| {
            self.values
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value)
        })
    }

    pub fn text(&self, name: &str) -> String {
        self.get(name).map(Value::text).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub rows: Vec<Row>,
    pub columns: Vec<String>,
    pub next: Option<String>,
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_type_letters_round_trip() {
        for letter in ['C', 'N', 'D', 'L', 'M'] {
            let field_type = FieldType::from_dbase_letter(letter).expect("letter");
            assert_eq!(field_type.dbase_letter(), letter);
        }
    }

    #[test]
    fn numbers_render_without_noise() {
        assert_eq!(format_number(120.5), "120.5");
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(1.50), "1.5");
    }

    #[test]
    fn row_lookup_is_case_insensitive() {
        let row = Row::new("1").with("NAME", Value::Char("Smith".into()));
        assert_eq!(row.text("name"), "Smith");
        assert_eq!(row.text("missing"), "");
    }
}
