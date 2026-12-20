//! Stamp capture binaries at compile time, including linked Git worktrees.
use std::process::Command;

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

fn main() {
    // Explicit Git triggers disable Cargo's default package scan. Watch the
    // workspace inputs as well so edits and restores refresh the dirty flag.
    println!("cargo:rerun-if-changed=build.rs");
    if let Some(entries) = git(&["-C", "../..", "ls-tree", "--name-only", "HEAD"]) {
        for path in entries.lines() {
            println!("cargo:rerun-if-changed=../../{path}");
        }
    }
    for name in ["HEAD".to_owned(), "index".to_owned()]
        .into_iter()
        .chain(git(&["symbolic-ref", "-q", "HEAD"]))
    {
        if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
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
