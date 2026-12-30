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
| QuickMenu button for a plugin command | `ui.quickmenu_item` | **later** — not built |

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

I need to create better process for editing text. The text tool should remember the previously set properties, including size, etc. It currently only remembers some of the previously set properties and settings.

I also need ability to save specific text settings as presets. And ability to pick between presets easily. 

Also ability to add a quick menu item to pick between saved text presets which applies to layer. Menu action needs to check which layer is long-pressed, and then select the layer and then run the text set preset to set the text.

