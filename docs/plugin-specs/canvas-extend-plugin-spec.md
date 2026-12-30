# Spec: Canvas Extend plugin

*A plugin for ProCraft that grows the canvas outward — like Krita's Image ▸ Increase Canvas Size — with the artwork anchored where you choose.*

Status: draft · Target: ProCraft plugin API version 2 (`api: 1`, `minAppVersion: 0.0.8`) · Host: GitHub, installed via Install from URL.

---

## 1. What it does

The app resizes the canvas through **Crop & Resize** (Actions › Canvas › Crop and Resize): a frame you drag over the picture. The frame may grow **past the canvas's edges** — the area beyond shows the background's colour, the canvas as it would grow (crates/core/src/crop_edit.rs, header). This plugin drives that same machinery programmatically, so the canvas can be made bigger without dragging:

- **Grow in a direction**: make the canvas N pixels wider on the left / right / taller on the top / bottom, keeping the artwork where it is (Krita-style edge growth).
- **Grow around**: make the canvas N pixels bigger on every side, keeping the artwork in the middle.
- **Grow to a size**: set the canvas to an exact width × height, with the artwork anchored (middle, or a corner/edge of your choosing).

The new area starts empty (transparent), or in the background colour if the person asks.

## 2. How it works

### 2.1 The mechanism (verified against the app's source)

The app's Crop & Resize is a public API on `CanvasSession`:

- `crop_begin()` — enter Crop & Resize (crates/core/src/crop_edit.rs:631)
- `crop_set_size(width, height)`, `crop_set_dpi`, `crop_set_aspect_locked`, `crop_set_resample`, `crop_set_snapping` (crop_edit.rs:792-855)
- `crop_end(keep: bool) -> bool` — with `keep: true`, applies the frame as the new canvas; one step of undo takes it back (crop_edit.rs:871)

