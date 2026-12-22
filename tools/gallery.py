"""gallery: every vellum component and margin's fixture boards as pictures, and the page a reviewer scrolls.

Run through the launcher: `tools/gallery [flags]`.

    tools/gallery                     shoot, compare with the goldens, write target/gallery/index.html
    tools/gallery --check             the same; exit 3 when an approved picture changed (the gate)
    tools/gallery --bless NAME...     approve pictures of the last run: copy them to the goldens
    tools/gallery --bless all         approve every new and changed picture of the last run
    tools/gallery --prune             delete goldens that no entry draws any more
    tools/gallery --publish DIR       after any of the above, copy the page and its pictures to DIR
    tools/gallery --page              write the page again from the last run (after editing the questions)
    tools/gallery --list STATUS       the last run's pictures that are new, changed, look (both), flagged, matches or all
    tools/gallery --questions         check tools/gallery_questions.toml and list what sulin is asked
    tools/gallery --keep Q7.b NAME... store pictures of the last run as option b of question Q7

What it does: builds the `gallery` example (crates/vellum/examples/gallery.rs, the list of
what is shown), asks it for its manifest, shoots each of its pages with tools/shot in the real
Ghostty (and the Zellij subset under the real Zellij), lets tools/shot cut one PNG a picture,
compares each with its golden in tests/shot/gallery/, and writes one static HTML page.

margin's board components (line items, tables, diffs, code, questions) are pictures too, one
whole pane each: every board in tests/shot/boards/ is written into a store of its own at one
pinned time and shot in `margin view` at a later one, in a pane as wide as margin is read in
(`margin.board--plan--wide`). They are new, matched, changed, listed and blessed like any other
picture. A board is a JSON document (`margin schema`); a new file there is a new picture,
and needs its line under `[margin::board]` in tools/gallery_notes.txt. NAME.state beside it is
the board's state.json, for what a document does not carry (a strike, what a check found). A board can also name
the binaries that write and draw it (KIND_BOARDS): a block kind added from outside margin is
shot in the example binary that knows it (`margin.kind--burndown--wide`) and in the stock one
(`margin.kind--unknown--wide`).

A picture that moves (a spinner, a token's flash, a flowing or pulsing ring) also gets an
animation: the run shoots every page once more a moment later, and the pages where a picture
changed 14 more times, then joins each moving picture's frames into `motion/NAME.png` (an
animated PNG, shown beside the still). Why: a still of a flash at 60% cannot say whether the
flash reads as an acknowledgement. The golden stays the still at `now`; --check and
--no-motion skip the extra shots.

The page opens with what is asked of sulin: the open questions of tools/gallery_questions.toml,
each option a picture he answers by quoting ("Q3 b"). That file's header has the format, the
reason, and how a session adds a question. Everything else on the page is reference, closed.

A reviewer reads pictures, not the page: `--list look` names the ones no reviewer has approved
(one a line, for `target/gallery/shots/NAME.png`), and `--list look --sheets` names one image
for each component and state instead, its widths stacked from the widest down
(`target/gallery/sheets/`), so three reads become one.

Two runs never overlap: a run holds a lock on /tmp/margin-gallery.lock for the whole machine
and a second one waits, saying so (`take_lock` has the reason).

A picture is `new` until someone blesses it, `matches` while it equals its golden pixel for
pixel, and `changed` when it does not; a changed picture gets a diff image. Only `changed`
fails --check: a picture nobody approved yet has no look to hold.

NAME is a picture's file name without `.png`, a shell glob over those (`'parts.pill*'`), or a
component as the code spells it (`parts::pill`, which is every picture of that component).

--publish DIR is how the page reaches a reader who is not at this machine: DIR is a directory
some web server already serves as static files (CLAUDE.md, "The gallery", names sulin's). The
copy holds index.html and the pictures it shows, nothing else of target/gallery/. DIR must be
new, empty, or an earlier copy (it holds `published.json`): everything else in it is deleted.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import fcntl
import fnmatch
import hashlib
import html
import json
import os
import re
import shutil
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(REPO, "target", "gallery")
GOLD = os.path.join(REPO, "tests", "shot", "gallery")
NOTES = os.path.join(REPO, "tools", "gallery_notes.txt")  # what each entry is, in plain words
QUESTIONS = os.path.join(REPO, "tools", "gallery_questions.toml")  # what sulin is asked; its header has the format
STORED = os.path.join(REPO, "tests", "shot", "questions")  # pictures of options the code does not do
SHOWN_OPEN = 8  # open questions the page shows; more than a screen or two of them is a list nobody answers
HEADER = "vellum gallery · page"  # the first words of a page's title row (gallery.rs draw_page)
EXIT_FAIL, EXIT_USAGE, EXIT_DIFFERS = 1, 2, 3
# Motion: the pages are shot again MOTION_FRAMES - 1 times, MOTION_STEP seconds apart
# (`gallery --at`), and a picture that differs from its still becomes an animation beside it.
# 16 frames of 0.15 s are 2.4 s: longer than a token's flash and rest (1.6 s) and a pulse's
# breath (2 s), and a spinner's and a flowing ring's travel show in a fraction of that.
MOTION_STEP, MOTION_FRAMES = 0.15, 16
# Boards: margin's components, which only draw as part of a board in a pane. Each fixture is
# written at BOARD_T0 and drawn at BOARD_T1 (MARGIN_NOW), so the title's age and every timer
# are chosen: "7m ago". The width is a pane, not a clip: sulin reads margin at 200 columns and
# more. Until 2026-12-21 the boards were shot at 104 and 46, so a design for 46 was approved
# picture by picture and the pane he has was never looked at. A small pane needs only not to
# break, and a test holds that (`every_board_draws_at_every_width`).
BOARDS = os.path.join(REPO, "tests", "shot", "boards")
BOARD = "margin::board"  # the component name every fixture is a state of
BOARD_T0, BOARD_T1 = "2026-12-01T10:00:00Z", "2026-12-01T10:07:00Z"
BOARD_WIDTHS = (("wide", 220),)
BOARD_ROWS = (12, 90)  # the least and the most rows of a board's pane (under 12 it drops its hint row)
# Boards holding a block kind added from outside margin: (component, state, fixture, the binary
# that writes it, the binary whose pane is shot). margin-burndown is margin with one more kind
# (examples/burndown); the stock binary draws a block of that kind as a warning row. Why both:
# the first is what a builder ships, the second what a user without that binary sees.
KIND = "margin::kind"
KIND_BOARDS = (
    (KIND, "burndown", os.path.join("examples", "burndown", "boards", "burndown.json"), "margin-burndown", "margin-burndown"),
    (KIND, "unknown", os.path.join("examples", "burndown", "boards", "burndown.json"), "margin-burndown", "margin"),
)


class Fail(Exception):
    pass


def run(argv: list[str], what: str, **kw) -> subprocess.CompletedProcess:
    r = subprocess.run(argv, cwd=REPO, capture_output=True, text=True, **kw)
    if r.returncode != 0:
        raise Fail(f"{what} failed (exit {r.returncode}):\n{r.stdout}{r.stderr}".rstrip())
    return r


# -- pictures ----------------------------------------------------------------------------------

def pictures(m: dict) -> list[dict]:
    """Every picture of the manifest, flat: one for each entry, width and host."""
    out = []
    for e in m["entries"]:
        for p in e["pictures"]:
            for host, at in (("ghostty", p["at"]), ("zellij", p["zellij_at"])):
                if at is None:
                    continue
                key = p["file"] + ("" if host == "ghostty" else ".zellij")
                out.append({"key": key, "host": host, "at": at, "cells": p["cells"], "entry": e, "picture": p})
    return out


# -- boards ------------------------------------------------------------------------------------

def board_env(home: str, now: str) -> dict:
    """The environment a fixture board is written and drawn in: a store of its own, margin's
    defaults in place of the account's config, the pinned clock, and nothing of the session
    that happens to run the gallery (inside Zellij or a Claude Code session margin draws and
    stamps differently)."""
    env = {k: v for k, v in os.environ.items() if not (k.startswith(("CLAUDE", "ZELLIJ")) or k in ("MARGIN_IMAGES", "MARGIN_PLOTS", "MARGIN_SELECT_COMMAND", "MARGIN_TEST_GUARD"))}
    config = os.path.join(home, "config.json")
    if not os.path.exists(config):
        open(config, "w").write("{}\n")
    env.update(MARGIN_HOME=os.path.join(home, "store"), MARGIN_CONFIG=config, MARGIN_PROJECT="demo", MARGIN_HOST="plain", MARGIN_MOTION="off", MARGIN_NOW=now, TZ="UTC")
    return env


def write_session(home: str, board: str, s: dict) -> None:
    """The Claude Code session a fixture's NAME.session describes, as margin's hooks leave one:
    what it is doing (`state`), that it keeps the board, how far it was handed the log
    (`handed`), and, with `waits`, the mark of a hook waiting for an answer. The mark names this
    process: it is alive while the pictures are taken, which is what the pane asks of it."""
    store = os.path.join(home, "store", "demo")
    since = s.get("since", BOARD_T1)
    files = {
        os.path.join(store, "activity", "s1.json"): {"session": "s1", "state": s["state"], "since": since},
        os.path.join(store, "links", "s1.json"): {"session": "s1", "art": board, "how": "explicit", "since": since},
        os.path.join(store, "delivered", "s1"): s.get("handed", 0),
    }
    if s.get("waits"):
        files[os.path.join(home, "run", "margin", "s1.rewake")] = {"pid": os.getpid(), "until": 4e9}
    # the decisions of NAME.state, as the log has them: a session is handed the log, not the state
    said = json.load(open(os.path.join(store, board, "state.json"), encoding="utf-8"))["decisions"]
    log = [{"v": 1, "seq": d["seq"], "at": d["at"], "artifact": board, "id": i, "kind": d["kind"], "value": d["value"], "by": d["by"], "via": d["via"], "rev": 1} for i, d in said.items()]
    with open(os.path.join(store, "events.jsonl"), "w", encoding="utf-8") as f:
        f.writelines(json.dumps(e) + "\n" for e in sorted(log, key=lambda e: e["seq"]))
    for path, v in files.items():
        os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            json.dump(v, f)


def board_extent(screen: list[str]) -> tuple[int, int]:
    """The rows a board needs of a pane, from a frame of it: the board from the top down to its
    last row plus one blank row (so a picture shows where the board ends), and the hint rows
    and the status bar at the bottom. What lies between is blank and is what a pane sized to
    the sum leaves out."""
    foot = next((i for i in range(len(screen) - 1, -1, -1) if not screen[i].strip()), -1) + 1  # the first row of the hints and the bar
    body = next((i for i in range(foot - 1, -1, -1) if screen[i].strip()), -1) + 1
    return body + 1, len(screen) - foot


def board_entries() -> list[dict]:
    """A manifest entry for each board of tests/shot/boards/ and of KIND_BOARDS, shaped as the
    gallery example's are, with its pictures' stores written and their panes sized.

    A picture gets a store of its own because the pane remembers where its focus was. Its pane
    is as tall as the board needs (`board_extent`), measured on `margin render` at 200 rows
    drawn as the pane draws: with the keyboard, so the focused block is in full, and with the
    mouse on, so there are buttons and no `mg:` tokens. shoot_board holds the pane to it. A
    board of KIND_BOARDS is written by one binary and measured and shot in another, each named
    by its path in target/debug.
    """
    work = os.path.join(OUT, "boards")
    shutil.rmtree(work, ignore_errors=True)
    stock = [(BOARD, f[:-5], os.path.join("tests", "shot", "boards", f), "margin", "margin") for f in sorted(os.listdir(BOARDS) if os.path.isdir(BOARDS) else []) if f.endswith(".json")]
    out = []
    for comp, state, rel, writer, viewer in stock + list(KIND_BOARDS):
        name = os.path.splitext(os.path.basename(rel))[0]
        doc = open(os.path.join(REPO, rel), encoding="utf-8").read()
        write, view = (os.path.join(REPO, "target", "debug", b) for b in (writer, viewer))
        pics = []
        for word, cols in BOARD_WIDTHS:
            key = f"{comp.replace('::', '.')}--{state}--{word}"
            home = os.path.join(work, key)
            os.makedirs(os.path.join(home, "cwd"))
            run([write, "new", name], f"{writer} new {name} ({rel})", env=board_env(home, BOARD_T0), input=doc)
            # what was decided and found on the board, which no document carries: NAME.state beside it
            found = os.path.join(REPO, rel[: -len(".json")] + ".state")
            if os.path.exists(found):
                shutil.copy(found, os.path.join(home, "store", "demo", name, "state.json"))
            runtime = []
            session = os.path.join(REPO, rel[: -len(".json")] + ".session")
            if os.path.exists(session):
                write_session(home, name, json.load(open(session, encoding="utf-8")))
                # the shot's own programs need the real one, so only the pane is given this
                runtime = ["env", "XDG_RUNTIME_DIR=" + os.path.join(home, "run")]
            render = lambda rows: run([*runtime, view, "render", name, "--width", str(cols), "--height", str(rows), "--focused", "--mouse"], f"{viewer} render {name}", env=board_env(home, BOARD_T1)).stdout.splitlines()
            extent = board_extent(render(200))
            rows = min(max(sum(extent), BOARD_ROWS[0]), BOARD_ROWS[1])
            at = {"page": None, "board": name, "home": home, "extent": list(extent), "env": runtime}
            if comp != BOARD:
                at["bin"] = view  # the stock boards keep the `margin` on PATH they were always shot with
            pics.append({"width": word, "file": key, "clip": [cols, rows], "cells": [cols, rows], "at": at, "zellij_at": None,
                "bare": 0, "spill": 0, "notes": [], "text": "\n".join(render(rows))})
        by = "" if writer == viewer else f" by {writer}"
        out.append({"name": comp, "state": state, "call": f"{viewer} view {name}   # {rel}, written{by} at {BOARD_T0} and drawn at {BOARD_T1}", "zellij": False, "pictures": pics})
    return out


def shoot_board(p: dict, scale: int) -> float:
    """One board picture: `margin view` of its fixture in its own store, the whole pane."""
    at, (cols, rows) = p["at"], p["cells"]
    text = os.path.join(at["home"], "screen.txt")
    argv = [os.path.join(REPO, "tools", "shot"), "-o", os.path.join(OUT, "shots", p["key"] + ".png"), "--text", text, "--size", f"{cols}x{rows}", "--scale", str(scale), "--timeout", "90",
        "--cwd", os.path.join(at["home"], "cwd"), "--", *at.get("env", []), at.get("bin", "margin"), "view", at["board"]]
    t0 = time.monotonic()
    run(argv, f"the shot of {p['key']}", env=board_env(at["home"], BOARD_T1))
    # the picture is only the board's when the pane came up on it at the pinned time
    screen = open(text, errors="replace").read().splitlines() or [""]
    if "7m ago" not in screen[0]:
        raise Fail(f"{p['key']}: the pane's title row is {screen[0].strip()!r}, without the age the pinned clock gives (7m ago)")
    # and whole only when the pane drew the rows `margin render` said it would: more, and the board's end is cut off
    if rows == sum(at["extent"]) and list(board_extent(screen)) != at["extent"]:
        raise Fail(f"{p['key']}: margin render --focused --mouse measured the board at {at['extent'][0]} rows over {at['extent'][1]} of hints and bar, and margin view drew {board_extent(screen)} in a pane of their sum: the two frames differ, so the picture may be cut")
    return time.monotonic() - t0


def shoot_page(m: dict, pics: list[dict], host: str, page: int, scale: int, frame: int = 0) -> float:
    """One page through tools/shot, each of its pictures cut by --crop. Returns the seconds.

    `frame` 0 is the still at the gallery's `now`, cut into shots/. A later frame is the same
    page `frame * MOTION_STEP` seconds on, cut into frames/NN/."""
    mine = [p for p in pics if p["host"] == host and p["at"]["page"] == page]
    zj = host == "zellij"
    name = f"{'zellij' if zj else 'page'}-{page + 1:02d}" + (f".f{frame:02d}" if frame else "")
    png = os.path.join(OUT, "pages" if not frame else "frames", name + ".png")
    dest = os.path.join(OUT, "shots") if not frame else os.path.join(OUT, "frames", f"{frame:02d}")
    # under Zellij the tab bar takes the first row and the status bar the last (zellij/margin.kdl)
    top = 1 if zj else 0
    argv = [os.path.join(REPO, "tools", "shot"), "-o", png, "--size", f"{m['cols']}x{m['rows'] + 2 * top}", "--scale", str(scale), "--timeout", "90"]
    for p in mine:
        argv += ["--crop", f"{p['at']['col']},{p['at']['row'] + top},{p['cells'][0]}x{p['cells'][1]}@1"]
    argv += ["--zellij"] if zj else []
    argv += ["--", "gallery", "--page", str(page + 1)] + (["--zellij"] if zj else []) + (["--at", f"{frame * MOTION_STEP:.4f}"] if frame else [])
    t0 = time.monotonic()
    run(argv, f"the shot of {name}")
    # the crops are only right when the page sits where the manifest says: its title row is the proof
    text = open(os.path.splitext(png)[0] + ".txt", errors="replace").read().splitlines()
    at = next(((i, l.index(HEADER)) for i, l in enumerate(text) if HEADER in l), None)
    if at != (top, 1):
        raise Fail(f"{name}: the page's title row is at row,col {at}, not {(top, 1)}: the pane moved (a Zellij layout change?), so every crop is off")
    want = f"{HEADER} {page + 1}/"
    if want not in text[top]:
        raise Fail(f"{name}: the terminal shows {text[top].strip()[:40]!r}, not {want!r}")
    for i, p in enumerate(mine, 1):
        os.replace(f"{os.path.splitext(png)[0]}.crop{i}.png", os.path.join(dest, p["key"] + ".png"))
    return time.monotonic() - t0


def shoot_motion(m: dict, pics: list[dict], jobs: int, scale: int) -> tuple[list[str], int]:
    """Find the pictures that move and write each one's animation to motion/KEY.png.

    Frame 1 of every page says which pictures move (any pixel differs from the still); only
    the pages holding one are shot for the remaining frames. Returns the moving pictures'
    keys and the number of shots taken.
    """
    from PIL import Image

    for d in ("frames", "motion"):
        shutil.rmtree(os.path.join(OUT, d), ignore_errors=True)
        os.makedirs(os.path.join(OUT, d))
    for k in range(1, MOTION_FRAMES):
        os.makedirs(os.path.join(OUT, "frames", f"{k:02d}"))
    frame_path = lambda k, key: os.path.join(OUT, "shots" if k == 0 else os.path.join("frames", f"{k:02d}"), key + ".png")

    def shoot_all(work: list[tuple[str, int, int]]) -> None:
        with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
            for f in [pool.submit(shoot_page, m, pics, host, page, scale, k) for host, page, k in work]:
                f.result()

    pages = [("ghostty", p) for p in range(m["pages"])] + [("zellij", p) for p in range(m["zellij_pages"])]
    shoot_all([(h, p, 1) for h, p in pages])
    moving = []
    for p in pics:
        if p["at"]["page"] is None:
            continue  # a board: drawn with motion off at a clock that stands still
        a, b = (Image.open(frame_path(k, p["key"])).convert("RGB") for k in (0, 1))
        if a.size != b.size or differing(a, b)[0]:
            moving.append(p)
    held = sorted({(p["host"], p["at"]["page"]) for p in moving})
    rest = [(h, pg, k) for h, pg in held for k in range(2, MOTION_FRAMES)]
    shoot_all(rest)
    keys = []
    for p in moving:
        frames = [Image.open(frame_path(k, p["key"])).convert("RGB") for k in range(MOTION_FRAMES)]
        if len({f.size for f in frames}) != 1:
            print(f"gallery: MOTION {p['key']}: its frames differ in size, no animation", file=sys.stderr)
            continue
        frames[0].save(os.path.join(OUT, "motion", p["key"] + ".png"), save_all=True, append_images=frames[1:], duration=int(MOTION_STEP * 1000), loop=0, optimize=False)
        keys.append(p["key"])
    shutil.rmtree(os.path.join(OUT, "frames"), ignore_errors=True)
    return sorted(keys), len(pages) + len(rest)


def shoot(m: dict, pics: list[dict], jobs: int, scale: int) -> list[tuple[str, float]]:
    for d in ("pages", "shots"):
        shutil.rmtree(os.path.join(OUT, d), ignore_errors=True)
        os.makedirs(os.path.join(OUT, d))
    work = [("ghostty", p) for p in range(m["pages"])] + [("zellij", p) for p in range(m["zellij_pages"])]
    times = []
    # shots are independent (private sockets and directories per run): safe side by side
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        futures = {pool.submit(shoot_page, m, pics, host, page, scale): f"{host} {page + 1}" for host, page in work}
        futures.update({pool.submit(shoot_board, p, scale): p["key"] for p in pics if p["at"]["page"] is None})
        for f in concurrent.futures.as_completed(futures):
            times.append((futures[f], f.result()))
    return sorted(times)


def differing(a, b):
    """The pixels where two images of one size differ in any channel: how many, and their mask."""
    from PIL import ImageChops

    r, g, bl = ImageChops.difference(a, b).split()
    mask = ImageChops.lighter(ImageChops.lighter(r, g), bl).point(lambda v: 255 if v else 0)
    return mask.histogram()[255], mask


def compare(pics: list[dict]) -> dict:
    """Each picture's status against its golden; a diff image for the ones that changed."""
    from PIL import Image, ImageDraw

    for d in ("diff", "golden"):
        shutil.rmtree(os.path.join(OUT, d), ignore_errors=True)
        os.makedirs(os.path.join(OUT, d))
    status = {}
    for p in pics:
        key = p["key"]
        beside = None
        if p["host"] == "zellij":
            # how far the multiplexer moved the picture from the bare terminal's
            a, b = (Image.open(os.path.join(OUT, "shots", k + ".png")).convert("RGB") for k in (key, p["picture"]["file"]))
            beside = differing(a, b)[0] if a.size == b.size else -1
        new_path, gold_path = os.path.join(OUT, "shots", key + ".png"), os.path.join(GOLD, key + ".png")
        if not os.path.exists(new_path):
            raise Fail(f"no picture {new_path}: run tools/gallery first")
        if not os.path.exists(gold_path):
            status[key] = {"status": "new", "beside": beside}
            continue
        new, old = Image.open(new_path).convert("RGB"), Image.open(gold_path).convert("RGB")
        if new.size == old.size:
            changed, mask = differing(new, old)
            if changed == 0:
                status[key] = {"status": "matches", "beside": beside}
                continue
            # as tools/shot draws a diff: the golden, dimmed, every differing pixel in magenta, boxed
            out = Image.blend(old, Image.new("RGB", old.size, (0, 0, 0)), 0.6)
            out.paste((255, 0, 255), mask=mask)
            box = mask.getbbox()
            ImageDraw.Draw(out).rectangle([max(box[0] - 2, 0), max(box[1] - 2, 0), min(box[2] + 1, old.size[0] - 1), min(box[3] + 1, old.size[1] - 1)], outline=(255, 255, 0))
            out.save(os.path.join(OUT, "diff", key + ".png"))
            status[key] = {"status": "changed", "px": changed, "diff": True, "beside": beside}
        else:
            status[key] = {"status": "changed", "px": None, "diff": False, "sizes": [list(old.size), list(new.size)], "beside": beside}
        # the page is one folder: the golden it compares with sits beside it
        shutil.copyfile(gold_path, os.path.join(OUT, "golden", key + ".png"))
    return status


