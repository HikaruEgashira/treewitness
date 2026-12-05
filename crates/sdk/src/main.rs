use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use lexopt::prelude::*;
use treewitness_sdk::{Backend, record, verify};

const HELP: &str = "Print the quality record for a tested commit

Usage: treewitness [--repo PATH] [--revision REV] [--output FILE]
       treewitness check-history

Options:
  --repo PATH     Git repository (default: current directory)
  --revision REV  Tested Git revision (default: HEAD)
  --output FILE   Atomically replace FILE with the generated record (default: stdout)
  -h, --help      Print this help
  -V, --version   Print the CLI version

check-history verifies the historical pleno-dlp fixture using an authenticated gh CLI.";

struct GitHub;

impl Backend for GitHub {
    type Error = io::Error;

    fn get(&mut self, path: &str) -> io::Result<serde_json::Value> {
        let result = Command::new("gh").args(["api", path]).output()?;
        if !result.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&result.stderr)
                    .trim_end()
                    .to_owned(),
            ));
        }
        Ok(serde_json::from_slice(&result.stdout)?)
    }
}

fn historical_digest() -> Result<String, Box<dyn std::error::Error>> {
    let digest = verify(
        &mut GitHub,
        "plenoai/pleno-dlp",
        "d2b023dede8d478c2d78fc7cc8aebe33e572c8ac",
        Some("2f4ad53f9cd372b9763da05e8d0c7c3e0f8f0395"),
    )?;
    if digest != "de47cbf67b729b838ebcc8dfa3d8ba2de3163291" {
        return Err("historical digest mismatch".into());
    }
    Ok(digest)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = lexopt::Parser::from_env();
    let mut repository = PathBuf::from(".");
    let mut revision = OsString::from("HEAD");
    let mut output: Option<PathBuf> = None;
    while let Some(arg) = args.next()? {
        match arg {
            Long("repo") => repository = args.value()?.into(),
            Long("revision") => revision = args.value()?,
            Long("output") => output = Some(args.value()?.into()),
            Long("help") | Short('h') => {
                println!("{HELP}");
                return Ok(());
            }
            Long("version") | Short('V') => {
                println!("treewitness {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Value(command) if command == "check-history" => {
                if let Some(other) = args.next()? {
                    return Err(other.unexpected().into());
                }
                println!("{}", historical_digest()?);
                return Ok(());
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    let receipt = record(repository, revision)?;
    if let Some(path) = output {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(&receipt)?;
        tmp.persist(path)?;
    } else {
        io::stdout().lock().write_all(&receipt)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("treewitness: {error}");
            if error.is::<lexopt::Error>() {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
