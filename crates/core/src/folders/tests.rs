//! A plugin's folder kept as a sync app keeps one between devices: packages written whole and
//! named after their artworks, never over a file the app didn't write; what changed there brought
//! in, both kept when both changed; nothing in the folder ever taken away; a folder out of reach
//! told once; and nothing at all with the plugin off.
//!
//! Most run twice ([`on_both`]): on a version 1 plugin made as the app's Storage folder was, the
//! app doing the work (this module), and on the version 2 Storage folder the app comes with, doing
//! it itself through the app's generic methods.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use procraft_engine::document::Document;
use serde_json::json;

use super::*;
use crate::gallery::{ArtworkStore, GalleryEntry};
use crate::plugin_file::sha256;
use crate::plugin_file::tests::pack;
use crate::plugin_run::MODULE;
use crate::plugins::PluginControl;

pub(crate) const ID: &str = "io.github.artcraftandroid.storage-folder";

/// Which Storage folder a test's app runs: version 1's, the app doing the work, or the version 2
/// one the app comes with, doing it itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edition {
    V1,
    V2,
}

std::thread_local! {
    static EDITION: std::cell::Cell<Edition> = const { std::cell::Cell::new(Edition::V1) };
}

/// Says which edition a test failed on.
struct Running(Edition);

impl Drop for Running {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("(on the {:?} Storage folder)", self.0);
        }
        EDITION.set(Edition::V1);
    }
}

/// `test` run on version 1's Storage folder and then on version 2's: the same answers from both.
fn on_both(test: impl Fn(Edition)) {
    for edition in [Edition::V1, Edition::V2] {
        EDITION.set(edition);
        let running = Running(edition);
        test(edition);
        drop(running);
    }
}

/// Waits (up to 30 seconds) until every version 2 plugin running has done what it was told and
/// has no timer waiting.
pub(crate) fn quiet(plugins: &Plugins) {
    let started = Instant::now();
    while plugins.hooks().v2_hosts().iter().any(|h| !h.idle() || h.timers_waiting()) {
        assert!(started.elapsed() < Duration::from_secs(30), "a version 2 plugin never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The version 2 Storage folder's file, as the app comes with it.
pub(crate) fn version_2() -> Vec<u8> {
    crate::bundled::BUNDLED.iter().find(|(n, _)| *n == "storage-folder").unwrap().1.to_vec()
}

/// The work as soon as it is asked for: no waiting for saves to stop.
pub(crate) const AT_ONCE: Timing =
    Timing { settle: Duration::ZERO, left: Duration::ZERO, longest: Duration::ZERO, again: Duration::from_millis(5) };

/// A plugin made as the app's Storage folder is: a folder at the top of its card and three features,
/// each naming the folder (control 0) while it is on and one is picked.
const MODULE_TEXT: &str = r#"(module
    (global $c0 (mut f32) (f32.const 0))
    (global $c1 (mut f32) (f32.const 0))
    (global $c2 (mut f32) (f32.const 0))
    (global $c3 (mut f32) (f32.const 0))
    (func (export "procraft_control") (param i32 f32)
        (if (i32.eq (local.get 0) (i32.const 0)) (then (global.set $c0 (local.get 1))))
        (if (i32.eq (local.get 0) (i32.const 1)) (then (global.set $c1 (local.get 1))))
        (if (i32.eq (local.get 0) (i32.const 2)) (then (global.set $c2 (local.get 1))))
        (if (i32.eq (local.get 0) (i32.const 3)) (then (global.set $c3 (local.get 1)))))
    (func $while (param f32) (result i32)
        (if (result i32)
            (i32.and (f32.ne (local.get 0) (f32.const 0)) (f32.ne (global.get $c0) (f32.const 0)))
            (then (i32.const 0)) (else (i32.const -1))))
    (func (export "procraft_artwork_saved") (result i32) (call $while (global.get $c1)))
    (func (export "procraft_video_exported") (result i32) (call $while (global.get $c2)))
    (func (export "procraft_gallery_opened") (result i32) (call $while (global.get $c3))))"#;

fn plugin_file() -> Vec<u8> {
    let module = wat::parse_str(MODULE_TEXT).unwrap();
    let manifest = json!({
        "schema": 1,
        "id": ID,
        "name": "Storage folder",
        "version": "1.0.0",
        "holds": ["hooks"],
        "publisher": { "name": "ProCraft" },
        "description": "Keeps artworks in a folder.",
        "compat": { "procraft": { "interface": 22 } },
        "permissions": [],
        "hooks": ["artwork_saved", "video_exported", "gallery_opened"],
        "files": [{ "path": MODULE, "sha256": sha256(&module), "size": module.len() }],
        "controls": [
            { "key": "folder", "type": "folder", "label": "Folder" },
            { "key": "keep_artworks", "type": "feature", "label": "Keep artworks in a folder",
              "description": "Writes each artwork there.", "hooks": ["artwork_saved"] },
            { "key": "keep_videos", "type": "feature", "label": "Save time-lapse videos there",
              "description": "Puts time-lapse videos there.", "hooks": ["video_exported"] },
            { "key": "bring_in", "type": "feature", "label": "Bring in changes from the folder",
              "description": "Brings in what changed there.", "hooks": ["gallery_opened"] },
        ],
    });
    pack(&manifest, &[(MODULE, &module)])
}

/// A folder of the system's, plain files, watched: each call counted, every file name it ever
/// listed noted, and made to fail its writes partway or to be out of reach.
#[derive(Default)]
pub(crate) struct Watched {
    pub(crate) lists: AtomicU32,
    pub(crate) writes: AtomicU32,
    pub(crate) reads: AtomicU32,
    fail_writes: AtomicBool,
    unreachable: AtomicBool,
    seen: Mutex<BTreeSet<String>>,
    /// Each rename asked for and made: from, to.
    pub(crate) renamed: Mutex<Vec<(String, String)>>,
    /// Renames fail, as a folder whose provider can't rename its files fails them.
    fail_renames: AtomicBool,
    fail_removes: AtomicBool,
    /// Done as each file is read out: what happens in the app while a read takes its time.
    while_reading: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl Watched {
    fn calls(&self) -> u32 {
        self.lists.load(Ordering::Relaxed) + self.writes.load(Ordering::Relaxed) + self.reads.load(Ordering::Relaxed)
    }

    fn out_of_reach(&self) -> Result<(), FolderError> {
        if self.unreachable.load(Ordering::Relaxed) {
            return Err(FolderError::Unreachable { reason: "the permission was taken back".to_owned() });
        }
        Ok(())
    }
}

/// What the plugin keeps of its own in the folder (its shared file, a stack folder's id): not one
/// of the artworks' — not what the counts of writes and reads are of.
fn bookkeeping(name: &str) -> bool {
    name == "ProCraft.json" || name.ends_with("/Stack.json") || name == "Stack.json"
}

impl FolderAccess for Watched {
    fn list(&self, location: String) -> Result<Vec<FolderEntry>, FolderError> {
        self.lists.fetch_add(1, Ordering::Relaxed);
        self.out_of_reach()?;
        let listed = PlainFolderAccess.list(location)?;
        self.seen.lock().unwrap().extend(listed.iter().map(|e| e.name.clone()));
        Ok(listed)
    }

    fn write_whole(&self, location: String, name: String, from: String) -> Result<FolderEntry, FolderError> {
        if !bookkeeping(&name) {
            self.writes.fetch_add(1, Ordering::Relaxed);
        }
        self.out_of_reach()?;
        if self.fail_writes.load(Ordering::Relaxed) {
            // cut short: half of it beside, as a write that met a full disk leaves it, then let go
            let bytes = std::fs::read(&from).unwrap();
            let beside = Path::new(&location).join(format!(".{name}.partial"));
            std::fs::write(&beside, &bytes[..bytes.len() / 2]).unwrap();
            let _ = std::fs::remove_file(&beside);
            return Err(FolderError::Failed { reason: "no space left on the device".to_owned() });
        }
        PlainFolderAccess.write_whole(location, name, from)
    }

    fn read_whole(&self, location: String, name: String, to: String) -> Result<(), FolderError> {
        if !bookkeeping(&name) {
            self.reads.fetch_add(1, Ordering::Relaxed);
        }
        self.out_of_reach()?;
        if let Some(meanwhile) = self.while_reading.lock().unwrap().as_ref() {
            meanwhile();
        }
        PlainFolderAccess.read_whole(location, name, to)
    }

    fn rename(&self, location: String, from: String, to: String) -> Result<FolderEntry, FolderError> {
        self.out_of_reach()?;
        if self.fail_renames.load(Ordering::Relaxed) {
            return Err(FolderError::Failed { reason: "this folder can't rename its files".to_owned() });
        }
        let entry = PlainFolderAccess.rename(location, from.clone(), to.clone())?;
        self.renamed.lock().unwrap().push((from, to));
        Ok(entry)
    }

    fn remove(&self, location: String, name: String, size: u64, modified_ms: i64) -> Result<(), FolderError> {
        self.out_of_reach()?;
        if self.fail_removes.load(Ordering::Relaxed) {
            return Err(FolderError::Failed { reason: "this folder can't remove its files".to_owned() });
        }
        PlainFolderAccess.remove(location, name, size, modified_ms)
    }
}

/// A layered package of a little canvas named `name`, its one layer all `colour`.
pub(crate) fn package_bytes(name: &str, colour: [u8; 4]) -> Vec<u8> {
    let doc = Document::new(8, 8);
    let mut pixels = std::collections::HashMap::new();
    pixels.insert(doc.current(), colour.repeat(64));
    let composite = colour.repeat(64);
    procraft_engine::native::write(&procraft_engine::native::Export {
        document: &doc,
        pixels: &pixels,
        composite: &composite,
        thumbnail_png: &[],
        name,
        author: "",
        strokes: 0,
        tracked_seconds: 0.0,
        seed: 1,
        time_lapse: None,
        reference: None,
        reference_picture: None,
        turns: 0,
    })
}

/// The colour of the one layer of the package `bytes`, and its name.
pub(crate) fn package_says(bytes: &[u8]) -> (String, [u8; 4]) {
    let read = procraft_engine::native::read(bytes).unwrap();
    let (_, pixels) = read.pixels.first().unwrap();
    (read.name, [pixels[0], pixels[1], pixels[2], pixels[3]])
}

/// Packages made on the CPU from what an artwork's folder says: its name, and a colour of its file
/// (another each time it is saved differently). Busy only the first `busy` times it is asked.
#[derive(Default)]
pub(crate) struct CpuPackages {
    pub(crate) made: AtomicU32,
    busy: AtomicU32,
}

impl MakesPackages for CpuPackages {
    fn make(&self, _: Option<Arc<CanvasSession>>, dir: &Path, to: &Path) -> Result<bool, String> {
        let busy = self.busy.load(Ordering::Relaxed);
        if busy > 0 && self.busy.compare_exchange(busy, busy - 1, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            return Ok(false);
        }
        self.made.fetch_add(1, Ordering::Relaxed);
        let mut bytes = std::fs::read(dir.join("artwork.json")).map_err(|e| e.to_string())?;
        let mut layers: Vec<PathBuf> =
            std::fs::read_dir(dir.join("layers")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        layers.sort();
        for layer in layers {
            bytes.extend(std::fs::read(layer).unwrap_or_default());
        }
        let h = bytes.iter().fold(7u32, |h, &b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
        let colour = [(h & 0xFF) as u8, ((h >> 8) & 0xFF) as u8, ((h >> 16) & 0xFF) as u8, 255];
        std::fs::write(to, package_bytes(&artwork_name(dir), colour)).map_err(|e| e.to_string())?;
        Ok(true)
    }
}

/// A test's app: its plugins (the storage folder's imported and on, of the edition the test runs
/// on), its gallery, the folder picked (watched), and where packages are made.
struct App {
    root: PathBuf,
    plugins: Arc<Plugins>,
    store: Arc<ArtworkStore>,
    folder: PathBuf,
    access: Arc<Watched>,
    cpu: Arc<CpuPackages>,
}

impl App {
    /// With the features `on` turned on (none: the plugin imported but off), packages made on the
    /// CPU, the work at once.
    fn new(name: &str, on: &[&str]) -> App {
        let app = App::bare(name);
        if !on.is_empty() {
            assert!(app.plugins.set_on(ID.to_owned(), true));
            for feature in on {
                assert!(app.plugins.set_switch(format!("{ID}.{feature}"), true), "{feature}");
            }
        }
        app.done();
        app
    }

    /// The feature `feature` turned on or off, and taken in.
    fn switch(&self, feature: &str, on: bool) {
        assert!(self.plugins.set_switch(format!("{ID}.{feature}"), on), "{feature}");
        self.done();
    }

    /// What the plugin was told is done: the app's work for version 1's, and version 2's own.
    fn done(&self) {
        assert!(self.folders().wait_done(Duration::from_secs(20)));
        quiet(&self.plugins);
    }

    /// What was told since this was last asked: version 1's folder out of reach, through the app,
    /// or what version 2's said.
    fn told(&self) -> Vec<String> {
        let mut told: Vec<String> = self.folders().take_notice().into_iter().collect();
        told.extend(self.plugins.hooks().take_said());
        told
    }

    /// The time-lapse video at `video`, of the artwork named `name`, exported, and the plugin's work
    /// on it done.
    fn video(&self, video: &Path, name: &str) {
        self.plugins.video_exported(video.to_string_lossy().into_owned(), name.to_owned());
        self.done();
    }

    fn bare(name: &str) -> App {
        App::bare_with(name, None)
    }

    /// Another device's app, with the features `on`, keeping its artworks in the same `folder` as
    /// the first (as a sync app keeps the two the same).
    fn sharing(name: &str, on: &[&str], folder: &Path) -> App {
        let app = App::bare_with(name, Some(folder));
        assert!(app.plugins.set_on(ID.to_owned(), true));
        for feature in on {
            assert!(app.plugins.set_switch(format!("{ID}.{feature}"), true), "{feature}");
        }
        app.done();
        app
    }

    fn bare_with(name: &str, folder: Option<&Path>) -> App {
        let edition = EDITION.get();
        let root = std::env::temp_dir().join(format!("procraft-folders-{name}-{edition:?}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = folder.map_or_else(|| root.join("synced"), Path::to_path_buf);
        std::fs::create_dir_all(&folder).unwrap();
        let plugins = Plugins::with_store(root.join("plugins").to_string_lossy().into_owned());
        match edition {
            Edition::V1 => assert_eq!(plugins.install(plugin_file()), None),
            Edition::V2 => {
                assert_eq!(plugins.install(version_2()), None);
                assert!(plugins.set_restricted(false));
                // its waits at once (the least a timer waits)
                plugins.scale_timers(0.0);
            }
        }
        let key = format!("{ID}.folder");
        assert!(plugins.set_folder(key, folder.to_string_lossy().into_owned(), "Synced".to_owned()));
        let access = Arc::new(Watched::default());
        plugins.use_folder_access(
            Arc::clone(&access) as Arc<dyn FolderAccess>,
            root.join("work").to_string_lossy().into_owned(),
        );
        plugins.use_path_access(Arc::new(PlainFolderAccess) as Arc<dyn PathFolderAccess>);
        let cpu = Arc::new(CpuPackages::default());
        plugins.folders().use_maker(Arc::clone(&cpu) as Arc<dyn MakesPackages>, AT_ONCE);
        let store = ArtworkStore::open(root.join("gallery").to_string_lossy().into_owned());
        // the gallery shown, as the app shows it first
        plugins.folders().note_gallery(PathBuf::from(store.root()));
        App { root, plugins, store, folder, access, cpu }
    }

    fn folders(&self) -> Arc<Folders> {
        self.plugins.folders()
    }

    /// A new artwork in the gallery named `name`, its layer all `colour`: its folder.
    fn artwork(&self, name: &str, colour: [u8; 4]) -> PathBuf {
        let dir = PathBuf::from(self.store.new_folder(None));
        self.save_over(&dir, name, colour);
        dir
    }

    /// The artwork in `dir` saved again as `name`, its layer all `colour` (no plugin told).
    fn save_over(&self, dir: &Path, name: &str, colour: [u8; 4]) {
        let package = self.root.join("making.procraft");
        std::fs::write(&package, package_bytes(name, colour)).unwrap();
        let s = CanvasSession::open_package(package.to_string_lossy().into_owned()).unwrap();
        s.save(dir.to_string_lossy().into_owned()).unwrap();
    }

    /// What paints the artwork in `dir` all `colour`, saves it and shuts it, each time it is done.
    fn painter(&self, dir: &Path, colour: [u8; 4]) -> impl Fn() + Send + Sync + use<> {
        let (dir, package) = (dir.to_string_lossy().into_owned(), self.root.join("painted.procraft"));
        std::fs::write(&package, package_bytes("Dragon", colour)).unwrap();
        move || {
            let s = CanvasSession::open_package(package.to_string_lossy().into_owned()).unwrap();
            s.save(dir.clone()).unwrap();
        }
    }

    /// Beside the artwork in `dir` the gallery has one other, all `colour`, brought in once: nothing
    /// comes in as the gallery is looked at again.
    fn kept_beside(&self, dir: &Path, colour: [u8; 4]) {
        let others: Vec<PathBuf> = self.gallery().into_iter().map(|(_, d)| d).filter(|d| d != dir).collect();
        assert_eq!(others.len(), 1, "{others:?}");
        assert_eq!(artwork_colour(&others[0]), colour);
        assert_eq!(self.plugins.gallery_opened(Arc::clone(&self.store)), FolderBroughtIn::default());
    }

    /// The artwork in `dir` was saved: the plugin told, as the session tells it, and its work done.
    fn saved(&self, dir: &Path) {
        self.folders().note_saved(dir);
        self.folders().artwork_saved(Weak::new(), dir);
        let event = crate::plugin_host::PluginEvent::DocumentSave;
        self.plugins.hooks().post_v2(event, &crate::project::document_saved(dir));
        self.done();
    }

    /// The folder's files, by name, with what each holds (the plugin's own note of what the devices
    /// share, `ProCraft.json`, left out: not one of the artworks').
    fn folder_files(&self) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(&self.folder)
            .unwrap()
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                name != "ProCraft.json" && !name.to_string_lossy().starts_with("ProCraft-deletion-")
                    && !name.to_string_lossy().starts_with("ProCraft-stack-deletion-") && e.path().is_file()
            })
            .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()))
            .collect()
    }

    /// The folder's artwork packages, wherever they are in it, by where they are from its top
    /// ("Stack/Dragon.procraft" and the like): what the gallery holds, as the folder keeps it.
    /// The plugin's own (its shared file, a stack's id) and anything else left out.
    fn folder_packages(&self) -> BTreeSet<String> {
        fn walk(dir: &Path, under: &str, out: &mut BTreeSet<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let at = if under.is_empty() { name.clone() } else { format!("{under}/{name}") };
                if entry.path().is_dir() {
                    walk(&entry.path(), &at, out);
                } else if at.ends_with(".procraft") {
                    out.insert(at);
                }
            }
        }
        let mut packages = BTreeSet::default();
        walk(&self.folder, "", &mut packages);
        packages
    }

    /// The gallery's artworks, in its order: their names and folders.
    fn gallery(&self) -> Vec<(String, PathBuf)> {
        self.store
            .list(None)
            .into_iter()
            .flat_map(|e| match e {
                GalleryEntry::Artwork { artwork } => vec![artwork],
                GalleryEntry::Stack { artworks, .. } => artworks,
            })
            .map(|a| (a.name, PathBuf::from(a.dir)))
            .collect()
    }

    /// The file `name` in the folder written anew as another device writes it: `bytes`, a few
    /// seconds on.
    fn written_elsewhere(&self, name: &str, bytes: &[u8]) {
        let path = self.folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The colour of the one layer of the artwork in `dir`, as it opens.
pub(crate) fn artwork_colour(dir: &Path) -> [u8; 4] {
    let s = CanvasSession::open(dir.to_string_lossy().into_owned()).unwrap();
    let mut st = s.shared.lock();
    let (w, h) = (st.doc.width(), st.doc.height());
    let (_, opened) = st.pending_pixels.pop().unwrap();
    let pixels = opened.pixels(w, h).unwrap();
    [pixels[0], pixels[1], pixels[2], pixels[3]]
}

#[test]
fn a_plugin_names_a_folder_by_its_place_and_the_first_by_id_that_names_one_is_used() {
    use crate::plugin_run::{Running, Stop};
    let naming = |hook: &str, at: i32| {
        let text = format!(r#"(module (func (export "procraft_{hook}") (result i32) (i32.const {at})))"#);
        Running::start(&wat::parse_str(text).unwrap(), &[]).unwrap()
    };
    for (hook, name) in [
        (Hook::ArtworkSaved, "artwork_saved"),
        (Hook::VideoExported, "video_exported"),
        (Hook::GalleryOpened, "gallery_opened"),
    ] {
        assert_eq!(naming(name, -1).folder(hook), Ok(None));
        assert_eq!(naming(name, -9).folder(hook), Ok(None));
        assert_eq!(naming(name, 0).folder(hook), Ok(Some(0)));
        assert_eq!(naming(name, 63).folder(hook), Ok(Some(63)));
        assert_eq!(naming(name, 64).folder(hook), Err(Stop::Nonsense), "past its controls");
    }
    assert_eq!(naming("artwork_saved", 0).folder(Hook::GalleryOpened), Ok(None), "a hook it doesn't answer");
    // each a bit of its own in a set of hooks, none another hook's
    let folders = [Hook::ArtworkSaved, Hook::VideoExported, Hook::GalleryOpened];
    let others = crate::hooks::tests::every_hook().iter().fold(0u64, |all, h| all | h.bit());
    let bits = folders.iter().fold(0u64, |all, h| all | h.bit());
    assert_eq!((bits.count_ones(), bits & others), (3, 0));
    assert_eq!(naming("artwork_saved", 0).folder(Hook::Position), Ok(None), "not a folder's hook");
    let hooks = Hooks::default();
    assert_eq!(hooks.folder(Hook::ArtworkSaved), None, "none on");
    hooks.put_on("b".to_owned(), naming("artwork_saved", 2), &[Hook::ArtworkSaved]);
    hooks.put_on("a".to_owned(), naming("artwork_saved", -1), &[Hook::ArtworkSaved]);
    assert_eq!(hooks.folder(Hook::ArtworkSaved), Some(("b".to_owned(), 2)));
    hooks.put_on("a".to_owned(), naming("artwork_saved", 1), &[Hook::ArtworkSaved]);
    assert_eq!(hooks.folder(Hook::ArtworkSaved), Some(("a".to_owned(), 1)));
    assert_eq!(hooks.folder(Hook::VideoExported), None);
}

#[test]
fn a_package_is_named_after_its_artwork_and_never_goes_over_a_file_the_app_didnt_write() {
    use ArtworkKey::Changes;
    let entry = |name: &str, size: u64, modified_ms: i64| FolderEntry {
        name: name.to_owned(),
        size,
        modified_ms,
        folder: false,
    };
    let write = |name: &str| Plan::Write(name.to_owned());
    let mut records = Records::default();
    // nothing there: its own name, as Share names it
    let listing = vec![entry("Notes.txt", 3, 1)];
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(0)), write("Dragon.procraft"));
    // someone else's of that name (case aside): one of its own beside it, never over it
    let listing = vec![entry("dragon.PROCRAFT", 10, 1), entry("Dragon_2.procraft", 10, 1)];
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(0)), write("Dragon_3.procraft"));
    // its own, as written: written over once it changed here, else left as it is
    let mine = |stamp: (u64, i64), changes: u64, named: &str| Record {
        stamp: Some(Stamp { size: stamp.0, modified: stamp.1 }),
        artwork: Some("a".to_owned()),
        artwork_key: Some(Changes(changes)),
        named: Some(named.to_owned()),
        video: false,
    };
    records.files.insert("Dragon_3.procraft".to_owned(), mine((9, 5), 4, "Dragon"));
    let mut listing = listing;
    listing.push(entry("Dragon_3.procraft", 9, 5));
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(5)), write("Dragon_3.procraft"));
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(4)), Plan::Nothing, "as it was");
    // renamed here: its file renamed, never a second one written
    assert_eq!(
        Folders::file_for(&mut records, &listing, "a", "Wyvern", Changes(4)),
        Plan::Rename {
            from: "Dragon_3.procraft".to_owned(),
            to: "Wyvern.procraft".to_owned(),
            was: "Dragon".to_owned()
        }
    );
    // written over there since (another device): unchanged here, it waits to come in; changed here
    // too, let go, never written over, a name of its own
    listing.last_mut().unwrap().modified_ms = 6;
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(4)), Plan::Nothing);
    assert_eq!(records.files.get("Dragon_3.procraft").and_then(|r| r.artwork.clone()).as_deref(), Some("a"), "kept");
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(5)), write("Dragon_4.procraft"));
    assert_eq!(records.files.get("Dragon_3.procraft").and_then(|r| r.artwork.clone()), None);
    // gone from the folder (taken away, or renamed elsewhere): not put back unless it changed here
    records.files.insert("Dragon_4.procraft".to_owned(), mine((9, 7), 4, "Dragon"));
    for _ in 0..2 {
        assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(4)), Plan::Nothing);
    }
    assert_eq!(records.files.get("Dragon_4.procraft").and_then(|r| r.artwork.clone()).as_deref(), Some("a"), "kept");
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(5)), write("Dragon_5.procraft"));
    assert!(records.files.values().all(|r| r.artwork.is_none()), "let go once it changed");
    // noted before names were: renamed by its file's name
    let old = Record { named: None, ..mine((9, 8), 1, "") };
    records.files.insert("Dragon_5.procraft".to_owned(), old);
    listing.push(entry("Dragon_5.procraft", 9, 8));
    assert_eq!(Folders::file_for(&mut records, &listing, "a", "Dragon", Changes(1)), Plan::Nothing);
    assert!(matches!(Folders::file_for(&mut records, &listing, "a", "Wyvern", Changes(1)), Plan::Rename { .. }));
    assert!(named_after("Dragon_12.procraft", "Dragon", "_", "procraft"));
    assert!(!named_after("Dragon_x.procraft", "Dragon", "_", "procraft"));
    assert!(!named_after("Dragon.png", "Dragon", "_", "procraft"));
}

