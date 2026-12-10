//! Release automation.
//!
//! ```text
//! cargo xtask --patch -m "message"   0.1.0 -> 0.1.1
//! cargo xtask --minor -m "message"   0.1.0 -> 0.2.0
//! cargo xtask --major -m "message"   0.1.0 -> 1.0.0
//! ```
//!
//! Steps:
//!
//! 1. Checks that the working tree is clean and `main` is checked out.
//! 2. Bumps `[workspace.package] version` in the root `Cargo.toml` (every
//!    crate inherits it) and updates `Cargo.lock`.
//! 3. Commits both files with the message, tags the commit `vX.Y.Z` and
//!    pushes the branch and the tag together.
//! 4. The pushed tag starts `.github/workflows/release.yml`, which builds
//!    the program and publishes a GitHub release with the message.
//!
//! `--dry-run` prints the new version and the commands without changing
//! anything.

use anyhow::{Context, bail, ensure};
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE: &str = "usage: cargo xtask (--patch | --minor | --major) -m \"message\" [--dry-run]";
/// Releases are made from this branch only.
const RELEASE_BRANCH: &str = "main";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bump {
    Patch,
    Minor,
    Major,
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    bump: Bump,
    message: String,
    dry_run: bool,
}

fn parse_args(args: impl IntoIterator<Item = String>) -> anyhow::Result<Args> {
    let mut bump = None;
    let mut message = None;
    let mut dry_run = false;
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let b = match a.as_str() {
            "--patch" => Bump::Patch,
            "--minor" => Bump::Minor,
            // "--maijor" is accepted as a common misspelling.
            "--major" | "--maijor" => Bump::Major,
            "-m" | "--message" => {
                message = Some(args.next().context("-m needs a message")?);
                continue;
            }
            "--dry-run" => {
                dry_run = true;
                continue;
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        };
        ensure!(bump.is_none(), "give only one of --patch, --minor, --major");
        bump = Some(b);
    }
    let bump = bump.with_context(|| format!("missing --patch, --minor or --major\n{USAGE}"))?;
    let message = message
        .filter(|m| !m.trim().is_empty())
        .with_context(|| format!("missing -m \"message\"\n{USAGE}"))?;
    Ok(Args {
        bump,
        message,
        dry_run,
    })
}

/// A `major.minor.patch` version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version(u64, u64, u64);

impl Version {
    fn parse(s: &str) -> anyhow::Result<Self> {
        let parts: Vec<&str> = s.split('.').collect();
        let [ma, mi, pa] = parts.as_slice() else {
            bail!("version `{s}` is not major.minor.patch");
        };
        let n = |p: &str| {
            p.parse::<u64>()
                .with_context(|| format!("bad version `{s}`"))
        };
        Ok(Self(n(ma)?, n(mi)?, n(pa)?))
    }

