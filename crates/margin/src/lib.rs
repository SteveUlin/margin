//! margin: live boards in a terminal pane, as a command line and a library.
//!
//! The public surface is deliberate and small: what a program that builds on margin needs, and
//! nothing the modules happen to hold. Everything else stays private to the crate.
//!
//! A program adds a block kind with one type: implement [`Kind`], and run margin with it.
//!
//! ```no_run
//! use margin::vellum::{pen::Pen, style::Style};
//! use margin::{kind, Block, Ctx, Drawn, Kind, KindSchema, Ty};
//!
//! struct Word;
//! impl Kind for Word {
//!     fn schema(&self) -> KindSchema {
//!         kind("word").about("one word, in green").field("text", Ty::Text, "the word")
//!     }
//!     fn draw(&self, pen: &mut Pen, b: &Block, cx: &Ctx) -> Drawn {
//!         pen.put(cx.area.x, cx.area.y, b.s("text"), Style::fg(cx.p.green));
//!         Drawn::default()
//!     }
//! }
//!
//! fn main() {
//!     margin::run_with(&[&Word])
//! }
//! ```

// A tuple type here is local to a field or a binding with its parts named in the comment beside
// it; an alias for each would name a type used once (12 places on 2026-12-17).
#![allow(clippy::type_complexity)]

mod app;
mod builtins;
mod checks;
mod claude;
mod cli;
mod components;
mod config;
mod consumer;
mod daemon;
mod data;
mod demo;
mod depmap;
mod detail;
mod diffblock;
mod doc;
mod doctor;
mod entry;
mod example;
mod export;
mod graph;
mod handler;
mod help;
mod highlight;
mod host;
mod import;
mod kinds;
mod mdoc;
mod meter;
mod owner;
mod pin;
mod record;
mod scene;
mod select;
mod source;
mod stops;
mod store;
mod tabs;
mod theme;
mod timeline;
mod toast;
mod trail;
mod util;
mod walk;
mod watch;
mod watched;
mod who;
mod why;
mod zj;

pub use doc::{Block, Ty};
pub use kinds::{kind, lines, register, Ctx, Drawn, Kind, KindSchema};
/// The vellum this margin was built with: a kind draws with its pen, styles and palette.
pub use vellum;

/// Run the margin command line (what the `margin` binary does). Never returns.
pub fn run() -> ! {
    run_with(&[])
}

/// Run the margin command line knowing `kinds` besides margin's own: every command, the daemon
/// and the pane check, list and draw them. A registration margin cannot use (a name taken or
/// malformed, a field margin keeps for itself, a second registration) stops the binary here with
/// one line on stderr and exit status 2, before any command runs. Never returns.
pub fn run_with(kinds: &[&'static dyn Kind]) -> ! {
    if let Err(e) = kinds::register(kinds) {
        eprintln!("margin: {e}");
        std::process::exit(2);
    }
    cli::main();
    std::process::exit(0)
}
