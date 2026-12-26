//! The command shell: meta commands, the `.dkt` interpreter, and the REPL loop.

use crate::error::{DocketError, Result};
use crate::lang::ast::Expr;
use crate::lang::{eval, exec, parser};
use crate::present;
use crate::session::Session;
use crate::store::FileInfo;
use crate::wire::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineResult {
    pub output: String,
    pub quit: bool,
}

impl LineResult {
    pub fn output(text: impl Into<String>) -> Self {
        Self {
            output: text.into(),
            quit: false,
        }
    }

    pub fn silent() -> Self {
        Self {
            output: String::new(),
            quit: false,
        }
    }
}

pub struct Shell {
    pub session: Session,
    /// Web/headless shells reject writes even inside `DO` scripts.
    pub read_only: bool,
    /// MiniSheet / headless profile: data + logic only, no terminal/screen commands.
    pub headless: bool,
    deadline: Option<Instant>,
}

impl Shell {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            read_only: false,
            headless: false,
            deadline: None,
        }
    }

    pub fn new_read_only(session: Session) -> Self {
        Self {
            session,
            read_only: true,
            headless: false,
            deadline: None,
        }
    }

    pub fn new_headless(session: Session) -> Self {
        Self {
            session,
            read_only: true,
            headless: true,
            deadline: None,
        }
    }

    pub fn new_headless_writable(session: Session) -> Self {
        Self {
            session,
            read_only: false,
            headless: true,
            deadline: None,
        }
    }

    pub fn set_headless_deadline(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    pub fn check_deadline(&self) -> Result<()> {
        if let Some(deadline) = self.deadline {
            if Instant::now() > deadline {
                return Err(DocketError::new(
                    "timeout",
                    "Headless script exceeded the ms limit.",
                ));
            }
        }
        Ok(())
    }

    /// Evaluate an expression against the current area (or variables only).
    pub fn eval(&self, expr: &Expr) -> Result<Value> {
        exec::eval_expr(&self.session, expr)
    }

    /// Execute one input line. Control-flow keywords are handled by the script
    /// interpreter, not here.
    pub fn run_line(&mut self, line: &str) -> Result<LineResult> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(LineResult::silent());
        }
        self.check_deadline()?;
        if self.headless {
            let upper = trimmed.to_ascii_uppercase();
            let terminal = trimmed.starts_with('.')
                || trimmed.starts_with('@')
                || upper == "CLEAR"
                || upper.starts_with("CLEAR ")
                || upper == "BROWSE"
                || upper.starts_with("BROWSE ")
                || upper == "HELP"
                || upper.starts_with("HELP ")
                || upper == "READ"
                || upper.starts_with("READ ")
                || upper == "ACCEPT"
                || upper.starts_with("ACCEPT ")
                || upper == "INPUT"
                || upper.starts_with("INPUT ")
                || upper == "WAIT"
                || upper.starts_with("WAIT ")
                || upper == "QUIT"
                || upper.starts_with("INKEY(")
                || upper.starts_with("INKEY (");
            if terminal {
                return Err(DocketError::new(
                    "unsupported_headless",
                    format!(
                        "{} is not allowed in a headless script.",
                        trimmed.split_whitespace().next().unwrap_or(trimmed)
                    ),
                ));
            }
        }
        if trimmed.starts_with('*')
            || trimmed.starts_with("&&")
            || trimmed.eq_ignore_ascii_case("NOTE")
            || trimmed.to_ascii_uppercase().starts_with("NOTE ")
        {
            return Ok(LineResult::silent());
        }
        if let Some(meta) = trimmed.strip_prefix('.') {
            return self.run_meta(meta.trim());
        }

        let upper = trimmed.to_ascii_uppercase();
        if upper == "PRIVATE" || upper.starts_with("PRIVATE ") {
            // MVP: variables are session-global; declarations are accepted.
            return Ok(LineResult::silent());
        }
        if upper.starts_with("INKEY(") || upper.starts_with("INKEY (") {
            // A statement-level INKEY(0) pause; no raw key waiter yet.
            return Ok(LineResult::silent());
        }
        if upper.starts_with("ERASE ") {
            // The v6 bootstrap erases a temporary DBF that our DDL-free path
            // never creates. Accept it as a no-op for now.
            return Ok(LineResult::silent());
        }
        if upper == "HELP" || upper.starts_with("HELP ") {
            return Ok(LineResult::output(help_text()));
        }
        if upper == "CLEAR" || upper.starts_with("CLEAR ") {
            self.session.screen.clear();
            if !self.read_only {
                print!("\x1b[2J\x1b[H");
                io::stdout()
                    .flush()
                    .map_err(|error| DocketError::new("io", error.to_string()))?;
            }
            return Ok(LineResult::silent());
        }

        if crate::screen::handle_line(&mut self.session, trimmed)? {
            return Ok(LineResult::silent());
        }

        if trimmed.eq_ignore_ascii_case("BROWSE")
            || trimmed.to_ascii_uppercase().starts_with("BROWSE ")
        {
            if self.read_only {
                return Err(DocketError::new(
                    "read_only",
                    "BROWSE is not available in the read-only web shell.",
                ));
            }
            let force_paged = trimmed.eq_ignore_ascii_case("BROWSE PAGED");
            crate::browse::run(&mut self.session, force_paged)?;
            return Ok(LineResult::silent());
        }

        if let Some(rest) = strip_prefix_ci(trimmed, "DO ") {
            let rest = rest.trim();
            if rest.to_ascii_uppercase().starts_with("WHILE ") {
                return Err(DocketError::new(
                    "invalid_argument",
                    "DO WHILE is only valid inside a .dkt script.",
                ));
            }
            let path = rest.trim_matches('"').trim_matches('\'');
            if path.is_empty() {
                return Err(DocketError::new("invalid_argument", "DO needs a file."));
            }
            let output = run_script_file(self, path, Path::new("."), 0)?;
            return Ok(LineResult::output(output));
        }

        if let Some((name, rhs)) = split_assignment(trimmed) {
            let expr = parser::parse_expression(rhs)?;
            let value = exec::eval_expr(&self.session, &expr)?;
            self.session.vars.insert(name.to_string(), value);
            return Ok(LineResult::silent());
        }

        let command = parser::parse(trimmed)?;
        if self.read_only && !exec::command_is_read_only(&command) {
            if exec::command_is_interactive(&command) {
                return Err(DocketError::new(
                    "interactive",
                    "This shell cannot prompt for input; run interactive scripts in the Docket CLI.",
                ));
            }
            return Err(DocketError::new(
                "read_only",
                "This shell is read-only; use the Docket CLI for writes.",
            ));
        }
        let output = exec::execute(&mut self.session, command)?;
        Ok(LineResult::output(output))
    }

    fn run_meta(&mut self, meta: &str) -> Result<LineResult> {
        let mut parts = meta.split_whitespace();
        let command = parts.next().unwrap_or("").to_ascii_lowercase();

        match command.as_str() {
            "help" => Ok(LineResult::output(help_text())),
            "quit" | "exit" => Ok(LineResult {
                output: String::new(),
                quit: true,
            }),
            "tables" => {
                let tables = self.session.store.list_tables()?;
                Ok(LineResult::output(present::format_tables(&tables)))
            }
            "structure" => {
                let table = parts.next().ok_or_else(|| {
                    DocketError::new("invalid_argument", "Structure of which table?")
                })?;
                let def = self.session.store.describe(table)?;
                Ok(LineResult::output(present::format_structure(&def)))
            }
            "status" => Ok(LineResult::output(self.status_text())),
            "files" => {
                let prefix = parts.next().unwrap_or("");
                let files = self.session.store.list_files(prefix)?;
                Ok(LineResult::output(format_files(&files)))
            }
            "login" => Err(DocketError::unsupported(
                "login over the record-table wire (M1)",
            )),
            "logout" => Ok(LineResult::output("Not logged in.\n")),
            "" => Err(DocketError::new(
                "invalid_argument",
                "Unrecognized command: .",
            )),
            other => Err(DocketError::new(
                "invalid_argument",
                format!("Unrecognized command: .{}", other),
            )),
        }
    }

    fn status_text(&self) -> String {
        status_text(&self.session)
    }
}

