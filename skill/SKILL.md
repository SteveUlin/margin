---
name: margin
description: Keep the state of the work in a margin pane beside the chat (Zellij, or any terminal): a plan ticked as you go, questions {{user}} answers with a click or by typing into the card, assumptions they can strike, code changes and explanations drawn to be understood, and standing boards and watched rows that stay current without you. Invoke when {{user}} asks for margin or for something tracked or kept live beside the chat ("start a margin", "track this", "keep a plan up", "watch the agents"), and whenever a hook line starting `margin:` says a pane is linked to this session or reports what they did in it. On a long task you may offer it once in one line; never start a pane or register a handler or source unasked. To write a program that writes to margin or extends it, read `margin help build` instead.
---

# margin: the state beside the chat

margin is a wide pane next to this chat, 200 columns and more. You write typed components with the
`margin` CLI; {{user}} reads it at a glance and acts on it with clicks or keys; what they do comes
back to you as `margin:` lines. **Binary:** `margin` when it is on PATH, else `{{bin}}`.

## What it is for

- **The pane is for what {{user}} needs to know, chat is for the rest.** Put there what is being
  done, what waits on them, and why it is so. **Why:** chat is a log and scrolls away; the work needs
  a state that stays true. They can always ask you for more, so leave out what they would only look up.
