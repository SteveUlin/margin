//! The pinned build: `<home>/bin/margin`, a symlink to a copy of one margin binary kept beside
//! it (`<home>/bin/margin-<content hash>`). `margin pin` makes it from the build it is run from.
//!
//! While a pin exists, panes and the daemon follow it and not the newest build: `margin open`
//! launches panes with the link, a running pane re-execs the link when its target changes
//! (app.rs), and so does the daemon (daemon.rs). A `cargo build` then restarts nothing. With no
//! pin everything is as it was: a pane follows its own executable.
//!
//! The link is replaced by a rename, so a reader sees the old target or the new one, and the
//! copy it names is complete before the link moves.
//!
//! The files margin ships beside the binary (`SHARED`: the provider scripts) are pinned the same
//! way: `<home>/share/margin`, a link to a copy of them (`<home>/share/margin-<content hash>/`).
//! A pinned binary sits in no checkout, so help and handler registrations name that link
//! (`help::Ctx::here`), and the checkout can move or go.

use std::path::{Path, PathBuf};

/// The directory under the store's home. Not a project: `store::projects` leaves it out.
pub const DIR: &str = "bin";

pub fn dir(home: &Path) -> PathBuf {
    home.join(DIR)
}

/// The link panes and the daemon run: `<home>/bin/margin`.
pub fn link(home: &Path) -> PathBuf {
    dir(home).join("margin")
}

/// The file the pin names now, when there is a pin and that file exists.
pub fn target(home: &Path) -> Option<PathBuf> {
    let t = std::fs::read_link(link(home)).ok()?;
    let t = if t.is_absolute() { t } else { dir(home).join(t) };
    t.is_file().then_some(t)
}

/// The stable path to run margin by: the pin's link when this home has a pin, else the running
/// binary (`help::bin_path`: a nix build's wrapper, not the file behind it). Everything that
/// writes a path to margin into something that outlives this process asks here: a pane or a
/// daemon it starts, a systemd unit, a hook entry, Zellij's copy command, a handler's
/// `$MARGIN_BIN`, the `{{bin}}` of rendered help. Never the pinned copy itself
/// (`margin-<hash>`): `pin` removes that file two pins later, and the link is what moves.
pub fn stable_bin(home: &Path) -> PathBuf {
    match target(home) {
        Some(_) => std::path::absolute(link(home)).unwrap_or_else(|_| link(home)),
        None => crate::help::bin_path(),
    }
}

/// The directory under the store's home for the shipped files. Not a project either.
pub const SHARE_DIR: &str = "share";

/// What `margin pin` copies from the shipped files, as paths under the checkout (or under a nix
/// install's `share/margin`): everything help renders a path to.
pub const SHARED: &[&str] = &["providers"];

/// The link to the pinned copy of the shipped files: `<home>/share/margin`.
pub fn share(home: &Path) -> PathBuf {
    home.join(SHARE_DIR).join("margin")
}

fn has_shared(dir: &Path) -> bool {
    dir.join("providers/jj").is_file()
}

/// Where the shipped files are for this build, when they still are anywhere: a nix install's
/// `share/margin` (compiled in, `MARGIN_SHARE_BUILTIN` in flake.nix), else the checkout this
/// binary was built in.
pub fn share_source() -> Option<PathBuf> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    option_env!("MARGIN_SHARE_BUILTIN")
        .map(PathBuf::from)
        .into_iter()
        .chain([checkout])
        .find(|d| has_shared(d))
        .map(|d| d.canonicalize().unwrap_or(d))
}

/// Every file under `dir`, as (path relative to `root`, bytes, executable?), in name order.
fn files_under(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>, bool)>) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let err = |e: std::io::Error| format!("read {}: {e}", dir.display());
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).map_err(err)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files_under(root, &p, out)?;
        } else {
            let exec = std::fs::metadata(&p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false);
            let bytes = std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
            out.push((p.strip_prefix(root).unwrap_or(&p).to_path_buf(), bytes, exec));
        }
    }
    Ok(())
}