These are ordinary `CanvasSession` methods, and the app exposes **every** such method to plugins through the generated `app.canvas.<method>` API (crates/core/build_app_api.rs reads the source as the core is built; only window/screen/interface methods are left out — `LEFT_OUT` in build_app_api.rs:20 lists exactly what isn't there, and no `crop_*` name is in it). Each `app.canvas.*` call is one step of the artwork's history like any change a plugin makes (docs/plugins/v2.md).

**The frame's rectangle relative to the canvas is the whole trick.** Cropping to a rect that lies partly or wholly *outside* the current canvas is how the app itself grows the canvas: the crop result is the frame's rect, and whatever it held beyond the old canvas becomes new canvas. Growing "100 px to the left" is simply a frame of `[ -100, 0, width + 100, height ]`.

### 2.2 The tier caveat — read this before you depend on it

`app.canvas.*` is the **generated** tier: "may change with the app" (crates/core/src/app_api.rs, `TIER`). The hand-written v2 methods (the tables in docs/plugins/v2.md) are only ever added to, but a generated method may be renamed or retyped in a future release. Mitigations, built into this plugin:

1. At start, call `app.api` and cache the method list. If any `app.canvas.crop_*` name this spec relies on is missing or has changed arguments, the plugin tells the person once ("This app version moved Crop & Resize; update the plugin") and does nothing rather than half-work.
2. Check `minAppVersion` in the manifest against the app you test on, and re-test on each app update.
3. Keep the crop-driving code in one module, so retargeting renamed methods is a small change.

This is the honest cost of using the generated tier, and it is why the whole feature is in one plugin rather than spread through a larger one.

## 3. UX

### 3.1 The commands

Registered at start (`commands::register`), shown as menu items in the Layers place of the menu:

| Command | Label | What it does |
|---|---|---|
| `extend.left` | Extend canvas left | Canvas grows by the amount to the left; artwork stays put |
| `extend.right` | Extend canvas right | Same, to the right |
| `extend.top` | Extend canvas top | Same, upward |
| `extend.bottom` | Extend canvas bottom | Same, downward |
| `extend.around` | Extend canvas around | Grows on all four sides by the amount; artwork keeps its centre |
| `extend.to-size` | Extend canvas to size… | Asks width and height in a panel; artwork anchored per the setting below |

Amounts come from the plugin's settings (see 3.2), not from arguments — so the same command works identically from the menu, a pen button, a key or the QuickMenu.

### 3.2 The settings (on the plugin's card)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `amount` | slider (1–2000) | 200 | How far each command grows the canvas, in canvas pixels |
| `fill` | choice | Transparent | What the new area starts as: **Transparent** or **Background colour** |
| `anchor` | choice (for "to size") | Middle | Where the artwork sits when growing to an exact size: Middle, Top left, Top, Top right, Left, Right, Bottom left, Bottom, Bottom right |
| `ask` | switch | Off | On: every command first shows a panel with the numbers it is about to use and a Do it button (safer while you learn the amounts) |

The plugin needs exactly one control in the manifest per feature (`hooks` naming what wakes it — here, nothing is event-driven, so the features list no hooks and are always on while the plugin is on):

```json
"controls": [
  { "key": "extend", "type": "feature", "label": "Extend the canvas",
    "description": "Commands that grow the canvas: left, right, top, bottom, around, and to an exact size." },
  { "key": "amount", "type": "slider", "label": "Grow by (pixels)", "min": 1, "max": 2000, "value": 200 },
  { "key": "fill", "type": "choice", "label": "New area is", "choices": ["Transparent", "Background colour"], "value": 0 },
  { "key": "anchor", "type": "choice", "label": "Anchor when growing to a size", "choices": ["Middle", "Top left", "Top", "Top right", "Left", "Right", "Bottom left", "Bottom", "Bottom right"], "value": 0 },
  { "key": "ask", "type": "switch", "label": "Ask before growing", "value": false }
]
```

### 3.3 The "to size" panel

`ui::draw_panel` (or a panel of rows — rows are simpler and enough: two number rows for width and height, and a Done button). On confirm, compute the frame from the anchor (see 4.2) and grow. Keep the panel's own `canvas_size()` readout so the person sees the current size next to the asked one.

## 4. Behaviour, in full

### 4.1 The core sequence (one command)

```
1. app.api          → the app.canvas.crop_* methods are there (else: notice, stop)
2. app.canvas.canvas_size() → (cw, ch)            [current canvas]
3. frame = rect_for(command, amount, cw, ch)      [see 4.2; may lie partly outside the canvas]
4. app.canvas.crop_begin {}
5. app.canvas.crop_set_size { width: frame.w, height: frame.h }   [resample stays as the app leaves it: false]
   (and the rect/anchor setting as the crop frame's position, per the app's crop state)
6. app.canvas.crop_end { keep: true }
7. crop_end's answer: false → it couldn't be cropped (take_failure) → say so, no crash, no half-state
```

Everything the app does between `crop_begin` and `crop_end` is its own Crop & Resize state machine; the plugin changes nothing it doesn't set. `crop_end(keep: true)` fits the view afterwards (the app does that itself). **One command is one undoable step**: `edit.undo` takes the whole growth back at once.

### 4.2 The frame for each command

Canvas is `cw × ch`, amount `n`, and the frame is given in canvas pixels *before* the crop (negative origins are the point: the frame reaches outside):

| Command | Frame rect `[left, top, width, height]` |
|---|---|
| left | `[-n, 0, cw + n, ch]` |
| right | `[0, 0, cw + n, ch]` |
| top | `[0, -n, cw, ch + n]` |
| bottom | `[0, 0, cw, ch + n]` |
| around | `[-n, -n, cw + 2n, ch + 2n]` |
| to size (anchor A) | the rect of size `W × H` placed so the old canvas sits at A inside it (Middle: `[-(W-cw)/2, -(H-ch)/2, W, H]`; Top left: `[0, 0, W, H]`; and so on for the nine) |

Rules on top of the table:

- Only grow, never shrink: if the frame's width/height is less than the canvas's, the command refuses with a notice ("Extend grows the canvas; use Crop and Resize to make it smaller") rather than surprising the person with a crop.
- Rounds to whole pixels (the app itself rounds unturned, unresampled crops to whole pixels; crop_edit.rs:877-880).
- A frame larger than the app's canvas limits is refused by the app itself (`too_big`); surface its message.

### 4.3 What the new area is

The app's crop fills the frame area beyond the old canvas with the **background's colour** as it shows in Crop & Resize (crop_edit.rs:7-11). Two behaviours:

- **Transparent** (default): ask the app for the background to be transparent for the crop, then restore what it was — *or*, simpler and honest for v0.1: state in the README that the new area is the background colour, and make the `fill` setting choose between the artwork's background colour and white. Driving the transparency switch of the crop state is a v0.2 goal, kept out of v0.1 until tested.
- The `fill` setting is therefore about colour, not alpha, in v0.1.

### 4.4 Edge cases

- **No document open**: `no_document` — say so, do nothing.
- **Crop & Resize already open** (the person is mid-drag): the plugin does not touch the frame; it notices `crop_shown()` is in use (or the `refused` answer) and says "Finish Crop and Resize first".
- **Locked layers / hidden layers**: growing the canvas moves all layers with the art, as the app's own crop does; locked layers are moved but not edited, which the crop machinery already handles.
- **Animation**: the canvas size is the artwork's; every frame shares it. The crop applies once, to the artwork.
- **The 3D scene / Reference windows**: pictures round the canvas move with a crop and resize of the canvas, as the app does for its own crop ("A crop, a resize and a flip of the canvas move them with the art", docs/plugins/v2.md).
- **Nothing to do** (`amount` 0 after rounding): refuse quietly.

## 5. Code layout

Start from `sdk/template/`:

```
canvas-extend/
├── manifest.json
├── Cargo.toml
└── src/
    ├── lib.rs        # Plugin impl: register commands, answer them, the panel
    ├── crop.rs       # the one module that drives app.canvas.crop_* (the tier-caveat firewall)
    └── rect.rs       # the frame table, pure and unit-tested
```

`rect.rs` is pure Rust over numbers — the whole growth maths is testable without the app:

- each command's frame from (cw, ch, n, anchor);
- only-grow refusals;
- whole-pixel rounding;
- the nine anchors of "to size".

## 6. Testing

1. Unit tests over `rect.rs` (above).
2. `commands.list` on a live app shows the five commands with your labels; run each from the menu, a key and the QuickMenu.
3. Manual pass on the desktop and on Android:
   - grow each direction by 100 on a 1000×1000 with art in each corner: the art doesn't move, the canvas grows the right way, one undo takes it back whole;
   - "around" keeps the centre; "to size" honours all nine anchors;
   - grow past the app's canvas limit → the app's `too_big` message, shown as the plugin's notice;
   - with Crop & Resize already open → "Finish Crop and Resize first";
   - with no document → "no document" notice;
   - painting straight after growing paints on the new area at once.
4. Re-test after every app update before publishing a release (the generated-tier rule).

## 7. Building, hosting on GitHub, installing via URL

### Build

```sh
rustup target add wasm32-unknown-unknown
python tools/pack_plugin_v2.py canvas-extend --out dist
```

### Host

1. Public repository `yourname/procraft-canvas-extend`; `repo` in the manifest says the same.
2. Attach the packed `.procraft-plugin` to a GitHub Release; the README is the plugin's page.
3. Bump `version` on every change; re-test on the current app before each release.

### Install (the person's side, in ProCraft)

1. Actions › Plugins, turn **Restricted mode** off.
2. **Browse › Install from URL**: `yourname/procraft-canvas-extend`.
3. The import screen says **(not on the plugin list)** — expected.
4. It installs **off**: flip the switch; the commands are then in the Layers place of the menu.

### Updates

Installed from a repository, the plugin gets its updates from it: cut a new GitHub Release and the Plugins page offers it when the person checks. (A plugin installed from a plain file URL gets no update tracking — always install from the repository form.)

## 8. Limits to remember

- The generated `app.canvas.crop_*` tier may change with the app (§2.2): this plugin's one job on every new release is to re-check `app.api` and re-test.
- The plugin grows; it does not crop smaller (that stays the app's own tool, deliberately).
- v0.1's new area is a colour, not transparency (§4.3); transparency is the v0.2 goal.
