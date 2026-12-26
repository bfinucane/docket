//! Client-side read-only rowset pipeline.
//!
//! The stages here are the Docket fallback for the server pipeline proposed in
//! handoff 042. They share Docket's expression evaluator and xBase
//! `=`/`==` semantics; no radix-prefix or index claim is made client-side.

use super::ast::{Expr, Pipeline, PipelineStage};
use super::eval::{self, Context};
use crate::error::{DocketError, Result};
use crate::present;
use crate::session::Session;
use crate::wire::{FieldDef, FieldRole, FieldType, Row, TableDef, Value};
use serde_json::{json, Map, Value as Json};
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct RowSetColumn {
    pub name: String,
    pub field_type: FieldType,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowSet {
    pub columns: Vec<RowSetColumn>,
    pub rows: Vec<Vec<Value>>,
}

struct Group {
    keys: Vec<Value>,
    rows: Vec<Vec<Value>>,
}

enum Data {
    Rows(RowSet),
    Groups {
        source_columns: Vec<RowSetColumn>,
        key_columns: Vec<RowSetColumn>,
        groups: Vec<Group>,
    },
}

impl RowSet {
    pub fn format(&self) -> String {
        let headers: Vec<&str> = self
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect();
        let rows: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|row| row.iter().map(Value::text).collect())
            .collect();
        present::format_table(&headers, &rows)
    }
}

/// Load live rows directly from the base table (no cursor/filter/order state).
/// The internal auto `ROWID` key is hidden, as in the Browser; a meaningful
/// custom key remains a normal column.
pub fn load_table(session: &Session, table: &str) -> Result<RowSet> {
    let def = session.store.describe(table)?;
    let hide_rowid = def.key.eq_ignore_ascii_case("ROWID");
    let visible: Vec<&FieldDef> = def
        .fields
        .iter()
        .filter(|field| !(hide_rowid && field.name.eq_ignore_ascii_case(&def.key)))
        .collect();
    let columns: Vec<RowSetColumn> = visible
        .iter()
        .map(|field| RowSetColumn {
            name: field.name.clone(),
            field_type: field.field_type,
        })
        .collect();
    let mut rows = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page = session
            .store
            .scan(&def.table, &def.key, after.as_deref(), 500, false)?;
        for row in page.rows {
            let values = visible
                .iter()
                .map(|field| {
                    if field.name.eq_ignore_ascii_case(&def.key) {
                        Value::Char(row.key.clone())
                    } else {
                        row.get(&field.name).cloned().unwrap_or(Value::Blank)
                    }
                })
                .collect();
            rows.push(values);
            if rows.len() > 1_000_000 {
                return Err(DocketError::new(
                    "invalid_argument",
                    "Rowset source exceeds 1,000,000 rows; add a server-side filter.",
                ));
            }
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    Ok(RowSet { columns, rows })
}

pub fn evaluate(session: &Session, pipeline: &Pipeline) -> Result<RowSet> {
    let source = Data::Rows(load_table(session, &pipeline.source)?);
    apply_stages(session, source, &pipeline.stages)
}

/// Prefer the engine rowset route when the capability is present; otherwise
/// execute the same pipeline in Docket. The engine may push a contiguous prefix
/// (`pushed`); Docket applies only the remaining stages.
pub fn evaluate_with_pushdown(session: &Session, pipeline: &Pipeline) -> Result<RowSet> {
    if !session.store.supports_rowset_query() {
        return evaluate(session, pipeline);
    }
    let (rowset, pushed) = server_execute(session, pipeline)?;
    if pushed >= pipeline.stages.len() {
        return Ok(rowset);
    }
    apply_stages(session, Data::Rows(rowset), &pipeline.stages[pushed..])
}

fn apply_stages(session: &Session, mut data: Data, stages: &[PipelineStage]) -> Result<RowSet> {
    for stage in stages {
        data = apply_stage(session, data, stage)?;
    }
    match data {
        Data::Rows(rowset) => Ok(rowset),
        Data::Groups {
            key_columns,
            groups,
            ..
        } => Ok(RowSet {
            columns: key_columns,
            rows: groups.into_iter().map(|group| group.keys).collect(),
        }),
    }
}

fn stage_kind(stage: &PipelineStage) -> &'static str {
    match stage {
        PipelineStage::Where(_) => "where",
        PipelineStage::Extend(_) => "extend",
        PipelineStage::Project(_) => "project",
        PipelineStage::GroupBy(_) => "groupBy",
        PipelineStage::Summarize(_) => "summarize",
        PipelineStage::OrderBy(_) => "orderBy",
        PipelineStage::Limit(_) => "limit",
        PipelineStage::Unsupported("LOOKUP") => "lookup",
        PipelineStage::Unsupported(_) => "window",
    }
}

