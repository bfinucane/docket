//! Command execution over the session and store.

use super::ast::{AggKind, Command, DisplayOptions, Expr, GoTarget, Scope, WriteOptions};
use super::eval::{self, Context};
use crate::error::{DocketError, Result};
use crate::present;
use crate::session::{Relation, Session};
use crate::store::RowValues;
use crate::wire::{format_number, FieldDef, FieldType, Row, TableDef, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};

type InputHook = Box<dyn Fn(&str, bool) -> Result<String>>;

thread_local! {
    static INPUT_HOOK: RefCell<Option<InputHook>> = const { RefCell::new(None) };
}

/// Run `f` with a non-stdin prompt source (the web terminal uses this to hand
/// prompts to the browser). The hook is thread-local, so concurrent gateway
/// requests do not share it.
pub fn with_input_hook<T>(hook: InputHook, f: impl FnOnce() -> T) -> T {
    INPUT_HOOK.with(|cell| *cell.borrow_mut() = Some(hook));
    let result = f();
    INPUT_HOOK.with(|cell| *cell.borrow_mut() = None);
    result
}

const PAGE: usize = 1000;
const MAX_ROWS: usize = 100_000;

/// Commands the read-only web shell may execute. Writes and future deferred
/// operations are excluded here, not in the HTTP layer.
pub fn command_is_interactive(command: &Command) -> bool {
    matches!(command, Command::Accept { .. } | Command::Input { .. })
}

pub fn command_is_read_only(command: &Command) -> bool {
    matches!(
        command,
        Command::Use { .. }
            | Command::Select(_)
            | Command::Close { .. }
            | Command::List(_)
            | Command::Display(_)
            | Command::Go(_)
            | Command::Skip(_)
            | Command::SetOrder(_)
            | Command::SetDeleted(_)
            | Command::SetExact(_)
            | Command::SetHeading(_)
            | Command::SetCentury(_)
            | Command::SetTalk(_)
            | Command::SetFilter(_)
            | Command::Seek(_)
            | Command::Locate(_)
            | Command::Continue
            | Command::Store { .. }
            | Command::SetRelation { .. }
            | Command::Aggregate { .. }
            | Command::Print { .. }
            | Command::Local { .. }
            | Command::ListRowSet(_)
    )
}

pub fn execute(session: &mut Session, command: Command) -> Result<String> {
    match command {
        Command::Use {
            table,
            alias,
            index,
        } => use_command(session, table, alias, index),
        Command::Select(name) => select_command(session, &name),
        Command::Close { all } => {
            if all {
                session.close_all();
            } else {
                session.close_table();
            }
            Ok(String::new())
        }
        Command::List(options) => list_command(session, options, true),
        Command::Display(options) => list_command(session, options, false),
        Command::Go(target) => go_command(session, target),
        Command::Skip(amount) => skip_command(session, amount),
        Command::SetOrder(name) => set_order(session, name),
        Command::SetDeleted(flag) => {
            session.set.deleted = flag;
            reset_cursor(session);
            Ok(String::new())
        }
        Command::SetExact(flag) => {
            session.set.exact = flag;
            Ok(String::new())
        }
        Command::SetHeading(flag) => {
            session.set.heading = flag;
            Ok(String::new())
        }
        Command::SetCentury(flag) => {
            session.set.century = flag;
            Ok(String::new())
        }
        Command::SetTalk(flag) => {
            session.set.talk = flag;
            Ok(String::new())
        }
        Command::SetFilter(expr) => set_filter(session, expr),
        Command::Store { name, expr } => {
            let value = eval_expr(session, &expr)?;
            session.vars.insert(name, value);
            Ok(String::new())
        }
        Command::Accept { prompt, name } => input_command(session, prompt.as_ref(), &name, false),
        Command::Input { prompt, name } => input_command(session, prompt.as_ref(), &name, true),
        Command::Seek(expr) => seek_command(session, &expr),
        Command::Locate(expr) => locate_command(session, expr),
        Command::Continue => continue_command(session),
        Command::Append { blank } => append_command(session, blank),
        Command::AppendFrom { file, delimiter } => append_from_command(session, &file, delimiter),
        Command::CopyTo { file, delimiter } => copy_to_command(session, &file, delimiter),
        Command::Replace {
            assignments,
            options,
        } => replace_command(session, &assignments, &options),
        Command::Delete(options) => delete_or_recall_command(session, &options, false),
        Command::Recall(options) => delete_or_recall_command(session, &options, true),
        Command::SetRelation { expression, into } => set_relation(session, expression, into),
        Command::Aggregate {
            kind,
            exprs,
            vars,
            options,
        } => aggregate_command(session, kind, &exprs, &vars, &options),
        Command::Print { exprs, newline } => print_command(session, &exprs, newline),
        Command::Local { name, pipeline } => {
            let rowset = crate::lang::rowset::evaluate_with_pushdown(session, &pipeline)?;
            let count = rowset.rows.len();
            session.rowsets.insert(name.clone(), rowset);
            if session.set.talk {
                Ok(format!("Rowset {}: {} row(s).\n", name, count))
            } else {
                Ok(String::new())
            }
        }
        Command::ListRowSet(name) => {
            let rowset = session
                .rowsets
                .get(&name)
                .or_else(|| {
                    session
                        .rowsets
                        .iter()
                        .find(|(key, _)| key.eq_ignore_ascii_case(&name))
                        .map(|(_, rowset)| rowset)
                })
                .ok_or_else(|| {
                    DocketError::new("not_found", format!("Rowset '{}' is not defined.", name))
                })?;
            Ok(rowset.format())
        }
        Command::Deferred(name) => Err(DocketError::unsupported(name)),
    }
}

