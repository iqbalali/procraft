# Spec: Save Folder plugin

*A plugin for ProCraft that keeps a copy of every artwork in a folder you choose.*

Status: draft · Target: ProCraft plugin API version 2 (`api: 1`, `minAppVersion: 0.0.8`) · Host: GitHub, installed via Install from URL.

---

## 1. What it does

The app always keeps artworks in its own app-private store (on Android `filesDir/artworks`, on the desktop `~/Library/Application Support/ProCraft/artworks`). **No plugin can move that store** — the store root is fixed in app code, and the plugin API can only observe it. What a plugin *can* do is grant itself a folder and write copies of the artworks and exports there.

This plugin does exactly that, in one direction, and simply:

1. **Save artworks to the folder** — after each save of an artwork, once saves settle, the artwork is written into the chosen folder as one file (the same file Share makes), named after the artwork.
2. **Copy exports to the folder** (optional, a feature switch) — every export the person makes also lands in the folder.
3. **Bring in changes from the folder** (optional, off by default, a feature switch) — when the gallery opens, files in the folder that are newer than the app's copy come into the gallery.

This is a **mirror, not a relocation**: the app's internal store stays where it is and still holds the artwork. The folder copy is for backup, sync apps (Syncthing, Dropbox, etc.), and getting work out of app-private storage.

### What it deliberately does not do

- It never deletes anything from the folder (the plugin `FolderAccess` has no delete — by design).
- It never overwrites a file in the folder that the app didn't write.
- It does not change where the app's own saves go, and does not pretend to.

## 2. How it fits the app's plugin system

Everything is done with the version 2 plugin API (`docs/plugins/v2.md`, SDK in `sdk/`). The full design of the built-in sibling `plugins/storage-folder` is the reference implementation; this plugin is its simpler subset, built from scratch so it is yours to maintain.

### 2.1 Manifest

```json
{
  "id": "yourname.save-folder",
  "name": "Save Folder",
  "version": "0.1.0",
  "minAppVersion": "0.0.8",
  "api": 1,
  "author": "Your name",
  "authorUrl": "https://github.com/yourname",
  "repo": "yourname/procraft-save-folder",
  "description": "Save a copy of your artworks to a folder you choose.",
  "controls": [
    { "key": "folder", "type": "folder", "label": "Folder" },
    {
      "key": "keep_artworks",
      "type": "feature",
      "label": "Save artworks to the folder",
      "description": "After each save, the artwork is written to the folder as one file, named after it and kept up to date. A file there the app didn't write is never written over.",
      "hooks": ["artwork_saved"]
    },
    {
      "key": "keep_exports",
      "type": "feature",
      "label": "Copy exports there",
      "description": "A file you export also goes into the folder.",
      "hooks": ["video_exported"]
    },
    {
      "key": "bring_in",
      "type": "feature",
      "label": "Bring in changes from the folder",
      "description": "Careful: newer files in the folder replace the ones in your gallery.",
      "hooks": ["gallery_opened"]
    }
  ]
}
```

Notes on the manifest:

