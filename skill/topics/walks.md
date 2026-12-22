# walks: `margin walk`, an explanation as a trail: why a change is so, how its parts connect, or how something works

A trail is one line of stops, read top to bottom. It is there so that {{user}} understands: what a
thing is for, why it has this shape, what would go wrong without it. **It is not the place to prove
things.** No line numbers, commands, counts of evidence or a source for each sentence: margin checks
your citations as it writes and keeps them on the stop, so you can answer when they ask. **Why:** a reader
who meets a proof in every line loses the thought; {{user}} asks when a point matters to them. When they want
to check a change, that is another job with its own tools: `margin diff` and its verdicts, `margin why`.

Three uses, one story:

- **Why is this change so?** Stops with a `role`: `wrong`, `idea`, `surprise`, `open`, `later`,
  and `dead-end` as a branch off the idea it lost to.
- **How do the parts of this change connect?** Stops with a `name`. Follow one concrete thing (a
  click, one request, one row) through the parts; each stop `takes` what the one before hands it.
- **How does this work?** The same with no `change`. One question a trail.

## 1. While you work: `margin trail`

Note a reason in the minute it happens. **Why:** nothing else keeps it. The diff does not hold it,
and an account written afterwards cannot tell what you thought from what sounds good.

```fish
margin trail add ensure rejected "probe the lock with try_lock: the probe can take it first, and the daemon exits" --known argued
margin trail add ensure surprise "41 of the 42 failures were this race; 1 was a second one in the test" --known ran --cmd "run-200 stop_after_add"
margin trail add ensure open "ensure() answers None for two different things" --known read
margin trail add ensure landed "pxqtspzl"
margin trail show ensure          # margin trail ls: every trail of the project
```

- Chain a note onto the command that taught it to you; it is one line, never a call of its own.
- Worth the line: an attempt you dropped (`tried`), an alternative you turned down (`rejected`), a
  result you did not expect (`surprise`), what you ran and what came out (`proof`), what you leave
  uncertain (`open`). `before` and `after` are optional.
- `--known`: `ran` (needs `--cmd`), `read` (the code or a document says so), `argued` (not checked).
- Don't note what {{user}} picked, or which step a line is for: margin records both.
- Notes are append-only and margin writes the time. After `landed`, a note counts as later.

## 2. The trail: `margin walk`

```fish
margin walk --draft @- --trail ensure > story.json   # a stop for each note, and for each file its hunks
                                                     # and who mentions the names it defines
margin walk daemon --map parts > story.json          # from a map: the part, what it uses, what leans on it
margin walk ensure-walk < story.json                 # --replace writes it again
margin walk start --in parts < story.json            # onto a standing board, as a folded section
margin render ensure-walk                            # read it before you say it is there
```

```json
{"change": "tnrrnyyl", "title": "How an assumption checks itself",
 "gist": "A plan used to go wrong quietly. Now a claim can carry a check. Follow one until the chat hears it broke.",
 "stops": [
  {"name": "daemon", "title": "stays up to look",
   "why": "Something must look when neither the pane nor the chat is open.",
   "code": "crates/margin/src/daemon.rs: if handler || crate::watched::any_live"},
  {"name": "checks", "takes": "ok or fail", "title": "decides when \"broken\" is news",
   "why": "A file caught half written looks broken for a moment, so one bad answer only brings a second look.",
   "risk": "If every run were an event, the log would fill with lines that say nothing new.",
   "at": "crates/margin/src/checks.rs: let event = match",
   "stops": [{"role": "leans", "name": "pane", "why": "A step turns red by reading this answer.",
              "at": "crates/margin/src/components.rs: let fell ="}]}]}
```

A stop:

| field | what it is |
|---|---|
| `name`, `title` | the part, and what it does in a few words; or a title alone |
| `why` | what it is for, why this shape. Under 45 words |
| `code` | **drawn**: the change's delta there, or the lines as they are where nothing changed |
| `at` | **not drawn**: the code that shows what you say is so |
| `risk` | one sentence that starts with "If": what would break, and for whom, if this were changed |
| `takes` | what the stop before hands it |
| `stops` | branches: a `dead-end`, what `leans` on it; `"joins": true` when it comes back to the line |
| `show` | components (`margin schema`): a `strip` for who did what when, a small `table` of cases, a `meter` |
| `from`, `quote` + `in`, `decision` + `asked`, `cmd`, `known` | where a reason was recorded: note numbers, words of the change's message or of a comment it adds or removes, a pick of {{user}}'s (`plan.Q1`), what you ran |

`code` and `at` name a place as `src/x.rs:12-20`, or better by words of its first line, `src/x.rs: fn up(`:
margin finds the line and takes what is indented under it. Either takes a list.

What margin decides: **changed** or passed through (whether the change edits the lines you name, not their file); **guess** for a link
with no `code` or `at` behind it; **rebuilt afterwards** for a dead end or a surprise nobody
recorded: rather leave those out, or look in the message, the comments the diff removes and earlier
changes first. A citation that is not there is refused. When the lines a stop shows or cites
are later no longer in their file, it says **outdated** (a whole file, cited by its path alone, is not compared). The files no stop mentions are one grey line for the reader and named to you.

A press of `a` on a stop is {{user}} asking for more: you get a line saying which one. Tell them more in chat, from the
stop's `source` (`margin show <board> <stop>`) and the code, with an example.

## Show the delta, say the why

- **A change can be read; don't describe it.** Put the delta that carries the idea in `code` and let the
  words say what it can't: why, what for, what leans on it.
- **Few lines, and readable by someone who has not seen the file.** A line full of unknown names
  teaches nothing (two fresh readers asked for exactly those to be cut, and kept the ones that read as a
  sentence: a `match` of cases, a condition that grew an `||`). No imports, renames or repeats.
  No such line: leave the code out and cite it with `at`.
- With no change, show code only where it is the clearest explanation.

## Short and clear

- **Gist: two or three sentences** a reader who stops there can use: what was wrong and what is true
  now, or the answer to the question.
- **Four to six stops, each worth reading.** A part that only hands things on may be a name, a title and
  `takes`. margin warns past seven, and past 240 words in all; 360 is refused.
- **Say the purpose, then what goes wrong without it.** "It lets 5 quiet seconds pass, because a
  click is often taken back", never "calls wait_quiet()".
- **Explain a word where it first stands.** A part's own jargon is what stops a new reader.
- One `risk` for each part that something leans on: the nearby change that would be a mistake. Write "If it
  watched the file itself, …", never "Watch the file itself and …": a fresh reader and a reviewer both read
  that as an order to do the wrong thing.
- **A branch is one sentence, without code.** What `leans` on a part says in `why` what it does with it, and
  has a `risk` only when something would break. A side case that leans on nothing has no role.
- **Test it on yourself:** could someone who read only this say what it is for, predict a case it does not
  mention, and see why the obvious simplification is wrong?