/// Shared by the CLI `.status` and the web Terminal `.status`.
pub fn status_text(session: &Session) -> String {
    let area = session.area();
    let table = area
        .table
        .as_ref()
        .map(|table| table.table.as_str())
        .unwrap_or("(none)");
    let order = if area.order.is_empty() {
        "(none)"
    } else {
        area.order.as_str()
    };
    let filter = area
        .filter
        .as_ref()
        .map(|expr| expr.render())
        .unwrap_or_else(|| "(none)".to_string());
    let relation = area
        .relation
        .as_ref()
        .map(|relation| format!("{} -> {}", relation.expression.render(), relation.into))
        .unwrap_or_else(|| "(none)".to_string());
    let on_off = |flag: bool| if flag { "ON" } else { "OFF" };

    format!(
        "Area: {}\nTable: {}\nOrder: {}\nFilter: {}\nRelation: {}\n\
         SET DELETE: {}\nSET EXACT: {}\nSET HEADING: {}\nSET CENTURY: {}\nSET TALK: {}\n",
        session.current + 1,
        table,
        order,
        filter,
        relation,
        on_off(session.set.deleted),
        on_off(session.set.exact),
        on_off(session.set.heading),
        on_off(session.set.century),
        on_off(session.set.talk),
    )
}

pub fn help_text() -> String {
    r#"Docket commands (common)
Tables
  USE <table> [ALIAS <name>] [INDEX <order>]
  SELECT <area>                 (1-10 or A-J)
  CLOSE [ALL|DATABASES|INDEXES]
  .tables   .structure <table>   .status
Browse
  LIST / DISPLAY [FIELDS ...] [FOR ...] [WHILE ...] [OFF]
  GO TOP|BOTTOM|<n>   SKIP [<n>]   SEEK <expr>
  LOCATE FOR <expr>   CONTINUE
  SET ORDER TO <index>   SET FILTER TO [<expr>]
  SET DELETE|DELETED|EXACT|HEADING|CENTURY|TALK ON|OFF
  BROWSE [PAGED]                raw-key; E/e edits
Data
  APPEND BLANK
  APPEND FROM <file> [TYPE DELIMITER] [DELIMITER=","]
  COPY TO <file> [TYPE DELIMITED] [DELIMITER=","]
  REPLACE [scope] <field> WITH <expr> [, ...] [FOR ...]
  DELETE / RECALL [scope] [FOR ...]
  SUM|AVERAGE <expr> [TO <var>]   COUNT [TO <var>]
  SET RELATION TO <field> INTO <alias>
Variables / input
  STORE <expr> TO <var>   <var> = <expr>
  ACCEPT [<prompt>] TO <var>   INPUT [<prompt>] TO <var>
  ? <expr>   ?? <expr>   @ SAY/GET + READ
Scripts (.dkt)
  DO <file|key|procedure>   PROCEDURE <name> ... RETURN
  IF/ELSE/ENDIF   DO CASE/CASE/OTHERWISE/ENDCASE
  DO WHILE/ENDDO   EXIT   LOOP   RETURN   PRIVATE
  CLEAR   TABLEEXISTS("X")   FILE("X.DBF")
Files (.dkt)
  .files [prefix]   DO scripts/<name>.dkt   @/READ 50x80 forms
  HELP or .help shows this list.
"#
    .to_string()
}

