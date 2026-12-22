//! Stamp capture binaries at compile time, including linked Git worktrees.
use std::{path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

// Cargo recursively watches each directory. Expand the workspace and each
// package root so neither Cargo outputs nor test saves in crate-local target/
// directories can invalidate the next build.
fn watch_inputs(dir: &Path) {
    let mut inputs = std::fs::read_dir(dir)
        .expect("read workspace")
        .map(|entry| entry.expect("read workspace entry").path())
        .collect::<Vec<_>>();
    inputs.sort();
    for path in inputs {
        if path.ends_with(".git") || path.ends_with("target") {
            continue;
        }
        if (path.ends_with("crates") || dir.ends_with("crates"))
            && !path.is_symlink()
            && path.is_dir()
        {
            watch_inputs(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn main() {
    watch_inputs(Path::new("../.."));
    // A packed branch has no loose ref. A missing Cargo input forces every
    // build to rerun, so watch the worktree reflog and only existing files.
    for name in ["HEAD", "index", "logs/HEAD", "packed-refs"]
        .into_iter()
        .chain(git(&["symbolic-ref", "-q", "HEAD"]).as_deref())
    {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && Path::new(&path).is_file()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(sha) = git(&["rev-parse", "--verify", "HEAD"]) {
        println!("cargo:rustc-env=ELNATH_BUILD_SHA={sha}");
    }
    if let Some(status) = git(&["status", "--porcelain=v1", "--untracked-files=normal"]) {
        println!("cargo:rustc-env=ELNATH_BUILD_DIRTY={}", !status.is_empty());
    }
}
