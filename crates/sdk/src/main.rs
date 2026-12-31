mod verify;

use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use lexopt::prelude::*;
use treewitness_sdk::{Backend, record};

const HELP: &str = "Check signed test results before a merge or a release

Usage: treewitness verify --attestations DIR [--policy FILE] [--commit REV]
                          [--repository OWNER/REPO] [--repo PATH]

  --attestations DIR       Sigstore bundles (*.json) of in-toto test results
  --policy FILE            Accepted tests and signers (default: .github/treewitness.json)
  --commit REV             Commit to check (default: HEAD)
  --repository OWNER/REPO  Repository the CI must have run in (default: $GITHUB_REPOSITORY)
  --repo PATH              Local Git repository (default: current directory)

Prints one JSON object. Exit status:
  0  verified
  3  no acceptable result: run the tests in CI
  1  the check itself could not run
  2  usage error

Commands for repositories that use the Treewitness GitHub App:
  treewitness [--repo PATH] [--revision REV] [--output FILE]
      Print the quality-v1 record of a tested commit, or write it to FILE
  treewitness check-history
      Verify the historical pleno-dlp fixture with an authenticated gh CLI

Options:
  -h, --help     Print this help
  -V, --version  Print the CLI version";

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
    let digest = treewitness_sdk::verify(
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

fn verify_attestations(args: &mut lexopt::Parser) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut request = verify::Request {
        git: PathBuf::from("."),
        commit: "HEAD".into(),
        repository: env::var("GITHUB_REPOSITORY").unwrap_or_default(),
        policy: PathBuf::from(".github/treewitness.json"),
        attestations: PathBuf::new(),
    };
    while let Some(arg) = args.next()? {
        match arg {
            Long("repo") => request.git = args.value()?.into(),
            Long("commit") => request.commit = args.value()?.string()?,
            Long("repository") => request.repository = args.value()?.string()?,
            Long("policy") => request.policy = args.value()?.into(),
            Long("attestations") => request.attestations = args.value()?.into(),
            _ => return Err(arg.unexpected().into()),
        }
    }
    if request.attestations.as_os_str().is_empty() {
        return Err(lexopt::Error::from("--attestations is required").into());
    }
    let (result, verified) = verify::run(&request)?;
    println!("{result}");
    Ok(ExitCode::from(if verified { 0 } else { 3 }))
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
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
                return Ok(ExitCode::SUCCESS);
            }
            Long("version") | Short('V') => {
                println!("treewitness {}", env!("CARGO_PKG_VERSION"));
                return Ok(ExitCode::SUCCESS);
            }
            Value(command) if command == "verify" => return verify_attestations(&mut args),
            Value(command) if command == "check-history" => {
                if let Some(other) = args.next()? {
                    return Err(other.unexpected().into());
                }
                println!("{}", historical_digest()?);
                return Ok(ExitCode::SUCCESS);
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
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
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
