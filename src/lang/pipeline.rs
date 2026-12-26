//! Parser for the read-only rowset pipeline (`LOCAL name := table |> ...`).
//!
//! The pipeline is intentionally parsed from its source text rather than the
//! normal command lexer: `|>` and `:=` are pipeline punctuation, and each stage
//! contains ordinary Docket expressions.

use super::ast::{Command, Expr, Pipeline, PipelineStage};
use super::parser;
use crate::error::{DocketError, Result};

pub fn parse_local(input: &str) -> Result<Option<Command>> {
    let trimmed = input.trim();
    let upper = trimmed.to_ascii_uppercase();
    if upper != "LOCAL" && !upper.starts_with("LOCAL ") {
        return Ok(None);
    }
    if trimmed.contains(['\n', '\r']) {
        return Err(DocketError::new(
            "invalid_argument",
            "A pipeline must be on one line; put each pipeline in its own LOCAL statement.",
        ));
    }
    let rest = trimmed[5..].trim_start();
    let (name, rest) = rest.split_once(":=").ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            "LOCAL needs a name and ':=', for example LOCAL q := sales |> LIMIT(10).",
        )
    })?;
    let name = name.trim();
    if !valid_name(name) {
        return Err(DocketError::new(
            "invalid_argument",
            format!("'{}' is not a valid rowset name.", name),
        ));
    }
    Ok(Some(Command::Local {
        name: name.to_string(),
        pipeline: parse_pipeline(rest.trim())?,
    }))
}

pub fn parse_list_rowset(input: &str) -> Result<Option<Command>> {
    let trimmed = input.trim();
    let upper = trimmed.to_ascii_uppercase();
    if upper != "LIST ROWSET" && !upper.starts_with("LIST ROWSET ") {
        return Ok(None);
    }
    let name = trimmed[11..].trim();
    if !valid_name(name) {
        return Err(DocketError::new(
            "invalid_argument",
            "LIST ROWSET needs a rowset name.",
        ));
    }
    Ok(Some(Command::ListRowSet(name.to_string())))
}

pub fn parse_pipeline(input: &str) -> Result<Pipeline> {
    let parts = split_top_level(input, "|>")?;
    if parts.is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            "A pipeline needs a source table.",
        ));
    }
    let source = parts[0].trim();
    if source.is_empty() || !valid_name(source) || parts[0].contains(['(', ')']) {
        return Err(DocketError::new(
            "invalid_argument",
            format!("'{}' is not a source table.", source),
        ));
    }
    let mut stages = Vec::new();
    for part in &parts[1..] {
        stages.push(parse_stage(part.trim())?);
    }
    if stages.is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            "A pipeline needs at least one stage.",
        ));
    }
    Ok(Pipeline {
        source: source.to_string(),
        stages,
    })
}

