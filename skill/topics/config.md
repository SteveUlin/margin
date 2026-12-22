# config: every key of config.json: type, default, what it changes, its environment override

- The file: `$MARGIN_CONFIG`, else `$XDG_CONFIG_HOME/margin/config.json`, else
  `~/.config/margin/config.json`. One JSON object.
- A missing file or a missing key means the default. Unknown keys are ignored.
- A file that does not parse, or a key of the wrong type, costs the whole file: margin prints
  `ignoring <path> (<error>); using defaults` on stderr and runs on defaults.
- A command or a pane reads the file when it starts. An environment override wins over the file.

```json
{"pane": "float", "motion": "off", "wake": "off", "dashboard": {"zebra": false}}
```

## The pane

| key | type | default | what it changes | env |
|---|---|---|---|---|
| `host` | string | `auto` | Where panes live: `zellij`, `plain` (no multiplexer: `margin open` prints the `margin view` line), `auto` (Zellij when `$ZELLIJ_SESSION_NAME` is set, else plain). | `MARGIN_HOST` |
| `pane` | string | `split` | The shape `margin open` gives a pane: `split` or `float` (pinned). `--float` and `--split` override it per call. | |
| `float_x` | string | `62%` | A float's left edge: cells, or a percentage of the tab. | |
| `float_y` | string | `2` | A float's top edge. | |
| `float_width` | string | `37%` | A float's width. | |
| `float_height` | string | `60%` | A float's height. | |
| `mouse` | bool | `true` | Start with mouse reporting on: the wheel scrolls, a click folds a header or acts on a token, and a drag or a double click selects text and copies it (a word, a table cell, a code span; a third click takes the line; esc or a click lets go). `false` hands the mouse to Zellij (its own selection, and double-click on a token); headers then show a fold token. | |
| `images` | string | `auto` | How a picture is drawn: `auto` (probe for kitty graphics), `kitty`, `blocks` (half blocks). | `MARGIN_IMAGES` |
| `plots` | string | `auto` | What a plot's lines, columns and points are drawn with: `auto` (a picture at the screen's own resolution when the terminal reported kitty graphics and the pixel size of a cell, else braille cells), `pixels` (a picture whenever the cell size is known), `cells`. Labels and legends are text in all three. The pane's view log says which it came to and why. | `MARGIN_PLOTS` |
| `graph_glyphs` | string | `box` | The dependency graph's glyphs: `box` (box-drawing, any font) or `flog` (Flog symbols; the font must have them). | |
| `toast_countdown` | string | `bar` | How a toast shows its time running out: `bar`, `number`, `dots`, `pie`, `edge`, `fade`. | |
| `toast_border` | string | `double` | A toast's frame: `double`, `round`, `light`, `heavy`, `none`. | |
| `archive_days` | integer | `30` | `margin gc` archives a board untouched this many days (`0`: never). Also `margin doctor`'s default age for stale session and pane files. | |

## The clock: `MARGIN_NOW`

Not a key of the file (a clock left in a file would stop every pane): an environment variable,
and the flag `--now TIME` on `margin render` and `margin view`, which wins over it.

- `MARGIN_NOW=<time>`: epoch seconds (`1796119325`) or RFC 3339 (`2026-12-01T10:02:05Z`). A
  value that is neither is an error before any command runs.
- With it, a frame is drawn at that time: the title's age, a step's and a timer's time, a
  table's age column, a plot's and a timeline's "now", what counts as overdue. Nothing drawn
  reads the wall clock, so the same board at the same time is the same output on every run.
- A write under it is stamped with it: the board's `updated`, a step's `started` and `done`, an
  event's `at`, a toast's `sent`. A board written at one time and drawn at another shows the
  ages you chose:

```sh
export MARGIN_HOME=$(mktemp -d) MARGIN_PROJECT=demo MARGIN_MOTION=off TZ=UTC
MARGIN_NOW=2026-12-01T10:00:00Z margin new clock < board.json
MARGIN_NOW=2026-12-01T10:00:00Z margin set clock s1 status doing
MARGIN_NOW=2026-12-01T10:02:05Z margin render clock     # "2m ago" in the title, 2m on the step
```

- The clock stands still for the whole run: in a pane (`margin view --now …`) ages and timers do
  not move, a toast does not run out, and a row's "sent" note stays. It is for tests and
  pictures; leave it unset for a board you work on.
