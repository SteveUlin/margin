//! What the integration tests share. Each file under `tests/` is a crate of its own and takes
//! this in with `mod common;`.

use std::io::Write;
use std::process::Child;

/// Write `stdin` to a spawned margin and close its pipe. A margin that refuses before it reads
/// its stdin (`apply --replace` without `--as`) may exit before the write lands: the closed pipe
/// is its answer, not the test's failure (it failed tests now and then, read 2026-12-19). Any
/// other error fails the test.
pub fn feed(ch: &mut Child, stdin: &str) {
    if let Err(e) = ch.stdin.take().expect("margin spawned with a piped stdin").write_all(stdin.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "write margin's stdin: {e}");
    }
}
