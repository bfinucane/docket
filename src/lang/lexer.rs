//! Tokenizer for the dBASE command language.

use crate::error::{DocketError, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Word(String),
    String(String),
    Number(f64),
    Logical(bool),
    Op(String),
    LParen,
    RParen,
    Comma,
    Arrow,
    Question,
    DoubleQuestion,
    Eof,
}

pub fn lex(input: &str) -> Result<Vec<Token>> {
    let chars: Vec<char> = input.chars().collect();
    let mut index = 0;
    let mut tokens = Vec::new();

    while index < chars.len() {
        let ch = chars[index];

        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '&' && chars.get(index + 1) == Some(&'&') {
            break; // inline comment
        }

        match ch {
            '(' => {
                tokens.push(Token::LParen);
                index += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                index += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                index += 1;
            }
            '?' => {
                if chars.get(index + 1) == Some(&'?') {
                    tokens.push(Token::DoubleQuestion);
                    index += 2;
                } else {
                    tokens.push(Token::Question);
                    index += 1;
                }
            }
            '\'' | '"' => {
                let quote = ch;
                index += 1;
                let mut text = String::new();
                let mut closed = false;
                while index < chars.len() {
                    let current = chars[index];
                    if current == quote {
                        if chars.get(index + 1) == Some(&quote) {
                            text.push(quote);
                            index += 2;
                        } else {
                            index += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        text.push(current);
                        index += 1;
                    }
                }
                if !closed {
                    return Err(DocketError::new(
                        "invalid_argument",
                        "Unterminated string literal.",
                    ));
                }
                tokens.push(Token::String(text));
            }
            '.' => {
                if let Some(end) = next_dot(&chars, index + 1) {
                    let word: String = chars[index + 1..end].iter().collect();
                    let upper = word.to_ascii_uppercase();
                    match upper.as_str() {
                        "T" | "Y" => {
                            tokens.push(Token::Logical(true));
                            index = end + 1;
                            continue;
                        }
                        "F" | "N" => {
                            tokens.push(Token::Logical(false));
                            index = end + 1;
                            continue;
                        }
                        "AND" | "OR" | "NOT" => {
                            tokens.push(Token::Word(upper));
                            index = end + 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                if chars
                    .get(index + 1)
                    .map(|next| next.is_ascii_digit())
                    .unwrap_or(false)
                {
                    let (number, next) = number_at(&chars, index)?;
                    tokens.push(Token::Number(number));
                    index = next;
                    continue;
                }
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Unexpected '.': {}", snippet(&chars, index)),
                ));
            }
            '-' if chars.get(index + 1) == Some(&'>') => {
                tokens.push(Token::Arrow);
                index += 2;
            }
            '<' => {
                if chars.get(index + 1) == Some(&'=') {
                    tokens.push(Token::Op("<=".to_string()));
                    index += 2;
                } else if chars.get(index + 1) == Some(&'>') {
                    tokens.push(Token::Op("<>".to_string()));
                    index += 2;
                } else {
                    tokens.push(Token::Op("<".to_string()));
                    index += 1;
                }
            }
            '>' => {
                if chars.get(index + 1) == Some(&'=') {
                    tokens.push(Token::Op(">=".to_string()));
                    index += 2;
                } else {
                    tokens.push(Token::Op(">".to_string()));
                    index += 1;
                }
            }
            '=' => {
                if chars.get(index + 1) == Some(&'=') {
                    tokens.push(Token::Op("==".to_string()));
                    index += 2;
                } else {
                    tokens.push(Token::Op("=".to_string()));
                    index += 1;
                }
            }
            '!' => {
                if chars.get(index + 1) == Some(&'=') {
                    tokens.push(Token::Op("!=".to_string()));
                    index += 2;
                } else {
                    return Err(DocketError::new(
                        "invalid_argument",
                        "Unexpected '!'; use != or <>.",
                    ));
                }
            }
            '+' | '-' | '*' | '/' | '%' | '$' => {
                tokens.push(Token::Op(ch.to_string()));
                index += 1;
            }
            _ if ch.is_ascii_digit() => {
                let (number, next) = number_at(&chars, index)?;
                tokens.push(Token::Number(number));
                index = next;
            }
            _ if ch.is_alphabetic() || ch == '_' => {
                let start = index;
                while index < chars.len()
                    && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
                {
                    index += 1;
                }
                let word: String = chars[start..index].iter().collect();
                tokens.push(Token::Word(word));
            }
            '&' => {
                return Err(DocketError::new(
                    "invalid_argument",
                    "Macro substitution (&) is not supported yet.",
                ))
            }
            other => {
                return Err(DocketError::new(
                    "invalid_argument",
                    format!("Unexpected character '{}'.", other),
                ))
            }
        }
    }

    tokens.push(Token::Eof);
    Ok(tokens)
}

fn next_dot(chars: &[char], start: usize) -> Option<usize> {
    for (offset, ch) in chars[start..].iter().enumerate() {
        if *ch == '.' {
            return Some(start + offset);
        }
        if !ch.is_ascii_alphabetic() {
            return None;
        }
    }
    None
}

fn number_at(chars: &[char], start: usize) -> Result<(f64, usize)> {
    let mut index = start;
    let mut text = String::new();
    while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == '.') {
        text.push(chars[index]);
        index += 1;
    }
    let number = text
        .parse::<f64>()
        .map_err(|_| DocketError::new("invalid_argument", format!("Invalid number '{}'.", text)))?;
    Ok((number, index))
}

fn snippet(chars: &[char], start: usize) -> String {
    chars[start..].iter().take(12).collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_a_filter_expression() {
        let tokens = lex("CITY = 'Berlin' .AND. BALANCE > 100").expect("lex");
        assert!(tokens.contains(&Token::Word("CITY".to_string())));
        assert!(tokens.contains(&Token::String("Berlin".to_string())));
        assert!(tokens.contains(&Token::Word("AND".to_string())));
        assert_eq!(tokens.last(), Some(&Token::Eof));
    }

    #[test]
    fn doubled_quote_escapes() {
        let tokens = lex("'it''s'").expect("lex");
        assert_eq!(tokens[0], Token::String("it's".to_string()));
    }

    #[test]
    fn logical_literals() {
        assert_eq!(lex(".T.").expect("lex")[0], Token::Logical(true));
        assert_eq!(lex(".F.").expect("lex")[0], Token::Logical(false));
    }
}