fn expr_json(session: &Session, expr: &Expr) -> Result<Json> {
    match expr {
        Expr::Field(name) => {
            let variable = name
                .strip_prefix("m.")
                .or_else(|| name.strip_prefix("M."))
                .unwrap_or(name);
            if name.starts_with("m.")
                || name.starts_with("M.")
                || session
                    .vars
                    .keys()
                    .any(|key| key.eq_ignore_ascii_case(variable))
            {
                let value = session
                    .vars
                    .get(variable)
                    .or_else(|| {
                        session
                            .vars
                            .iter()
                            .find(|(key, _)| key.eq_ignore_ascii_case(variable))
                            .map(|(_, value)| value)
                    })
                    .ok_or_else(|| {
                        DocketError::new(
                            "invalid_argument",
                            format!("Pipeline variable '{}' is not defined.", variable),
                        )
                    })?;
                return Ok(match value {
                    Value::Char(text) | Value::Date(text) => json!({"kind":"string","value":text}),
                    Value::Num(number) => json!({"kind":"number","value":number}),
                    Value::Logical(flag) => json!({"kind":"boolean","value":flag}),
                    Value::Blank => json!({"kind":"null"}),
                });
            }
            Ok(json!({"kind": "field", "name": name}))
        }
        Expr::AliasField(_, _) => Err(DocketError::new(
            "unsupported",
            "Relation aliases are not supported in server rowset expressions.",
        )),
        Expr::String(text) => Ok(json!({"kind": "string", "value": text})),
        Expr::Number(number) => Ok(json!({"kind": "number", "value": number})),
        Expr::Logical(flag) => Ok(json!({"kind": "boolean", "value": flag})),
        Expr::Binary(left, op, right) => Ok(json!({
            "kind": "binary",
            "op": op.symbol(),
            "left": expr_json(session, left)?,
            "right": expr_json(session, right)?
        })),
        Expr::Unary(op, inner) => Ok(json!({
            "kind": "unary",
            "op": match op {
                super::ast::UnOp::Neg => "-",
                super::ast::UnOp::Not => ".NOT."
            },
            "expr": expr_json(session, inner)?
        })),
        Expr::Call(name, args) => Ok(json!({
            "kind": "call",
            "name": name.to_ascii_uppercase(),
            "args": args
                .iter()
                .map(|arg| expr_json(session, arg))
                .collect::<Result<Vec<_>>>()?
        })),
    }
}