/// Pin the shipped files of `src` (a checkout, or a nix `share/margin`): copy `SHARED` to
/// `<home>/share/margin-<hash>/` (unless that copy is there already) and move the link
/// `<home>/share/margin` onto it in one rename. As with the binary, the copy the link named
/// before is kept (a handler may be running a script in it) and older ones are removed.
/// Returns the link.
pub fn pin_share(home: &Path, src: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let mut files = Vec::new();
    for part in SHARED {
        files_under(src, &src.join(part), &mut files)?;
    }
    let mut all = Vec::new();
    for (rel, bytes, exec) in &files {
        all.extend_from_slice(rel.to_string_lossy().as_bytes());
        all.extend_from_slice(&[0, *exec as u8]);
        all.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        all.extend_from_slice(bytes);
    }
    let d = home.join(SHARE_DIR);
    std::fs::create_dir_all(&d).map_err(|e| format!("create {}: {e}", d.display()))?;
    let name = format!("margin-{}", short_hash(&all));
    let (dest, link) = (d.join(&name), share(home));
    let before = std::fs::read_link(&link).ok().map(|t| d.join(t));
    let tmp = |what: &str| d.join(format!(".{what}.{}.tmp", std::process::id()));
    if !dest.is_dir() {
        let t = tmp("copy");
        let _ = std::fs::remove_dir_all(&t);
        let write = || -> std::io::Result<()> {
            for (rel, bytes, exec) in &files {
                let to = t.join(rel);
                std::fs::create_dir_all(to.parent().unwrap_or(&t))?;
                std::fs::write(&to, bytes)?;
                std::fs::set_permissions(&to, std::fs::Permissions::from_mode(if *exec { 0o755 } else { 0o644 }))?;
            }
            std::fs::rename(&t, &dest)
        };
        write().map_err(|e| {
            let _ = std::fs::remove_dir_all(&t);
            format!("write {}: {e}", dest.display())
        })?;
    }
    if before.as_deref() != Some(dest.as_path()) {
        let t = tmp("link");
        let _ = std::fs::remove_file(&t);
        std::os::unix::fs::symlink(&name, &t).and_then(|_| std::fs::rename(&t, &link)).map_err(|e| {
            let _ = std::fs::remove_file(&t);
            format!("link {}: {e}", link.display())
        })?;
    }
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        let p = e.path();
        if e.file_name().to_string_lossy().starts_with("margin-") && p != dest && Some(&p) != before.as_ref() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    Ok(link)
}

/// The first 12 hex digits of a 64-bit hash of the binary: enough to tell builds apart.
fn short_hash(bytes: &[u8]) -> String {
    format!("{:016x}", crate::util::fnv64(bytes))[..12].to_string()
}

/// Pin `exe`: copy it to `<home>/bin/margin-<hash>` (unless that copy is there already) and
/// move the link onto it. The copy the link named before is kept, so a process still running
/// it keeps its file; older copies are removed. Returns the copy's path.
pub fn pin(home: &Path, exe: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let bytes = std::fs::read(exe).map_err(|e| format!("read {}: {e}", exe.display()))?;
    let d = dir(home);
    std::fs::create_dir_all(&d).map_err(|e| format!("create {}: {e}", d.display()))?;
    let name = format!("margin-{}", short_hash(&bytes));
    let dest = d.join(&name);
    let before = target(home);
    let tmp = |what: &str| d.join(format!(".{what}.{}.tmp", std::process::id()));
    if !dest.is_file() {
        let t = tmp("copy");
        std::fs::write(&t, &bytes)
            .and_then(|_| std::fs::set_permissions(&t, std::fs::Permissions::from_mode(0o755)))
            .and_then(|_| std::fs::rename(&t, &dest))
            .map_err(|e| {
                let _ = std::fs::remove_file(&t);
                format!("write {}: {e}", dest.display())
            })?;
    }
    if before.as_deref() != Some(dest.as_path()) {
        let t = tmp("link");
        let _ = std::fs::remove_file(&t);
        // a relative target: the store can be moved, or seen under another mount point
        std::os::unix::fs::symlink(&name, &t).and_then(|_| std::fs::rename(&t, link(home))).map_err(|e| {
            let _ = std::fs::remove_file(&t);
            format!("link {}: {e}", link(home).display())
        })?;
    }
    for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
        let p = e.path();
        if e.file_name().to_string_lossy().starts_with("margin-") && p != dest && Some(&p) != before.as_ref() {
            let _ = std::fs::remove_file(p);
        }
    }
    Ok(dest)
}