#[test]
fn what_was_noted_reads_leniently_and_another_folder_starts_afresh() {
    let dir = std::env::temp_dir().join(format!("procraft-folders-noted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let target =
        Target { key: format!("{ID}.folder"), location: "here".to_owned(), records: Some(dir.join("noted.json")) };
    let mut records = Records { location: "here".to_owned(), ..Records::default() };
    records.files.insert(
        "A.procraft".to_owned(),
        Record {
            stamp: Some(Stamp { size: 1, modified: 2 }),
            artwork: Some("x".to_owned()),
            artwork_key: Some(ArtworkKey::Changes(3)),
            named: Some("A".to_owned()),
            video: false,
        },
    );
    // noted by a version before changes were counted: by the artwork's file's stamp
    records.files.insert(
        "B.procraft".to_owned(),
        Record {
            stamp: Some(Stamp { size: 7, modified: 8 }),
            artwork: Some("y".to_owned()),
            artwork_key: Some(ArtworkKey::Saved(Stamp { size: 3, modified: 4 })),
            ..Record::default()
        },
    );
    records.files.insert(
        "A time-lapse.mp4".to_owned(),
        Record { stamp: Some(Stamp { size: 5, modified: 6 }), video: true, ..Record::default() },
    );
    assert!(records.write(&target));
    assert_eq!(Records::read(&target), records);
    // one bad field costs only itself; an entry with nothing that reads goes
    std::fs::write(
        dir.join("noted.json"),
        r#"{"location":"here","files":{"A.procraft":{"size":"one","modified_ms":2,"artwork":"x"},"B":{"video":1},"C":7}}"#,
    )
    .unwrap();
    let read = Records::read(&target);
    assert_eq!(read.files.len(), 1);
    assert_eq!(read.files.get("A.procraft").map(|r| (r.stamp, r.artwork.clone())), Some((None, Some("x".to_owned()))));
    // unreadable, or another folder's: nothing known, so nothing there is written over
    std::fs::write(dir.join("noted.json"), b"{ not json").unwrap();
    assert!(Records::read(&target).files.is_empty());
    assert!(records.write(&target));
    assert!(Records::read(&Target { location: "elsewhere".to_owned(), ..target }).files.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn twenty_saves_keep_one_whole_package_in_the_folder() {
    on_both(|_edition| {
        let app = App::new("twenty", &["keep_artworks"]);
        let dir = app.artwork("Dragon", [200, 10, 10, 255]);
        let mut colours = BTreeSet::new();
        for i in 0..20u8 {
            app.save_over(&dir, "Dragon", [i * 10, 255 - i * 10, 7, 255]);
            app.saved(&dir);
            let files = app.folder_files();
            assert_eq!(files.keys().collect::<Vec<_>>(), ["Dragon.procraft"], "save {i}");
            // whole and readable, as the artwork now is
            let (name, colour) = package_says(files.get("Dragon.procraft").unwrap());
            assert_eq!(name, "Dragon");
            colours.insert(colour);
        }
        let writes = app.access.writes.load(Ordering::Relaxed);
        println!(
            "20 saves: {writes} packages written, {} distinct, {} made",
            colours.len(),
            app.cpu.made.load(Ordering::Relaxed)
        );
        assert_eq!(writes, 20);
        assert_eq!(colours.len(), 20, "each package was the artwork as saved");
        // nothing half written left beside it, in the folder or where packages are made
        assert_eq!(app.folder_files().len(), 1, "the whole package once (its shared file isn't an artwork's)");
        assert_eq!(std::fs::read_dir(app.root.join("work")).map_or(0, Iterator::count), 0);
    });
}

/// Set (to anything), the test below leaves the folders' work unguarded, as it was: for checking
/// that it sees the fault, which it must then fail.
const FOLDERS_UNGUARDED: &str = "PROCRAFT_FOLDERS_UNGUARDED";

/// A piece of the folders' work that panics is not the last done: the panic ended their thread
/// with the piece still said to run and the thread to be there, so no artwork was kept in a
/// plugin's folder again until the app started anew. Here the first save's package panics: it is
/// let go, the work is over at once, and the next save is kept.
#[test]
fn a_piece_of_the_folders_work_that_panics_is_not_the_last_done() {
    let app = App::new("panic", &["keep_artworks"]);
    let timing = Timing { settle: Duration::from_millis(50), longest: Duration::from_secs(5), ..AT_ONCE };
    app.folders().use_maker(Arc::clone(&app.cpu) as Arc<dyn MakesPackages>, timing);
    app.folders().panic_next(1, std::env::var_os(FOLDERS_UNGUARDED).is_some());
    let dir = app.artwork("Panicked", [1, 2, 3, 255]);
    let started = Instant::now();
    app.folders().artwork_saved(Weak::new(), &dir);
    assert!(app.folders().wait_done(Duration::from_secs(10)), "the work never ended after a panic");
    let ended = started.elapsed();
    assert_eq!((app.cpu.made.load(Ordering::Relaxed), app.folder_files().len()), (0, 0));
    app.folders().artwork_saved(Weak::new(), &dir);
    assert!(app.folders().wait_done(Duration::from_secs(10)), "the next save's work never ended");
    assert_eq!((app.cpu.made.load(Ordering::Relaxed), app.folder_files().len()), (1, 1), "the next save not kept");
    println!("a piece of the folders' work panicked: over in {} ms, the next save kept", ended.as_millis());
}

#[test]
fn saves_close_together_are_one_package_once_they_stop() {
    let app = App::new("settle", &["keep_artworks"]);
    let timing = Timing { settle: Duration::from_millis(150), longest: Duration::from_secs(5), ..AT_ONCE };
    app.folders().use_maker(Arc::clone(&app.cpu) as Arc<dyn MakesPackages>, timing);
    let dir = app.artwork("Settled", [1, 2, 3, 255]);
    let started = Instant::now();
    for _ in 0..20 {
        app.folders().artwork_saved(Weak::new(), &dir);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.folders().wait_done(Duration::from_secs(10)));
    let made = app.cpu.made.load(Ordering::Relaxed);
    println!("20 saves 10 ms apart: {made} package, written {:?} after the first", started.elapsed());
    assert_eq!(made, 1);
    assert_eq!(app.folder_files().len(), 1);
}

#[test]
fn a_write_that_fails_leaves_the_last_good_package() {
    on_both(|edition| {
        let app = App::new("failed", &["keep_artworks"]);
        let dir = app.artwork("Kept", [10, 20, 30, 255]);
        app.saved(&dir);
        let good = app.folder_files();
        assert_eq!(good.len(), 1);
        app.access.fail_writes.store(true, Ordering::Relaxed);
        for i in 0..5u8 {
            app.save_over(&dir, "Kept", [i, i, i, 255]);
            app.saved(&dir);
            // byte for byte as it was, readable, and nothing half written beside it
            assert_eq!(app.folder_files(), good, "failed write {i}");
            assert_eq!(package_says(good.values().next().unwrap()).0, "Kept");
        }
        let told = app.told();
        if edition == Edition::V2 {
            assert_eq!(told.len(), 1);
            assert!(told[0].contains("couldn't be pushed"));
        } else {
            assert!(told.is_empty());
        }
        app.access.fail_writes.store(false, Ordering::Relaxed);
        app.save_over(&dir, "Kept", [99, 98, 97, 255]);
        app.saved(&dir);
        assert_ne!(app.folder_files(), good, "written again once writes work");
        assert_eq!(app.access.writes.load(Ordering::Relaxed), 7);
    });
}

#[test]
fn a_package_dropped_into_the_folder_comes_into_the_gallery_once() {
    on_both(|edition| {
        let app = App::new("dropped", &["bring_in"]);
        let mine = app.artwork("Already here", [5, 5, 5, 255]);
        app.written_elsewhere("From_the_phone.procraft", &package_bytes("From the phone", [0, 128, 255, 255]));
        app.written_elsewhere("notes.txt", b"not a package");
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.added, brought.updated, brought.copies, brought.notice), (1, 0, 0, None));
        let gallery = app.gallery();
        assert_eq!(gallery.len(), 2);
        let (_, new) = gallery.iter().find(|(n, _)| n == "From the phone").unwrap();
        assert_eq!(artwork_colour(new), [0, 128, 255, 255]);
        assert!(gallery.iter().any(|(_, d)| *d == mine));
        // opened again: nothing new, nothing twice
        for _ in 0..3 {
            assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
        }
        assert_eq!(app.gallery().len(), 2);
        // deleted from the gallery, it stays deleted until it changes there
        app.store.delete(new.to_string_lossy().into_owned());
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)).added, 0);
        app.written_elsewhere("From_the_phone.procraft", &package_bytes("From the phone", [1, 2, 3, 255]));
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)).added, 1);
        // version 1 reads it twice (once to bring it in, once when it changed there); version 2
        // also hashes what it brings in (the same bytes again under a fresh time aren't a change),
        // and asks what the devices share of it before it takes a file it has no note of
        let reads = app.access.reads.load(Ordering::Relaxed);
        match edition {
            Edition::V1 => assert_eq!(reads, 2),
            Edition::V2 => assert_eq!(reads, 6),
        }
    });
}

/// Brought in on a thread with an iPad dispatch queue's stack (512 KB; an Android thread has 1 MB),
/// as the apps bring artworks in as the gallery opens.
#[test]
fn a_package_comes_in_on_a_queues_small_stack() {
    on_both(|_edition| {
        let app = App::new("small-stack", &["bring_in"]);
        app.written_elsewhere("Small.procraft", &package_bytes("Small", [3, 4, 5, 255]));
        let (plugins, store) = (Arc::clone(&app.plugins), Arc::clone(&app.store));
        let brought = std::thread::Builder::new()
            .name("bringing in on a 512 KB stack".into())
            .stack_size(512 * 1024)
            .spawn(move || plugins.gallery_opened(store))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(brought.added, 1);
    });
}

