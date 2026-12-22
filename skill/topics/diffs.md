# diffs: `margin diff`, one file's change shown as a structural diff {{user}} approves or rejects

When {{user}} should look at a change before it stands (an edit you made, a patch you propose),
put it in the pane as a `diff` block instead of pasting it into chat.

```fish
margin diff plan d1 --old before/retry.cc --new src/retry.cc --path src/retry.cc --parent changed
margin diff plan d1 --rev @- src/retry.cc --why "A retry gives up inside the client's 60 s"
margin diff plan d1 --rev @-- --to @- src/retry.cc   # one jj revision against another
```

- **Always give `--why`**: one or two sentences, drawn beside the change, saying what is different for
  whoever uses the code and what went wrong before. **Why:** the lines show what changed; nothing
  in them says what for, and that is what {{user}} needs to judge them. Don't retell the lines.
- **One idea a diff.** A file changed for two reasons is two blocks, or one block and a sentence
  in chat for the rest. **Why:** a verdict answers one question.

- The block shows the changed lines with two lines of context, in the language's colors. A small
  edit is drawn inside its line: what went struck through on red, what came on green, once. Lines
  that mostly changed stand side by side, old left and new right, the changed tokens in a stronger
  tint; where one of them is too long for half the room, the old stand above the new. A line that did
  not change is drawn once, across both.
  `margin render` prints text without colour, so there `x = 30 60;` on a `~` row is 30 struck and 60 new.
- A line of code is one row: it never wraps, and in a pane too small for it it ends in `…`. 16 rows show
  (`max_rows`), and all of them with the focus on the block.
- Running it again with the same id replaces the block in place. `--path` is the label in the
  header; `--parent` is the section it goes in.
- The answer is given on the block by {{user}}: approve (`a`), reject (`r`), or ask. The verdict reaches you as a
  `margin:` line and is a `verdict` event (`margin events`); a click on the verdict takes it back.
  A verdict is theirs: to suggest one, `margin claude propose <board> <id> approve`.
- A verdict is on the content it was given on. A new diff under the same id shows no verdict
  and waits for one again (`margin show` too), with a dim "you approved an earlier version"
  under the buttons. The same content written again keeps its verdict.
- `asks` false (`margin set plan d1 asks=false`): the diff is there to be read. It has no buttons and
  never counts as waiting for {{user}}.
- margin runs difftastic (`difft`) to compute the diff and does not include it: `$MARGIN_DIFFT`,
  else `difft` on PATH, else the config key `difft`, else the path the nix build compiled in.
  Without it the change is a plain line diff.
- A block with no `rows` and a `text` field draws that text as a plain unified diff: for a patch
  that came from somewhere else.
