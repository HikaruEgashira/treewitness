use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter, write::SimpleFileOptions};

const LINUX: &str = "x86_64-unknown-linux-musl";
const CRATES: &[&str] = &["treewitness-core", "treewitness-sdk", "treewitness-app"];
const TARGETS: &[&str] = &[LINUX, "aarch64-apple-darwin", "x86_64-apple-darwin"];

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("starting {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} exited with {status}");
    Ok(())
}

fn output(program: &str, args: &[&str]) -> Result<String> {
    let result = Command::new(program).args(args).output()?;
    ensure!(
        result.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(String::from_utf8(result.stdout)?.trim_end().into())
}

fn package(input: &Path, destination: &Path) -> Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let mut archive = ZipWriter::new(tmp.as_file_mut());
    let options = SimpleFileOptions::default()
        .last_modified_time(DateTime::default())
        .unix_permissions(0o755)
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(9));
    archive.start_file("bootstrap", options)?;
    io::copy(&mut fs::File::open(input)?, &mut archive)?;
    archive.finish()?.flush()?;
    tmp.persist(destination)?;
    Ok(())
}

fn cargo(args: &[&str]) -> Result<()> {
    run(Command::new("cargo").args(args))
}

fn lambda(target_dir: &Path) -> Result<()> {
    cargo(&[
        "build",
        "--locked",
        "--release",
        "--bin",
        "bootstrap",
        "--target",
        LINUX,
    ])?;
    let bootstrap = target_dir.join(LINUX).join("release/bootstrap");
    let archive = Path::new("dist/local-quality.zip");
    let tmp = tempfile::tempdir()?;
    let repeated = tmp.path().join("repeat.zip");
    package(&bootstrap, archive)?;
    package(&bootstrap, &repeated)?;
    ensure!(
        fs::read(archive)? == fs::read(repeated)?,
        "nondeterministic Lambda archive"
    );
    let mut zip = ZipArchive::new(fs::File::open(archive)?)?;
    ensure!(zip.len() == 1, "unexpected Lambda archive layout");
    let entry = zip.by_name("bootstrap")?;
    ensure!(
        entry.unix_mode().is_some_and(|mode| mode & 0o777 == 0o755),
        "unexpected bootstrap mode"
    );
    drop(entry);
    zip.extract(tmp.path())?;
    let extracted = tmp.path().join("bootstrap");
    ensure!(
        fs::metadata(&extracted)?.permissions().mode() & 0o111 != 0,
        "bootstrap is not executable"
    );
    let path = extracted.to_str().context("non-UTF-8 temporary path")?;
    let kind = output("file", &[path])?;
    ensure!(
        kind.contains("ELF 64-bit") && kind.contains("x86-64"),
        "unexpected executable: {kind}"
    );
    ensure!(
        !output("readelf", &["-l", path])?.contains("INTERP"),
        "dynamically linked Lambda"
    );
    run(Command::new("cargo")
        .args([
            "test",
            "--locked",
            "-p",
            "treewitness-app",
            "--test",
            "runtime",
        ])
        .env("TREEWITNESS_BOOTSTRAP", &extracted))
}

fn distribution(target: &str, run_workspace_tests: bool) -> Result<()> {
    ensure!(TARGETS.contains(&target), "unsupported target {target}");
    let metadata: Value = serde_json::from_str(&output(
        "cargo",
        &["metadata", "--no-deps", "--format-version", "1"],
    )?)?;
    let target_dir = Path::new(
        metadata["target_directory"]
            .as_str()
            .context("missing Cargo target directory")?,
    );
    fs::create_dir_all("dist")?;
    if target == LINUX {
        run(Command::new("python3").args(["-B", "-m", "unittest", "discover", "-s", "tests"]))?;
        run(&mut Command::new("sisakulint"))?;
        run(Command::new("terraform").args(["fmt", "-check", "-recursive"]))?;
        for args in [
            &["init", "-backend=false", "-input=false"][..],
            &["validate"],
        ] {
            run(Command::new("terraform")
                .arg("-chdir=terraform/modules/treewitness")
                .args(args))?;
        }
        if run_workspace_tests {
            cargo(&["test", "--workspace", "--locked"])?;
        }
        cargo(&["package", "--workspace", "--exclude", "xtask", "--locked"])?;
        lambda(target_dir)?;
        for name in CRATES {
            let asset = format!("{name}-{}.crate", env!("CARGO_PKG_VERSION"));
            fs::copy(
                target_dir.join("package").join(&asset),
                Path::new("dist").join(asset),
            )?;
        }
    }
    cargo(&[
        "build",
        "--locked",
        "--release",
        "--bin",
        "treewitness",
        "--target",
        target,
    ])?;
    let binary = Path::new("dist").join(format!("treewitness-{target}"));
    fs::copy(target_dir.join(target).join("release/treewitness"), &binary)?;
    if target != LINUX {
        system_libs_only(&binary, target)?;
    }
    run(Command::new(binary).args(["--revision", "HEAD"]))
}

fn assets() -> Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir("dist")?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

fn gh_api(endpoint: &str) -> Result<Value> {
    Ok(serde_json::from_str(&output("gh", &["api", endpoint])?)?)
}

