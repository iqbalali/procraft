# Plan: Storage-Folder Sync — Push/Pull Controls, Confirm Gate, Deletion Handling

Status: historical proposal; implementation differs. See [plugin documentation](../plugins.md)
for current behavior. In particular, deletion records are independent files kept indefinitely,
not entries in `ProCraft.json` with the unconditional 30-day expiry proposed below.
Scope: desktop-first (Android folder plugin is stalled — no SAF subpath support; `unsupported` paths must stay graceful)

## Context

ProCraft syncs between devices through the `storage-folder` plugin (the gallery is mirrored to a
user-picked folder; external apps like Syncthing/Dropbox carry the folder across devices).
Authoritative design docs: `docs/plugin-specs/stacks-and-storage-folder.md`,
`docs/plugin-specs/save-folder-plugin-spec.md`.

Problems being solved:

1. One opaque "Sync now" action (plugin card only) does both directions at once — users can't
   tell what sync will do.
2. Pull performs destructive operations (Replace-imports overwrite gallery copies) with no
   confirmation.
3. Pull does not happen at app launch; it waits for the gallery to open.
4. Deletions never propagate (see "Deletion handling" below for current behavior per case).

## Current behavior (verified, reference points)

- Single `sync` command → `bring_in(true)`: `plugins/storage-folder/src/lib.rs:1214-1217` and
  `bring_in` at lib.rs:806 (two-way: inbound import + adoption + order restore; also writes notes).
- Push is event-driven only: `saved`/`left`/`timer_came` → `keep()` with debounced timers
  (`SETTLE` 10s, `LEFT` 5s, `LONGEST` 120s, `AGAIN` 2s retry, `MOST_TRIES` 30) — lib.rs:562-612.
- Pull is driven by the host: `desktop/src/gallery.rs:521` (`bring_in`, spawns thread) and `:540`
  (`look_again`, every `EVERY_LOOK` = 20s), via `GALLERY_OPEN` event → plugin `bring_in(false)`.
- Merge logic: three-way merge of `ProCraft.json` file records by path — `agreed()` lib.rs:474;
  divergent files → beside-copy (`COPY_NAMED = "from folder"`). "Gone, it isn't put back" —
  notes.rs:305-314. Rename following: `follow_renames` notes.rs:323.
- Metadata files: `ProCraft.json` (`SHARED`, lib.rs:72) = shared records (files: digest/stamp/
  revision/named; stacks: folder→{stack,name,id}; order) written via `keep_notes` (lib.rs:530)
  / `shared()` (lib.rs:544). Per-stack `Stack.json` (`STACK_ID`, lib.rs:75) = stable folder id.
  Notes written only when changed (`if notes != read`, lib.rs:915).
- SDK places: card/layer/layers/canvas/adjustments/frame/pen — no Gallery place
  (`sdk/procraft-plugin/src/lib.rs:945`). Place-name parsing: `crates/core/src/plugin_api.rs:987`;
  fits-check for controls: `crates/core/src/plugin_file.rs:1691` (only Card|Canvas).
- SDK `files.delete` exists only for the plugin's own storage (sdk lib.rs:1578); no delete for
  user folders. `files::set_note` (sdk lib.rs:1695) writes `ProCraft.json`.
- Events (sdk lib.rs:1359): document.open/save/close, gallery.open, export.done, stroke.end,
  layer.*, colour.change, tool.change, frame.change. No app-start, no artwork-deleted event.
- Gallery delete: `ArtworkStore::delete`/`delete_all` (crates/core/src/gallery.rs:1289, 1313);
  no plugin hook fires on it.
- Deletions today:
  - Folder file removed externally → respected: never re-imported, never put back; if changed
    locally, written as a fresh copy (data preserved). Gallery copy stays.
  - Deleted in-app → invisible to sync: folder file becomes an orphan forever; if that file
    later changes externally, pull imports it → resurrection of the deleted artwork.
  - Deleted on another device → never propagates (same as in-app case on that device).

## Part 1 — Core: new `Gallery` plugin place

- `crates/core/src/plugins.rs`: add `PluginPlace::Gallery` to the enum + `named`/display mapping.
- `crates/core/src/plugin_api.rs:987`: accept `"gallery"` as a place name.
- `crates/core/src/plugin_file.rs:1691`: include `Gallery` in the `fits` set for menu actions.
- `sdk/procraft-plugin/src/lib.rs:945`: add `ui::Place::Gallery` (serializes as `"gallery"`).
- Update plugin spec docs (`docs/plugin-specs/`) with the new place.

