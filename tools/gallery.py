"""gallery: every vellum component as a picture, and the page a reviewer scrolls.

Run through the launcher: `tools/gallery [flags]`.

    tools/gallery                     shoot, compare with the goldens, write target/gallery/index.html
    tools/gallery --check             the same; exit 3 when an approved picture changed (the gate)
    tools/gallery --bless NAME...     approve pictures of the last run: copy them to the goldens
    tools/gallery --bless all         approve every new and changed picture of the last run
    tools/gallery --prune             delete goldens that no entry draws any more
    tools/gallery --publish DIR       after any of the above, copy the page and its pictures to DIR

What it does: builds the `gallery` example (crates/vellum/examples/gallery.rs, the list of
what is shown), asks it for its manifest, shoots each of its pages with tools/shot in the real
Ghostty (and the Zellij subset under the real Zellij), lets tools/shot cut one PNG a picture,
compares each with its golden in tests/shot/gallery/, and writes one static HTML page.

A picture that moves (a spinner, a token's flash, a flowing or pulsing ring) also gets an
animation: the run shoots every page once more a moment later, and the pages where a picture
changed 14 more times, then joins each moving picture's frames into `motion/NAME.png` (an
animated PNG, shown beside the still). Why: a still of a flash at 60% cannot say whether the
flash reads as an acknowledgement. The golden stays the still at `now`; --check and
--no-motion skip the extra shots.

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
HEADER = "vellum gallery · page"  # the first words of a page's title row (gallery.rs draw_page)
EXIT_FAIL, EXIT_USAGE, EXIT_DIFFERS = 1, 2, 3
# Motion: the pages are shot again MOTION_FRAMES - 1 times, MOTION_STEP seconds apart
# (`gallery --at`), and a picture that differs from its still becomes an animation beside it.
# 16 frames of 0.15 s are 2.4 s: longer than a token's flash and rest (1.6 s) and a pulse's
# breath (2 s), and a spinner's and a flowing ring's travel show in a fraction of that.
MOTION_STEP, MOTION_FRAMES = 0.15, 16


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
        futures = {pool.submit(shoot_page, m, pics, host, page, scale): (host, page) for host, page in work}
        for f in concurrent.futures.as_completed(futures):
            host, page = futures[f]
            times.append((f"{host} {page + 1}", f.result()))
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
.court { background:var(--chrome); border-radius:12px; padding:20px 24px; }
.court p { margin:0 0 12px; font-size:18px; color:var(--text); max-width:70ch; }
.readouts { display:flex; flex-wrap:wrap; gap:8px 40px; margin:0 0 4px; }
.readouts div { display:flex; flex-direction:column; }
.readouts b { font-size:34px; line-height:1.1; font-weight:650; color:var(--text); }
.readouts span { font-size:14px; color:var(--text-3); }
.readouts .is-changed.some b { color:var(--broken-word); } .readouts .is-new.some b { color:var(--attn); }
.readouts .none b { color:var(--faint); }
.problems { list-style:none; margin:14px 0 0; padding:0; }
.problems a { display:grid; grid-template-columns:9.5em 1fr; gap:0 12px; padding:5px 8px; margin:0 -8px; border-radius:8px; text-decoration:none; }
.problems a:hover, .problems a:focus-visible { background:var(--hover); }
.problems .what { color:var(--text-3); } .problems code { color:var(--text); font-size:14px; }
.show { margin:22px 0 0; display:flex; flex-wrap:wrap; gap:6px; align-items:center; font-size:14px; color:var(--text-3); }
.show label { position:relative; padding:5px 12px; border-radius:8px; background:var(--raised); cursor:pointer; }
.show input { position:absolute; inset:0; width:100%; height:100%; margin:0; opacity:0; cursor:pointer; }
.show label:hover { background:var(--hover); }
.show label:has(input:checked) { background:var(--divider); color:var(--text); }
.show label:has(input:focus-visible) { outline:2px solid #F0CF4C; outline-offset:2px; }
body:has(#show-look:checked) .entry.is-quiet, body:has(#show-look:checked) .component:not(:has(.entry:not(.is-quiet))),
body:has(#show-changed:checked) .entry:not(.is-changed), body:has(#show-changed:checked) .component:not(:has(.entry.is-changed)),
body:has(#show-look:checked) section:not(:has(.entry:not(.is-quiet))), body:has(#show-changed:checked) section:not(:has(.entry.is-changed)) { display:none; }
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
@media (max-width:700px) { summary { padding-block:13px; } .show label { padding:12px 14px; } }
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
MARKS = {"matches": "matches its golden", "new": "● new, not approved", "changed": "▲ changed"}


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


def page(m: dict, pics: list[dict], status: dict, info: dict) -> str:
    e = html.escape
    scale = info["scale"]
    count = lambda s: sum(1 for p in pics if status[p["key"]]["status"] == s)
    flagged = [p for p in pics if p["host"] == "ghostty" and flags(p["picture"])]
    components = sorted({en["name"] for en in m["entries"]})
    n_zj = sum(1 for p in pics if p["host"] == "zellij")
    gone = info["orphans"]

    about, why = load_notes()
    by_entry: dict[int, list[dict]] = {}
    for p in pics:
        by_entry.setdefault(id(p["entry"]), []).append(p)

    def entry_class(en: dict) -> str:
        mine = by_entry[id(en)]
        st = {status[p["key"]]["status"] for p in mine}
        cls = ["entry"]
        if "changed" in st:
            cls.append("is-changed")
        if "new" in st:
            cls.append("is-new")
        if any(flags(p["picture"]) for p in mine):
            cls.append("is-flagged")
        if len(cls) == 1:
            cls.append("is-quiet")
        return " ".join(cls)

    anchor = lambda en: f"{en['name'].replace('::', '.')}--{en['state']}"
    out = [f"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>vellum gallery</title><style>{CSS}</style>"]
    out.append("<h1>vellum gallery</h1>")
    out.append(
        f"<p class=lede>Every public component of vellum as Ghostty draws it, at three widths and in its notable states, at now = {m['now']}. "
        f"Shot {e(info['when'])} from change <code>{e(info['change'])}</code>, in {info['seconds']:.0f} s.</p>"
    )
    # the court: what needs a look, first
    changed, new = count("changed"), count("new")
    if changed:
        say = f"{changed} approved picture{'s' if changed > 1 else ''} changed. Look at each diff, then bless the ones you meant."
    elif new:
        say = f"Nothing approved has changed. {new} picture{'s are' if new > 1 else ' is'} waiting for a first look."
    else:
        say = "Every picture matches the one you approved."
    out.append(f"<div class=court><p>{say}</p><div class=readouts>")
    some = lambda n: "some" if n else "none"
    out.append(f'<div class="is-changed {some(changed)}"><b>{changed}</b><span>changed</span></div><div class="is-new {some(new)}"><b>{new}</b><span>new, not approved</span></div>')
    out.append(f'<div class="{some(count("matches"))}"><b>{count("matches")}</b><span>match their golden</span></div><div class="{some(len(flagged))}"><b>{len(flagged)}</b><span>flagged by the stage</span></div></div>')
    rows = []
    for en in m["entries"]:
        mine = by_entry[id(en)]
        st = [status[p["key"]]["status"] for p in mine]
        shown = [p["picture"] for p in mine if p["host"] == "ghostty"]
        bare, spill = max(p["bare"] for p in shown), max(p["spill"] for p in shown)
        fl = ([f"up to {bare} owned cells unpainted"] if bare else []) + ([f"up to {spill} cells painted outside the clip"] if spill else []) + sorted({n for p in shown for n in p["notes"]})
        if "changed" in st:
            rows.append((0, "▲ changed", en, f"{st.count('changed')} of {len(st)} pictures"))
        elif fl:
            rows.append((1, "◆ flagged", en, "; ".join(fl)))
    if rows or gone:
        out.append("<ul class=problems>")
        for _, what, en, why in sorted(rows, key=lambda r: r[0]):
            out.append(f'<li><a href="#{e(anchor(en))}"><span class=what>{what}</span><span><code>{e(en["name"])}</code> {e(en["state"])}: {e(why)}</span></a></li>')
        if gone:
            names = ", ".join(g[:-4] for g in gone[:3]) + (f" and {len(gone) - 3} more" if len(gone) > 3 else "")
            out.append(f"<li><a><span class=what>✕ no longer drawn</span><span>{len(gone)} golden{'s' if len(gone) > 1 else ''} no entry draws ({e(names)}). Delete with <code>tools/gallery --prune</code></span></a></li>")
        out.append("</ul>")
    out.append("</div>")
    out.append(
        "<div class=show><span>Show</span>"
        "<label><input type=radio name=show id=show-all checked>everything</label>"
        "<label><input type=radio name=show id=show-look>what needs a look</label>"
        "<label><input type=radio name=show id=show-changed>only changed</label></div>"
    )
    out.append(
        f"<p class=note>{len(components)} components, {len(m['entries'])} states, {len(pics) - n_zj} pictures in bare Ghostty and {n_zj} under Zellij. "
        "Each picture is a component drawn through a clip, on its ground, with one cell of darker mat around it. "
        + (f"{len(info['motion'])} pictures move, and show their motion under the still. " if info.get("motion") else "")
        + 
        "A magenta cell is one the component owns and did not paint; paint in the mat is a write outside the clip.</p>"
    )

    module = None
    last = None
    for en in m["entries"]:
        mod = en["name"].split("::")[0]
        if mod != module:
            out.append(("</div></section>" if module else "") + f"<section><h2>{e(mod)}</h2>")
            module, last = mod, None
        if en["name"] != last:
            out.append(("</div>" if last else "") + f'<div class=component><h3 id="{e(en["name"].replace("::", "."))}">{e(en["name"])}</h3>'
                + (f"<p class=about>{e(about[en['name']])}</p>" if en["name"] in about else ""))
            last = en["name"]
        mine = by_entry[id(en)]
        sts = {status[p["key"]]["status"] for p in mine}
        one = next(iter(sts)) if len(sts) == 1 else None
        head = f'<span class="mark {one}">{MARKS[one]}</span>' if one else ""
        out.append(f'<article class="{entry_class(en)}" id="{e(anchor(en))}"><header><span class=state>{e(en["state"])}</span>{head}</header>'
            + (f"<p class=why>{e(why[(en['name'], en['state'])])}</p>" if (en["name"], en["state"]) in why else "")
            + f'<code class=call>{e(en["call"])}</code>')
        for host in ("ghostty", "zellij"):
            figs = [p for p in mine if p["host"] == host]
            if not figs:
                continue
            if host == "zellij":
                out.append("<p class=host>The same three under Zellij</p>")
            out.append("<div class=widths>" + "".join(figure(p, status[p["key"]], scale, one is None) for p in figs) + "</div>")
        if any(status[p["key"]]["status"] != "matches" for p in mine):
            out.append(f"<p class=bless><details><summary>approve these</summary><code>tools/gallery --bless '{e(anchor(en))}*'</code></details></p>")
        out.append("</article>")
    out.append("</div></section>")
    out.append(
        "<footer>Made by <code>tools/gallery</code> from <code>crates/vellum/examples/gallery.rs</code>. "
        "Approve a look with <code>tools/gallery --bless NAME</code> (a picture, a glob, a component, or <code>all</code>); "
        "the golden is then what <code>tools/check --gallery</code> holds every later change to. "
        "Pictures are luna's headless Ghostty with the pinned fonts, not the terminal you type at.</footer>"
    )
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
    open(os.path.join(OUT, "index.html"), "w").write(page(m, pics, status, info))
    json.dump({"info": info, "status": status}, open(os.path.join(OUT, "run.json"), "w"), indent=1)
    for gap in note_gaps(m, load_notes()):
        print(f"gallery: NOTE {gap}: {os.path.relpath(NOTES, REPO)}", file=sys.stderr)
    return status, info["orphans"]


PUBLISHED = "published.json"  # what marks a directory as a copy this tool may replace
PARTS = ("shots", "diff", "golden", "motion")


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

    page = re.sub(r'src="(shots|diff|golden|motion)/([^"?]+\.png)"', stamp, page)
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
    ap.add_argument("--no-motion", action="store_true", help="skip the extra shots that find and animate the pictures that move (--check alone skips them too)")
    ap.add_argument("--no-build", action="store_true", help="use the gallery example as built")
    ap.add_argument("--jobs", type=int, default=6, metavar="N", help="shots side by side (default 6; each is a headless compositor and a Ghostty)")
    ap.add_argument("--scale", type=int, default=2, choices=(1, 2), help="output scale of the shots (default 2, twice the pixels a cell; goldens are only valid at one scale)")
    a = ap.parse_args(argv)
    if a.publish:
        publish_dir(a.publish)
    os.makedirs(OUT, exist_ok=True)
    mpath, rpath = os.path.join(OUT, "manifest.json"), os.path.join(OUT, "run.json")

    if a.bless or a.prune:
        if not (os.path.exists(mpath) and os.path.exists(rpath)):
            raise Fail("no last run to approve from: run tools/gallery, look at target/gallery/index.html, then --bless")
        m, last = json.load(open(mpath)), json.load(open(rpath))
        pics = pictures(m)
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

    lock = take_lock()  # held until the process ends; --bless and --prune above shoot nothing
    t0 = time.monotonic()
    if not a.no_build:
        run(["cargo", "build", "-p", "vellum", "--example", "gallery"], "the build of the gallery example")
    t_build = time.monotonic()
    m = json.loads(run([os.path.join(REPO, "target", "debug", "examples", "gallery"), "--manifest"], "gallery --manifest").stdout)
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