#[test]
fn newer_there_comes_in_over_the_gallerys_copy_in_its_place() {
    on_both(|_edition| {
        let app = App::new("newer", &["keep_artworks", "bring_in"]);
        let first = app.artwork("First", [1, 1, 1, 255]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        let last = app.artwork("Last", [3, 3, 3, 255]);
        app.saved(&dragon);
        let order = |app: &App| app.gallery().into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        let before = order(&app);
        assert_eq!(before, ["Last", "Dragon", "First"]);
        // the app's own package is no change: nothing comes in
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
        // another device painted on it
        app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
        assert_eq!(order(&app), before, "in its place");
        let now = app.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1;
        assert_ne!(now, dragon);
        assert!(!dragon.exists());
        assert_eq!(artwork_colour(&now), [40, 50, 60, 255]);
        assert!(first.exists() && last.exists());
        // and from then on it is the one written there, over the same file
        app.save_over(&now, "Dragon", [7, 8, 9, 255]);
        app.saved(&now);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Dragon.procraft"]);
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    });
}

/// An artwork opened while its newer package is read out of the folder (the gallery was looked at
/// before that) is never brought in over: its folder stays, and what came is kept beside it.
#[test]
fn an_artwork_opened_while_its_newer_package_is_read_is_not_brought_in_over() {
    on_both(|_edition| {
        let app = App::new("opened-meanwhile", &["keep_artworks", "bring_in"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
        let open = CanvasSession::open(dragon.to_string_lossy().into_owned()).unwrap();
        let (dir, session) = (dragon.clone(), Arc::downgrade(&open));
        let meanwhile: Box<dyn Fn() + Send + Sync> = Box::new(move || opened(&dir, session.clone()));
        *app.access.while_reading.lock().unwrap() = Some(meanwhile);
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        *app.access.while_reading.lock().unwrap() = None;
        assert_eq!((brought.updated, brought.copies), (0, 1));
        assert!(dragon.exists(), "the open artwork's folder was taken away");
        assert_eq!(artwork_colour(&dragon), [2, 2, 2, 255]);
        app.kept_beside(&dragon, [40, 50, 60, 255]);
    });
}

/// One painted on, saved and shut again while its newer package is read out of the folder is no
/// longer as the two were: what was painted stays, and what came is kept beside it.
#[test]
fn an_artwork_painted_on_while_its_newer_package_is_read_keeps_what_was_painted() {
    on_both(|_edition| {
        let app = App::new("painted-meanwhile", &["keep_artworks", "bring_in"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
        let paints = app.painter(&dragon, [11, 12, 13, 255]);
        *app.access.while_reading.lock().unwrap() = Some(Box::new(paints));
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        *app.access.while_reading.lock().unwrap() = None;
        assert_eq!((brought.updated, brought.copies), (0, 1));
        assert_eq!(artwork_colour(&dragon), [11, 12, 13, 255]);
        app.kept_beside(&dragon, [40, 50, 60, 255]);
    });
}

/// A plugin's move of an artwork orders the gallery as the app's own drag does: the order file kept,
/// the same artwork seen again where it was put, and one into a stack counted from its place there.
#[test]
fn a_plugins_move_orders_the_gallery_as_a_drag_does() {
    use craft_plugin_host::documents::{DocumentAccess, DocumentError};
    let app = App::new("plugin-move", &[]);
    let (dragon, other, third) = (
        app.artwork("Dragon", [2, 2, 2, 255]),
        app.artwork("Other", [3, 3, 3, 255]),
        app.artwork("Third", [4, 4, 4, 255]),
    );
    let folders = app.folders();
    folders.note_gallery(PathBuf::from(app.store.root()));
    let documents = crate::documents::AppDocuments { folders: &folders, open: None };
    let (dragon_id, other_id) = (folder_name(&dragon), folder_name(&other));
    let order = || documents.list().unwrap().iter().map(|d| d.name.clone()).collect::<Vec<_>>();
    assert_eq!(order(), ["Third", "Other", "Dragon"]);

    // Dragon (last, a new artwork goes first) to the front, by its place there
    documents.reorder(&dragon_id, None, 0).unwrap();
    assert_eq!(order(), ["Dragon", "Third", "Other"]);
    // and to the end again
    documents.reorder(&dragon_id, None, 2).unwrap();
    assert_eq!(order(), ["Third", "Other", "Dragon"]);
    // past either end is kept within the order
    documents.reorder(&other_id, None, 99).unwrap();
    assert_eq!(order(), ["Third", "Dragon", "Other"]);
    // no such artwork
    assert!(matches!(documents.reorder("zz", None, 0), Err(DocumentError::NotFound(_))));
    let _ = third;
}

/// A plugin makes a stack of artworks, names it, sees it listed, moves an artwork out of it and in
/// again, and what isn't so is refused.
#[test]
fn a_plugin_makes_and_names_a_stack_and_moves_out_of_it() {
    use craft_plugin_host::documents::{DocumentAccess, DocumentError, StackEntry};
    let app = App::new("plugin-stack", &[]);
    let (dragon, other, third) = (
        app.artwork("Dragon", [2, 2, 2, 255]),
        app.artwork("Other", [3, 3, 3, 255]),
        app.artwork("Third", [4, 4, 4, 255]),
    );
    let folders = app.folders();
    folders.note_gallery(PathBuf::from(app.store.root()));
    let documents = crate::documents::AppDocuments { folders: &folders, open: None };
    let (dragon_id, other_id) = (folder_name(&dragon), folder_name(&other));

    // made of two, named, where its first was (last: a new artwork goes first)
    let stack = documents.make_stack(&[dragon_id.as_str(), other_id.as_str()], Some("Sketched"), None).unwrap();
    assert_eq!(stack, StackEntry { stack: stack.stack.clone(), name: "Sketched".into() });
    assert_eq!(documents.stacks().unwrap(), vec![StackEntry { stack: stack.stack.clone(), name: "Sketched".into() }]);
    let listed = documents.list().unwrap();
    assert_eq!(listed[0].name, "Third");
    assert_eq!(listed[1].stack.as_deref(), Some(stack.stack.as_str()));
    assert_eq!(listed[2].stack.as_deref(), Some(stack.stack.as_str()));
    // the stack's own order: as the gallery's was
    let inside = || -> Vec<String> {
        documents
            .list()
            .unwrap()
            .iter()
            .filter(|d| d.stack.as_deref() == Some(stack.stack.as_str()))
            .map(|d| d.name.clone())
            .collect()
    };
    assert_eq!(inside(), ["Other", "Dragon"]);

    // named again
    documents.rename_stack(&stack.stack, "Drafts").unwrap();
    assert_eq!(documents.stacks().unwrap()[0].name, "Drafts");

    // Dragon out of the stack, to the gallery's top, and back in at its end
    documents.reorder(&dragon_id, Some(""), 0).unwrap();
    let listed = documents.list().unwrap();
    assert_eq!(listed[0].name, "Dragon");
    assert!(listed[0].stack.is_none());
    documents.reorder(&dragon_id, Some(&stack.stack), 99).unwrap();
    assert_eq!(inside(), ["Other", "Dragon"]);

    // what isn't so: no such artwork or stack, nothing to hold
    assert!(matches!(documents.make_stack(&["zz"], None, None), Err(DocumentError::NotFound(_))));
    assert!(matches!(documents.rename_stack("zz", "X"), Err(DocumentError::NotFound(_))));
    assert!(matches!(documents.make_stack(&[], None, None), Err(DocumentError::Failed(_))));
    let _ = third;
}

/// A stack's artworks are kept in a folder of the folder's, named after the stack; another device's
/// gallery brings them in and makes the stack for them, and the stacks' order is kept again as the
/// gallery opens.
#[test]
fn a_stacks_artworks_are_kept_in_its_folder_and_come_back_into_it() {
    EDITION.set(Edition::V2);
    struct Heard;
    static HEARD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    impl log::Log for Heard {
        fn enabled(&self, meta: &log::Metadata) -> bool {
            meta.level() <= log::Level::Warn
        }
        fn log(&self, record: &log::Record) {
            HEARD.lock().unwrap().push(format!("{}", record.args()));
        }
        fn flush(&self) {}
    }
    let _ = log::set_logger(&Heard);
    log::set_max_level(log::LevelFilter::Warn);
    let app = App::new("stacked-folder", &["keep_artworks", "bring_in"]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    // (stacking moved their folders into the stack's)
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.done();
    // the folder has a folder for the stack, its file in it
    let kept = app.folder.join("Stack");
    assert!(
        kept.join("Dragon.procraft").is_file(),
        "heard {:?} folder {:?}",
        HEARD.lock().unwrap(),
        std::fs::read_dir(app.folder.clone())
            .map(|d| d.flatten().map(|e| e.file_name().to_owned()).collect::<Vec<_>>())
    );
    assert!(!app.folder.join("Dragon.procraft").exists(), "at the top it never was");

    // another device's gallery brings them in: the stack made for them, its files in it (its
    // app's start look brought them in; the gallery's first look brings nothing more)
    let shared = App::sharing("stacked-shared", &["bring_in"], &app.folder);
    assert_eq!(shared.gallery().len(), 2, "{:?}", shared.gallery());
    assert_eq!(shared.plugins.gallery_opened(Arc::clone(&shared.store)), FolderBroughtIn::default());
    let stacks: Vec<(String, Vec<String>)> = shared
        .store
        .list(None)
        .into_iter()
        .filter_map(|e| match e {
            GalleryEntry::Stack { name, artworks, .. } => {
                Some((name, artworks.iter().map(|a| a.name.clone()).collect()))
            }
            GalleryEntry::Artwork { .. } => None,
        })
        .collect();
    assert_eq!(stacks, vec![("Stack".to_owned(), vec!["Dragon".to_owned(), "Other".to_owned()])]);

    // the stacks' order kept again: Dragon (changed there) over Other's place in it
    app.written_elsewhere("Stack/Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
    let brought = shared.plugins.gallery_opened(Arc::clone(&shared.store));
    assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
    let dragon = {
        let gallery = shared.gallery();
        gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone()
    };
    let inside = |app: &App| {
        app.store
            .list(None)
            .into_iter()
            .filter_map(|e| match e {
                GalleryEntry::Stack { artworks, .. } => Some(artworks.into_iter().map(|a| a.name).collect::<Vec<_>>()),
                GalleryEntry::Artwork { .. } => None,
            })
            .next()
            .unwrap_or_default()
    };
    assert_eq!(inside(&shared), vec!["Dragon", "Other"], "as the folder noted it");
    assert_eq!(artwork_colour(&dragon), [40, 50, 60, 255]);
}

/// A stack renamed here, its folder in the storage folder follows: at the next keep the folder is
/// renamed, its files with it, its own id with them (the same it always was).
#[test]
fn a_stack_renamed_here_has_its_folder_renamed_with_its_files() {
    EDITION.set(Edition::V2);
    let app = App::new("stack-renamed-here", &["keep_artworks"]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.done();
    assert!(app.folder.join("Stack").join("Dragon.procraft").is_file());
    assert!(app.folder.join("Stack").join("Stack.json").is_file(), "its own id, with it");

    // named Fables: the folder follows, its files and its id with it
    app.store.rename_stack(stack, "Fables".into());
    app.saved(&dragon);
    app.done();
    assert!(
        app.folder.join("Fables").join("Dragon.procraft").is_file(),
        "its files with it; at {:?}",
        std::fs::read_dir(&app.folder)
            .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>())
    );
    assert!(app.folder.join("Fables").join("Stack.json").is_file(), "its id with it");
    assert!(!app.folder.join("Stack").exists(), "the old name gone");
    let id = {
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(app.folder.join("Fables").join("Stack.json")).unwrap()).unwrap();
        json["id"].as_str().unwrap().to_owned()
    };
    assert_eq!(id.len(), 36, "128 bits of it, nothing of the name in it");
    assert!(!id.to_lowercase().contains("fables") && !id.to_lowercase().contains("stack"));

    // nothing new at the next look, the files where they are now noted as they were
    app.switch("bring_in", true);
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert_eq!(app.gallery().len(), 2);

    // and the folder follows another device's rename of the stack, by the id: the sync app has
    // carried the folder's rename itself (the folder here is already as it was named there)
    let shared = json!({
        "stacks": { "Legends": { "stack": "", "name": "Legends", "id": id } },
        "order": serde_json::Value::Null,
    });
    std::fs::write(app.folder.join("ProCraft.json"), shared.to_string()).unwrap();
    std::fs::rename(app.folder.join("Fables"), app.folder.join("Legends")).unwrap();
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!(brought, FolderBroughtIn::default());
    assert!(app.folder.join("Legends").join("Dragon.procraft").is_file());
    assert!(!app.folder.join("Fables").exists());
    // still the same stack of the gallery's: saved, its file written where the folder now has it
    app.save_over(&dragon, "Dragon", [7, 7, 7, 255]);
    app.saved(&dragon);
    assert!(app.folder.join("Legends").join("Dragon.procraft").is_file());
    assert_eq!(app.gallery().len(), 2, "no second Dragon");
}

/// A stack renamed here with no document saved in it since still has its folder renamed when the
/// gallery is looked at: the look goes both ways (what a keep would have done, without the save).
#[test]
fn a_stack_renamed_without_a_save_is_followed_when_the_gallery_is_looked_at() {
    EDITION.set(Edition::V2);
    let app = App::new("renamed-quiet", &["keep_artworks", "bring_in"]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.done();
    assert!(app.folder.join("Stack").join("Dragon.procraft").is_file());

    // named Fables, nothing saved since: the folder follows at the look, its files and its id with it
    app.store.rename_stack(stack.clone(), "Fables".into());
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert!(app.folder.join("Fables").join("Dragon.procraft").is_file());
    assert!(app.folder.join("Fables").join("Stack.json").is_file(), "its id with it");
    assert!(!app.folder.join("Stack").exists(), "the old name gone");

    // named Legends, and its card's Pull asked (the command the card's row runs): the same,
    // without the gallery being opened
    app.store.rename_stack(stack, "Legends".into());
    assert!(app.plugins.run_plugin_command(&format!("{ID}:pull"), json!({})));
    app.done();
    assert!(app.folder.join("Legends").join("Dragon.procraft").is_file());
    assert!(!app.folder.join("Fables").exists(), "the old name gone");
    // nothing came in or went out of the gallery for it
    assert_eq!(app.gallery().len(), 2);
    // and the artwork still kept there is still its own: saved, written where the folder is now
    app.save_over(&dragon, "Dragon", [7, 7, 7, 255]);
    app.saved(&dragon);
    assert!(app.folder.join("Legends").join("Dragon.procraft").is_file());
    assert!(!app.folder.join("Stack").exists());
    assert_eq!(app.gallery().len(), 2, "no second Dragon");
}

/// A stack made in the app: its artworks kept in its folder of the folder's, and the folder's
/// packages the gallery's exactly — the same files by where they are, as many in the folder as the
/// gallery holds, and nothing else beside (the plugin's own kept of the count).
#[test]
fn a_stack_made_in_the_app_keeps_exactly_the_gallerys_files_in_the_folder() {
    EDITION.set(Edition::V2);
    let app = App::new("stack-exact", &["keep_artworks", "bring_in"]);
    let (dragon, other, third) = (
        app.artwork("Dragon", [2, 2, 2, 255]),
        app.artwork("Other", [3, 3, 3, 255]),
        app.artwork("Third", [4, 4, 4, 255]),
    );
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.saved(&third);
    app.done();

    // exactly the gallery's files, where the folder keeps them: the stack's two in its folder of
    // the folder's, Third's at the top, nothing else
    let packages = app.folder_packages();
    assert_eq!(
        packages,
        BTreeSet::from([
            "Stack/Dragon.procraft".to_owned(),
            "Stack/Other.procraft".to_owned(),
            "Third.procraft".to_owned(),
        ]),
        "{packages:?}"
    );
    assert_eq!(packages.len(), app.gallery().len(), "as many in the folder as the gallery holds");
    // the stack's own, with it, and no other bookkeeping in it
    assert!(app.folder.join("Stack").join("Stack.json").is_file());
    let in_stack = std::fs::read_dir(app.folder.join("Stack"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(in_stack, BTreeSet::from(["Dragon.procraft".to_owned(), "Other.procraft".to_owned(), "Stack.json".to_owned()]));

    // a third artwork of the stack's, saved: the folder takes exactly it, the count still the
    // gallery's
    let new = app.artwork("Fourth", [5, 5, 5, 255]);
    app.store.move_entry(new.to_string_lossy().into_owned(), 0, Some(stack.clone()));
    app.done();
    app.saved(&new);
    app.done();
    let packages = app.folder_packages();
    assert_eq!(
        packages,
        BTreeSet::from([
            "Stack/Dragon.procraft".to_owned(),
            "Stack/Other.procraft".to_owned(),
            "Stack/Fourth.procraft".to_owned(),
            "Third.procraft".to_owned(),
        ]),
        "{packages:?}"
    );
    assert_eq!(packages.len(), app.gallery().len(), "as many in the folder as the gallery holds");
}

#[test]
fn push_moves_existing_packages_into_and_out_of_a_stack() {
    EDITION.set(Edition::V2);
    let app = App::new("push-stack-moves", &["keep_artworks"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    let third = app.artwork("Third", [4, 4, 4, 255]);
    for artwork in [&dragon, &other, &third] {
        app.saved(artwork);
    }
    let dragon_bytes = std::fs::read(app.folder.join("Dragon.procraft")).unwrap();
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let push = || {
        assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
        app.done();
    };
    push();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Stack/Dragon.procraft".into(), "Stack/Other.procraft".into(), "Third.procraft".into()])
    );
    assert_eq!(std::fs::read(app.folder.join("Stack/Dragon.procraft")).unwrap(), dragon_bytes);

    let dragon = app.gallery().into_iter().find(|(name, _)| name == "Dragon").unwrap().1;
    app.store.move_entry(dragon.to_string_lossy().into_owned(), 0, Some(app.store.root()));
    app.store.move_entry(third.to_string_lossy().into_owned(), 0, Some(stack));
    push();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Dragon.procraft".into(), "Stack/Other.procraft".into(), "Stack/Third.procraft".into()])
    );
    assert_eq!(std::fs::read(app.folder.join("Dragon.procraft")).unwrap(), dragon_bytes);
}

#[test]
fn push_reports_and_retries_a_stack_move_that_the_folder_refused() {
    EDITION.set(Edition::V2);
    let app = App::new("push-stack-refused", &["keep_artworks"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    app.saved(&dragon);
    app.saved(&other);
    app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    app.access.fail_renames.store(true, Ordering::Relaxed);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(app.told().iter().any(|message| message.contains("2 failed")));
    assert_eq!(app.folder_packages(), BTreeSet::from(["Dragon.procraft".into(), "Other.procraft".into()]));

    app.access.fail_renames.store(false, Ordering::Relaxed);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(app.folder_packages(), BTreeSet::from(["Stack/Dragon.procraft".into(), "Stack/Other.procraft".into()]));
}

#[test]
fn manual_sync_reports_a_refused_stack_folder_rename() {
    EDITION.set(Edition::V2);
    let app = App::new("stack-rename-feedback", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    for (_, artwork) in app.gallery() {
        app.saved(&artwork);
    }
    app.store.rename_stack(stack, "Fables".into());
    app.access.fail_renames.store(true, Ordering::Relaxed);
    for action in ["push", "pull"] {
        assert!(app.plugins.plugin_command_brought(&format!("{ID}:{action}")).is_some());
        app.done();
        let notice = app.plugins.take_plugin_notice().unwrap();
        assert!(!notice.contains("0 failed"), "{notice}");
    }
    assert!(app.folder.join("Stack/Dragon.procraft").exists());
    assert!(!app.folder.join("Fables").exists());
}

#[test]
fn a_folder_move_never_replaces_an_existing_destination() {
    let app = App::new("move-destination-exists", &[]);
    let source = app.folder.join("source.procraft");
    let destination = app.folder.join("destination.procraft");
    std::fs::write(&source, b"source").unwrap();
    std::fs::write(&destination, b"destination").unwrap();
    assert!(PlainFolderAccess
        .rename(app.folder.to_string_lossy().into_owned(), "source.procraft".into(), "destination.procraft".into())
        .is_err());
    assert_eq!(std::fs::read(source).unwrap(), b"source");
    assert_eq!(std::fs::read(destination).unwrap(), b"destination");
}

/// A stack's folder renamed outside the apps (by the sync app, or by hand in the Files app), its
/// own id with it in its `Stack.json`: the gallery's stack follows the folder's new name, nothing
/// brought in again, and the files where the folder now has them.
#[test]
fn a_stack_folder_renamed_outside_the_apps_is_followed_not_brought_in_again() {
    EDITION.set(Edition::V2);
    let app = App::new("renamed-external", &["keep_artworks", "bring_in"]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    let _stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.done();
    assert_eq!(app.folder_packages().len(), app.gallery().len());

    // renamed outside the apps: the folder's name changed, its files and its id with it, nothing
    // said to the app about it
    std::fs::rename(app.folder.join("Stack"), app.folder.join("Tales")).unwrap();
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!(brought, FolderBroughtIn::default(), "followed, nothing brought in: {brought:?}");
    assert_eq!(app.gallery().len(), 2, "nothing twice");
    // the gallery's stack named as its folder now is, its artworks still in it
    let stacks: Vec<(String, Vec<String>)> = app
        .store
        .list(None)
        .into_iter()
        .filter_map(|e| match e {
            GalleryEntry::Stack { name, artworks, .. } => {
                Some((name, artworks.iter().map(|a| a.name.clone()).collect()))
            }
            GalleryEntry::Artwork { .. } => None,
        })
        .collect();
    assert_eq!(stacks, vec![("Tales".to_owned(), vec!["Other".to_owned(), "Dragon".to_owned()])], "{stacks:?}");
    // and the files where the folder now has them, as many as the gallery holds
    let packages = app.folder_packages();
    assert_eq!(
        packages,
        BTreeSet::from(["Tales/Dragon.procraft".to_owned(), "Tales/Other.procraft".to_owned()]),
        "{packages:?}"
    );
    assert_eq!(packages.len(), app.gallery().len(), "as many in the folder as the gallery holds");

    // saved here as it was: written where the folder now has it, never a second file
    app.save_over(&dragon, "Dragon", [7, 7, 7, 255]);
    app.saved(&dragon);
    assert!(app.folder.join("Tales").join("Dragon.procraft").is_file());
    assert!(!app.folder.join("Stack").exists(), "the old name not put back");
    assert_eq!(app.folder_packages().len(), app.gallery().len(), "as many in the folder as the gallery holds");
    // the gallery looked at again: still nothing twice
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert_eq!(app.gallery().len(), 2);
}

/// The folder picked again (this device's notes of it gone with it), its gallery as it was: what
/// the devices shared of the folder's files says of each, and nothing comes in twice for what the
/// gallery already has as it is.
#[test]
fn a_folder_picked_again_with_its_gallery_kept_brings_nothing_twice() {
    EDITION.set(Edition::V2);
    let app = App::new("picked-again", &["keep_artworks", "bring_in"]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    let _stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    let (dragon, other) = {
        let gallery = app.gallery();
        (
            gallery.iter().find(|(n, _)| n == "Dragon").unwrap().1.clone(),
            gallery.iter().find(|(n, _)| n == "Other").unwrap().1.clone(),
        )
    };
    app.saved(&dragon);
    app.saved(&other);
    app.done();
    let before = app.gallery();

    // the same folder picked again: the notes of it gone with the picking
    assert!(app.plugins.set_folder(
        format!("{ID}.folder"),
        app.folder.to_string_lossy().into_owned(),
        "Synced".to_owned()
    ));
    app.done();
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!(
        (brought.added, brought.updated, brought.copies),
        (0, 0, 0),
        "what the gallery has, as the folder has it"
    );
    assert_eq!(app.gallery(), before, "nothing twice");
    // and the two are still the app's own: saved, written over what is theirs, not beside it
    app.save_over(&dragon, "Dragon", [7, 7, 7, 255]);
    app.saved(&dragon);
    app.done();
    let files = |folder: &Path| {
        std::fs::read_dir(folder.join("Stack"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file() && e.file_name() != "Stack.json")
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(files(&app.folder), ["Dragon.procraft", "Other.procraft"], "over its own, not beside it");
    assert_eq!(app.gallery().len(), 2, "no second Dragon");
    let _ = other;
}

/// The devices' shared say of the folder's files is what makes that work: two devices, one of
/// which never wrote a file, agreeing on it by what it holds.
#[test]
fn two_devices_agree_on_what_each_holds_by_what_they_share() {
    EDITION.set(Edition::V2);
    let app = App::new("agree", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);
    app.done();

    // another device, the same folder, a gallery of its own: what it never wrote comes in as its
    // own, and what the devices share of it goes with the folder's file
    let shared = App::sharing("agree-shared", &["keep_artworks", "bring_in"], &app.folder);
    // (its app's start look brought it in; the gallery's first look brings nothing more)
    assert_eq!(shared.gallery().len(), 1);
    assert_eq!(shared.plugins.gallery_opened(Arc::clone(&shared.store)), FolderBroughtIn::default());
    shared.done();
    // written back: the folder's file says what the other device's document is
    let shared_says = || -> String {
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(app.folder.join("ProCraft.json")).unwrap_or_default())
                .unwrap_or(serde_json::Value::Null);
        if json.is_null() {
            eprintln!(
                "NO SHARED; folder at {:?}",
                std::fs::read_dir(&app.folder)
                    .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>())
            );
        }
        json["files"]["Dragon.procraft"].to_string()
    };
    let theirs = shared_says();
    assert!(theirs.contains(r#""digest""#) && theirs.contains(r#""named":"Dragon""#), "{theirs}");

    // the same bytes again under a fresh time on the other device's gallery (a copy of its file
    // made there): not a change, by what the devices share
    let file = app.folder.join("Dragon.procraft");
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    assert_eq!(shared.plugins.gallery_opened(Arc::clone(&shared.store)), FolderBroughtIn::default());
    assert_eq!(shared.gallery().len(), 1, "the copy isn't a change");

    // and it stays said after the other device kept its own again (the two write the same of it)
    shared.save_over(
        &shared.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1,
        "Dragon",
        [70, 80, 90, 255],
    );
    shared.saved(&shared.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1);
    shared.done();
    assert_ne!(shared_says(), theirs, "what it holds now, said");
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)).updated, 1, "the newer comes in here");
}

/// A folder of documents made outside the apps (a hand, another device's older app) comes in as a
/// stack of the gallery's: its own id made for it, its files brought in, nothing twice.
#[test]
fn a_folder_made_outside_the_apps_is_adopted_as_a_stack() {
    EDITION.set(Edition::V2);
    let app = App::new("adopted", &["bring_in"]);
    let by_hand = app.folder.join("By hand");
    std::fs::create_dir_all(&by_hand).unwrap();
    std::fs::write(by_hand.join("Found.procraft"), package_bytes("Found", [9, 8, 7, 255])).unwrap();
    std::fs::write(by_hand.join("notes.txt"), b"not a package").unwrap();
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!(brought.added, 1);
    assert!(by_hand.join("Stack.json").is_file(), "its own id made for it");
    let stacks: Vec<(String, Vec<String>)> = app
        .store
        .list(None)
        .into_iter()
        .filter_map(|e| match e {
            GalleryEntry::Stack { name, artworks, .. } => {
                Some((name, artworks.iter().map(|a| a.name.clone()).collect()))
            }
            GalleryEntry::Artwork { .. } => None,
        })
        .collect();
    assert_eq!(stacks, vec![("By hand".to_owned(), vec!["Found".to_owned()])]);
    // not twice
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert_eq!(app.gallery().len(), 1);
}

/// A copy of a file made in the folder itself (its bytes the same, its time fresh) is no change:
/// nothing comes in twice for it. Changed, it does.
#[test]
fn a_copy_of_a_file_made_in_the_folder_isnt_a_change() {
    EDITION.set(Edition::V2);
    let app = App::new("copied", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);
    app.done();
    assert_eq!(app.gallery().len(), 1);
    let file = app.folder.join("Dragon.procraft");
    let bytes = std::fs::read(&file).unwrap();
    // copied in place: the same bytes, its time fresh
    std::fs::write(&file, &bytes).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert_eq!(app.gallery().len(), 1, "the copy isn't a change");

    // changed there (the same size, other bytes): it comes in over the gallery's
    let theirs = package_bytes("Dragon", [70, 80, 90, 255]);
    std::fs::write(&file, &theirs).unwrap();
    let later = later + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
    assert_eq!(app.gallery().len(), 1, "over it, not beside it");
    let dragon = app.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1;
    assert_eq!(artwork_colour(&dragon), [70, 80, 90, 255]);
}

/// An artwork is in use from the moment it is opened, not only once it is kept saved in its folder: a
/// plugin's import in its place is refused, before the package is read and after, the folder left as
/// it is and nothing left beside it. Shut, it is replaced; opened only to be read, or as it can't be
/// opened, its folder isn't held.
#[test]
fn a_plugins_import_never_takes_the_folder_of_an_artwork_just_opened() {
    use craft_plugin_host::documents::{DocumentAccess, DocumentError, Placing};
    EDITION.set(Edition::V2);
    let app = App::new("import-open", &[]);
    let (dragon, other) = (app.artwork("Dragon", [2, 2, 2, 255]), app.artwork("Other", [3, 3, 3, 255]));
    let package = app.root.join("Newer.procraft");
    std::fs::write(&package, package_bytes("Dragon", [40, 50, 60, 255])).unwrap();
    let folders = app.folders();
    folders.note_gallery(PathBuf::from(app.store.root()));
    let documents = crate::documents::AppDocuments { folders: &folders, open: None };
    let id = folder_name(&dragon);
    let import = || documents.import(&package, "Newer.procraft", Placing::Replace(&id), Naming::AsItCame);
    let artworks = || std::fs::read_dir(app.store.root()).unwrap().flatten().filter(|e| e.path().is_dir()).count();
    let open = |dir: &Path| CanvasSession::open(dir.to_string_lossy().into_owned());
    let (before, held) = (artworks(), Arc::new(Mutex::new(None)));

    // opened while the package was read
    let (dir, opened) = (dragon.clone(), Arc::clone(&held));
    crate::documents::brought_hook::on_brought(Box::new(move || {
        *opened.lock().unwrap() = Some(open(&dir).unwrap());
    }));
    assert!(matches!(import(), Err(DocumentError::Busy(_))));
    // open before
    assert!(matches!(import(), Err(DocumentError::Busy(_))));
    assert_eq!((artworks(), artwork_colour(&dragon)), (before, [2, 2, 2, 255]));
    // being opened
    let opening = Opening::begin(&dragon);
    *held.lock().unwrap() = None;
    assert!(matches!(import(), Err(DocumentError::Busy(_))));
    drop(opening);

    // painted on, saved and shut again while the package was read
    crate::documents::brought_hook::on_brought(Box::new(app.painter(&dragon, [11, 12, 13, 255])));
    assert!(matches!(import(), Err(DocumentError::Busy(_))));
    assert_eq!((artworks(), artwork_colour(&dragon)), (before, [11, 12, 13, 255]));

    // another one open, this one only read or not openable: replaced
    let _other = open(&other).unwrap();
    let _read = CanvasSession::open_to_read(dragon.to_string_lossy().into_owned()).unwrap();
    let whole = std::fs::read(dragon.join("artwork.json")).unwrap();
    std::fs::write(dragon.join("artwork.json"), b"{").unwrap();
    assert!(open(&dragon).is_err());
    std::fs::write(dragon.join("artwork.json"), whole).unwrap();
    let placed = import().unwrap();
    assert!(!dragon.exists());
    let new = Path::new(&app.store.root()).join(placed.document);
    assert_eq!((artworks(), artwork_colour(&new)), (before, [40, 50, 60, 255]));
}

#[test]
fn an_artwork_changed_on_both_sides_is_kept_both_ways() {
    on_both(|edition| {
        let app = App::new("both", &["keep_artworks", "bring_in"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        // changed here (saved, its package not written yet) and there
        app.switch("keep_artworks", false);
        app.save_over(&dragon, "Dragon", [11, 12, 13, 255]);
        app.saved(&dragon);
        let theirs = package_bytes("Dragon", [70, 80, 90, 255]);
        app.written_elsewhere("Dragon.procraft", &theirs);
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 0, 1));
        // the gallery's as it was, and theirs beside it as a copy, named plainly
        assert_eq!(artwork_colour(&dragon), [11, 12, 13, 255]);
        let copy = app.gallery().into_iter().find(|(n, _)| n == "Dragon (from folder)").unwrap().1;
        assert_eq!(artwork_colour(&copy), [70, 80, 90, 255]);
        assert_eq!(app.folder_files().get("Dragon.procraft"), Some(&theirs), "the folder's left as it was");
        // not brought in twice
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
        // Writing again keeps both versions. Version 2 leaves the incoming file associated with
        // the imported copy, so deleting the old artwork cannot remove the incoming file.
        app.switch("keep_artworks", true);
        app.saved(&dragon);
        app.saved(&copy);
        let files = app.folder_files();
        let ours = if edition == Edition::V2 {
            assert_eq!(files.keys().collect::<Vec<_>>(), ["Dragon.procraft", "Dragon_2.procraft"]);
            assert_eq!(files.get("Dragon.procraft"), Some(&theirs));
            "Dragon_2.procraft"
        } else {
            assert_eq!(files.keys().collect::<Vec<_>>(), ["Dragon.procraft", "Dragon_from_folder.procraft"]);
            assert_eq!(package_says(files.get("Dragon_from_folder.procraft").unwrap()).0, "Dragon (from folder)");
            "Dragon.procraft"
        };
        // an artwork open here is changed here: never brought in over
        app.written_elsewhere(ours, &package_bytes("Dragon", [1, 1, 1, 255]));
        let open = CanvasSession::open(dragon.to_string_lossy().into_owned()).unwrap();
        opened(&dragon, Arc::downgrade(&open));
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.updated, brought.copies), (0, 1));
        assert!(dragon.exists());
    });
}

#[test]
fn deleting_the_local_side_of_a_conflict_never_removes_the_incoming_file() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-after-conflict", &["keep_artworks", "bring_in"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let local = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&local);
    app.switch("keep_artworks", false);
    app.save_over(&local, "Dragon", [11, 12, 13, 255]);
    let theirs = package_bytes("Dragon", [70, 80, 90, 255]);
    app.written_elsewhere("Dragon.procraft", &theirs);
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)).copies, 1);
    let copy = app.gallery().into_iter().find(|(name, _)| name == "Dragon (from folder)").unwrap().1;
    app.switch("keep_artworks", true);
    assert!(app.store.delete(local.to_string_lossy().into_owned()));
    app.done();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(std::fs::read(app.folder.join("Dragon.procraft")).unwrap(), theirs);
    assert_eq!(artwork_colour(&copy), [70, 80, 90, 255]);
    assert!(app.store.delete(copy.to_string_lossy().into_owned()));
    app.done();
    assert!(!app.folder.join("Dragon.procraft").exists(), "the incoming file belongs to the imported copy");
}

#[test]
fn deleting_an_ambiguous_synced_copy_preserves_the_other_gallery_copy() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-ambiguous-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-ambiguous-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let original = b.gallery()[0].1.clone();
    a.store.rename(artwork.to_string_lossy().into_owned(), "Wyvern".into());
    a.saved(&artwork);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let copy = b.gallery().into_iter().find(|(name, _)| name == "Wyvern").unwrap().1;
    assert!(b.store.delete(copy.to_string_lossy().into_owned()));
    b.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(original.exists(), "an ambiguous earlier copy must not be deleted");
}

#[test]
fn deleting_an_artwork_automatically_removes_only_its_unchanged_synced_file() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-delete", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    let other = app.artwork("Other", [4, 5, 6, 255]);
    app.saved(&dragon);
    app.saved(&other);
    app.written_elsewhere("Unrelated.procraft", &package_bytes("Unrelated", [8, 8, 8, 255]));
    assert!(app.store.delete(dragon.to_string_lossy().into_owned()));
    app.done();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Other.procraft".into(), "Unrelated.procraft".into()])
    );
    assert!(app.told().iter().any(|message| message.contains("1 deleted")));
}

#[test]
fn folder_deletion_can_be_disabled_and_reenabled_without_losing_the_pending_deletion() {
    EDITION.set(Edition::V2);
    let app = App::new("folder-delete-switch", &["keep_artworks", "bring_in"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    let file = app.folder.join("Dragon.procraft");
    let original = std::fs::read(&file).unwrap();
    app.switch("delete_from_folder", false);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert_eq!(std::fs::read(&file).unwrap(), original);
    assert!(!app.plugins.action_badged(&format!("{ID}.push_gallery")));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(std::fs::read(&file).unwrap(), original, "manual Push respects the switch");
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    assert!(app.gallery().is_empty(), "the unchanged retained file is not imported again");

    let restarted = Plugins::with_store(app.root.join("plugins").to_string_lossy().into_owned());
    restarted.use_folder_access(Arc::new(PlainFolderAccess), app.root.join("restart-work").to_string_lossy().into_owned());
    restarted.use_path_access(Arc::new(PlainFolderAccess));
    for line in app.plugins.kept_lines() {
        let (key, value) = line.split_once(' ').unwrap();
        restarted.read_kept(key.to_owned(), value.to_owned());
    }
    restarted.gallery_opened(Arc::clone(&app.store));
    assert!(restarted.plugin_command_brought(&format!("{ID}:push")).is_some());
    quiet(&restarted);
    assert_eq!(std::fs::read(&file).unwrap(), original, "the switch stays off after restart");
    assert!(restarted.set_switch(format!("{ID}.delete_from_folder"), true));
    quiet(&restarted);
    assert!(restarted.action_badged(&format!("{ID}.push_gallery")));
    assert!(restarted.plugin_command_brought(&format!("{ID}:push")).is_some());
    quiet(&restarted);
    assert!(!file.exists(), "Push applies the retained deletion after it is reenabled");
}

#[test]
fn deletion_propagates_with_the_folder_copy_retained() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-retained-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    a.switch("delete_from_folder", false);
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-retained-b", &["keep_artworks", "bring_in"], &a.folder);
    b.switch("delete_from_folder", false);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1);

    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    assert!(a.folder.join("Dragon.procraft").exists());
    b.plugins.gallery_opened(Arc::clone(&b.store));
    b.done();
    assert!(b.gallery().is_empty(), "the other gallery inherits the deletion");
    assert!(a.folder.join("Dragon.procraft").exists(), "both devices retained the folder copy");
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(b.gallery().is_empty(), "the retained package is not imported again");
    let c = App::sharing("deletion-retained-c", &["bring_in"], &a.folder);
    c.plugins.gallery_opened(Arc::clone(&c.store));
    assert!(c.gallery().is_empty(), "a new device does not import the deleted version");
}

#[test]
fn deletion_propagates_after_the_folder_file_disappears() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-removed-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-removed-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1);
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    assert!(!a.folder.join("Dragon.procraft").exists());
    b.plugins.gallery_opened(Arc::clone(&b.store));
    b.done();
    assert!(b.gallery().is_empty());
}

#[test]
fn deletion_does_not_remove_a_concurrently_edited_artwork() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-conflict-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-conflict-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let local = b.gallery()[0].1.clone();
    b.save_over(&local, "Dragon", [9, 8, 7, 255]);
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1);
    assert_eq!(artwork_colour(&local), [9, 8, 7, 255]);
    b.saved(&local);
    assert!(!b.folder_packages().is_empty(), "the edited artwork can still be pushed");
}