fn stage_json(session: &Session, stage: &PipelineStage) -> Result<Json> {
    match stage {
        PipelineStage::Where(expr) => Ok(json!({
            "kind": "where",
            "expr": expr_json(session, expr)?
        })),
        PipelineStage::Extend(items) => Ok(json!({
            "kind": "extend",
            "items": items
                .iter()
                .map(|(name, expr)| Ok(json!({
                    "name": name,
                    "expr": expr_json(session, expr)?
                })))
                .collect::<Result<Vec<Json>>>()?
        })),
        PipelineStage::Project(columns) => Ok(json!({
            "kind": "project",
            "columns": columns
        })),
        PipelineStage::GroupBy(keys) => Ok(json!({
            "kind": "groupBy",
            "keys": keys
                .iter()
                .map(|(name, expr)| Ok(json!({
                    "name": name,
                    "expr": expr_json(session, expr)?
                })))
                .collect::<Result<Vec<Json>>>()?
        })),
        PipelineStage::Summarize(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (name, expr) in items {
                let Expr::Call(func, args) = expr else {
                    return Err(DocketError::new(
                        "invalid_argument",
                        "SUMMARIZE values must be SUM, COUNT, AVG, MIN, or MAX.",
                    ));
                };
                let agg = func.to_ascii_lowercase();
                if !matches!(agg.as_str(), "sum" | "count" | "avg" | "min" | "max") {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("{} is not a server aggregate.", func),
                    ));
                }
                if args.len() > 1 {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("{} takes at most one argument.", func),
                    ));
                }
                let mut item = Map::new();
                item.insert("name".to_string(), json!(name));
                item.insert("agg".to_string(), json!(agg));
                if let Some(arg) = args.first() {
                    item.insert("expr".to_string(), expr_json(session, arg)?);
                }
                out.push(Json::Object(item));
            }
            Ok(json!({"kind": "summarize", "items": out}))
        }
        PipelineStage::OrderBy(items) => Ok(json!({
            "kind": "orderBy",
            "items": items
                .iter()
                .map(|(expr, desc)| Ok(json!({
                    "expr": expr_json(session, expr)?,
                    "desc": desc
                })))
                .collect::<Result<Vec<Json>>>()?
        })),
        PipelineStage::Limit(count) => Ok(json!({"kind": "limit", "count": count})),
        PipelineStage::Unsupported(name) => Err(DocketError::new(
            "unsupported",
            format!(
                "{} is not implemented in this Docket slice; see handoff 042.",
                name
            ),
        )),
    }
}

fn pipeline_request(session: &Session, pipeline: &Pipeline) -> Result<Json> {
    Ok(json!({
        "protocolVersion": 1,
        "source": {"kind": "table", "table": pipeline.source},
        "exact": session.set.exact,
        "stages": pipeline
            .stages
            .iter()
            .map(|stage| stage_json(session, stage))
            .collect::<Result<Vec<Json>>>()?,
        "limits": {"rows": 100000, "ms": 30000}
    }))
}

