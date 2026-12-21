# walks: `margin walk`, one change explained as a journey: the problem, what was turned down, the proof, the surprise, then the code

A diff shows what changed and in which file. It cannot show why this shape, what was tried first
or what is still doubtful, and that is what a reader is missing. A walk tells those in reading
order, as a board. Two steps: note the reasons while you work, then write the walk from the notes.

## 1. While you work: `margin trail`

Note a reason in the minute it happens. **Why:** nothing else keeps it. The diff does not hold it,
and an account written afterwards cannot tell what you thought from what sounds good.

```fish
margin trail add ensure before "daemon started prints before the daemon holds its lock; a stop in the gap finds nothing" --known ran --cmd "run-200 stop_after_add"
margin trail add ensure rejected "probe the lock with try_lock: the probe can take it first, and the daemon exits" --known argued
margin trail add ensure surprise "41 of the 42 failures were this race; 1 was a second one in the test" --known ran --cmd "run-200 stop_after_add"
margin trail add ensure proof "42 of 200 runs failed, now 0 of 200" --known ran --cmd "run-200 stop_after_add"
margin trail add ensure open "ensure() answers None for two different things" --known read
margin trail add ensure landed "pxqtspzl"
margin trail show ensure          # margin trail ls: every trail of the project
```

- Chain a note onto the command that taught it to you; it is one line, never a call of its own.
- Five kinds are worth the line: an attempt you dropped (`tried`), an alternative you turned down
  (`rejected`), a result that was not what you expected (`surprise`), what you ran and what came out
  (`proof`), what you are leaving uncertain (`open`). `before` and `after` are optional.
- `--known` says how you know: `ran` (needs `--cmd`), `read` (the code or a document says so),
  `argued` (reasoned, not checked).
- Don't note what {{user}} picked, or which step a line is for: margin records both (`margin why`), and a
  walk cites a pick as it is.
- Notes are append-only and margin writes the time. After `landed`, a note counts as later.

## 2. The walk: `margin walk`

```fish
margin walk --draft @- --trail ensure > story.json   # the facts, the hunks, a beat for each note
$EDITOR story.json                                   # or write it with your own tools
margin walk ensure-walk < story.json                 # --replace writes it again
margin open ensure-walk
```

```json
{"change": "pxqtspzl", "title": "ensure() returns once the daemon is up", "trail": "ensure",
 "gist": "\"daemon started\" could print before the daemon held its lock. A stop in that gap found nothing. Then the daemon came up.",
 "beats": [
  {"beat": "before", "show": [{"type": "strip", "lanes": [
    {"name": "cli", "steps": [{"at": 0, "text": "add"}, {"at": 1, "text": "stop", "tone": "red"}, {"at": 2, "text": "finds nothing", "look": "say"}]},
    {"name": "daemon", "steps": [{"at": 0, "to": 2, "text": "starting", "look": "soft"}, {"at": 2, "text": "up", "look": "solid"}]}]}]},
  {"beat": "rejected", "title": "probe the lock", "text": "The probe can take the lock first; the daemon then exits. The check would cause the failure.", "from": [2]},
  {"beat": "proof", "text": "42 of 200 runs failed; now 0 of 200, same load.", "from": [4]},
  {"beat": "open", "text": "None still means two things: left, or not up within 5 s.", "from": [5]}],
 "code": [{"file": "crates/margin/src/daemon.rs", "lines": "128-135", "say": "ensure() waits for the child"}]}
```

- **margin puts the beats in reading order**: before, after, tried, rejected, proof, surprise, open,
  later, then the code. A beat has a `text`, a `show` (components: `margin schema`), or both: the picture is
  drawn first, the text under it. A title is a few words: with the kind and the word at the right it
  has 38 characters.
- **Say where each beat comes from.** `from`: numbers of the trail's notes. `quote`: words of the
  change's message or of a comment it adds or removes, exactly; `"in": "REV"` looks them up in
  another change. `decision`: `"plan.Q1"` with `asked`, the question's words, a pick of {{user}}'s: the source of a `rejected` beat about the
  options it turned down (`--draft` offers those behind the steps of this change). A pick records which,
  never why: give a reason only from a note or a quote. margin checks each one and refuses a false one. The reason or the surprise is
  often in a comment the diff **removes** or in an earlier change's message: look there
  (`jj log -r 'files("src/x.rs")'`, `git log -- src/x.rs`) before you leave it out.
- **Say how it is known** with `known`: `ran`, `read` or `argued`, for a quoted beat too (a message
  that says "42 of 200 failed" records a run). A proof needs it. `cmd` with `known: ran` is what you
  ran just now, for a check of your own.
- **A proof has an edge: say what it does not cover**, as `open`: the platform not tried, the case no
  test can see, the run after the fix that nobody made. Readers of a walk without it cannot find the
  risk; the diff would have shown them.
- **Never write a reason nobody recorded.** An alternative, an attempt or a surprise with no source
  is drawn as `rebuilt`: it is your reconstruction. Prefer to leave it out: margin then says
  "Not told here: an alternative" at the end, which is true.
- The word at a header's right is how the beat is known: ran, read, `argued, not run`; `message` or
  `diff` when it is quoted and you gave no `known`; `rebuilt` when there is no record.

## Clear and short

- **Gist: two or three sentences** a reader who stops there can use. What went wrong or was missing,
  for whom, and what is true now. Name the thing that failed, never "an issue".
- **State the mechanism, not the edit.** "A stop in that gap found nothing", never "updated ensure()".
- **Draw what has a shape**, in `show`. Nothing with a shape: no picture; one sentence is better than
  a decorative one. A picture's words are not repeated under it.
  - Order between two actors: `strip`, the same lanes before and after, so the one difference
    shows. In a pane of 46 it holds about 28 characters of step text side by side; past that it
    turns into a list, so write one or two words a step.
  - A count out of a total: `meter`, `{"type": "meter", "label": "before", "used": 42, "limit": 200}`. A full
    meter is red, as a spent budget is; for a score, where full is good, use bars.
  - Amounts with no total (ms, bytes): `plot`, `{"type": "plot", "kind": "bars", "labels": ["idle, ms", "loaded, ms"], "series": [{"label": "ms", "values": [14.5, 25.5]}]}`.
  - Cases, old against new: one `table` in `after`: `{"type": "table", "columns": [{"key": "c", "title": "daemon"},
    {"key": "b", "title": "before"}, {"key": "a", "title": "now"}], "children": [{"type": "tr", "id": "r1",
    "cells": {"c": "not up", "b": "nothing", "a": "an error"}}]}`.
  - Parts and who calls whom: `graph`.
- **Contrast**: say before and after with the same words but the ones that changed.
- **A refactor or a chore is short**: a gist, the proof that behavior is the same, one hunk.
  Three beats are a full walk; don't fill the others.
- **Code last, few hunks, in the order to read them**: the one that carries the idea first and open,
  the rest folded. `say` tells what the hunk does, not its name, in 37
  characters. 16 rows of a hunk show, so name the lines of code and skip a long comment above them.
  Leave out imports and renames.
- Aim under 220 words, 45 a beat; margin prints the count, warns there, and refuses a walk
  past 320.
- Read it back with `margin render <board> --width 46` before you say it is there: could someone who
  has not seen the change say what was wrong, why this way, and what is still open?
