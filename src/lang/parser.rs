//! Command and expression parser.

use super::ast::*;
use super::lexer::{lex, Token};
use crate::error::{DocketError, Result};

pub fn parse(input: &str) -> Result<Command> {
    if let Some(command) = super::pipeline::parse_local(input)? {
        return Ok(command);
    }
    if let Some(command) = super::pipeline::parse_list_rowset(input)? {
        return Ok(command);
    }
    let input = quote_file_clause(input, "APPEND", "FROM");
    let input = quote_file_clause(&input, "COPY", "TO");
    let tokens = lex(&input)?;
    let mut parser = Parser { tokens, index: 0 };
    let command = parser.command()?;
    parser.expect_eof()?;
    Ok(command)
}

/// Quote an unquoted `APPEND FROM` filename before lexing, so paths with
/// `/`, `\`, `:` and dots work. Filenames containing spaces must be quoted.
fn quote_file_clause(input: &str, verb: &str, connector: &str) -> String {
    let trimmed = input.trim_start();
    let upper = trimmed.to_ascii_uppercase();
    if !upper.starts_with(verb) {
        return input.to_string();
    }
    let after_verb = &trimmed[verb.len()..];
    if after_verb
        .chars()
        .next()
        .map(|ch| !ch.is_whitespace())
        .unwrap_or(true)
    {
        return input.to_string();
    }
    let rest = after_verb.trim_start();
    let rest_upper = rest.to_ascii_uppercase();
    if !rest_upper.starts_with(connector)
        || rest[connector.len()..]
            .chars()
            .next()
            .map(|ch| !ch.is_whitespace())
            .unwrap_or(true)
    {
        return input.to_string();
    }
    let after_connector = rest[connector.len()..].trim_start();
    if after_connector.is_empty()
        || after_connector.starts_with('"')
        || after_connector.starts_with('\'')
    {
        return input.to_string();
    }
    let end = after_connector
        .find(char::is_whitespace)
        .unwrap_or(after_connector.len());
    let file = &after_connector[..end];
    if file.is_empty() {
        return input.to_string();
    }
    let tail = &after_connector[end..];
    format!(
        "{} {} \"{}\"{}",
        verb,
        connector,
        file.replace('"', "\"\""),
        tail
    )
}