def orphans(pics: list[dict]) -> list[str]:
    have = {p["key"] + ".png" for p in pics}
    return sorted(f for f in (os.listdir(GOLD) if os.path.isdir(GOLD) else []) if f.endswith(".png") and f not in have)


def select(pics: list[dict], names: list[str], status: dict) -> list[dict]:
    """The pictures the names of a --bless mean."""
    if names == ["all"]:
        return [p for p in pics if status[p["key"]]["status"] != "matches"]
    out, unknown = [], []
    for n in names:
        if "::" in n:
            hit = [p for p in pics if p["entry"]["name"] == n]
        else:
            pat = n[:-4] if n.endswith(".png") else n
            hit = [p for p in pics if fnmatch.fnmatchcase(p["key"], pat)]
        if not hit:
            unknown.append(n)
        out += [p for p in hit if p not in out]
    if unknown:
        raise Fail(f"--bless: no picture is named {', '.join(unknown)} (a file name without .png, a glob over them, or a component such as parts::pill)")
    return out


# -- the questions -----------------------------------------------------------------------------

def stored_picture(ref: str) -> tuple[str, int | None]:
    """A stored picture's path in the repo and the scale it was shot at: `PATH.png@1` names the
    scale, and a bare path means the gallery's.

    Why a picture says its scale: the page shows a picture at the size the terminal draws it, its
    pixels divided by the scale of its shot. `--keep` stores gallery pictures (scale 2), but a
    look shot by a script under tests/shot/ is at scale 1, and divided by 2 it was on the page
    at half size (2026-12-16: the pull-request tables of Q4 and Q5, 5 px a cell where every
    other picture has 10).
    """
    path, at, scale = ref.rpartition("@")
    if at and scale.isdigit() and int(scale) > 0:
        return path, int(scale)
    return ref, None


