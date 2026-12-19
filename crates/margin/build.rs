//! Finds the change this build was made from and hands it to the crate as MARGIN_BUILD_REV_STR,
//! for `margin --version`. It never fails the build: a missing tool or repository falls through
//! to the next source, and the last is the word `unknown`.
//!
//! Order: (1) `$MARGIN_BUILD_REV`, set by a nix build that has no repository; (2) jj, `@` when it
//! holds changes (marked `+changes`), else `@-`; (3) git's short HEAD; (4) `unknown`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=MARGIN_BUILD_REV");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into()));
    let rev = from_env().or_else(|| from_jj(&manifest)).or_else(|| from_git(&manifest)).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=MARGIN_BUILD_REV_STR={rev}");
    watch(&manifest);
}

fn from_env() -> Option<String> {
    std::env::var("MARGIN_BUILD_REV").ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).current_dir(dir).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_string())
}

/// `--ignore-working-copy`: the build must not snapshot the tree it is describing.
fn from_jj(dir: &Path) -> Option<String> {
    let t = r#"change_id.short(8) ++ " " ++ commit_id.short(8) ++ " " ++ if(empty, "empty", "full")"#;
    let q = |rev: &str| run(dir, "jj", &["log", "--no-graph", "--ignore-working-copy", "-r", rev, "-T", t]);
    let at = q("@")?;
    let (ids, state) = at.rsplit_once(' ')?;
    if state == "empty" {
        // an empty working copy holds nothing: the build is of its parent
        let parent = q("@-")?;
        let (ids, _) = parent.rsplit_once(' ')?;
        return Some(ids.to_string());
    }
    Some(format!("{ids} +changes"))
}

fn from_git(dir: &Path) -> Option<String> {
    run(dir, "git", &["rev-parse", "--short=8", "HEAD"]).filter(|s| !s.is_empty())
}

/// Rerun when the checkout moves. Ran `ls -la .jj .jj/working_copy` in a jj workspace: `.jj/repo`
/// there is a file holding a relative path to the shared repo (so no op_heads directory of its
/// own), and `.jj/working_copy/checkout`
/// is rewritten by every jj command that moves the working copy to another operation. In a
/// repo's own `.jj` `repo/op_heads/heads` changes too, and `.git/HEAD` covers git. Ran jj with
/// --ignore-working-copy after an edit: `@` still reads empty until some jj command snapshots, so
/// `+changes` can lag the files by one jj command (read: the flag only sees what jj has seen).
fn watch(manifest: &Path) {
    let mut dir = Some(manifest);
    while let Some(d) = dir {
        for rel in [".jj/working_copy/checkout", ".jj/repo/op_heads/heads", ".git/HEAD"] {
            let p = d.join(rel);
            if p.exists() {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
        dir = d.parent();
    }
}
