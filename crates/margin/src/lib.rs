//! margin: live boards in a terminal pane, as a command line and a library.
//!
//! The public surface is deliberate and small: what a program that builds on margin needs, and
//! nothing the modules happen to hold. Everything else stays private to the crate.

// A tuple type here is local to a field or a binding with its parts named in the comment beside
// it; an alias for each would name a type used once (12 places on 2026-12-17).
#![allow(clippy::type_complexity)]

mod app;
mod builtins;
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
mod graph;
mod handler;
mod help;
mod highlight;
mod host;
mod mdoc;
mod meter;
mod owner;
mod pin;
mod scene;
mod select;
mod source;
mod store;
mod tabs;
mod theme;
mod timeline;
mod toast;
mod util;
mod watch;
mod watched;
mod who;
mod zj;

/// Run the margin command line (what the `margin` binary does). Never returns.
pub fn run() -> ! {
    cli::main();
    std::process::exit(0)
}
