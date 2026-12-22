# setup: a new machine or a new workspace: build, pin, PATH, projects, the daemon, hooks for an AI session

Do the steps in order; 1 to 3 give a working pane, the rest are per need. `<home>` is the store
root: `--home DIR`, else `$MARGIN_HOME`, else `$XDG_STATE_HOME/margin`, else
`~/.local/state/margin`. Nothing here depends on a username or on where the checkout is.

## 1. Build

```sh
cargo build --release        # the binary: target/release/margin
nix build                    # or: result/bin/margin, with difft compiled in and jq, jj on its PATH
```

- Linux only (inotify, `/proc`, `flock`). Rust stable, or nix (`flake.nix` pins the toolchain).
- Optional: `difft` (difftastic) for `margin diff` and `margin demo`, found on PATH, else
  `$MARGIN_DIFFT`, else the config key `difft`.
- Optional: Zellij 0.45 or newer, so `margin open` places the pane beside your tab.
- Optional: a Nerd Font for the state glyphs and arrowheads.
- Optional: `bash`, `jq`, `jj` for the shipped provider scripts.

## 2. Pin the build and put it on PATH

```sh
target/release/margin pin                          # copies this build and the provider scripts into <home>
export PATH="$HOME/.local/state/margin/bin:$PATH"  # in your shell's startup file; <home>/bin
margin pin --show                                  # the link and the copy it names
```

- `<home>/bin/margin` is a link to the pinned copy (`margin-<hash>` beside it). Panes and the
  daemon run the link, and while a pin exists margin writes the link wherever it records its
  own path: the systemd unit, hook entries, the skill, Zellij's copy command, `$MARGIN_BIN`.
- `<home>/share/margin/providers` is the pinned copy of the provider scripts. `margin help
  integrate` prints that path, so a handler registered with it outlives the checkout.
- A rebuild changes nothing that runs. The new build takes over at the next `margin pin`:
  open panes re-exec in place, the daemon follows once its handler runs finish.
- With no pin, a pane follows the binary that started it.
- Upgrade: pull, build, pin. Then check: `margin doctor` says whether each pane and daemon runs the pin.

```sh
git pull && cargo build --release && target/release/margin pin
margin pin --show && margin doctor && margin daemon status
```

## 3. A first pane, no AI involved

```sh
margin example                               # the bundled dashboards: reviews, services, tracker, runs
margin example services | margin new services
margin open services                         # in Zellij: a split beside your tab; focus stays put
margin view services                         # anywhere else: run it in a second terminal
```

- Outside Zellij, `margin open` prints the exact `margin view …` line to run.
- The config key `host` (`$MARGIN_HOST`) forces `zellij` or `plain`; `margin help config`.

## 4. Projects: one store directory per workspace

- Boards, events, handlers and the daemon belong to a project: the directory `<home>/<project>/`.
- The project is `--project NAME`, else `$MARGIN_PROJECT`, else derived from the working
  directory: the nearest directory at or above it that holds `.jj` or `.git`, else the directory
  itself. Its path becomes the name, with every character other than letters, digits, `.` and
  `_` turned into `-` (`/srv/work/api` is `srv-work-api`).
- Every command run inside one repository reaches the same boards; `margin ls` lists them.
- A pane carries its project: `margin open` starts it with `--project` and `--home`.
- A writer that runs somewhere else (cron, CI, a nested repository, another directory) derives
  another project: a board write fails with "no board", and `margin emit` fails with "no
  project" and the names the store has (both exit 3). Name the project once per workspace and
  use it everywhere.
- One pane across projects: add a board of another project as a tab (`margin tab --help`).

```sh
export MARGIN_PROJECT=work-api                    # in the workspace's .envrc or the tool's environment
margin emit reviews.refresh --project work-api    # or per command, from a script or CI
margin tab tracker add reviews --from work-api    # the tab shows as work-api:reviews
```

## 5. A pane that ends with the tool or session it serves

```sh
margin open plan --while-pid 4242    # the pane closes itself when process 4242 ends
margin view plan --while-pid 4242    # the same, for a pane you start yourself
```

## 6. The daemon

- One daemon per project runs handlers when events arrive. Registering a handler, or appending
  an event while one is registered, starts it; a unit starts it at login:

```sh
margin daemon install    # writes margin-<project>.service, prints the systemctl line
margin daemon status     # running? which binary? how it comes back after a reboot
```

- The unit's `ExecStart` names `<home>/bin/margin` when a build is pinned (else the binary the
  command ran from), so it follows every later pin. It freezes your current PATH for handlers.
- After a reboot the store is intact and handlers resume from their cursors: `margin help lifecycle`.

## 7. Selected text (Zellij)

- `margin session [NAME]` starts a Zellij session with `copy_command "margin select"`,
  `copy_on_select true` and `mouse_click_through true`: a double-click on an `mg:` token in a
  pane acts on it. Its copy command runs the pinned link, so the session follows later pins.
- In your own Zellij config, set the same three options, with `<home>/bin/margin select`.
- `margin select` then gets every selection: it applies a token, opens a link, copies the rest.
- To send non-token text to your own command instead, set the config key `select_command`
  (or `$MARGIN_SELECT_COMMAND`): it runs with `sh -c`, the text on stdin.

The tab's name:

- `margin tab-name <text>` names the Zellij tab it is run in, without moving focus: for a script
  or a hook that says what the session is doing. The text becomes one line of at most 40 cells.
  `margin tab-name --clear` gives the tab back the name it had before any rename (`Tab #N`, or
  its layout's). Outside Zellij both do nothing
  and exit 0 silently.
- A margin pane puts `● ` before its tab's name while Claude waits on you and the tab is out of
  view, and takes it off when you come to the tab or Claude is busy again. The two compose: a
  name set under the mark keeps the mark, and the mark comes off whatever name the tab has by
  then, whether `tab-name` set it or you typed it in Zellij. `tab-name` replaces a name you
  typed; the mark never does.

## 8. Claude Code (optional)

```sh
margin claude init --user-name "NAME" --dry-run    # print the changes
margin claude init --user-name "NAME"
```

- `--bin PATH`: the binary the hooks run (default: the pinned link, else this binary).
- `--claude-dir DIR`: Claude Code's directory (default `$CLAUDE_CONFIG_DIR`, else `~/.claude`).
- It writes `user_name` to margin's config file, `<claude-dir>/skills/margin/SKILL.md`, and
  ten hook entries (`<bin> claude hook <kind>`) into `<claude-dir>/settings.json`.
- It is safe to re-run; `settings.json.bak` keeps the file as it was before the first change.
- Restart running Claude Code sessions: hooks and skills load at session start. Then run `margin doctor` in the
  project: it sends a test answer through the hooks and says which link is broken, if one is.
- In Zellij, put `mouse_click_through true` in your config: by default the first click on a pane
  only focuses it, and the option you clicked stays unanswered.
- `wake` (config key, default `auto`) lets a finished pane wake an idle session. To start
  without that, put `{"wake": "off"}` in the config file; decisions then arrive at its next prompt or tool call.
- Undo: `margin claude init --undo` (it takes `--dry-run` and `--claude-dir` too) removes the
  hook entries and the skill. Every other hook and key stays, `settings.json.undo.bak` keeps
  the file as it was, and margin's own config (`user_name` included) is left alone.

## 9. Check and repair

```sh
margin doctor          # does an answer in a pane reach Claude, link by link; leftovers of dead sessions, panes and daemons; boards nothing handles; the pin
margin doctor --fix    # remove the stale items; never a board, an event, a named cursor or a registration
```