fn server_execute(session: &Session, pipeline: &Pipeline) -> Result<(RowSet, usize)> {
    let request = pipeline_request(session, pipeline)?;
    let response = session.store.execute_rowset(&request)?;
    let pushed: Vec<&str> = response
        .get("pushed")
        .and_then(Json::as_array)
        .ok_or_else(|| DocketError::new("wire", "Rowset response is missing 'pushed'."))?
        .iter()
        .filter_map(Json::as_str)
        .collect();
    if pushed.len() > pipeline.stages.len() {
        return Err(DocketError::new(
            "wire",
            "Rowset response pushed more stages than were requested.",
        ));
    }
    for (index, pushed_kind) in pushed.iter().enumerate() {
        if *pushed_kind != stage_kind(&pipeline.stages[index]) {
            return Err(DocketError::new(
                "wire",
                format!(
                    "Rowset response pushed '{}' at stage {}; expected '{}'.",
                    pushed_kind,
                    index,
                    stage_kind(&pipeline.stages[index])
                ),
            ));
        }
    }
    let columns: Vec<RowSetColumn> = response
        .get("columns")
        .and_then(Json::as_array)
        .ok_or_else(|| DocketError::new("wire", "Rowset response is missing 'columns'."))?
        .iter()
        .map(|column| {
            let name = column
                .get("name")
                .and_then(Json::as_str)
                .ok_or_else(|| DocketError::new("wire", "Rowset column is missing 'name'."))?;
            let field_type = match column.get("type").and_then(Json::as_str).unwrap_or("null") {
                "number" => FieldType::Numeric,
                "boolean" => FieldType::Logical,
                "date" => FieldType::Date,
                _ => FieldType::Character,
            };
            Ok(RowSetColumn {
                name: name.to_string(),
                field_type,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let engine_rows = response
        .get("rows")
        .and_then(Json::as_array)
        .ok_or_else(|| DocketError::new("wire", "Rowset response is missing 'rows'."))?;
    let row_count = response
        .get("rowCount")
        .and_then(Json::as_u64)
        .ok_or_else(|| DocketError::new("wire", "Rowset response is missing 'rowCount'."))?;
    if row_count as usize != engine_rows.len() {
        return Err(DocketError::new(
            "wire",
            "Rowset response rowCount does not match rows.",
        ));
    }
    let mut rows = Vec::with_capacity(engine_rows.len());
    for row in engine_rows {
        let Some(values) = row.as_array() else {
            return Err(DocketError::new("wire", "Rowset row is not an array."));
        };
        if values.len() != columns.len() {
            return Err(DocketError::new(
                "wire",
                "Rowset row width does not match columns.",
            ));
        }
        let values = values
            .iter()
            .zip(columns.iter())
            .map(|(value, column)| match value {
                Json::Null => Ok(Value::Blank),
                Json::Bool(flag) => Ok(Value::Logical(*flag)),
                Json::Number(number) => number
                    .as_f64()
                    .filter(|number| number.is_finite())
                    .map(Value::Num)
                    .ok_or_else(|| DocketError::new("wire", "Rowset number is not finite.")),
                Json::String(text) => {
                    if column.field_type == FieldType::Date {
                        Ok(Value::Date(text.clone()))
                    } else {
                        Ok(Value::Char(text.clone()))
                    }
                }
                _ => Err(DocketError::new(
                    "wire",
                    "Rowset cell has an unsupported JSON type.",
                )),
            })
            .collect::<Result<Vec<_>>>()?;
        rows.push(values);
    }
    Ok((RowSet { columns, rows }, pushed.len()))
}

fn apply_stage(session: &Session, data: Data, stage: &PipelineStage) -> Result<Data> {
    match stage {
        PipelineStage::Where(expr) => {
            let Data::Rows(rowset) = data else {
                return Err(stage_error("WHERE after GROUP BY is not supported; use SUMMARIZE/WHERE on a rowset."));
            };
            let mut rows = Vec::new();
            for (index, row) in rowset.rows.iter().enumerate() {
                let value = eval_row(session, &rowset.columns, row, expr, index, rowset.rows.len())?;
                if eval::truthy(&value) {
                    rows.push(row.clone());
                }
            }
            Ok(Data::Rows(RowSet {
                columns: rowset.columns,
                rows,
            }))
        }
        PipelineStage::Extend(items) => {
            let Data::Rows(mut rowset) = data else {
                return Err(stage_error("EXTEND after GROUP BY is not supported."));
            };
            for (name, expr) in items {
                if rowset
                    .columns
                    .iter()
                    .any(|column| column.name.eq_ignore_ascii_case(name))
                {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("EXTEND column '{}' already exists.", name),
                    ));
                }
                let mut values = Vec::with_capacity(rowset.rows.len());
                for (index, row) in rowset.rows.iter().enumerate() {
                    values.push(eval_row(
                        session,
                        &rowset.columns,
                        row,
                        expr,
                        index,
                        rowset.rows.len(),
                    )?);
                }
                let field_type = values
                    .first()
                    .map(infer_type)
                    .unwrap_or(FieldType::Character);
                rowset.columns.push(RowSetColumn {
                    name: name.clone(),
                    field_type,
                });
                for (row, value) in rowset.rows.iter_mut().zip(values) {
                    row.push(value);
                }
            }
            Ok(Data::Rows(rowset))
        }
        PipelineStage::Project(names) => {
            let Data::Rows(rowset) = data else {
                return Err(stage_error("PROJECT after GROUP BY is not supported."));
            };
            let mut indexes = Vec::new();
            let mut columns = Vec::new();
            for name in names {
                let Some(index) = rowset
                    .columns
                    .iter()
                    .position(|column| column.name.eq_ignore_ascii_case(name))
                else {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("PROJECT column '{}' was not found.", name),
                    ));
                };
                if indexes.contains(&index) {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("PROJECT column '{}' appears more than once.", name),
                    ));
                }
                indexes.push(index);
                columns.push(rowset.columns[index].clone());
            }
            let rows = rowset
                .rows
                .into_iter()
                .map(|row| indexes.iter().map(|index| row[*index].clone()).collect())
                .collect();
            Ok(Data::Rows(RowSet { columns, rows }))
        }
        PipelineStage::GroupBy(keys) => {
            let Data::Rows(source) = data else {
                return Err(stage_error("Only one GROUP BY is supported."));
            };
            let mut key_columns = Vec::new();
            let mut key_names = Vec::new();
            for (name, _) in keys {
                if key_names
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(name))
                {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("GROUP BY key '{}' appears more than once.", name),
                    ));
                }
                key_names.push(name.clone());
                key_columns.push(RowSetColumn {
                    name: name.clone(),
                    field_type: FieldType::Character,
                });
            }
            let mut grouped: BTreeMap<String, Group> = BTreeMap::new();
            for (index, row) in source.rows.iter().enumerate() {
                let mut key_values = Vec::with_capacity(keys.len());
                for (_, expr) in keys {
                    key_values.push(eval_row(
                        session,
                        &source.columns,
                        row,
                        expr,
                        index,
                        source.rows.len(),
                    )?);
                }
                let signature = key_values
                    .iter()
                    .map(value_key)
                    .collect::<Vec<_>>()
                    .join("\u{1f}");
                grouped
                    .entry(signature)
                    .or_insert_with(|| Group {
                        keys: key_values,
                        rows: Vec::new(),
                    })
                    .rows
                    .push(row.clone());
            }
            let groups: Vec<Group> = grouped.into_values().collect();
            for (column, index) in key_columns.iter_mut().zip(0..) {
                if let Some(first) = groups.first() {
                    column.field_type = infer_type(&first.keys[index]);
                }
            }
            Ok(Data::Groups {
                source_columns: source.columns,
                key_columns,
                groups,
            })
        }
        PipelineStage::Summarize(items) => {
            let (source_columns, key_columns, groups) = match data {
                Data::Groups {
                    source_columns,
                    key_columns,
                    groups,
                } => (source_columns, key_columns, groups),
                Data::Rows(rows) => (
                    rows.columns,
                    Vec::new(),
                    vec![Group {
                        keys: Vec::new(),
                        rows: rows.rows,
                    }],
                ),
            };
            let mut summary_columns = Vec::new();
            for (name, _) in items {
                if summary_columns
                    .iter()
                    .any(|column: &RowSetColumn| column.name.eq_ignore_ascii_case(name))
                    || key_columns
                        .iter()
                        .any(|column| column.name.eq_ignore_ascii_case(name))
                {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("SUMMARIZE name '{}' already exists.", name),
                    ));
                }
                summary_columns.push(RowSetColumn {
                    name: name.clone(),
                    field_type: FieldType::Numeric,
                });
            }
            let mut rows = Vec::with_capacity(groups.len());
            for group in &groups {
                let mut row = group.keys.clone();
                for (index, (_, expr)) in items.iter().enumerate() {
                    let value = aggregate(session, &source_columns, &group.rows, expr)?;
                    summary_columns[index].field_type = infer_type(&value);
                    row.push(value);
                }
                rows.push(row);
            }
            let mut columns = key_columns;
            columns.extend(summary_columns);
            Ok(Data::Rows(RowSet { columns, rows }))
        }
        PipelineStage::OrderBy(items) => {
            let (rowset, order_keys) = match data {
                Data::Rows(rowset) => {
                    let mut order_keys = Vec::with_capacity(rowset.rows.len());
                    for (index, row) in rowset.rows.iter().enumerate() {
                        let mut keys = Vec::with_capacity(items.len());
                        for (expr, _) in items {
                            keys.push(eval_row(
                                session,
                                &rowset.columns,
                                row,
                                expr,
                                index,
                                rowset.rows.len(),
                            )?);
                        }
                        order_keys.push(keys);
                    }
                    (rowset, order_keys)
                }
                Data::Groups {
                    key_columns,
                    groups,
                    ..
                } => {
                    let rowset = RowSet {
                        columns: key_columns,
                        rows: groups.into_iter().map(|group| group.keys).collect(),
                    };
                    let mut order_keys = Vec::with_capacity(rowset.rows.len());
                    for (index, row) in rowset.rows.iter().enumerate() {
                        let mut keys = Vec::with_capacity(items.len());
                        for (expr, _) in items {
                            keys.push(eval_row(
                                session,
                                &rowset.columns,
                                row,
                                expr,
                                index,
                                rowset.rows.len(),
                            )?);
                        }
                        order_keys.push(keys);
                    }
                    (rowset, order_keys)
                }
            };
            let mut order: Vec<usize> = (0..rowset.rows.len()).collect();
            order.sort_by(|left, right| {
                for (index, (_, descending)) in items.iter().enumerate() {
                    let ordering = compare_values(
                        &order_keys[*left][index],
                        &order_keys[*right][index],
                    );
                    let ordering = if *descending {
                        ordering.reverse()
                    } else {
                        ordering
                    };
                    if ordering != Ordering::Equal {
                        return ordering;
                    }
                }
                left.cmp(right)
            });
            let rows = order
                .into_iter()
                .map(|index| rowset.rows[index].clone())
                .collect();
            Ok(Data::Rows(RowSet {
                columns: rowset.columns,
                rows,
            }))
        }
        PipelineStage::Limit(count) => match data {
            Data::Rows(rowset) => Ok(Data::Rows(RowSet {
                rows: rowset.rows.into_iter().take(*count).collect(),
                ..rowset
            })),
            Data::Groups {
                source_columns,
                key_columns,
                groups,
            } => Ok(Data::Groups {
                source_columns,
                key_columns,
                groups: groups.into_iter().take(*count).collect(),
            }),
        },
        PipelineStage::Unsupported(name) => Err(DocketError::new(
            "unsupported",
            format!(
                "{} is not implemented in the Docket client slice; see handoff 042 for server semantics.",
                name
            ),
        )),
    }
}