    fn bump(self, b: Bump) -> Self {
        let Self(ma, mi, pa) = self;
        match b {
            Bump::Patch => Self(ma, mi, pa + 1),
            Bump::Minor => Self(ma, mi + 1, 0),
            Bump::Major => Self(ma + 1, 0, 0),
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Finds `version = "..."` in the `[workspace.package]` table. Returns the
/// version and the byte range of its text.
fn find_version(manifest: &str) -> anyhow::Result<(Version, std::ops::Range<usize>)> {
    let mut in_table = false;
    let mut offset = 0;
    for line in manifest.split_inclusive('\n') {
        let t = line.trim();
        if t.starts_with('[') {
            in_table = t == "[workspace.package]";
        } else if in_table
            && let Some(rest) = t.strip_prefix("version")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            let value = value.trim();
            let inner = value
                .strip_prefix('"')
                .and_then(|v| v.split('"').next())
                .context("the workspace version is not a quoted string")?;
            let start = offset + line.find(inner).context("version text not found")?;
            return Ok((Version::parse(inner)?, start..start + inner.len()));
        }
        offset += line.len();
    }
    bail!("no `version` in [workspace.package] of the root Cargo.toml")
}

fn run(cmd: &mut Command) -> anyhow::Result<String> {
    let out = cmd
        .output()
        .with_context(|| format!("cannot run {cmd:?}"))?;
    ensure!(
        out.status.success(),
        "{cmd:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn git(root: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.current_dir(root).args(args);
    c
}

fn workspace_root() -> PathBuf {
    // xtask/ lives directly in the workspace root.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn release(args: &Args) -> anyhow::Result<()> {
    let root = workspace_root();
    let manifest_path = root.join("Cargo.toml");
    let manifest = std::fs::read_to_string(&manifest_path)?;
    let (old, range) = find_version(&manifest)?;
    let new = old.bump(args.bump);
    let tag = format!("v{new}");
    println!("version {old} -> {new} (tag {tag})");

    let branch = run(&mut git(&root, &["rev-parse", "--abbrev-ref", "HEAD"]))?;
    ensure!(
        branch == RELEASE_BRANCH,
        "releases are made from `{RELEASE_BRANCH}`, but `{branch}` is checked out"
    );
    let dirty = run(&mut git(&root, &["status", "--porcelain"]))?;
    ensure!(
        dirty.is_empty(),
        "commit or stash your changes first; the release commit must contain only the version bump:\n{dirty}"
    );
    let existing = run(&mut git(&root, &["tag", "--list", &tag]))?;
    ensure!(existing.is_empty(), "tag {tag} already exists");

    let steps: [&[&str]; 3] = [
        &[
            "commit",
            "--quiet",
            "-m",
            &args.message,
            "--",
            "Cargo.toml",
            "Cargo.lock",
        ],
        &["tag", "--annotate", &tag, "-m", &args.message],
        // Branch and tag together: either both arrive or neither does.
        &["push", "--atomic", "origin", RELEASE_BRANCH, &tag],
    ];
    if args.dry_run {
        println!("dry run: would set the version, run `cargo update --workspace`, then:");
        for s in steps {
            println!("  git {}", s.join(" "));
        }
        return Ok(());
    }

    let mut updated = manifest;
    updated.replace_range(range, &new.to_string());
    std::fs::write(&manifest_path, updated)?;
    let mut update = Command::new(env!("CARGO"));
    update
        .current_dir(&root)
        .args(["update", "--workspace", "--quiet"]);
    run(&mut update)?;
    for s in steps {
        run(&mut git(&root, s))?;
    }
    println!("pushed {tag}; GitHub Actions now builds and publishes the release");
    Ok(())
}

fn main() {
    let result = parse_args(std::env::args().skip(1)).and_then(|a| release(&a));
    if let Err(e) = result {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> anyhow::Result<Args> {
        parse_args(s.iter().map(|a| (*a).to_owned()))
    }

    #[test]
    fn parses_the_three_bumps() {
        let a = args(&["--patch", "-m", "fix"]).unwrap();
        assert_eq!(
            (a.bump, a.message.as_str(), a.dry_run),
            (Bump::Patch, "fix", false)
        );
        assert_eq!(args(&["-m", "x", "--minor"]).unwrap().bump, Bump::Minor);
        assert_eq!(args(&["--major", "-m", "x"]).unwrap().bump, Bump::Major);
        assert_eq!(args(&["--maijor", "-m", "x"]).unwrap().bump, Bump::Major);
        assert!(args(&["--major", "-m", "x", "--dry-run"]).unwrap().dry_run);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(args(&["--patch"]).is_err(), "no message");
        assert!(args(&["--patch", "-m", "  "]).is_err(), "empty message");
        assert!(args(&["-m", "x"]).is_err(), "no bump");
        assert!(
            args(&["--patch", "--minor", "-m", "x"]).is_err(),
            "two bumps"
        );
        assert!(args(&["--patch", "-m", "x", "--force"]).is_err());
    }

    #[test]
    fn bumps_versions() {
        let v = Version(0, 1, 9);
        assert_eq!(v.bump(Bump::Patch), Version(0, 1, 10));
        assert_eq!(v.bump(Bump::Minor), Version(0, 2, 0));
        assert_eq!(v.bump(Bump::Major), Version(1, 0, 0));
        assert!(Version::parse("1.2").is_err());
    }

    #[test]
    fn finds_only_the_workspace_version() {
        let m = "[package]\nversion = \"9.9.9\"\n\n[workspace.package]\nedition = \"2024\"\nversion = \"0.1.0\"\n\n[dependencies]\nx = { version = \"1.0.0\" }\n";
        let (v, r) = find_version(m).unwrap();
        assert_eq!(v, Version(0, 1, 0));
        assert_eq!(&m[r], "0.1.0");
    }
}
