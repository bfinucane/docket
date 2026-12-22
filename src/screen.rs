//! A 50x80 text screen for `@ SAY` / `@ GET` / `READ`.
//!
//! `@` lines build a screen; `READ` activates all pending GET fields together.
//! The web gateway turns `FormRequest` into a positioned form pane; the CLI
//! falls back to line prompts until the ANSI screen renderer is added.

use crate::error::{DocketError, Result};
use crate::lang::exec;
use crate::lang::parser;
use crate::session::Session;
use crate::wire::Value;
use serde::Serialize;
use std::cell::RefCell;
use std::io::{self, Write};

pub const ROWS: usize = 50;
pub const COLS: usize = 80;

#[derive(Debug, Clone, Serialize)]
pub struct FormField {
    pub row: usize,
    pub col: usize,
    pub var: String,
    pub value: String,
    pub width: usize,
    pub picture: Option<String>,
    pub range: Option<(f64, f64)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FormRequest {
    pub rows: Vec<String>,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone)]
pub struct Screen {
    cells: Vec<Vec<char>>,
    fields: Vec<FormField>,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            cells: vec![vec![' '; COLS]; ROWS],
            fields: Vec::new(),
        }
    }
}

impl Screen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        for row in &mut self.cells {
            row.fill(' ');
        }
        self.fields.clear();
    }

    fn put(&mut self, row: usize, col: usize, text: &str) {
        if row >= ROWS || col >= COLS {
            return;
        }
        for (offset, ch) in text.chars().enumerate() {
            let column = col + offset;
            if column >= COLS {
                break;
            }
            self.cells[row][column] = ch;
        }
    }

    fn put_field(&mut self, row: usize, col: usize, width: usize, text: &str) {
        if row >= ROWS {
            return;
        }
        let chars: Vec<char> = text.chars().collect();
        for offset in 0..width {
            let column = col + offset;
            if column >= COLS {
                break;
            }
            self.cells[row][column] = chars.get(offset).copied().unwrap_or(' ');
        }
    }

    fn draw_box(&mut self, row1: usize, col1: usize, row2: usize, col2: usize, double: bool) {
        if row1 >= ROWS
            || col1 >= COLS
            || row2 >= ROWS
            || col2 >= COLS
            || row1 > row2
            || col1 > col2
        {
            return;
        }
        let (horizontal, vertical) = if double { ('=', '#') } else { ('-', '|') };
        for col in col1..=col2 {
            self.cells[row1][col] = horizontal;
            self.cells[row2][col] = horizontal;
        }
        for row in row1..=row2 {
            self.cells[row][col1] = vertical;
            self.cells[row][col2] = vertical;
        }
        self.cells[row1][col1] = '+';
        self.cells[row1][col2] = '+';
        self.cells[row2][col1] = '+';
        self.cells[row2][col2] = '+';
    }

    fn rows(&self) -> Vec<String> {
        self.cells
            .iter()
            .map(|row| row.iter().collect::<String>().trim_end().to_string())
            .collect()
    }

    fn form(&self) -> FormRequest {
        FormRequest {
            rows: self.rows(),
            fields: self.fields.clone(),
        }
    }
}

type FormHook = Box<dyn Fn(&FormRequest) -> Result<Vec<(String, String)>>>;

thread_local! {
    static FORM_HOOK: RefCell<Option<FormHook>> = const { RefCell::new(None) };
}

/// Run `f` with the web form provider installed (thread-local).
pub fn with_form_hook<T>(hook: FormHook, f: impl FnOnce() -> T) -> T {
    FORM_HOOK.with(|cell| *cell.borrow_mut() = Some(hook));
    let result = f();
    FORM_HOOK.with(|cell| *cell.borrow_mut() = None);
    result
}

/// Handles an `@` line or `READ`; returns false for every other command.
pub fn handle_line(session: &mut Session, line: &str) -> Result<bool> {
    let trimmed = line.trim();
    if trimmed.starts_with('@') {
        screen_line(session, trimmed)?;
        return Ok(true);
    }
    if trimmed.eq_ignore_ascii_case("READ") {
        read(session)?;
        return Ok(true);
    }
    Ok(false)
}