fn parse_stage(text: &str) -> Result<PipelineStage> {
    let open = text.find('(').ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            format!("Pipeline stage '{}' needs parentheses.", text),
        )
    })?;
    let head = text[..open].trim().to_ascii_uppercase();
    let rest = text[open..].trim();
    let (args, tail) = take_parens(rest).ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            format!("Pipeline stage '{}' has unbalanced parentheses.", head),
        )
    })?;
    if !tail.trim().is_empty() {
        return Err(DocketError::new(
            "invalid_argument",
            format!("Unexpected text after {} stage: '{}'.", head, tail.trim()),
        ));
    }
    match head.as_str() {
        "WHERE" => Ok(PipelineStage::Where(parser::parse_expression(args.trim())?)),
        "EXTEND" => {
            let mut items = Vec::new();
            for item in split_top_level(args, ",")? {
                let (name, expr) = assignment(&item)?;
                items.push((name, expr));
            }
            Ok(PipelineStage::Extend(items))
        }
        "PROJECT" => {
            let mut columns = Vec::new();
            for column in split_top_level(args, ",")? {
                let column = column.trim();
                if !valid_name(column) {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("'{}' is not a column name.", column),
                    ));
                }
                columns.push(column.to_string());
            }
            if columns.is_empty() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "PROJECT needs at least one column.",
                ));
            }
            Ok(PipelineStage::Project(columns))
        }
        "GROUP BY" => {
            let mut keys = Vec::new();
            for item in split_top_level(args, ",")? {
                let (name, expr) = if item.contains(":=") {
                    assignment(&item)?
                } else {
                    let expr = parser::parse_expression(item.trim())?;
                    (expr.render(), expr)
                };
                keys.push((name, expr));
            }
            if keys.is_empty() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "GROUP BY needs at least one key.",
                ));
            }
            Ok(PipelineStage::GroupBy(keys))
        }
        "SUMMARIZE" => {
            let mut items = Vec::new();
            for item in split_top_level(args, ",")? {
                let (name, expr) = assignment(&item)?;
                items.push((name, expr));
            }
            if items.is_empty() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "SUMMARIZE needs at least one aggregate.",
                ));
            }
            Ok(PipelineStage::Summarize(items))
        }
        "ORDER BY" => {
            let mut items = Vec::new();
            for item in split_top_level(args, ",")? {
                let item = item.trim();
                let upper = item.to_ascii_uppercase();
                let (expr_text, descending) = if upper.ends_with(" DESC") {
                    (&item[..item.len() - 5], true)
                } else if upper.ends_with(" ASC") {
                    (&item[..item.len() - 4], false)
                } else {
                    (item, false)
                };
                if expr_text.trim().is_empty() {
                    return Err(DocketError::new(
                        "invalid_argument",
                        "ORDER BY needs an expression.",
                    ));
                }
                items.push((parser::parse_expression(expr_text.trim())?, descending));
            }
            if items.is_empty() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "ORDER BY needs at least one expression.",
                ));
            }
            Ok(PipelineStage::OrderBy(items))
        }
        "LIMIT" => {
            let count = args.trim().parse::<usize>().map_err(|_| {
                DocketError::new("invalid_argument", "LIMIT needs a positive integer.")
            })?;
            Ok(PipelineStage::Limit(count))
        }
        "LOOKUP" => Ok(PipelineStage::Unsupported("LOOKUP")),
        "WINDOW" => Ok(PipelineStage::Unsupported("WINDOW")),
        other => Err(DocketError::new(
            "invalid_argument",
            format!("Unknown pipeline stage '{}'.", other),
        )),
    }
}

fn assignment(item: &str) -> Result<(String, Expr)> {
    let (name, expr) = item.split_once(":=").ok_or_else(|| {
        DocketError::new(
            "invalid_argument",
            format!("'{}' needs 'name := expression'.", item.trim()),
        )
    })?;
    let name = name.trim();
    if !valid_name(name) {
        return Err(DocketError::new(
            "invalid_argument",
            format!("'{}' is not a valid output name.", name),
        ));
    }
    Ok((name.to_string(), parser::parse_expression(expr.trim())?))
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn take_parens(text: &str) -> Option<(&str, &str)> {
    let mut chars = text.char_indices();
    let (first_index, first) = chars.next()?;
    if first != '(' {
        return None;
    }
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (index, ch) in text.char_indices().skip(1) {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                return Some((&text[first_index + 1..index], &text[index + 1..]));
            }
            depth -= 1;
        }
    }
    None
}

fn split_top_level(text: &str, delimiter: &str) -> Result<Vec<String>> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        let ch = bytes[index] as char;
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            index += ch.len_utf8();
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            index += 1;
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                return Err(DocketError::new(
                    "invalid_argument",
                    "Unbalanced parentheses in pipeline.",
                ));
            }
            depth -= 1;
        }
        if depth == 0 && text[index..].starts_with(delimiter) {
            parts.push(text[start..index].to_string());
            index += delimiter.len();
            start = index;
            continue;
        }
        index += ch.len_utf8();
    }
    if depth != 0 || quote.is_some() {
        return Err(DocketError::new(
            "invalid_argument",
            "Unbalanced quotes or parentheses in pipeline.",
        ));
    }
    parts.push(text[start..].to_string());
    Ok(parts)
}