fn not_open() -> DocketError {
    DocketError::new("not_open", "Table is not open.")
}

fn out_of_range() -> DocketError {
    DocketError::new("invalid_argument", "Record is out of range.")
}

fn reset_cursor(session: &mut Session) {
    let area = session.area_mut();
    area.cursor.loaded = false;
    area.cursor.pos = 0;
    area.cursor.found = false;
}

fn table_def(session: &Session) -> Result<TableDef> {
    session.area().table.clone().ok_or_else(not_open)
}

fn validate_order(def: &TableDef, name: &str) -> Result<String> {
    if name.eq_ignore_ascii_case("key") || name.eq_ignore_ascii_case(&def.key) {
        return Ok(def.key.clone());
    }
    if def
        .indexes
        .iter()
        .any(|index| index.name.eq_ignore_ascii_case(name))
    {
        return Ok(name.to_string());
    }
    // dBASE users often name the field (`INDEX CUSTNO`) even when the engine's
    // tag is `ORDERS_CUSTNO`. Resolve a field name to the first index on it.
    if def.field(name).is_some() {
        if let Some(index) = def
            .indexes
            .iter()
            .find(|index| index.field.eq_ignore_ascii_case(name))
        {
            return Ok(index.name.clone());
        }
    }
    Err(DocketError::new(
        "invalid_argument",
        format!(
            "Index is not open: {} (use an index name such as {})",
            name,
            def.indexes
                .first()
                .map(|index| index.name.as_str())
                .unwrap_or(&def.key)
        ),
    ))
}

fn order_field(def: &TableDef, order: &str) -> Result<String> {
    if order.eq_ignore_ascii_case("key") || order.eq_ignore_ascii_case(&def.key) {
        return Ok(def.key.clone());
    }
    if let Some(index) = def
        .indexes
        .iter()
        .find(|index| index.name.eq_ignore_ascii_case(order))
    {
        return Ok(index.field.clone());
    }
    if def.field(order).is_some() {
        return Ok(order.to_string());
    }
    Err(DocketError::new(
        "invalid_argument",
        format!("Index is not open: {}", order),
    ))
}

struct SessionTables<'a> {
    session: &'a Session,
}

impl eval::Tables for SessionTables<'_> {
    fn table_exists(&self, name: &str) -> bool {
        self.session.store.describe(name).is_ok()
    }
}

struct SessionRelations<'a> {
    session: &'a Session,
    parent: usize,
}

impl eval::Relations for SessionRelations<'_> {
    fn resolve(&self, alias: &str, field: &str, parent_row: &Row) -> Result<Value> {
        let parent = &self.session.areas[self.parent];
        let relation = parent.relation.as_ref().ok_or_else(|| {
            DocketError::new("invalid_argument", format!("No relation to '{}'.", alias))
        })?;
        if !relation.into.eq_ignore_ascii_case(alias) {
            return Err(DocketError::new(
                "invalid_argument",
                format!("No relation to '{}'.", alias),
            ));
        }

        let parent_def = parent.table.clone().ok_or_else(not_open)?;
        let key_field = match &relation.expression {
            Expr::Field(name) => name.clone(),
            _ => {
                return Err(DocketError::new(
                    "invalid_argument",
                    "SET RELATION needs a field expression.",
                ))
            }
        };

        let tables = SessionTables {
            session: self.session,
        };
        let key = eval::eval(
            &relation.expression,
            &Context {
                row: Some(parent_row),
                def: &parent_def,
                exact: self.session.set.exact,
                recno: 0,
                reccount: 0,
                found: false,
                deleted: false,
                bof: false,
                eof: false,
                vars: Some(&self.session.vars),
                relations: None,
                tables: Some(&tables),
            },
        )?;

        let child = self
            .session
            .areas
            .iter()
            .find(|area| area.alias.eq_ignore_ascii_case(alias))
            .ok_or_else(|| {
                DocketError::new("invalid_argument", format!("Table is not open: {}", alias))
            })?;
        let child_def = child.table.clone().ok_or_else(|| {
            DocketError::new("invalid_argument", format!("Table is not open: {}", alias))
        })?;

        let rows = if child.cursor.loaded {
            child.cursor.rows.clone()
        } else {
            scan_all(self.session, &child_def, &child.order)?
        };

        for row in rows {
            let value = if key_field.eq_ignore_ascii_case(&child_def.key) {
                Value::Char(row.key.clone())
            } else {
                row.get(&key_field).cloned().unwrap_or(Value::Blank)
            };
            if seek_matches(&value, &key, self.session.set.exact) {
                if field.eq_ignore_ascii_case(&child_def.key) {
                    return Ok(Value::Char(row.key.clone()));
                }
                return Ok(row.get(field).cloned().unwrap_or(Value::Blank));
            }
        }
        Ok(Value::Blank)
    }
}