fn aggregate(
    session: &Session,
    columns: &[RowSetColumn],
    rows: &[Vec<Value>],
    expr: &Expr,
) -> Result<Value> {
    let Expr::Call(name, args) = expr else {
        return Err(DocketError::new(
            "invalid_argument",
            "SUMMARIZE values must be SUM, COUNT, AVG, MIN, or MAX.",
        ));
    };
    let upper = name.to_ascii_uppercase();
    match upper.as_str() {
        "COUNT" => {
            if args.len() > 1 {
                return Err(DocketError::new(
                    "invalid_argument",
                    "COUNT takes zero or one argument.",
                ));
            }
            let mut count = 0usize;
            for (index, row) in rows.iter().enumerate() {
                if args.is_empty() {
                    count += 1;
                } else {
                    let value = eval_row(session, columns, row, &args[0], index, rows.len())?;
                    if !matches!(value, Value::Blank) {
                        count += 1;
                    }
                }
            }
            Ok(Value::Num(count as f64))
        }
        "SUM" | "AVG" => {
            if args.len() != 1 {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("{} takes one argument.", upper),
                ));
            }
            let mut total = 0.0;
            let mut count = 0usize;
            for (index, row) in rows.iter().enumerate() {
                let value = eval_row(session, columns, row, &args[0], index, rows.len())?;
                match value {
                    Value::Num(number) => {
                        total += number;
                        count += 1;
                    }
                    Value::Blank => {}
                    _ => {
                        return Err(DocketError::new(
                            "invalid_argument",
                            format!("{} needs numeric values.", upper),
                        ))
                    }
                }
            }
            if upper == "AVG" && count == 0 {
                Ok(Value::Num(0.0))
            } else if upper == "AVG" {
                Ok(Value::Num(total / count as f64))
            } else {
                Ok(Value::Num(total))
            }
        }
        "MIN" | "MAX" => {
            if args.len() != 1 {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("{} takes one argument.", upper),
                ));
            }
            let mut chosen: Option<Value> = None;
            for (index, row) in rows.iter().enumerate() {
                let value = eval_row(session, columns, row, &args[0], index, rows.len())?;
                if matches!(value, Value::Blank) {
                    continue;
                }
                let replace = match &chosen {
                    None => true,
                    Some(current) => {
                        let ordering = compare_values(&value, current);
                        if upper == "MIN" {
                            ordering == Ordering::Less
                        } else {
                            ordering == Ordering::Greater
                        }
                    }
                };
                if replace {
                    chosen = Some(value);
                }
            }
            Ok(chosen.unwrap_or(Value::Blank))
        }
        _ => Err(DocketError::new(
            "invalid_argument",
            format!("{} is not an aggregate for SUMMARIZE.", name),
        )),
    }
}

