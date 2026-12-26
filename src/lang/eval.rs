//! Expression evaluation.

use super::ast::{BinOp, Expr, UnOp};
use crate::error::{DocketError, Result};
use crate::wire::{FieldType, Row, TableDef, Value};
use std::collections::BTreeMap;

pub trait Relations {
    fn resolve(&self, alias: &str, field: &str, parent: &Row) -> Result<Value>;
}

/// Catalog predicate used by `TABLEEXISTS`. Kept separate from the row evaluator
/// so a script condition can ask about a table without opening it.
pub trait Tables {
    fn table_exists(&self, name: &str) -> bool;
}

pub struct Context<'a> {
    pub row: Option<&'a Row>,
    pub def: &'a TableDef,
    pub exact: bool,
    pub recno: usize,
    pub reccount: usize,
    pub found: bool,
    pub deleted: bool,
    pub bof: bool,
    pub eof: bool,
    pub vars: Option<&'a BTreeMap<String, Value>>,
    pub relations: Option<&'a dyn Relations>,
    pub tables: Option<&'a dyn Tables>,
}

pub fn eval(expr: &Expr, ctx: &Context) -> Result<Value> {
    match expr {
        Expr::Field(name) => field_value(name, ctx),
        Expr::AliasField(alias, field) => {
            let Some(relations) = ctx.relations else {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("No relation to '{}'.", alias),
                ));
            };
            let Some(row) = ctx.row else {
                return Err(DocketError::new("invalid_argument", "No current record."));
            };
            relations.resolve(alias, field, row)
        }
        Expr::String(text) => Ok(Value::Char(text.clone())),
        Expr::Number(number) => Ok(Value::Num(*number)),
        Expr::Logical(flag) => Ok(Value::Logical(*flag)),
        Expr::Unary(op, inner) => {
            let value = eval(inner, ctx)?;
            match op {
                UnOp::Neg => match value {
                    Value::Num(number) => Ok(Value::Num(-number)),
                    _ => Err(type_error()),
                },
                UnOp::Not => Ok(Value::Logical(!truthy(&value))),
            }
        }
        Expr::Binary(left, op, right) => eval_binary(left, *op, right, ctx),
        Expr::Call(name, args) => eval_call(name, args, ctx),
    }
}

fn field_value(name: &str, ctx: &Context) -> Result<Value> {
    let variable = name
        .strip_prefix("m.")
        .or_else(|| name.strip_prefix("M."))
        .unwrap_or(name);
    if let Some(vars) = ctx.vars {
        if let Some(value) = vars.get(variable).or_else(|| {
            vars.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(variable))
                .map(|(_, value)| value)
        }) {
            return Ok(value.clone());
        }
    }

    if name.eq_ignore_ascii_case(&ctx.def.key) {
        return Ok(ctx
            .row
            .map(|row| Value::Char(row.key.clone()))
            .unwrap_or(Value::Blank));
    }

    let Some(field) = ctx.def.field(name) else {
        return Err(DocketError::new(
            "invalid_argument",
            format!("Variable not found: {}", name),
        ));
    };

    if let Some(row) = ctx.row {
        if let Some(value) = row.get(&field.name) {
            return Ok(value.clone());
        }
    }

    Ok(match field.field_type {
        FieldType::Numeric => Value::Num(0.0),
        FieldType::Logical => Value::Logical(false),
        _ => Value::Char(String::new()),
    })
}