def load_questions() -> list[dict]:
    """tools/gallery_questions.toml, checked: the questions in the file's order.

    A mistake in the file fails here with the question named, because the page is the only
    place sulin answers from and a question that silently dropped out is one he never sees.
    """
    import tomllib

    rel = os.path.relpath(QUESTIONS, REPO)
    try:
        with open(QUESTIONS, "rb") as f:
            data = tomllib.load(f)
    except FileNotFoundError:
        return []
    except tomllib.TOMLDecodeError as err:
        raise Fail(f"{rel}: {err}")
    qs = data.get("question", [])
    seen = set()
    for n, q in enumerate(qs, 1):
        qid = q.get("id")
        bad = lambda why: Fail(f"{rel}: question {n} ({qid!r}): {why}")
        if not isinstance(qid, str) or not re.fullmatch(r"Q[1-9][0-9]*", qid):
            raise bad("id must be Q and a number, such as Q7")
        if qid in seen:
            raise bad("this id is used twice")
        seen.add(qid)
        for field in ("ask", "why"):
            if not isinstance(q.get(field), str) or not q[field].strip():
                raise bad(f"`{field}` is missing")
        opts = q.get("option", [])
        if not 2 <= len(opts) <= 4:
            raise bad(f"{len(opts)} options; a question has two to four")
        keys = [o.get("key") for o in opts]
        if any(not isinstance(k, str) or not re.fullmatch(r"[a-d]", k) for k in keys) or len(set(keys)) != len(keys):
            raise bad(f"option keys must be distinct letters a to d, not {keys}")
        for o in opts:
            if not isinstance(o.get("label"), str) or not o["label"].strip():
                raise bad(f"option {o['key']} has no label")
        if q.get("applied") not in keys:
            raise bad(f"`applied` must name the option the code does today, one of {keys}")
        if q.get("status") not in ("open", "answered"):
            raise bad('`status` must be "open" or "answered"')
        if q["status"] == "answered":
            if q.get("answer") not in keys:
                raise bad(f"answered, so `answer` must be one of {keys}")
            if not re.fullmatch(r"\d{4}-\d\d-\d\d", str(q.get("answered", ""))):
                raise bad('answered, so `answered` must be its date, such as "2026-12-17"')
        for holder, name in [(q, "the question")] + [(o, f"option {o['key']}") for o in opts]:
            refs = holder.setdefault("pictures", [])
            if not isinstance(refs, list) or any(not isinstance(r, str) or not r for r in refs):
                raise bad(f"`pictures` of {name} must be a list of names")
            for r in refs:
                if "/" in r and not os.path.isfile(os.path.join(REPO, stored_picture(r)[0])):
                    raise bad(f"{name} names the stored picture {r}, which is not in the repo")
    return qs