- Left to the wall clock under it: what waits on a process or a file (a handler's timeout, a
  dataset file's modification time, `margin gc`'s and `margin doctor`'s ages), `margin demo`'s
  sample times, and which times are shown as local (`TZ`).

## Motion

| key | type | default | what it changes | env |
|---|---|---|---|---|
| `motion` | string | `on` | `off`: every animation lands at once and nothing ticks for effect. | `MARGIN_MOTION` |
| `motion_slow` | number | `1` | Multiplies animation durations (`2` is half speed). | |
| `fps` | number | `30` | Frame-rate ceiling while something animates. | |
| `ring` | string | `static` | The focused panel's border: `static` (a still gradient), `flow` (the gradient travels; about 40 KB/s of redraw), `plain`. | |
| `ring_period` | number | `6` | Seconds per lap of the flowing ring. | |
| `pulse_breaths` | number | `3` | How many times the bar at the left of a card that needs an answer breathes when it appears (`0`: no pulse). | |
| `pulse_period` | number | `2.4` | Seconds per pulse. | |

## Links, the clipboard and selected text

| key | type | default | what it changes | env |
|---|---|---|---|---|
| `opener` | string | `auto` | The command that opens a URL: `auto` (`opener` over ssh when it is on PATH, else `xdg-open`), or a command name such as `xdg-open` or `open`. | |
| `clipboard` | string | `auto` | Where selected text that is not a token is copied, from a drag or double click in the pane and from Zellij's selection alike: `auto` (`wl-copy` on a reachable Wayland display and not over ssh, else OSC 52: written to the Zellij clients' terminals, or through the pane's own terminal outside Zellij), `wl-copy`, `osc52`, `none`. | |
| `select_command` | string | `""` | A shell command (`sh -c`, the text on stdin) that takes selected non-token text in place of margin's link opening and copying. Empty: margin does both. | `MARGIN_SELECT_COMMAND` |

## Diffs and code

| key | type | default | what it changes | env |
|---|---|---|---|---|
| `difft` | string | `""` | An absolute path to difftastic for `margin diff`, used when no `difft` is on PATH. The nix build compiles a path in. | `MARGIN_DIFFT` (wins over PATH too) |
| `highlight` | bool | `true` | Color a `code` block by its language. `false`: every block plain. | |

## The dashboard theme: `dashboard`

`dashboard` is an object; every key in it is optional. A value that cannot be used (a color
that does not parse, a glyph that is not one cell wide) is skipped and the default stands.
`margin help dashboards` (Theme) shows it in use.

| key | type | default | what it changes |
|---|---|---|---|
| `zebra` | bool | `true` | Stripe alternate table rows when the table does not say. `false` turns the stripes off everywhere a table does not ask for them. |
| `zebra_color` | color | the palette's `bg1` | The stripe's ground. |
| `rule_glyph` | one-cell string | `─` | The glyph a rule repeats. |
| `rule_color` | color | the theme's | A rule's color. |
| `emphasis` | color | the foreground | The color of bold text in prose. |
| `who.glyphs` | list of one-cell strings | the built-in list | Replaces the name-badge glyph list. |
| `who.colors` | list of colors | the built-in list | Replaces the name-badge color list; ids hash into it too. |
| `who.names` | object | `{}` | Per-name overrides: `{"ada": {"glyph": "★", "color": "purple"}}`. Either half wins over the name's registered badge. |

A name's badge comes from the project's registry, `who.json` in its store directory: the names
its boards draw, in the order they were first seen, written when a board loads. The name at
index `k` gets glyph `k % G` and color `(k + k / G) % C` of the `G` glyphs and `C` colors, so no
two of the first `G * C` names (144 with the built-in lists) share both, and the first `G` differ
in both. A name past those falls back to a hash of the name, which may repeat a badge. Changing
`who.glyphs` or `who.colors` reshuffles every badge; deleting `who.json` starts the order again.
| `runs.gap` | bool | `false` | A blank cell between a run strip's squares. |
| `runs.ok`, `runs.fail`, `runs.skip`, `runs.running`, `runs.none` | object | the built-in marks | One outcome's mark, as `{"glyph": "x", "color": "orange"}`; `runs.none` is a slot where nothing ran. |

A color is `#rrggbb` or a palette name: `red`, `orange`, `yellow`, `green`, `aqua`, `blue`,
`purple`, `grey`, `dim`, `fg`, `bg1`, `bg2`, `bg4`.

## The Claude Code adapter

| key | type | default | what it changes | env |
|---|---|---|---|---|
| `wake` | string | `auto` | Wake an idle session when the person finishes in the pane: `auto` (the waiting `Stop` hook when its watcher is alive, else one message into the session's inbox), `hook`, `inbox`, `off`. `true` and `false` read as `auto` and `off`. | |
| `user_name` | string | `""` | The person's name in what margin tells a session and in the rendered skill. Empty: "the user". `margin claude init --user-name` writes it. | |

## Environment only

| variable | what it sets |
|---|---|
| `MARGIN_CONFIG` | The config file's path. |
| `MARGIN_HOME` | The store root (`--home`); `margin help setup`. |
| `MARGIN_PROJECT` | The project (`--project`); `margin help setup`. |
| `MARGIN_WATCH=poll` | Poll the store instead of using inotify, for a filesystem that drops its events. |
| `MARGIN_EVENTS_CAP` | The event log's size in bytes before it rotates (default 4 MiB). |