fn eval_binary(left: &Expr, op: BinOp, right: &Expr, ctx: &Context) -> Result<Value> {
    match op {
        BinOp::And => {
            if !truthy(&eval(left, ctx)?) {
                return Ok(Value::Logical(false));
            }
            return Ok(Value::Logical(truthy(&eval(right, ctx)?)));
        }
        BinOp::Or => {
            if truthy(&eval(left, ctx)?) {
                return Ok(Value::Logical(true));
            }
            return Ok(Value::Logical(truthy(&eval(right, ctx)?)));
        }
        _ => {}
    }

    let left = eval(left, ctx)?;
    let right = eval(right, ctx)?;

    match op {
        BinOp::Eq => Ok(Value::Logical(equal(&left, &right, ctx.exact))),
        BinOp::ExactEq => Ok(Value::Logical(equal(&left, &right, true))),
        BinOp::Ne => Ok(Value::Logical(!equal(&left, &right, ctx.exact))),
        BinOp::Lt => Ok(Value::Logical(compare(&left, &right).is_lt())),
        BinOp::Le => Ok(Value::Logical(!compare(&left, &right).is_gt())),
        BinOp::Gt => Ok(Value::Logical(compare(&left, &right).is_gt())),
        BinOp::Ge => Ok(Value::Logical(!compare(&left, &right).is_lt())),
        BinOp::Contains => Ok(Value::Logical(right.text().contains(&left.text()))),
        BinOp::Add => match (&left, &right) {
            (Value::Num(a), Value::Num(b)) => Ok(Value::Num(a + b)),
            (Value::Logical(_), _) | (_, Value::Logical(_)) => Err(type_error()),
            _ => Ok(Value::Char(format!("{}{}", left.text(), right.text()))),
        },
        BinOp::Sub => match (&left, &right) {
            (Value::Num(a), Value::Num(b)) => Ok(Value::Num(a - b)),
            (Value::Logical(_), _) | (_, Value::Logical(_)) => Err(type_error()),
            _ => Ok(Value::Char(format!(
                "{}{}",
                left.text().trim_end(),
                right.text()
            ))),
        },
        BinOp::Mul => numeric(&left, &right, |a, b| a * b),
        BinOp::Div => {
            let divisor = number(&right)?;
            if divisor == 0.0 {
                return Err(DocketError::new("invalid_argument", "Division by zero."));
            }
            Ok(Value::Num(number(&left)? / divisor))
        }
        BinOp::Mod => {
            let divisor = number(&right)?;
            if divisor == 0.0 {
                return Err(DocketError::new("invalid_argument", "Division by zero."));
            }
            Ok(Value::Num(number(&left)? % divisor))
        }
        BinOp::And | BinOp::Or => unreachable!("handled above"),
    }
}

fn numeric(left: &Value, right: &Value, operation: impl Fn(f64, f64) -> f64) -> Result<Value> {
    Ok(Value::Num(operation(number(left)?, number(right)?)))
}

fn number(value: &Value) -> Result<f64> {
    match value {
        Value::Num(number) => Ok(*number),
        _ => Err(type_error()),
    }
}

fn equal(left: &Value, right: &Value, exact: bool) -> bool {
    match (left, right) {
        (Value::Num(a), Value::Num(b)) => (a - b).abs() < f64::EPSILON,
        (Value::Logical(a), Value::Logical(b)) => a == b,
        _ => {
            let left_text = left.text();
            let right_text = right.text();
            if exact {
                left_text == right_text
            } else {
                left_text.starts_with(&right_text)
            }
        }
    }
}

fn compare(left: &Value, right: &Value) -> std::cmp::Ordering {
    match (left, right) {
        (Value::Num(a), Value::Num(b)) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
        (Value::Logical(a), Value::Logical(b)) => a.cmp(b),
        _ => left.text().cmp(&right.text()),
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Logical(flag) => *flag,
        Value::Num(number) => *number != 0.0,
        Value::Char(text) | Value::Date(text) => !text.is_empty(),
        Value::Blank => false,
    }
}