/// Parse a bare expression (used by `IF`, `DO WHILE` and assignment lines).
pub fn parse_expression(input: &str) -> Result<Expr> {
    let tokens = lex(input)?;
    let mut parser = Parser { tokens, index: 0 };
    let expr = parser.expr()?;
    parser.expect_eof()?;
    Ok(expr)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn next(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        self.index += 1;
        token
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), Token::Eof)
    }

    fn expect_eof(&self) -> Result<()> {
        if self.at_eof() {
            Ok(())
        } else {
            Err(self.unexpected(self.peek()))
        }
    }

    fn unexpected(&self, token: &Token) -> DocketError {
        DocketError::new("invalid_argument", format!("Unexpected token: {:?}", token))
    }

    fn take_word(&mut self) -> Result<String> {
        match self.next() {
            Token::Word(word) => Ok(word),
            other => Err(self.unexpected(&other)),
        }
    }

    fn optional_word(&mut self) -> Option<String> {
        if let Token::Word(word) = self.peek() {
            let word = word.clone();
            self.next();
            Some(word)
        } else {
            None
        }
    }

    fn eat_word(&mut self, word: &str) -> bool {
        if let Token::Word(current) = self.peek() {
            if current.eq_ignore_ascii_case(word) {
                self.next();
                return true;
            }
        }
        false
    }

    fn number(&mut self) -> Result<usize> {
        match self.next() {
            Token::Number(number) if number.fract() == 0.0 && number >= 0.0 => Ok(number as usize),
            other => Err(self.unexpected(&other)),
        }
    }

    fn command(&mut self) -> Result<Command> {
        let token = self.next();
        match token {
            Token::Word(verb) => self.command_verb(&verb.to_ascii_uppercase()),
            Token::Question => self.print(true),
            Token::DoubleQuestion => self.print(false),
            other => Err(self.unexpected(&other)),
        }
    }

    fn command_verb(&mut self, verb: &str) -> Result<Command> {
        match verb {
            "USE" => self.use_command(),
            "SELECT" => self.select_command(),
            "CLOSE" => self.close_command(),
            "LIST" => Ok(Command::List(self.display_options()?)),
            "DISPLAY" => Ok(Command::Display(self.display_options()?)),
            "GO" | "GOTO" => self.go_command(),
            "SKIP" => self.skip_command(),
            "SET" => self.set_command(),
            "STORE" => self.store_command(),
            "ACCEPT" => self.input_command(false),
            "INPUT" => self.input_command(true),
            "SUM" => self.aggregate_command(AggKind::Sum),
            "AVERAGE" => self.aggregate_command(AggKind::Average),
            "COUNT" => self.aggregate_command(AggKind::Count),
            "SEEK" => Ok(Command::Seek(self.expr()?)),
            "LOCATE" => {
                self.eat_word("FOR");
                Ok(Command::Locate(self.expr()?))
            }
            "CONTINUE" => {
                self.expect_eof()?;
                Ok(Command::Continue)
            }
            "APPEND" => self.append_command(),
            "COPY" => self.copy_command(),
            "REPLACE" => self.replace_command(),
            "DELETE" => self.delete_or_recall(true),
            "RECALL" => self.delete_or_recall(false),
            other => Err(DocketError::new(
                "invalid_argument",
                format!("Unrecognized command verb: {}", other),
            )),
        }
    }

    fn use_command(&mut self) -> Result<Command> {
        let mut table = None;
        if let Token::Word(word) = self.peek() {
            let upper = word.to_ascii_uppercase();
            if upper != "ALIAS" && upper != "INDEX" {
                table = Some(word.clone());
                self.next();
            }
        }

        let mut alias = None;
        let mut index = None;
        loop {
            if self.eat_word("ALIAS") {
                alias = Some(self.take_word()?);
            } else if self.eat_word("INDEX") {
                index = Some(self.take_word()?);
            } else if self.at_eof() {
                break;
            } else {
                return Err(self.unexpected(self.peek()));
            }
        }

        Ok(Command::Use {
            table,
            alias,
            index,
        })
    }

    fn select_command(&mut self) -> Result<Command> {
        let token = self.next();
        let name = match token {
            Token::Word(word) => word,
            Token::Number(number) if number.fract() == 0.0 && number >= 0.0 => {
                (number as usize).to_string()
            }
            other => return Err(self.unexpected(&other)),
        };
        Ok(Command::Select(name))
    }

    fn close_command(&mut self) -> Result<Command> {
        let mut all = false;
        if let Token::Word(word) = self.peek() {
            let upper = word.to_ascii_uppercase();
            match upper.as_str() {
                "ALL" | "DATABASES" => {
                    all = true;
                    self.next();
                }
                "INDEXES" => {
                    self.next();
                }
                _ => return Err(self.unexpected(self.peek())),
            }
        }
        Ok(Command::Close { all })
    }

    fn go_command(&mut self) -> Result<Command> {
        match self.next() {
            Token::Word(word) if word.eq_ignore_ascii_case("TOP") => Ok(Command::Go(GoTarget::Top)),
            Token::Word(word) if word.eq_ignore_ascii_case("BOTTOM") => {
                Ok(Command::Go(GoTarget::Bottom))
            }
            Token::Number(number) if number.fract() == 0.0 && number > 0.0 => {
                Ok(Command::Go(GoTarget::Record(number as usize)))
            }
            other => Err(self.unexpected(&other)),
        }
    }

    fn skip_command(&mut self) -> Result<Command> {
        let mut amount = 1i64;
        if let Token::Op(op) = self.peek() {
            if op == "-" || op == "+" {
                let sign = if op == "-" { -1 } else { 1 };
                self.next();
                amount = sign * self.number()? as i64;
                return Ok(Command::Skip(amount));
            }
        }
        if let Token::Number(number) = self.peek() {
            amount = *number as i64;
            self.next();
        }
        Ok(Command::Skip(amount))
    }

    fn set_command(&mut self) -> Result<Command> {
        let option = self.take_word()?.to_ascii_uppercase();
        match option.as_str() {
            "ORDER" => {
                self.eat_word("TO");
                self.eat_word("TAG");
                Ok(Command::SetOrder(self.optional_word()))
            }
            "INDEX" => {
                self.eat_word("TO");
                let name = self.optional_word().ok_or_else(|| {
                    DocketError::new("invalid_argument", "SET INDEX needs a name.")
                })?;
                Ok(Command::SetOrder(Some(name)))
            }
            "FILTER" => {
                self.eat_word("TO");
                let expr = if self.at_eof() {
                    None
                } else {
                    Some(self.expr()?)
                };
                Ok(Command::SetFilter(expr))
            }
            "DELETE" | "DELETED" => Ok(Command::SetDeleted(self.bool_option()?)),
            "EXACT" => Ok(Command::SetExact(self.bool_option()?)),
            "HEADING" => Ok(Command::SetHeading(self.bool_option()?)),
            "CENTURY" => Ok(Command::SetCentury(self.bool_option()?)),
            "TALK" => Ok(Command::SetTalk(self.bool_option()?)),
            "RELATION" => {
                self.eat_word("TO");
                if self.at_eof() {
                    return Ok(Command::SetRelation {
                        expression: None,
                        into: None,
                    });
                }
                let expression = self.expr()?;
                let into = if self.eat_word("INTO") {
                    Some(self.take_word()?)
                } else {
                    return Err(DocketError::new(
                        "invalid_argument",
                        "SET RELATION needs INTO <alias>.",
                    ));
                };
                self.eat_word("ADDITIVE");
                Ok(Command::SetRelation {
                    expression: Some(expression),
                    into,
                })
            }
            other => Err(DocketError::new(
                "invalid_argument",
                format!("Unrecognized SET option: {}", other),
            )),
        }
    }

    fn bool_option(&mut self) -> Result<bool> {
        match self.next() {
            Token::Logical(flag) => Ok(flag),
            Token::Word(word) => match word.to_ascii_uppercase().as_str() {
                "ON" | "YES" | "TRUE" => Ok(true),
                "OFF" | "NO" | "FALSE" => Ok(false),
                _ => Err(DocketError::new(
                    "invalid_argument",
                    format!("Expected ON or OFF, got '{}'.", word),
                )),
            },
            other => Err(self.unexpected(&other)),
        }
    }

    fn input_command(&mut self, input: bool) -> Result<Command> {
        let prompt = if !self.at_eof()
            && !matches!(self.peek(), Token::Word(word) if word.eq_ignore_ascii_case("TO"))
        {
            Some(self.expr()?)
        } else {
            None
        };
        if !self.eat_word("TO") {
            return Err(DocketError::new(
                "invalid_argument",
                "ACCEPT/INPUT expects [prompt] TO <variable>.",
            ));
        }
        let name = self.take_word()?;
        Ok(if input {
            Command::Input { prompt, name }
        } else {
            Command::Accept { prompt, name }
        })
    }

    fn store_command(&mut self) -> Result<Command> {
        let expr = self.expr()?;
        if !self.eat_word("TO") {
            return Err(DocketError::new(
                "invalid_argument",
                "STORE expects <expression> TO <variable>.",
            ));
        }
        let name = self.take_word()?;
        Ok(Command::Store { name, expr })
    }

    fn aggregate_command(&mut self, kind: AggKind) -> Result<Command> {
        let mut options = WriteOptions::default();
        self.write_scope(&mut options)?;

        let mut exprs = Vec::new();
        if kind != AggKind::Count {
            loop {
                exprs.push(self.expr()?);
                if matches!(self.peek(), Token::Comma) {
                    self.next();
                } else {
                    break;
                }
            }
        }

        let mut vars = Vec::new();
        if self.eat_word("TO") {
            loop {
                vars.push(self.take_word()?);
                if matches!(self.peek(), Token::Comma) {
                    self.next();
                } else {
                    break;
                }
            }
        }

        self.write_options_tail(&mut options)?;
        Ok(Command::Aggregate {
            kind,
            exprs,
            vars,
            options,
        })
    }

    fn append_command(&mut self) -> Result<Command> {
        if self.eat_word("BLANK") {
            if !self.at_eof() {
                return Err(self.unexpected(self.peek()));
            }
            return Ok(Command::Append { blank: true });
        }
        if !self.eat_word("FROM") {
            if self.at_eof() {
                return Err(DocketError::new(
                    "invalid_argument",
                    "APPEND expects BLANK or FROM <file>.",
                ));
            }
            return Err(self.unexpected(self.peek()));
        }
        let file = match self.next() {
            Token::String(text) => text,
            Token::Word(word) => word,
            other => return Err(self.unexpected(&other)),
        };

        if self.eat_word("TYPE") && !self.eat_word("DELIMITER") {
            return Err(DocketError::new(
                "invalid_argument",
                "Only TYPE DELIMITER is supported.",
            ));
        }

        let mut delimiter = ',';
        if self.eat_word("DELIMITER") {
            if matches!(self.peek(), Token::Op(op) if op == "=") {
                self.next();
            }
            let value = match self.next() {
                Token::String(text) => text,
                Token::Word(word) => word,
                other => return Err(self.unexpected(&other)),
            };
            let chars: Vec<char> = value.chars().collect();
            if chars.len() != 1 {
                return Err(DocketError::new(
                    "invalid_argument",
                    "DELIMITER must be a single character.",
                ));
            }
            delimiter = chars[0];
        }
        if !self.at_eof() {
            return Err(self.unexpected(self.peek()));
        }
        Ok(Command::AppendFrom { file, delimiter })
    }

    fn copy_command(&mut self) -> Result<Command> {
        if !self.eat_word("TO") {
            return Err(DocketError::new(
                "invalid_argument",
                "COPY expects TO <file>.",
            ));
        }
        let file = match self.next() {
            Token::String(text) => text,
            Token::Word(word) => word,
            other => return Err(self.unexpected(&other)),
        };
        if self.eat_word("TYPE") && !(self.eat_word("DELIMITED") || self.eat_word("DELIMITER")) {
            return Err(DocketError::new(
                "invalid_argument",
                "Only TYPE DELIMITED is supported.",
            ));
        }
        let mut delimiter = ',';
        if self.eat_word("DELIMITER") {
            if matches!(self.peek(), Token::Op(op) if op == "=") {
                self.next();
            }
            let value = match self.next() {
                Token::String(text) => text,
                Token::Word(word) => word,
                other => return Err(self.unexpected(&other)),
            };
            let chars: Vec<char> = value.chars().collect();
            if chars.len() != 1 {
                return Err(DocketError::new(
                    "invalid_argument",
                    "DELIMITER must be a single character.",
                ));
            }
            delimiter = chars[0];
        }
        if !self.at_eof() {
            return Err(self.unexpected(self.peek()));
        }
        Ok(Command::CopyTo { file, delimiter })
    }

    fn replace_command(&mut self) -> Result<Command> {
        let mut options = WriteOptions::default();
        self.write_scope(&mut options)?;

        let mut assignments = Vec::new();
        loop {
            let field = self.take_word()?;
            if !self.eat_word("WITH") {
                return Err(DocketError::new(
                    "invalid_argument",
                    "REPLACE expects <field> WITH <expression>.",
                ));
            }
            let expr = self.expr()?;
            assignments.push((field, expr));
            if matches!(self.peek(), Token::Comma) {
                self.next();
            } else {
                break;
            }
        }

        self.write_options_tail(&mut options)?;
        Ok(Command::Replace {
            assignments,
            options,
        })
    }

    fn delete_or_recall(&mut self, delete: bool) -> Result<Command> {
        let mut options = WriteOptions::default();
        self.write_scope(&mut options)?;
        self.write_options_tail(&mut options)?;
        Ok(if delete {
            Command::Delete(options)
        } else {
            Command::Recall(options)
        })
    }

    fn write_scope(&mut self, options: &mut WriteOptions) -> Result<()> {
        loop {
            let Some(word) = (match self.peek() {
                Token::Word(word) => Some(word.clone()),
                _ => None,
            }) else {
                break;
            };
            match word.to_ascii_uppercase().as_str() {
                "ALL" => {
                    self.next();
                    options.scope = Some(Scope::All);
                }
                "REST" => {
                    self.next();
                    options.scope = Some(Scope::Rest);
                }
                "NEXT" => {
                    self.next();
                    options.scope = Some(Scope::Next(self.number()?));
                }
                "RECORD" => {
                    self.next();
                    options.scope = Some(Scope::Record(self.number()?));
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn write_options_tail(&mut self, options: &mut WriteOptions) -> Result<()> {
        loop {
            if self.eat_word("FOR") {
                options.filter = Some(self.expr()?);
            } else if self.eat_word("WHILE") {
                options.while_cond = Some(self.expr()?);
            } else if self.at_eof() {
                break;
            } else {
                return Err(self.unexpected(self.peek()));
            }
        }
        Ok(())
    }

    fn print(&mut self, newline: bool) -> Result<Command> {
        let mut exprs = Vec::new();
        while !self.at_eof() {
            exprs.push(self.expr()?);
            if matches!(self.peek(), Token::Comma) {
                self.next();
            } else if !self.at_eof() {
                return Err(self.unexpected(self.peek()));
            }
        }
        Ok(Command::Print { exprs, newline })
    }

    fn display_options(&mut self) -> Result<DisplayOptions> {
        let mut options = DisplayOptions::default();
        loop {
            match self.peek().clone() {
                Token::Eof => break,
                Token::Word(word) => {
                    let upper = word.to_ascii_uppercase();
                    self.next();
                    match upper.as_str() {
                        "FIELDS" => options.fields = Some(self.field_list()?),
                        "FOR" => options.filter = Some(self.expr()?),
                        "WHILE" => options.while_cond = Some(self.expr()?),
                        "OFF" => options.off = true,
                        "ALL" => options.scope = Some(Scope::All),
                        "REST" => options.scope = Some(Scope::Rest),
                        "NEXT" => options.scope = Some(Scope::Next(self.number()?)),
                        "RECORD" => options.scope = Some(Scope::Record(self.number()?)),
                        other => {
                            return Err(DocketError::new(
                                "invalid_argument",
                                format!("Unrecognized clause: {}", other),
                            ))
                        }
                    }
                }
                other => return Err(self.unexpected(&other)),
            }
        }
        Ok(options)
    }

    fn field_list(&mut self) -> Result<Vec<Expr>> {
        let mut fields = vec![self.expr()?];
        while matches!(self.peek(), Token::Comma) {
            self.next();
            fields.push(self.expr()?);
        }
        Ok(fields)
    }

    fn expr(&mut self) -> Result<Expr> {
        self.binary(0)
    }

    fn binary(&mut self, min_precedence: u8) -> Result<Expr> {
        let mut left = self.unary()?;
        loop {
            let Some((op, precedence)) = self.peek_binary() else {
                break;
            };
            if precedence < min_precedence {
                break;
            }
            self.next();
            let right = self.binary(precedence + 1)?;
            left = Expr::Binary(Box::new(left), op, Box::new(right));
        }
        Ok(left)
    }

    fn peek_binary(&self) -> Option<(BinOp, u8)> {
        match self.peek() {
            Token::Op(op) => match op.as_str() {
                "+" => Some((BinOp::Add, 4)),
                "-" => Some((BinOp::Sub, 4)),
                "*" => Some((BinOp::Mul, 5)),
                "/" => Some((BinOp::Div, 5)),
                "%" => Some((BinOp::Mod, 5)),
                "=" => Some((BinOp::Eq, 3)),
                "==" => Some((BinOp::ExactEq, 3)),
                "<>" | "!=" => Some((BinOp::Ne, 3)),
                "<" => Some((BinOp::Lt, 3)),
                "<=" => Some((BinOp::Le, 3)),
                ">" => Some((BinOp::Gt, 3)),
                ">=" => Some((BinOp::Ge, 3)),
                "$" => Some((BinOp::Contains, 3)),
                _ => None,
            },
            Token::Word(word) => match word.to_ascii_uppercase().as_str() {
                "AND" => Some((BinOp::And, 2)),
                "OR" => Some((BinOp::Or, 1)),
                _ => None,
            },
            _ => None,
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        if let Token::Op(op) = self.peek() {
            if op == "-" {
                self.next();
                return Ok(Expr::Unary(UnOp::Neg, Box::new(self.unary()?)));
            }
            if op == "+" {
                self.next();
                return self.unary();
            }
        }
        if let Token::Word(word) = self.peek() {
            if word.eq_ignore_ascii_case("NOT") {
                self.next();
                return Ok(Expr::Unary(UnOp::Not, Box::new(self.unary()?)));
            }
        }
        self.atom()
    }

    fn atom(&mut self) -> Result<Expr> {
        match self.next() {
            Token::Number(number) => Ok(Expr::Number(number)),
            Token::String(text) => Ok(Expr::String(text)),
            Token::Logical(flag) => Ok(Expr::Logical(flag)),
            Token::LParen => {
                let expr = self.expr()?;
                self.expect_rparen()?;
                Ok(expr)
            }
            Token::Word(name) => {
                if matches!(self.peek(), Token::LParen) {
                    self.next();
                    let args = self.call_args()?;
                    Ok(Expr::Call(name, args))
                } else if matches!(self.peek(), Token::Arrow) {
                    self.next();
                    let field = self.take_word()?;
                    Ok(Expr::AliasField(name, field))
                } else {
                    Ok(Expr::Field(name))
                }
            }
            other => Err(self.unexpected(&other)),
        }
    }

    fn call_args(&mut self) -> Result<Vec<Expr>> {
        let mut args = Vec::new();
        if matches!(self.peek(), Token::RParen) {
            self.next();
            return Ok(args);
        }
        loop {
            args.push(self.expr()?);
            if matches!(self.peek(), Token::Comma) {
                self.next();
            } else {
                break;
            }
        }
        self.expect_rparen()?;
        Ok(args)
    }

    fn expect_rparen(&mut self) -> Result<()> {
        match self.next() {
            Token::RParen => Ok(()),
            other => Err(self.unexpected(&other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_filter_with_precedence() {
        let command = parse("LIST FOR CITY = 'Berlin' .AND. BALANCE > 100").expect("parse");
        match command {
            Command::List(options) => {
                let filter = options.filter.expect("filter");
                assert_eq!(filter.render(), "CITY = 'Berlin' .AND. BALANCE > 100");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_set_order_and_seek() {
        let command = parse("SET ORDER TO CUSTOMERS_CITY").expect("parse");
        assert_eq!(
            command,
            Command::SetOrder(Some("CUSTOMERS_CITY".to_string()))
        );
        let command = parse("SEEK 'Berlin'").expect("parse");
        assert_eq!(command, Command::Seek(Expr::String("Berlin".to_string())));
    }

    #[test]
    fn parses_go_and_skip() {
        assert_eq!(parse("GO TOP").expect("parse"), Command::Go(GoTarget::Top));
        assert_eq!(parse("SKIP -2").expect("parse"), Command::Skip(-2));
    }

    #[test]
    fn parses_append_from_defaults_and_options() {
        match parse("APPEND FROM data.csv").expect("append from") {
            Command::AppendFrom { file, delimiter } => {
                assert_eq!(file, "data.csv");
                assert_eq!(delimiter, ',');
            }
            other => panic!("unexpected: {:?}", other),
        }
        match parse("APPEND FROM imports/orders.csv TYPE DELIMITER DELIMITER=\";\"") {
            Ok(Command::AppendFrom { file, delimiter }) => {
                assert_eq!(file, "imports/orders.csv");
                assert_eq!(delimiter, ';');
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert!(parse("APPEND FROM data.csv TYPE CSV").is_err());
    }

    #[test]
    fn parses_copy_to_defaults_and_delimiter() {
        match parse("COPY TO out.csv TYPE DELIMITED").expect("copy to") {
            Command::CopyTo { file, delimiter } => {
                assert_eq!(file, "out.csv");
                assert_eq!(delimiter, ',');
            }
            other => panic!("unexpected: {:?}", other),
        }
        match parse("COPY TO exports/orders.csv TYPE DELIMITED DELIMITER=\";\"") {
            Ok(Command::CopyTo { file, delimiter }) => {
                assert_eq!(file, "exports/orders.csv");
                assert_eq!(delimiter, ';');
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert!(parse("COPY TO out.csv TYPE CSV").is_err());
    }

    #[test]
    fn parses_accept_and_input() {
        assert!(matches!(
            parse("ACCEPT 'Name' TO customer").expect("accept"),
            Command::Accept { .. }
        ));
        assert!(matches!(
            parse("INPUT 'Qty' TO qty").expect("input"),
            Command::Input { .. }
        ));
    }

    #[test]
    fn parses_replace_and_delete() {
        let command =
            parse("REPLACE ALL NAME WITH 'X', CITY WITH 'Y' FOR CITY = 'Berlin'").expect("parse");
        match command {
            Command::Replace {
                assignments,
                options,
            } => {
                assert_eq!(assignments.len(), 2);
                assert_eq!(options.scope, Some(Scope::All));
                assert!(options.filter.is_some());
            }
            other => panic!("unexpected {other:?}"),
        }

        let command = parse("DELETE FOR CITY = 'Berlin'").expect("parse");
        assert!(matches!(command, Command::Delete(_)));
    }
}