def question_gaps(qs: list[dict], status: dict) -> list[str]:
    """Gallery pictures a question names that the run did not draw (an entry renamed or gone)."""
    out = []
    for q in qs:
        for holder, name in [(q, "")] + [(o, " " + o["key"]) for o in q["option"]]:
            out += [f"{q['id']}{name} names the picture {r}, which no entry draws" for r in holder["pictures"] if "/" not in r and r not in status]
    return out


def keep_option(target: str, names: list[str], pics: list[dict], status: dict) -> None:
    """--keep Q7.b NAME...: store pictures of the last run as what option b of Q7 looks like.

    Why from the last run: the option is one the code does not do, so a session makes it in
    its working copy, runs the gallery, keeps the pictures and restores the code. The copy in
    tests/shot/questions/ is then the only place the alternative exists.
    """
    if not re.fullmatch(r"Q[1-9][0-9]*\.[a-d]", target):
        raise Fail(f"--keep {target}: name the question and the option, such as Q7.b")
    chosen = select(pics, names, status)
    os.makedirs(STORED, exist_ok=True)
    refs = []
    for p in chosen:
        dest = os.path.join(STORED, f"{target}.{p['key']}.png")
        shutil.copyfile(os.path.join(OUT, "shots", p["key"] + ".png"), dest)
        refs.append(os.path.relpath(dest, REPO))
    print(f"gallery: kept {len(refs)} picture{'s' if len(refs) != 1 else ''} for {target}. In {os.path.relpath(QUESTIONS, REPO)}, that option's line is:")
    print("pictures = [" + ", ".join(json.dumps(r) for r in refs) + "]")


def print_questions(qs: list[dict]) -> None:
    for q in qs:
        opts = {o["key"]: o["label"] for o in q["option"]}
        state = "open" if q["status"] == "open" else f"answered {q['answer']} on {q['answered']}"
        print(f"{q['id']}  {state}, applied {q['applied']}: {q['ask']}")
        for k, label in opts.items():
            print(f"      {k}{'*' if k == q['applied'] else ' '} {label}")
    n = sum(1 for q in qs if q["status"] == "open")
    print(f"gallery: {len(qs)} question{'s' if len(qs) != 1 else ''}, {n} open (* is applied); the page shows the first {SHOWN_OPEN} open")


# -- contact sheets ----------------------------------------------------------------------------

def sheet_name(en: dict, host: str) -> str:
    return f"{en['name'].replace('::', '.')}--{en['state']}" + ("" if host == "ghostty" else ".zellij")


def write_sheets(m: dict, pics: list[dict]) -> int:
    """One image for each component, state and host: its pictures stacked, the widest on top.

    For a reviewer who reads pictures: the three widths of a state are judged together (what
    gives way between them is the point), and one read holds them. Written by a run that
    shoots, not by --bless or --page, whose pictures are the last run's: 165 sheets from 495
    pictures take 2.8 s at PNG level 1 and 4 s at the default (ran 2026-12-16).
    """
    from PIL import Image

    d = os.path.join(OUT, "sheets")
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    groups: dict[str, list[dict]] = {}
    for p in pics:
        groups.setdefault(sheet_name(p["entry"], p["host"]), []).append(p)
    gap = 12
    for name, mine in groups.items():
        imgs = [Image.open(os.path.join(OUT, "shots", p["key"] + ".png")).convert("RGB") for p in mine]
        # every picture has a cell of mat around it: its corner is the mat's colour
        sheet = Image.new("RGB", (max(i.size[0] for i in imgs), sum(i.size[1] for i in imgs) + gap * (len(imgs) - 1)), imgs[0].getpixel((0, 0)))
        y = 0
        for i in imgs:
            sheet.paste(i, (0, y))
            y += i.size[1] + gap
        sheet.save(os.path.join(d, name + ".png"), compress_level=1)
    return len(groups)


def listed(what: str, as_sheets: bool, pics: list[dict], status: dict) -> list[str]:
    """--list: the pictures of the last run in one state, or the sheets that hold them."""
    want = {"new": {"new"}, "changed": {"changed"}, "look": {"new", "changed"}, "matches": {"matches"}}.get(what)
    if what == "flagged":
        hit = [p for p in pics if p["host"] == "ghostty" and flags(p["picture"])]
    elif what == "all":
        hit = pics
    else:
        hit = [p for p in pics if status[p["key"]]["status"] in want]
    if not as_sheets:
        return [p["key"] for p in hit]
    out = []
    for p in hit:
        path = os.path.join("target", "gallery", "sheets", sheet_name(p["entry"], p["host"]) + ".png")
        if path not in out:
            out.append(path)
    return out


# -- the page ----------------------------------------------------------------------------------