fn format_files(files: &[FileInfo]) -> String {
    if files.is_empty() {
        return "(no files)\n".to_string();
    }
    let rows: Vec<Vec<String>> = files
        .iter()
        .map(|file| {
            vec![
                file.key.clone(),
                file.version.to_string(),
                file.size.to_string(),
                file.content_type.clone(),
            ]
        })
        .collect();
    present::format_table(&["Key", "Version", "Size", "Type"], &rows)
}

/// Run a `.dkt` transcript from text.
pub fn run_script(shell: &mut Shell, script: &str) -> Result<String> {
    run_script_text(shell, script, Path::new("."), 0)
}

fn run_script_file(shell: &mut Shell, path: &str, base: &Path, depth: usize) -> Result<String> {
    if shell.headless {
        return Err(DocketError::new(
            "unsupported_headless",
            "DO <file> is not allowed in a headless script.",
        ));
    }
    if depth > 16 {
        return Err(DocketError::new(
            "invalid_argument",
            "DO nesting is too deep (max 16).",
        ));
    }
    let candidate = PathBuf::from(path);
    let resolved = if candidate.is_absolute() {
        candidate
    } else {
        base.join(candidate)
    };
    // Patricia's metadata is the user's source of truth, so a key wins over a
    // same-named local file (important for the web editor's Run button). Keys
    // are matched case-insensitively because Windows users type `BIZSYS.dkt`
    // for an uploaded `Bizsys.dkt`. Local files remain the fallback.
    let mut metadata = shell.session.store.read_file(path);
    if metadata.is_err() {
        if let Ok(files) = shell.session.store.list_files("") {
            if let Some(file) = files
                .iter()
                .find(|file| file.key.eq_ignore_ascii_case(path))
            {
                metadata = shell.session.store.read_file(&file.key);
            }
        }
    }
    let (text, parent) = match metadata {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| {
                DocketError::new("io", format!("Metadata script '{}' is not UTF-8.", path))
            })?;
            (text, PathBuf::from("."))
        }
        Err(metadata_error) => match fs::read_to_string(&resolved) {
            Ok(text) => (
                text,
                resolved
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf(),
            ),
            Err(local_error) => {
                return Err(DocketError::new(
                    "io",
                    format!(
                        "Cannot read {}: {} (metadata: {})",
                        resolved.display(),
                        local_error,
                        metadata_error
                    ),
                ))
            }
        },
    };
    run_script_text(shell, &text, &parent, depth)
}

