//! BROWSE: raw-key full-screen navigation, with a paged fallback/editing mode.

use crate::error::{DocketError, Result};
use crate::lang::exec;
use crate::session::Session;
use crate::store::RowValues;
use crate::wire::{FieldType, Row, TableDef, Value};
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::Print;
use crossterm::terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, queue};
use std::io::{self, IsTerminal, Write};

const PAGE: usize = 15;

pub fn run(session: &mut Session, force_paged: bool) -> Result<()> {
    if force_paged {
        return run_paged(session);
    }
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(DocketError::new(
            "invalid_argument",
            "BROWSE needs an interactive terminal.",
        ));
    }
    match run_raw(session) {
        Ok(true) => Ok(()),
        Ok(false) => run_paged(session),
        Err(error) => Err(error),
    }
}

struct RawGuard;

impl RawGuard {
    fn enable() -> Result<Option<Self>> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Ok(None);
        }
        if terminal::enable_raw_mode().is_err() {
            return Ok(None);
        }
        let mut stdout = io::stdout();
        if execute!(stdout, EnterAlternateScreen, Hide).is_err() {
            let _ = execute!(stdout, Show, LeaveAlternateScreen);
            let _ = terminal::disable_raw_mode();
            return Ok(None);
        }
        Ok(Some(Self))
    }
}

impl Drop for RawGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(stdout, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn run_raw(session: &mut Session) -> Result<bool> {
    let mut guard = match RawGuard::enable()? {
        Some(guard) => Some(guard),
        None => return Ok(false),
    };
    exec::ensure_loaded(session)?;
    let def = session
        .area()
        .table
        .clone()
        .ok_or_else(|| DocketError::new("not_open", "Table is not open."))?;

    let mut stdout = io::stdout();
    loop {
        let order = session.area().order.clone();
        let rows = session.area().cursor.rows.clone();
        let pos = session.area().cursor.pos;
        let page = terminal::size()
            .map(|(_, height)| (height as usize).saturating_sub(3).max(1))
            .unwrap_or(PAGE);
        let filter = session
            .area()
            .filter
            .as_ref()
            .map(|expr| expr.render())
            .unwrap_or_else(|| "(none)".to_string());
        let deleted = if session.set.deleted { "ON" } else { "OFF" };
        let footer = format!(
            "E=edit  Arrows/PgUp/PgDn/Home/End  Q=quit   FILTER {}  DELETED {}",
            filter, deleted
        );
        let lines = render_with_footer(&def, &order, &rows, pos, page, &footer);

        queue!(stdout, Clear(ClearType::All), MoveTo(0, 0)).map_err(io_error)?;
        for line in &lines {
            queue!(stdout, Print(line), Print("\r\n")).map_err(io_error)?;
        }
        stdout.flush().map_err(io_error)?;

        let key = read_key()?;
        let len = rows.len();
        let mut next = pos;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            break;
        }
        match key.code {
            KeyCode::Up => next = pos.saturating_sub(1),
            KeyCode::Down => {
                if len > 0 {
                    next = (pos + 1).min(len - 1);
                }
            }
            KeyCode::PageUp => next = pos.saturating_sub(page),
            KeyCode::PageDown => {
                if len > 0 {
                    next = (pos + page).min(len - 1);
                }
            }
            KeyCode::Home => next = 0,
            KeyCode::End => {
                if len > 0 {
                    next = len - 1;
                }
            }
            KeyCode::Char('e') | KeyCode::Char('E') => {
                if len > 0 {
                    let key = rows[pos].key.clone();
                    drop(guard.take());
                    match edit_current(session, &def, &rows[pos]) {
                        Ok(true) => {
                            session.area_mut().cursor.loaded = false;
                            exec::ensure_loaded(session)?;
                            if let Some(position) = session
                                .area()
                                .cursor
                                .rows
                                .iter()
                                .position(|row| row.key == key)
                            {
                                session.area_mut().cursor.pos = position;
                            }
                        }
                        Ok(false) => {}
                        Err(error) => {
                            println!("\n{}", error);
                            print!("Press Enter... ");
                            io::stdout().flush().map_err(io_error)?;
                            let _ = read_line()?;
                        }
                    }
                    guard = Some(
                        RawGuard::enable()?
                            .ok_or_else(|| DocketError::new("io", "Cannot re-enter raw mode."))?,
                    );
                }
                continue;
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
            _ => {}
        }
        session.area_mut().cursor.pos = if len == 0 { 0 } else { next.min(len - 1) };
    }

    drop(guard);
    let len = session.area().cursor.rows.len();
    let pos = session.area().cursor.pos;
    println!(
        "BROWSE: {}  {} record(s)  cursor at {}.",
        def.table,
        len,
        if len == 0 { 0 } else { pos + 1 }
    );
    Ok(true)
}

fn read_key() -> Result<KeyEvent> {
    loop {
        match event::read().map_err(io_error)? {
            Event::Key(key) if key.kind != KeyEventKind::Release => return Ok(key),
            _ => {}
        }
    }
}

fn io_error(error: io::Error) -> DocketError {
    DocketError::new("io", error.to_string())
}

fn run_paged(session: &mut Session) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(DocketError::new(
            "invalid_argument",
            "BROWSE needs an interactive terminal.",
        ));
    }

    exec::ensure_loaded(session)?;
    let def = session
        .area()
        .table
        .clone()
        .ok_or_else(|| DocketError::new("not_open", "Table is not open."))?;

    loop {
        let order = session.area().order.clone();
        let rows = session.area().cursor.rows.clone();
        let pos = session.area().cursor.pos;
        let lines = render(&def, &order, &rows, pos, PAGE);

        print!("\x1b[2J\x1b[H");
        for line in &lines {
            println!("{}", line);
        }
        print!("BROWSE> ");
        io::stdout()
            .flush()
            .map_err(|error| DocketError::new("io", error.to_string()))?;

        let mut input = String::new();
        let read = io::stdin()
            .read_line(&mut input)
            .map_err(|error| DocketError::new("io", error.to_string()))?;
        if read == 0 {
            break;
        }

        let command = input.trim().to_ascii_lowercase();
        let len = rows.len();
        let mut next = pos;
        match command.as_str() {
            "q" | "quit" => break,
            "" | "n" | "next" => {
                if len > 0 {
                    next = (pos + PAGE).min(len - 1);
                }
            }
            "p" | "prev" => next = pos.saturating_sub(PAGE),
            "d" | "down" => {
                if len > 0 {
                    next = (pos + 1).min(len - 1);
                }
            }
            "u" | "up" => next = pos.saturating_sub(1),
            "g" | "top" => next = 0,
            "b" | "bottom" => {
                if len > 0 {
                    next = len - 1;
                }
            }
            "e" | "edit" => {
                if len > 0 {
                    let key = rows[pos].key.clone();
                    match edit_current(session, &def, &rows[pos]) {
                        Ok(true) => {
                            session.area_mut().cursor.loaded = false;
                            exec::ensure_loaded(session)?;
                            if let Some(position) = session
                                .area()
                                .cursor
                                .rows
                                .iter()
                                .position(|row| row.key == key)
                            {
                                session.area_mut().cursor.pos = position;
                            }
                        }
                        Ok(false) => {}
                        Err(error) => {
                            println!("\n{}", error);
                            print!("Press Enter... ");
                            io::stdout()
                                .flush()
                                .map_err(|error| DocketError::new("io", error.to_string()))?;
                            let _ = read_line()?;
                        }
                    }
                }
            }
            other => {
                if let Ok(number) = other.parse::<usize>() {
                    if number >= 1 && number <= len {
                        next = number - 1;
                    }
                }
            }
        }

        session.area_mut().cursor.pos = if len == 0 { 0 } else { next.min(len - 1) };
    }

    let len = session.area().cursor.rows.len();
    let pos = session.area().cursor.pos;
    print!("\x1b[2J\x1b[H");
    println!(
        "BROWSE: {}  {} record(s)  cursor at {}.",
        def.table,
        len,
        if len == 0 { 0 } else { pos + 1 }
    );
    Ok(())
}