fn scan_all(session: &Session, def: &TableDef, order: &str) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let page = session.store.scan(
            &def.table,
            order,
            after.as_deref(),
            PAGE,
            !session.set.deleted,
        )?;
        rows.extend(page.rows);
        if rows.len() > MAX_ROWS {
            return Err(DocketError::new(
                "invalid_argument",
                format!("More than {} visible records; narrow the filter.", MAX_ROWS),
            ));
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok(rows)
}

fn eval_with_row(
    session: &Session,
    expr: &Expr,
    row: &Row,
    def: &TableDef,
    index: usize,
    total: usize,
    found: bool,
) -> Result<Value> {
    let resolver = SessionRelations {
        session,
        parent: session.current,
    };
    let tables = SessionTables { session };
    let ctx = Context {
        row: Some(row),
        def,
        exact: session.set.exact,
        recno: index + 1,
        reccount: total,
        found,
        deleted: false,
        bof: index == 0,
        eof: index + 1 == total,
        vars: Some(&session.vars),
        relations: Some(&resolver),
        tables: Some(&tables),
    };
    eval::eval(expr, &ctx)
}

/// Evaluate an expression against the current area, or against variables only
/// when no table is open (used by script `IF`/`DO WHILE` conditions and `STORE`).
pub fn eval_expr(session: &Session, expr: &Expr) -> Result<Value> {
    let area = session.area();
    if let Some(def) = area.table.clone() {
        let row = area.cursor.rows.get(area.cursor.pos).cloned();
        let resolver = SessionRelations {
            session,
            parent: session.current,
        };
        let tables = SessionTables { session };
        let ctx = Context {
            row: row.as_ref(),
            def: &def,
            exact: session.set.exact,
            recno: area.cursor.pos + 1,
            reccount: area.cursor.rows.len(),
            found: area.cursor.found,
            deleted: false,
            bof: area.cursor.pos == 0,
            eof: area.cursor.pos >= area.cursor.rows.len(),
            vars: Some(&session.vars),
            relations: Some(&resolver),
            tables: Some(&tables),
        };
        eval::eval(expr, &ctx)
    } else {
        let def = TableDef {
            table: String::new(),
            key: String::new(),
            fields: Vec::new(),
            indexes: Vec::new(),
            row_count: 0,
            deleted_count: 0,
        };
        let tables = SessionTables { session };
        let ctx = Context {
            row: None,
            def: &def,
            exact: session.set.exact,
            recno: 0,
            reccount: 0,
            found: false,
            deleted: false,
            bof: true,
            eof: true,
            vars: Some(&session.vars),
            relations: None,
            tables: Some(&tables),
        };
        eval::eval(expr, &ctx)
    }
}

fn eval_current(session: &Session, expr: &Expr) -> Result<Value> {
    eval_expr(session, expr)
}

fn load(session: &mut Session) -> Result<()> {
    let (table_name, order, filter, include_deleted, def) = {
        let area = session.area();
        let def = area.table.clone().ok_or_else(not_open)?;
        (
            def.table.clone(),
            area.order.clone(),
            area.filter.clone(),
            !session.set.deleted,
            def,
        )
    };

    let mut rows: Vec<Row> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page =
            session
                .store
                .scan(&table_name, &order, after.as_deref(), PAGE, include_deleted)?;
        rows.extend(page.rows);
        if rows.len() > MAX_ROWS {
            return Err(DocketError::new(
                "invalid_argument",
                format!("More than {} visible records; narrow the filter.", MAX_ROWS),
            ));
        }
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }

    if let Some(filter) = filter {
        let total = rows.len();
        let mut kept = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if eval::truthy(&eval_with_row(
                session, &filter, row, &def, index, total, false,
            )?) {
                kept.push(row.clone());
            }
        }
        rows = kept;
    }

    let area = session.area_mut();
    area.cursor.rows = rows;
    area.cursor.pos = 0;
    area.cursor.loaded = true;
    area.cursor.found = false;
    Ok(())
}