#[test]
fn a_remote_deletion_waits_until_an_open_artwork_is_closed() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-open-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-open-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let local = b.gallery()[0].1.clone();
    let open = CanvasSession::open(local.to_string_lossy().into_owned()).unwrap();
    opened(&local, Arc::downgrade(&open));
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(local.exists(), "an open artwork must not be deleted");
    drop(open);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(!local.exists(), "the unchanged artwork can be deleted after it closes");
}

#[test]
fn deleting_a_stack_propagates_its_artworks_and_the_empty_stack() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-stack-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let dragon = a.artwork("Dragon", [1, 2, 3, 255]);
    let other = a.artwork("Other", [4, 5, 6, 255]);
    let stack = a.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    a.done();
    let mut b = App::sharing("deletion-stack-b", &["keep_artworks", "bring_in"], &a.folder);
    b.store = ArtworkStore::open_keeping_empty_stacks(b.store.root());
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(matches!(b.store.list(None).as_slice(), [GalleryEntry::Stack { .. }]));
    assert!(a.store.delete(stack));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    b.done();
    assert!(b.store.list(None).is_empty(), "the other gallery removes the deleted stack");
}

#[test]
fn a_deleted_empty_stack_is_notified_and_removed_on_another_device() {
    EDITION.set(Edition::V2);
    let mut a = App::new("deletion-empty-stack-a", &["keep_artworks", "bring_in"]);
    a.store = ArtworkStore::open_keeping_empty_stacks(a.store.root());
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    let stack = a.store.stack(vec![artwork.to_string_lossy().into_owned()]);
    a.done();
    let mut b = App::sharing("deletion-empty-stack-b", &["keep_artworks", "bring_in"], &a.folder);
    b.store = ArtworkStore::open_keeping_empty_stacks(b.store.root());
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let artwork = a.gallery()[0].1.clone();
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(matches!(b.store.list(None).as_slice(), [GalleryEntry::Stack { artworks, .. }] if artworks.is_empty()));
    assert!(a.store.delete(stack));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(b.store.list(None).is_empty(), "an empty stack deletion is propagated");
}

