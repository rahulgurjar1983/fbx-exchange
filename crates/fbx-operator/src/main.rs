//! `fbx-operator`: an operator's pilot records, built, shown, signed through `ssh-agent` and
//! submitted (plan 1zq). Every command takes `--dry-run`, which writes, signs and sends nothing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fbx_operator::{Agent, Error, Pin, Request, Tls};

const USAGE: &str = "usage:
  fbx-operator key PUBLIC_KEY_FILE
  fbx-operator identity --server URL --ca F --cert F --key F [--out PIN] [--dry-run]
  fbx-operator draft KIND --pin PIN [--set NAME=VALUE]... [--out REQUEST] [--dry-run]
  fbx-operator show REQUEST
  fbx-operator sign REQUEST --pin PIN --public-key F [--yes-i-read-it LAST6] [--dry-run]
  fbx-operator submit REQUEST --pin PIN --server URL --ca F --cert F --key F [--dry-run]
  fbx-operator pause --rail RAIL --pin PIN --public-key F --server URL --ca F --cert F --key F [--dry-run]";

/// The command line's words: the positional ones, every `--name value`, every `--set`, and the
/// `--dry-run` switch.
#[derive(Debug, Default)]
struct Args {
    positional: Vec<String>,
    named: Vec<(String, String)>,
    sets: Vec<(String, String)>,
    dry_run: bool,
}

impl Args {
    fn parse(words: &[String]) -> Result<Self, Error> {
        let mut args = Self::default();
        let mut i = 0;
        while let Some(word) = words.get(i) {
            i += 1;
            if word == "--dry-run" {
                args.dry_run = true;
            } else if let Some(name) = word.strip_prefix("--") {
                let value = words
                    .get(i)
                    .ok_or_else(|| fail(format!("--{name} needs a value")))?;
                i += 1;
                if name == "set" {
                    let (k, v) = value
                        .split_once('=')
                        .ok_or_else(|| fail(format!("--set {value}: NAME=VALUE")))?;
                    args.sets.push((k.to_owned(), v.to_owned()));
                } else {
                    args.named.push((name.to_owned(), value.clone()));
                }
            } else {
                args.positional.push(word.clone());
            }
        }
        Ok(args)
    }

    fn get(&self, name: &str) -> Result<&str, Error> {
        self.named
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| fail(format!("--{name} is needed\n{USAGE}")))
    }

    fn optional(&self, name: &str) -> Option<&str> {
        self.named
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn first(&self) -> Result<&str, Error> {
        self.positional
            .get(1)
            .map(String::as_str)
            .ok_or_else(|| fail(USAGE.to_owned()))
    }

    fn tls(&self) -> Result<Tls, Error> {
        Ok(Tls {
            ca: PathBuf::from(self.get("ca")?),
            cert: PathBuf::from(self.get("cert")?),
            key: PathBuf::from(self.get("key")?),
        })
    }
}

fn fail(text: String) -> Error {
    fbx_operator::refusal(text)
}

fn read(path: &Path) -> Result<String, Error> {
    std::fs::read_to_string(path).map_err(|e| fail(format!("reading {}: {e}", path.display())))
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(|e| fail(format!("writing {}: {e}", path.display())))
}

fn pin(args: &Args) -> Result<Pin, Error> {
    Pin::parse(&read(Path::new(args.get("pin")?))?)
}

fn public_key(args: &Args) -> Result<fbx_journal::OperatorKey, Error> {
    fbx_operator::operator_key(&read(Path::new(args.get("public-key")?))?)
}

