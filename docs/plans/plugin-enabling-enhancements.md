# Spec: Plugin enabling enhancements and other improvements

## CONTEXT
I have plugin requirements that needs update to main procraft app. Plugin is to white-out pass on a comic page in one tap:

1. Ensures a layer named `balloon-white-out` exists (creates it if not).
2. Selects that layer.
3. Sets the paint colour to white, ready to white out.

Status of what exists today (see `docs/plugins/v2.md`):

| Need | API | Status |
|---|---|---|
| Find/create layer | `layers.list`, `layers.add { name }` | shipped (step 1) |
| Select layer | `layers.select { id }` | shipped (step 1) |
| White colour | `colour.set { rgb: 0xFFFFFF }` | shipped (step 1) |
| Choose brush | `brushes.choose { brush }` (by key) | shipped (step 2) |
| Brush by **name** ("Basic Ringwood") | `brushes.list` | **later** — not built |
| QuickMenu button for a plugin command | `ui.quickmenu_item` | shipped on desktop; phone interfaces later |

The plugin can do everything the app exposes, but two gaps need core work for the ideal
experience. The plan therefore has a core part and a plugin part.

## Part 1 — Core changes for QuickMenu

Let a plugin add rows to the QuickMenu's picker (the button-hold list, `desktop/src/quick_menu.rs`)
so `White-out` appears alongside the built-in actions.

- `crates/core/src/plugin_api.rs`: implement `ui.quickmenu_item { id, label, command }`
  (mirror `ui.menu_item`): registers a row kept with the plugin; `ui.remove_menu_item { id }`
  takes it back. Rows are forgotten when the plugin stops.
- `crates/core/src/quick_menu.rs`: the picker's pages (`quick_actions_listed`,
  `quick_adjustments_listed`, the brush sets) get one more source: the plugin rows. Keep the
  closed `QuickAction` enum as it is; instead add a parallel list
  `plugin_quick_items: Vec<(plugin_id, command, label)>` that the QuickMenu appends as a
  "Plugins" page (only shown when non-empty), alongside the BrushSets page.
- `desktop/src/quick_menu.rs`: a `Ran::Plugin { command }` variant next to
  `Ran::Action(QuickAction, Pos2)` and `Ran::Brush(BrushInfo)`; `show()` answers it when a
  plugin row is tapped. In `ui.rs` (`run_quick_by_person`, desktop/src/ui.rs:2028) it becomes
  `commands.run { name: command }` — a plugin's own command, so it is queued to that plugin.
- Keep what is kept when a button is set: a button holds `(plugin_id, command)` rather than a
  `QuickAction`, so the item survives renames as the named actions do (their keys,
  crates/core/src/quick_menu.rs:85).
- Android/pocket (`pocket/android/.../QuickActions.kt`, android `CanvasViewModel.kt`) gets the
  same list through the core's kept items; if the phone work is left for later, mark the method
  `unsupported` there (the plugin must cope — see Part 2).



## Part 2 — Core changes for Text improvements

Status: implemented in the core (dispatch, handlers and engine, with endpoint tests); the plugin
side and the WIT/SDK descriptions are in `docs/plugins/procraft-plugin.wit` and
`sdk/procraft-plugin/src/lib.rs`.

### Goals

- New text starts with the last text properties used by the user instead of hard-coded defaults.
- The user can save, rename, replace, list, apply, and delete named text-style presets.
- A plugin can manage its own presets and register one-tap preset commands in the QuickMenu.
- A preset command can determine the layer under the QuickMenu's opening point, select it, and
  apply the preset without changing its text or position.

### Last-used text style

Persist the complete style, but not text content or geometry:

- `font`, `style`, `size`
- `kerning`, `tracking`, `leading`, `baseline`
- `opacity`
- `align`: `left`, `center`, `right`, or `justify`
- `underline`, `outline`, `vertical`, `all_caps`
- `rgb`: `0xRRGGBB`

Do not persist `text`, `x`, `y`, `width`, selection, or individual rich-text run boundaries.

Update the remembered style when the user changes text styling or finishes editing. New text uses
the remembered style, while retaining the existing placement and initial size-to-screen rules.
The remembered style is app/user data, shared by all text-tool entry points rather than kept in
one platform's UI state.

### Plugin style object

Text endpoints use this partial style object:

```json
{
  "font": "sans-serif",
  "style": "Bold",
  "size": 52,
  "kerning": 0,
  "tracking": 0.04,
  "leading": 0.15,
  "baseline": 0,
  "opacity": 1,
  "align": "left",
  "underline": false,
  "outline": false,
  "vertical": false,
  "all_caps": false,
  "rgb": 16777215
}
```

Every field is optional when a style is supplied for a change. Omitted fields remain unchanged.
Numeric values must be finite. Validate `size` as a positive app-supported text size,
`kerning`, `tracking`, `leading`, and `baseline` within `-1…1`, `opacity` within `0…1`, and `rgb`
within `0…0xFFFFFF`.

### Text endpoints

#### `text.style.get { layer? }`

With no `layer`, returns the persistent last-used style.

With `layer`, returns the specified text layer's style:

```json
{
  "style": {
    "font": "sans-serif",
    "style": "Medium",
    "size": 48,
    "align": "left",
    "rgb": 0
  },
  "uniform": true
}
```

`uniform` is false when the layer has multiple rich-text runs. In that case the top-level style
describes the first run and `runs` may be returned for exact inspection.

Errors: `no_document`, `not_found`, or `refused` for a non-text/rasterized layer.

#### `text.style.set { layer?, style, remember?, select? }`

Applies a partial style to a text layer, preserving its text, position, width, and run lengths.

```json
{
  "layer": 1234,
  "select": true,
  "remember": true,
  "style": {
    "font": "sans-serif",
    "style": "Bold",
    "size": 52,
    "rgb": 16777215
  }
}
```

- Without `layer`, only the last-used style is changed.
- With `layer`, the supplied style is applied to every run on the text layer.
- `select: true` makes the target layer current.
- `remember: true` also replaces the last-used style with the resulting style.
- A call that changes an artwork is one undo step.

### Preset ownership and storage

Preset IDs belong to the plugin that creates them. The public preset key is
`<plugin-id>.<id>`, so presets from different plugins cannot collide.

An app preset ID (created through the UI rather than a plugin) is stored in a separate app
namespace. A plugin only lists, updates, deletes, and applies its own presets unless a qualified
key is explicitly accepted as a read-only future extension.

Preset IDs contain lowercase letters and digits, begin with a letter, may include `-` and `_`,
and are at most 40 characters. Labels are non-empty plain text, at most 60 characters.

### Preset endpoints

#### `text.presets.list {}`

```json
{
  "presets": [
    {
      "id": "io.example.captions.bold",
      "label": "Bold caption",
      "style": {
        "font": "sans-serif",
        "style": "Bold",
        "size": 42,
        "rgb": 0
      }
    }
  ]
}
```

#### `text.presets.save { id, label, style?, layer? }`

Saves a plugin-owned preset. An existing preset is replaced.

- With `style`, save the supplied partial style merged over the last-used style.
- With no `style`, capture the target text layer's style when it is uniform.
- If `layer` is omitted and no style is supplied, capture the last-used style.
- A mixed-run layer without `style` returns `refused`; a preset is deliberately one style.

#### `text.presets.delete { id }`

Returns `{ "removed": true }`. A plugin cannot delete another plugin's or an app preset.

#### `text.presets.apply { id, layer?, select?, remember? }`

Applies a named preset:

```json
{
  "id": "io.example.captions.dialogue",
  "layer": 1234,
  "select": true,
  "remember": false
}
```

- With an explicit `layer`, that layer is authoritative.
- Otherwise the current layer is used.
- Applying preserves text, geometry, and rich-text run lengths.
- `select: true` selects the target layer.
- `remember: true` updates the last-used style.
- One artwork change is one undo step.

### Preset QuickMenu commands and layer targeting

`ui.quickmenu_item` commands invoked from the QuickMenu receive the opening canvas point:

```json
{
  "x": 480,
  "y": 320
}
```

Add `layers.at { x, y }`:

```json
{
  "layers": [1234, 1188, 1002]
}
```

The result is ordered from the topmost visible layer containing the point. Coordinates are
canvas pixels. A preset plugin uses the first text layer, selects it, and applies its preset.
If the layer is no longer present or is locked/non-text, return the standard `not_found` or
`refused` error without changing the current layer.

Recommended command flow:

1. Read `x` and `y` from the command arguments.
2. Call `layers.at`.
3. Resolve the intended text layer, using `layers.list` for kind/name checks.
4. Call `layers.select`.
5. Call `text.presets.apply` with that explicit layer.

### UI requirements

All supported interfaces keep the same semantics:

- Show the remembered style when beginning a new text layer.
- Add preset management to the text style sheet: create, rename/update, apply, and delete.
- Keep presets sorted by label, with a stable ID behind the label.
- Desktop and iOS QuickMenu integrations use the plugin command target point.
- Phone support uses the same command API. Until implemented, `ui.quickmenu_item` must answer
  `unsupported`; plugins must fall back to card, layer, or canvas menu items.

### White-out plugin requirements

The white-out plugin can use the already shipped APIs:

1. `layers.list`
2. `layers.add { name: "balloon-white-out" }`
3. `layers.select { id }`
4. `colour.set { rgb: 0xFFFFFF }`
5. `tool.set { tool: "paint" }`
6. `ui.quickmenu_item { id: "prepare", label: "White-out", command: "prepare" }`

If `ui.quickmenu_item` returns `unknown_method` or `unsupported`, register the command with
`ui.menu_item` in `canvas`, `layers`, and/or `card` instead.

### Acceptance tests

- Restart persistence of the complete last-used style.
- New text inherits every remembered style field.
- Save/list/replace/delete preset round trips.
- Presets are namespaced by plugin.
- Applying a preset preserves content, position, width, and layer kind.
- Rich-text run lengths remain unchanged.
- Non-text and rasterized layers return `refused`.
- `layers.at` returns the visible topmost layer first.
- A long-press preset command selects and changes only the intended layer.
- One preset application is one undo step.
- Old apps return `unknown_method`, and unsupported phone interfaces return `unsupported`, so
  plugin fallbacks work.