pub fn ensure_loaded(session: &mut Session) -> Result<()> {
    if !session.area().cursor.loaded {
        load(session)?;
    }
    Ok(())
}

fn use_command(
    session: &mut Session,
    table: Option<String>,
    alias: Option<String>,
    index: Option<String>,
) -> Result<String> {
    let Some(table) = table else {
        session.close_table();
        return Ok(String::new());
    };

    session.open_table(&table)?;
    if let Some(alias) = alias {
        session.area_mut().alias = alias;
    }
    if let Some(index) = index {
        let def = table_def(session)?;
        let order = validate_order(&def, &index)?;
        let area = session.area_mut();
        area.order = order;
        area.cursor.loaded = false;
    }
    Ok(String::new())
}

fn select_command(session: &mut Session, name: &str) -> Result<String> {
    if let Some(index) = session
        .areas
        .iter()
        .position(|area| !area.alias.is_empty() && area.alias.eq_ignore_ascii_case(name))
    {
        session.current = index;
        return Ok(String::new());
    }

    let number = if let Ok(number) = name.parse::<usize>() {
        number
    } else {
        let upper = name.to_ascii_uppercase();
        let mut chars = upper.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) if ch.is_ascii_alphabetic() => (ch as u8 - b'A' + 1) as usize,
            _ => 0,
        }
    };

    if number == 0 || number > 10 {
        return Err(DocketError::new(
            "invalid_argument",
            "Work area must be 1-10 (A-J).",
        ));
    }
    session.select_area(number)?;
    Ok(String::new())
}

fn list_command(session: &mut Session, options: DisplayOptions, is_list: bool) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let rows = session.area().cursor.rows.clone();
    let pos = session.area().cursor.pos;
    let found = session.area().cursor.found;
    let (start, end) = range(&options.scope, rows.len(), pos, is_list)?;

    let fields: Vec<Expr> = options.fields.clone().unwrap_or_else(|| {
        def.fields
            .iter()
            .map(|field| Expr::Field(field.name.clone()))
            .collect()
    });

    let mut headers: Vec<String> = fields.iter().map(Expr::render).collect();
    if !options.off {
        headers.insert(0, "#".to_string());
    }

    let mut output: Vec<Vec<String>> = Vec::new();
    let mut last = None;
    for index in start..end {
        let row = &rows[index];
        if let Some(cond) = &options.while_cond {
            if !eval::truthy(&eval_with_row(
                session,
                cond,
                row,
                &def,
                index,
                rows.len(),
                found,
            )?) {
                break;
            }
        }
        if let Some(filter) = &options.filter {
            if !eval::truthy(&eval_with_row(
                session,
                filter,
                row,
                &def,
                index,
                rows.len(),
                found,
            )?) {
                continue;
            }
        }

        let mut cells = Vec::new();
        if !options.off {
            cells.push((index + 1).to_string());
        }
        for field in &fields {
            cells.push(eval_with_row(session, field, row, &def, index, rows.len(), found)?.text());
        }
        output.push(cells);
        last = Some(index);
    }

    if let Some(index) = last {
        session.area_mut().cursor.pos = index;
    }

    let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
    Ok(present::format_result(
        &header_refs,
        &output,
        session.set.heading,
    ))
}

fn range(scope: &Option<Scope>, len: usize, pos: usize, is_list: bool) -> Result<(usize, usize)> {
    match scope {
        Some(Scope::All) => Ok((0, len)),
        Some(Scope::Rest) => Ok((pos.min(len), len)),
        Some(Scope::Next(count)) => Ok((pos.min(len), (pos + count).min(len))),
        Some(Scope::Record(number)) => {
            if *number == 0 || *number > len {
                Err(out_of_range())
            } else {
                Ok((number - 1, *number))
            }
        }
        None => {
            if is_list {
                Ok((0, len))
            } else {
                Ok((pos.min(len), (pos + 1).min(len)))
            }
        }
    }
}

fn go_command(session: &mut Session, target: GoTarget) -> Result<String> {
    ensure_loaded(session)?;
    let len = session.area().cursor.rows.len();
    let pos = match target {
        GoTarget::Top => 0,
        GoTarget::Bottom => len.saturating_sub(1),
        GoTarget::Record(number) => {
            if number == 0 || number > len {
                return Err(out_of_range());
            }
            number - 1
        }
    };
    let area = session.area_mut();
    area.cursor.pos = pos;
    area.cursor.found = false;
    Ok(String::new())
}