fn screen_line(session: &mut Session, line: &str) -> Result<()> {
    let rest = line[1..].trim();
    let (row, col, rest) = parse_coords(session, rest, &["TO", "SAY", "GET"])?;

    if starts_with_word(rest, "TO") {
        let after = rest[2..].trim();
        let (row2, col2, tail) = parse_coords(session, after, &["DOUBLE"])?;
        let double = tail.trim().eq_ignore_ascii_case("DOUBLE");
        session.screen.draw_box(row, col, row2, col2, double);
        return Ok(());
    }

    let (label, field_part) = if starts_with_word(rest, "SAY") {
        let after = rest[3..].trim_start();
        match find_word(after, "GET") {
            Some(at) => (
                eval_text(session, after[..at].trim())?,
                Some(after[at + 3..].trim()),
            ),
            None => (eval_text(session, after)?, None),
        }
    } else if starts_with_word(rest, "GET") {
        (String::new(), Some(rest[3..].trim()))
    } else if rest.is_empty() {
        (String::new(), None)
    } else {
        return Err(DocketError::new(
            "invalid_argument",
            "@ expects SAY, GET or TO.",
        ));
    };

    if !label.is_empty() {
        session.screen.put(row, col, &label);
    }
    let Some(field_part) = field_part else {
        return Ok(());
    };
    if field_part.is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            "GET needs a variable.",
        ));
    }

    let (var, tail) = take_word(field_part)
        .ok_or_else(|| DocketError::new("invalid_argument", "GET needs a variable."))?;
    let picture = clause_text(session, tail, "PICTURE", "RANGE")?;
    let range = parse_range(tail)?;
    let value = session
        .vars
        .get(&var)
        .map(|value| value.text())
        .unwrap_or_default();
    let width = match picture.as_deref() {
        Some(picture)
            if !picture.is_empty()
                && picture
                    .chars()
                    .all(|ch| ch == '9' || ch == '.' || ch == '-') =>
        {
            picture.chars().count().max(1)
        }
        _ => value.chars().count().max(10),
    };
    let field_col = col + label.chars().count();
    session.screen.fields.push(FormField {
        row,
        col: field_col,
        var,
        value,
        width,
        picture,
        range,
    });
    Ok(())
}

fn eval_text(session: &mut Session, text: &str) -> Result<String> {
    let expr = parser::parse_expression(text)?;
    Ok(exec::eval_expr(session, &expr)?.text())
}

fn clause_text(
    session: &mut Session,
    tail: &str,
    start: &str,
    end: &str,
) -> Result<Option<String>> {
    let Some(at) = find_word(tail, start) else {
        return Ok(None);
    };
    let after = tail[at + start.len()..].trim_start();
    let expression = match find_word(after, end) {
        Some(end_at) => after[..end_at].trim(),
        None => after.trim(),
    };
    Ok(Some(eval_text(session, expression)?))
}

fn parse_range(tail: &str) -> Result<Option<(f64, f64)>> {
    let Some(at) = find_word(tail, "RANGE") else {
        return Ok(None);
    };
    let after = tail[at + 5..].trim();
    let Some((left, right)) = after.split_once(',') else {
        return Err(DocketError::new(
            "invalid_argument",
            "RANGE expects two numbers.",
        ));
    };
    let min = left
        .trim()
        .parse::<f64>()
        .map_err(|_| DocketError::new("invalid_argument", "RANGE expects two numbers."))?;
    let max = right
        .split_whitespace()
        .next()
        .unwrap_or("")
        .parse::<f64>()
        .map_err(|_| DocketError::new("invalid_argument", "RANGE expects two numbers."))?;
    Ok(Some((min, max)))
}