fn run_script_text(shell: &mut Shell, text: &str, base: &Path, depth: usize) -> Result<String> {
    let (nodes, procedures) = compile_script(text)?;

    let mut output = String::new();
    let flow = execute_nodes(shell, &nodes, &mut output, base, depth, &procedures)?;
    match flow {
        Flow::Exit | Flow::Loop => Err(DocketError::new(
            "invalid_argument",
            "EXIT/LOOP outside DO WHILE.",
        )),
        Flow::Normal | Flow::Return | Flow::Quit => Ok(output),
    }
}

type Procedures = BTreeMap<String, Vec<Node>>;

thread_local! {
    static SCRIPT_OUTPUT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Mirror script output for the web prompt broker, which can then show the
/// menu/output produced before an `ACCEPT` blocks.
pub fn with_output_mirror<T>(f: impl FnOnce() -> T) -> T {
    SCRIPT_OUTPUT.with(|output| output.borrow_mut().clear());
    let result = f();
    SCRIPT_OUTPUT.with(|output| output.borrow_mut().clear());
    result
}

pub fn output_snapshot() -> String {
    SCRIPT_OUTPUT.with(|output| output.borrow().clone())
}

/// Split a script into top-level main code and `PROCEDURE name` blocks. The
/// blocks are compiled first, so a main line can `DO` a procedure defined later
/// in the same file. Procedure definitions are assumed to be top-level (as in
/// classic dBASE procedure files).
fn compile_script(text: &str) -> Result<(Vec<Node>, Procedures)> {
    let mut logical_lines: Vec<String> = Vec::new();
    let mut continued = String::new();
    for raw in text.lines() {
        let trimmed = raw.trim_end();
        if let Some(prefix) = trimmed.strip_suffix(';') {
            continued.push_str(prefix);
            continued.push(' ');
        } else {
            continued.push_str(raw);
            logical_lines.push(std::mem::take(&mut continued));
        }
    }
    if !continued.is_empty() {
        logical_lines.push(continued);
    }
    let lines: Vec<&str> = logical_lines.iter().map(String::as_str).collect();
    let mut markers = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if strip_prefix_ci(line.trim(), "PROCEDURE ").is_some() {
            markers.push(index);
        }
    }

    let main_end = markers.first().copied().unwrap_or(lines.len());
    let mut index = 0;
    let (main, terminator) = compile_block(&lines[..main_end], &mut index, &[])?;
    if terminator.is_some() {
        return Err(DocketError::new(
            "invalid_argument",
            "Unexpected block terminator in script.",
        ));
    }

    let mut procedures = BTreeMap::new();
    for (position, marker) in markers.iter().enumerate() {
        let header = lines[*marker].trim();
        let name = strip_prefix_ci(header, "PROCEDURE ")
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            return Err(DocketError::new(
                "invalid_argument",
                "PROCEDURE needs a name.",
            ));
        }
        let end = markers.get(position + 1).copied().unwrap_or(lines.len());
        let mut body_index = 0;
        let (body, terminator) = compile_block(&lines[marker + 1..end], &mut body_index, &[])?;
        if terminator.is_some() {
            return Err(DocketError::new(
                "invalid_argument",
                format!("Unexpected block terminator in PROCEDURE {}.", name),
            ));
        }
        let key = name.to_ascii_uppercase();
        if procedures.insert(key.clone(), body).is_some() {
            return Err(DocketError::new(
                "invalid_argument",
                format!("PROCEDURE {} is defined twice.", key),
            ));
        }
    }

    Ok((main, procedures))
}