fn skip_command(session: &mut Session, amount: i64) -> Result<String> {
    ensure_loaded(session)?;
    let len = session.area().cursor.rows.len();
    let pos = session.area().cursor.pos as i64 + amount;
    let pos = if pos < 0 {
        0
    } else if pos as usize > len {
        len
    } else {
        pos as usize
    };
    session.area_mut().cursor.pos = pos;
    Ok(String::new())
}

fn set_order(session: &mut Session, name: Option<String>) -> Result<String> {
    let def = table_def(session)?;
    let order = match name {
        Some(name) => validate_order(&def, &name)?,
        None => def.key.clone(),
    };
    let area = session.area_mut();
    area.order = order;
    area.cursor.loaded = false;
    area.cursor.pos = 0;
    area.cursor.found = false;
    Ok(String::new())
}

fn set_filter(session: &mut Session, expr: Option<Expr>) -> Result<String> {
    let area = session.area_mut();
    area.filter = expr;
    area.locate = None;
    area.cursor.loaded = false;
    area.cursor.pos = 0;
    area.cursor.found = false;
    Ok(String::new())
}

fn seek_matches(value: &Value, wanted: &Value, exact: bool) -> bool {
    match (value, wanted) {
        (Value::Num(a), Value::Num(b)) => (a - b).abs() < f64::EPSILON,
        (Value::Logical(a), Value::Logical(b)) => a == b,
        _ => {
            let left = value.text();
            let right = wanted.text();
            if exact {
                left == right
            } else {
                left.starts_with(&right)
            }
        }
    }
}

fn seek_command(session: &mut Session, expr: &Expr) -> Result<String> {
    ensure_loaded(session)?;
    let wanted = eval_current(session, expr)?;
    let def = table_def(session)?;
    let order = session.area().order.clone();
    let field = order_field(&def, &order)?;
    let rows = session.area().cursor.rows.clone();
    let exact = session.set.exact;

    let mut found = None;
    for (index, row) in rows.iter().enumerate() {
        let value = if field.eq_ignore_ascii_case(&def.key) {
            Value::Char(row.key.clone())
        } else {
            row.get(&field).cloned().unwrap_or(Value::Blank)
        };
        if seek_matches(&value, &wanted, exact) {
            found = Some(index);
            break;
        }
    }

    let area = session.area_mut();
    match found {
        Some(index) => {
            area.cursor.pos = index;
            area.cursor.found = true;
        }
        None => {
            area.cursor.pos = rows.len();
            area.cursor.found = false;
        }
    }
    Ok(String::new())
}

fn locate_command(session: &mut Session, expr: Expr) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let rows = session.area().cursor.rows.clone();
    let found_flag = session.area().cursor.found;

    let mut found = None;
    for (index, row) in rows.iter().enumerate() {
        if eval::truthy(&eval_with_row(
            session,
            &expr,
            row,
            &def,
            index,
            rows.len(),
            found_flag,
        )?) {
            found = Some(index);
            break;
        }
    }

    let area = session.area_mut();
    area.locate = Some(expr);
    match found {
        Some(index) => {
            area.cursor.pos = index;
            area.cursor.found = true;
        }
        None => {
            area.cursor.pos = rows.len();
            area.cursor.found = false;
        }
    }
    Ok(String::new())
}

fn continue_command(session: &mut Session) -> Result<String> {
    ensure_loaded(session)?;
    let expr = session.area().locate.clone().ok_or_else(|| {
        DocketError::new("invalid_argument", "CONTINUE without a preceding LOCATE.")
    })?;
    let def = table_def(session)?;
    let rows = session.area().cursor.rows.clone();
    let start = (session.area().cursor.pos + 1).min(rows.len());
    let found_flag = session.area().cursor.found;

    let mut found = None;
    for index in start..rows.len() {
        if eval::truthy(&eval_with_row(
            session,
            &expr,
            &rows[index],
            &def,
            index,
            rows.len(),
            found_flag,
        )?) {
            found = Some(index);
            break;
        }
    }

    let area = session.area_mut();
    match found {
        Some(index) => {
            area.cursor.pos = index;
            area.cursor.found = true;
        }
        None => {
            area.cursor.pos = rows.len();
            area.cursor.found = false;
        }
    }
    Ok(String::new())
}

fn target_rows(session: &Session, options: &WriteOptions) -> Result<Vec<(usize, Row)>> {
    let def = table_def(session)?;
    let rows = session.area().cursor.rows.clone();
    let pos = session.area().cursor.pos;
    let found = session.area().cursor.found;
    let scope = options.scope.clone().or_else(|| {
        if options.filter.is_some() {
            Some(Scope::All)
        } else {
            None
        }
    });
    let (start, end) = range(&scope, rows.len(), pos, false)?;

    let mut targets = Vec::new();
    for index in start..end {
        let row = &rows[index];
        if let Some(cond) = &options.while_cond {
            if !eval::truthy(&eval_with_row(
                session,
                cond,
                row,
                &def,
                index,
                rows.len(),
                found,
            )?) {
                break;
            }
        }
        if let Some(filter) = &options.filter {
            if !eval::truthy(&eval_with_row(
                session,
                filter,
                row,
                &def,
                index,
                rows.len(),
                found,
            )?) {
                continue;
            }
        }
        targets.push((index, row.clone()));
    }
    Ok(targets)
}