#[test]
fn a_renamed_stack_is_preserved_when_another_device_deletes_it() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-renamed-stack-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    let stack = a.store.stack(vec![artwork.to_string_lossy().into_owned()]);
    a.done();
    let mut b = App::sharing("deletion-renamed-stack-b", &["keep_artworks", "bring_in"], &a.folder);
    b.store = ArtworkStore::open_keeping_empty_stacks(b.store.root());
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let local_stack = match &b.store.list(None)[0] {
        GalleryEntry::Stack { dir, .. } => dir.clone(),
        _ => panic!("expected a stack"),
    };
    b.switch("keep_artworks", false);
    b.store.rename_stack(local_stack, "Local name".into());
    assert!(a.store.delete(stack));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(matches!(b.store.list(None).as_slice(), [GalleryEntry::Stack { name, .. }] if name == "Local name"));
}

#[test]
fn a_concurrent_folder_edit_keeps_its_identity_after_a_deletion_conflict() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-folder-conflict-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-folder-conflict-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let edited = b.gallery()[0].1.clone();
    b.save_over(&edited, "Dragon", [7, 8, 9, 255]);
    b.saved(&edited);
    let remote_colour = package_says(&std::fs::read(a.folder.join("Dragon.procraft")).unwrap()).1;
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let restored = a.gallery()[0].1.clone();
    assert_eq!(artwork_colour(&restored), remote_colour);
    assert!(a.store.delete(restored.to_string_lossy().into_owned()));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(b.gallery().is_empty(), "the edited version's later deletion propagates too");
}

#[test]
fn deletion_covers_earlier_versions_delivered_after_the_deletion() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-old-version-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let first = std::fs::read(a.folder.join("Dragon.procraft")).unwrap();
    let b = App::sharing("deletion-old-version-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    a.save_over(&artwork, "Dragon", [4, 5, 6, 255]);
    a.saved(&artwork);
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    std::fs::write(a.folder.join("Dragon.procraft"), &first).unwrap();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    b.done();
    assert!(b.gallery().is_empty(), "the earlier version is also deleted");
    assert!(!a.folder.join("Dragon.procraft").exists());
    std::fs::write(a.folder.join("Dragon.procraft"), &first).unwrap();
    let c = App::sharing("deletion-old-version-c", &["bring_in"], &a.folder);
    c.plugins.gallery_opened(Arc::clone(&c.store));
    assert!(c.gallery().is_empty(), "a new device does not import an older version");
}

#[test]
fn restoring_a_deleted_artwork_does_not_delete_it_again() {
    EDITION.set(Edition::V2);
    let app = App::new("deletion-restored", &["keep_artworks", "bring_in"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    let backup = app.root.join("trash-copy");
    std::fs::rename(&artwork, &backup).unwrap();
    app.store.notify_deleted(vec![folder_name(&artwork)]);
    app.done();
    std::fs::rename(&backup, &artwork).unwrap();
    app.plugins.gallery_opened(Arc::clone(&app.store));
    assert!(artwork.exists(), "a restored artwork must not be deleted again");
    assert!(app.plugins.action_badged(&format!("{ID}.push_gallery")));
    assert!(app.plugins.run_plugin_command(&format!("{ID}:push"), json!({})));
    app.done();
    assert!(artwork.exists());
    assert_eq!(app.folder_packages().len(), 1, "the restored artwork gets a new synced copy");
}

#[test]
fn a_deletion_delivered_after_its_package_is_still_applied() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-late-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    a.switch("delete_from_folder", false);
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    let deletion = std::fs::read_dir(&a.folder).unwrap().flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("ProCraft-deletion-")).unwrap().path();
    let bytes = std::fs::read(&deletion).unwrap();
    std::fs::remove_file(&deletion).unwrap();
    let b = App::sharing("deletion-late-b", &["bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1);
    std::fs::write(&deletion, bytes).unwrap();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(b.gallery().is_empty(), "the late deletion is applied to the imported version");
}

#[test]
fn deletion_propagates_when_the_artwork_arrives_before_its_identity() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-identity-late-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let metadata = a.folder.join("ProCraft.json");
    let shared = std::fs::read(&metadata).unwrap();
    std::fs::remove_file(&metadata).unwrap();
    let b = App::sharing("deletion-identity-late-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1);
    assert!(b.plugins.run_plugin_command(&format!("{ID}:push"), json!({})));
    b.done();
    std::fs::write(&metadata, shared).unwrap();
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(b.gallery().is_empty(), "a late identity must not prevent the deletion");
}

#[test]
fn a_deletion_made_before_the_shared_identity_arrives_still_propagates() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-identity-missing-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let metadata = a.folder.join("ProCraft.json");
    let shared = std::fs::read(&metadata).unwrap();
    std::fs::remove_file(&metadata).unwrap();
    let b = App::sharing("deletion-identity-missing-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    let local = b.gallery()[0].1.clone();
    assert!(b.store.delete(local.to_string_lossy().into_owned()));
    b.done();
    std::fs::write(&metadata, shared).unwrap();
    a.plugins.gallery_opened(Arc::clone(&a.store));
    assert!(!artwork.exists(), "a deletion of an unidentified copy is matched by its verified version");
}

#[test]
fn malformed_deletion_records_stop_pull_instead_of_resurrecting_files() {
    EDITION.set(Edition::V2);
    let app = App::new("deletion-malformed", &["bring_in"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [1, 2, 3, 255]));
    std::fs::write(app.folder.join("ProCraft-deletion-broken.json"), b"not json").unwrap();
    assert!(app.plugins.run_plugin_command(&format!("{ID}:pull"), json!({})));
    app.done();
    assert!(app.gallery().is_empty());
    assert!(app.told().iter().any(|message| message.contains("deletion record couldn't be read")));
}

#[test]
fn manual_pull_confirms_deletions_and_automatic_pulls_do_not_bypass_confirmation() {
    EDITION.set(Edition::V2);
    let a = App::new("deletion-confirm-a", &["keep_artworks", "bring_in"]);
    a.plugins.gallery_opened(Arc::clone(&a.store));
    let artwork = a.artwork("Dragon", [1, 2, 3, 255]);
    a.saved(&artwork);
    let b = App::sharing("deletion-confirm-b", &["keep_artworks", "bring_in"], &a.folder);
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert!(a.store.delete(artwork.to_string_lossy().into_owned()));
    a.done();
    assert!(b.plugins.run_plugin_command(&format!("{ID}:pull"), json!({})));
    b.done();
    assert_eq!(b.gallery().len(), 1);
    assert!(b.told().iter().any(|message| message.contains("delete: Dragon")));
    b.plugins.gallery_opened(Arc::clone(&b.store));
    assert_eq!(b.gallery().len(), 1, "an automatic pull does not bypass confirmation");
    assert!(b.plugins.run_plugin_command(&format!("{ID}:pull"), json!({})));
    b.done();
    assert!(b.gallery().is_empty());
}

#[test]
fn unpublished_deletion_is_pending_even_when_folder_removal_is_disabled() {
    EDITION.set(Edition::V2);
    let app = App::new("deletion-unpublished", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    app.switch("delete_from_folder", false);
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    app.access.fail_writes.store(true, Ordering::Relaxed);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(app.plugins.action_badged(&format!("{ID}.push_gallery")));
    app.access.fail_writes.store(false, Ordering::Relaxed);
    assert!(app.plugins.run_plugin_command(&format!("{ID}:push"), json!({})));
    app.done();
    assert!(!app.plugins.action_badged(&format!("{ID}.push_gallery")));
    assert!(app.folder.join("Dragon.procraft").exists());
}

#[test]
fn disabling_folder_deletion_clears_its_failed_push_indicator() {
    EDITION.set(Edition::V2);
    let app = App::new("folder-delete-failed-switch", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    app.access.fail_removes.store(true, Ordering::Relaxed);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    let badge = format!("{ID}.push_gallery");
    assert!(app.plugins.action_badged(&badge));
    app.switch("delete_from_folder", false);
    assert!(!app.plugins.action_badged(&badge));
    assert!(app.folder.join("Dragon.procraft").exists());
    app.access.fail_removes.store(false, Ordering::Relaxed);
    app.switch("delete_from_folder", true);
    assert!(app.plugins.action_badged(&badge));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(!app.plugins.action_badged(&badge));
    assert!(!app.folder.join("Dragon.procraft").exists());
}

#[test]
fn push_removes_a_deleted_file_with_unchanged_content_and_a_new_timestamp() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-retouched", &["keep_artworks"]);
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    let path = app.folder.join("Dragon.procraft");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::File::options().write(true).open(&path).unwrap()
        .set_modified(modified + Duration::from_secs(5)).unwrap();
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(path.exists(), "the deletion was not notified");
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(!path.exists());
}

#[test]
fn push_uses_matching_shared_fingerprint_for_a_legacy_deletion() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-legacy", &["keep_artworks"]);
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    let note = app.plugins.folder_grants(ID).notes_path("folder").unwrap();
    let mut notes: serde_json::Value = serde_json::from_slice(&std::fs::read(&note).unwrap()).unwrap();
    assert!(notes["files"]["Dragon.procraft"].as_object_mut().unwrap().remove("digest").is_some());
    std::fs::write(&note, serde_json::to_vec(&notes).unwrap()).unwrap();
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(!app.folder.join("Dragon.procraft").exists());
}

#[test]
fn push_reports_and_preserves_a_deleted_files_unverified_copy() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-unverified", &["keep_artworks"]);
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    let note = app.plugins.folder_grants(ID).notes_path("folder").unwrap();
    for path in [note, app.folder.join("ProCraft.json")] {
        let mut notes: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(notes["files"]["Dragon.procraft"].as_object_mut().unwrap().remove("digest").is_some());
        std::fs::write(path, serde_json::to_vec(&notes).unwrap()).unwrap();
    }
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(app.folder.join("Dragon.procraft").exists());
    assert!(app.told().iter().any(|message| message.contains("1 changed or unverified files kept")));
    assert!(app.plugins.action_badged(&format!("{ID}.push_gallery")));
    std::fs::remove_file(app.folder.join("Dragon.procraft")).unwrap();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(app.plugins.action_badged(&format!("{ID}.push_gallery")), "the unverified deletion still needs attention");
}

#[test]
fn push_badge_tracks_pending_work_and_failed_deletions() {
    EDITION.set(Edition::V2);
    let app = App::new("push-badge", &["keep_artworks"]);
    let key = format!("{ID}.push_gallery");
    app.plugins.gallery_opened(Arc::clone(&app.store));
    app.done();
    assert!(!app.plugins.action_badged(&key));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    app.done();
    assert!(app.plugins.action_badged(&key), "new artwork needs a push");
    assert!(app.plugins.gallery_action_brought(&key).is_some());
    app.done();
    assert!(!app.plugins.action_badged(&key), "successful Push clears the badge");
    app.access.fail_removes.store(true, Ordering::Relaxed);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(app.plugins.action_badged(&key), "failed deletion needs a retry");
    app.access.fail_removes.store(false, Ordering::Relaxed);
    assert!(app.plugins.gallery_action_brought(&key).is_some());
    app.done();
    assert!(!app.plugins.action_badged(&key), "successful retry clears the badge");
}

#[test]
fn recent_sync_activity_keeps_the_last_ten_and_clears_after_a_successful_push() {
    EDITION.set(Edition::V2);
    let app = App::new("recent-sync-activity", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    let mut event = crate::project::document_saved(&artwork);
    for n in 0..12 {
        event["name"] = json!(format!("Artwork {n}"));
        app.plugins.hooks().post_v2(crate::plugin_host::PluginEvent::DocumentSave, &event);
    }
    app.done();
    let activity = || {
        crate::plugin_api::Kept::read(Some(&app.root.join("plugins")), ID)
            .storage.get("recent_activity").cloned().unwrap()
    };
    let entries = activity();
    let entries = entries.as_array().unwrap();
    assert_eq!(entries.len(), 10);
    assert_eq!(entries.first(), Some(&json!("Artwork saved: Artwork 2")));
    assert_eq!(entries.last(), Some(&json!("Artwork saved: Artwork 11")));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:activity")).is_some());
    app.done();
    assert_eq!(app.plugins.panel().unwrap().rows.len(), 10);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(activity(), json!([]));
}

#[test]
fn recent_sync_activity_survives_a_failed_push_but_resets_on_restart() {
    EDITION.set(Edition::V2);
    let app = App::new("recent-sync-restart", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    app.access.fail_removes.store(true, Ordering::Relaxed);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    let activity = || {
        crate::plugin_api::Kept::read(Some(&app.root.join("plugins")), ID)
            .storage.get("recent_activity").cloned().unwrap()
    };
    assert!(!activity().as_array().unwrap().is_empty(), "failed Push retains history");

    let restarted = Plugins::with_store(app.root.join("plugins").to_string_lossy().into_owned());
    restarted.use_folder_access(Arc::new(PlainFolderAccess), app.root.join("restart-work").to_string_lossy().into_owned());
    restarted.use_path_access(Arc::new(PlainFolderAccess));
    for line in app.plugins.kept_lines() {
        let (key, value) = line.split_once(' ').unwrap();
        restarted.read_kept(key.to_owned(), value.to_owned());
    }
    restarted.gallery_opened(Arc::clone(&app.store));
    quiet(&restarted);
    assert_eq!(activity(), json!([]), "a new session starts with no activity");
    assert!(restarted.action_badged(&format!("{ID}.push_gallery")), "pending deletion survives restart");
}

#[test]
fn deleting_a_stack_removes_its_artworks_but_preserves_unrelated_files() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-delete-stack", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    let other = app.artwork("Other", [4, 5, 6, 255]);
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    app.done();
    assert_eq!(app.folder_packages().len(), 2);
    std::fs::write(app.folder.join("Stack/readme.txt"), b"keep").unwrap();
    assert!(app.store.delete(stack));
    app.done();
    assert!(app.folder_packages().is_empty());
    assert_eq!(std::fs::read(app.folder.join("Stack/readme.txt")).unwrap(), b"keep");
}

#[test]
fn disabling_folder_deletion_keeps_artworks_from_a_deleted_stack() {
    EDITION.set(Edition::V2);
    let app = App::new("folder-delete-stack-switch", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    let other = app.artwork("Other", [4, 5, 6, 255]);
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    app.done();
    app.switch("delete_from_folder", false);
    assert!(app.store.delete(stack));
    app.done();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(app.folder_packages(), BTreeSet::from(["Stack/Dragon.procraft".into(), "Stack/Other.procraft".into()]));
    app.switch("delete_from_folder", true);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(app.folder_packages().is_empty());
    assert!(app.folder.join("Stack/Stack.json").is_file());
}

#[test]
fn push_removes_an_unchanged_file_deleted_before_sync_was_notified() {
    EDITION.set(Edition::V2);
    let app = App::new("push-missed-delete", &["keep_artworks"]);
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&dragon);
    assert!(app.store.delete(dragon.to_string_lossy().into_owned()));
    app.done();
    assert!(app.folder.join("Dragon.procraft").exists());
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(!app.folder.join("Dragon.procraft").exists());
    assert!(app.told().iter().any(|message| message.contains("1 deleted")));
}

#[test]
fn push_after_restart_retries_a_deletion_missed_while_sync_was_off() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-after-restart", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let artwork = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&artwork);
    app.switch("keep_artworks", false);
    assert!(app.store.delete(artwork.to_string_lossy().into_owned()));
    app.done();
    assert!(app.folder.join("Dragon.procraft").exists());
    app.switch("keep_artworks", true);

    let restarted = Plugins::with_store(app.root.join("plugins").to_string_lossy().into_owned());
    restarted.use_folder_access(Arc::new(PlainFolderAccess), app.root.join("restart-work").to_string_lossy().into_owned());
    restarted.use_path_access(Arc::new(PlainFolderAccess));
    for line in app.plugins.kept_lines() {
        let (key, value) = line.split_once(' ').unwrap();
        restarted.read_kept(key.to_owned(), value.to_owned());
    }
    restarted.gallery_opened(Arc::clone(&app.store));
    assert!(restarted.plugin_command_brought(&format!("{ID}:push")).is_some());
    quiet(&restarted);
    assert!(!app.folder.join("Dragon.procraft").exists());
}

#[test]
fn deletion_keeps_a_synced_file_changed_on_another_device() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-conflict", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&dragon);
    let path = app.folder.join("Dragon.procraft");
    let original_time = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut newer = std::fs::read(&path).unwrap();
    newer[0] ^= 1;
    std::fs::write(&path, &newer).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(original_time).unwrap();
    assert!(app.store.delete(dragon.to_string_lossy().into_owned()));
    app.done();
    assert_eq!(std::fs::read(path).unwrap(), newer);
    assert!(app.told().iter().any(|message| message.contains("1 changed or unverified files kept")));
}