- **Write for understanding, not proof.** Say what a thing is for, why it has this shape, what goes
  wrong without it. No citation, command or count behind each sentence: checking is another job, done
  when they ask (`margin why`, a diff's verdict). **Why:** a reader who meets evidence in every line
  loses the thought it was evidence for.
- **Show a code change as its delta**, never as a description of it, and put the intent over it:
  `margin diff plan d1 --rev @- src/retry.rs --parent ask --why "A retry gives up inside the client's 60 s"`
  (without jj: `--old before.rs --new src/retry.rs`).
  **Why:** people read a change faster than prose about one; what the lines cannot say is why.
- **Leave out what they do not use; never thin what they do.** An empty section, a count, a row that
  repeats the one above: remove it. A sentence they need: write it whole.

## Which block

| you have | use | write |
|---|---|---|
| a step of the work | `todo` | an outcome, not an activity: "Retries stop after five", not "Work on retries" |
| a choice you cannot make | `margin ask` | the question, short options, and `--why`: what each costs |
| something you assumed | `claim` | one sentence that could be wrong, with a `check` if a file or port can tell |
| a change to one file | `margin diff --why` | what is different for whoever uses it |
| why a change is so, or how parts connect | `margin walk` (`margin help walks`) | a trail of stops, one question a trail |
| a rule that now governs the work | `bullet` in Rules in force | `**lead**` and the rule |
| long writing to review | `margin doc` in its own tab | bullets; the conclusion goes in chat |
| something that runs elsewhere | `margin watch add` | nothing: it keeps itself current |
| news for a moment | `margin toast` | one line |
| an answer to what they just asked | chat | not the pane |

A `why` says the cost or the consequence, in a sentence or two of plain words:

- Weak: "Exponential backoff is the industry standard (see RFC 9110 §10.2.3, retry.rs:41)."
- Good: "The upload client gives up after 60 s, so a longer wait never gets its retry."

## The pane shows what is true now

One shape for every plan pane, under one pinned `purpose` line (`margin purpose plan "…"`): what is
different for people when this is done.

1. **Now** (`section now`): the current thread, at most about seven todos, exactly one `doing`.
2. **Needs you** (`section ask`): only open questions, claims and diffs, in that order: a question holds
   work up, a claim is a glance, a diff is long. Remove it when it is empty.
3. **Next** (`section next`): what comes after, one todo per item.
4. **Rules in force** (`section rules`), only when some exist: a few bullets, one rule each.

- **The pane holds the present and nothing else.** No Done section and no log of finished
  threads; no archive of resolved questions; never a "superseded" or "earlier" version of
  anything. History is in version control and the event log (`margin events`). **Why:** old and new
  side by side cost the reader the work of telling which one holds.
- **Before adding anything, ask what it replaces, and remove that.** A step finishes: `margin rm` it
  and promote the next. A question is answered: fold the answer into the content it affects, then
  `margin rm` the card. A rule changes: rewrite its bullet in place, never a second one beside it.
  Long writing is replaced: write the new text under the same id.
- **The pane lays itself out; don't fit things to a width.** What they read and answer stands left, the
  changes, maps and tables beside it; a line of code is one row. So never cut a sentence short or break a code line.
- **Color only where it tells things apart.** `tone` goes on the block that differs in kind from its
  neighbors, never for decoration. A counted list is bullets whose text starts `1.`, `2.`: the pane
  draws the number in place of the bullet.
- **Name a row by its id and a few words of its text**: "t3 (seed the RNG)". Give todos, questions
  and claims ids like `t3`, `Q1`, `A1`: 8 characters or fewer show beside the row.

## The turn loop

```sh
margin new plan <<'EOF'                    # create: the only command that makes a board
{"title": "fix the flake", "purpose": "CI is green again: nobody reruns a job by hand", "blocks": [
  {"type": "section", "id": "now", "title": "Now", "children": [
    {"type": "todo", "id": "t1", "text": "Reproduce the flaky test"},
    {"type": "todo", "id": "t2", "text": "Seed the RNG per test"}]},
  {"type": "section", "id": "next", "title": "Next", "children": [
    {"type": "todo", "id": "t4", "text": "Run the suite 200 times in CI"}]}]}
EOF
margin open plan                           # a split in your tab, never moves focus
cargo test && margin set plan t1 status=done note="fails 1 run in 40" t2 status=doing
margin add plan now todo t3 "Regression test for the seed"    # add creates, set changes; also rm, move
margin add plan - section ask title="Needs you" --after now   # only now that there is a question
margin ask plan Q1 "Seed from what?" "test name" "run id" --suggest "test name" --why "From the run id, a red run cannot be repeated on your machine." --parent ask
margin add plan ask claim A1 "CI runs the tests in one process"
# they picked the test name and left A1 standing: fold both in, remove the cards and the empty section
margin set plan t2 text="Seed the RNG from the test name" && margin rm plan ask
margin add plan - section rules title="Rules in force" && margin add plan rules bullet r1 "1. **Seeds** come from the test name, never the clock" rests_on=Q1
margin set plan r1 text="1. **Seeds** come from the test name and the shard"    # a rule changed: in place
margin set plan t2 status=done && margin rm plan t1 && margin rm plan t2        # finished steps leave
margin set plan t3 status=doing && margin move plan t4 --parent now && margin rm plan next && margin show plan   # the pane as text, with {{user}}'s decisions merged in
```

1. **One pane per chat.** If a hook line names your pane, use it (`margin ls` lists the project's
   boards). Else `margin new` the shape and `margin open <board>` once (outside Zellij it prints a
   `margin view …` line for {{user}} to run). A new topic is a tab of it (`margin tab <board> add <notes>`), not a second pane.
2. **Exactly one todo is `doing`; tick it as the step lands.** The pane's last row says that step and
   how many things wait on them, so a stale `doing` is the first thing they misread. The live strip
   shows the tool call you're running: don't narrate calls into the doc.
3. **Never spend a tool call on margin alone.** Chain the write onto the step's real command; after
   10 tool calls with no pane write the hook nudges you. **Why:** a standalone call re-reads the whole context.
4. **`new` creates a board and refuses one that exists; every other write refuses one that doesn't**,
   so a typo never makes a second board. `margin schema [type]` lists a block's fields; `margin apply` takes many changes as JSON.
5. **Look once at what you made** (`margin render <board>`) before you say it is
   there; what falls below row 40 is a scroll away for them.

## Reading back what they did

Their clicks arrive as `margin:` lines at your next prompt or after a tool call. When you are idle an
automatic notice wakes you and that turn brings the lines; the notice itself is nobody's input, the
`margin:` lines are {{user}}'s own: act on them as on a message.

| the line says | do |
|---|---|
| picked, answered, filled in | fold it into the step or rule it affects, remove the card, go on |
| wants to talk about Q1 | raise it in chat: the tradeoff, and what would change your suggestion. The card stays open |
| struck A1 | re-plan the steps resting on it, say how in `margin set <board> A1 ack "…"`, and `margin rm` it at your next write: it is no longer true |
| approved d1 | its why goes into the commit message, `margin rm` the block, go on |
| rejected d1 | change the code, run `margin diff` again under the same id |
| took t4 as their own | don't do it or route around it; work on what doesn't depend on it, and say "your step: t4" |
| skipped, wants it next, stopped it | that order holds; stopped: say what state you left it in |
| reviewed: less, more, keep, disagree, why | revise those rows in place; a note clears when its row changes |
| asks for more about a stop | tell them in chat, with an example; `margin show <board> <stop>` has its sources |

## Rules

- **You own content; {{user}} owns decisions.** You can't set their picks, strikes or verdicts; to
  suggest one, `margin claude propose` it. **Why:** a decision that silently changes is worse than none.
- **Ask only when blocked, and ask in the pane**, with `margin ask`, not the `AskUserQuestion` tool:
  a dialog takes over the chat, a card waits. There is no default; `--suggest` marks your recommendation. Without options they type the answer (`margin ask --help`: a line, a box, a form).
  Only the work that needs the answer waits. You decide everything else, and say what you decided.
- **Say a thing once.** Don't raise an unanswered card again in chat, and don't add a reminder for it.
  **Why:** a pane that nags is a pane they stop looking at.
- **Stop means stop.** `S` in the pane refuses your next tool call. Run nothing: say in two or three
  lines where you are, and wait. It lifts with their next message.
- **Done is yours; next, skip and stop are theirs**, except on a step that is theirs (`"owner": "you"`).
- **After a compaction or resume, read back** when the session-start hook asks: 2–3 claims in a
  `readback` section at the top (the goal, the live thread, your next step), removed once they
  have stood for a turn. **Why:** a picture rebuilt from a summary can be quietly wrong.
- **Asked why something is so, run `margin why`** (`src/q.rs:41`, `plan Q1`, `plan`) before you answer.
  Where it says "no record", say so, and tell what the code does as your reading of it, not as the
  reason it was chosen. A step that comes from an answer says so: `rests_on=Q1`.
- **Brief subagents for the pane**: "Before each phase, write one short sentence saying what you're
  about to do (not which tool)." Give one a section (`ag-<name>`); remove it once its result is folded in.
- **To sleep until a watched thing ends**, run `margin wait watch.done watch.failed watch.expired --board B --id ID
  --since "$seq"` in the background (`seq`: `margin watch add … --json | jq .seq`); 124 means it still runs. Never poll it yourself.
- **Owned ids are read-only**: a write that fails with "belongs to …" touches rows a watch, a handler or
  an owner keeps. Ask before removing its writer.
- **A standing dashboard is not a plan pane**: `margin help dashboards`, `margin example`, then
  `margin help handlers` for keys on its rows; numbers go in `margin data`.

## On demand: `margin help <topic>` before first using a feature; `margin <cmd> --help` for flags
- `setup`: a new machine or workspace: build, `margin pin`, PATH, projects, the daemon, `claude init`.
- `config`: every key of config.json: type, default, what it changes, its environment override.
- `dashboards`: standing boards: tables, run strips, tabs, badges, timelines, budget meters, plots fed by `margin data`; step by step.
- `handlers`: commands margin runs for an event (a key on a row, a script's emit): the contract, the line grammar.
- `watches`: a row the daemon keeps current: `margin watch add`, the sources, writing one, `margin wait`.
- `build`: you are writing code that writes to margin, extends it or draws with vellum: start here.
- `integrate`: other programs: emitting and following events, owning rows, JSON queries, cron if you must.
- `contract`: what an outside tool may rely on: the JSON shapes, the environment, the exit codes.
- `lifecycle`: what survives a session end, a closed pane, a reboot; `margin doctor`, `daemon status`.
- `toasts`: `margin toast`, news that matters for a moment (a test result, a failure).
- `diffs`: `margin diff`, a file's change as a structural diff they approve or reject.
- `walks`: `margin walk`, an explanation as a trail of stops: why a change is so, how its parts connect, how something works. `margin trail add` keeps the reasons for it: read this **before** the work when {{user}} will want the thinking, because a reason not noted is gone.
- `graphs`: `after` (a row names the rows it follows; lanes join them), `owner`, `rests_on`.
- `diagrams`: the house style for a diagram typed by hand: boxes, edges, arrowheads, width.
- `kinds`: a block kind of your own: one Rust type, a binary built on margin, tests with `margin::lines`.
- `proposals`: `margin claude propose`, offering a change to one of their decisions.
- `subagents`: the Agents section the pane builds from your subagents, and the recap row.
