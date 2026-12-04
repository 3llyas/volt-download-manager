# Weft — brand

## Name and idea

**Weft** is the weaving word for the thread drawn across the warp to turn many loose threads into
one cloth. A Weft download is the same picture: the file is split into segments, each connection
(IDM calls them threads) fetches its own band side by side, and the bands are woven back into one
file. The progress window draws it literally: every segment sits where it lives in the file,
filled in its connection's colour.

Up to 0.2.0 the app was called Strata. That name belongs to another of the author's apps, so it was
renamed in 0.3.0. Weft copies a Strata install's downloads, settings and video helpers on first
start, and picks up `.strata-part` files left by unfinished downloads.

- **Name:** Weft (always capitalised, never "WEFT" or "weft DM")
- **Descriptor:** Weft Download Manager
- **Line:** *Many threads, one file.*
- **Voice:** plain, practical and short. Say what happened and what to do next ("Access denied
  (403) — the link may have expired"). No exclamation marks and no marketing words in the UI.

## Logo

`assets/logo-mark.svg` is an indigo tile with three white warp bars (the connections) and one
coral weft thread woven through them, over, under, over. Below them a white arrowhead points down:
many threads, leaving as one download.

| Asset | Use |
|---|---|
| `assets/logo-mark.svg` / `icon.png` | App icon, title bar, About dialog |
| `assets/logo-wordmark.svg` | Mark + "Weft" wordmark (inherits text colour) |
| `assets/tray.png` | Windows/Linux tray (32 px) |
| `assets/trayTemplate*.png` | macOS menu-bar template (black, OS tints it) |
| `extension/icons/*` | Browser extension 16/48/128 |

Rules: keep at least ¼ of the tile's width as clear space around it. Don't add gradients,
shadows or outlines, don't recolour the bars, and use nothing smaller than 16 px.

## Colour

Colour carries meaning; the surfaces stay neutral, as in a classic Windows tool.

| Token | Light | Dark | Meaning |
|---|---|---|---|
| Weft Indigo `--accent` | `#4A3FD4` | `#8B86FF` | Brand, selection, active progress |
| Weft Coral (logo only) | `#FF7A59` | `#FF7A59` | The weft thread in the mark. Never used for state in the UI |
| Flow Green `--ok` | `#138A4C` | `#3CCB7F` | Complete, resume supported, arrowhead |
| Amber `--warn` | `#C27400` | `#F0A030` | Stopped / paused / queued |
| Signal Red `--danger` | `#D1242F` | `#FF6B6B` | Errors, delete |
| Chrome `--chrome` | `#F0F0F0` | `#202020` | Title, menu, toolbar, status bar |
| Panel `--panel` | `#FFFFFF` | `#191919` | Tree and list |
| Line `--line` | `#D6D6D6` | `#3A3A3A` | Hard 1 px edges |

**Toolbar action hues.** Each big toolbar button keeps one colour, so muscle memory works by
colour as well as position: Add (green), Resume (blue), Stop (amber), Stop All and Delete
(red-orange), Delete Completed (grey), Options (violet), Scheduler (rose), Queue (cyan) and Speed
Limiter (teal).

**File types:** General grey · Compressed gold · Documents blue · Music pink · Programs violet ·
Video red · Images green.

**Connection ramp** (segments in the progress window): eight indigo, cyan, green and violet steps
that are easy to tell apart side by side.

## Type

- UI: **Segoe UI** at 12 px (Windows' own 9 pt), falling back to the system font on macOS and Linux.
- Paths and URLs in inputs: **Cascadia Mono** / Consolas.
- Numbers are always tabular, so sizes and speeds don't jitter while they update.

## Shape and density

- 1 px hard borders, 0–3 px radii. No cards, no soft drop shadows; only menus and dialogs float.
- Default row height is 24 px (Compact). *Comfortable* (30 px) is in View › Row density.
- Icons are 1.5 px line glyphs: 30 px in the toolbar, 16 px in lists and menus.

## Layout (kept from IDM / MDM on purpose)

```
┌ Title row ─────────────────────────────────────────── [search] ─ □ ✕ ┐
│ Tasks  File  Downloads  View  Help                                  │
│ [Add URL][Resume][Stop][Stop All]│[Delete][Delete Completed]│[Options]│
│ [Scheduler][Start Queue][Stop Queue]                [Speed Limiter] │
├ Categories ✕ ┬─ File Name ▽ │ Q │ Size ▽ │ Status ▽ │ Time left ▽ … ┤
│ ▾ All Downl… │                                                      │
│   ├ Compre…  │                                                      │
│ ▸ Unfinished │                                                      │
│ ▸ Finished   │                                                      │
│ ▾ Queues     │                                                      │
├──────────────┴──────────────────────────────────────────────────────┤
│ 10 downloads │ ↓ 20.9 MB/s · 2 active      Queue │ Scheduler │ Limit│
└─────────────────────────────────────────────────────────────────────┘
```

What Weft adds without moving anything:

- A progress bar inside the Status cell, so you don't need to open a window to see progress.
- Hover actions on each row (resume/stop, show in folder).
- Funnel filters on the Status and File Name columns. Click a column title to sort; a third
  click returns to newest-first.
- A search box in the title row (Ctrl+F).
- Paste a link anywhere (Ctrl+V) or drop links on the list. Several links open the batch dialog.
- Speed Limiter on the toolbar: click to toggle, right-click for presets.
- A status bar that shows total speed, queue state and the scheduler time, and toggles them.
- A real dark theme, and both row densities.
- A progress window in IDM's layout (Download status / Speed Limiter / Options on completion)
  that shrinks to a compact completion window with Open / Open folder / Close.