fn prepare_release() -> Result<()> {
    let tag = env::var("GITHUB_REF_NAME")?;
    let repo = env::var("GITHUB_REPOSITORY")?;
    ensure!(
        tag == format!("v{}", env!("CARGO_PKG_VERSION")),
        "release version mismatch"
    );
    let metadata: Value = serde_json::from_str(&output(
        "cargo",
        &["metadata", "--no-deps", "--format-version", "1"],
    )?)?;
    for package in metadata["packages"]
        .as_array()
        .context("missing packages")?
    {
        ensure!(
            package["version"] == env!("CARGO_PKG_VERSION"),
            "workspace version mismatch"
        );
    }
    let reference = gh_api(&format!("repos/{repo}/git/ref/tags/{tag}"))?;
    ensure!(
        reference["object"]["type"] == "tag",
        "release requires an annotated tag"
    );
    let oid = reference["object"]["sha"]
        .as_str()
        .context("missing tag SHA")?;
    let object = gh_api(&format!("repos/{repo}/git/tags/{oid}"))?;
    let head = output("git", &["rev-parse", "HEAD"])?;
    ensure!(
        object["tag"] == tag
            && object["object"]["type"] == "commit"
            && object["object"]["sha"] == head.as_str(),
        "release tag or commit mismatch"
    );
    // The tag is made by CI, so the trust is in main, which accepts only signed commits.
    let commit = gh_api(&format!("repos/{repo}/commits/{head}"))?;
    ensure!(
        commit["commit"]["verification"]["verified"] == true,
        "release commit is not signed"
    );
    let compare = gh_api(&format!("repos/{repo}/compare/{head}...main"))?;
    ensure!(
        matches!(compare["status"].as_str(), Some("ahead" | "identical")),
        "release commit is not on main"
    );
    let (_, sums) = checked_assets(false)?;
    fs::write("dist/SHA256SUMS", sums)?;
    Ok(())
}

fn checked_assets(include_manifest: bool) -> Result<(Vec<PathBuf>, String)> {
    let dist = Path::new("dist");
    let mut expected = vec![dist.join("local-quality.zip")];
    expected.extend(
        TARGETS
            .iter()
            .map(|target| dist.join(format!("treewitness-{target}"))),
    );
    expected.extend(
        CRATES
            .iter()
            .map(|name| dist.join(format!("{name}-{}.crate", env!("CARGO_PKG_VERSION")))),
    );
    if include_manifest {
        expected.push(dist.join("SHA256SUMS"));
    }
    expected.sort();
    let paths = assets()?;
    ensure!(
        paths == expected,
        "release asset set mismatch: expected {expected:?}, found {paths:?}"
    );
    let mut sums = String::new();
    for path in &paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid asset name")?;
        if name != "SHA256SUMS" {
            let bytes = fs::read(path)?;
            ensure!(!bytes.is_empty(), "empty release asset {name}");
            let digest = hex::encode(Sha256::digest(bytes));
            sums.push_str(&format!("{digest}  {name}\n"));
        }
    }
    Ok((paths, sums))
}

fn publish_release() -> Result<()> {
    let tag = env::var("GITHUB_REF_NAME")?;
    let (paths, sums) = checked_assets(true)?;
    ensure!(
        fs::read_to_string("dist/SHA256SUMS")? == sums,
        "release asset digest mismatch"
    );
    run(Command::new("gh")
        .args([
            "release",
            "create",
            &tag,
            "--verify-tag",
            "--generate-notes",
        ])
        .args(paths))?;
    let release = gh_api(&format!(
        "repos/{}/releases/tags/{tag}",
        env::var("GITHUB_REPOSITORY")?
    ))?;
    ensure!(release["immutable"] == true, "published release is mutable");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, input, dest] if cmd == "package" => package(Path::new(input), Path::new(dest)),
        [cmd, target] if cmd == "distribution" => distribution(target, true),
        [cmd, target, flag] if cmd == "distribution" && flag == "--skip-workspace-tests" => {
            distribution(target, false)
        }
        [cmd] if cmd == "prepare-release" => prepare_release(),
        [cmd] if cmd == "publish-release" => publish_release(),
        _ => bail!(
            "usage: xtask package INPUT OUTPUT | distribution TARGET [--skip-workspace-tests] | prepare-release | publish-release"
        ),
    }
}

/// The nix devShell links libiconv from /nix/store, which end users lack; point it at the macOS copy.
fn system_libs_only(binary: &Path, target: &str) -> Result<()> {
    let path = binary.to_str().context("non-UTF-8 path")?;
    let libs = output("otool", &["-L", path])?;
    let mut changed = false;
    for lib in libs.lines().skip(1).filter_map(|l| l.split_whitespace().next()) {
        if lib.starts_with("/usr/lib/") || lib.starts_with("/System/") {
            continue;
        }
        ensure!(lib.ends_with("/libiconv.2.dylib"), "{target} binary links {lib}");
        run(Command::new("install_name_tool").args(["-change", lib, "/usr/lib/libiconv.2.dylib", path]))?;
        changed = true;
    }
    if changed {
        run(Command::new("codesign").args(["--force", "--sign", "-", path]))?;
    }
    let libs = output("otool", &["-L", path])?;
    for lib in libs.lines().skip(1).filter_map(|l| l.split_whitespace().next()) {
        ensure!(lib.starts_with("/usr/lib/") || lib.starts_with("/System/"), "{target} binary links {lib}");
    }
    Ok(())
}