pub fn render(
    def: &TableDef,
    order: &str,
    rows: &[Row],
    pos: usize,
    page_size: usize,
) -> Vec<String> {
    render_with_footer(
        def,
        order,
        rows,
        pos,
        page_size,
        "n=next  p=prev  d/u=line  g=top  b=bottom  e=edit  <n>=goto  q=quit",
    )
}

fn render_with_footer(
    def: &TableDef,
    order: &str,
    rows: &[Row],
    pos: usize,
    page_size: usize,
    footer: &str,
) -> Vec<String> {
    let len = rows.len();
    let page_size = page_size.max(1);
    let record_width = len.to_string().len().max(3);
    let widths: Vec<usize> = def
        .fields
        .iter()
        .map(|field| {
            field
                .name
                .chars()
                .count()
                .max((field.length as usize).min(20))
                .max(4)
        })
        .collect();

    let mut lines = Vec::new();
    let current = if len == 0 { 0 } else { pos.min(len - 1) + 1 };
    lines.push(format!(
        "BROWSE  {}   ORDER {}   REC {}/{}",
        def.table, order, current, len
    ));

    let mut header = format!("{:>width$}", "#", width = record_width);
    for (field, width) in def.fields.iter().zip(&widths) {
        header.push_str("  ");
        header.push_str(&pad(&field.name, *width));
    }
    lines.push(header.trim_end().to_string());

    let start = if len <= page_size {
        0
    } else {
        pos.saturating_sub(page_size / 2).min(len - page_size)
    };
    let end = (start + page_size).min(len);

    for index in start..end {
        let row = &rows[index];
        let mut line = format!("{:>width$}", index + 1, width = record_width);
        for (field, width) in def.fields.iter().zip(&widths) {
            let value = if field.name.eq_ignore_ascii_case(&def.key) {
                row.key.clone()
            } else {
                row.text(&field.name)
            };
            line.push_str("  ");
            line.push_str(&pad(&value, *width));
        }
        let line = line.trim_end().to_string();
        if index == pos {
            lines.push(format!("\x1b[7m{}\x1b[0m", line));
        } else {
            lines.push(line);
        }
    }

    lines.push(footer.to_string());
    lines
}