CSS = """
:root { color-scheme: dark;
  --chrome:#141A1D; --page:#1B2226; --raised:#242D32; --hover:#2C363B; --divider:#3E484D; --edge:#566368;
  --faint:#87877A; --text-3:#C5BDAC; --text-2:#DED6C5; --text:#F6EEDD;
  --green:#A7C87E; --aqua:#86CCB1; --attn:#F5B75B; --attn-wash:#44331B; --broken:#ED7473; --broken-wash:#4F2726; --broken-word:#F9AEA7;
  --ui:"Radio Canada","Radio Canada Big",system-ui,sans-serif; --mono:"VictorMono Nerd Font","Victor Mono",ui-monospace,"DejaVu Sans Mono",monospace; }
* { box-sizing:border-box; }
html { background:var(--page); color:var(--text-2); font:16px/1.5 var(--ui); font-variant-numeric:tabular-nums; }
body { margin:0 auto; padding:0 20px 96px; max-width:1480px; }
a { color:inherit; }
h1 { font-size:30px; font-weight:650; color:var(--text); margin:32px 0 4px; }
h2 { font-size:22px; font-weight:650; color:var(--text); margin:56px 0 0; padding-top:12px; border-top:2px solid var(--divider); }
h3 { font:600 18px/1.3 var(--mono); color:var(--text); margin:36px 0 4px; }
code, pre, .call { font-family:var(--mono); }
.lede { margin:0 0 20px; color:var(--text-3); max-width:76ch; }
.for-sulin { margin:20px 0 0; }
.for-sulin > h2 { margin:0; padding:0; border:0; font-size:26px; display:flex; flex-wrap:wrap; gap:4px 14px; align-items:baseline; }
.for-sulin > h2 span { font-size:15px; font-weight:400; color:var(--text-3); }
.how { margin:4px 0 0; color:var(--text-3); max-width:70ch; }
.how code { color:var(--text); user-select:all; }
.nothing { margin:8px 0 0; padding:14px 18px; background:var(--chrome); border-radius:12px; color:var(--text); font-size:18px; }
.question { margin:16px 0 0; padding:16px 18px 18px; background:var(--chrome); border-radius:12px; border-left:4px solid var(--attn); }
.question header { display:flex; gap:14px; align-items:flex-start; }
.qid { flex:none; font:650 22px/1.2 var(--mono); color:var(--chrome); background:var(--attn); padding:3px 10px; border-radius:8px; }
.ask { margin:0; font:650 20px/1.3 var(--ui); color:var(--text); max-width:60ch; }
.qwhy { margin:8px 0 0; color:var(--text-3); max-width:70ch; }
.context { margin:12px 0 0; }
.context p { margin:0 0 4px; font-size:14px; color:var(--text-3); }
.options { display:grid; grid-template-columns:repeat(auto-fit, minmax(0, 1fr)); gap:12px; margin:14px 0 0; }
.option { display:flex; flex-direction:column; min-width:0; padding:12px 14px 14px; background:var(--raised); border-radius:10px; border:2px solid transparent; }
.option.is-applied { border-color:var(--green); }
.opt-head { display:flex; flex-wrap:wrap; gap:4px 10px; align-items:baseline; }
.opt-head .key { font:650 20px/1.2 var(--mono); color:var(--text); }
.opt-head .label { font-weight:650; font-size:17px; color:var(--text); flex:1 1 12ch; }
.applied { font-size:13px; font-weight:650; color:var(--chrome); background:var(--green); padding:1px 8px; border-radius:4px; white-space:nowrap; }
.opt-note { margin:6px 0 0; font-size:14.5px; color:var(--text-3); }
.pics { display:flex; flex-direction:column; gap:8px; margin:10px 0 0; overflow-x:auto; }
.pics img { display:block; max-width:none; }
.pics .gone { font-size:14px; color:var(--broken-word); }
.copy { margin:12px 0 0; align-self:flex-start; font:inherit; font-size:15px; color:var(--text-2); background:var(--hover); border:1px solid var(--edge); border-radius:8px; padding:7px 14px; cursor:pointer; }
.option .copy { margin-top:auto; } .option > :nth-last-child(2) { margin-bottom:12px; }
.copy b { font-family:var(--mono); color:var(--text); user-select:all; }
.copy:hover { background:var(--divider); } .copy:focus-visible { outline:2px solid #F0CF4C; outline-offset:2px; }
.copy.did { border-color:var(--green); color:var(--green); }
.queued { margin:12px 0 0; color:var(--text-3); }
.decided ul { margin:6px 0 0; padding:0 0 0 2px; list-style:none; font-size:15px; color:var(--text-2); }
.decided li { margin:6px 0 0; max-width:86ch; } .decided li b { color:var(--text); } .decided .qn { font-family:var(--mono); }
.run { margin:28px 0 0; padding-top:14px; border-top:2px solid var(--divider); color:var(--text-3); font-size:15px; }
.run b { color:var(--text); font-weight:650; } .run .bad { color:var(--broken-word); } .run .wait { color:var(--attn); } .run code { color:var(--text-2); }
details.block { margin:10px 0 0; font-size:16px; color:var(--text-2); }
details.block[open] { background:none; padding:0; }
details.block > summary { font-size:17px; font-weight:650; color:var(--text); padding:8px 12px; margin:0; width:auto; background:var(--raised); border-radius:8px; }
details.block > summary span { font-weight:400; font-size:14px; color:var(--text-3); margin-left:8px; }
details.block > summary:hover { background:var(--hover); }
details.block.has-changed > summary { background:var(--broken-wash); color:var(--broken-word); }
.problems { list-style:none; margin:8px 0 0; padding:0; }
.problems a { display:grid; grid-template-columns:9.5em 1fr; gap:0 12px; padding:5px 8px; border-radius:8px; text-decoration:none; }
.problems a:hover, .problems a:focus-visible { background:var(--hover); }
.problems .what { color:var(--text-3); } .problems code { color:var(--text); font-size:14px; }
h2.ref { font-size:20px; margin:40px 0 0; }
.note { color:var(--text-3); font-size:14px; max-width:76ch; margin:4px 0 0; }
.entry { margin:18px 0 0; padding:14px 16px 16px; background:var(--raised); border-radius:12px; }
.entry header { display:flex; flex-wrap:wrap; gap:4px 14px; align-items:baseline; }
.entry .state { font-weight:650; font-size:17px; color:var(--text); }
.about { margin:2px 0 0; color:var(--text-2); max-width:76ch; }
.why { margin:4px 0 0; color:var(--text-2); max-width:76ch; }
.call { display:block; margin:6px 0 12px; font-size:13.5px; color:var(--text-3); overflow-wrap:anywhere; }
.mark { font-size:14px; white-space:nowrap; }
.mark.matches { color:var(--faint); }
.mark.new { color:var(--attn); }
.mark.changed { color:var(--broken-word); background:var(--broken-wash); padding:1px 8px; border-radius:4px; font-weight:650; }
.mark.moves { color:var(--aqua); }
.moving { margin:10px 0 0; font-size:14px; color:var(--text-3); }
.moving img { margin-top:4px; }
.mark.flag { color:var(--attn); background:var(--attn-wash); padding:1px 8px; border-radius:4px; }
.widths { display:flex; flex-wrap:wrap; gap:16px 20px; align-items:flex-start; }
.host { margin:14px 0 6px; font-size:14px; color:var(--text-3); }
figure { margin:0; min-width:0; }
figcaption { display:flex; flex-wrap:wrap; gap:2px 10px; align-items:baseline; font-size:14px; color:var(--text-3); margin:0 0 4px; }
figcaption b { font-weight:600; color:var(--text-2); }
figure img { display:block; max-width:100%; height:auto; image-rendering:auto; }
.was { display:flex; flex-wrap:wrap; gap:8px 16px; margin:8px 0 0; }
.was div { font-size:13px; color:var(--text-3); }
details { margin:6px 0 0; font-size:13px; color:var(--text-3); border-radius:8px; }
details[open] { background:var(--chrome); padding:4px 12px 10px; }
summary { cursor:pointer; width:fit-content; padding:2px 6px; margin-left:-6px; border-radius:4px; }
summary:hover { background:var(--hover); }
pre { margin:4px 0 0; color:var(--text-2); font-size:12.5px; line-height:1.35; overflow-x:auto; max-width:min(100%, 84vw); }
.bless { margin:14px 0 0; }
.bless code { user-select:all; color:var(--text-2); }
footer { margin:64px 0 0; padding-top:12px; border-top:2px solid var(--divider); font-size:14px; color:var(--text-3); max-width:76ch; }
footer code { color:var(--text-2); }
@media (max-width:700px) { body { padding:0 12px 72px; } summary { padding-block:13px; } .options { grid-template-columns:1fr; } .copy { padding:12px 16px; width:100%; }
  .question { padding:14px 12px 14px; } .problems a { grid-template-columns:1fr; } }
"""