## Part 2 — Desktop: render + dispatch gallery actions

- `desktop/src/prefs.rs:425` pattern: expose `actions_in(PluginPlace::Gallery)`.
- `desktop/src/gallery.rs` header (`header`/`select_header`, ~883-1399; action rows / `more`
  list, ~940-1010): show Pull and Push buttons in the gallery header when a plugin registers
  actions there; fall back into the More list in narrow windows (follow existing
  `GalleryAction` + `header_fit` layout machinery).
- Wire taps to plugin command dispatch (same path `desktop/src/actions.rs` uses for Card
  actions, e.g. actions.rs:4165).
- Busy state: reuse `bringing_in()` (gallery.rs:548). Result feedback: extend the `brought()`
  summary path (gallery.rs:554) to cover pushed counts and `deleted` counts, shown as a notice.

## Part 3 — Plugin: split sync into pull and push

In `plugins/storage-folder/src/lib.rs:1214-1217`:

- REMOVE the `sync` command and the "Sync now" card menu item.
- Register `pull` → `bring_in(true)` (inbound look).
- Register `push` → new `push_all()`:
  - drain pending `waiting` entries immediately (run their `keep()` now),
  - then `keep(id)` for every gallery document (existing digest check skips unchanged),
  - then `keep_notes`,
  - plus flush pending video keeps if any.
- Both registered with `ui::Place::Gallery` and `Place::Card`? No — Gallery only (that is the
  point; card controls remain folder picker + toggles).
- Automatic paths stay as-is (event-driven keeps, 20s look). Non-destructive only for the
  auto-look: see Part 5 — the automatic look must NOT perform destructive steps.

## Part 4 — New host event `app.start`

- Host fires `app.start` once at app startup (plumb alongside existing events:
  `crates/core/src/hooks.rs` event constants, wasm hook export in `crates/core/src/plugin_run.rs`,
  SDK `events::APP_START = "app.start"` in sdk lib.rs:1359 module).
- Plugin: subscribe; on `app.start` run `bring_in(true)` once — same pull path as the gallery
  button, so the confirm gate (Part 5) applies on launch too (notice tells the person what
  would be replaced/deleted).

## Part 5 — Pull: confirm before destructive operations

1. `pull` runs a dry pass classifying each candidate: `New`, `BesideCopy`, `Replace`
   (folder version would replace a gallery copy — bring_in lib.rs:877), `Delete` (Part 7).