#[test]
fn a_failed_automatic_delete_can_be_retried_by_push() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-retry", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&dragon);
    app.access.fail_removes.store(true, Ordering::Relaxed);
    assert!(app.store.delete(dragon.to_string_lossy().into_owned()));
    app.done();
    assert!(app.folder.join("Dragon.procraft").exists());
    assert!(app.told().iter().any(|message| message.contains("1 failed")));
    app.access.fail_removes.store(false, Ordering::Relaxed);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(!app.folder.join("Dragon.procraft").exists());
}

#[test]
fn push_does_not_delete_a_synced_file_for_an_unreadable_local_artwork() {
    EDITION.set(Edition::V2);
    let app = App::new("delete-unreadable", &["keep_artworks"]);
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&dragon);
    std::fs::write(dragon.join("artwork.json"), b"{").unwrap();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert!(app.folder.join("Dragon.procraft").exists());
}

#[test]
fn nothing_in_the_folder_is_ever_taken_away() {
    on_both(|_edition| {
        let app = App::new("kept", &["keep_artworks", "keep_videos", "bring_in"]);
        app.written_elsewhere("Theirs.procraft", &package_bytes("Theirs", [9, 9, 9, 255]));
        app.written_elsewhere("Dragon.procraft", &package_bytes("Someone else's dragon", [9, 9, 9, 255]));
        app.written_elsewhere("readme.txt", b"hello");
        let a = app.artwork("Dragon", [1, 0, 0, 255]);
        let b = app.artwork("Wyvern", [0, 1, 0, 255]);
        for round in 0..4u8 {
            app.save_over(&a, "Dragon", [round, 0, 0, 255]);
            app.saved(&a);
            app.saved(&b);
            app.plugins.gallery_opened(Arc::clone(&app.store));
            app.written_elsewhere("Wyvern.procraft", &package_bytes("Wyvern", [round, round, 1, 255]));
            app.plugins.gallery_opened(Arc::clone(&app.store));
            // renamed: its file renamed with it
            app.store.rename(a.to_string_lossy().into_owned(), format!("Dragon {round}"));
            app.saved(&a);
            let video = app.root.join("lapse.mp4");
            std::fs::write(&video, [round; 64]).unwrap();
            app.video(&video, "Wyvern");
            app.store.delete(b.to_string_lossy().into_owned());
        }
        let mut seen: BTreeSet<String> = app.access.seen.lock().unwrap().iter().cloned().collect();
        seen.remove("ProCraft.json");
        let there: BTreeSet<String> = app.folder_files().into_keys().collect();
        // a file of the app's renamed with its artwork is still there, under the name it took
        let renamed = app.access.renamed.lock().unwrap().clone();
        let gone: Vec<&String> =
            seen.difference(&there).filter(|n| !renamed.iter().any(|(from, _)| from == *n)).collect();
        println!(
            "{} files seen in the folder over the run, {} there now, {} renamed with their artworks, {} gone",
            seen.len(),
            there.len(),
            renamed.len(),
            gone.len()
        );
        assert!(gone.is_empty(), "taken away: {gone:?}");
        assert!(renamed.len() >= 4, "{renamed:?}");
        assert!(renamed.iter().all(|(from, _)| from != "Dragon.procraft" && from != "Theirs.procraft"), "{renamed:?}");
        assert_eq!(app.folder_files().get("readme.txt").map(Vec::as_slice), Some(b"hello".as_slice()));
        let someone = app.folder_files().get("Dragon.procraft").cloned().unwrap();
        assert_eq!(
            package_says(&someone).0,
            "Someone else's dragon",
            "a file the app didn't write is never written over"
        );
    });
}

#[test]
fn a_folder_out_of_reach_is_told_once_and_again_after_it_was_reached() {
    on_both(|edition| {
        let app = App::new("reach", &["keep_artworks", "bring_in"]);
        let dir = app.artwork("Out of reach", [1, 2, 3, 255]);
        app.access.unreachable.store(true, Ordering::Relaxed);
        let mut told = Vec::new();
        // what each says: the app's words for version 1's, the plugin's own for version 2's
        let said = |told: &[String]| {
            told.len() == 1
                && match edition {
                    Edition::V1 => told[0] == FOLDER_UNREACHABLE,
                    Edition::V2 => told[0].contains("can't be reached"),
                }
        };
        for _ in 0..5 {
            app.saved(&dir);
            told.extend(app.told());
            told.extend(app.plugins.gallery_opened(Arc::clone(&app.store)).notice);
            told.extend(app.told());
        }
        println!("folder out of reach through 5 saves and 5 gallery openings: told {} time(s)", told.len());
        assert!(said(&told), "{told:?}");
        // the app goes on: the artwork as it was, nothing in the gallery changed
        assert_eq!(app.gallery().len(), 1);
        assert!(Stamp::of_artwork(&dir).is_some());
        // reached again: works, and the next time it can't be, told again, once
        app.access.unreachable.store(false, Ordering::Relaxed);
        app.saved(&dir);
        assert_eq!(app.folder_files().len(), 1);
        app.access.unreachable.store(true, Ordering::Relaxed);
        let mut again = Vec::new();
        for _ in 0..3 {
            app.saved(&dir);
            again.extend(app.told());
            again.extend(app.plugins.gallery_opened(Arc::clone(&app.store)).notice);
            again.extend(app.told());
        }
        assert!(said(&again), "{again:?}");
        // a folder picked again starts afresh
        app.access.unreachable.store(false, Ordering::Relaxed);
        assert!(app.plugins.set_folder(
            format!("{ID}.folder"),
            app.folder.to_string_lossy().into_owned(),
            "Synced".to_owned()
        ));
        app.done();
        assert_eq!(app.told(), Vec::<String>::new());
    });
}

#[test]
fn a_session_tells_a_folder_out_of_reach_with_its_other_notices() {
    let app = App::new("session-told", &["keep_artworks"]);
    let s = CanvasSession::new(16, 16);
    s.use_plugins(Arc::clone(&app.plugins));
    app.folders().unreachable("gone");
    assert_eq!(s.take_failure().as_deref(), Some(FOLDER_UNREACHABLE));
    assert_eq!(s.take_failure(), None);
}

#[test]
fn with_the_plugin_off_nothing_goes_to_a_folder_or_comes_from_one() {
    on_both(|edition| {
        for (name, on) in [("off", &[][..]), ("features-off", &["none"][..]), ("no-folder", &["all"][..])] {
            let app = App::new(name, &[]);
            if on == ["none"] {
                // on, its features each off
                assert!(app.plugins.set_on(ID.to_owned(), true));
            }
            if on == ["all"] {
                // on, every feature on, but no folder picked
                assert!(app.plugins.clear_file(format!("{ID}.folder")));
                assert!(app.plugins.set_on(ID.to_owned(), true));
                for feature in ["keep_artworks", "keep_videos", "bring_in"] {
                    assert!(app.plugins.set_switch(format!("{ID}.{feature}"), true));
                }
            }
            app.done();
            app.written_elsewhere("Theirs.procraft", &package_bytes("Theirs", [9, 9, 9, 255]));
            let dir = app.artwork("Mine", [1, 1, 1, 255]);
            let package = app.root.join("mine.procraft");
            std::fs::write(&package, package_bytes("Mine", [1, 1, 1, 255])).unwrap();
            let s = CanvasSession::open_package(package.to_string_lossy().into_owned()).unwrap();
            s.use_plugins(Arc::clone(&app.plugins));
            for _ in 0..20 {
                s.save(dir.to_string_lossy().into_owned()).unwrap();
            }
            let video = app.root.join("lapse.mp4");
            std::fs::write(&video, [1u8; 16]).unwrap();
            assert!(!app.plugins.video_exported(video.to_string_lossy().into_owned(), "Mine".to_owned()));
            assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
            app.done();
            println!("{name}: 20 saves, a video and the gallery: {} calls on the folder", app.access.calls());
            assert_eq!(app.access.calls(), 0, "{name}");
            assert_eq!(app.cpu.made.load(Ordering::Relaxed), 0, "{name}");
            let folders = app.folders();
            let queue = locked(&folders.queue);
            // (version 1's features on wake the app's worker, which finds no folder and stops a
            // second later; off, nothing wakes it)
            let woken = edition == Edition::V1 && name == "no-folder";
            assert!(queue.jobs.is_empty() && (woken || !queue.worker), "{name}");
            drop(queue);
            assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Theirs.procraft"]);
            assert_eq!(app.gallery().len(), 1);
        }
    });
}

