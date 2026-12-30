# Stacks (directories) for plugins, and the storage folder's stack mirror

Status: built and tested on the desktop (this session) · Not yet committed · Follow-ups at the foot.

## What changed since (the ids pass)

1. **A stack's folder is known by its own id, not its name.** Each stack's folder in the storage
   folder holds a `Stack.json` (`{ "id": "<uuid-shaped 128 bits>" }`), made once when the folder
   is (or when it is first seen) and never rewritten — the folder's name has nothing to do with
   it. `ProCraft.json`'s `stacks` entries carry the id, so a stack renamed on one device is
   renamed on the others (the folder renamed there, every noted path with it), and the merge of
   two devices' notes can't mistake one stack for another. Two devices that made ids for one
   folder before the other's came in agree on the smaller; it is written back for both.
   The id is mixed in the plugin from what differs there and then — the folder's files' stamps,
   the gallery's documents, and a count of ids made so far — through FNV-1a and splitmix64's
   final rounds (the `uuid` crate's randomness isn't reachable from `wasm32-unknown-unknown`
   without pulling in the browser's).
2. **Folders made outside the apps (or by an older one) are adopted.** The folder API now lists
   the folder's own folders among its files (`files.list`'s entries say `folder`), so bring-in
   sees a top-level folder holding documents it never noted, reads its `Stack.json` (or writes
   one), and takes it in as a stack of the gallery's. Android's `SystemFolders` passes `false`
   for now (it can't list folders yet, as with paths); it keeps compiling.
3. **The folder rename on a stack renamed here is applied in every case** — it was dropped when
   the document needed a fresh write, so the file went into the folder as it was named before.
   It happens before the writing, the listing's paths with it.
4. Notes read leniently as ever: entries without ids (an older device's) work by folder name as
   they did; folders the sync app hasn't brought over yet are left quietly alone until they are
   there. Renamed folders take the noted order of the stack's with them.

## What this does

1. **The plugin API can now work with the gallery's stacks** (which are directories: a gallery
   stack is a folder in `artworks/` holding `stack.json` + its artworks, see
   `crates/core/src/gallery.rs`): a plugin can make a stack, name one, move artworks into, out of
   and within stacks, and list them.
2. **A plugin's granted folder can hold paths** (`Stack/file.procraft`), not only plain file
   names: folders are made on write, files listed inside a subfolder, renamed across folders.
3. **The Storage folder plugin mirrors stacks as subfolders**: the folder a sync app keeps in step
   between devices now holds the gallery's stacks as they are, and brings them back in (making a
   stack when only the other device has it), with the stacks' order kept again as the gallery
   opens.

## What changed, where

### Plugin API — stacks (`gallery.*`)

- `crates/craft-plugin-host/src/documents.rs` — `DocumentAccess` gained `stacks()`,
  `make_stack()`, `rename_stack()`, each with a **default implementation answering
  `unsupported`** (so Android/iPad compile untouched until they implement them — synced via
  `tools/sync_craft_plugins.py`); dispatch for the new methods; `gallery.move`'s `stack` now also
  takes `""` (out of the stack, to the gallery; `None` still means "its own stack").
- `crates/core/src/documents.rs` — the desktop's implementations over `ArtworkStore` (thin glue:
  `stack()` → `ArtworkStore::stack()` at `gallery.rs:1455`; `rename_stack()` → `gallery.rs:1505`;
  `reorder()` with `Some("")` → gallery root). A stack needs **at least one document** — the
  desktop's store sweeps empty stacks away on read (`gallery.rs:1255`), so empty ones aren't
  offered. `stack.json` made `pub(crate)`.
- `crates/core/src/plugin_api.rs` — the call routing gained `gallery.move | gallery.stacks |
  gallery.stack | gallery.rename_stack`. **`gallery.move` was not routed before at all** (it
  answered `unknown_method`): the API existed but no call could reach it.
- SDK (`sdk/procraft-plugin/src/lib.rs`) — `gallery::{stacks, make_stack, rename_stack}`,
  `files::{folder_list_at, folder_read, folder_write}`.
