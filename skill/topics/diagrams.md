# diagrams: the house style for a diagram typed by hand: boxes, edges, arrowheads, width

No component draws a diagram yet. This is the style for any diagram you type by hand (in a fence
of a `margin doc`, in chat, in a commit message), so that every one reads the same way.

A map of code (crates, modules, what uses what) is not a diagram to type: use a `graph` block
(`margin help graphs`, "A graph block"), which draws it as a tree with counts at any width.

- **Prefer a tree, a numbered flow or a table** when the shape allows; draw boxes only when the
  thing has edges a list cannot show.
- **Fit the pane you write for.** A diagram wider than its pane wraps, and a wrapped diagram is
  unreadable; nothing else limits the width. A split pane is about 64 cells, so keep to that
  when you do not know the pane's width.
- **Boxes have rounded light corners** (`╭ ╮ ╰ ╯`, sides `│`, top and bottom `─`), with one space
  inside each side: `│ handler │`.
- **An edge leaves a box through a joint** in its border (`├` on a side, `┬` on the bottom), **and
  its head touches the target's border**: no gap between the arrowhead and the box it points at.
- **Labels**: above a horizontal edge, or breaking it (`── rows ──`); one space to the right of a
  vertical edge.
- **Arrowheads are the Nerd Font carets**: U+F0DA right, U+F0D9 left, U+F0D8 up, U+F0D7 down.
  Where no Nerd Font is present use `► ◄ ▲ ▼`.
- **Pad every line to the same width** with spaces. No tabs, no emoji.

A pipeline: three boxes, one label above its edge and one breaking it.

```text
           emit                                  
╭──────╮          ╭─────────╮           ╭───────╮
│ cron ├─────────│ handler ├── rows ──│ board │
╰──────╯          ╰─────────╯           ╰───────╯
```

A vertical stack: each label sits beside its edge.

```text
╭──────╮             
│ pane │             
╰──┬───╯             
   │ appends an event
                    
╭───────────╮        
│ event log │        
╰──┬────────╯        
   │ wakes           
                    
╭─────────╮          
│ handler │          
╰─────────╯          
```