#[test]
fn each_feature_names_the_folder_only_while_it_is_on_and_one_is_picked() {
    let app = App::new("features", &[]);
    let folders = app.folders();
    let named = |folders: &Folders| {
        [Hook::ArtworkSaved, Hook::VideoExported, Hook::GalleryOpened].map(|h| folders.target(h).is_some())
    };
    assert_eq!(named(&folders), [false; 3], "the plugin off");
    assert!(app.plugins.set_on(ID.to_owned(), true));
    assert_eq!(named(&folders), [false; 3], "on, no feature on");
    assert!(app.plugins.set_switch(format!("{ID}.keep_videos"), true));
    assert_eq!(named(&folders), [false, true, false]);
    assert!(app.plugins.set_switch(format!("{ID}.bring_in"), true));
    assert_eq!(named(&folders), [false, true, true]);
    // no folder picked: none named
    assert!(app.plugins.clear_file(format!("{ID}.folder")));
    assert_eq!(named(&folders), [false; 3]);
    let card = app.plugins.plugins().into_iter().find(|p| p.id == ID).unwrap();
    assert!(matches!(card.top.as_slice(), [PluginControl::Folder { control }] if control.location.is_none()));
    assert!(card.features.iter().all(|f| f.controls.is_empty()));
    // picked again, kept through a start
    let location = app.folder.to_string_lossy().into_owned();
    assert!(app.plugins.set_folder(format!("{ID}.folder"), location.clone(), "Synced".to_owned()));
    let again = Plugins::with_store(app.root.join("plugins").to_string_lossy().into_owned());
    let card = again.plugins().into_iter().find(|p| p.id == ID).unwrap();
    match card.top.as_slice() {
        [PluginControl::Folder { control }] => {
            assert_eq!(
                (control.chosen.as_deref(), control.location.as_deref()),
                (Some("Synced"), Some(location.as_str()))
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_storage_folder_the_app_comes_with_names_its_folder_as_its_features_say() {
    let root = std::env::temp_dir().join(format!("procraft-folders-bundled-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("synced")).unwrap();
    let plugins = Plugins::with_bundled(root.join("plugins").to_string_lossy().into_owned());
    let card = plugins.plugins().into_iter().find(|p| p.id == ID).unwrap();
    assert!(!card.on, "it comes off");
    // version 2: it does the work itself, told what each feature needs (nothing while it is off)
    assert_eq!(card.api, 1);
    let hooks = plugins.hooks();
    let told = |plugins: &Plugins| {
        quiet(plugins);
        [Hook::ArtworkSaved, Hook::VideoExported, Hook::GalleryOpened].map(|h| hooks.listens(h))
    };
    let location = root.join("synced").to_string_lossy().into_owned();
    assert!(plugins.set_folder(format!("{ID}.folder"), location.clone(), "Synced".to_owned()));
    assert_eq!(told(&plugins), [false; 3], "off");
    assert!(plugins.set_on(ID.to_owned(), true));
    let started = Instant::now();
    while hooks.v2_host(ID).is_none() {
        assert!(started.elapsed() < Duration::from_secs(30), "it never ran");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(told(&plugins), [false; 3], "on, every feature off");
    for (feature, now) in
        [("keep_artworks", [true, false, false]), ("keep_videos", [true, true, false]), ("bring_in", [true; 3])]
    {
        assert!(plugins.set_switch(format!("{ID}.{feature}"), true));
        assert_eq!(told(&plugins), now, "{feature}");
    }
    // the folder granted to it by its card's key, its notes kept where the app keeps a card's
    let grants = plugins.folder_grants(ID);
    assert_eq!(grants.get("folder").map(|g| g.location.as_str()), Some(location.as_str()));
    let notes =
        crate::plugin_file::chosen_folder_paths(Path::new(&root.join("plugins")), ID, &format!("{ID}.folder")).2;
    assert_eq!(grants.notes_path("folder"), Some(notes));
    // and the version 1 work done for none of it
    let folders = plugins.folders();
    assert!(
        [Hook::ArtworkSaved, Hook::VideoExported, Hook::GalleryOpened].iter().all(|h| folders.target(*h).is_none())
    );
    // the card: the folder at its top, the three features under it with their words
    let card = plugins.plugins().into_iter().find(|p| p.id == ID).unwrap();
    assert!(
        matches!(card.top.as_slice(), [PluginControl::Folder { control }] if control.chosen.as_deref() == Some("Synced"))
    );
    let features: Vec<&str> = card.features.iter().map(|f| f.control.label.as_str()).collect();
    assert_eq!(
        features,
        ["Keep artworks in a folder", "Save time-lapse videos there", "Bring in changes from the folder"]
    );
    assert!(card.features.iter().all(|f| !f.description.is_empty()));
    assert!(card.features.last().unwrap().description.starts_with("Careful"));
    assert!(plugins.clear_file(format!("{ID}.folder")));
    assert!(plugins.folder_grants(ID).get("folder").is_none(), "no folder picked");
    drop(plugins);
    let _ = std::fs::remove_dir_all(&root);
}

/// Version 2's own waits: saves close together are one package once they stop, as version 1's
/// were (its waits made 1/66 as long).
#[test]
fn version_2_s_saves_close_together_are_one_package_once_they_stop() {
    EDITION.set(Edition::V2);
    let running = Running(Edition::V2);
    let app = App::new("settle-v2", &["keep_artworks"]);
    // 150 ms after the last save, at most 1.8 s after the first
    app.plugins.scale_timers(0.015);
    let dir = app.artwork("Settled", [1, 2, 3, 255]);
    let started = Instant::now();
    for _ in 0..20 {
        app.plugins
            .hooks()
            .post_v2(crate::plugin_host::PluginEvent::DocumentSave, &crate::project::document_saved(&dir));
        std::thread::sleep(Duration::from_millis(10));
    }
    app.done();
    let made = app.cpu.made.load(Ordering::Relaxed);
    println!("20 saves 10 ms apart: {made} package, written {:?} after the first", started.elapsed());
    assert_eq!(made, 1);
    assert_eq!(app.folder_files().len(), 1);
    drop(running);
}

#[test]
fn a_new_and_edited_open_artwork_is_pushed_by_its_actual_saves() {
    use crate::tests::{pixel, sample, session};
    EDITION.set(Edition::V2);
    let Some(s) = session(96, 96) else { return };
    let app = App::new("automatic-real-saves", &["keep_artworks"]);
    app.folders().use_maker(Arc::new(SharePackages), AT_ONCE);
    let dir = app.store.new_folder(None);
    s.set_name("Automatic".to_owned());
    s.use_plugins(Arc::clone(&app.plugins));
    Arc::clone(&s).start_autosave(dir.clone());
    s.save(dir.clone()).unwrap();
    app.done();
    assert_eq!(app.access.writes.load(Ordering::Relaxed), 1, "the initial save was pushed");
    let first = app.folder_files()["Automatic.procraft"].clone();

    s.stroke_begin(crate::PointerKind::Stylus, vec![sample(8.0, 8.0, 0.0)]);
    s.stroke_add(vec![sample(80.0, 20.0, 16.0)]);
    s.stroke_end(vec![]);
    let _ = pixel(&s, 0, 0);
    let started = Instant::now();
    while app.access.writes.load(Ordering::Relaxed) < 2 && started.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.access.writes.load(Ordering::Relaxed), 2, "the autosave was pushed while open");
    app.done();
    let share = app.root.join("automatic-share.procraft");
    let path = Path::new(&dir);
    s.export_package(share.to_string_lossy().into_owned(), seed_of(path), time_lapse_of(path)).unwrap();
    let updated = &app.folder_files()["Automatic.procraft"];
    assert_ne!(updated, &first, "the package contains the edit");
    assert_eq!(updated, &std::fs::read(share).unwrap(), "the package matches the open artwork");
    s.stop_autosave();
}

/// An artwork busy each time its package is asked for (a stroke under way) is asked again before
/// long, and written once it can be.
#[test]
fn a_busy_artwork_is_written_once_it_can_be() {
    on_both(|_edition| {
        let app = App::new("busy", &["keep_artworks"]);
        let dir = app.artwork("Busy", [1, 2, 3, 255]);
        app.cpu.busy.store(3, Ordering::Relaxed);
        app.saved(&dir);
        assert_eq!(app.cpu.made.load(Ordering::Relaxed), 1);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Busy.procraft"]);
        assert_eq!(app.access.writes.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn a_time_lapse_video_goes_into_the_folder_too() {
    on_both(|_edition| {
        let app = App::new("video", &["keep_videos"]);
        let video = app.root.join("export.mp4");
        std::fs::write(&video, [1u8; 100]).unwrap();
        app.video(&video, "Dragon");
        assert_eq!(app.folder_files().get("Dragon time-lapse.mp4").map(Vec::len), Some(100));
        // exported again: over its own
        std::fs::write(&video, [2u8; 50]).unwrap();
        app.video(&video, "Dragon");
        assert_eq!(app.folder_files().get("Dragon time-lapse.mp4").map(Vec::len), Some(50));
        // one there someone else wrote under that name: never over it
        app.written_elsewhere("Wyvern time-lapse.mp4", &[9u8; 10]);
        app.video(&video, "Wyvern");
        let files = app.folder_files();
        assert_eq!(files.get("Wyvern time-lapse.mp4").map(Vec::len), Some(10));
        assert_eq!(files.get("Wyvern time-lapse 2.mp4").map(Vec::len), Some(50));
        // the video stays where the app made it, and the copy version 2's was handed is let go
        assert!(video.exists());
        let handed = app.root.join("plugins").join(ID).join("data").join(crate::plugin_host::EXPORTS);
        assert_eq!(std::fs::read_dir(handed).map_or(0, Iterator::count), 0);
    });
}

/// In an app whose videos are animations (`export.done` of kind `video`), version 2's puts each one
/// exported in the folder under the name the app gave it, over its own as a time-lapse goes over
/// its own; another kind of export (a picture) stays out.
#[test]
fn an_animation_video_exported_goes_into_the_folder_under_its_own_name() {
    EDITION.set(Edition::V2);
    let running = Running(Edition::V2);
    let app = App::new("animation", &["keep_videos"]);
    let video = app.root.join("Walk cycle.mp4");
    std::fs::write(&video, [3u8; 40]).unwrap();
    app.plugins.export_done("video", &video, "Walk cycle");
    app.done();
    std::fs::write(&video, [4u8; 30]).unwrap();
    app.plugins.export_done("video", &video, "Walk cycle");
    app.done();
    let picture = app.root.join("Walk cycle.png");
    std::fs::write(&picture, [5u8; 20]).unwrap();
    app.plugins.export_done("image", &picture, "Walk cycle");
    app.done();
    let files = app.folder_files();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["Walk cycle.mp4"]);
    assert_eq!(files.get("Walk cycle.mp4").map(Vec::len), Some(30));
    drop(running);
}

/// The packages written for the folder are Share's, byte for byte: made from the artwork while it
/// is open (20 saves of it, painted between), and from its folder once it was left.
#[test]
fn twenty_saves_of_an_open_artwork_write_shares_package_each_time() {
    on_both(|_edition| {
        use crate::tests::{pixel, sample, session};
        let Some(s) = session(96, 96) else { return };
        let app = App::new("share", &["keep_artworks"]);
        app.folders().use_maker(Arc::new(SharePackages), AT_ONCE);
        let dir = PathBuf::from(app.store.new_folder(None));
        let at = dir.to_string_lossy().into_owned();
        s.set_name("Share's".to_owned());
        s.use_plugins(Arc::clone(&app.plugins));
        // open there, as the app keeps it saved there
        opened(&dir, Arc::downgrade(&s));
        let share = app.root.join("share.procraft");
        let mut took = Duration::ZERO;
        for i in 0..20 {
            let y = 8.0 + i as f32 * 4.0;
            s.set_color((i as f32 * 0.37).fract(), 0.5, 0.2);
            s.stroke_begin(crate::PointerKind::Stylus, vec![sample(8.0, y, 0.0)]);
            s.stroke_add(vec![sample(80.0, y + 3.0, 16.0)]);
            s.stroke_end(vec![]);
            let _ = pixel(&s, 0, 0);
            s.save(at.clone()).unwrap();
            let started = Instant::now();
            app.done();
            took += started.elapsed();
            s.export_package(share.to_string_lossy().into_owned(), seed_of(&dir), time_lapse_of(&dir)).unwrap();
            let files = app.folder_files();
            assert_eq!(files.len(), 1, "save {i}");
            assert_eq!(files.get("Shares.procraft"), Some(&std::fs::read(&share).unwrap()), "save {i}");
        }
        println!("20 saves: 20 packages identical to Share's, {:?} each on average", took / 20);
        assert_eq!(app.access.writes.load(Ordering::Relaxed), 20);
        // painted on once more and left: written again from its folder, as Share makes it of the
        // artwork opened again
        s.stroke_begin(crate::PointerKind::Stylus, vec![sample(8.0, 90.0, 0.0)]);
        s.stroke_add(vec![sample(80.0, 92.0, 16.0)]);
        s.stroke_end(vec![]);
        let _ = pixel(&s, 0, 0);
        let saved = Arc::clone(&s).save_to_leave(at.clone());
        assert_eq!(saved, crate::project::Leaving::Left);
        s.release_canvas();
        app.saved(&dir);
        let again = CanvasSession::open(at.clone()).unwrap();
        assert!(again.prepare_offscreen());
        again.export_package(share.to_string_lossy().into_owned(), seed_of(&dir), time_lapse_of(&dir)).unwrap();
        assert_eq!(app.folder_files().get("Shares.procraft"), Some(&std::fs::read(&share).unwrap()));
    });
}

/// The package made for a plugin's folder waits for a stroke under way, and never cuts it short.
#[test]
fn a_package_waits_for_a_stroke_under_way() {
    use crate::tests::{pixel, sample, session};
    let Some(s) = session(64, 64) else { return };
    let to = std::env::temp_dir().join(format!("procraft-folders-busy-{}.procraft", std::process::id()));
    s.stroke_begin(crate::PointerKind::Stylus, vec![sample(8.0, 8.0, 0.0)]);
    s.stroke_add(vec![sample(40.0, 20.0, 16.0)]);
    let made = s.export_package_when(to.to_string_lossy().into_owned(), 1, None, true).unwrap();
    assert!(!made && !to.exists(), "not while a stroke is under way");
    assert!(s.shared.lock().stroke.is_some(), "the stroke goes on");
    s.stroke_end(vec![]);
    let _ = pixel(&s, 0, 0);
    assert!(s.export_package_when(to.to_string_lossy().into_owned(), 1, None, true).unwrap());
    assert!(procraft_engine::native::read(&std::fs::read(&to).unwrap()).is_ok());
    let _ = std::fs::remove_file(&to);
}

/// The artwork in `dir` opened in the app and left as it was: its time on it counted, saved as
/// leaving saves it, the plugin told (as the session tells it) and its work done.
fn opened_and_left(app: &App, dir: &Path) {
    let at = dir.to_string_lossy().into_owned();
    let s = CanvasSession::open(at.clone()).unwrap();
    s.use_plugins(Arc::clone(&app.plugins));
    Arc::clone(&s).start_autosave(at.clone());
    s.add_tracked_time(90_000);
    s.stop_autosave();
    s.save(at).unwrap();
    app.done();
}

#[test]
fn gallery_stack_and_moves_sync_only_the_affected_artworks() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-stack-moves", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    let third = app.artwork("Third", [4, 4, 4, 255]);
    for artwork in [&dragon, &other, &third] {
        app.saved(artwork);
    }
    let untouched = app.artwork("Not pushed", [5, 5, 5, 255]);
    let stack = app.store.stack_picked(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    app.done();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Stack/Dragon.procraft".into(), "Stack/Other.procraft".into(), "Third.procraft".into()])
    );
    assert!(untouched.exists());

    let dragon = app.gallery().into_iter().find(|(name, _)| name == "Dragon").unwrap().1;
    app.store.move_entry(dragon.to_string_lossy().into_owned(), 0, Some(app.store.root()));
    app.store.put_onto(third.to_string_lossy().into_owned(), stack.clone());
    app.done();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Dragon.procraft".into(), "Stack/Other.procraft".into(), "Stack/Third.procraft".into()])
    );

    let fourth = app.artwork("Fourth", [6, 6, 6, 255]);
    let dragon = app.gallery().into_iter().find(|(name, _)| name == "Dragon").unwrap().1;
    app.store.put_onto(fourth.to_string_lossy().into_owned(), dragon.to_string_lossy().into_owned());
    app.done();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from([
            "Stack 2/Dragon.procraft".into(),
            "Stack 2/Fourth.procraft".into(),
            "Stack/Other.procraft".into(),
            "Stack/Third.procraft".into(),
        ]),
        "renames: {:?}, notices: {:?}", app.access.renamed.lock().unwrap(), app.told()
    );
}

#[test]
fn duplicating_an_artwork_automatically_keeps_the_copy() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-duplicate", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);
    let _untouched = app.artwork("Not pushed", [3, 3, 3, 255]);
    let copy = app.store.duplicate(dragon.to_string_lossy().into_owned());
    app.done();
    assert!(Path::new(&copy).exists());
    assert_eq!(app.folder_packages(), BTreeSet::from(["Dragon.procraft".into(), "Dragon_2.procraft".into()]));
}

#[test]
fn an_empty_stack_is_kept_and_renamed_without_pushing_other_artworks() {
    EDITION.set(Edition::V2);
    let mut app = App::new("automatic-empty-stack", &["keep_artworks"]);
    app.store = ArtworkStore::open_keeping_empty_stacks(app.store.root());
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let untouched = app.artwork("Not pushed", [3, 3, 3, 255]);
    let stack = app.store.stack(Vec::new());
    app.done();
    assert!(app.folder.join("Stack/Stack.json").is_file());
    assert!(Path::new(&stack).exists());
    assert!(untouched.exists());
    assert!(app.folder_packages().is_empty());
    app.store.rename_stack(stack, "Fables".into());
    app.done();
    assert!(app.folder.join("Fables/Stack.json").is_file());
    assert!(!app.folder.join("Stack").exists());
    assert!(app.folder_packages().is_empty());
}

#[test]
fn combining_stacks_automatically_moves_only_the_selected_artworks() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-merge-stacks", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    let first = app.store.stack(vec![dragon.to_string_lossy().into_owned()]);
    app.done();
    let second = app.store.stack(vec![other.to_string_lossy().into_owned()]);
    app.done();
    let _untouched = app.artwork("Not pushed", [4, 4, 4, 255]);
    let into = app.store.stack_picked(vec![first.clone(), second.clone()]);
    app.done();
    let folder = if into == first { "Stack" } else { "Stack 2" };
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from([format!("{folder}/Dragon.procraft"), format!("{folder}/Other.procraft")])
    );
}

#[test]
fn an_automatic_move_failure_is_reported() {
    EDITION.set(Edition::V2);
    let app = App::new("automatic-move-failure", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);
    app.access.fail_renames.store(true, Ordering::Relaxed);
    app.store.stack(vec![dragon.to_string_lossy().into_owned()]);
    app.done();
    assert_eq!(app.folder_packages(), BTreeSet::from(["Dragon.procraft".into()]));
    assert!(app.told().iter().any(|message| message.contains("couldn't be pushed")));
    app.access.fail_renames.store(false, Ordering::Relaxed);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(app.folder_packages(), BTreeSet::from(["Stack/Dragon.procraft".into()]));
}

#[test]
fn renaming_in_the_gallery_automatically_keeps_the_folder_in_sync() {
    on_both(|_| {
        let app = App::new("rename-automatically", &["keep_artworks"]);
        app.plugins.gallery_opened(Arc::clone(&app.store));
        let dragon = app.artwork("Dragon", [5, 6, 7, 255]);
        app.saved(&dragon);
        app.store.rename(dragon.to_string_lossy().into_owned(), "Wyvern".into());
        app.done();
        let files = app.folder_files();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
        assert_eq!(package_says(&files["Wyvern.procraft"]).0, "Wyvern");
        let writes = app.access.writes.load(Ordering::Relaxed);
        app.store.rename(dragon.to_string_lossy().into_owned(), "Wyvern".into());
        app.done();
        assert_eq!(app.access.writes.load(Ordering::Relaxed), writes);
        app.switch("keep_artworks", false);
        app.store.rename(dragon.to_string_lossy().into_owned(), "Local only".into());
        app.done();
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
    });
}

#[test]
fn renaming_a_stack_automatically_renames_its_folder() {
    EDITION.set(Edition::V2);
    let app = App::new("rename-stack-automatically", &["keep_artworks"]);
    app.plugins.gallery_opened(Arc::clone(&app.store));
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    let other = app.artwork("Other", [3, 3, 3, 255]);
    let stack = app.store.stack(vec![dragon.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()]);
    for (_, artwork) in app.gallery() {
        app.saved(&artwork);
    }
    app.store.rename_stack(stack, "Fables".into());
    app.done();
    assert_eq!(
        app.folder_packages(),
        BTreeSet::from(["Fables/Dragon.procraft".into(), "Fables/Other.procraft".into()])
    );
}

#[test]
fn renaming_an_artwork_renames_its_file_in_the_folder_and_writes_no_second_one() {
    on_both(|_edition| {
        // #441: renamed in the app, it was written under its new name beside the old file, which
        // every other device then brought in as a second artwork
        let app = App::new("rename", &["keep_artworks", "bring_in"]);
        let dir = app.artwork("1", [5, 6, 7, 255]);
        app.saved(&dir);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["1.procraft"]);
        app.store.rename(dir.to_string_lossy().into_owned(), "2".to_owned());
        app.saved(&dir);
        let files = app.folder_files();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["2.procraft"], "one file, renamed");
        assert_eq!(package_says(files.get("2.procraft").unwrap()).0, "2");
        assert_eq!(*app.access.renamed.lock().unwrap(), [("1.procraft".to_owned(), "2.procraft".to_owned())]);
        // nothing comes back in from it, and saves as it was write nothing more
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
        let writes = app.access.writes.load(Ordering::Relaxed);
        opened_and_left(&app, &dir);
        assert_eq!(app.access.writes.load(Ordering::Relaxed), writes, "left as it was: not written again");
        assert_eq!(app.gallery().len(), 1);
        // a folder that can't rename its files: written on under the name it has, never a second file
        app.access.fail_renames.store(true, Ordering::Relaxed);
        app.store.rename(dir.to_string_lossy().into_owned(), "3".to_owned());
        app.saved(&dir);
        let files = app.folder_files();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["2.procraft"]);
        assert_eq!(package_says(files.get("2.procraft").unwrap()).0, "3");
        // and renamed once it can be
        app.access.fail_renames.store(false, Ordering::Relaxed);
        app.save_over(&dir, "3", [8, 8, 8, 255]);
        app.saved(&dir);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["3.procraft"]);
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
        assert_eq!(app.gallery().len(), 1);
    });
}

#[test]
fn an_artwork_opened_and_left_as_it_was_takes_a_newer_one_from_the_folder_over_it() {
    on_both(|_edition| {
        // #441: edited on another device, then opened (and left) here before the gallery brought it
        // in: leaving saved it, which counted as a change here, so the newer one came in beside it as
        // a copy "(from folder)", and this one went to the folder under a name of its own
        let app = App::new("left-as-it-was", &["keep_artworks", "bring_in"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        let writes = app.access.writes.load(Ordering::Relaxed);
        app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
        opened_and_left(&app, &dragon);
        assert_eq!(app.access.writes.load(Ordering::Relaxed), writes, "nothing written over theirs, nor beside it");
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
        let gallery = app.gallery();
        assert_eq!(gallery.len(), 1, "{gallery:?}");
        let now = &gallery[0].1;
        assert_eq!(artwork_colour(now), [40, 50, 60, 255]);
        // painted on here from then on, it goes over the same file
        app.save_over(now, "Dragon", [9, 9, 9, 255]);
        app.saved(now);
        let files = app.folder_files();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["Dragon.procraft"]);
        assert_ne!(files.get("Dragon.procraft"), Some(&package_bytes("Dragon", [40, 50, 60, 255])), "written over");
        assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());
    });
}