fn eval_row(
    session: &Session,
    columns: &[RowSetColumn],
    values: &[Value],
    expr: &Expr,
    index: usize,
    total: usize,
) -> Result<Value> {
    let def = table_def(columns);
    let mut row = Row::new(values.first().map(Value::text).unwrap_or_default());
    for (column, value) in columns.iter().zip(values) {
        row.values.insert(column.name.clone(), value.clone());
    }
    let ctx = Context {
        row: Some(&row),
        def: &def,
        exact: session.set.exact,
        recno: index + 1,
        reccount: total,
        found: false,
        deleted: false,
        bof: index == 0,
        eof: index + 1 >= total,
        vars: Some(&session.vars),
        relations: None,
        tables: None,
    };
    eval::eval(expr, &ctx)
}

fn table_def(columns: &[RowSetColumn]) -> TableDef {
    let fields = columns
        .iter()
        .map(|column| FieldDef::new(&column.name, column.field_type, 0, 0, FieldRole::Attribute))
        .collect();
    TableDef {
        table: "rowset".to_string(),
        key: columns
            .first()
            .map(|column| column.name.clone())
            .unwrap_or_default(),
        fields,
        indexes: Vec::new(),
        row_count: 0,
        deleted_count: 0,
    }
}

fn infer_type(value: &Value) -> FieldType {
    match value {
        Value::Num(_) => FieldType::Numeric,
        Value::Date(_) => FieldType::Date,
        Value::Logical(_) => FieldType::Logical,
        _ => FieldType::Character,
    }
}

fn value_key(value: &Value) -> String {
    match value {
        Value::Num(number) => format!("n:{:016x}", number.to_bits()),
        Value::Logical(flag) => format!("l:{flag}"),
        Value::Date(text) => format!("d:{text}"),
        Value::Char(text) => format!("c:{text}"),
        Value::Blank => "b:".to_string(),
    }
}

fn compare_values(left: &Value, right: &Value) -> Ordering {
    match (left, right) {
        (Value::Num(a), Value::Num(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        (Value::Logical(a), Value::Logical(b)) => a.cmp(b),
        _ => left.text().cmp(&right.text()),
    }
}

fn stage_error(message: &str) -> DocketError {
    DocketError::new("invalid_argument", message)
}
