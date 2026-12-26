//! Command and expression AST.

use crate::wire::format_number;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Field(String),
    AliasField(String, String),
    String(String),
    Number(f64),
    Logical(bool),
    Binary(Box<Expr>, BinOp, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    ExactEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "=",
            BinOp::ExactEq => "==",
            BinOp::Ne => "<>",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Contains => "$",
            BinOp::And => ".AND.",
            BinOp::Or => ".OR.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

impl UnOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => ".NOT. ",
        }
    }
}

impl Expr {
    pub fn render(&self) -> String {
        match self {
            Expr::Field(name) => name.clone(),
            Expr::AliasField(alias, field) => format!("{}->{}", alias, field),
            Expr::String(text) => format!("'{}'", text.replace('\'', "''")),
            Expr::Number(number) => format_number(*number),
            Expr::Logical(flag) => {
                if *flag {
                    ".T.".to_string()
                } else {
                    ".F.".to_string()
                }
            }
            Expr::Binary(left, op, right) => {
                format!("{} {} {}", left.render(), op.symbol(), right.render())
            }
            Expr::Unary(op, expr) => format!("{}{}", op.symbol(), expr.render()),
            Expr::Call(name, args) => format!(
                "{}({})",
                name,
                args.iter().map(Expr::render).collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Next(usize),
    Record(usize),
    Rest,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DisplayOptions {
    pub fields: Option<Vec<Expr>>,
    pub filter: Option<Expr>,
    pub while_cond: Option<Expr>,
    pub off: bool,
    pub scope: Option<Scope>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WriteOptions {
    pub scope: Option<Scope>,
    pub filter: Option<Expr>,
    pub while_cond: Option<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggKind {
    Sum,
    Average,
    Count,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GoTarget {
    Top,
    Bottom,
    Record(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pipeline {
    pub source: String,
    pub stages: Vec<PipelineStage>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PipelineStage {
    Where(Expr),
    Extend(Vec<(String, Expr)>),
    Project(Vec<String>),
    GroupBy(Vec<(String, Expr)>),
    Summarize(Vec<(String, Expr)>),
    OrderBy(Vec<(Expr, bool)>),
    Limit(usize),
    Unsupported(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Use {
        table: Option<String>,
        alias: Option<String>,
        index: Option<String>,
    },
    Select(String),
    Close {
        all: bool,
    },
    List(DisplayOptions),
    Display(DisplayOptions),
    Go(GoTarget),
    Skip(i64),
    SetOrder(Option<String>),
    SetDeleted(bool),
    SetExact(bool),
    SetHeading(bool),
    SetCentury(bool),
    SetTalk(bool),
    SetFilter(Option<Expr>),
    Seek(Expr),
    Locate(Expr),
    Continue,
    Store {
        name: String,
        expr: Expr,
    },
    Accept {
        prompt: Option<Expr>,
        name: String,
    },
    Input {
        prompt: Option<Expr>,
        name: String,
    },
    Append {
        blank: bool,
    },
    AppendFrom {
        file: String,
        delimiter: char,
    },
    CopyTo {
        file: String,
        delimiter: char,
    },
    Replace {
        assignments: Vec<(String, Expr)>,
        options: WriteOptions,
    },
    Delete(WriteOptions),
    Recall(WriteOptions),
    SetRelation {
        expression: Option<Expr>,
        into: Option<String>,
    },
    Aggregate {
        kind: AggKind,
        exprs: Vec<Expr>,
        vars: Vec<String>,
        options: WriteOptions,
    },
    Print {
        exprs: Vec<Expr>,
        newline: bool,
    },
    Local {
        name: String,
        pipeline: Pipeline,
    },
    ListRowSet(String),
    Deferred(&'static str),
}