- Docs: `docs/plugins/v2.md` — new rows for the three calls, updated `gallery.move`. The WIT needs
  no change: calls are `call("i.f", json)` by name (precedent: `gallery.move` isn't in the WIT
  either).

### Granted folders — paths within them

- `crates/craft-plugin-host/src/folders.rs` — `sub_path()` (names with `/` between, each
  `plain_name`); the trait's `write/read/rename` now take paths and `PlainFolderAccess` makes the
  parent folders and checks "never over a file" within the target's own folder; `list_at()` lists
  inside a subfolder; `files.list { folder, path }`; `Place::Folder`'s `name()` is the path's last
  part (what `gallery.import` tells its kind by).
- `crates/core/src/folders.rs` — core `PlainFolderAccess` (the desktop's way in) does the same;
  new `PathFolderAccess` trait (Rust-only, not uniffi) + `Folders::use_path_access()` +
  `Plugins::use_path_access()` (a plain `impl` block beside the uniffi one — uniffi refuses a new
  trait method); `HostAccess` carries the path access and answers the host's `list_at`.
- `desktop/src/prefs.rs:220` — the desktop registers `PlainFolderAccess` for both.
- **Android not done**: `SystemFolders.kt` (SAF) has no paths-within-a-folder yet — it will fail
  on subpath writes (gracefully: logged, folder work stalls) until it grows one. Desktop-only for
  now.

### Storage folder plugin (`plugins/storage-folder`)

- Note schema gained `stacks` (subfolder name → `{ stack: <gallery id>, name }`) and `order`
  (`Order { at, gallery: [names], stacks: {<stack name>: [names]}, stacks_order }`), read
  leniently (`notes.rs`).
- Keep (`document.save`): a document in a stack is written to `<Stack folder>/<Name>.procraft`;
  the folder is made for the stack's name on first need, renamed when the stack is renamed
  (`rename_folder` + `renote`), and membership changes flow through the existing
  rename/never-overwrite logic (paths carry the folder).
- Bring in (`gallery.open`): files in the stacks' folders listed with their folder before them
  (`state()` merges the top listing with each known stack's folder via `files.list { path }`);
  a file new to the gallery from a stack's folder is imported `New` and placed into the stack
  (`place_new`: by the noted gallery id, else by name, else `gallery.stack` makes it); then the
  order the note held is kept again (`keep_order`, within stacks only — the app's `gallery.move`
  can't move stacks in the gallery's order), and the order as it now is is noted again
  (`order()`).
- **`ProCraft.json` in the granted folder** (`SHARED`): the stacks' folders and the order, written
  whole when they change. The app-side `files.note` is this device's alone — it does not sync — so
  what the devices share lives in the folder itself. Written only when stacks exist (a flat folder
  has no order of its own to keep), and skipped when it would be the same as what is there (a sync
  app carries it for nothing otherwise). On merge, each device keeps its own gallery's stack ids
  (ids don't cross devices); names are what cross.
- Deleting an artwork leaves its file in the folder (the folder API can't delete, by design):
  bring-in ignores files it never wrote (records in the notes), so a stale file is never imported
  back. Delete by hand in the folder when you like.
- Packing: `python tools/pack_plugin.py storage-folder --out crates/core/bundled-plugins` (wasm32
  target; **the Homebrew rustc on this machine lacks it — use rustup's**:
  `export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"`).

### Tests

- `crates/craft-plugin-host/src/documents/tests.rs` — the new calls' dispatch and arguments; a
  stack made, named, listed, left again; the `unsupported` defaults.
- `crates/craft-plugin-host/src/folders/tests.rs` — subpath write/read/rename/list.
- `crates/core/src/folders/tests.rs` — `a_plugin_makes_and_names_a_stack_and_moves_out_of_it`
  (API over the store) and `a_stacks_artworks_are_kept_in_its_folder_and_come_back_into_it`
  (end-to-end, V2 edition: keep into the stack's folder, another device's gallery brings the
  stack's files in and makes the stack, order kept). `folder_files()` leaves `ProCraft.json` out
  (the plugin's own, not an artwork's).
- All v2 bundled plugins were re-packed (an SDK change is a change to every one of them) and
  `crates/core/bundled-plugins/sources.txt` rewritten; `VENDORED` digests of `sdk/procraft-plugin`
  and `crates/craft-plugin-host` updated to the copies as they now are.

## Known limits and follow-ups

1. **craft-plugins repository**: the real rule is these SDK/host changes are made there and
   synced (`tools/sync_craft_plugins.py`); the `VENDORED` digests here were updated to match the
   copies alone (the repository isn't on this machine). Mirror the two crates' changes there.
2. **Android**: `SystemFolders.kt` needs paths-within-a-folder (list_at, write with parent
   folders, rename across folders); the trait defaults keep it compiling, subpath calls fail.
3. **Stacks in the gallery's order**: `gallery.move` can't move a stack among the top level (only
   artworks), so the gallery's whole top-level layout (where stacks sit among artworks) isn't
   restored from the note — within-stack order is. Would need a small API addition.
3b. **No event tells of a stack renamed**: the plugin learns of one when it next lists (every 30
   seconds, or on a keep), not as it happens. With the ids this is only a lag now, not a gap. A
   plugin-driven periodic look (a `timers.every`) doesn't work: the tests scale timers to nothing,
   and a plugin that re-fires for ever under a scaled timer storms. It wants the app to tick it in
   real time — a small host addition, not built here.
4. **Two devices with the app open at once**: as any mirror, conflicts become copies, not
   corruption; sync-when-app-closed (a launchd watcher pausing the Syncthing folder) was the plan
   — not built here.
5. `docs/plugin-specs/save-folder-plugin-spec.md` (the personal-plugin spec this grew from)
   predates all this; it says the store can't be mirrored one-to-one — now it can, via stacks.
6. The GPU-timing tests (`slow_gpu_*`, `touch_gpu_*`, `autosave_hold_*`…) fail on this machine —
   unrelated to this work (confirmed for `ibis-brushes`' digest mismatch too, which the
   `--bundle --all` re-pack has since settled).

## What changed since (two-way and the Sync button)

10. **The look at the folder goes both ways**: the stacks' folders follow the stacks as they are
    here at every look (as the gallery opens, every 20 seconds while it shows, and on a keep) —
    the person doesn't have to save a document in a stack for its rename to reach the folder.
11. **Sync now, on the plugin's card** (`commands.register` + a card row): the same both-ways
    look, asked for — whatever the bring-in feature says, with a folder picked.
12. **What the devices share of the folder's files** (`ProCraft.json`'s `files`, by path): what
    each was as a device wrote or read it — its stamp, of what it holds (`digest`), what document
    it is (`named`, by file name, which crosses devices where ids don't) and what that held
    (`revision`). Merged by path: what both hold the same of, they agree on; what they hold
    differently of, the one as the file is now is the one, else the later. It makes the folder
    self-describing: a device whose notes went (the folder picked again, say) reads here what it
    knew — a file the gallery already has as the devices shared of it is noted as that
    document's, nothing coming in twice; one it has but changed since (both sides) comes in
    beside it; one neither has comes in as new. `Stack.json` keeps to the id alone: one
    unchanging thing per folder, never a second conflict surface.

## To verify a fresh session

```sh
cargo test -p craft-plugin-host                       # 143 tests
cargo test -p procraft-core --lib folders::tests::    # 41 tests: the round-trip, the id
                                                      #   scenarios, renames without a save, a
                                                      #   folder picked again, two devices agreeing
cargo test -p storage-folder                          # the plugin's own (run in plugins/storage-folder)
cargo run -p procraft-desktop                         # then: Plugins → Storage folder → pick a
                                                      # folder, stack two artworks, watch the folder
```

To try a rename across devices: name a stack, watch its folder appear; rename the stack — the
folder follows at the next look (at once if a document of it saves, else within 30 seconds); on
the other device's folder the rename comes back in the same way. To try adoption: make a folder
by hand in the storage folder, put a `.procraft` file in it — it comes in as a stack when the
gallery next looks.