fn reload(session: &mut Session, keep: Option<&str>) -> Result<()> {
    session.area_mut().cursor.loaded = false;
    ensure_loaded(session)?;
    if let Some(key) = keep {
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
    Ok(())
}

fn append_command(session: &mut Session, blank: bool) -> Result<String> {
    if !blank {
        return Err(DocketError::unsupported("interactive APPEND"));
    }
    let table = table_def(session)?.table;
    let key = session.store.append(&table, &RowValues::new())?;
    session.area_mut().cursor.loaded = false;
    ensure_loaded(session)?;
    if let Some(position) = session
        .area()
        .cursor
        .rows
        .iter()
        .position(|row| row.key == key)
    {
        session.area_mut().cursor.pos = position;
    }
    Ok(String::new())
}

fn append_from_command(session: &mut Session, file: &str, delimiter: char) -> Result<String> {
    let text = read_import_source(session, file)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let def = table_def(session)?;
    let importable: Vec<FieldDef> = def
        .fields
        .iter()
        .filter(|field| !field.name.eq_ignore_ascii_case(&def.key))
        .cloned()
        .collect();
    let rows = parse_delimited(text, delimiter)?;
    if rows.is_empty() {
        return Ok(format!("Appended 0 record(s) from '{}'.\n", file));
    }

    let header_like = rows[0].iter().any(|cell| {
        let name = cell.trim();
        name.eq_ignore_ascii_case(&def.key)
            || importable
                .iter()
                .any(|field| field.name.eq_ignore_ascii_case(name))
    });
    let (mapping, data_rows): (Vec<Option<usize>>, &[Vec<String>]) = if header_like {
        let mut mapping = Vec::with_capacity(rows[0].len());
        let mut seen = std::collections::BTreeSet::new();
        for cell in &rows[0] {
            let name = cell.trim();
            if name.eq_ignore_ascii_case(&def.key) {
                mapping.push(None);
                continue;
            }
            let index = importable
                .iter()
                .position(|field| field.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| {
                    DocketError::new(
                        "invalid_argument",
                        format!("Import column '{}' is not a field of {}.", name, def.table),
                    )
                })?;
            if !seen.insert(index) {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Import column '{}' is duplicated.", name),
                ));
            }
            mapping.push(Some(index));
        }
        (mapping, &rows[1..])
    } else {
        if rows[0].len() > importable.len() {
            return Err(DocketError::new(
                "invalid_argument",
                format!(
                    "Import has {} columns; {} has {} importable fields.",
                    rows[0].len(),
                    def.table,
                    importable.len()
                ),
            ));
        }
        ((0..rows[0].len()).map(Some).collect(), &rows[..])
    };

    let mut batches = Vec::with_capacity(data_rows.len());
    for (line_number, row) in data_rows.iter().enumerate() {
        if row.len() > mapping.len() {
            return Err(DocketError::new(
                "invalid_argument",
                format!(
                    "Import row {} has {} columns; header has {}.",
                    line_number + if header_like { 2 } else { 1 },
                    row.len(),
                    mapping.len()
                ),
            ));
        }
        let mut values = RowValues::new();
        for (column, text) in row.iter().enumerate() {
            let Some(Some(index)) = mapping.get(column) else {
                continue;
            };
            let field = &importable[*index];
            values.insert(field.name.clone(), import_value(field, text)?);
        }
        batches.push(values);
    }

    let count = batches.len();
    let mut last_key = None;
    for values in batches {
        last_key = Some(session.store.append(&def.table, &values)?);
    }
    session.area_mut().cursor.loaded = false;
    ensure_loaded(session)?;
    if let Some(key) = last_key {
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
    Ok(format!("Appended {} record(s) from '{}'.\n", count, file))
}

fn copy_to_command(session: &mut Session, file: &str, delimiter: char) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let exportable: Vec<FieldDef> = def
        .fields
        .iter()
        .filter(|field| !field.name.eq_ignore_ascii_case(&def.key))
        .cloned()
        .collect();
    let delimiter_text = delimiter.to_string();
    let mut lines = Vec::with_capacity(session.area().cursor.rows.len() + 1);
    lines.push(
        exportable
            .iter()
            .map(|field| export_field(&field.name, delimiter))
            .collect::<Vec<_>>()
            .join(&delimiter_text),
    );
    for row in &session.area().cursor.rows {
        let cells: Vec<String> = exportable
            .iter()
            .map(|field| export_field(&row.text(&field.name), delimiter))
            .collect();
        lines.push(cells.join(&delimiter_text));
    }
    let mut content = lines.join("\n");
    content.push('\n');
    let count = session.area().cursor.rows.len();
    fs::write(file, content).map_err(|error| {
        DocketError::new(
            "io",
            format!("Cannot write export file '{}': {}", file, error),
        )
    })?;
    Ok(format!("Copied {} record(s) to '{}'.\n", count, file))
}