fn read_line() -> Result<String> {
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|error| DocketError::new("io", error.to_string()))?;
    Ok(input)
}

fn edit_current(session: &mut Session, def: &TableDef, row: &Row) -> Result<bool> {
    print!("Field (blank cancels): ");
    io::stdout()
        .flush()
        .map_err(|error| DocketError::new("io", error.to_string()))?;
    let field_name = read_line()?;
    let field_name = field_name.trim();
    if field_name.is_empty() {
        return Ok(false);
    }

    let field = def.field(field_name).ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            format!("Variable not found: {}", field_name),
        )
    })?;
    if field.name.eq_ignore_ascii_case(&def.key) {
        return Err(DocketError::new(
            "invalid_argument",
            "Cannot edit the row key.",
        ));
    }

    print!("Value for {}: ", field.name);
    io::stdout()
        .flush()
        .map_err(|error| DocketError::new("io", error.to_string()))?;
    let text = read_line()?;
    let text = text.trim();
    if text.is_empty() {
        return Ok(false);
    }

    let value = parse_value(field.field_type, text)?;
    let mut values = RowValues::new();
    values.insert(field.name.clone(), value);
    session.store.merge(&def.table, &row.key, &values)?;
    Ok(true)
}

pub fn parse_value(field_type: FieldType, text: &str) -> Result<Value> {
    let text = text.trim();
    match field_type {
        FieldType::Numeric => text
            .parse::<f64>()
            .map(Value::Num)
            .map_err(|_| DocketError::new("invalid_argument", format!("Not a number: {}", text))),
        FieldType::Logical => match text.to_ascii_uppercase().as_str() {
            "T" | "Y" | ".T." | "TRUE" => Ok(Value::Logical(true)),
            "F" | "N" | ".F." | "FALSE" => Ok(Value::Logical(false)),
            _ => Err(DocketError::new(
                "invalid_argument",
                format!("Not a logical value: {}", text),
            )),
        },
        FieldType::Date => {
            if text.len() == 8 && text.chars().all(|ch| ch.is_ascii_digit()) {
                Ok(Value::Date(text.to_string()))
            } else {
                Err(DocketError::new(
                    "invalid_argument",
                    format!("Date must be YYYYMMDD: {}", text),
                ))
            }
        }
        FieldType::Character | FieldType::Memo => Ok(Value::Char(text.to_string())),
    }
}

fn pad(text: &str, width: usize) -> String {
    let mut out: String = text.chars().take(width).collect();
    let length = out.chars().count();
    for _ in length..width {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{FieldDef, FieldRole, FieldType, Value};

    fn sample() -> (TableDef, Vec<Row>) {
        let def = TableDef {
            table: "T".to_string(),
            key: "ROWID".to_string(),
            fields: vec![
                FieldDef::new("ROWID", FieldType::Character, 10, 0, FieldRole::Key),
                FieldDef::new("NAME", FieldType::Character, 10, 0, FieldRole::Attribute),
            ],
            indexes: vec![],
            row_count: 2,
            deleted_count: 0,
        };
        let rows = vec![
            Row::new("1").with("NAME", Value::Char("A".to_string())),
            Row::new("2").with("NAME", Value::Char("B".to_string())),
        ];
        (def, rows)
    }

    #[test]
    fn header_and_rows_are_rendered() {
        let (def, rows) = sample();
        let lines = render(&def, "ROWID", &rows, 0, 10);
        assert!(lines[0].contains("BROWSE"));
        assert!(lines[1].contains("ROWID"));
        assert!(lines.iter().any(|line| line.contains("A")));
    }

    #[test]
    fn current_row_is_highlighted() {
        let (def, rows) = sample();
        let lines = render(&def, "ROWID", &rows, 1, 10);
        assert!(lines
            .iter()
            .any(|line| line.contains("\x1b[7m") && line.contains("B")));
    }

    #[test]
    fn parses_edit_values() {
        assert_eq!(
            parse_value(FieldType::Numeric, "42.5").expect("number"),
            Value::Num(42.5)
        );
        assert_eq!(
            parse_value(FieldType::Logical, ".T.").expect("logical"),
            Value::Logical(true)
        );
        assert!(parse_value(FieldType::Logical, "maybe").is_err());
        assert_eq!(
            parse_value(FieldType::Character, " x ").expect("text"),
            Value::Char("x".to_string())
        );
    }
}
