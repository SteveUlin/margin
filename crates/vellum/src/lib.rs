//! vellum: margin's terminal toolkit.
//!
//! Layers, bottom up: `term` (raw mode, modes, poll) and `input` (bytes to events) talk to the
//! terminal; `run` is the loop an app hands itself to (frame, sleep, input, frame), with the
//! terminal and the clock left out of everything but its last function so that a test can play
//! both; `grid` is the double-buffered, damage-tracked cell grid and the only thing that writes
//! cells; `text` answers width and wrapping; `layout` splits rectangles; `retained` keeps
//! per-id state across frames and reconciles AI rewrites; `anim` moves values over time; `pen`
//! holds a grid, a clip and a ground as the one thing a component writes through; `parts`
//! draws the toolkit's pieces; `widgets` draws dashboard pieces (rule, name badges, run strips,
//! table) from one `Theme`; `plot` draws charts, in cells or with their marks as a picture
//! that `raster` paints (anti-aliased lines, discs and areas into RGBA); `timeline` draws lanes
//! of spans on a time axis, `trail` the line that joins stops and their branches, and `meter`
//! budgets against their limits; `image` places kitty
//! graphics, keeps a frame's pictures on the terminal, or falls back to halfblocks; `select` is the
//! selection an app with the mouse on must give back (a range of cells, its text, its highlight;
//! `term::clipboard` copies it); `keymap`
//! turns key presses into an app's actions, vim-style; `edit` is the text editing model
//! (buffer, cursor, readline keys) and `controls` the form controls built on it (text field
//! and area, toggle, slider, choice, form), each a pure state machine and a drawing.
//!
//! # Conventions every component follows
//!
//! A component is anything that draws into a [`Grid`] (or returns pieces for a caller to draw).
//! `plot`'s module docs state the same rules for plots. Two seeded fuzz tests are the model
//! for holding a component to them: `fuzz_no_input_panics_and_widths_are_exact` in `plot` and
//! `fuzz_rule_stays_in_its_clip_and_owns_its_ground` in `widgets`.
//!
//! - **Inside its clip.** It takes a `clip: Rect`, or a [`pen::Pen`] that holds one, and changes
//!   no cell outside it.
//! - **Owns its ground.** Every cell of its rectangle is on the ground it was given, blanks
//!   included; it never relies on what the caller drew there before.
//!   One exception: a mark a component draws over its own mark may use that mark's colour as
//!   the cell's ground (a threshold line across a full column cell of a column chart is drawn
//!   in the threshold's colour on the column's). Why: one cell holds one glyph in two colours,
//!   so on the given ground either the line would cut a notch of ground out of the column or
//!   the column would hide the line; the cell is still the component's own, written whole.
//! - **Exact width.** A drawing component leaves each row it owns exactly its rectangle's width;
//!   a pieces component returns exactly the width asked for.
//! - **No panic on any input.** Empty, zero-sized, off-grid, `u16::MAX`, NaN, wide and
//!   zero-width glyphs: it draws less, never panics.
//! - **`now` is an argument.** Nothing reads a clock, so a frame at a given time is the same
//!   frame every time.
//! - **Snapshots at three sizes.** Wide, natural and too narrow, as [`Grid::to_styled_text`]
//!   snapshots, so text, colour and ground are all pinned.

pub mod anim;
pub mod color;
pub mod controls;
pub mod edit;
pub mod grid;
pub mod image;
pub mod input;
pub mod keymap;
pub mod layout;
pub mod meter;
pub mod mute;
pub mod parts;
pub mod pen;
pub mod plot;
pub mod raster;
pub mod retained;
pub mod run;
pub mod select;
pub mod strip;
pub mod style;
pub mod term;
pub mod text;
pub mod timeline;
pub mod trail;
pub mod widgets;

pub use color::Rgb;
pub use grid::Grid;
pub use layout::Rect;
pub use style::Style;