2. If any `Replace` or `Delete` exist: perform nothing destructive; stash the plan in plugin
   state; send `ui::notice` listing items ("Pull would replace: …; delete: … — pull again to
   confirm").
3. Register command `pull confirm` (also `Place::Gallery`): executes the stored plan.
4. Clear the pending plan on: any other command, folder re-pick (`setting(FOLDER)`), app restart.
5. Non-destructive ops (`New`, `BesideCopy`, order restore, stack adoption, folder renames)
   proceed immediately even while confirmation is pending.
6. Order of execution on confirm: deletes → replaces → beside-copies → new imports → order
   restore → notes write (deletes first so freed names cannot collide with imports).

## Part 6 — Deletion handling: tombstones (technical spec)

### 6.1 Record schema (`notes.rs::Record`)

- Add `deleted: bool` (default false; serialized as `"deleted": true` only when true).
- Tombstone = record with `deleted: true`; keeps `stamp` + `digest` of the file as last seen;
  `artwork` and `revision` cleared at creation.
- `Notes::read`: missing field → false (lenient, matches existing reader).
- `Notes::to_json`: omit when false → existing `ProCraft.json` stays byte-compatible.
- Tombstones participate in the existing three-way merge by path.

### 6.2 Host: new event `artwork.deleted`

- `ArtworkStore::delete`/`delete_all` (crates/core/src/gallery.rs:1289, 1313) fire per deleted
  document, fields: `document` (id), `file_name`, `stack` (if any). Fired only after the document
  is actually removed. Plumbing mirrors `app.start` (hooks.rs, plugin_run.rs, SDK events).

### 6.3 Plugin: handling `artwork.deleted`

- With `keep_artworks` on: find the record whose `artwork == document`. No record → no-op.
- Already tombstoned → no-op.
- Mark tombstone; queue the folder removal via the debounced keep path (reuse `Waiting`/
  `SETTLE` machinery so burst deletions coalesce); merge into `shared_files`; `keep_notes`.

### 6.4 New SDK API `files.folder_delete`

- `pub fn folder_delete(folder: &str, path: &str) -> Result<()>` → host call
  `"files.folder_delete"`; host side in `crates/craft-plugin-host/src/folders.rs`.
- Enforcement: plugin passes the expected digest; host verifies the file's current digest
  matches before deleting — only files the app wrote/recorded can ever be deleted
  (extends `PlainFolderAccess` never-overwrite, crates/core/src/folders.rs).
  - digest mismatch → `Err(code: "changed")`
  - absent file → `Err(code: "not_found")`, treated as success by idempotence
  - unsupported platform → `Err(code: "unsupported")` → `Outcome::NotNow` (existing retry rules)

### 6.5 Push side: file removal in the folder

In `keep()`'s plan logic (notes.rs:296-316), new branches:

- Tombstoned + file present + `entry.stamp == record.stamp` → `Plan::Delete(name)`:
  `folder_delete` with recorded digest.
- Tombstoned + file changed since → do NOT delete; downgrade tombstone to a fresh record;
  file re-enters via pull as beside-copy (external edit wins over deletion).
- Tombstoned + file absent → done; tombstone retained for other devices.
- `folder_delete` busy/unsupported → `NotNow` (retry machinery); `"changed"` → keep both.

### 6.6 Pull side: learning of deletions

| Folder state | Record state | Pull behavior |
|---|---|---|
| File absent | Tombstoned by this device | Nothing |
| File absent | Tombstone from another device; local copy digest == record digest | Confirm-deletion candidate (Part 5 list) |
| File absent | Tombstone from another device; local copy changed | Keep local; re-enters as new file on next save |
| File absent | Live record, no tombstone (external deletion) | No resurrection, no put-back (current behavior); include in confirm notice (opt-in folder→gallery deletion) |
| File present, changed | Tombstoned | Resurrect as beside-copy; discard tombstone |

Gallery-side deletion via `gallery::delete` on the matched document id.

### 6.7 Merge rules

- Tombstone vs live-edit conflict: resolves by stamp comparison, per existing
  "the one as the file is now is the one" rule; a tombstone never silently deletes a file
  newer than its stamp.

### 6.8 Tombstone lifecycle

- TTL: drop tombstones 30 days after deletion (unconditional). Accepted edge case, document it:
  a device reconnecting after 30+ days never saw the deletion and may re-import the file if
  present.

## Part 7 — Testing

Plugin unit tests (existing `mod tests` style in lib.rs / notes.rs):

1. Tombstone round-trip through `to_json`/`read`; missing field reads as false.
2. `artwork.deleted` with no matching record → no-op.
3. Tombstone + unchanged file → `Plan::Delete`; changed file → beside-copy plan, tombstone
   discarded.
4. Merge: this-device tombstone vs other-device edit → edit wins; reverse ditto.
5. Confirm gate: Replace/Delete stash plan; non-destructive ops proceed; `pull confirm`
   executes in the delete→replace→beside→new order; folder re-pick clears pending plan.
6. `folder_delete` enforcement: digest mismatch → `"changed"`; absent → idempotent success.
7. TTL expiry drops tombstones.
8. `app.start` triggers pull once.

Desktop tests:

- Gallery header renders plugin Gallery actions; taps dispatch `pull`/`push` commands.
- `brought()` summary includes deleted counts; unreachable-folder notice still surfaces.

## Part 8 — Docs

Update `docs/plugin-specs/stacks-and-storage-folder.md`: replace "Sync now" with Pull/Push,
document the confirm gate, tombstone TTL, and the deletion guarantee (never delete a file the
app didn't write; external edits always win over deletions).

## Task order

1. Part 1 (Gallery place) — unblocks plugin registration
2. Part 3 (pull/push commands, remove sync)
3. Part 5 (confirm gate dry-pass + stash + `pull confirm`)
4. Part 2 (desktop header buttons + dispatch + feedback)
5. Part 4 (`app.start` + first-launch pull)
6. Part 6 (tombstones, `artwork.deleted`, `folder_delete`, pull-side deletion)
7. Parts 7-8 (tests throughout; docs last)

## Design decisions already made

- No rsync / no rsync-fallback: whole-file copy + digest/stamp verification is the reliable
  mechanism for this architecture (folder-mirror, mobile sandboxes).
- Confirm gate covers BOTH overwrites (Replace imports) and deletions — one unified notice.
- `app.start` event (host change) chosen over "first gallery open" flag for launch pull.
- "Sync now" is removed entirely (not kept alongside Pull/Push).
- Stack metadata stays as-is in `ProCraft.json` (already efficient: changed-only writes,
  digest-skip on push; splitting per-stack JSON rejected as unnecessary).