fn read(session: &mut Session) -> Result<()> {
    if session.screen.fields.is_empty() {
        return Ok(());
    }
    let fields = session.screen.fields.clone();
    let form = session.screen.form();
    let hooked = FORM_HOOK.with(|cell| {
        let borrow = cell.borrow();
        borrow.as_ref().map(|hook| hook(&form))
    });
    let answers = match hooked {
        Some(result) => result?,
        None => prompt_in_terminal(&fields)?,
    };
    for (var, raw) in answers {
        let Some(field) = fields
            .iter()
            .find(|field| field.var.eq_ignore_ascii_case(&var))
        else {
            continue;
        };
        let mut text = raw;
        if let Some(picture) = &field.picture {
            if picture.contains('!') {
                text = text.to_ascii_uppercase();
            }
        }
        // Keep what was entered visible on the 50x80 screen. The field list is
        // cleared, so these values are read-only text while the next READ runs.
        session
            .screen
            .put_field(field.row, field.col, field.width, &text);
        let numeric = session
            .vars
            .get(&field.var)
            .map(|value| matches!(value, Value::Num(_)))
            .unwrap_or(false);
        let value = if numeric {
            let number = text.trim().parse::<f64>().map_err(|_| {
                DocketError::new(
                    "invalid_argument",
                    format!("{} expects a number, got '{}'.", field.var, text),
                )
            })?;
            if let Some((min, max)) = field.range {
                if number < min || number > max {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("{} must be between {} and {}.", field.var, min, max),
                    ));
                }
            }
            Value::Num(number)
        } else {
            Value::Char(text)
        };
        session.vars.insert(field.var.clone(), value);
    }
    session.screen.fields.clear();
    Ok(())
}

fn prompt_in_terminal(fields: &[FormField]) -> Result<Vec<(String, String)>> {
    let mut answers = Vec::new();
    for field in fields {
        print!("{}: ", field.var);
        io::stdout()
            .flush()
            .map_err(|error| DocketError::new("io", error.to_string()))?;
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|error| DocketError::new("io", error.to_string()))?;
        answers.push((
            field.var.clone(),
            line.trim_end_matches(['\r', '\n']).to_string(),
        ));
    }
    Ok(answers)
}

fn starts_with_word(text: &str, word: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.len() >= word.len()
        && trimmed[..word.len()].eq_ignore_ascii_case(word)
        && trimmed[word.len()..]
            .chars()
            .next()
            .map(|ch| ch.is_whitespace())
            .unwrap_or(true)
}

fn parse_coords<'a>(
    session: &mut Session,
    text: &'a str,
    keywords: &[&str],
) -> Result<(usize, usize, &'a str)> {
    let comma = find_comma(text)
        .ok_or_else(|| DocketError::new("invalid_argument", "@ expects row,col coordinates."))?;
    let row_text = text[..comma].trim();
    let after = text[comma + 1..].trim_start();
    let end = keywords
        .iter()
        .filter_map(|keyword| find_word(after, keyword))
        .min()
        .unwrap_or(after.len());
    let col_text = after[..end].trim();
    let tail = after[end..].trim_start();
    let row = coordinate(session, row_text, ROWS)?;
    let col = coordinate(session, col_text, COLS)?;
    Ok((row, col, tail))
}

fn coordinate(session: &mut Session, text: &str, limit: usize) -> Result<usize> {
    if text.is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            "@ expects row,col coordinates.",
        ));
    }
    let value = eval_text(session, text)?;
    let number = value.trim().parse::<f64>().map_err(|_| {
        DocketError::new(
            "invalid_argument",
            format!("@ coordinate '{}' is not a number.", text),
        )
    })?;
    if number < 0.0 || number >= limit as f64 {
        return Err(DocketError::new(
            "invalid_argument",
            format!("@ coordinate {} is outside the 50x80 screen.", number),
        ));
    }
    Ok(number as usize)
}

fn find_comma(text: &str) -> Option<usize> {
    let mut quote = None;
    for (index, ch) in text.char_indices() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == ',' {
            return Some(index);
        }
    }
    None
}

fn take_word(text: &str) -> Option<(String, &str)> {
    let text = text.trim_start();
    let trimmed = text.trim_end_matches(['\r', '\n']);
    let end = trimmed
        .char_indices()
        .find(|(_, ch)| !(ch.is_ascii_alphanumeric() || *ch == '_'))
        .map(|(index, _)| index)
        .unwrap_or(trimmed.len());
    if end == 0 {
        return None;
    }
    Some((trimmed[..end].to_string(), &trimmed[end..]))
}

/// Find a keyword outside single/double quoted strings.
fn find_word(text: &str, word: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let needle = word.to_ascii_lowercase();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index + needle.len() <= bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == active {
                if bytes.get(index + 1) == Some(&active) {
                    index += 2;
                    continue;
                }
                quote = None;
            }
            index += 1;
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
            index += 1;
            continue;
        }
        if &lower[index..index + needle.len()] == needle {
            let before_ok = index == 0
                || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
            let after = index + needle.len();
            let after_ok = after >= bytes.len()
                || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
            if before_ok && after_ok {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}
