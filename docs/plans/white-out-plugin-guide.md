# Guide: the `white-out` plugin

A standalone guide for building the plugin in **its own repo** (it does not need to live in
procraft; it builds against `sdk/template` and `sdk/procraft-plugin`). Write this as the new
repo's `docs/plan.md` (or its README's plan section).

## What it does

One tap prepares a white-out pass on a comic page:

1. Ensures a layer named `balloon-white-out` exists (creates it if not).
2. Selects that layer.
3. Sets the paint colour to white and the white-out brush, ready to paint.

## What it needs from the app

| Need | API | Status |
|---|---|---|
| Find/create layer | `layers.list`, `layers.add { name }` | shipped (step 1) |
| Select layer | `layers.select { id }` | shipped (step 1) |
| White colour | `colour.set { rgb }` | shipped (step 1) |
| Paint tool | `tool.set { tool }` | shipped (step 1) |
| Choose brush | `brushes.choose { brush }` (by key) | shipped (step 2) |
| Remember the brush | `brush.get`, `brushes.recent`, `events.subscribe`, `settings.get/set` | shipped (step 2) |
| Brush by **name** | `brushes.list` | shipped only after the app's core update |
| QuickMenu placement | `ui.quickmenu_item` | shipped only after the app's core update |
| Fallback placement | `ui.menu_item { place: "card"/"canvas" }` | shipped (step 1) |

Every call answers `{"error": {"code", ...}}`; `unknown_method` means the app build is older
than the method — the plugin must cope with each gap below.

## The plugin

`manifest.json`: id `io.github.artcraftandroid.white-out`, `"api": 1`, one feature control.

### Commands (registered at startup)

- `white-out:prepare` — the one-click flow.
- `white-out:pick-brush` — change the brush the flow uses.

### `prepare` (on its `command` message)

Run the steps in order; stop and `ui.notice` on the first real failure:

1. `layers.list` → find the layer whose `name` is the setting's layer name
   (default `balloon-white-out`; a `ui.settings` text-row-like setting kept with
   `settings.set` so other white-out layers work too).
2. None found: `layers.add { name }` → `{"id"}`. (It lands above the current layer, which
   is what a white-out pass wants.)
3. `layers.select { id }`.
4. `colour.set { rgb }` — the setting's colour, default `0xFFFFFF`.
5. `tool.set { tool: "paint" }` — a session left on erase or smudge would erase instead.
6. `brushes.choose { brush: key }` with the saved brush key (below).
7. `brushes.choose` says `not_found` (the library changed): `ui.notice` a short line asking
   to run `pick-brush` again, and still leave everything else set.

Notes: the plugin's own changes don't come back to it as events, so no loops; nothing to
undo — `layers.add` is an undoable app change, as if the person made it.

### The brush (pick and change it)

The brush is a plugin **setting** (`settings.get/set`), its key from `brush.get` when
picked. Keys hold while the library stays as it is; `prepare` re-asks only on `not_found`.

- **Picker that works on any step-2 app (no core update):** `pick-brush` tells the person
  to choose the brush in the app's library, then
  `events.subscribe { events: ["brush.change"] }`; the next `brush.change` → `brush.get` →
  save `settings.set { key: "brush", value: key }` and its name for the settings' label,
  then unsubscribe. Accept only while picking (the first `brush.change` after the command),
  so an ordinary brush change later isn't swallowed.
- **Picker once the app ships `brushes.list`:** `pick-brush` shows
  `ui.show_panel` with a brushes row —
  `{ "type": "brushes", "brushes": [keys from brushes.list] }` (shown by their sample
  strokes, a tap rings the chosen one). The tapped key is saved. Try `brushes.list` first;
  on `unknown_method` fall back to the `brush.change` way.
- **No fallback hard-coded key.** Do not ship a positional guess for Basics/Ringwood — a
  library change silently paints with the wrong brush. If no brush is saved yet when
  `prepare` runs, run the `brush.change`-based pick automatically instead.

### QuickMenu placement

- If `ui.quickmenu_item` answers `unknown_method` (older app): register the command anyway
  and add `ui.menu_item { place: "card" }` (its Plugins-page card) and
  `ui.menu_item { place: "canvas" }` (Actions › Canvas) rows for `prepare` and
  `pick-brush` — same one-tap, different place.
- Once it works: `ui.quickmenu_item { id: "prepare", label: "White-out",
  command: "io.github.artcraftandroid.white-out:prepare" }` (and one for `pick-brush`),
  and take the card/canvas rows back if wanted.

### Settings (its card, via `ui.settings`)

- `layer name` (text): the white-out layer's name, default `balloon-white-out`.
- `colour` (the `colour` row: hue/saturation/brightness sliders): the colour `prepare`
  sets, default white.
- the brush's name shown (kept by the plugin itself, changed only by `pick-brush`).

### Layout

```
manifest.json
src/lib.rs        // startup: commands.register, menu items or quickmenu items, settings
src/prepare.rs    // the prepare flow
src/brush.rs      // brush picking (both ways), the saved key
```

Build it as `sdk/template` is built (`cargo build --release`, the manifest beside it); test
with the app's plugin loading (a `debug`/development folder or by installing it).

## Tests

- Prepare on an artwork without the layer: layer created, named, selected, colour white,
  tool paint, brush chosen.
- Prepare twice: no second layer; the existing one is selected (whatever its place in the
  stack).
- No brush saved yet: the pick flow starts, not a wrong brush.
- A saved brush key that is gone (`not_found`): notice shown, the rest of the flow applied.
- Older app (`unknown_method`): card/canvas rows work, no crash, no half-set state.
- The layer name/colour settings are honoured on the next `prepare`.