fn eval_call(name: &str, args: &[Expr], ctx: &Context) -> Result<Value> {
    let upper = name.to_ascii_uppercase();

    if upper == "IIF" {
        if args.len() != 3 {
            return Err(arity("IIF", 3, args.len()));
        }
        return if truthy(&eval(&args[0], ctx)?) {
            eval(&args[1], ctx)
        } else {
            eval(&args[2], ctx)
        };
    }

    if upper == "RECNO" {
        return Ok(Value::Num(ctx.recno as f64));
    }
    if upper == "RECCOUNT" {
        return Ok(Value::Num(ctx.reccount as f64));
    }
    if upper == "FOUND" {
        return Ok(Value::Logical(ctx.found));
    }
    if upper == "DELETED" {
        return Ok(Value::Logical(ctx.deleted));
    }
    if upper == "BOF" {
        return Ok(Value::Logical(ctx.bof));
    }
    if upper == "EOF" {
        return Ok(Value::Logical(ctx.eof));
    }
    if upper == "SPACE" {
        if args.len() != 1 {
            return Err(arity("SPACE", 1, args.len()));
        }
        let count = number(&eval(&args[0], ctx)?)?;
        return Ok(Value::Char(" ".repeat(count.max(0.0) as usize)));
    }
    if upper == "REPLICATE" {
        if args.len() != 2 {
            return Err(arity("REPLICATE", 2, args.len()));
        }
        let text = eval(&args[0], ctx)?.text();
        let count = number(&eval(&args[1], ctx)?)?;
        return Ok(Value::Char(text.repeat(count.max(0.0) as usize)));
    }
    if upper == "EMPTY" {
        if args.len() != 1 {
            return Err(arity("EMPTY", 1, args.len()));
        }
        let value = eval(&args[0], ctx)?;
        let empty = match value {
            Value::Char(text) | Value::Date(text) => text.trim().is_empty(),
            Value::Num(number) => number == 0.0,
            Value::Logical(flag) => !flag,
            Value::Blank => true,
        };
        return Ok(Value::Logical(empty));
    }
    if upper == "DATE" {
        if !args.is_empty() {
            return Err(arity("DATE", 0, args.len()));
        }
        return Ok(Value::Date(today()));
    }
    if upper == "YEAR" {
        if args.len() != 1 {
            return Err(arity("YEAR", 1, args.len()));
        }
        let text = eval(&args[0], ctx)?.text();
        let year = text
            .get(..4)
            .and_then(|part| part.parse::<f64>().ok())
            .ok_or_else(|| {
                DocketError::new("invalid_argument", "YEAR expects a date like YYYY-MM-DD.")
            })?;
        return Ok(Value::Num(year));
    }
    if upper == "DTOC" {
        if args.len() != 1 {
            return Err(arity("DTOC", 1, args.len()));
        }
        return Ok(Value::Char(eval(&args[0], ctx)?.text()));
    }
    if upper == "INKEY" {
        if args.len() != 1 {
            return Err(arity("INKEY", 1, args.len()));
        }
        let _ = eval(&args[0], ctx)?;
        // The web/CLI form layer has no raw key waiter yet; returning 0 lets
        // "press any key" pauses continue.
        return Ok(Value::Num(0.0));
    }
    if upper == "FILE" {
        if args.len() != 1 {
            return Err(arity("FILE", 1, args.len()));
        }
        let name = eval(&args[0], ctx)?.text();
        let name = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&name)
            .trim_end_matches(".DBF")
            .trim_end_matches(".dbf")
            .to_string();
        let exists = ctx
            .tables
            .map(|tables| tables.table_exists(&name))
            .unwrap_or(false);
        return Ok(Value::Logical(exists));
    }
    if upper == "TABLEEXISTS" || upper == "TABLEXISTS" {
        if args.len() != 1 {
            return Err(arity("TABLEEXISTS", 1, args.len()));
        }
        let name = eval(&args[0], ctx)?.text();
        let exists = ctx
            .tables
            .map(|tables| tables.table_exists(&name))
            .unwrap_or(false);
        return Ok(Value::Logical(exists));
    }

    let values = args
        .iter()
        .map(|arg| eval(arg, ctx))
        .collect::<Result<Vec<_>>>()?;

    match upper.as_str() {
        "UPPER" => unary_text(&values, |text| text.to_ascii_uppercase()),
        "LOWER" => unary_text(&values, |text| text.to_ascii_lowercase()),
        "TRIM" => unary_text(&values, |text| text.trim().to_string()),
        "LTRIM" => unary_text(&values, |text| text.trim_start().to_string()),
        "RTRIM" => unary_text(&values, |text| text.trim_end().to_string()),
        "LEN" => {
            require(&values, 1)?;
            Ok(Value::Num(values[0].text().chars().count() as f64))
        }
        "SUBSTR" => {
            if values.len() != 2 && values.len() != 3 {
                return Err(arity("SUBSTR", 2, values.len()));
            }
            let text: Vec<char> = values[0].text().chars().collect();
            let start = number(&values[1])?.max(1.0) as usize - 1;
            let length = if values.len() == 3 {
                number(&values[2])?.max(0.0) as usize
            } else {
                text.len().saturating_sub(start)
            };
            let slice: String = text.into_iter().skip(start).take(length).collect();
            Ok(Value::Char(slice))
        }
        "LEFT" => {
            require(&values, 2)?;
            let count = number(&values[1])?.max(0.0) as usize;
            Ok(Value::Char(values[0].text().chars().take(count).collect()))
        }
        "RIGHT" => {
            require(&values, 2)?;
            let count = number(&values[1])?.max(0.0) as usize;
            let text: Vec<char> = values[0].text().chars().collect();
            let start = text.len().saturating_sub(count);
            Ok(Value::Char(text.into_iter().skip(start).collect()))
        }
        "AT" => {
            require(&values, 2)?;
            let needle = values[0].text();
            let haystack = values[1].text();
            let position = haystack
                .find(&needle)
                .map(|index| haystack[..index].chars().count() + 1)
                .unwrap_or(0);
            Ok(Value::Num(position as f64))
        }
        "STR" => {
            if values.is_empty() || values.len() > 3 {
                return Err(arity("STR", 1, values.len()));
            }
            let numeric = number(&values[0])?;
            let length = values
                .get(1)
                .map(|value| number(value))
                .transpose()?
                .map(|n| n as usize);
            let decimals = values
                .get(2)
                .map(|value| number(value))
                .transpose()?
                .map(|n| n as usize);
            let decimals = decimals.unwrap_or(0);
            let formatted = format!("{:.*}", decimals, numeric);
            Ok(Value::Char(match length {
                Some(width) => format!("{:>width$}", formatted, width = width),
                None => formatted,
            }))
        }
        "VAL" => {
            require(&values, 1)?;
            let number = values[0].text().trim().parse::<f64>().unwrap_or(0.0);
            Ok(Value::Num(number))
        }
        "MAX" => {
            require(&values, 2)?;
            Ok(Value::Num(number(&values[0])?.max(number(&values[1])?)))
        }
        "MIN" => {
            require(&values, 2)?;
            Ok(Value::Num(number(&values[0])?.min(number(&values[1])?)))
        }
        _ => Err(DocketError::new(
            "invalid_argument",
            format!("Unknown function: {}", name),
        )),
    }
}

