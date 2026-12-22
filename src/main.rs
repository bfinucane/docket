use docket::repl::{run_repl, run_script, Shell};
use docket::session::Session;
use docket::store::{HttpStore, MockStore, TableStore};
use docket::{DocketError, Result};
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {}", error);
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let Args {
        engine,
        script,
        user,
        token,
        password,
        serve,
        bind,
        proxy,
        help,
        version,
    } = Args::parse()?;

    if help {
        print!("{}", usage());
        return Ok(());
    }
    if version {
        println!("docket {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let user = user.or_else(|| std::env::var("DOCKET_USER").ok());

    if user.is_some() && engine.is_none() {
        return Err(DocketError::new(
            "invalid_argument",
            "--user needs --engine (the mock has no login)",
        ));
    }

    let token = token.or_else(|| std::env::var("DOCKET_TOKEN").ok());
    let password = password.or_else(|| std::env::var("DOCKET_PASSWORD").ok());

    let store: Box<dyn TableStore> = match &engine {
        Some(url) => {
            let mut http = HttpStore::new(url.clone());
            if let Some(token) = token {
                http = http.with_token(token);
            } else if let Some(user) = &user {
                let password = password.ok_or_else(|| {
                    DocketError::new(
                        "invalid_argument",
                        "--user needs --password, --token or DOCKET_PASSWORD",
                    )
                })?;
                http.login(user, &password)?;
            }
            Box::new(http)
        }
        None => Box::new(MockStore::demo()),
    };
    if let Some(port) = serve {
        if script.is_some() {
            return Err(DocketError::new(
                "invalid_argument",
                "--serve and --script are mutually exclusive",
            ));
        }
        let proxy = proxy.or_else(|| engine.clone());
        return docket::gateway::serve(store, &bind, port, proxy);
    }

    let mut shell = Shell::new(Session::new(store));

    match script {
        Some(path) => {
            let text = std::fs::read_to_string(&path).map_err(|error| {
                DocketError::new("io", format!("Cannot read {}: {}", path, error))
            })?;
            let output = run_script(&mut shell, &text)?;
            print!("{}", output);
            Ok(())
        }
        None => {
            println!("Docket {} (M0 scaffold)", env!("CARGO_PKG_VERSION"));
            match &engine {
                Some(url) => println!(
                    "Wire target: {} (record-table wire lands with handoff 032)",
                    url
                ),
                None => {
                    println!("Data: built-in mock (CUSTOMERS, ORDERS); --engine selects the wire")
                }
            }
            if let Some(user) = &user {
                println!("User: {}", user);
            }
            if engine.is_some() && user.is_none() {
                println!("Auth: no token (an anonymous dev engine needs none)");
            }
            println!(".help for commands, .quit to exit.");
            run_repl(&mut shell)
        }
    }
}

struct Args {
    engine: Option<String>,
    script: Option<String>,
    user: Option<String>,
    token: Option<String>,
    password: Option<String>,
    serve: Option<u16>,
    bind: String,
    proxy: Option<String>,
    help: bool,
    version: bool,
}

impl Args {
    fn parse() -> Result<Self> {
        let mut args = Self {
            engine: None,
            script: None,
            user: None,
            token: None,
            password: None,
            serve: None,
            bind: "127.0.0.1".to_string(),
            proxy: None,
            help: false,
            version: false,
        };

        let mut iter = std::env::args().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--help" | "-h" => args.help = true,
                "--version" | "-V" => args.version = true,
                "--engine" => {
                    args.engine = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--engine needs a URL")
                    })?)
                }
                "--script" => {
                    args.script = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--script needs a file")
                    })?)
                }
                "--user" => {
                    args.user = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--user needs a name")
                    })?)
                }
                "--token" => {
                    args.token = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--token needs a value")
                    })?)
                }
                "--password" => {
                    args.password = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--password needs a value")
                    })?)
                }
                "--serve" => {
                    let value = iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--serve needs a port")
                    })?;
                    args.serve = Some(value.parse::<u16>().map_err(|_| {
                        DocketError::new("invalid_argument", "--serve needs a port number")
                    })?);
                }
                "--bind" => {
                    args.bind = iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--bind needs an address")
                    })?;
                }
                "--proxy" => {
                    args.proxy = Some(iter.next().ok_or_else(|| {
                        DocketError::new("invalid_argument", "--proxy needs a URL")
                    })?);
                }
                other => {
                    return Err(DocketError::new(
                        "invalid_argument",
                        format!("Unknown argument: {}", other),
                    )
                    .with_detail("try --help"))
                }
            }
        }

        Ok(args)
    }
}

fn usage() -> &'static str {
    "\
docket — dBASE III/IV-style CLI for Patricia's record-table wire

Usage:
  docket [--engine <url>] [--user <name>] [--token <token>] [--script <file>]
  docket [--engine <url>] [--user <name>] --serve <port> [--bind <address>]
  docket --help | --version

Options:
  --engine <url>   talk to the record-table wire (handoff 032)
  --user <name>    login user (or DOCKET_USER; password from --password or DOCKET_PASSWORD)
  --token <token>  bearer token (or DOCKET_TOKEN)
  --password <pw>  development convenience; prefer DOCKET_PASSWORD
  --script <file>  run a .dkt transcript and exit
  --serve <port>   read-only HTTP gateway (JSON/CSV + browser); exits only on Ctrl-C
  --bind <addr>    gateway bind address (default 127.0.0.1)
  --proxy <url>    forward /v1/* to the engine (defaults to --engine)
  -h, --help       this text
  -V, --version    version

Without --engine, Docket uses the built-in mock (CUSTOMERS, ORDERS).
"
}