fn sign_file(path: &Path, args: &Args) -> Result<(), Error> {
    let pin = pin(args)?;
    let key = public_key(args)?;
    let mut request = Request::parse(&read(path)?)?;
    fbx_operator::check_pin(&request, &pin)?;
    println!("{}", fbx_operator::describe(&request)?);
    println!("signing hash: {}", fbx_operator::signing_hash(&request)?);
    if args.dry_run {
        println!("dry run: would ask the ssh-agent to sign with {key}; nothing signed or written");
        return Ok(());
    }
    let wanted = fbx_operator::confirmation(&request)?;
    let given = match args.optional("yes-i-read-it") {
        Some(given) => given.to_owned(),
        None => {
            println!(
                "To sign with {key}, confirm you read it: type the last 6 characters of the signing hash and press Enter:"
            );
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|e| fail(format!("reading your confirmation: {e}")))?;
            line
        }
    };
    if given.trim() != wanted {
        return Err(fail(String::from(
            "the confirmation is not the last 6 characters of the signing hash: nothing signed",
        )));
    }
    fbx_operator::sign(&mut request, &pin, &Agent::from_env()?, &key)?;
    write(path, &request.to_json())?;
    println!("signed with {key}; {}", fbx_operator::describe(&request)?);
    Ok(())
}

async fn submit_request(request: &Request, args: &Args) -> Result<(), Error> {
    let pin = pin(args)?;
    let server = args.get("server")?;
    fbx_operator::verify(request, &pin)?;
    let path = fbx_operator::route(request)?;
    println!("{}", fbx_operator::describe(request)?);
    if args.dry_run {
        println!("dry run: would send it to {server}{path}; nothing sent");
        return Ok(());
    }
    let answer = fbx_operator::submit(request, &pin, server, &args.tls()?).await?;
    println!("journaled: {answer}");
    Ok(())
}

async fn run(args: &Args) -> Result<(), Error> {
    match args.positional.first().map(String::as_str) {
        Some("key") => {
            println!("{}", public_key_file(args.first()?)?);
            Ok(())
        }
        Some("identity") => {
            let server = args.get("server")?;
            if args.dry_run {
                println!(
                    "dry run: would read {server}/operator/v1/identity; nothing read or written"
                );
                return Ok(());
            }
            let pin = fbx_operator::identity(server, &args.tls()?).await?;
            if let Some(out) = args.optional("out") {
                write(Path::new(out), &pin.to_json())
            } else {
                println!("{}", pin.to_json());
                Ok(())
            }
        }
        Some("draft") => {
            let request =
                fbx_operator::draft(args.first()?, &args.sets, &pin(args)?, rand::random())?;
            println!("{}", fbx_operator::describe(&request)?);
            if args.dry_run {
                println!("dry run: nothing written");
                return Ok(());
            }
            if let Some(out) = args.optional("out") {
                write(Path::new(out), &request.to_json())
            } else {
                println!("{}", request.to_json());
                Ok(())
            }
        }
        Some("show") => {
            println!(
                "{}",
                fbx_operator::describe(&Request::parse(&read(Path::new(args.first()?))?)?)?
            );
            Ok(())
        }
        Some("sign") => sign_file(Path::new(args.first()?), args),
        Some("submit") => {
            let request = Request::parse(&read(Path::new(args.first()?))?)?;
            submit_request(&request, args).await
        }
        Some("pause") => {
            let pin = pin(args)?;
            let rail = args.get("rail")?;
            let mut request = fbx_operator::draft(
                "rail_paused",
                &[(String::from("rail"), rail.to_owned())],
                &pin,
                rand::random(),
            )?;
            if args.dry_run {
                println!("{}", fbx_operator::describe(&request)?);
                println!("dry run: nothing signed or sent");
                return Ok(());
            }
            fbx_operator::sign(&mut request, &pin, &Agent::from_env()?, &public_key(args)?)?;
            submit_request(&request, args).await
        }
        _ => Err(fail(USAGE.to_owned())),
    }
}

fn public_key_file(path: &str) -> Result<fbx_journal::OperatorKey, Error> {
    fbx_operator::operator_key(&read(Path::new(path))?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match Args::parse(&words) {
        Ok(args) => run(&args).await,
        Err(e) => Err(e),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fbx-operator: {e}");
            ExitCode::FAILURE
        }
    }
}