fn export_field(text: &str, delimiter: char) -> String {
    if text.contains(delimiter) || text.contains('"') || text.contains('\n') || text.contains('\r')
    {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn read_import_source(session: &Session, file: &str) -> Result<String> {
    let mut metadata = session.store.read_file(file);
    if metadata.is_err() {
        if let Ok(files) = session.store.list_files("") {
            if let Some(found) = files
                .iter()
                .find(|entry| entry.key.eq_ignore_ascii_case(file))
            {
                metadata = session.store.read_file(&found.key);
            }
        }
    }
    match metadata {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| DocketError::new("io", format!("Import file '{}' is not UTF-8.", file))),
        Err(metadata_error) => match fs::read_to_string(file) {
            Ok(text) => Ok(text),
            Err(local_error) => Err(DocketError::new(
                "io",
                format!(
                    "Cannot read import file '{}': {} (metadata: {})",
                    file, local_error, metadata_error
                ),
            )),
        },
    }
}

fn import_value(field: &FieldDef, text: &str) -> Result<Value> {
    let trimmed = text.trim();
    match field.field_type {
        FieldType::Character | FieldType::Memo => Ok(Value::Char(text.to_string())),
        FieldType::Numeric => {
            if trimmed.is_empty() {
                Ok(Value::Blank)
            } else {
                trimmed.parse::<f64>().map(Value::Num).map_err(|_| {
                    DocketError::new(
                        "invalid_argument",
                        format!(
                            "Import field '{}' expects a number, got '{}'.",
                            field.name, text
                        ),
                    )
                })
            }
        }
        FieldType::Date => {
            if trimmed.is_empty() {
                Ok(Value::Blank)
            } else {
                Ok(Value::Date(trimmed.to_string()))
            }
        }
        FieldType::Logical => {
            if trimmed.is_empty() {
                Ok(Value::Blank)
            } else {
                match trimmed.to_ascii_uppercase().as_str() {
                    "T" | "Y" | "1" | "TRUE" => Ok(Value::Logical(true)),
                    "F" | "N" | "0" | "FALSE" => Ok(Value::Logical(false)),
                    _ => Err(DocketError::new(
                        "invalid_argument",
                        format!(
                            "Import field '{}' expects a logical, got '{}'.",
                            field.name, text
                        ),
                    )),
                }
            }
        }
    }
}

fn parse_delimited(text: &str, delimiter: char) -> Result<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && field.is_empty() {
            in_quotes = true;
        } else if ch == delimiter {
            row.push(std::mem::take(&mut field));
        } else if ch == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else {
            field.push(ch);
        }
    }
    if in_quotes {
        return Err(DocketError::new(
            "invalid_argument",
            "Unterminated quoted field in import file.",
        ));
    }
    if !row.is_empty() || !field.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows
        .into_iter()
        .filter(|row| !row.iter().all(|field| field.is_empty()))
        .collect())
}

fn replace_command(
    session: &mut Session,
    assignments: &[(String, Expr)],
    options: &WriteOptions,
) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let total = session.area().cursor.rows.len();
    let targets = target_rows(session, options)?;

    for (index, row) in &targets {
        let mut values: BTreeMap<String, Value> = BTreeMap::new();
        for (field, expr) in assignments {
            if field.eq_ignore_ascii_case(&def.key) {
                return Err(DocketError::new(
                    "invalid_argument",
                    "Cannot change the row key.",
                ));
            }
            if def.field(field).is_none() {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Variable not found: {}", field),
                ));
            }
            let value = eval_with_row(session, expr, row, &def, *index, total, false)?;
            values.insert(field.clone(), value);
        }
        session.store.merge(&def.table, &row.key, &values)?;
    }

    let keep = if targets.len() == 1 {
        targets.first().map(|(_, row)| row.key.clone())
    } else {
        None
    };
    reload(session, keep.as_deref())?;
    Ok(String::new())
}