def load_notes() -> tuple[dict, dict]:
    """tools/gallery_notes.txt as ({component: line}, {(component, state): line}).

    The page prints them so that a reviewer who does not read the code knows what a picture
    is for and what would make it wrong. The file's header has the format and the reason.
    """
    about, why, name = {}, {}, None
    try:
        lines = open(NOTES, encoding="utf-8").read().splitlines()
    except OSError:
        return about, why
    for n, line in enumerate(lines, 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            name, _, text = line[1:].partition("]")
            about[name] = text.strip()
        elif name and ":" in line:
            state, _, text = line.partition(":")
            why[(name, state.strip())] = text.strip()
        else:
            raise Fail(f"{os.path.relpath(NOTES, REPO)}:{n}: neither `[component] line` nor `state: line`")
    return about, why


def note_gaps(m: dict, notes: tuple[dict, dict]) -> list[str]:
    """Entries with no line in the notes, and lines no entry uses."""
    about, why = notes
    names = {e["name"] for e in m["entries"]}
    states = {(e["name"], e["state"]) for e in m["entries"]}
    out = [f"no note for the component {n}" for n in sorted(names - set(about))]
    out += [f"no note for {n} {s}" for n, s in sorted(states - set(why))]
    out += [f"a note for {n}, which no entry draws" for n in sorted(set(about) - names)]
    out += [f"a note for {n} {s}, which no entry draws" for n, s in sorted(set(why) - states)]
    return out


WIDTH_WORDS = {"wide": "wide", "natural": "natural", "too-narrow": "too narrow"}
MARKS = {"matches": "matches its golden", "new": "● new, no reviewer yet", "changed": "▲ changed"}


def flags(p: dict) -> list[str]:
    """What the stage counted, in words."""
    out = []
    if p["bare"]:
        out.append(f"{p['bare']} owned cell{'s' if p['bare'] > 1 else ''} unpainted")
    if p["spill"]:
        out.append(f"{p['spill']} cell{'s' if p['spill'] > 1 else ''} painted outside the clip")
    return out + p["notes"]


def figure(pic: dict, st: dict, scale: int, mark: bool) -> str:
    p, key = pic["picture"], pic["key"]
    w, h = p["cells"]
    e = html.escape
    # a cell is 10 px wide at scale 1 in the pinned Ghostty: show a scale-2 shot at its real size
    from PIL import Image

    px = Image.open(os.path.join(OUT, "shots", key + ".png")).size
    size = f'width="{px[0] // scale}" height="{px[1] // scale}"'
    cap = f'<b>{WIDTH_WORDS[p["width"]]}</b> <span>{p["clip"][0]}×{p["clip"][1]} cells</span>'
    if mark:
        cap += f' <span class="mark {st["status"]}">{MARKS[st["status"]]}</span>'
    if pic["host"] == "ghostty":
        cap += "".join(f' <span class="mark flag">◆ {e(f)}</span>' for f in flags(p))
    elif st.get("beside") is not None:
        b = st["beside"]
        cap += " <span>" + ("the bare terminal's pixels" if b == 0 else "another size than bare" if b < 0 else f"{b} px from the bare terminal's") + "</span>"
    if st.get("moves"):
        cap += ' <span class="mark moves">▶ moves</span>'
    out = f'<figure id="{e(key)}"><figcaption>{cap}</figcaption><img src="shots/{e(key)}.png" {size} alt="{e(pic["entry"]["name"])}, {e(pic["entry"]["state"])}, {WIDTH_WORDS[p["width"]]}" loading="lazy">'
    if st.get("moves"):
        out += f'<div class=moving>in motion, {MOTION_STEP * MOTION_FRAMES:.1f} s on a loop (the still above is what a golden holds)<img src="motion/{e(key)}.png" {size} alt="the same, in motion" loading="lazy"></div>'
    if st["status"] == "changed":
        out += '<div class="was">'
        if st.get("diff"):
            out += f'<div>what changed, {st["px"]} px in magenta<img src="diff/{e(key)}.png" {size} alt="diff" loading="lazy"></div>'
        else:
            a, b = st["sizes"]
            out += f"<div>the size changed: {a[0]}×{a[1]} px approved, {b[0]}×{b[1]} px now</div>"
        was = Image.open(os.path.join(OUT, "golden", key + ".png")).size
        out += f'<div>the approved picture<img src="golden/{e(key)}.png" width="{was[0] // scale}" height="{was[1] // scale}" alt="golden" loading="lazy"></div></div>'
    if pic["host"] == "ghostty":
        out += f"<details><summary>cells and styles</summary><pre>{e(p['text'])}</pre></details>"
    return out + "</figure>"


# Two things a static page cannot do without a script. A tap on an option copies the reply
# sulin sends ("Q3 b"); where the clipboard is refused the text is selected instead, so a long
# press still copies it. And a link to a picture (`#name`) opens the closed sections around it.
SCRIPT = """
document.addEventListener('click', function (ev) {
  var b = ev.target.closest('[data-copy]');
  if (!b) return;
  var text = b.dataset.copy, word = b.querySelector('b');
  function done(ok) {
    if (!ok) { var r = document.createRange(); r.selectNodeContents(word); var s = getSelection(); s.removeAllRanges(); s.addRange(r); return; }
    b.classList.add('did'); b.firstChild.textContent = 'copied '; setTimeout(function () { b.classList.remove('did'); b.firstChild.textContent = 'copy '; }, 1600);
  }
  if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(text).then(function () { done(true); }, function () { done(false); });
  else done(false);
});
function reveal() {
  var el = location.hash.length > 1 && document.getElementById(decodeURIComponent(location.hash.slice(1)));
  if (!el) return;
  for (var d = el.closest('details'); d; d = d.parentElement && d.parentElement.closest('details')) d.open = true;
  el.scrollIntoView();
}
addEventListener('hashchange', reveal); addEventListener('DOMContentLoaded', reveal);
"""


def question_pictures(refs: list[str], status: dict, scale: int, alt: str) -> str:
    """The pictures a question or an option names, each at the size the terminal shows it."""
    from PIL import Image

    e, out = html.escape, []
    for r in refs:
        by = scale
        if "/" in r:
            # a stored picture: the page is one folder, so it gets a copy beside the others
            r, shot_at = stored_picture(r)
            by = shot_at or scale
            name = os.path.basename(r)
            os.makedirs(os.path.join(OUT, "questions"), exist_ok=True)
            shutil.copyfile(os.path.join(REPO, r), os.path.join(OUT, "questions", name))
            src, path = f"questions/{name}", os.path.join(REPO, r)
        elif r in status:
            src, path = f"shots/{r}.png", os.path.join(OUT, "shots", r + ".png")
        else:
            out.append(f"<span class=gone>the picture {e(r)} is no longer drawn</span>")
            continue
        w, h = Image.open(path).size
        out.append(f'<img src="{e(src)}" width="{w // by}" height="{h // by}" alt="{e(alt)}" loading="lazy">')
    return f"<div class=pics>{''.join(out)}</div>" if out else ""


def for_sulin(qs: list[dict], status: dict, scale: int) -> list[str]:
    """The top of the page: what is asked of sulin, and below it what he already decided."""
    e = html.escape
    waiting = [q for q in qs if q["status"] == "open"]
    decided = [q for q in qs if q["status"] == "answered"]
    out = ["<section class=for-sulin id=for-sulin>"]
    if not waiting:
        out.append("<h2>For sulin</h2><p class=nothing>No open questions. Nothing on this page needs you.</p>")
    else:
        n = len(waiting)
        out.append(f"<h2>For sulin <span>{n} open question{'s' if n > 1 else ''}</span></h2>")
        out.append(f"<p class=how>Answer in chat with an id and a letter, such as <code>{e(waiting[0]['id'])} b</code>; tapping an option's button copies that. "
            "The option marked applied is what the code does now, and it stays if you say nothing.</p>")
    for q in waiting[:SHOWN_OPEN]:
        out.append(f'<article class=question id="{e(q["id"])}"><header><span class=qid>{e(q["id"])}</span><h3 class=ask>{e(q["ask"])}</h3></header><p class=qwhy>{e(q["why"])}</p>')
        if q["pictures"]:
            some = any(o["pictures"] for o in q["option"])
            out.append(f"<div class=context><p>{'What it is today:' if some else 'What it looks like today. The options differ in what a key does, not in looks:'}</p>{question_pictures(q['pictures'], status, scale, q['ask'])}</div>")
        out.append("<div class=options>")
        for o in q["option"]:
            on = o["key"] == q["applied"]
            reply = f"{q['id']} {o['key']}"
            out.append(f'<div class="option{" is-applied" if on else ""}"><div class=opt-head><span class=key>{e(o["key"])}</span><span class=label>{e(o["label"])}</span>'
                + ("<span class=applied>applied</span>" if on else "") + "</div>"
                + (f"<p class=opt-note>{e(o['note'])}</p>" if o.get("note") else "")
                + question_pictures(o["pictures"], status, scale, f"{reply}: {o['label']}")
                + f'<button type=button class=copy data-copy="{e(reply)}">copy <b>{e(reply)}</b></button></div>')
        out.append("</div></article>")
    if len(waiting) > SHOWN_OPEN:
        out.append(f"<p class=queued>{len(waiting) - SHOWN_OPEN} more queued.</p>")
    if decided:
        out.append(f"<details class='block decided'><summary>decided <span>{len(decided)}</span></summary><ul>")
        for q in decided:
            label = next(o["label"] for o in q["option"] if o["key"] == q["answer"])
            said = f" “{e(q['said'])}”" if q.get("said") else ""
            out.append(f'<li id="{e(q["id"])}"><b class=qn>{e(q["id"])}</b> {e(q["ask"])} <b>{e(q["answer"])}: {e(label)}</b> · {e(q["answered"])}{said}</li>')
        out.append("</ul></details>")
    out.append("</section>")
    return out


def page(m: dict, pics: list[dict], status: dict, info: dict, qs: list[dict]) -> str:
    """The page, in the order of what it asks of its reader: the questions for sulin, one line
    on the run, what changed since it was approved, and then every picture as reference, closed.

    Why that order: sulin said he has no time to read 400 pictures and that a reviewer who did
    not write the change decides looks (2026-12-16, CLAUDE.md "The gallery"), so the only part
    of the page that waits on him is the questions, and nothing else may stand above them.
    """
    e = html.escape
    scale = info["scale"]
    count = lambda s: sum(1 for p in pics if status[p["key"]]["status"] == s)
    components = sorted({en["name"] for en in m["entries"]})
    n_zj = sum(1 for p in pics if p["host"] == "zellij")
    gone = info["orphans"]

    about, why = load_notes()
    by_entry: dict[int, list[dict]] = {}
    for p in pics:
        by_entry.setdefault(id(p["entry"]), []).append(p)
    states = lambda en: {status[p["key"]]["status"] for p in by_entry[id(en)]}
    anchor = lambda en: f"{en['name'].replace('::', '.')}--{en['state']}"

    def article(en: dict) -> str:
        mine = by_entry[id(en)]
        sts = states(en)
        one = next(iter(sts)) if len(sts) == 1 else None
        head = f'<span class="mark {one}">{MARKS[one]}</span>' if one else ""
        out = [f'<article class=entry id="{e(anchor(en))}"><header><span class=state>{e(en["state"])}</span>{head}</header>'
            + (f"<p class=why>{e(why[(en['name'], en['state'])])}</p>" if (en["name"], en["state"]) in why else "")
            + f'<code class=call>{e(en["call"])}</code>']
        for host in ("ghostty", "zellij"):
            figs = [p for p in mine if p["host"] == host]
            if not figs:
                continue
            if host == "zellij":
                out.append("<p class=host>The same three under Zellij</p>")
            out.append("<div class=widths>" + "".join(figure(p, status[p["key"]], scale, one is None) for p in figs) + "</div>")
        if sts != {"matches"}:
            out.append(f"<p class=bless><details><summary>for a reviewer: approve these</summary><code>tools/gallery --bless '{e(anchor(en))}*'</code></details></p>")
        return "".join(out) + "</article>"

    out = [f"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>vellum gallery</title><style>{CSS}</style>"]
    out.append("<h1>vellum gallery</h1>")
    out += for_sulin(qs, status, scale)

    # one line on the run
    changed, new, flagged = count("changed"), count("new"), [p for p in pics if p["host"] == "ghostty" and flags(p["picture"])]
    cls = lambda n, c: f' class="{c}"' if n else ""
    out.append(
        f"<p class=run><b>{len(pics)}</b> pictures: <b{cls(changed, 'bad')}>{changed}</b> changed, <b{cls(new, 'wait')}>{new}</b> new, <b>{count('matches')}</b> match · "
        f"<b{cls(len(flagged), 'bad')}>{len(flagged)}</b> break a drawing rule"
        + (f" · <b>{len(info['motion'])}</b> move" if info.get("motion") else "")
        + (f" · <b class=bad>{len(gone)}</b> approved but no longer drawn" if gone else "")
        + f" · shot {e(info['when'])} from change <code>{e(info['change'])}</code>. Sessions review these; none of it waits on you.</p>"
    )

    # what changed since it was approved: the pictures themselves, with their diffs
    moved = [en for en in m["entries"] if "changed" in states(en)]
    if moved:
        out.append(f"<details class='block has-changed' open><summary>changed since approved <span>{changed} picture{'s' if changed > 1 else ''} in {len(moved)} state{'s' if len(moved) > 1 else ''}; each shows its diff and the approved picture</span></summary>")
        out += [f'<h3>{e(en["name"])}</h3>' + article(en) for en in moved]
        out.append("</details>")
    else:
        out.append("<details class=block><summary>changed since approved <span>none</span></summary><p class=note>No approved picture differs from this run.</p></details>")

    # the two drawing rules the stage counts, and goldens nothing draws
    rows = []
    for en in m["entries"]:
        shown = [p["picture"] for p in by_entry[id(en)] if p["host"] == "ghostty"]
        bare, spill = max(p["bare"] for p in shown), max(p["spill"] for p in shown)
        fl = ([f"up to {bare} owned cells unpainted"] if bare else []) + ([f"up to {spill} cells painted outside the clip"] if spill else []) + sorted({n for p in shown for n in p["notes"]})
        if fl:
            rows.append((en, "; ".join(fl)))
    if rows or gone:
        out.append(f"<details class=block><summary>rule breaks <span>{len(rows)} state{'s' if len(rows) != 1 else ''} the stage flagged" + (f", {len(gone)} golden{'s' if len(gone) > 1 else ''} no entry draws" if gone else "") + "</span></summary><ul class=problems>")
        for en, what in rows:
            out.append(f'<li><a href="#{e(anchor(en))}"><span class=what>◆ flagged</span><span><code>{e(en["name"])}</code> {e(en["state"])}: {e(what)}</span></a></li>')
        if gone:
            names = ", ".join(g[:-4] for g in gone[:3]) + (f" and {len(gone) - 3} more" if len(gone) > 3 else "")
            out.append(f"<li><a><span class=what>✕ no longer drawn</span><span>{len(gone)} golden{'s' if len(gone) > 1 else ''} no entry draws ({e(names)}). Delete with <code>tools/gallery --prune</code></span></a></li>")
        out.append("</ul></details>")

    # everything, as reference: one closed block a module
    out.append("<h2 class=ref>Reference: every picture</h2>")
    out.append(
        f"<p class=note>{len(components)} components, {len(m['entries'])} states, {len(pics) - n_zj} pictures in bare Ghostty and {n_zj} under Zellij, at now = {m['now']}. "
        "Each picture is a component drawn through a clip, on its ground, with one cell of darker mat around it. "
        + (f"{len(info['motion'])} pictures move, and show their motion under the still. " if info.get("motion") else "")
        + "A magenta cell is one the component owns and did not paint; paint in the mat is a write outside the clip. "
        "The pictures under margin are whole panes instead: a fixture board in <code>margin view</code> at a pinned time, with no mat and no clip.</p>"
    )
    modules: dict[str, list[dict]] = {}
    for en in m["entries"]:
        modules.setdefault(en["name"].split("::")[0], []).append(en)
    for mod, entries in modules.items():
        names = list(dict.fromkeys(en["name"] for en in entries))
        n_new = sum(1 for en in entries if "new" in states(en))
        n_moved = sum(1 for en in entries if "changed" in states(en))
        tail = (f", {n_new} new" if n_new else "") + (f", {n_moved} changed (above)" if n_moved else "")
        out.append(f'<details class=block id="{e(mod)}"><summary>{e(mod)} <span>{len(names)} component{"s" if len(names) > 1 else ""}, {len(entries)} state{"s" if len(entries) > 1 else ""}{tail}</span></summary>')
        last = None
        for en in entries:
            if en["name"] != last:
                out.append(("</div>" if last else "") + f'<div class=component><h3 id="{e(en["name"].replace("::", "."))}">{e(en["name"])}</h3>'
                    + (f"<p class=about>{e(about[en['name']])}</p>" if en["name"] in about else ""))
                last = en["name"]
            if "changed" in states(en):
                # its pictures are above, once: an id may not be on the page twice
                out.append(f'<p class=note>{e(en["state"])}: changed, shown above under <a href="#{e(anchor(en))}">changed since approved</a>.</p>')
            else:
                out.append(article(en))
        out.append("</div></details>")
    out.append(
        "<footer>Made by <code>tools/gallery</code> from <code>crates/vellum/examples/gallery.rs</code>, the boards of <code>tests/shot/boards/</code> and <code>tools/gallery_questions.toml</code>. "
        "A reviewer session that did not write a change reads its pictures and approves them with <code>tools/gallery --bless NAME</code>; "
        "the golden is then what <code>tools/check --gallery</code> holds every later change to. "
        "Pictures are luna's headless Ghostty with the pinned fonts, not the terminal you type at.</footer>"
    )
    out.append(f"<script>{SCRIPT}</script>")
    return "\n".join(out) + "\n"


# -- the run -----------------------------------------------------------------------------------

# One gallery run at a time on the machine. Why: a run starts `--jobs` headless compositors and
# Ghosttys side by side, and several sessions work in sibling jj workspaces at once, so two
# runs that overlap take each other's cores until shots time out (sulin's sessions, 2026-12-16,
# wrapped each run in `flock /tmp/margin-gallery.lock tools/gallery ...` by hand, which one
# forgotten wrapper defeats). The path is that wrapper's, outside every workspace, so a wrapped
# run and a bare one exclude each other.
LOCK = "/tmp/margin-gallery.lock"


def take_lock():
    """Hold the machine's gallery lock until this process ends; wait, saying so, while another
    run has it. Returns the open file, which the caller keeps alive.

    A caller that already holds the lock (`flock /tmp/margin-gallery.lock tools/gallery`) hands
    its descriptor down: flock(1) leaves it open in the command it runs. Locking through that
    same descriptor succeeds at once, because the kernel counts a flock by open file and not by
    process, so the wrapper cannot deadlock the tool it wraps.
    """
    fd = None
    try:
        want = os.stat(LOCK)
        for name in os.listdir("/proc/self/fd"):
            try:
                st = os.fstat(int(name))
            except (OSError, ValueError):
                continue
            if (st.st_dev, st.st_ino) == (want.st_dev, want.st_ino):
                fd = os.dup(int(name))  # shares the open file, and so its lock
                break
    except OSError:
        pass
    if fd is None:
        mask = os.umask(0)  # any session on the machine may take it
        try:
            fd = os.open(LOCK, os.O_RDWR | os.O_CREAT, 0o666)
        finally:
            os.umask(mask)
    f = os.fdopen(fd, "r")
    try:
        fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        print(f"gallery: another gallery run holds {LOCK}; waiting for it to finish", file=sys.stderr, flush=True)
        t0 = time.monotonic()
        fcntl.flock(f, fcntl.LOCK_EX)
        print(f"gallery: got the lock after {time.monotonic() - t0:.0f} s", file=sys.stderr, flush=True)
    return f

def change_id() -> str:
    try:
        r = subprocess.run(["jj", "log", "-r", "@", "--no-graph", "-T", "change_id.short(8)"], cwd=REPO, capture_output=True, text=True, timeout=10)
        return r.stdout.strip() or "unknown"
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"


def write_page(m: dict, pics: list[dict], info: dict) -> tuple[dict, list[str]]:
    status = compare(pics)
    for key in info.get("motion", []):
        if key in status and os.path.exists(os.path.join(OUT, "motion", key + ".png")):
            status[key]["moves"] = True
    info["orphans"] = orphans(pics)
    qs = load_questions()
    shutil.rmtree(os.path.join(OUT, "questions"), ignore_errors=True)
    open(os.path.join(OUT, "index.html"), "w").write(page(m, pics, status, info, qs))
    json.dump({"info": info, "status": status}, open(os.path.join(OUT, "run.json"), "w"), indent=1)
    for gap in question_gaps(qs, status):
        print(f"gallery: QUESTION {gap}: {os.path.relpath(QUESTIONS, REPO)}", file=sys.stderr)
    for gap in note_gaps(m, load_notes()):
        print(f"gallery: NOTE {gap}: {os.path.relpath(NOTES, REPO)}", file=sys.stderr)
    return status, info["orphans"]


PUBLISHED = "published.json"  # what marks a directory as a copy this tool may replace
PARTS = ("shots", "diff", "golden", "motion", "questions")


def publish_dir(dest: str) -> str:
    """The directory --publish names, refused before any work when the copy would delete
    something this tool did not put there."""
    dest = os.path.abspath(os.path.expanduser(dest))
    if os.path.lexists(dest) and not os.path.isdir(dest):
        raise Fail(f"--publish {dest}: not a directory")
    if os.path.isdir(dest) and os.listdir(dest) and not os.path.exists(os.path.join(dest, PUBLISHED)):
        raise Fail(f"--publish {dest}: not empty and not an earlier copy (no {PUBLISHED}); it would be overwritten")
    return dest


def publish(dest: str, info: dict) -> int:
    """Copy the page and the pictures it shows to `dest`, a directory a web server serves.

    Each picture's address in the copy carries a hash of its bytes (`?v=`): a server that lets
    a browser keep an image for a day (read: station's `cacheControl` in
    ~/hearth/design/server/serve.ts, max-age=86400 for png) would otherwise show yesterday's
    picture after a change, the one thing this page must not do. The new tree is built in a
    dot directory inside `dest` and renamed into place, so a reader never sees half a copy.
    """
    dest = publish_dir(dest)
    page = open(os.path.join(OUT, "index.html")).read()
    used: list[tuple[str, str]] = []

    def stamp(mt: re.Match) -> str:
        part, name = mt.group(1), html.unescape(mt.group(2))
        digest = hashlib.sha256(open(os.path.join(OUT, part, name), "rb").read()).hexdigest()[:10]
        used.append((part, name))
        return f'src="{part}/{mt.group(2)}?v={digest}"'

    page = re.sub(r'src="(shots|diff|golden|motion|questions)/([^"?]+\.png)"', stamp, page)
    nxt, old = os.path.join(dest, ".next"), os.path.join(dest, ".old")
    for d in (nxt, old):
        shutil.rmtree(d, ignore_errors=True)
    for part in PARTS:
        os.makedirs(os.path.join(nxt, part))
    for part, name in used:
        shutil.copyfile(os.path.join(OUT, part, name), os.path.join(nxt, part, name))
    open(os.path.join(nxt, "index.html"), "w").write(page)
    json.dump({"what": "vellum gallery, a copy made by tools/gallery --publish", "when": info["when"], "change": info["change"], "pictures": len(used)}, open(os.path.join(nxt, PUBLISHED), "w"), indent=1)
    os.makedirs(old)
    for name in (*PARTS, "index.html", PUBLISHED):
        if os.path.lexists(os.path.join(dest, name)):
            os.rename(os.path.join(dest, name), os.path.join(old, name))
        os.rename(os.path.join(nxt, name), os.path.join(dest, name))
    for d in (nxt, old):
        shutil.rmtree(d)
    print(f"gallery: published {len(used)} pictures and the page to {dest}/")
    return len(used)


def summary(pics: list[dict], status: dict, gone: list[str]) -> str:
    n = lambda s: sum(1 for p in pics if status[p["key"]]["status"] == s)
    return f"{len(pics)} pictures: {n('matches')} match, {n('changed')} changed, {n('new')} new" + (f", {len(gone)} goldens no entry draws" if gone else "")


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(prog="tools/gallery", formatter_class=argparse.RawDescriptionHelpFormatter, description=__doc__.split("\n\n", 2)[2])
    ap.add_argument("--check", action="store_true", help="exit 3 when an approved picture changed or a golden is no longer drawn")
    ap.add_argument("--bless", nargs="+", metavar="NAME", help="approve pictures of the last run (no new shots): copy them to tests/shot/gallery/")
    ap.add_argument("--prune", action="store_true", help="delete the goldens no entry draws any more")
    ap.add_argument("--publish", metavar="DIR", help="copy the page and its pictures to DIR, a directory a web server serves (replaces an earlier copy)")
    ap.add_argument("--page", action="store_true", help="write the page again from the last run, without shooting (after editing the questions or the notes)")
    ap.add_argument("--list", metavar="STATUS", choices=("new", "changed", "look", "flagged", "matches", "all"), help="print the last run's pictures in that state, one name a line: new, changed, look (new and changed: what a reviewer reads), flagged, matches, all")
    ap.add_argument("--sheets", action="store_true", help="with --list: print the contact sheets holding those pictures (one image a component and state, its widths stacked)")
    ap.add_argument("--questions", action="store_true", help="check tools/gallery_questions.toml and list its questions; shoots nothing")
    ap.add_argument("--keep", nargs="+", metavar=("Qn.x", "NAME"), help="store pictures of the last run in tests/shot/questions/ as what option x of question Qn looks like")
    ap.add_argument("--no-motion", action="store_true", help="skip the extra shots that find and animate the pictures that move (--check alone skips them too)")
    ap.add_argument("--no-build", action="store_true", help="use the gallery example as built")
    ap.add_argument("--jobs", type=int, default=6, metavar="N", help="shots side by side (default 6; each is a headless compositor and a Ghostty)")
    ap.add_argument("--scale", type=int, default=2, choices=(1, 2), help="output scale of the shots (default 2, twice the pixels a cell; goldens are only valid at one scale)")
    a = ap.parse_args(argv)
    if a.questions:
        print_questions(load_questions())
        return 0
    if a.publish:
        publish_dir(a.publish)
    os.makedirs(OUT, exist_ok=True)
    mpath, rpath = os.path.join(OUT, "manifest.json"), os.path.join(OUT, "run.json")

    if a.bless or a.prune or a.page or a.list or a.keep:
        if not (os.path.exists(mpath) and os.path.exists(rpath)):
            raise Fail("no last run to work from: run tools/gallery first")
        m, last = json.load(open(mpath)), json.load(open(rpath))
        pics = pictures(m)
        if a.list:
            # only names on stdout, so the output is a reviewer's reading list as it stands
            print("\n".join(listed(a.list, a.sheets, pics, last["status"])))
            return 0
        if a.keep:
            if len(a.keep) < 2:
                raise Fail("--keep: name the option and at least one picture, such as --keep Q7.b 'parts.pill--default*'")
            keep_option(a.keep[0], a.keep[1:], pics, last["status"])
        if a.bless:
            os.makedirs(GOLD, exist_ok=True)
            chosen = select(pics, a.bless, last["status"])
            for p in chosen:
                shutil.copyfile(os.path.join(OUT, "shots", p["key"] + ".png"), os.path.join(GOLD, p["key"] + ".png"))
            print(f"gallery: blessed {len(chosen)} picture{'s' if len(chosen) != 1 else ''} into {os.path.relpath(GOLD, REPO)}/")
        if a.prune:
            gone = orphans(pics)
            for g in gone:
                os.remove(os.path.join(GOLD, g))
            print(f"gallery: pruned {len(gone)} golden{'s' if len(gone) != 1 else ''}")
        status, gone = write_page(m, pics, last["info"])
        print(f"gallery: {summary(pics, status, gone)}")
        if a.publish:
            publish(a.publish, last["info"])
        return 0

    load_questions()  # a mistake in the questions file fails here, not after 40 s of shots
    lock = take_lock()  # held until the process ends; nothing above shoots
    t0 = time.monotonic()
    if not a.no_build:
        run(["cargo", "build", "-p", "vellum", "--example", "gallery"], "the build of the gallery example")
        run(["cargo", "build", "-p", "margin"], "the build of margin, which draws the boards")
        run(["cargo", "build", "-p", "margin-burndown"], "the build of margin-burndown, which draws the boards of KIND_BOARDS")
    t_build = time.monotonic()
    m = json.loads(run([os.path.join(REPO, "target", "debug", "examples", "gallery"), "--manifest"], "gallery --manifest").stdout)
    m["entries"] += board_entries()  # the example knows nothing of margin: its boards join here
    open(mpath, "w").write(json.dumps(m, ensure_ascii=False))
    pics = pictures(m)
    times = shoot(m, pics, max(1, a.jobs), a.scale)
    t_shot = time.monotonic()
    # the gate asks only whether an approved still changed: it skips the motion unless it publishes
    motion, n_motion = ([], 0) if a.no_motion or (a.check and not a.publish) else shoot_motion(m, pics, max(1, a.jobs), a.scale)
    t_motion = time.monotonic()
    info = {"when": time.strftime("%Y-%m-%d %H:%M"), "change": change_id(), "seconds": 0.0, "scale": a.scale, "motion": motion}
    info["seconds"] = time.monotonic() - t0
    status, gone = write_page(m, pics, info)
    write_sheets(m, pics)
    now = time.monotonic()
    print(f"gallery: {summary(pics, status, gone)}")
    print(f"gallery: {os.path.join(OUT, 'index.html')}")
    print(f"gallery: {now - t0:.1f}s (build {t_build - t0:.1f}, {len(times)} shots {t_shot - t_build:.1f} with {a.jobs} side by side, the slowest {max(t for _, t in times):.1f}; motion {t_motion - t_shot:.1f} for {len(motion)} moving pictures in {n_motion} shots; compare and page {now - t_motion:.1f})")
    bad = [p["key"] for p in pics if status[p["key"]]["status"] == "changed"]
    if bad:
        for k in bad[:20]:
            print(f"gallery: CHANGED {k}: target/gallery/diff/{k}.png", file=sys.stderr)
        if len(bad) > 20:
            print(f"gallery: ... and {len(bad) - 20} more, all on the page", file=sys.stderr)
    for g in gone:
        print(f"gallery: NO LONGER DRAWN {g}: tools/gallery --prune", file=sys.stderr)
    if a.publish:
        publish(a.publish, info)
    return EXIT_DIFFERS if a.check and (bad or gone) else 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Fail as e:
        print(f"gallery: FAILED: {e}", file=sys.stderr)
        sys.exit(EXIT_FAIL)