#[test]
fn a_file_renamed_in_the_folder_by_another_device_is_followed_not_brought_in_again() {
    on_both(|_edition| {
        let app = App::new("renamed-there", &["keep_artworks", "bring_in"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        // another device's artwork renamed: the file renamed as it was (its size and time kept)
        std::fs::rename(app.folder.join("Dragon.procraft"), app.folder.join("Wyvern.procraft")).unwrap();
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!(brought, FolderBroughtIn::default(), "followed, nothing brought in");
        // saved here as it was: nothing written, the old name not put back
        opened_and_left(&app, &dragon);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
        // then written there with its new name: it comes in over this one
        app.written_elsewhere("Wyvern.procraft", &package_bytes("Wyvern", [3, 3, 3, 255]));
        let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
        let gallery = app.gallery();
        assert_eq!(gallery.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Wyvern"]);
        // and painted on here, it goes over that file
        app.save_over(&gallery[0].1, "Wyvern", [4, 4, 4, 255]);
        app.saved(&gallery[0].1);
        assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
    });
}

#[test]
fn a_file_taken_out_of_the_folder_is_not_put_back_unless_its_artwork_changes() {
    on_both(|_edition| {
        let app = App::new("taken-out", &["keep_artworks"]);
        let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
        app.saved(&dragon);
        std::fs::remove_file(app.folder.join("Dragon.procraft")).unwrap();
        opened_and_left(&app, &dragon);
        assert!(app.folder_files().is_empty(), "not put back");
        app.save_over(&dragon, "Dragon", [3, 3, 3, 255]);
        app.saved(&dragon);
        let files = app.folder_files();
        assert_eq!(files.len(), 1, "{:?}", files.keys());
        assert_eq!(package_says(files.values().next().unwrap()).0, "Dragon");
    });
}

#[test]
fn saves_count_what_changed_an_artwork_not_its_being_saved() {
    use crate::tests::{sample, session};
    let Some(s) = session(32, 32) else { return };
    let dir = std::env::temp_dir().join(format!("procraft-folders-changes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let at = dir.to_string_lossy().into_owned();
    s.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(0), "a new artwork");
    s.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(0), "saved again as it was");
    s.stroke_begin(crate::PointerKind::Stylus, vec![sample(4.0, 4.0, 0.0)]);
    s.stroke_end(vec![sample(20.0, 20.0, 16.0)]);
    s.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(1), "painted on");
    s.add_tracked_time(60_000);
    s.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(1), "only its time counted");
    assert!(s.set_name("Renamed".to_owned()));
    s.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(2), "renamed");
    // opened again: counted on from there, and opening it is no change
    let again = CanvasSession::open(at.clone()).unwrap();
    Arc::clone(&again).start_autosave(at.clone());
    again.stop_autosave();
    again.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(2));
    assert!(again.set_name("Again".to_owned()));
    again.save(at.clone()).unwrap();
    assert_eq!(crate::project::changes_in(&dir), Some(3));
    // renamed in the gallery: a change too
    let store = ArtworkStore::open(
        std::env::temp_dir().join("procraft-folders-changes-gallery").to_string_lossy().into_owned(),
    );
    store.rename(at.clone(), "From the gallery".to_owned());
    assert_eq!(crate::project::changes_in(&dir), Some(4));
    store.rename(at.clone(), "From the gallery".to_owned());
    assert_eq!(crate::project::changes_in(&dir), Some(4), "the same name: no change");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_devices_sharing_a_folder_keep_one_file_through_edits_on_each_and_a_rename() {
    on_both(|_edition| {
        // #441 end to end: two devices' apps keeping their artworks in one folder
        let pause = || std::thread::sleep(Duration::from_millis(30));
        let a = App::new("two-a", &["keep_artworks", "bring_in"]);
        let b = App::sharing("two-b", &["keep_artworks", "bring_in"], &a.folder);
        let dragon = a.artwork("Dragon", [1, 2, 3, 255]);
        a.saved(&dragon);
        assert_eq!(b.plugins.gallery_opened(Arc::clone(&b.store)).added, 1);
        let on_b = b.gallery()[0].1.clone();
        // B opened and left it as it was: nothing written back
        opened_and_left(&b, &on_b);
        assert_eq!(b.access.writes.load(Ordering::Relaxed), 0);
        // edited on B, written over the same file
        pause();
        b.save_over(&on_b, "Dragon", [4, 5, 6, 255]);
        b.saved(&on_b);
        assert_eq!(a.folder_files().keys().collect::<Vec<_>>(), ["Dragon.procraft"]);
        // A opens and leaves it before its gallery brings that in: nothing written, beside or over
        let writes = a.access.writes.load(Ordering::Relaxed);
        opened_and_left(&a, &dragon);
        assert_eq!(a.access.writes.load(Ordering::Relaxed), writes);
        // then its gallery brings B's in over its own: one artwork, B's picture, one file
        let brought = a.plugins.gallery_opened(Arc::clone(&a.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
        let on_a = a.gallery()[0].1.clone();
        assert_eq!(a.gallery().len(), 1);
        let in_folder = |app: &App| package_says(app.folder_files().get("Dragon.procraft").unwrap()).1;
        assert_eq!(artwork_colour(&on_a), in_folder(&a), "B's, as it wrote it");
        assert_eq!(b.plugins.gallery_opened(Arc::clone(&b.store)), FolderBroughtIn::default());
        // edited on A in turn: B takes it over its own
        pause();
        a.save_over(&on_a, "Dragon", [7, 8, 9, 255]);
        a.saved(&on_a);
        let brought = b.plugins.gallery_opened(Arc::clone(&b.store));
        assert_eq!((brought.added, brought.updated, brought.copies), (0, 1, 0));
        assert_eq!(b.gallery().len(), 1);
        assert_eq!(artwork_colour(&b.gallery()[0].1), in_folder(&b), "A's, as it wrote it");
        // renamed on A: the file renamed and written; never a second file
        pause();
        a.store.rename(on_a.to_string_lossy().into_owned(), "Wyvern".to_owned());
        a.saved(&on_a);
        assert_eq!(a.folder_files().keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
        // B (which saw only the file renamed and rewritten at once) brings it in, and its own copy,
        // left as it was, is never put back in the folder under its old name
        assert_eq!(b.plugins.gallery_opened(Arc::clone(&b.store)).added, 1);
        let old_on_b = b.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1;
        opened_and_left(&b, &old_on_b);
        b.saved(&old_on_b);
        assert_eq!(a.folder_files().keys().collect::<Vec<_>>(), ["Wyvern.procraft"]);
        println!(
            "two devices: {} writes and {} renames by A, {} writes by B, files at the end: {:?}",
            a.access.writes.load(Ordering::Relaxed),
            a.access.renamed.lock().unwrap().len(),
            b.access.writes.load(Ordering::Relaxed),
            a.folder_files().keys().collect::<Vec<_>>()
        );
        drop(b);
    });
}

/// A Pull asked once holds back what it would replace of the gallery's, and says of it; asked
/// again, it goes ahead, in the gallery copy's place. What would come beside, or as a new
/// document, it does at once: nothing of the gallery's is touched.
#[test]
fn a_pull_holds_back_what_it_would_replace_and_a_pull_again_goes_ahead() {
    EDITION.set(Edition::V2);
    let pull = |app: &App| {
        assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
        app.done();
    };
    let app = App::new("pull-holds", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);

    // newer there, the same here: a Pull says of it and holds
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
    pull(&app);
    let told = app.told().join(" ");
    assert!(told.contains("Pull would replace: Dragon"), "{told}");
    assert_eq!(artwork_colour(&dragon), [2, 2, 2, 255], "the gallery's kept as it was");
    assert_eq!(app.gallery().len(), 1, "nothing beside it either");
    assert_eq!(
        package_says(&app.folder_files()["Dragon.procraft"]).1,
        [40, 50, 60, 255],
        "the folder's left as it was"
    );

    // asked again: it goes ahead, in the gallery copy's place
    pull(&app);
    let now = app.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1;
    assert_ne!(now, dragon, "in its place");
    assert!(!dragon.exists());
    assert_eq!(artwork_colour(&now), [40, 50, 60, 255]);
    assert_eq!(app.gallery().len(), 1, "no second Dragon");

    // nothing held any more: a Pull again reports that nothing changed
    pull(&app);
    assert_eq!(app.told(), ["Pull: 0 added, 0 updated, 0 copies, 0 failed."]);
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!(brought, FolderBroughtIn::default());
    assert_eq!(app.told(), Vec::<String>::new());

    // the folder picked again: what was held goes with it (the picking), and a Pull holds again
    app.save_over(&now, "Dragon", [7, 7, 7, 255]);
    app.saved(&now);
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [70, 80, 90, 255]));
    assert!(app.plugins.set_folder(
        format!("{ID}.folder"),
        app.folder.to_string_lossy().into_owned(),
        "Synced".to_owned()
    ));
    app.done();
    pull(&app);
    let told = app.told().join(" ");
    assert!(told.contains("Pull would replace: Dragon"), "{told}");
    assert_eq!(artwork_colour(&now), [7, 7, 7, 255], "still nothing written over");

    // an automatic look must not bypass the pending confirmation
    let brought = app.plugins.gallery_opened(Arc::clone(&app.store));
    assert_eq!((brought.added, brought.updated, brought.copies), (0, 0, 0));
    assert_eq!(artwork_colour(&now), [7, 7, 7, 255]);
    pull(&app);
    let now = app.gallery().into_iter().find(|(n, _)| n == "Dragon").unwrap().1;
    assert_eq!(artwork_colour(&now), [70, 80, 90, 255]);
    assert_eq!(app.gallery().len(), 1);
    assert_eq!(app.folder_files().keys().collect::<Vec<_>>(), ["Dragon.procraft"]);
}

#[test]
fn a_pull_confirms_only_the_exact_replacements_previously_shown() {
    EDITION.set(Edition::V2);
    let app = App::new("pull-changed-confirmation", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [1, 2, 3, 255]);
    let lion = app.artwork("Lion", [4, 5, 6, 255]);
    app.saved(&dragon);
    app.saved(&lion);
    let pull = || {
        assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
        app.done();
    };

    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [10, 20, 30, 255]));
    pull();
    assert_eq!(artwork_colour(&dragon), [1, 2, 3, 255]);

    // An unreachable folder must not discard the pending confirmation.
    app.access.unreachable.store(true, Ordering::Relaxed);
    pull();
    app.access.unreachable.store(false, Ordering::Relaxed);
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)).updated, 0);
    assert_eq!(artwork_colour(&dragon), [1, 2, 3, 255]);

    // A changed file and a newly changed artwork were not part of the confirmation.
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [11, 21, 31, 255]));
    app.written_elsewhere("Lion.procraft", &package_bytes("Lion", [40, 50, 60, 255]));
    pull();
    assert_eq!(artwork_colour(&dragon), [1, 2, 3, 255]);
    assert_eq!(artwork_colour(&lion), [4, 5, 6, 255]);
    let notice = app.told().join(" ");
    assert!(notice.contains("Dragon") && notice.contains("Lion"), "{notice}");

    pull();
    let gallery = app.gallery();
    let colour = |name| artwork_colour(&gallery.iter().find(|(n, _)| n == name).unwrap().1);
    assert_eq!(colour("Dragon"), [11, 21, 31, 255]);
    assert_eq!(colour("Lion"), [40, 50, 60, 255]);
}

/// A Pull brings what would come beside the gallery's (it changed on both sides), or as a new
/// document, without asking: nothing of the gallery's is touched by either.
#[test]
fn a_pull_brings_what_would_be_a_copy_without_asking() {
    EDITION.set(Edition::V2);
    let app = App::new("pull-beside", &["keep_artworks", "bring_in"]);
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.saved(&dragon);
    // changed here (saved, its package not written yet) and there: a copy, no asking
    app.switch("keep_artworks", false);
    app.save_over(&dragon, "Dragon", [11, 12, 13, 255]);
    app.saved(&dragon);
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [70, 80, 90, 255]));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
    app.done();
    assert_eq!(app.told(), ["Pull: 0 added, 0 updated, 1 copies, 0 failed."]);
    assert_eq!(artwork_colour(&dragon), [11, 12, 13, 255]);
    let copy = app.gallery().into_iter().find(|(n, _)| n == "Dragon (from folder)").unwrap().1;
    assert_eq!(artwork_colour(&copy), [70, 80, 90, 255]);
    assert_eq!(app.gallery().len(), 2);

    // one the gallery never had: in as a new document, no asking
    app.written_elsewhere("Found.procraft", &package_bytes("Found", [9, 8, 7, 255]));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
    app.done();
    assert_eq!(app.told(), ["Pull: 1 added, 0 updated, 0 copies, 0 failed."]);
    assert_eq!(app.gallery().len(), 3);
}

#[test]
fn gallery_push_does_not_run_pull() {
    EDITION.set(Edition::V2);
    let app = App::new("push-not-pull", &["keep_artworks", "bring_in"]);
    app.done();
    app.written_elsewhere("Found.procraft", &package_bytes("Found", [9, 8, 7, 255]));
    let actions = app.plugins.actions_in(crate::PluginPlace::Gallery);
    let push = actions.iter().find(|action| action.label == "Push").unwrap();
    let pull = actions.iter().find(|action| action.label == "Pull").unwrap();
    assert!(app.plugins.gallery_action_brought(&push.key).is_some());
    app.done();
    assert!(app.gallery().is_empty(), "Push must not import files");
    let notice = app.plugins.take_plugin_notice().expect("Push reports its result");
    assert!(notice.starts_with("Push:"), "{notice}");
    assert!(app.plugins.gallery_action_brought(&pull.key).is_some());
    app.done();
    assert_eq!(app.gallery().len(), 1, "Pull imports the waiting file");
}

#[test]
fn gallery_pull_reports_imports_no_changes_and_folder_failure() {
    EDITION.set(Edition::V2);
    let app = App::new("pull-feedback", &["bring_in"]);
    app.written_elsewhere("Found.procraft", &package_bytes("Found", [9, 8, 7, 255]));
    let pull = app
        .plugins
        .actions_in(crate::PluginPlace::Gallery)
        .into_iter()
        .find(|action| action.label == "Pull")
        .expect("Pull is offered in the gallery");
    let run = || {
        assert!(app.plugins.gallery_action_brought(&pull.key).is_some());
        app.done();
        app.plugins.take_plugin_notice().expect("Pull reports its result")
    };
    assert_eq!(run(), "Pull: 1 added, 0 updated, 0 copies, 0 failed.");
    assert_eq!(run(), "Pull: 0 added, 0 updated, 0 copies, 0 failed.");
    app.access.unreachable.store(true, Ordering::Relaxed);
    assert_eq!(run(), "Pull failed: the storage folder couldn't be read.");
}

#[test]
fn pull_confirmation_is_shown_for_an_artwork_with_an_invisible_character_in_its_name() {
    EDITION.set(Edition::V2);
    let app = App::new("pull-unusual-name", &["keep_artworks", "bring_in"]);
    let name = "Dragon\u{200b}Drawing";
    let artwork = app.artwork(name, [2, 2, 2, 255]);
    app.saved(&artwork);
    let file = app.folder_packages().into_iter().next().unwrap();
    app.written_elsewhere(&file, &package_bytes(name, [40, 50, 60, 255]));
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
    app.done();
    let notice = app.plugins.take_plugin_notice().expect("confirmation is visible");
    assert!(notice.contains("Pull again to confirm"), "{notice}");
    assert_eq!(artwork_colour(&artwork), [2, 2, 2, 255]);
}

/// Push asked: what the gallery has that the folder hasn't is kept there now, once — a Push again
/// writes nothing (what is there as it was isn't written again).
#[test]
fn a_push_keeps_the_gallerys_in_the_folder_now_and_a_push_again_writes_nothing() {
    EDITION.set(Edition::V2);
    let app = App::new("push", &[]);
    let dir = app.artwork("Pushed", [1, 2, 3, 255]);
    app.saved(&dir);
    assert!(app.folder_files().is_empty(), "no keeping yet: the feature is off");

    // the plugin on, the feature on, and Push asked: the gallery's kept in the folder now
    assert!(app.plugins.set_on(ID.to_owned(), true));
    app.done();
    app.switch("keep_artworks", true);
    let push = app
        .plugins
        .actions_in(crate::PluginPlace::Gallery)
        .into_iter()
        .find(|action| action.label == "Push")
        .expect("Push is offered in the gallery");
    assert!(app.plugins.gallery_action_brought(&push.key).is_some());
    app.done();
    assert_eq!(
        app.plugins.take_plugin_notice().as_deref(),
        Some("Push: 1 written or moved; 0 unchanged or newer in folder; 0 busy (retrying); 0 failed.")
    );
    let files = app.folder_files();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["Pushed.procraft"]);
    assert_eq!(package_says(files.get("Pushed.procraft").unwrap()).0, "Pushed");
    let as_pushed = files.get("Pushed.procraft").unwrap().clone();
    let writes = app.access.writes.load(Ordering::Relaxed);

    // a Push again: nothing written (what is there as it was isn't written again)
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(
        app.plugins.take_plugin_notice().as_deref(),
        Some("Push: 0 written or moved; 1 unchanged or newer in folder; 0 busy (retrying); 0 failed.")
    );
    assert_eq!(app.access.writes.load(Ordering::Relaxed), writes, "nothing written again");
    assert_eq!(app.gallery().len(), 1);

    // saved anew (its keep writes it) and Push asked: the new picture where its own is, only it,
    // and nothing written again for it
    app.save_over(&dir, "Pushed", [4, 5, 6, 255]);
    app.saved(&dir);
    let writes = app.access.writes.load(Ordering::Relaxed);
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(app.access.writes.load(Ordering::Relaxed), writes, "as it was: not written again");
    let files = app.folder_files();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["Pushed.procraft"]);
    assert_ne!(files.get("Pushed.procraft").unwrap(), &as_pushed, "the new picture there");
}

#[test]
fn a_push_retries_a_busy_artwork_even_without_a_pending_save() {
    EDITION.set(Edition::V2);
    let app = App::new("push-busy", &["keep_artworks"]);
    app.artwork("Busy", [4, 5, 6, 255]);
    app.cpu.busy.store(3, Ordering::Relaxed);

    assert!(app.plugins.plugin_command_brought(&format!("{ID}:push")).is_some());
    app.done();
    assert_eq!(
        app.plugins.take_plugin_notice().as_deref(),
        Some("Push: 0 written or moved; 0 unchanged or newer in folder; 1 busy (retrying); 0 failed.")
    );
    assert_eq!(package_says(&app.folder_files()["Busy.procraft"]).0, "Busy");
    assert_eq!(app.cpu.made.load(Ordering::Relaxed), 1);
    assert_eq!(app.cpu.busy.load(Ordering::Relaxed), 0);
}

/// The app tells the plugin it started (as the plugin asks for it): the folder looked at once, as
/// a Pull is — what changed there comes in (and what would be replaced held for a Pull again).
#[test]
fn the_app_tells_the_plugin_it_started_and_the_folder_is_looked_at() {
    EDITION.set(Edition::V2);
    let app = App::bare("start-pull");
    app.written_elsewhere("From the phone.procraft", &package_bytes("From the phone", [0, 128, 255, 255]));

    // the plugin on and the feature on: it starts, is told the app started (as it asks for it),
    // and looks
    assert!(app.plugins.set_on(ID.to_owned(), true));
    app.switch("bring_in", true);
    let gallery = app.gallery();
    assert_eq!(gallery.len(), 1);
    assert_eq!(gallery[0].0, "From the phone");
    assert_eq!(artwork_colour(&gallery[0].1), [0, 128, 255, 255]);
    // looked at once: nothing twice
    assert_eq!(app.plugins.gallery_opened(Arc::clone(&app.store)), FolderBroughtIn::default());

    // and what it would replace it holds, as a Pull does
    let dragon = app.artwork("Dragon", [2, 2, 2, 255]);
    app.switch("keep_artworks", true);
    app.saved(&dragon);
    app.written_elsewhere("Dragon.procraft", &package_bytes("Dragon", [40, 50, 60, 255]));
    assert!(app.plugins.set_folder(
        format!("{ID}.folder"),
        app.folder.to_string_lossy().into_owned(),
        "Synced".to_owned()
    ));
    app.done();
    assert!(app.plugins.plugin_command_brought(&format!("{ID}:pull")).is_some());
    app.done();
    let told = app.told().join(" ");
    assert!(told.contains("Pull would replace: Dragon"), "{told}");
    assert_eq!(artwork_colour(&dragon), [2, 2, 2, 255], "nothing written over as it starts");
}

#[test]
fn a_fresh_plugin_manager_pulls_as_the_gallery_first_opens() {
    EDITION.set(Edition::V2);
    let app = App::new("restart-pull", &["bring_in"]);
    app.written_elsewhere("From another device.procraft", &package_bytes("From another device", [3, 7, 9, 255]));

    let restarted = Plugins::with_store(app.root.join("plugins").to_string_lossy().into_owned());
    restarted.use_folder_access(
        Arc::new(PlainFolderAccess),
        app.root.join("restart-work").to_string_lossy().into_owned(),
    );
    restarted.use_path_access(Arc::new(PlainFolderAccess));
    for line in app.plugins.kept_lines() {
        let (key, value) = line.split_once(' ').unwrap();
        restarted.read_kept(key.to_owned(), value.to_owned());
    }
    let brought = restarted.gallery_opened(Arc::clone(&app.store));
    assert_eq!(
        brought.added,
        1,
        "plugins: {:?}; safe mode: {:?}; notices: {:?}",
        restarted.plugins(),
        restarted.safe_mode_offer(),
        restarted.hooks().take_said()
    );
    let gallery = app.gallery();
    assert_eq!(gallery.len(), 1);
    assert_eq!(artwork_colour(&gallery[0].1), [3, 7, 9, 255]);
}

/// A plugin naming a closed gallery artwork names it; one open is refused until it is shut; one
/// gone is not found; its own name and an empty one change nothing; and the gallery's order and a
/// stack's members are as they were.
#[test]
fn a_gallery_artwork_is_named_by_a_plugin_and_left_whole() {
    use crate::documents::AppDocuments;
    use craft_plugin_host::documents::{DocumentAccess as _, DocumentError};

    let app = App::new("plugin-rename", &[]);
    let one = app.artwork("Dragon", [1, 2, 3, 255]);
    app.saved(&one);
    let two = app.artwork("Wyvern", [4, 5, 6, 255]);
    app.saved(&two);
    let stack = app.store.stack(vec![one.to_string_lossy().into_owned()]);
    let stack = PathBuf::from(stack);
    let one_id = folder_name(&one);
    let _ = two;
    let folders = app.folders();
    let documents = AppDocuments { folders: &folders, open: None };
    let order = |gallery: Vec<(String, PathBuf)>| -> Vec<String> {
        gallery.into_iter().map(|(_, dir)| folder_name(&dir)).collect()
    };
    let was = order(app.gallery());
    let inside = app.store.order(&stack);
    assert!(inside.contains(&one_id), "{inside:?}");

    // named, where it was in the gallery, and its stack's member still
    documents.rename(&one_id, "Tabby").unwrap();
    let gallery = app.gallery();
    assert_eq!(order(gallery.clone()), was);
    assert!(gallery.iter().any(|(name, _)| name == "Tabby"), "{gallery:?}");
    assert_eq!(app.store.order(&stack), inside);

    // its own name, and an empty one: quiet nothings
    documents.rename(&one_id, "Tabby").unwrap();
    documents.rename(&one_id, "  ").unwrap();
    let dir = stack.join(&inside.iter().find(|n| **n == one_id).unwrap());
    assert_eq!(artwork_name(&dir), "Tabby");

    // open: refused until it is shut again
    let open = CanvasSession::open(dir.to_string_lossy().into_owned()).unwrap();
    crate::folders::opened(&dir, Arc::downgrade(&open));
    assert!(matches!(documents.rename(&one_id, "Wyrm"), Err(DocumentError::Busy(_))));
    assert_eq!(artwork_name(&dir), "Tabby");
    drop(open);
    documents.rename(&one_id, "Wyrm").unwrap();
    assert_eq!(artwork_name(&dir), "Wyrm");

    // gone
    assert!(matches!(documents.rename("zz", "X"), Err(DocumentError::NotFound(_))));
}