fn delete_or_recall_command(
    session: &mut Session,
    options: &WriteOptions,
    recall: bool,
) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let targets = target_rows(session, options)?;

    for (_, row) in &targets {
        if recall {
            session.store.recall_row(&def.table, &row.key)?;
        } else {
            session.store.delete_row(&def.table, &row.key)?;
        }
    }
    let keep = if targets.len() == 1 {
        targets.first().map(|(_, row)| row.key.clone())
    } else {
        None
    };
    reload(session, keep.as_deref())?;
    if !session.set.talk {
        return Ok(String::new());
    }
    let mut output = format!(
        "{} {} record(s).\n",
        if recall { "Recalled" } else { "Deleted" },
        targets.len()
    );
    if !recall && !session.set.deleted && !targets.is_empty() {
        output.push_str(
            "SET DELETE is OFF: deleted rows remain visible and marked (*). Use SET DELETE ON to hide them from commands.\n",
        );
    }
    Ok(output)
}

fn set_relation(
    session: &mut Session,
    expression: Option<Expr>,
    into: Option<String>,
) -> Result<String> {
    let Some(expression) = expression else {
        session.area_mut().relation = None;
        return Ok(String::new());
    };
    let into = into
        .ok_or_else(|| DocketError::new("invalid_argument", "SET RELATION needs INTO <alias>."))?;
    if !matches!(&expression, Expr::Field(_)) {
        return Err(DocketError::new(
            "invalid_argument",
            "SET RELATION needs a field expression in M1b.",
        ));
    }
    let child_open = session
        .areas
        .iter()
        .any(|area| area.alias.eq_ignore_ascii_case(&into) && area.table.is_some());
    if !child_open {
        return Err(DocketError::new(
            "invalid_argument",
            format!("Table is not open: {}", into),
        ));
    }
    session.area_mut().relation = Some(Relation {
        expression,
        into,
        additive: false,
    });
    Ok(String::new())
}

fn aggregate_command(
    session: &mut Session,
    kind: AggKind,
    exprs: &[Expr],
    vars: &[String],
    options: &WriteOptions,
) -> Result<String> {
    ensure_loaded(session)?;
    let def = table_def(session)?;
    let mut options = options.clone();
    if options.scope.is_none() && options.filter.is_none() {
        options.scope = Some(Scope::All);
    }
    let targets = target_rows(session, &options)?;

    let values = match kind {
        AggKind::Count => vec![targets.len() as f64],
        AggKind::Sum | AggKind::Average => {
            if exprs.is_empty() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "SUM/AVERAGE needs an expression.",
                ));
            }
            let mut sums = vec![0.0f64; exprs.len()];
            let total = session.area().cursor.rows.len();
            for (index, row) in &targets {
                for (slot, expr) in exprs.iter().enumerate() {
                    let value = eval_with_row(session, expr, row, &def, *index, total, false)?;
                    match value {
                        Value::Num(number) => sums[slot] += number,
                        _ => {
                            return Err(DocketError::new("invalid_argument", "Data type mismatch."))
                        }
                    }
                }
            }
            if kind == AggKind::Average {
                let divisor = targets.len().max(1) as f64;
                for sum in &mut sums {
                    *sum /= divisor;
                }
            }
            sums
        }
    };

    if vars.is_empty() {
        let text = values
            .iter()
            .map(|value| format_number(*value))
            .collect::<Vec<_>>()
            .join(" ");
        return Ok(format!("{}\n", text));
    }
    if vars.len() != values.len() {
        return Err(DocketError::new(
            "invalid_argument",
            "TO variable count does not match the aggregate count.",
        ));
    }
    for (name, value) in vars.iter().zip(values) {
        session.vars.insert(name.clone(), Value::Num(value));
    }
    Ok(String::new())
}

fn input_command(
    session: &mut Session,
    prompt: Option<&Expr>,
    name: &str,
    numeric: bool,
) -> Result<String> {
    let prompt_text = if let Some(prompt) = prompt {
        eval_expr(session, prompt)?.text()
    } else {
        String::new()
    };
    let hooked = INPUT_HOOK.with(|cell| {
        let borrow = cell.borrow();
        borrow
            .as_ref()
            .map(|hook| hook(prompt_text.as_str(), numeric))
    });
    let text = if let Some(answer) = hooked {
        answer?
    } else {
        if !prompt_text.is_empty() {
            print!("{}", prompt_text);
            io::stdout()
                .flush()
                .map_err(|error| DocketError::new("io", error.to_string()))?;
        }
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|error| DocketError::new("io", error.to_string()))?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    let text = text.as_str();
    let value = if numeric {
        text.trim()
            .parse::<f64>()
            .map(Value::Num)
            .unwrap_or_else(|_| Value::Char(text.to_string()))
    } else {
        Value::Char(text.to_string())
    };
    session.vars.insert(name.to_string(), value);
    Ok(String::new())
}

fn print_command(session: &mut Session, exprs: &[Expr], newline: bool) -> Result<String> {
    let mut parts = Vec::new();
    for expr in exprs {
        parts.push(eval_current(session, expr)?.text());
    }
    let mut output = parts.join(" ");
    if newline {
        output.push('\n');
    }
    Ok(output)
}