#[derive(Debug)]
enum Node {
    Line(usize, String),
    If {
        cond: Expr,
        then_body: Vec<Node>,
        else_body: Vec<Node>,
    },
    While {
        cond: Expr,
        body: Vec<Node>,
    },
    DoCase {
        cases: Vec<(Expr, Vec<Node>)>,
        otherwise: Vec<Node>,
    },
    Exit,
    Loop,
    Return,
    Do(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Normal,
    Exit,
    Loop,
    Return,
    Quit,
}

fn compile_block(
    lines: &[&str],
    index: &mut usize,
    terminators: &[&str],
) -> Result<(Vec<Node>, Option<String>)> {
    let mut nodes = Vec::new();

    while *index < lines.len() {
        let line_number = *index + 1;
        let raw = lines[*index];
        *index += 1;
        let line = raw.trim();

        if line.is_empty()
            || line.starts_with('*')
            || line.starts_with("&&")
            || line.eq_ignore_ascii_case("NOTE")
            || line.to_ascii_uppercase().starts_with("NOTE ")
        {
            continue;
        }

        let upper = line.to_ascii_uppercase();
        let block_terminator = if matches!(
            upper.as_str(),
            "ELSE" | "ENDIF" | "ENDDO" | "OTHERWISE" | "ENDCASE"
        ) {
            Some(upper.clone())
        } else if upper == "CASE" || upper.starts_with("CASE ") {
            // `CASE <expr>` is a terminator too; the expression is parsed by
            // the enclosing DO CASE.
            Some("CASE".to_string())
        } else {
            None
        };
        if let Some(terminator) = block_terminator {
            if terminators
                .iter()
                .any(|wanted| wanted.eq_ignore_ascii_case(&terminator))
            {
                return Ok((nodes, Some(terminator)));
            }
            return Err(DocketError::new(
                "invalid_argument",
                format!("Unexpected {} at line {}.", upper, line_number),
            ));
        }

        if let Some(condition) = strip_prefix_ci(line, "IF ") {
            let condition = parser::parse_expression(condition.trim())?;
            let (then_body, terminator) = compile_block(lines, index, &["ELSE", "ENDIF"])?;
            let else_body = match terminator.as_deref() {
                Some("ELSE") => {
                    let (else_body, terminator) = compile_block(lines, index, &["ENDIF"])?;
                    if terminator.as_deref() != Some("ENDIF") {
                        return Err(missing("ENDIF", line_number));
                    }
                    else_body
                }
                Some("ENDIF") => Vec::new(),
                _ => return Err(missing("ENDIF", line_number)),
            };
            nodes.push(Node::If {
                cond: condition,
                then_body,
                else_body,
            });
            continue;
        }

        if upper == "DO CASE" {
            let node = compile_case_block(lines, index, line_number)?;
            nodes.push(node);
            continue;
        }

        if let Some(condition) = strip_prefix_ci(line, "DO WHILE ") {
            let condition = parser::parse_expression(condition.trim())?;
            let (body, terminator) = compile_block(lines, index, &["ENDDO"])?;
            if terminator.as_deref() != Some("ENDDO") {
                return Err(missing("ENDDO", line_number));
            }
            nodes.push(Node::While {
                cond: condition,
                body,
            });
            continue;
        }

        match upper.as_str() {
            "EXIT" => {
                nodes.push(Node::Exit);
                continue;
            }
            "LOOP" => {
                nodes.push(Node::Loop);
                continue;
            }
            "RETURN" => {
                nodes.push(Node::Return);
                continue;
            }
            _ => {}
        }

        if let Some(path) = strip_prefix_ci(line, "DO ") {
            let path = path.trim().trim_matches('"').trim_matches('\'');
            if path.is_empty() {
                return Err(DocketError::new("invalid_argument", "DO needs a file."));
            }
            nodes.push(Node::Do(path.to_string()));
            continue;
        }

        nodes.push(Node::Line(line_number, line.to_string()));
    }

    if terminators.is_empty() {
        Ok((nodes, None))
    } else {
        Err(missing(terminators[0], *index))
    }
}

fn compile_case_block(lines: &[&str], index: &mut usize, line_number: usize) -> Result<Node> {
    let mut cases = Vec::new();
    let mut otherwise = Vec::new();

    loop {
        if *index >= lines.len() {
            return Err(missing("ENDCASE", line_number));
        }
        let line = lines[*index].trim();
        let upper = line.to_ascii_uppercase();

        if line.is_empty()
            || line.starts_with('*')
            || line.starts_with("&&")
            || upper == "NOTE"
            || upper.starts_with("NOTE ")
        {
            *index += 1;
            continue;
        }

        if upper == "ENDCASE" {
            *index += 1;
            return Ok(Node::DoCase { cases, otherwise });
        }
        if upper == "OTHERWISE" {
            *index += 1;
            let (body, terminator) = compile_block(lines, index, &["ENDCASE"])?;
            if terminator.as_deref() != Some("ENDCASE") {
                return Err(missing("ENDCASE", line_number));
            }
            otherwise = body;
            return Ok(Node::DoCase { cases, otherwise });
        }
        if let Some(condition) = strip_prefix_ci(line, "CASE ") {
            *index += 1;
            let condition = parser::parse_expression(condition.trim())?;
            let (body, terminator) =
                compile_block(lines, index, &["CASE", "OTHERWISE", "ENDCASE"])?;
            cases.push((condition, body));
            match terminator.as_deref() {
                Some("ENDCASE") => {
                    return Ok(Node::DoCase { cases, otherwise });
                }
                Some("CASE") | Some("OTHERWISE") => {
                    // compile_block consumed the terminator; put it back so the
                    // loop can parse it.
                    *index -= 1;
                }
                _ => return Err(missing("CASE/OTHERWISE/ENDCASE", line_number)),
            }
            continue;
        }
        return Err(DocketError::new(
            "invalid_argument",
            format!(
                "Expected CASE, OTHERWISE or ENDCASE near line {}.",
                line_number
            ),
        ));
    }
}

fn missing(terminator: &str, line: usize) -> DocketError {
    DocketError::new(
        "invalid_argument",
        format!(
            "Missing {} for block ending near line {}.",
            terminator, line
        ),
    )
}

fn execute_nodes(
    shell: &mut Shell,
    nodes: &[Node],
    output: &mut String,
    base: &Path,
    depth: usize,
    procedures: &Procedures,
) -> Result<Flow> {
    for node in nodes {
        shell.check_deadline()?;
        match node {
            Node::Line(line_number, line) => {
                // Classic xBase allows a procedure to be invoked by its bare
                // name (`InitDatabases`), not only with `DO`.
                if let Some(body) = procedures.get(&line.trim().to_ascii_uppercase()) {
                    if depth >= 32 {
                        return Err(DocketError::new(
                            "invalid_argument",
                            "Procedure call nesting is too deep (max 32).",
                        ));
                    }
                    let flow = execute_nodes(shell, body, output, base, depth + 1, procedures)?;
                    match flow {
                        Flow::Normal | Flow::Return => {}
                        Flow::Quit => return Ok(Flow::Quit),
                        Flow::Exit | Flow::Loop => {
                            return Err(DocketError::new(
                                "invalid_argument",
                                "EXIT/LOOP outside DO WHILE.",
                            ))
                        }
                    }
                    continue;
                }
                match shell.run_line(line) {
                    Ok(result) => {
                        append_output(output, &result.output);
                        if result.quit {
                            return Ok(Flow::Quit);
                        }
                    }
                    Err(error) => return Err(error.with_detail(format!("line {}", line_number))),
                }
            }
            Node::If {
                cond,
                then_body,
                else_body,
            } => {
                let branch = if eval::truthy(&shell.eval(cond)?) {
                    then_body
                } else {
                    else_body
                };
                let flow = execute_nodes(shell, branch, output, base, depth, procedures)?;
                if !matches!(flow, Flow::Normal) {
                    return Ok(flow);
                }
            }
            Node::DoCase { cases, otherwise } => {
                let mut chosen: Option<&Vec<Node>> = None;
                for (condition, body) in cases {
                    if eval::truthy(&shell.eval(condition)?) {
                        chosen = Some(body);
                        break;
                    }
                }
                let body = chosen.unwrap_or(otherwise);
                let flow = execute_nodes(shell, body, output, base, depth, procedures)?;
                if !matches!(flow, Flow::Normal) {
                    return Ok(flow);
                }
            }
            Node::While { cond, body } => {
                let mut guard = 0usize;
                loop {
                    shell.check_deadline()?;
                    if !eval::truthy(&shell.eval(cond)?) {
                        break;
                    }
                    let flow = execute_nodes(shell, body, output, base, depth, procedures)?;
                    match flow {
                        Flow::Normal => {}
                        Flow::Exit => break,
                        Flow::Loop => {}
                        Flow::Return | Flow::Quit => return Ok(flow),
                    }
                    guard += 1;
                    if guard > 1_000_000 {
                        return Err(DocketError::new(
                            "invalid_argument",
                            "DO WHILE exceeded 1,000,000 iterations.",
                        ));
                    }
                }
            }
            Node::Exit => return Ok(Flow::Exit),
            Node::Loop => return Ok(Flow::Loop),
            Node::Return => return Ok(Flow::Return),
            Node::Do(path) => {
                if let Some(body) = procedures.get(&path.to_ascii_uppercase()) {
                    if depth >= 32 {
                        return Err(DocketError::new(
                            "invalid_argument",
                            "Procedure call nesting is too deep (max 32).",
                        ));
                    }
                    let flow = execute_nodes(shell, body, output, base, depth + 1, procedures)?;
                    match flow {
                        Flow::Normal | Flow::Return => {}
                        Flow::Quit => return Ok(Flow::Quit),
                        Flow::Exit | Flow::Loop => {
                            return Err(DocketError::new(
                                "invalid_argument",
                                "EXIT/LOOP outside DO WHILE.",
                            ))
                        }
                    }
                } else {
                    let sub = run_script_file(shell, path, base, depth + 1)?;
                    append_output(output, &sub);
                }
            }
        }
    }
    Ok(Flow::Normal)
}

fn append_output(output: &mut String, text: &str) {
    if !text.is_empty() {
        output.push_str(text.trim_end());
        output.push('\n');
        SCRIPT_OUTPUT.with(|mirror| {
            mirror.borrow_mut().push_str(text.trim_end());
            mirror.borrow_mut().push('\n');
        });
    }
}

fn strip_prefix_ci<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    line.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &line[prefix.len()..])
}

fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let (left, right) = line.split_once('=')?;
    if right.starts_with('=') {
        return None;
    }
    let left = left.trim();
    if left.is_empty() || left.chars().any(|ch| ch.is_whitespace()) {
        return None;
    }
    if !left
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
    {
        return None;
    }
    let right = right.trim();
    if right.is_empty() {
        return None;
    }
    Some((left, right))
}

/// Interactive loop. Errors print and continue, as at a dBASE dot prompt.
pub fn run_repl(shell: &mut Shell) -> Result<()> {
    let stdin = io::stdin();
    let mut line = String::new();

    loop {
        print!("Docket> ");
        io::stdout()
            .flush()
            .map_err(|error| DocketError::new("io", error.to_string()))?;

        line.clear();
        let read = stdin
            .read_line(&mut line)
            .map_err(|error| DocketError::new("io", error.to_string()))?;
        if read == 0 {
            println!();
            break;
        }

        match shell.run_line(&line) {
            Ok(result) => {
                if !result.output.is_empty() {
                    print!("{}", result.output);
                    if !result.output.ends_with('\n') {
                        println!();
                    }
                }
                if result.quit {
                    break;
                }
            }
            Err(error) => eprintln!("Error: {}", error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MockStore;

    fn shell() -> Shell {
        Shell::new(Session::new(Box::new(MockStore::demo())))
    }

    #[test]
    fn tables_lists_the_mock() {
        let mut shell = shell();
        let result = shell.run_line(".tables").expect("tables");
        assert!(result.output.contains("CUSTOMERS"));
        assert!(result.output.contains("ORDERS"));
    }

    #[test]
    fn files_lists_an_empty_metadata_store() {
        let mut shell = shell();
        let result = shell.run_line(".files").expect("files");
        assert_eq!(result.output, "(no files)\n");
    }

    #[test]
    fn structure_needs_a_table() {
        let mut shell = shell();
        let error = shell.run_line(".structure").expect_err("missing table");
        assert_eq!(error.code, "invalid_argument");
    }

    #[test]
    fn quit_sets_the_flag() {
        let mut shell = shell();
        assert!(shell.run_line(".quit").expect("quit").quit);
    }

    #[test]
    fn list_without_a_table_is_an_error() {
        let mut shell = shell();
        let error = shell.run_line("LIST").expect_err("no table");
        assert_eq!(error.code, "not_open");
    }

    #[test]
    fn use_list_seek() {
        let mut shell = shell();
        shell.run_line("USE CUSTOMERS").expect("use");
        let list = shell.run_line("LIST FIELDS NAME").expect("list");
        assert!(list.output.contains("Smith"));
        shell
            .run_line("SET ORDER TO CUSTOMERS_CITY")
            .expect("order");
        shell.run_line("SEEK 'Berlin'").expect("seek");
        let name = shell.run_line("? NAME").expect("print");
        assert!(name.output.contains("Smith"));
    }

    #[test]
    fn scripts_control_flow() {
        let mut shell = shell();
        let script = "\
USE CUSTOMERS
STORE 0 TO berlin
STORE 0 TO other
GO TOP
DO WHILE .NOT. EOF()
  IF CITY = \"Berlin\"
    STORE berlin + 1 TO berlin
  ELSE
    STORE other + 1 TO other
  ENDIF
  SKIP
ENDDO
? berlin, other
.quit
";
        let output = run_script(&mut shell, script).expect("script");
        assert_eq!(output.trim(), "2 1");
    }

    #[test]
    fn use_index_accepts_a_field_name() {
        let mut shell = shell();
        shell
            .run_line("USE CUSTOMERS INDEX CITY")
            .expect("use with field");
        let status = shell.run_line(".status").expect("status");
        assert!(status.output.contains("CUSTOMERS_CITY"));
        shell
            .run_line("SET ORDER TO CITY")
            .expect("set order field");
        let list = shell.run_line("LIST FIELDS NAME").expect("list");
        assert!(list.output.contains("Adams"));
    }

    #[test]
    fn procedures_dispatch_and_return() {
        let mut shell = shell();
        let script = "\
? \"main\"
DO A
? \"after\"
PROCEDURE A
? \"A\"
DO B
? \"A2\"
RETURN
PROCEDURE B
? \"B\"
RETURN
";
        let output = run_script(&mut shell, script).expect("script");
        assert_eq!(output.trim(), "main\nA\nB\nA2\nafter");
    }

    #[test]
    fn bare_procedure_name_calls_a_procedure() {
        let mut shell = shell();
        let script = "\
InitDatabases
? \"after\"
PROCEDURE InitDatabases
? \"boot\"
RETURN
";
        let output = run_script(&mut shell, script).expect("bare call");
        assert_eq!(output.trim(), "boot\nafter");
    }

    #[test]
    fn help_lists_common_commands() {
        let mut shell = shell();
        let help = shell.run_line("HELP").expect("help");
        assert!(help.output.contains("USE <table>"));
        assert!(help.output.contains("DO CASE"));
        assert!(help.output.contains("@ SAY/GET"));
        assert!(help.output.contains(".files"));
    }

    #[test]
    fn do_case_takes_the_first_true_branch() {
        let mut shell = shell();
        let script = "\
n = 2
DO CASE
CASE n = 1
? \"one\"
CASE n = 2
? \"two\"
OTHERWISE
? \"other\"
ENDCASE
";
        let output = run_script(&mut shell, script).expect("case");
        assert_eq!(output.trim(), "two");
    }

    #[test]
    fn private_is_a_noop_in_scripts() {
        let mut shell = shell();
        let output = run_script(&mut shell, "PRIVATE x\nSTORE 1 TO x\n? x\n").expect("script");
        assert_eq!(output.trim(), "1");
    }

    #[test]
    fn tableexists_checks_the_catalog() {
        let mut shell = shell();
        let script = "\
IF .NOT. TABLEEXISTS(\"INVOICE\")
  ? \"missing\"
ENDIF
IF TABLEEXISTS(\"CUSTOMERS\")
  ? \"present\"
ENDIF
.quit
";
        let output = run_script(&mut shell, script).expect("script");
        assert_eq!(output.trim(), "missing\npresent");
    }

    #[test]
    fn do_runs_a_subscript() {
        // A checked-in fixture, not a fixed %TEMP% name: parallel test runs
        // must not overwrite or remove each other's script mid-read.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("dialect")
            .join("do_include.dkt");
        let mut shell = shell();
        let result = shell
            .run_line(&format!("DO {}", path.display()))
            .expect("do");
        assert!(result.output.is_empty());
        let value = shell.run_line("? answer").expect("print");
        assert_eq!(value.output.trim(), "7");
    }
}