fn unary_text(values: &[Value], map: impl Fn(&str) -> String) -> Result<Value> {
    require(values, 1)?;
    Ok(Value::Char(map(&values[0].text())))
}

fn require(values: &[Value], count: usize) -> Result<()> {
    if values.len() == count {
        Ok(())
    } else {
        Err(arity("function", count, values.len()))
    }
}

fn today() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", year, month, day)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}

fn arity(name: &str, expected: usize, actual: usize) -> DocketError {
    DocketError::new(
        "invalid_argument",
        format!("{} expects {} argument(s), got {}.", name, expected, actual),
    )
}

fn type_error() -> DocketError {
    DocketError::new("invalid_argument", "Data type mismatch.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{FieldDef, FieldRole, TableDef};

    fn context<'a>(row: Option<&'a Row>) -> (TableDef, Option<&'a Row>) {
        let def = TableDef {
            table: "T".to_string(),
            key: "ROWID".to_string(),
            fields: vec![FieldDef::new(
                "ROWID",
                FieldType::Character,
                10,
                0,
                FieldRole::Key,
            )],
            indexes: vec![],
            row_count: 0,
            deleted_count: 0,
        };
        (def, row)
    }

    #[test]
    fn arithmetic_and_truth() {
        let (def, row) = context(None);
        let ctx = Context {
            row,
            def: &def,
            exact: false,
            recno: 1,
            reccount: 0,
            found: false,
            deleted: false,
            bof: true,
            eof: true,
            vars: None,
            relations: None,
            tables: None,
        };
        let expr = Expr::Binary(
            Box::new(Expr::Number(1.0)),
            BinOp::Add,
            Box::new(Expr::Number(2.0)),
        );
        assert_eq!(eval(&expr, &ctx).expect("eval"), Value::Num(3.0));
    }

    #[test]
    fn set_exact_off_is_a_prefix_match() {
        let (def, row) = context(None);
        let ctx = Context {
            row,
            def: &def,
            exact: false,
            recno: 1,
            reccount: 0,
            found: false,
            deleted: false,
            bof: true,
            eof: true,
            vars: None,
            relations: None,
            tables: None,
        };
        let expr = Expr::Binary(
            Box::new(Expr::String("Smith".to_string())),
            BinOp::Eq,
            Box::new(Expr::String("Smi".to_string())),
        );
        assert_eq!(eval(&expr, &ctx).expect("eval"), Value::Logical(true));
    }

    #[test]
    fn table_exists_uses_the_catalog_predicate() {
        struct Known;
        impl Tables for Known {
            fn table_exists(&self, name: &str) -> bool {
                name.eq_ignore_ascii_case("CUSTOMERS")
            }
        }

        let (def, row) = context(None);
        let known = Known;
        let ctx = Context {
            row,
            def: &def,
            exact: false,
            recno: 1,
            reccount: 0,
            found: false,
            deleted: false,
            bof: true,
            eof: true,
            vars: None,
            relations: None,
            tables: Some(&known),
        };
        let customers = Expr::Call(
            "TABLEEXISTS".to_string(),
            vec![Expr::String("CUSTOMERS".to_string())],
        );
        assert_eq!(eval(&customers, &ctx).expect("eval"), Value::Logical(true));
        let invoice = Expr::Call(
            "TABLEXISTS".to_string(),
            vec![Expr::String("INVOICE".to_string())],
        );
        assert_eq!(eval(&invoice, &ctx).expect("eval"), Value::Logical(false));
    }
}