/// `margin pin --show`, and the doctor's first pin line.
pub fn show(home: &Path) -> String {
    match target(home) {
        Some(t) => format!("{} -> {}", link(home).display(), t.display()),
        None => "nothing pinned".to_string(),
    }
}

/// The binary process `pid` runs (`/proc/<pid>/exe`), without the kernel's mark for a file that
/// was replaced since.
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    let p = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let s = p.to_string_lossy();
    Some(PathBuf::from(s.strip_suffix(" (deleted)").unwrap_or(&s)))
}

/// Does process `pid` run the pinned copy? None when it cannot be told (no pin, no /proc).
pub fn runs_pin(home: &Path, pid: u32) -> Option<bool> {
    let t = target(home)?;
    let e = exe_of(pid)?;
    Some(std::fs::canonicalize(&t).unwrap_or(t) == e)
}

/// The panes and daemons of this store that are running, and whether each runs the pin: for
/// `margin doctor`. Found through /proc: a margin process whose first argument is `view` or
/// `daemon`, with this store's `--home` (or none, when this store is the default one).
pub fn report(home: &Path) -> String {
    let Some(t) = target(home) else { return String::new() };
    let mut out = format!("pin: {} -> {}\n", link(home).display(), t.file_name().unwrap_or_default().to_string_lossy());
    let me = std::process::id();
    let default_home = crate::store::default_home() == home;
    let mut pids: Vec<u32> =
        std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_string_lossy().parse().ok()).collect();
    pids.sort();
    for pid in pids.into_iter().filter(|p| *p != me) {
        let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
        let args: Vec<String> = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        let is_margin = args.first().and_then(|a| Path::new(a).file_name()).map(|n| n.to_string_lossy().starts_with("margin")).unwrap_or(false);
        if !is_margin || args.len() < 2 || !matches!(args[1].as_str(), "view" | "daemon") {
            continue;
        }
        let its_home = args.iter().position(|a| a == "--home").and_then(|i| args.get(i + 1));
        if !its_home.map(|h| Path::new(h) == home).unwrap_or(default_home) {
            continue;
        }
        let what = if args[1] == "view" { format!("pane {}", args.get(2).cloned().unwrap_or_default()) } else { "daemon".to_string() };
        let how = match (runs_pin(home, pid), exe_of(pid)) {
            (Some(true), _) => "runs the pin".to_string(),
            (_, Some(e)) if args[1] == "daemon" => format!("runs {} (not the pin: it moves there once its runs in flight finish)", e.display()),
            (_, Some(e)) => format!("runs {} (not the pin: it moves to the pin when the pin next changes)", e.display()),
            _ => "runs a binary that cannot be read".to_string(),
        };
        out += &format!("  {what} (pid {pid}): {how}\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pin is a copy named by its content and a link to it; pinning another build moves the
    /// link, keeps the copy before it and removes the ones older than that.
    #[test]
    fn pin_copies_the_binary_and_moves_the_link_keeping_one_before() {
        let home = std::env::temp_dir().join(format!("margin-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!((target(&home), show(&home).as_str()), (None, "nothing pinned"));
        assert_eq!(stable_bin(&home), std::env::current_exe().unwrap(), "no pin: the running binary");
        let build = |n: &str| {
            let p = home.join(format!("build-{n}"));
            std::fs::write(&p, format!("#!/bin/sh\necho {n}\n")).unwrap();
            p
        };
        let a = pin(&home, &build("a")).unwrap();
        assert_eq!(target(&home), Some(a.clone()));
        assert_eq!(stable_bin(&home), link(&home), "a pin: the link, never the hashed copy");
        assert!(std::fs::symlink_metadata(link(&home)).unwrap().file_type().is_symlink());
        // read through the link and check the mode, without running the copy: another test's
        // fork can still hold the descriptor the copy was written through, and exec then fails
        // with "Text file busy" (seen under load)
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::read_to_string(link(&home)).unwrap(), "#!/bin/sh\necho a\n", "the link reads as the copy");
        assert_eq!(std::fs::metadata(link(&home)).unwrap().permissions().mode() & 0o777, 0o755, "and it can be run");
        assert_eq!(pin(&home, &build("a")).unwrap(), a, "the same build again: the same copy");
        let b = pin(&home, &build("b")).unwrap();
        assert!(a != b && target(&home) == Some(b.clone()) && a.is_file(), "the one before is kept");
        let c = pin(&home, &build("c")).unwrap();
        assert!(target(&home) == Some(c.clone()) && b.is_file() && !a.is_file(), "older ones go");
        assert!(show(&home).ends_with(&format!("-> {}", c.display())));
        // the directory is not a project
        assert!(!crate::store::projects(&home).contains(&DIR.to_string()));
        std::fs::remove_dir_all(&home).ok();
    }

    /// The shipped files are pinned like the binary: a copy named by its content, a link moved
    /// onto it in one rename, the copy before kept. Help then names the link, not the checkout.
    #[test]
    fn pin_share_copies_the_provider_scripts_and_help_names_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("margin-pin-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let src = home.join("checkout");
        std::fs::create_dir_all(src.join("providers/lib")).unwrap();
        std::fs::write(src.join("providers/jj"), "#!/bin/sh\necho one\n").unwrap();
        std::fs::set_permissions(src.join("providers/jj"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(src.join("providers/lib/session.sh"), "x=1\n").unwrap();
        std::fs::write(src.join("README.md"), "not shipped\n").unwrap();
        let home = home.join("store");
        assert!(
            crate::help::providers_for(&home).starts_with('/') || crate::help::providers_for(&home) == crate::help::NO_PROVIDERS,
            "no pin: the build's own"
        );

        let link = pin_share(&home, &src).unwrap();
        assert_eq!(link, home.join("share/margin"));
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(link.join("providers/jj")).unwrap(), "#!/bin/sh\necho one\n");
        assert_eq!(std::fs::metadata(link.join("providers/jj")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(std::fs::metadata(link.join("providers/lib/session.sh")).unwrap().permissions().mode() & 0o777, 0o644);
        assert!(!link.join("README.md").exists(), "only what help names a path to");
        assert_eq!(crate::help::providers_for(&home), link.join("providers").display().to_string(), "help names the pinned copy");

        let first = std::fs::canonicalize(&link).unwrap();
        pin_share(&home, &src).unwrap();
        assert_eq!(std::fs::canonicalize(&link).unwrap(), first, "the same files again: the same copy");
        std::fs::write(src.join("providers/jj"), "#!/bin/sh\necho two\n").unwrap();
        pin_share(&home, &src).unwrap();
        let second = std::fs::canonicalize(&link).unwrap();
        assert!(second != first && first.is_dir(), "the one before is kept");
        assert_eq!(std::fs::read_to_string(link.join("providers/jj")).unwrap(), "#!/bin/sh\necho two\n");
        std::fs::write(src.join("providers/jj"), "#!/bin/sh\necho three\n").unwrap();
        pin_share(&home, &src).unwrap();
        assert!(!first.is_dir() && second.is_dir(), "older ones go");
        assert!(crate::store::projects(&home).is_empty(), "share is not a project");
        std::fs::remove_dir_all(home.parent().unwrap()).ok();
    }
}