- `controls` with `type: "folder"` are how the person grants the folder; the app's SAF picker (Android) or native folder dialog (desktop) hands the plugin a granted folder under the control's key.
- `type: "feature"` controls get a switch on the plugin's card; their `hooks` name the events they care about, so the app knows what to wake the plugin for. A feature switched off costs nothing.
- `locales` translations are optional and can be added later (see `storage-folder`'s manifest for the shape).

### 2.2 API methods used

| Step | Call | Purpose |
|---|---|---|
| 1 | `gallery::list()` / `gallery::get(id)` | The documents the gallery holds: id, name, revision |
| 1 | `gallery::export(document, &Place)` | Write the artwork as one file, straight into the folder (`Place::Folder { folder, path }`) |
| 1 | `files::copy(&Place::Temp, &Place::Folder)` | Copy an export the app hands over on `export.done` |
| 1 | `gallery::import(&Place, Placing, suffix)` | Bring a changed folder file back in (feature 3) |
| 2 | `files::folder_list(folder)` | List the folder's files: name, size, modified |
| 2 | `files::folder_rename(folder, from, to)` | Follow the person renaming an artwork |
| 2 | `files::note(folder)` / `files::set_note(folder, value)` | Keep what this plugin wrote and read, with the folder |
| 1 | `timers::after(ms)` / `timers::cancel(id)` | Debounce: write a settled document, retry a busy one |
| 1 | `ui::notice(...)` / `ui::problem(...)` | Tell the person when the folder can't be reached |

Events received (from `events`): `DOCUMENT_SAVE` (`"document.save"`), `EXPORT_DONE` (`"export.done"`), `GALLERY_OPEN` (`"gallery.open"`), `DOCUMENT_RENAMED`, timer callbacks.

Error codes to handle (`docs/plugins/v2.md`): `unreachable` (the granted folder is gone or the app's permission to it was lost — tell once, stop writing until it's picked again), `busy` (the document is being written; retry later), `refused`, `no_document`.

## 3. Behaviour, in full

### 3.1 Saving an artwork (feature 1, told by `document.save`)

1. On `document.save` with the document's id and name: remember the document as *dirty*, and (re)start a settle timer.
2. Timing constants (from `storage-folder`, reuse them): settle **10 s** after the last save, write **5 s** after the document is left (closed/gallery opened), at most **120 s** after the first save waiting; a document that answered `busy` is looked at again after **2 s**, at most **30 tries**.
3. When the timer fires and the document still exists: `gallery::export(document, &Place::Folder { folder, path: "<name>.procraft" })`.
4. **Naming**: the file is the artwork's name with `.procraft` after it. Renaming the artwork renames the file there (`files::folder_rename`) — never a second file. Invalid characters in names are the app's problem: `document.export` names and checks the file itself.
5. **Changed-or-not goes by revision, not by saving**: keep the revision you last exported in the folder note (`files::set_note`). A document opened and left as it was is not written again.
6. **Never write over a file the app didn't write**: before exporting, the note tells whether this plugin wrote the file there and at which revision. A file in the folder that changed since (another device wrote it, a sync app brought it) is never overwritten: if the document here is unchanged, it waits for that file to come in (feature 3); if the document changed here too, the export goes beside it as `<name> (from <plugin name>).procraft`.
7. A file in the folder that this plugin never wrote, or one that was taken away or renamed outside, is not put back unless the document changed here since.
8. Nothing is ever taken away from the folder.

### 3.2 Copying exports (feature 2, told by `export.done`)

- The message carries `kind` and where the export's own copy is. Copy it into the folder with `files::copy`, named after its document (a time-lapse gets `time-lapse` after the name; other videos as the app named them; pictures as the app named them).
- A copy that lands on an existing name of its own gets a number after it, as the app names copies.

### 3.3 Bringing in changes (feature 3, off by default, told by `gallery.open`)

For each file in the folder that this plugin wrote or knows from its notes:

1. Compare the file's `modified` and size with what the note holds.
2. A file that changed since the plugin last wrote or read it is brought in with `gallery::import`:
   - into the document's place, if that document didn't change here since (and isn't open);
   - beside it as a copy (`Placing::Beside` with the `suffix` "from folder"), if it changed in both places.
3. A file in the folder the gallery never had, or one deleted here before it changed there, comes in as a new document.
4. A file renamed in the folder while its content is as the app has it is *followed*, not imported again: the note is updated to the new name, and the artwork here is renamed to match.
5. The warning is in the manifest's description on purpose: this feature replaces gallery documents with folder files. It is off as the plugin installs.

### 3.4 The folder can't be reached

- Any call answering `unreachable` stops the feature's work for now; one notice tells the person (once, not on every save) that the folder must be picked again on the plugin's card.
- Writes and imports start again once `files::folders()` shows the folder granted again (checked when the next event arrives).
- The notes the app keeps for a granted folder are dropped when another folder is chosen, so the plugin's state is fresh with the new folder; notes kept for the folder by an older version of this plugin are read the same way (read leniently, write whole).

## 4. Code layout

Start from `sdk/template/` (version 2, Rust, one `.wasm`):

```
save-folder/
├── manifest.json
├── Cargo.toml        # procraft-plugin dependency pointing at the SDK folder
└── src/
    ├── lib.rs        # Plugin impl: start, message matching, the three features
    └── notes.rs      # the note's shape: per-document record, stamps, the plan
```

`storage-folder`'s `notes.rs` (its `Notes`/`Plan`/`Record`/`Stamp` types) is a sound model for the note: what file was written when, at which revision, and what was read. Copy its semantics, simplify freely — this plugin has no videos-naming edge cases beyond copying, and its conflict rules are the same four cases.

## 5. Testing

The app's own tests load plugins built against every interface shipped (see `sdk/README.md`), and the plugin's logic (settling, revision checks, conflict cases, rename following) is pure Rust over values — test it the way `plugins/storage-folder` does:

- unit tests over `Notes`/`Plan` for: no change → no write; changed here → write; changed there, unchanged here → wait; changed both → copy beside; renamed there → follow;
- a headless end-to-end pass with the app's plugin test harness if you extend the repo's tests; otherwise the manual pass below.

Manual pass before each release (do this on Android and on the desktop):

1. Import the packed file, turn Restricted mode off, switch on, pick a folder.
2. Paint, save, wait for the file to appear; rename the artwork, check the file follows.
3. Put a changed copy in the folder from another device (or by hand), open the gallery with "bring in" on: replaced, or beside as a copy when changed here too.
4. Revoke the folder's permission in Android Settings, save: one notice, no crash, writes resume after re-picking.
5. Switch the plugin off: the app is as it always was; switch on again: writing continues from the notes.

## 6. Building, hosting on GitHub, installing via URL

### Build

```sh
rustup target add wasm32-unknown-unknown
python tools/pack_plugin_v2.py save-folder --out dist
# → dist/io.github.artcraftandroid.yourname.save-folder.procraft-plugin  (one .wasm inside a checked zip)
```

The pack runs on any computer; the same folder always packs to the same bytes.

### Host

1. Create a public GitHub repository named e.g. `procraft-save-folder`, and make the manifest's `repo` field say `yourname/procraft-save-folder`.
2. Create a Release (any tag, e.g. `v0.1.0`) and attach the packed `.procraft-plugin` file as a release asset.
3. A `README.md` in the repository is what the app shows on the plugin's page in the store-style viewer, if the plugin is ever listed.

### Install (the person's side, in ProCraft)

1. Actions › Plugins. Turn **Restricted mode** off (it is on as the app is installed; it only asks because the plugin isn't on the reviewed list).
2. At the foot of **Browse**, **Install from URL**, and type `yourname/procraft-save-folder` (or `https://github.com/yourname/procraft-save-folder`). The app takes the repository's newest release.
3. The import screen says **From github.com/yourname/procraft-save-folder (not on the plugin list)** — that is expected and harmless.
4. The plugin installs **off**; flip its switch, then pick the folder on its card.

### Updates

A plugin installed from a repository gets updates from it: push a new version, cut a new GitHub Release with the new packed file, and the app offers the update on the Plugins page (checked only when the person asks — nothing is fetched in the background). Bump `version` in the manifest every time; `minAppVersion` guards older apps.

## 7. Limits to remember (they are the app's rules, not this plugin's choices)

- The store root is fixed; this plugin mirrors. (Making the app's own store movable is an app change, not a plugin.)
- `FolderAccess` cannot delete: the folder only ever gains and changes.
- `app.canvas.*`-style generated methods are not used here; everything is hand-written v2 API, which is only ever added to — so this plugin keeps working on every later ProCraft.
