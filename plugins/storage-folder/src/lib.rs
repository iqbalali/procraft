//! Storage folder, a plugin for the Craft apps (ProCraft and ToonCraft, one file: its manifest's
//! `apps`): the documents, and the time-lapse videos exported, kept in a folder picked on its card
//! as well as in the app, and what changed there brought into the gallery: a folder a sync app
//! keeps in step between devices, say. It is version 2: everything below is its own work, through
//! the app's generic methods (`docs/plugins/v2.md`).
//!
//! - **Documents kept there** (Keep artworks in a folder, told `document.save`): once a document's
//!   saves stop for a while (at most so long after the first, sooner once it is left), it is written
//!   there as one file, the file Share makes (`document.export`, straight into the folder), named
//!   after it and renamed with it (the file there renamed, never a second written). Whether it
//!   changed goes by its revision, what it holds, not by its being saved: one opened and left as it
//!   was isn't written again. A file there that changed since it was written (another device wrote
//!   it) is never written over: unchanged here, the document waits for it to come in; changed here
//!   too, it goes under a name of its own beside it. Nor is a file it never wrote, or one taken away
//!   from there (or renamed on another device), put back unless the document changed here since.
//!   A document in a stack of the gallery is kept in a folder of the folder's, named after the
//!   stack (made when the first document of it is kept, renamed with the stack), so the folder
//!   holds the gallery's stacks as they are; the stacks' order is noted with the folder and kept
//!   again as the gallery opens (the gallery's own order noted too, and kept as far as the app's
//!   way in reaches: within the stacks).
//! - **Videos put there** (Save time-lapse videos there, told `export.done`): the copy the app hands
//!   it goes there too (`files.copy`), a time-lapse named after its document with `time-lapse`
//!   after it, another video (an animation's, in an app that has them) as the app named it.
//! - **Files brought in** (Bring in changes from the folder, told `gallery.open`, and Pull, on its
//!   card and in the gallery): a document's file there that changed since it was last written or
//!   read comes into the gallery (`gallery.import`): in its document's place if that didn't change
//!   meanwhile (and isn't open), else beside it as a copy; one the gallery never had, or deleted
//!   before it changed there, comes in as a new document. A file renamed there as it was (another
//!   device's document renamed) is followed, not brought in again. A Pull asked once holds back
//!   anything that would write over a document the gallery has, and says of it; asked again, it
//!   goes ahead. The app tells it `app.start` (as it asks for it), and it looks then too.
//! - **Push** (on its card and in the gallery): what was waiting for its saves to stop is kept
//!   now, and every document of the gallery's looked at — only what changed written, as a keep is.
//!
//! With folder deletion enabled, deleting a document removes its recorded file only if its stamp
//! and content still match; a changed or unrecognized file is kept. Push also retries deletions
//! missed earlier. With it disabled, the files and their records are kept for a later Push.
//! What it wrote and read is noted with the folder (`files.note`); the notes go when another folder is chosen.
//! A folder that can't be reached is told once, until it can be again.

mod notes;

use procraft_plugin::files::{FolderFile, Place};
use procraft_plugin::gallery::{self, Document, Placing};
use std::collections::{BTreeMap, BTreeSet};

use procraft_plugin::serde_json::{self, json, Map, Value};
use procraft_plugin::{Error, LogLevel, Plugin, call, commands, events, files, storage, timers, ui};

use notes::{Notes, Order, Plan, Record, StackNote, Stamp};

/// Its card's controls, by their keys: the folder (granted to it under this key), and the three
/// features.
const FOLDER: &str = "folder";
const KEEP_ARTWORKS: &str = "keep_artworks";
const DELETE_FROM_FOLDER: &str = "delete_from_folder";
const KEEP_VIDEOS: &str = "keep_videos";
const BRING_IN: &str = "bring_in";
const ACTIVITY: &str = "recent_activity";
const MOST_ACTIVITY: usize = 10;

/// How long a document waits after its last save, after it is left, at most after its first save
/// waiting, and before one that was busy is looked at again; milliseconds.
const SETTLE: u32 = 10_000;
const LEFT: u32 = 5_000;
const LONGEST: u32 = 120_000;
const AGAIN: u32 = 2_000;
/// How many times a document is tried again when it was busy each time it was looked at.
const MOST_TRIES: u32 = 30;
/// What a copy brought in beside a document changed on both sides is named after it with, and a
/// video put there after its document.
const COPY_NAMED: &str = "from folder";
const VIDEO_NAMED: &str = "time-lapse";
/// The exports put there (`export.done`'s `kind`): a time-lapse video, and any other video.
const TIME_LAPSE: &str = "time-lapse";
const VIDEO_KINDS: [&str; 2] = [TIME_LAPSE, "video"];
/// The file in the folder where what the devices share of its state is kept (the stacks' folders
/// and the gallery's order): the notes the app keeps are this device's alone, and the folder is
/// what a sync app carries between them.
const SHARED: &str = "ProCraft.json";
const DELETION_JOURNAL: &str = "ProCraft-deletions.json";
const DELETION_PREFIX: &str = "ProCraft-deletion-";
const STACK_DELETION_PREFIX: &str = "ProCraft-stack-deletion-";
const DELETION_TTL_MS: i64 = 90 * 24 * 60 * 60 * 1_000;
/// The file in a stack's folder where the folder's own id is kept: made once when the folder is,
/// the same on every device — by it the folder is known, its name never enters it.
const STACK_ID: &str = "Stack.json";
/// What it says, once, when its folder can't be reached, until it can be again.
const fn message(source: &'static str) -> &'static str {
    source
}

const UNREACHABLE: &str =
    message("The storage folder can't be reached. Pick the folder again on its card to keep using it.");

/// What the devices share of a folder's file comes to, against the gallery (see `agreed`).
enum Agreed<'a> {
    /// The same as a document the gallery has: nothing comes in for it.
    Same(&'a Document),
    /// The same file's, either changed since the devices shared of it: both kept.
    Diverged(&'a Document),
}

/// A document saved since it was last written there: the timers any of which writes it (its
/// last save's, its first's at the longest, its leaving's, a try again's), and how many times it
/// was tried.
struct Waiting {
    document: String,
    settle: Option<u64>,
    others: Vec<u64>,
    tries: u32,
}

/// What a document's turn came to.
#[derive(Debug, PartialEq)]
enum Outcome {
    Unchanged,
    Changed,
    /// Not now: something under way on it.
    NotNow,
    Failed,
}

enum Brought {
    Added,
    Updated,
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingReplacement {
    path: String,
    document: String,
    revision: String,
    stamp: Stamp,
    digest: Option<u64>,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingDeletion {
    document: String,
    revision: String,
    id: String,
    digest: u64,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingStackDeletion {
    stack: String,
    id: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Deletion {
    id: String,
    path: String,
    versions: BTreeSet<u64>,
    unidentified: bool,
    deleted_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StackDeletion {
    id: String,
    name: String,
    deleted_ms: i64,
}

fn artwork_identity(document: &str) -> String {
    let bytes = document.as_bytes();
    format!("{:016x}{:016x}", mixed(bytes, 0x9E37_79B9_7F4A_7C15), mixed(bytes, 0xC2B2_AE3D_27D4_EB4F))
}

fn fresh_artwork_identity(document: &str, notes: &Notes) -> String {
    let first = artwork_identity(document);
    if !notes.files.values().any(|record| record.sync_id.as_deref() == Some(&first)) {
        return first;
    }
    for serial in 1u64.. {
        let id = artwork_identity(&format!("{document}:{serial}"));
        if !notes.files.values().any(|record| record.sync_id.as_deref() == Some(&id)) {
            return id;
        }
    }
    unreachable!()
}

fn deletion_marker(path: &str, record: &Record) -> Result<(String, String), String> {
    let id = record.sync_id.as_deref().ok_or_else(|| format!("no shared identity for {path}"))?;
    let digest = record.digest.ok_or_else(|| format!("no verified version for {path}"))?;
    let mut versions: BTreeSet<u64> = record.ancestors.iter().copied().collect();
    versions.insert(digest);
    let mut value = json!({ "id": id, "path": path, "versions": versions });
    if record.identity_pending {
        value["unidentified"] = true.into();
    }
    let data = value.to_string();
    let name = format!("{DELETION_PREFIX}{id}-{:016x}.json", mixed(data.as_bytes(), 0x9E37_79B9_7F4A_7C15));
    Ok((name, data))
}

fn stack_deletion_marker(id: &str, name: &str) -> String {
    let data = json!({ "id": id, "name": name }).to_string();
    format!("{STACK_DELETION_PREFIX}{:016x}{:016x}.json",
        mixed(data.as_bytes(), 0x9E37_79B9_7F4A_7C15), mixed(data.as_bytes(), 0xC2B2_AE3D_27D4_EB4F))
}

fn now_ms() -> i64 {
    call("app.info", &Value::Null)
        .ok()
        .and_then(|info| info.get("time_ms").and_then(Value::as_i64))
        .unwrap_or(0)
}

fn deletion_json(deletion: &Deletion) -> Value {
    let mut value = json!({
        "id": deletion.id,
        "path": deletion.path,
        "versions": deletion.versions,
        "deleted_ms": deletion.deleted_ms
    });
    if deletion.unidentified {
        value["unidentified"] = true.into();
    }
    value
}

fn stack_deletion_json(deletion: &StackDeletion) -> Value {
    json!({
        "id": deletion.id,
        "name": deletion.name,
        "deleted_ms": deletion.deleted_ms
    })
}

fn deletion_of(value: &Value, deleted_ms: i64) -> Result<Deletion, String> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| "invalid deletion identity".to_owned())?;
    let path = value
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| "invalid deletion path".to_owned())?;
    let versions: BTreeSet<u64> = value
        .get("versions")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid deletion versions".to_owned())?
        .iter()
        .map(|version| version.as_u64().ok_or_else(|| "invalid deletion version".to_owned()))
        .collect::<Result<_, _>>()?;
    if versions.is_empty() {
        return Err("empty deletion versions".into());
    }
    Ok(Deletion {
        id: id.to_owned(),
        path: path.to_owned(),
        versions,
        unidentified: value.get("unidentified").and_then(Value::as_bool).unwrap_or(false),
        deleted_ms: value.get("deleted_ms").and_then(Value::as_i64).unwrap_or(deleted_ms),
    })
}

fn stack_deletion_of(value: &Value, deleted_ms: i64) -> Result<StackDeletion, String> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "invalid stack identity".to_owned())?;
    let name = value.get("name").and_then(Value::as_str).ok_or_else(|| "invalid stack name".to_owned())?;
    Ok(StackDeletion {
        id: id.to_owned(),
        name: name.to_owned(),
        deleted_ms: value.get("deleted_ms").and_then(Value::as_i64).unwrap_or(deleted_ms),
    })
}

fn combined_deletions(input: Vec<Deletion>) -> Vec<Deletion> {
    let mut combined: Vec<Deletion> = Vec::new();
    for deletion in input {
        if let Some(known) = combined.iter_mut().find(|known| known.id == deletion.id && known.path == deletion.path)
        {
            known.versions.extend(deletion.versions);
            known.unidentified |= deletion.unidentified;
            known.deleted_ms = known.deleted_ms.max(deletion.deleted_ms);
        } else {
            combined.push(deletion);
        }
    }
    combined
}

fn combined_stack_deletions(input: Vec<StackDeletion>) -> Vec<StackDeletion> {
    let mut combined: Vec<StackDeletion> = Vec::new();
    for deletion in input {
        if let Some(known) = combined.iter_mut().find(|known| known.id == deletion.id && known.name == deletion.name) {
            known.deleted_ms = known.deleted_ms.max(deletion.deleted_ms);
        } else {
            combined.push(deletion);
        }
    }
    combined
}

fn retain_recent_deletions(
    deletions: &mut Vec<Deletion>,
    stack_deletions: &mut Vec<StackDeletion>,
    now: i64,
) {
    let cutoff = now.saturating_sub(DELETION_TTL_MS);
    deletions.retain(|deletion| deletion.deleted_ms >= cutoff);
    stack_deletions.retain(|deletion| deletion.deleted_ms >= cutoff);
}

#[derive(Default)]
struct StorageFolder {
    settings: Map<String, Value>,
    waiting: Vec<Waiting>,
    /// Told that the folder can't be reached, since it was last reached.
    told: bool,
    /// Told that an automatic push failed, until one succeeds.
    failed_push_told: bool,
    /// What was last written into the folder for the devices to share: the same again isn't
    /// written (a sync app would carry it to every device for nothing).
    shared: Option<String>,
    /// The extensions of the files the app brings in as documents.
    documents: Vec<String>,
    /// How many ids for stacks' folders were made here so far: mixed into each, so two made here
    /// are never the same.
    serial: u64,
    /// What the devices share of the folder's files, as it was last merged: what each was as a
    /// device wrote or read it, by its path in the folder. In the folder's own file, to come with
    /// it — a device whose notes went (another folder picked, say) reads here what it knew.
    shared_files: BTreeMap<String, Record>,
    /// What a Pull asked once would replace of the gallery's, held for it to be asked again: a
    /// pull that would write over a document the gallery has (its file there newer, the gallery's
    /// copy as the two were last shared) says of it and waits, so nothing is lost by a slip. None
    /// once it is said again (or nothing would be replaced), the folder picked again, or Push.
    pending: Option<Vec<PendingReplacement>>,
    pending_deletions: Option<Vec<PendingDeletion>>,
    pending_stack_deletions: Option<Vec<PendingStackDeletion>>,
    badge: Option<bool>,
    push_failed: bool,
    delete_failed: bool,
    activity: Vec<String>,
}

fn log(level: LogLevel, text: &str) {
    procraft_plugin::log(level, text);
}

/// A stack's name as a folder's: nothing that reaches out of one (`/` and `\\` another way), and
/// none the empty.
fn folder_name_of(name: &str) -> String {
    let name: String = name.chars().map(|c| if c == '/' || c == '\\' { ' ' } else { c }).collect();
    let name = name.trim().to_owned();
    if name.is_empty() { "Stack".to_owned() } else { name }
}

/// A fresh id for a stack's folder: 128 bits mixed from what differs here and now — the folder's
/// files as they are (their times from this device's clock), the gallery's documents, and how many
/// ids were made here so far. The folder's name has nothing to do with it.
fn new_id(listing: &[FolderFile], documents: &[Document], serial: u64) -> String {
    let mut bytes = Vec::new();
    for entry in listing {
        bytes.extend_from_slice(entry.name.as_bytes());
        bytes.extend_from_slice(&entry.size.to_le_bytes());
        bytes.extend_from_slice(&entry.modified.to_le_bytes());
    }
    for document in documents {
        bytes.extend_from_slice(document.document.as_bytes());
        bytes.extend_from_slice(document.revision.as_bytes());
    }
    bytes.extend_from_slice(&serial.to_le_bytes());
    let (one, two) = (mixed(&bytes, 0x9E37_79B9_7F4A_7C15), mixed(&bytes, 0xC2B2_AE3D_27D4_EB4F));
    let hex = format!("{one:016x}{two:016x}");
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// `bytes` gathered up and flattened: FNV-1a, then splitmix64's last rounds spread the low bits
/// over the whole of it.
fn mixed(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for byte in bytes {
        h = (h ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
    }
    let mut z = h;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The listing's entries in a stack's folder `from` renamed with the folder, to `to`.
fn with_folder_renamed(listing: &mut Vec<FolderFile>, from: &str, to: &str) {
    let before = format!("{from}/");
    let after = format!("{to}/");
    for entry in listing.iter_mut() {
        if let Some(rest) = entry.name.strip_prefix(&before) {
            entry.name = format!("{after}{rest}");
        }
    }
}

impl StorageFolder {
    fn keep_activity(&self) {
        if let Err(e) = storage::set(ACTIVITY, json!(self.activity)) {
            log(LogLevel::Warning, &format!("saving recent sync activity: {e}"));
            let _ = ui::notice("Recent sync activity couldn't be saved.");
        }
    }

    fn record_activity(&mut self, text: String) {
        self.activity.push(text.chars().filter(|c| !c.is_control()).take(160).collect());
        if self.activity.len() > MOST_ACTIVITY {
            self.activity.remove(0);
        }
        self.keep_activity();
    }

    fn show_activity(&self) {
        let mut panel = ui::Panel::new("activity", "Recent sync activity");
        if self.activity.is_empty() {
            panel = panel.text("No recent changes.");
        } else {
            for entry in self.activity.iter().rev() {
                panel = panel.text(entry);
            }
        }
        if let Err(e) = panel.show() {
            log(LogLevel::Warning, &format!("showing recent sync activity: {e}"));
            let _ = ui::notice("Recent sync activity couldn't be shown.");
        }
    }

    fn on(&self, key: &str) -> bool {
        self.settings.get(key).and_then(Value::as_bool) == Some(true)
    }

    /// Whether `feature` is on, with a folder picked.
    fn working(&self, feature: &str) -> bool {
        self.on(feature) && self.on(FOLDER)
    }

    fn set_badge(&mut self, pending: bool) {
        if self.badge == Some(pending) {
            return;
        }
        match call("ui.action_badge", &json!({ "id": "push_gallery", "pending": pending })) {
            Ok(_) => self.badge = Some(pending),
            Err(e) => log(LogLevel::Warning, &format!("updating the Push indicator: {e}")),
        }
    }

    fn refresh_badge(&mut self) {
        if !self.working(KEEP_ARTWORKS) {
            self.set_badge(false);
            return;
        }
        if !self.waiting.is_empty() || self.push_failed || self.on(DELETE_FROM_FOLDER) && self.delete_failed {
            self.set_badge(true);
            return;
        }
        let pending = self.pending_work();
        match pending {
            Ok(pending) => self.set_badge(pending),
            Err(e) => {
                log(LogLevel::Warning, &format!("checking for work to push: {e}"));
                self.set_badge(true);
            }
        }
    }

    fn pending_work(&self) -> procraft_plugin::Result<bool> {
        let notes = Notes::read(&files::note(FOLDER)?);
        let documents = gallery::list()?;
        let stacks = gallery::stacks()?;
        for document in &documents {
            let Some((path, record)) = notes.files.iter().find(|(_, record)| {
                !record.video && record.artwork.as_deref() == Some(document.document.as_str())
            }) else {
                return Ok(true);
            };
            if record.deleted_locally {
                return Ok(true);
            }
            if record.revision.as_deref() != Some(document.revision.as_str()) {
                return Ok(true);
            }
            if record.named.as_deref().is_some_and(|name| {
                name.rsplit('/').next() != Some(document.file_name.as_str())
            }) {
                return Ok(true);
            }
            let actual_folder = path.rsplit_once('/').map(|(folder, _)| folder);
            let expected_folder = document.stack.as_deref().and_then(|id| notes.stack_folder(id));
            if document.stack.is_some() && expected_folder.is_none() || actual_folder != expected_folder.as_deref() {
                return Ok(true);
            }
        }
        let top = files::folder_list(FOLDER)?;
        let (deletions, stack_deletions) = self
            .deletion_history(&top)
            .map_err(|message| Error { code: "deletion_record".into(), message })?;
        for (path, record) in notes.files.iter().filter(|(_, record)| !record.video) {
            if let Some(id) = record.artwork.as_deref()
                && !documents.iter().any(|document| document.document == id)
                && !gallery::contains(id)?
            {
                let mut record = record.clone();
                if record.sync_id.is_none() {
                    record.sync_id = Some(artwork_identity(id));
                }
                if deletion_marker(path, &record).is_err()
                    || !deletions.iter().any(|deletion| Self::deletion_matches(deletion, path, &record))
                {
                    return Ok(true);
                }
                if self.on(DELETE_FROM_FOLDER) {
                    let present = if let Some((folder, name)) = path.rsplit_once('/') {
                        if top.iter().any(|entry| entry.folder && entry.name == folder) {
                            files::folder_list_at(FOLDER, folder)?.iter().any(|entry| !entry.folder && entry.name == name)
                        } else {
                            false
                        }
                    } else {
                        top.iter().any(|entry| !entry.folder && entry.name == *path)
                    };
                    if present {
                        return Ok(true);
                    }
                }
            }
        }
        for note in notes.stacks.values().filter(|note| !note.stack.is_empty()) {
            if stacks.iter().any(|stack| stack.stack == note.stack) {
                continue;
            }
            let Some(id) = note.id.as_deref() else { return Ok(true) };
            if !stack_deletions
                .iter()
                .any(|deletion| deletion.id == id && deletion.name == note.name)
            {
                return Ok(true);
            }
        }
        for stack in stacks {
            let Some(note) = notes.stacks.values().find(|note| note.stack == stack.stack) else {
                return Ok(true);
            };
            if note.name != stack.name {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Told what each feature needs, and nothing else: a feature off costs nothing.
    fn subscribe(&self) {
        let wanted = [
            (events::DOCUMENT_SAVE, KEEP_ARTWORKS),
            (events::DOCUMENT_CLOSE, KEEP_ARTWORKS),
            (events::GALLERY_STACK_CHANGE, KEEP_ARTWORKS),
            (events::GALLERY_DELETE, KEEP_ARTWORKS),
            (events::EXPORT_DONE, KEEP_VIDEOS),
            (events::GALLERY_OPEN, BRING_IN),
            (events::GALLERY_SHOWN, KEEP_ARTWORKS),
            (events::APP_START, BRING_IN),
        ];
        // (one at a time: an app without one of them never tells it)
        for (event, feature) in wanted {
            let _ = if self.on(feature) { events::subscribe(&[event]) } else { events::unsubscribe(&[event]) };
        }
    }

    /// The folder reached: the next time it can't be, it is told again.
    fn reached(&mut self) {
        self.told = false;
    }

    /// The folder couldn't be reached: told once, until it is reached again.
    fn unreachable(&mut self, why: &Error) {
        log(LogLevel::Warning, &format!("the folder: {why}"));
        if !std::mem::replace(&mut self.told, true) {
            let _ = ui::notice(UNREACHABLE);
        }
    }

    /// What a call on the folder that failed with `e` comes to: told if it can't be reached.
    fn failed(&mut self, what: &str, e: &Error) {
        if e.code == "unreachable" {
            self.unreachable(e);
        } else {
            log(LogLevel::Warning, &format!("{what}: {e}"));
        }
    }

    /// The folder's files, the folder reached or told.
    fn list(&mut self) -> Option<Vec<FolderFile>> {
        match files::folder_list(FOLDER) {
            Ok(listed) => {
                self.reached();
                Some(listed)
            }
            Err(e) => {
                self.failed("listing the folder", &e); // i18n: literal
                None
            }
        }
    }

    fn notes(&self) -> Notes {
        Notes::read(&files::note(FOLDER).unwrap_or(Value::Null))
    }

    /// The notes and the folder's files together: the notes as the app keeps them, with what the
    /// devices share (the folder's `ProCraft.json`, if it is there) read into them, and the files
    /// listed (the stacks' folders it knows included, each file named with its folder before it).
    fn state(&mut self) -> Option<(Notes, Vec<FolderFile>)> {
        let mut listing = self.list()?;
        let mut notes = Notes::read(&files::note(FOLDER).unwrap_or(Value::Null));
        // what the devices share, as the folder holds it: the stacks' folders by their own ids
        // (this one's own stack kept where it has it) and the order, the later note of the two
        if listing.iter().any(|e| e.name == SHARED) && let Some((stacks, order, _)) = self.shared() {
            for (folder, note) in stacks {
                // where the folder is here, after any rename: where the other device has it, or —
                // that name taken (a file there, another stack's folder) — a fresh one beside it
                let mut at = folder.clone();
                // the same folder-id under another name here: the stack was renamed on another
                // device — this one's folder follows, every noted path in it with it
                if let Some(from) = note.id.as_deref().and_then(|id| notes.folder_of_id(id)).filter(|ours| *ours != folder) {
                    // the sync app may have carried the rename itself (the folder here is already
                    // as the other device named it): then only the notes follow, and its name is
                    // the folder's to go to — it isn't taken, it is the folder
                    let carried = listing.iter().any(|e| e.folder && e.name == folder);
                    let to = if !carried
                        && (notes.stacks.contains_key(&folder)
                            || listing
                                .iter()
                                .any(|e| !e.name.contains('/') && e.name.eq_ignore_ascii_case(&folder)))
                    {
                        notes.fresh_folder(&note.name, &listing)
                    } else {
                        folder.clone()
                    };
                    let done = if carried {
                        true
                    } else {
                        match files::folder_rename(FOLDER, &from, &to) {
                            Ok(_) => {
                                with_folder_renamed(&mut listing, &from, &to);
                                true
                            }
                            Err(e) => {
                                self.failed("renaming a stack's folder", &e); // i18n: literal
                                false
                            }
                        }
                    };
                    if done {
                        self.renote(from.clone(), to.clone(), &note.name, &mut notes);
                        at = to.clone();
                        // the gallery's stack named as its folder now is (the name crossed with
                        // the folder: left as it was, the next keep would rename the folder back)
                        if let Some(ours) = notes.stacks.get(&to)
                            && !ours.stack.is_empty()
                            && let Err(e) = gallery::rename_stack(&ours.stack, &note.name)
                        {
                            log(LogLevel::Warning, &format!("naming a stack as its folder: {e}"));
                        }
                    } else {
                        continue;
                    }
                }
                match notes.stacks.get_mut(&at) {
                    Some(ours) => {
                        ours.name = note.name;
                        ours.id = match (&ours.id, &note.id) {
                            (None, later) => later.clone(),
                            // the two devices made ids for one folder, each before the other's
                            // came in: the smaller is the one, written there for both to see
                            (Some(ours), Some(theirs)) if ours != theirs => {
                                let kept = ours.min(theirs).clone();
                                let _ = files::folder_write(
                                    FOLDER,
                                    &format!("{at}/{STACK_ID}"),
                                    json!({ "id": kept }).to_string().as_bytes(),
                                );
                                Some(kept)
                            }
                            (ours, _) => ours.clone(),
                        };
                    }
                    None => {
                        // a stack made on another device, its folder known by its id: none of this
                        // gallery's for it yet (its files come in, and then one is found by name
                        // or made)
                        notes.stacks.insert(
                            at,
                            StackNote { stack: String::new(), name: note.name, id: note.id },
                        );
                    }
                }
            }
            // (the folder's file is written with the order at every keep: what it says is the
            // latest of the devices', so it is the one kept)
            if let Some(order) = order {
                notes.order = Some(order);
            }
        }
        self.shared_files = self.merged_shared(&notes, &listing);
        for (path, record) in &mut notes.files {
            if (record.sync_id.is_none() || record.identity_pending)
                && let Some(shared) = self.shared_files.get(path)
                && record.digest.is_some()
                && record.digest == shared.digest
                && shared.sync_id.is_some()
            {
                record.sync_id.clone_from(&shared.sync_id);
                record.ancestors.clone_from(&shared.ancestors);
                record.identity_pending = false;
            }
        }
        // a file nothing is noted of here, but that the devices share of as a document this
        // gallery has, as it is: noted as that document's, nothing coming in twice for it (the
        // notes went — another folder picked, say — and the folder remembers)
        let documents = gallery::list().unwrap_or_default();
        for record in notes.files.values_mut() {
            if record.deleted_locally && record.artwork.as_deref().is_some_and(|id| {
                documents.iter().any(|document| document.document == id)
            }) {
                record.artwork = None;
                record.revision = None;
            }
        }
        for entry in listing.iter() {
            if notes.files.contains_key(&entry.name) {
                continue;
            }
            let Some(agreed) = self.agreed(&entry, &documents) else { continue };
            let Agreed::Same(document) = agreed else { continue };
            notes.files.insert(
                entry.name.clone(),
                Record {
                    stamp: Some(Stamp::of(entry)),
                    artwork: Some(document.document.clone()),
                    revision: Some(document.revision.clone()),
                    named: Some(document.file_name.clone()),
                    digest: self.shared_files.get(&entry.name).and_then(|r| r.digest),
                    sync_id: self.shared_files.get(&entry.name).and_then(|r| r.sync_id.clone()),
                    ancestors: self.shared_files.get(&entry.name).map(|r| r.ancestors.clone()).unwrap_or_default(),
                    identity_pending: self.shared_files.get(&entry.name).is_none_or(|r| r.sync_id.is_none()),
                    deleted_locally: false,
                    video: false,
                },
            );
        }
        let known: Vec<String> = notes.stacks.keys().cloned().collect();
        for folder in known {
            // a folder the sync app hasn't brought over yet (or took away): nothing there, and
            // nothing said of it until it is
            if !listing.iter().any(|e| e.folder && e.name == folder) {
                continue;
            }
            self.identify(&mut notes, &folder, &listing);
            match files::folder_list_at(FOLDER, &folder) {
                Ok(listed) => {
                    self.reached();
                    listing.extend(listed.into_iter().map(|e| FolderFile {
                        name: format!("{folder}/{}", e.name),
                        size: e.size,
                        modified: e.modified,
                        folder: e.folder,
                    }));
                }
                Err(e) => self.failed("listing a stack's folder", &e), // i18n: literal
            }
        }
        Some((notes, listing))
    }

    /// The folder `folder`'s own id, into its note: read from its `Stack.json`, or made and
    /// written there (a folder noted before ids were, or one this device made and hasn't named
    /// yet). Where the file and a note disagree (two devices made ids for one folder), the
    /// smaller is the one, and the file is written to it.
    fn identify(&mut self, notes: &mut Notes, folder: &str, listing: &[FolderFile]) {
        let from_file = match files::folder_read(FOLDER, &format!("{folder}/{STACK_ID}")) {
            Ok(bytes) => {
                serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|json| json.get("id").and_then(Value::as_str).map(str::to_owned))
            }
            Err(e) if e.code == "unreachable" => {
                self.failed("reading a stack's folder's id", &e); // i18n: literal
                return;
            }
            Err(_) => None,
        };
        let Some(note) = notes.stacks.get_mut(folder) else { return };
        match (&from_file, &note.id) {
            (Some(file), Some(noted)) if file == noted => {}
            (Some(file), Some(noted)) => {
                let kept = file.min(noted).clone();
                let _ = files::folder_write(FOLDER, &format!("{folder}/{STACK_ID}"), json!({ "id": kept }).to_string().as_bytes());
                note.id = Some(kept);
            }
            (Some(file), None) => note.id = Some(file.clone()),
            (None, Some(noted)) => {
                let _ = files::folder_write(FOLDER, &format!("{folder}/{STACK_ID}"), json!({ "id": noted }).to_string().as_bytes());
            }
            (None, None) => {
                let documents = gallery::list().unwrap_or_default();
                let id = new_id(listing, &documents, self.serial);
                self.serial += 1;
                if files::folder_write(FOLDER, &format!("{folder}/{STACK_ID}"), json!({ "id": id }).to_string().as_bytes()).is_ok() {
                    note.id = Some(id);
                }
            }
        }
    }

    /// What the folder's own file says (`SHARED`): the stacks' folders and the gallery's order, as
    /// another device noted them, or none where there is none or it doesn't read.
    fn shared(&self) -> Option<(BTreeMap<String, StackNote>, Option<Order>, BTreeMap<String, Record>)> {
        let bytes = files::folder_read(FOLDER, SHARED).ok()?;
        let shared: Value = serde_json::from_slice(&bytes).ok()?;
        let stacks = shared
            .get("stacks")
            .and_then(Value::as_object)
            .map(|stacks| {
                stacks
                    .iter()
                    .filter_map(|(folder, note)| {
                        Some((
                            folder.clone(),
                            StackNote {
                                stack: note.get("stack").and_then(Value::as_str).unwrap_or_default().to_owned(),
                                name: note.get("name")?.as_str()?.to_owned(),
                                id: note.get("id").and_then(Value::as_str).map(str::to_owned),
                            },
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let order = Notes::read(&json!({ "order": shared.get("order") })).order;
        let files = shared
            .get("files")
            .and_then(Value::as_object)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|(path, entry)| {
                        let record = notes::record_of(entry);
                        (record.stamp.is_some() || record.artwork.is_some()).then(|| (path.clone(), record))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some((stacks, order, files))
    }

    /// What the devices share of the folder's files, merged: what this one knows (its own notes),
    /// and what the folder's file says of the others'. What both hold the same of (the same digest),
    /// they agree on — the stamp as the file is now, else the later. What they hold differently of,
    /// the one as the file is now is the one (the other was written over); neither as it is now,
    /// the later.
    fn merged_shared(&self, notes: &Notes, listing: &[FolderFile]) -> BTreeMap<String, Record> {
        let mut merged: BTreeMap<String, Record> = notes
            .files
            .iter()
            .map(|(name, r)| (name.clone(), Record { artwork: None, video: false, ..r.clone() }))
            .collect();
        let (_, _, files) = match self.shared() {
            Some(shared) => shared,
            None => return merged,
        };
        for (path, entry) in files {
            let as_is = listing.iter().find(|e| e.name == path).map(Stamp::of);
            match merged.get(&path) {
                None => {
                    merged.insert(path, entry);
                }
                Some(ours) if notes::shared_from_other(ours, &entry, as_is) => {
                    merged.insert(path, entry);
                }
                Some(ours) if (ours.sync_id.is_none() || ours.identity_pending) && ours.digest.is_some()
                    && ours.digest == entry.digest && entry.sync_id.is_some() => {
                    let mut adopted = ours.clone();
                    adopted.sync_id = entry.sync_id;
                    adopted.ancestors = entry.ancestors;
                    adopted.identity_pending = false;
                    merged.insert(path, adopted);
                }
                Some(_) => {}
            }
        }
        merged
    }

    fn keep_notes(&mut self, notes: &Notes) -> bool {
        let mut kept = true;
        if let Err(e) = files::set_note(FOLDER, &notes.to_json()) {
            log(LogLevel::Warning, &format!("noting the folder: {e}"));
            kept = false;
        }
        // what the devices share, written whole into the folder, to come with it — only when there
        // is something to share (stacks, or what the devices hold of the folder's files), and not
        // the same as what is there
        let stacks: Map<String, Value> = notes
            .stacks
            .iter()
            .map(|(f, n)| (f.clone(), json!({ "stack": n.stack, "name": n.name, "id": n.id })))
            .collect();
        let shared = json!({
            "stacks": stacks,
            "order": notes.order.as_ref().map(notes::Order::to_json),
            "files": notes::shared_of(&self.shared_files),
        });
        let shared = shared.to_string();
        if self.shared.as_deref() == Some(shared.as_str()) {
            return kept;
        }
        if files::folder_write(FOLDER, SHARED, shared.as_bytes()).is_ok() {
            self.shared = Some(shared);
        } else {
            log(LogLevel::Warning, "noting the folder for the others"); // i18n: literal
            kept = false;
        }
        kept
    }

    fn write_deletion_history(
        &self,
        deletions: &[Deletion],
        stack_deletions: &[StackDeletion],
        legacy: &[FolderFile],
    ) -> Result<(), String> {
        let journal = json!({
            "version": 1,
            "artworks": deletions.iter().map(deletion_json).collect::<Vec<_>>(),
            "stacks": stack_deletions.iter().map(stack_deletion_json).collect::<Vec<_>>()
        });
        files::folder_write(FOLDER, DELETION_JOURNAL, journal.to_string().as_bytes())
            .map_err(|e| format!("writing {DELETION_JOURNAL}: {e}"))?;
        for entry in legacy {
            if let Err(e) = files::folder_remove(FOLDER, &entry.name, entry.size, entry.modified) {
                log(LogLevel::Warning, &format!("removing migrated deletion record {}: {e}", entry.name));
            }
        }
        Ok(())
    }

    /// Read the one deletion journal, migrating legacy per-deletion files and dropping records
    /// older than 90 days. A failed migration leaves the old files available to older clients.
    fn deletion_history(
        &self,
        listing: &[FolderFile],
    ) -> Result<(Vec<Deletion>, Vec<StackDeletion>), String> {
        let mut deletions = Vec::new();
        let mut stack_deletions = Vec::new();
        let journal_modified = listing
            .iter()
            .find(|entry| !entry.folder && entry.name == DELETION_JOURNAL)
            .map_or(0, |entry| entry.modified);
        match files::folder_read(FOLDER, DELETION_JOURNAL) {
            Ok(bytes) => {
                let value: Value = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("reading {DELETION_JOURNAL}: {e}"))?;
                if value.get("version").and_then(Value::as_u64) != Some(1) {
                    return Err(format!("unknown version in {DELETION_JOURNAL}"));
                }
                let artworks = value
                    .get("artworks")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("invalid artworks in {DELETION_JOURNAL}"))?;
                let stacks = value
                    .get("stacks")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("invalid stacks in {DELETION_JOURNAL}"))?;
                for item in artworks {
                    deletions.push(deletion_of(item, journal_modified)?);
                }
                for item in stacks {
                    stack_deletions.push(stack_deletion_of(item, journal_modified)?);
                }
            }
            Err(e) if e.code == "not_found" => {}
            Err(e) => return Err(format!("reading {DELETION_JOURNAL}: {e}")),
        }

        let legacy: Vec<FolderFile> = listing
            .iter()
            .filter(|entry| {
                !entry.folder
                    && ((entry.name.starts_with(DELETION_PREFIX) && entry.name.ends_with(".json"))
                        || (entry.name.starts_with(STACK_DELETION_PREFIX) && entry.name.ends_with(".json")))
            })
            .cloned()
            .collect();
        for entry in &legacy {
            let bytes = match files::folder_read(FOLDER, &entry.name) {
                Ok(bytes) => bytes,
                Err(e) if e.code == "not_found" => continue,
                Err(e) => return Err(format!("reading {}: {e}", entry.name)),
            };
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|e| format!("reading {}: {e}", entry.name))?;
            if entry.name.starts_with(STACK_DELETION_PREFIX) {
                let deletion = stack_deletion_of(&value, entry.modified)?;
                if stack_deletion_marker(&deletion.id, &deletion.name) != entry.name {
                    return Err(format!("invalid stack deletion record {}", entry.name));
                }
                stack_deletions.push(deletion);
            } else {
                deletions.push(deletion_of(&value, entry.modified)?);
            }
        }

        let now = now_ms();
        let before = (deletions.len(), stack_deletions.len());
        deletions = combined_deletions(deletions);
        stack_deletions = combined_stack_deletions(stack_deletions);
        retain_recent_deletions(&mut deletions, &mut stack_deletions, now);
        let changed = !legacy.is_empty() || before != (deletions.len(), stack_deletions.len());
        if changed {
            self.write_deletion_history(&deletions, &stack_deletions, &legacy)?;
        }
        Ok((deletions, stack_deletions))
    }

    fn note_deleted_stacks(&mut self, only: Option<&BTreeSet<String>>) -> u32 {
        let Some((notes, listing)) = self.state() else { return 1 };
        let stacks = match gallery::stacks() {
            Ok(stacks) => stacks,
            Err(e) => {
                log(LogLevel::Warning, &format!("checking deleted stacks: {e}"));
                return 1;
            }
        };
        let mut failed = 0;
        let (deletions, mut stack_deletions) = match self.deletion_history(&listing) {
            Ok(history) => history,
            Err(e) => {
                log(LogLevel::Warning, &format!("reading deletion history: {e}"));
                return 1;
            }
        };
        let before = stack_deletions.len();
        for note in notes.stacks.values().filter(|note| {
            !note.stack.is_empty() && only.is_none_or(|ids| ids.contains(&note.stack))
                && !stacks.iter().any(|stack| stack.stack == note.stack)
        }) {
            let Some(id) = note.id.as_deref() else {
                log(LogLevel::Warning, &format!("no shared identity for deleted stack {}", note.name));
                failed += 1;
                continue;
            };
            if !stack_deletions.iter().any(|deletion| deletion.id == id && deletion.name == note.name) {
                stack_deletions.push(StackDeletion {
                    id: id.to_owned(),
                    name: note.name.clone(),
                    deleted_ms: now_ms(),
                });
            }
        }
        if stack_deletions.len() != before
            && let Err(e) = self.write_deletion_history(&deletions, &stack_deletions, &[])
        {
            log(LogLevel::Warning, &format!("noting deleted stacks: {e}"));
            failed += 1;
        }
        failed
    }

    fn note_deletion(&self, path: &str, record: &Record, listing: &[FolderFile]) -> Result<(), String> {
        let (_, data) = deletion_marker(path, record)?;
        let value: Value = serde_json::from_str(&data).map_err(|e| e.to_string())?;
        let candidate = deletion_of(&value, now_ms())?;
        let (mut deletions, stack_deletions) = self.deletion_history(listing)?;
        if !deletions.iter().any(|deletion| Self::deletion_matches(deletion, path, record)) {
            deletions.push(candidate);
            self.write_deletion_history(&deletions, &stack_deletions, &[])?;
        }
        Ok(())
    }

    fn deletion_matches(deletion: &Deletion, path: &str, record: &Record) -> bool {
        record.digest.is_some_and(|digest| deletion.versions.contains(&digest))
            && match record.sync_id.as_deref() {
                Some(id) if id == deletion.id => true,
                Some(_) => path == deletion.path && (record.identity_pending || deletion.unidentified),
                None => path == deletion.path,
            }
    }

    // ---- documents kept there

    /// Remove only recorded copies of documents known to have left this gallery.
    fn remove_deleted(&mut self, only: Option<&BTreeSet<String>>) -> (u32, u32, u32) {
        let Some((mut notes, listing)) = self.state() else { return (0, 0, 1) };
        let shared = self.shared().map(|(_, _, files)| files).unwrap_or_default();
        let candidates: Vec<(String, Record)> = notes.files.iter().filter_map(|(name, record)| {
            let id = record.artwork.as_ref()?;
            (!record.video && only.is_none_or(|ids| ids.contains(id))).then(|| (name.clone(), record.clone()))
        }).collect();
        let (mut removed, mut conflicts, mut failed) = (0, 0, 0);
        let mut noted = false;
        for (name, mut record) in candidates {
            let Some(id) = record.artwork.as_deref() else { continue };
            match gallery::contains(id) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    log(LogLevel::Warning, &format!("checking the deleted document {id}: {e}"));
                    failed += 1;
                    continue;
                }
            }
            let digest = record.digest.or_else(|| {
                shared.get(&name).filter(|other| {
                    record.stamp.is_some() && other.stamp == record.stamp
                        && record.revision.is_some() && other.revision == record.revision
                        && record.named.is_some() && other.named == record.named
                }).and_then(|other| other.digest)
            });
            record.digest = digest;
            record.deleted_locally = true;
            if record.sync_id.is_none() {
                record.sync_id = Some(artwork_identity(id));
            }
            if record.digest.is_none() {
                log(LogLevel::Warning, &format!("no verified version for {name}"));
                conflicts += 1;
                continue;
            }
            if let Err(e) = self.note_deletion(&name, &record, &listing) {
                log(LogLevel::Warning, &e);
                failed += 1;
                continue;
            }
            notes.files.insert(name.clone(), record.clone());
            if self.shared_files.get(&name).is_none_or(|shared| shared.digest == record.digest) {
                self.share(&name, &record);
            }
            noted = true;
            if !self.on(DELETE_FROM_FOLDER) {
                continue;
            }
            let Some(entry) = listing.iter().find(|entry| entry.name == name && !entry.folder) else { continue };
            let unchanged = record.stamp.is_some_and(|stamp| stamp.size == entry.size)
                && digest.is_some_and(|digest| self.digest_of_file(&name) == Some(digest));
            if !unchanged {
                conflicts += 1;
                continue;
            }
            match files::folder_remove(FOLDER, &name, entry.size, entry.modified) {
                Ok(()) => {
                    removed += 1;
                }
                Err(e) => {
                    self.failed("deleting an artwork from the folder", &e);
                    failed += 1;
                }
            }
        }
        if noted && !self.keep_notes(&notes) {
            failed += 1;
        }
        (removed, conflicts, failed)
    }

    /// Keep a stack that has no document to schedule, without pushing the rest of the gallery.
    fn keep_empty_stack(&mut self, id: &str) -> Outcome {
        if !self.working(KEEP_ARTWORKS) {
            return Outcome::Unchanged;
        }
        let stack = match gallery::stacks() {
            Ok(stacks) => stacks.into_iter().find(|stack| stack.stack == id),
            Err(e) => {
                log(LogLevel::Warning, &format!("reading the stacks: {e}"));
                return Outcome::Failed;
            }
        };
        let Some(stack) = stack else { return Outcome::Unchanged };
        let Some((mut notes, listing)) = self.state() else { return Outcome::Failed };
        let before = notes.clone();
        let folder = match notes.stack_folder(id) {
            Some(folder) => folder,
            None => {
                let folder = notes.fresh_folder(&stack.name, &listing);
                let documents = match gallery::list() {
                    Ok(documents) => documents,
                    Err(e) => {
                        log(LogLevel::Warning, &format!("reading the gallery: {e}"));
                        return Outcome::Failed;
                    }
                };
                let folder_id = new_id(&listing, &documents, self.serial);
                self.serial += 1;
                if let Err(e) = files::folder_write(
                    FOLDER,
                    &format!("{folder}/{STACK_ID}"),
                    json!({ "id": folder_id }).to_string().as_bytes(),
                ) {
                    self.failed("creating a stack's folder", &e);
                    return Outcome::Failed;
                }
                notes.stacks.insert(
                    folder.clone(),
                    StackNote { stack: id.to_owned(), name: stack.name.clone(), id: Some(folder_id) },
                );
                return if self.keep_notes(&notes) { Outcome::Changed } else { Outcome::Failed };
            }
        };
        if let Some((from, to)) = notes.rename_folder(&folder, &stack.name, &listing) {
            match files::folder_rename(FOLDER, &from, &to) {
                Ok(_) => {
                    self.renote(from.clone(), to.clone(), &stack.name, &mut notes);
                }
                Err(e) => {
                    self.failed("renaming a stack's folder", &e);
                    return Outcome::Failed;
                }
            }
        }
        if notes == before {
            Outcome::Unchanged
        } else if self.keep_notes(&notes) {
            Outcome::Changed
        } else {
            Outcome::Failed
        }
    }

    /// Document `document` was saved: written there once its saves stop for a while.
    fn saved(&mut self, document: &str) {
        let after = |ms: u32| timers::after(ms).ok();
        match self.waiting.iter_mut().find(|w| w.document == document) {
            Some(waiting) => {
                if let Some(timer) = waiting.settle.take() {
                    let _ = timers::cancel(timer);
                }
                waiting.settle = after(SETTLE);
            }
            None => {
                let (settle, longest) = (after(SETTLE), after(LONGEST));
                let others = longest.into_iter().collect();
                self.waiting.push(Waiting { document: document.to_owned(), settle, others, tries: 0 });
            }
        }
    }

    /// Document `document` was left: what waits for it goes before long.
    fn left(&mut self, document: &str) {
        if let Some(waiting) = self.waiting.iter_mut().find(|w| w.document == document) {
            // One longest timer and at most one leave timer are enough. Repeated close messages
            // must not accumulate timer ids while a document is busy.
            if waiting.others.len() < 2 {
                waiting.others.extend(timers::after(LEFT).ok());
            }
        }
    }

    /// Timer `timer` came: the document it waits for written there, tried again before long if it
    /// was busy.
    fn timer_came(&mut self, timer: u64) {
        let Some(at) = self.waiting.iter().position(|w| w.settle == Some(timer) || w.others.contains(&timer)) else {
            return;
        };
        let waiting = self.waiting.remove(at);
        for other in waiting.settle.iter().chain(&waiting.others).filter(|t| **t != timer) {
            let _ = timers::cancel(*other);
        }
        match self.keep(&waiting.document) {
            Outcome::NotNow => {
                if !self.retry(waiting) {
                    self.push_failed = true;
                }
            }
            Outcome::Failed => {
                self.push_failed = true;
                if !self.told && !std::mem::replace(&mut self.failed_push_told, true) {
                    let _ = ui::notice("An artwork couldn't be pushed. Try Push again.");
                }
            }
            Outcome::Changed | Outcome::Unchanged => self.failed_push_told = false,
        }
    }

    fn retry(&mut self, waiting: Waiting) -> bool {
        if waiting.tries >= MOST_TRIES {
            let _ = ui::notice("An artwork is still busy and couldn't be pushed. Try Push again.");
            return false;
        }
        let again = match timers::after(AGAIN) {
            Ok(timer) => timer,
            Err(e) => {
                log(LogLevel::Warning, &format!("scheduling a storage folder retry: {e}"));
                let _ = ui::notice("An artwork couldn't be scheduled for another push.");
                return false;
            }
        };
        match self.waiting.iter_mut().find(|w| w.document == waiting.document) {
            Some(newer) => newer.others.push(again),
            None => self.waiting.push(Waiting {
                document: waiting.document,
                settle: None,
                others: vec![again],
                tries: waiting.tries + 1,
            }),
        }
        true
    }

    /// Document `id` written there as the file Share makes, if it changed since it last was.
    fn keep(&mut self, id: &str) -> Outcome {
        if !self.working(KEEP_ARTWORKS) {
            return Outcome::Unchanged;
        }
        let document = match gallery::get(id) {
            Ok(Some(document)) => document,
            // gone, or never saved
            Ok(None) => return Outcome::Unchanged,
            Err(e) if e.code == "unsupported" => return Outcome::NotNow,
            Err(e) => {
                log(LogLevel::Warning, &format!("finding {id}: {e}"));
                return Outcome::Failed;
            }
        };
        let Some((read, listing)) = self.state() else { return Outcome::Failed };
        let mut notes = read.clone();
        let mut listing = listing;
        // the stack it is in, as a folder of the folder's: the one it has, or one made for it
        let (mut sub, renamed) = match &document.stack {
            None => (None, None),
            Some(id) => {
                let stacks = match gallery::stacks() {
                    Ok(stacks) => stacks,
                    Err(e) => {
                        log(LogLevel::Warning, &format!("reading the stacks: {e}"));
                        return Outcome::Failed;
                    }
                };
                let folder = match notes.stack_folder(id) {
                    Some(folder) => folder,
                    None => {
                        let name = stacks.iter().find(|s| s.stack == *id).map(|s| s.name.clone());
                        let folder = notes.fresh_folder(name.as_deref().unwrap_or("Stack"), &listing);
                        let documents = gallery::list().unwrap_or_default();
                        let id_of_folder = new_id(&listing, &documents, self.serial);
                        self.serial += 1;
                        notes.stacks.insert(
                            folder.clone(),
                            StackNote {
                                stack: id.clone(),
                                name: name.clone().unwrap_or_else(|| folder.clone()),
                                id: Some(id_of_folder.clone()),
                            },
                        );
                        // its own id, there for every device to know the folder by
                        let _ = files::folder_write(
                            FOLDER,
                            &format!("{folder}/{STACK_ID}"),
                            json!({ "id": id_of_folder }).to_string().as_bytes(),
                        );
                        folder
                    }
                };
                // the stack named otherwise since: its folder to be renamed, every noted path in
                // it with it
                let renamed = stacks.iter().find(|s| &s.stack == id).and_then(|s| {
                    notes.rename_folder(&folder, &s.name, &listing).map(|(from, to)| (from, to, s.name.clone()))
                });
                (Some(folder), renamed)
            }
        };
        // a file whose time is fresh but its content as it was noted (a copy of the file made of
        // it, say): not a change, its note brought up to date
        for entry in listing.iter() {
            if !notes.unchanged(entry) {
                self.retouched(&mut notes, entry);
            }
        }

        for (path, record) in notes.files.iter_mut().filter(|(_, record)| record.artwork.as_deref() == Some(id)) {
            if record.sync_id.is_none() && !record.identity_pending {
                record.sync_id = Some(artwork_identity(id));
                if self.shared_files.get(path).is_none_or(|shared| shared.digest == record.digest) {
                    self.shared_files.insert(path.clone(), Record { artwork: None, video: false, ..record.clone() });
                }
            }
        }
        // the folder renamed in every case, before what follows: a document written anew goes
        // into the folder as it is named now, and the file it had there is found by its new path
        if let Some((from, to, name)) = renamed {
            match files::folder_rename(FOLDER, &from, &to) {
                Ok(_) => {
                    self.renote(from.clone(), to.clone(), &name, &mut notes);
                    with_folder_renamed(&mut listing, &from, &to);
                    if sub.as_deref() == Some(from.as_str()) {
                        sub = Some(to);
                    }
                }
                Err(e) => {
                    self.failed("renaming a stack's folder", &e); // i18n: literal
                    return Outcome::Failed;
                }
            }
        }
        let base = match &sub {
            Some(folder) => format!("{folder}/{}", document.file_name),
            None => document.file_name.clone(),
        };
        let (file, named) = match notes.file_for(&listing, id, &base, &document.extension, &document.revision) {
            Plan::Nothing => {
                if notes != read && !self.keep_notes(&notes) {
                    return Outcome::Failed;
                }
                return Outcome::Unchanged;
            }
            // (noted by the name as a file's, its folder's out of it: the folder renamed, the
            // name is the same all the same)
            Plan::Write(file) => (file, document.file_name.clone()),
            Plan::Rename { from, to, was } => match files::folder_rename(FOLDER, &from, &to) {
                Ok(entry) => {
                    log(LogLevel::Info, &format!("{from} renamed {to} in the folder"));
                    if let Some(mut record) = notes.files.remove(&from) {
                        record.stamp = Some(Stamp::of(&entry));
                        record.named = Some(document.file_name.clone());
                        self.shared_files.remove(&from);
                        self.share(&to, &record);
                        let unchanged = record.revision.as_deref() == Some(document.revision.as_str());
                        notes.files.insert(to.clone(), record);
                        if !self.keep_notes(&notes) {
                            return Outcome::Failed;
                        }
                        if unchanged {
                            return Outcome::Changed;
                        }
                    } else {
                        if !self.keep_notes(&notes) {
                            return Outcome::Failed;
                        }
                    }
                    (to, base)
                }
                Err(e) if e.code == "unreachable" => {
                    self.unreachable(&e);
                    return Outcome::Failed;
                }
                // a folder that can't rename it: written on under the name it has, never as a
                // second file (and renamed when it next can be)
                Err(e) => {
                    log(LogLevel::Warning, &format!("renaming {from} in the folder: {e}"));
                    if from.rsplit_once('/').map(|(folder, _)| folder)
                        != to.rsplit_once('/').map(|(folder, _)| folder)
                    {
                        self.keep_notes(&notes);
                        return Outcome::Failed;
                    }
                    (from, was)
                }
            },
        };
        match procraft_plugin::document::export(Some(id), &Place::Folder(FOLDER.to_owned(), file.clone())) {
            Ok(written) => {
                log(LogLevel::Info, &format!("{file} kept in the folder"));
                let previous = notes.files.get(&file).filter(|record| record.artwork.as_deref() == Some(id));
                let sync_id = previous.filter(|record| !record.identity_pending)
                    .and_then(|record| record.sync_id.clone()).unwrap_or_else(|| fresh_artwork_identity(id, &notes));
                let mut ancestors = previous.map(|record| record.ancestors.clone()).unwrap_or_default();
                if let Some(digest) = previous.and_then(|record| record.digest) && !ancestors.contains(&digest) {
                    ancestors.push(digest);
                }
                let record = Record {
                    stamp: Some(Stamp { size: written.size, modified: written.modified }),
                    artwork: Some(id.to_owned()),
                    // what it was as the plan was made, before it was written: saved again
                    // meanwhile, it counts as changed
                    revision: Some(document.revision),
                    named: Some(named),
                    digest: None,
                    sync_id: Some(sync_id),
                    ancestors,
                    identity_pending: false,
                    deleted_locally: false,
                    video: false,
                };
                // (what the export says of itself is the file's name alone: the record is kept by
                // where the file is, its folder with it)
                let record = Record { digest: self.digest_of_file(&file), ..record };
                self.share(&file, &record);
                notes.files.insert(file, record);
                if self.keep_notes(&notes) { Outcome::Changed } else { Outcome::Failed }
            }
            Err(e) if e.code == "busy" => Outcome::NotNow,
            Err(e) => {
                self.failed("writing a document into the folder", &e); // i18n: literal
                Outcome::Failed
            }
        }
    }

    // ---- videos put there

    /// A video exported, handed over as `file` in its own folder: put in the folder, over the one
    /// put there before under its name if that is as it was put, else under a name of its own;
    /// then let go of. A time-lapse goes under its document's name with `time-lapse` after it,
    /// any other video (an animation's) under the name the app gave it.
    fn exported(&mut self, fields: &Value) {
        let text = |key: &str| fields.get(key).and_then(Value::as_str).map(str::to_owned);
        let Some(file) = text("file") else { return };
        let kind = text("kind").unwrap_or_default();
        if VIDEO_KINDS.contains(&kind.as_str()) && self.working(KEEP_VIDEOS) {
            let named = text("file_name").or_else(|| text("name")).unwrap_or_else(|| "Untitled".to_owned());
            let base = if kind == TIME_LAPSE { format!("{named} {VIDEO_NAMED}") } else { named };
            let ext = text("extension").unwrap_or_else(|| "mp4".to_owned());
            self.keep_video(&file, &base, &ext);
        }
        let _ = files::delete(&file);
    }

    fn keep_video(&mut self, file: &str, base: &str, ext: &str) {
        let Some(listing) = self.list() else { return };
        let mut notes = self.notes();
        let first = format!("{base}.{ext}");
        let ours = notes.files.get(&first).is_some_and(|r| r.video)
            && listing.iter().find(|e| e.name == first).is_none_or(|e| notes.unchanged(e));
        let to =
            if ours || !notes.taken(&listing, &first) { first } else { notes.fresh_name(&listing, base, " ", ext) };
        match files::copy(&Place::Own(file.to_owned()), &Place::Folder(FOLDER.to_owned(), to)) {
            Ok(entry) => {
                let record = Record { stamp: Some(Stamp::of(&entry)), video: true, ..Record::default() };
                notes.files.insert(entry.name, record);
                self.keep_notes(&notes);
            }
            Err(e) => self.failed("putting a video in the folder", &e), // i18n: literal
        }
    }

    // ---- files brought in

    /// The person asked Pull: the folder looked at for what changed there. Asked once, it holds
    /// back anything that would write over a document the gallery has, and says of it; asked
    /// again, it goes ahead with what it held.
    fn pull(&mut self) {
        self.bring_in(true, true);
    }

    /// Whether `document` already has the folder record and file that `keep` would leave alone.
    /// Push can skip unchanged documents without listing and merging the whole folder for each.
    fn kept_already(&self, notes: &Notes, listing: &[FolderFile], document: &Document) -> bool {
        let Some((path, record)) = notes
            .files
            .iter()
            .find(|(_, record)| !record.video && record.artwork.as_deref() == Some(document.document.as_str()))
        else {
            return false;
        };
        if record.revision.as_deref() != Some(document.revision.as_str())
            || record.named.as_deref() != Some(document.file_name.as_str())
        {
            return false;
        }
        let expected_folder = document.stack.as_deref().and_then(|stack| notes.stack_folder(stack));
        let actual_folder = path.rsplit_once('/').map(|(folder, _)| folder);
        if document.stack.is_some() && expected_folder.is_none() {
            return false;
        }
        if expected_folder.as_deref() != actual_folder {
            return false;
        }
        listing
            .iter()
            .any(|entry| entry.name == *path && !entry.folder && notes.unchanged(entry))
    }

    /// The person asked Push: what was waiting for its saves to stop is kept now, and every
    /// document of the gallery's looked at — only what changed written, as a keep is, the notes
    /// with it. What a Pull was holding back is let go (the folder is as the gallery is now).
    fn push(&mut self) {
        if !self.working(KEEP_ARTWORKS) {
            self.push_failed = false;
            let _ = ui::notice("Choose a storage folder and enable keeping artworks before pushing.");
            return;
        }
        self.pending = None;
        self.pending_deletions = None;
        self.pending_stack_deletions = None;
        let mut seen = BTreeSet::new();
        let (mut changed, mut unchanged, mut busy, mut failed) = (0u32, 0u32, 0u32, 0u32);
        let waiting = std::mem::take(&mut self.waiting);
        for one in waiting {
            seen.insert(one.document.clone());
            for timer in one.settle.iter().chain(&one.others) {
                let _ = timers::cancel(*timer);
            }
            match self.keep(&one.document) {
                Outcome::NotNow => {
                    if self.retry(one) { busy += 1 } else { failed += 1 }
                }
                Outcome::Failed => failed += 1,
                Outcome::Changed => changed += 1,
                Outcome::Unchanged => unchanged += 1,
            }
        }
        let documents = match gallery::list() {
            Ok(documents) => documents,
            Err(e) => {
                self.push_failed = true;
                log(LogLevel::Warning, &format!("reading the gallery for Push: {e}"));
                let _ = ui::notice("The gallery couldn't be read for Push.");
                return;
            }
        };
        let occupied: BTreeSet<String> = documents.iter().filter_map(|document| document.stack.clone()).collect();
        let stacks = match gallery::stacks() {
            Ok(stacks) => stacks,
            Err(e) => {
                self.push_failed = true;
                log(LogLevel::Warning, &format!("reading the stacks for Push: {e}"));
                let _ = ui::notice("The gallery's stacks couldn't be read for Push.");
                return;
            }
        };
        for stack in stacks.iter().filter(|stack| !occupied.contains(&stack.stack)) {
            match self.keep_empty_stack(&stack.stack) {
                Outcome::Failed | Outcome::NotNow => failed += 1,
                Outcome::Changed => changed += 1,
                Outcome::Unchanged => unchanged += 1,
            }
        }
        let unchanged_snapshot = self.state().map(|(notes, listing)| (notes, listing));
        for document in documents {
            if seen.contains(&document.document) {
                continue;
            }
            if unchanged_snapshot.as_ref().is_some_and(|(notes, listing)| {
                self.kept_already(notes, listing, &document)
            }) {
                unchanged += 1;
                continue;
            }
            match self.keep(&document.document) {
                Outcome::NotNow => {
                    if self.retry(Waiting {
                        document: document.document,
                        settle: None,
                        others: Vec::new(),
                        tries: 0,
                    }) { busy += 1 } else { failed += 1 }
                }
                Outcome::Failed => failed += 1,
                Outcome::Changed => changed += 1,
                Outcome::Unchanged => unchanged += 1,
            }
        }
        let (deleted, conflicts, delete_failed) = self.remove_deleted(None);
        let stack_delete_failed = self.note_deleted_stacks(None);
        failed += stack_delete_failed;
        self.push_failed = failed > 0;
        failed += delete_failed;
        if self.on(DELETE_FROM_FOLDER) {
            self.delete_failed = delete_failed > 0 || conflicts > 0;
        }
        if failed == 0 && conflicts == 0 && busy == 0 && self.waiting.is_empty() {
            match self.pending_work() {
                Ok(false) => {
                    self.activity.clear();
                    self.keep_activity();
                }
                Ok(true) => {}
                Err(e) => {
                    log(LogLevel::Warning, &format!("checking recent sync activity after Push: {e}"));
                    self.push_failed = true;
                    failed += 1;
                }
            }
        }
        if deleted > 0 || conflicts > 0 {
            let _ = ui::notice(&format!(
                "Push: {changed} written or moved; {deleted} deleted; {conflicts} changed or unverified files kept; {busy} busy (retrying); {failed} failed."
            ));
            return;
        }
        let _ = ui::notice(&format!(
            "Push: {changed} written or moved; {unchanged} unchanged or newer in folder; {busy} busy (retrying); {failed} failed."
        ));
    }

    /// The gallery opened (`asked` no), or the person asked Pull: the folder looked at both ways —
    /// what changed there comes in, and the stacks' folders follow the stacks as they are here.
    /// Asked (a Pull, or the app started), replacements are held for a matching second Pull.
    /// Automatic looks do not bypass an outstanding confirmation.
    fn bring_in(&mut self, asked: bool, report: bool) {
        if !asked && !self.working(BRING_IN) {
            return;
        }
        if !self.on(FOLDER) {
            if report {
                let _ = ui::notice("Choose a storage folder before pulling.");
            }
            return;
        }
        let Some((read, mut listing)) = self.state() else {
            if report {
                let _ = ui::notice("Pull failed: the storage folder couldn't be read.");
            }
            return;
        };
        let mut before = read.order.clone();
        let documents: Vec<Document> = match gallery::list() {
            Ok(documents) => documents,
            Err(e) => {
                log(LogLevel::Warning, &format!("reading the gallery: {e}"));
                if report {
                    let _ = ui::notice("Pull failed: the gallery couldn't be read.");
                }
                return;
            }
        };
        // Confirm only the exact file and gallery revision previously shown.
        let pending = self.pending.take().unwrap_or_default();
        let pending_deletions = self.pending_deletions.take().unwrap_or_default();
        let pending_stack_deletions = self.pending_stack_deletions.take().unwrap_or_default();
        let mut notes = read.clone();
        // folders of the folder's that no note knows: stacks made outside the apps (or by an older
        // one), brought in as the gallery's
        let renamed = self.adopt(&mut notes, &mut listing, &documents);
        // the order as it was noted (its stacks' names as the folders are now, adopt having
        // followed any renamed outside the apps), kept: each stack's files in their places
        for (from, to) in &renamed {
            if let Some(order) = &mut before {
                order.renamed(from, to);
            }
        }
        // the stacks here named otherwise than their folders: the folders follow (a keep would do
        // it — the person shouldn't have to save a document for a rename to reach the folder)
        let stacks = match gallery::stacks() {
            Ok(stacks) => stacks,
            Err(e) => {
                log(LogLevel::Warning, &format!("reading the stacks: {e}"));
                if report {
                    let _ = ui::notice("Pull failed: the gallery's stacks couldn't be read.");
                }
                return;
            }
        };
        let mut failed = 0u32;
        let noted: Vec<(gallery::Stack, String)> = stacks
            .iter()
            .filter_map(|s| notes.stack_folder(&s.stack).map(|folder| (s.clone(), folder)))
            .collect();
        for (stack, folder) in &noted {
            let Some((from, to)) = notes.rename_folder(folder, &stack.name, &listing) else { continue };
            match files::folder_rename(FOLDER, &from, &to) {
                Ok(_) => {
                    self.renote(from.clone(), to.clone(), &stack.name, &mut notes);
                    with_folder_renamed(&mut listing, &from, &to);
                }
                Err(e) => {
                    self.failed("renaming a stack's folder", &e); // i18n: literal
                    failed += 1;
                }
            }
        }
        let theirs: Vec<&FolderFile> = listing.iter().filter(|e| self.brings(&e.name)).collect();
        notes.follow_renames(&listing, &theirs);
        let (deletions, stack_deletions) = match self.deletion_history(&listing) {
            Ok(history) => history,
            Err(e) => {
                log(LogLevel::Warning, &e);
                let _ = ui::notice("Pull failed: the deletion journal couldn't be read.");
                return;
            }
        };
        let mut deleted = 0u32;
        let mut deletion_conflicts = 0u32;
        let mut holding_deletions = Vec::new();
        let mut holding_stack_deletions = Vec::new();
        let mut applied_deletions = Vec::new();
        for (path, record) in &notes.files {
            let Some(deletion) = deletions.iter().find(|deletion| Self::deletion_matches(deletion, path, record)) else { continue };
            let Some(document) = record.artwork.as_deref().and_then(|id| documents.iter().find(|doc| doc.document == id)) else {
                continue;
            };
            if record.sync_id.as_deref().is_some_and(|id| {
                notes.files.values().filter(|other| other.sync_id.as_deref() == Some(id) && other.artwork.is_some()).count() > 1
            }) {
                deletion_conflicts += 1;
                continue;
            }
            if document.open || record.revision.as_deref() != Some(document.revision.as_str()) {
                deletion_conflicts += 1;
                continue;
            }
            let candidate = PendingDeletion {
                document: document.document.clone(),
                revision: document.revision.clone(),
                id: deletion.id.clone(),
                digest: record.digest.expect("a matched deletion has a digest"),
                name: document.name.clone(),
            };
            let was_held = pending_deletions.iter().any(|held| held.document == candidate.document);
            if (asked || was_held) && (!asked || !pending_deletions.contains(&candidate)) {
                holding_deletions.push(candidate);
                continue;
            }
            match call("gallery.delete_revision", &json!({ "document": document.document, "revision": document.revision })) {
                Ok(_) => {
                    deleted += 1;
                    applied_deletions.push(path.clone());
                }
                Err(e) if e.code == "busy" || e.code == "changed" => deletion_conflicts += 1,
                Err(e) if e.code == "not_found" => {}
                Err(e) => {
                    log(LogLevel::Warning, &format!("applying a deletion for {}: {e}", document.name));
                    failed += 1;
                }
            }
        }
        for path in applied_deletions {
            if let Some(record) = notes.files.get_mut(&path) {
                record.deleted_locally = true;
            }
        }
        // what a first Pull would replace of the gallery's, said and held
        let mut holding: Vec<PendingReplacement> = Vec::new();
        let (mut added, mut updated, mut copies) = (0u32, 0u32, 0u32);
        for entry in theirs {
            let record = notes.files.get(&entry.name).or_else(|| self.shared_files.get(&entry.name));
            let possible = deletions.iter().filter(|deletion| {
                deletion.path == entry.name || record.and_then(|record| record.sync_id.as_deref()) == Some(deletion.id.as_str())
            });
            let digest = if possible.clone().next().is_some() { self.digest_of_file(&entry.name) } else { None };
            let matching = possible.filter(|deletion| digest.is_some_and(|digest| deletion.versions.contains(&digest)));
            let verified = matching.clone().any(|deletion| {
                record.and_then(|record| record.sync_id.as_deref()) == Some(deletion.id.as_str())
            });
            let tombstoned = verified || matching.clone().any(|deletion| {
                deletion.path == entry.name
                    && (deletion.unidentified || record.is_none_or(|record| record.sync_id.is_none() || record.identity_pending))
            });
            if tombstoned {
                let held = holding_deletions.iter().any(|item| matching.clone().any(|deletion| deletion.id == item.id));
                if verified && !held && self.working(KEEP_ARTWORKS) && self.on(DELETE_FROM_FOLDER)
                    && let Err(e) = files::folder_remove(FOLDER, &entry.name, entry.size, entry.modified)
                {
                    self.failed("deleting an artwork from the folder", &e);
                    failed += 1;
                }
                continue;
            }
            if notes.unchanged(entry) {
                continue;
            }
            if self.retouched(&mut notes, entry) {
                continue;
            }
            let mut placed_new = false;
            let record = notes.files.get(&entry.name).cloned().unwrap_or_default();
            let local = record.artwork.as_deref().and_then(|id| documents.iter().find(|d| d.document == id));
            // the gallery's copy, if it is as it was when the two were the same (what it holds, not
            // its being saved since), and isn't open
            let unchanged = local.is_some_and(|d| record.revision.as_deref() == Some(d.revision.as_str()) && !d.open);
            if unchanged && let Some(old) = local {
                let was_held = pending.iter().any(|held| held.path == entry.name && held.document == old.document);
                if asked || was_held {
                    let digest = self.digest_of_file(&entry.name);
                    if digest.is_none() {
                        log(LogLevel::Warning, &format!("reading {} before replacing a document", entry.name));
                    }
                    let candidate = PendingReplacement {
                        path: entry.name.clone(),
                        document: old.document.clone(),
                        revision: old.revision.clone(),
                        stamp: Stamp::of(entry),
                        digest,
                        name: old.name.clone(),
                    };
                    if !asked || digest.is_none() || !pending.contains(&candidate) {
                        holding.push(candidate);
                        continue;
                    }
                }
            }
            let from = Place::Folder(FOLDER.to_owned(), entry.name.clone());
            // changed on both sides: both kept, what came as a copy beside the gallery's
            let beside = |old: &Document| {
                gallery::import(&from, Placing::Beside(&old.document), Some(COPY_NAMED))
                    .map(|new| self.brought_record(entry, &new))
            };
            let (made, kind) = match (local, unchanged) {
                // newer there, the same here: it comes in over the gallery's copy, in its place;
                // opened or changed as the file was read (a big one takes a while), both are kept
                (Some(old), true) => match gallery::import(&from, Placing::Replace(&old.document), None) {
                    Err(e) if e.code == "busy" => (beside(old), Brought::Copy),
                    made => (made.map(|new| self.brought_record(entry, &new)), Brought::Updated),
                },
                (Some(old), false) => (beside(old), Brought::Copy),
                // one the gallery doesn't have — or one it has, changed on both sides since the
                // devices shared of it (its note went with its folder picked again, say): both
                // kept, what came beside it
                (None, _) => match self.agreed(entry, &documents) {
                    Some(Agreed::Diverged(document)) => (beside(document), Brought::Copy),
                    _ => {
                        placed_new = true;
                        (gallery::import(&from, Placing::New, None).map(|new| self.brought_record(entry, &new)), Brought::Added)
                    }
                },
            };
            match made {
                Ok(record) => {
                    match kind {
                        Brought::Added => added += 1,
                        Brought::Updated => updated += 1,
                        Brought::Copy => copies += 1,
                    }
                    // a new one from a stack's folder: into that stack, at its end
                    if placed_new && let Some((folder, _)) = entry.name.split_once('/') {
                        self.place_new(&mut notes, folder, record.artwork.as_deref().unwrap_or(""));
                    }
                    self.share(&entry.name, &record);
                    notes.files.insert(entry.name.clone(), record);
                }
                Err(e) if e.code == "unreachable" => {
                    self.unreachable(&e);
                    failed += 1;
                    break;
                }
                Err(e) => {
                    failed += 1;
                    log(LogLevel::Warning, &format!("bringing {} in from the folder: {e}", entry.name));
                }
            }
        }
        let remaining = match gallery::list() {
            Ok(documents) => documents,
            Err(e) => {
                log(LogLevel::Warning, &format!("checking the gallery after Pull: {e}"));
                failed += 1;
                documents.clone()
            }
        };
        let mut deleted_stacks = 0u32;
        for deletion in &stack_deletions {
            let Some(note) = notes.stacks.values().find(|note| note.id.as_deref() == Some(deletion.id.as_str())) else { continue };
            let Some(stack) = stacks.iter().find(|stack| stack.stack == note.stack) else { continue };
            if stack.name != deletion.name || remaining.iter().any(|document| document.stack.as_deref() == Some(stack.stack.as_str())) {
                continue;
            }
            let candidate = PendingStackDeletion { stack: stack.stack.clone(), id: deletion.id.clone(), name: stack.name.clone() };
            let was_held = pending_stack_deletions.iter().any(|held| held.stack == candidate.stack);
            if (asked || was_held) && (!asked || !pending_stack_deletions.contains(&candidate)) {
                holding_stack_deletions.push(candidate);
                continue;
            }
            match call("gallery.delete_empty_stack", &json!({ "stack": stack.stack, "name": stack.name })) {
                Ok(_) => deleted_stacks += 1,
                Err(e) if e.code == "not_found" => {}
                Err(e) if e.code == "changed" => deletion_conflicts += 1,
                Err(e) => {
                    log(LogLevel::Warning, &format!("applying a stack deletion for {}: {e}", stack.name));
                    failed += 1;
                }
            }
        }
        // the order as it was noted, kept: each stack's files in their places; and as it now is,
        // noted again
        if let Some(order) = &before {
            Self::keep_order(order);
        }
        notes.order = Some(self.order(&documents));
        if notes != read && !self.keep_notes(&notes) {
            failed += 1;
        }
        // what a Pull would replace, said of and held for it to be asked again
        if !holding.is_empty() || !holding_deletions.is_empty() || !holding_stack_deletions.is_empty() {
            let said = holding.iter().map(|item| item.name.as_str()).collect::<Vec<_>>().join(", ");
            let said: String = said.chars().take(80).collect();
            let deleted_names = holding_deletions.iter().map(|item| item.name.as_str())
                .chain(holding_stack_deletions.iter().map(|item| item.name.as_str())).collect::<Vec<_>>().join(", ");
            let deleted_names: String = deleted_names.chars().take(80).collect();
            if ui::notice(&format!("Pull: {added} added, {updated} updated, {copies} copies, {deleted} deleted, {deletion_conflicts} edited or open kept, {failed} failed. Pull would replace: {said}; delete: {deleted_names}. Pull again to confirm.")).is_err() {
                let _ = ui::notice(&format!("Pull: {added} added, {updated} updated, {copies} copies, {deleted} deleted, {deletion_conflicts} edited or open kept, {failed} failed. Pull would replace or delete artwork. Pull again to confirm."));
            }
            self.pending = Some(holding);
            self.pending_deletions = Some(holding_deletions);
            self.pending_stack_deletions = Some(holding_stack_deletions);
        } else {
            self.pending = None;
            self.pending_deletions = None;
            self.pending_stack_deletions = None;
            if report || deleted > 0 || deleted_stacks > 0 || deletion_conflicts > 0 || failed > 0 {
                let message = if deleted == 0 && deleted_stacks == 0 && deletion_conflicts == 0 {
                    format!("Pull: {added} added, {updated} updated, {copies} copies, {failed} failed.")
                } else {
                    format!("Pull: {added} added, {updated} updated, {copies} copies, {deleted} deleted, {deleted_stacks} stacks deleted, {deletion_conflicts} edited or open kept, {failed} failed.")
                };
                let _ = ui::notice(&message);
            }
        }
    }

    /// A document new to the gallery, its file in a stack's folder `folder`: into that stack, at
    /// its end — the stack this gallery has as the folder says (by this gallery's id for it, or
    /// its name as a stack's), or one made for it; whichever was found or made is noted, so the
    /// next of its files goes to the same one.
    fn place_new(&mut self, notes: &mut Notes, folder: &str, document: &str) {
        let stacks = match gallery::stacks() {
            Ok(stacks) => stacks,
            Err(e) => {
                log(LogLevel::Warning, &format!("reading the stacks: {e}"));
                return;
            }
        };
        let noted = notes.stacks.get(folder);
        let noted_name = noted.map(|n| n.name.clone()).unwrap_or_default();
        let noted_stack = noted.and_then(|n| (!n.stack.is_empty()).then(|| n.stack.clone()));
        let id = match noted_stack.filter(|id| stacks.iter().any(|s| s.stack == *id)) {
            Some(id) => Some(id),
            None => stacks.iter().find(|s| s.name == folder || s.name == noted_name).map(|s| s.stack.clone()),
        };
        let id = match id {
            Some(id) => {
                if let Some(note) = notes.stacks.get_mut(folder) {
                    note.stack = id.clone();
                }
                id
            }
            None => match gallery::make_stack(&[document], Some(folder), None) {
                Ok(stack) => {
                    if let Some(note) = notes.stacks.get_mut(folder) {
                        note.stack = stack.stack.clone();
                    } else {
                        notes
                            .stacks
                            .insert(folder.to_owned(), StackNote { stack: stack.stack.clone(), name: folder.to_owned(), id: None });
                    }
                    stack.stack
                }
                Err(e) => {
                    log(LogLevel::Warning, &format!("making a stack for {folder}: {e}"));
                    return;
                }
            },
        };
        if let Err(e) = gallery::move_page(document, Some(&id), i64::MAX) {
            log(LogLevel::Warning, &format!("putting {document} in its stack: {e}"));
        }
    }

    /// Folders of the folder's that no note knows, holding documents: adopted — a stack made
    /// outside the apps (or by an older one) brought in as one of the gallery's, its own id read
    /// from its `Stack.json` or made for it now and written there. Its files join the listing, to
    /// come in with the rest. A folder known by its id under another name is one renamed outside
    /// the apps: followed, not adopted anew — each such rename `(from, to)` returned, for the
    /// order noted to be named as the folders are now.
    fn adopt(&mut self, notes: &mut Notes, listing: &mut Vec<FolderFile>, documents: &[Document]) -> Vec<(String, String)> {
        let mut renamed: Vec<(String, String)> = Vec::new();
        let top: Vec<FolderFile> = listing.iter().filter(|e| e.folder && !e.name.contains('/')).cloned().collect();
        for entry in top {
            let folder = entry.name;
            if notes.stacks.contains_key(&folder) {
                continue;
            }
            let listed = match files::folder_list_at(FOLDER, &folder) {
                Ok(listed) => listed,
                Err(e) => {
                    self.failed("listing a folder of the folder's", &e); // i18n: literal
                    continue;
                }
            };
            if !listed.iter().any(|e| self.brings(&e.name)) {
                continue; // nothing of the gallery's in it: not one of its stacks
            }
            let id = match files::folder_read(FOLDER, &format!("{folder}/{STACK_ID}")) {
                Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|json| json.get("id").and_then(Value::as_str).map(str::to_owned)),
                Err(e) if e.code == "unreachable" => {
                    self.failed("reading a folder of the folder's", &e); // i18n: literal
                    continue;
                }
                Err(_) => None,
            };
            let id = match id {
                Some(id) => id,
                None => {
                    let id = new_id(listing, documents, self.serial);
                    self.serial += 1;
                    let _ = files::folder_write(
                        FOLDER,
                        &format!("{folder}/{STACK_ID}"),
                        json!({ "id": id }).to_string().as_bytes(),
                    );
                    id
                }
            };
            // known by its id under another name: renamed outside the apps (by the sync app, or
            // by hand), its id with it — the notes follow it, and the gallery's stack named as
            // its folder now is (left as it was, the next keep would rename the folder back)
            // (a copy the sync app made of the whole folder is no rename: the old folder still
            // there, the new one is a stack of its own, adopted as the rest are)
            if let Some(from) = notes.folder_of_id(&id).filter(|ours| {
                *ours != folder && !listing.iter().any(|e| e.folder && !e.name.contains('/') && e.name == *ours)
            }) {
                log(LogLevel::Info, &format!("{from} renamed {folder} outside the apps: followed"));
                self.renote(from.clone(), folder.clone(), &folder, notes);
                renamed.push((from, folder.clone()));
                listing.extend(listed.into_iter().map(|e| FolderFile {
                    name: format!("{folder}/{}", e.name),
                    size: e.size,
                    modified: e.modified,
                    folder: e.folder,
                }));
                let ours = notes.stacks.get(&folder).cloned();
                if let Some(ours) = ours
                    && !ours.stack.is_empty()
                    && let Err(e) = gallery::rename_stack(&ours.stack, &folder)
                {
                    log(LogLevel::Warning, &format!("naming a stack as its folder: {e}"));
                }
                continue;
            }
            log(LogLevel::Info, &format!("{folder} brought in as a stack of the gallery"));
            notes
                .stacks
                .insert(folder.clone(), StackNote { stack: String::new(), name: folder.clone(), id: Some(id) });
            listing.extend(listed.into_iter().map(|e| FolderFile {
                name: format!("{folder}/{}", e.name),
                size: e.size,
                modified: e.modified,
                folder: e.folder,
            }));
        }
        renamed
    }

    /// The order `order` kept again: each stack's files in their places, those the gallery has and
    /// that are where the order says.
    fn keep_order(order: &Order) {
        let Ok(documents) = gallery::list() else { return };
        let Ok(stacks) = gallery::stacks() else { return };
        for (name, docs) in &order.stacks {
            let Some(id) = stacks.iter().find(|s| &s.name == name).map(|s| s.stack.clone()) else { continue };
            for (at, name) in docs.iter().enumerate() {
                if let Some(d) = documents.iter().find(|d| &d.name == name)
                    && d.stack.as_deref() == Some(id.as_str())
                {
                    let _ = gallery::move_page(&d.document, Some(&id), at as i64);
                }
            }
        }
    }

    /// The gallery's order as it is now, by name: the documents at the top, each stack's, and the
    /// stacks in the gallery's order.
    fn order(&self, documents: &[Document]) -> Order {
        let stacks = gallery::stacks().unwrap_or_default();
        let mut order = Order::default();
        for document in documents {
            match &document.stack {
                // by the stack's name, as the note keeps it (the id is this device's alone)
                Some(stack) => {
                    let name = stacks
                        .iter()
                        .find(|s| &s.stack == stack)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| stack.clone());
                    order.stacks.entry(name).or_default().push(document.name.clone());
                }
                None => order.gallery.push(document.name.clone()),
            }
        }
        order.stacks_order = stacks.iter().map(|s| s.name.clone()).collect();
        order
    }

    /// The stack's folder renamed (the stack named otherwise): the notes' paths in it with it,
    /// `from` to `to`.
    fn renote(&mut self, from: String, to: String, name: &str, notes: &mut Notes) {
        if let Some(mut note) = notes.stacks.remove(&from) {
            note.name = name.to_owned();
            notes.stacks.insert(to.clone(), note);
        }
        let moved: Vec<(String, Record)> = notes
            .files
            .iter()
            .filter(|(name, _)| name.strip_prefix(&format!("{from}/")).is_some())
            .map(|(name, record)| (name.clone(), record.clone()))
            .collect();
        for (name, record) in moved {
            let record = notes.files.remove(&name).unwrap_or(record);
            let to = format!("{to}/{}", name.strip_prefix(&format!("{from}/")).unwrap_or_default());
            notes.files.insert(to, record);
        }
        // what the devices share of the files in it, with the folder's new name
        let before = format!("{from}/");
        let after = format!("{to}/");
        let moved: Vec<String> =
            self.shared_files.keys().filter(|name| name.starts_with(&before)).cloned().collect();
        for name in moved {
            let record = self.shared_files.remove(&name).unwrap_or_default();
            let to = format!("{after}{}", name.strip_prefix(&before).unwrap_or_default());
            self.shared_files.insert(to, record);
        }
        // the order noted of the stack's, and of the stacks among themselves, with the new name
        if let Some(order) = &mut notes.order {
            order.renamed(&from, &to);
        }
    }

    /// What is noted of the folder's file `entry` once it came in as document `new`: the two the
    /// same as they are now.
    fn brought_record(&self, entry: &FolderFile, new: &Document) -> Record {
        let digest = self.digest_of_file(&entry.name);
        let shared = self.shared_files.get(&entry.name).filter(|record| record.digest.is_some() && record.digest == digest);
        Record {
            stamp: Some(Stamp::of(entry)),
            artwork: Some(new.document.clone()),
            revision: Some(new.revision.clone()),
            named: Some(new.file_name.clone()),
            digest,
            sync_id: shared.and_then(|record| record.sync_id.clone()),
            ancestors: shared.map(|record| record.ancestors.clone()).unwrap_or_default(),
            identity_pending: shared.is_none_or(|record| record.sync_id.is_none()),
            deleted_locally: false,
            video: false,
        }
    }

    /// Of the folder's file `name`: 64 bits of what it holds, none where it can't be told (a video
    /// has none: it isn't hashed, its size and time say of it).
    fn digest_of_file(&self, name: &str) -> Option<u64> {
        if name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mp4")) {
            return None;
        }
        match call("files.digest", &json!({ "folder": FOLDER, "path": name })) {
            Ok(value) => value.get("digest").and_then(Value::as_u64),
            Err(e) if e.code == "unknown_method" || e.code == "unsupported" => {
                files::folder_read(FOLDER, name).ok().map(|bytes| notes::digest_of(&bytes))
            }
            Err(e) => {
                log(LogLevel::Warning, &format!("digesting {name}: {e}"));
                None
            }
        }
    }

    /// `entry`'s time is fresh but its content as it was noted (a copy of the file made of it,
    /// say): not a change — its note's stamp brought up to date, so it is taken as it is. False
    /// where it can't be told: nothing noted of it, no digest noted, another size, or the folder
    /// out of reach.
    fn retouched(&mut self, notes: &mut Notes, entry: &FolderFile) -> bool {
        let Some(record) = notes.files.get(&entry.name) else { return false };
        let (Some(digest), Some(stamp)) = (record.digest, record.stamp) else { return false };
        if stamp.size != entry.size || stamp.modified == entry.modified {
            return false;
        }
        if self.digest_of_file(&entry.name) != Some(digest) {
            return false;
        }
        if let Some(record) = notes.files.get_mut(&entry.name) {
            record.stamp = Some(Stamp { size: entry.size, modified: entry.modified });
            self.share(&entry.name, record);
        }
        true
    }

    /// What the devices share of the folder's file `entry`, against the gallery: the same as a
    /// document it has (its file name, and what each holds as the devices last agreed), or the
    /// same file name with either changed since (both kept, what came beside), or none.
    fn agreed<'a>(&self, entry: &FolderFile, documents: &'a [Document]) -> Option<Agreed<'a>> {
        let shared = self.shared_files.get(&entry.name)?;
        let digest = shared.digest?;
        let named = shared.named.as_deref()?;
        if shared.stamp.map(|s| s.size) != Some(entry.size) {
            return None;
        }
        if self.digest_of_file(&entry.name)? != digest {
            return None;
        }
        let document = documents.iter().find(|d| d.file_name == named)?;
        if shared.revision.as_deref() == Some(document.revision.as_str()) {
            Some(Agreed::Same(document))
        } else {
            Some(Agreed::Diverged(document))
        }
    }

    /// What the devices now share of the folder's file `name`, as `record` says of it: kept for
    /// the folder's file to say (a device's own id for a document isn't part of it — ids don't
    /// cross devices).
    fn share(&mut self, name: &str, record: &Record) {
        self.shared_files.insert(name.to_owned(), Record { artwork: None, video: false, ..record.clone() });
    }

    /// Whether a file named `name` is one the app brings in as a document.
    fn brings(&self, name: &str) -> bool {
        let ext = name.rsplit_once('.').map(|(_, x)| x.to_lowercase());
        !name.starts_with('.') && ext.is_some_and(|x| self.documents.contains(&x))
    }
}

impl Plugin for StorageFolder {
    fn start(&mut self) -> procraft_plugin::Result<()> {
        self.activity.clear();
        storage::set(ACTIVITY, json!(self.activity))?;
        let info = call("app.info", &Value::Null)?;
        let listed = info.get("document_extensions").and_then(Value::as_array);
        self.documents = listed.into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect();
        self.settings = ui::setting_values()?;
        self.subscribe();
        // Pull and Push, on its card and in the gallery: the folder looked at for what changed
        // there, or the gallery's kept in it, whenever the person asks
        let _ = commands::register("pull", "Bring in changes from the folder now");
        let _ = commands::register("push", "Keep the gallery in the folder now");
        commands::register("activity", "Show recent sync activity")?;
        let _ = ui::menu_item("pull", "Pull from the folder", "pull", ui::Place::Card);
        let _ = ui::menu_item("push", "Push to the folder", "push", ui::Place::Card);
        ui::menu_item("activity", "Recent sync activity", "activity", ui::Place::Card)?;
        for (id, label, command) in [("pull_gallery", "Pull", "pull"), ("push_gallery", "Push", "push")] {
            if let Err(e) = ui::menu_item(id, label, command, ui::Place::Gallery) {
                log(LogLevel::Warning, &format!("registering {label} in the gallery: {e}"));
            }
        }
        Ok(())
    }

    fn event(&mut self, event: &str, fields: Value) {
        let document = fields.get("document").and_then(Value::as_str);
        match (event, document) {
            (events::DOCUMENT_SAVE, Some(document)) if self.on(KEEP_ARTWORKS) => {
                let name = fields.get("name").and_then(Value::as_str).unwrap_or(document);
                self.record_activity(format!("Artwork saved: {name}"));
                self.saved(document);
            }
            (events::DOCUMENT_CLOSE, Some(document)) => self.left(document),
            (events::GALLERY_STACK_CHANGE, _) if self.on(KEEP_ARTWORKS) => {
                if let Some(stack) = fields.get("stack").and_then(Value::as_str)
                {
                    let name = gallery::stacks().ok().and_then(|stacks| {
                        stacks.into_iter().find(|item| item.stack == stack).map(|item| item.name)
                    }).unwrap_or_else(|| stack.to_owned());
                    self.record_activity(format!("Stack changed: {name}"));
                    if self.keep_empty_stack(stack) == Outcome::Failed {
                        let _ = ui::notice("A stack couldn't be pushed. Try Push again.");
                    }
                }
            }
            (events::GALLERY_DELETE, _) if self.working(KEEP_ARTWORKS) => {
                let ids: BTreeSet<String> = fields.get("documents").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(Value::as_str).map(str::to_owned).collect();
                let stacks: BTreeSet<String> = fields.get("stacks").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(Value::as_str).map(str::to_owned).collect();
                if !ids.is_empty() || !stacks.is_empty() {
                    self.record_activity(format!("Artworks deleted: {}", ids.len()));
                    let (deleted, conflicts, mut failed) = self.remove_deleted(Some(&ids));
                    if !stacks.is_empty() {
                        failed += self.note_deleted_stacks(Some(&stacks));
                    }
                    if conflicts > 0 || failed > 0 {
                        self.delete_failed = true;
                    }
                    if deleted > 0 || conflicts > 0 || failed > 0 {
                        let _ = ui::notice(&format!(
                            "Sync: {deleted} deleted; {conflicts} changed or unverified files kept; {failed} failed."
                        ));
                    }
                }
            }
            (events::EXPORT_DONE, _) => self.exported(&fields),
            (events::GALLERY_OPEN, _) => self.bring_in(false, false),
            (events::APP_START, _) if self.working(BRING_IN) => self.bring_in(true, false),
            _ => {}
        }
        if matches!(event, events::DOCUMENT_SAVE | events::GALLERY_STACK_CHANGE | events::GALLERY_DELETE | events::GALLERY_SHOWN) {
            self.refresh_badge();
        }
    }

    fn setting(&mut self, key: &str, value: Value) {
        // another folder (or none): its own told afresh, what was shared of its files let go
        if key == FOLDER {
            self.told = false;
            self.failed_push_told = false;
            self.push_failed = false;
            self.delete_failed = false;
            self.shared_files.clear();
            self.pending = None;
            self.pending_deletions = None;
            self.pending_stack_deletions = None;
        }
        self.settings.insert(key.to_owned(), value);
        self.subscribe();
        if !self.working(KEEP_ARTWORKS) {
            self.push_failed = false;
            self.delete_failed = false;
            self.set_badge(false);
        } else if key == DELETE_FROM_FOLDER {
            self.refresh_badge();
        }
    }

    fn timer(&mut self, timer: u64) {
        self.timer_came(timer);
        self.refresh_badge();
    }

    fn command(&mut self, name: &str, _args: Value) {
        match name {
            "pull" => self.pull(),
            "push" => self.push(),
            "activity" => self.show_activity(),
            _ => {}
        }
        if name == "pull" || name == "push" {
            self.refresh_badge();
        }
    }
}

procraft_plugin::export!(StorageFolder);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_s_folder_id_is_long_and_two_made_here_are_never_the_same() {
        let listing = [file("Cat.procraft", 10, 5)];
        let documents = [Document {
            document: "d1".into(),
            name: "Cat".into(),
            file_name: "Cat".into(),
            extension: "procraft".into(),
            revision: "4".into(),
            open: false,
            ..Document::default()
        }];
        let one = new_id(&listing, &documents, 0);
        let two = new_id(&listing, &documents, 1);
        // shaped like a database id, 128 bits of it, nothing of the folder's name in it
        assert_eq!(one.len(), 36);
        assert_eq!(one.matches('-').count(), 4);
        assert!(!one.contains("Cat"));
        for part in one.split('-').chain(two.split('-')) {
            assert!(part.bytes().all(|b| b.is_ascii_hexdigit()) && !part.is_empty());
        }
        assert_ne!(one, two, "another id made here after");
        // what differs here and now changes it: the gallery's documents, the folder's files
        let other_documents = [Document { document: "d2".into(), ..documents[0].clone() }];
        assert_ne!(one, new_id(&listing, &other_documents, 0));
        let other_listing = [file("Dog.procraft", 10, 5)];
        assert_ne!(one, new_id(&other_listing, &documents, 0));
    }

    #[test]
    fn a_stack_s_files_in_the_listing_go_with_its_folder_renamed() {
        let mut listing = vec![file("Cats/Cat.procraft", 10, 5), file("Dog.procraft", 3, 3), file("Bats/Bat.procraft", 1, 1)];
        with_folder_renamed(&mut listing, "Cats", "Felines");
        let named: Vec<String> = listing.iter().map(|e| e.name.clone()).collect();
        assert_eq!(named, ["Felines/Cat.procraft", "Dog.procraft", "Bats/Bat.procraft"]);
    }

    #[test]
    fn push_recognizes_a_document_that_is_already_kept() {
        let document = Document {
            document: "d1".into(),
            name: "Cat".into(),
            file_name: "Cat".into(),
            extension: "procraft".into(),
            revision: "4".into(),
            ..Document::default()
        };
        let listing = [file("Cat.procraft", 10, 5)];
        let notes = Notes {
            files: [(
                "Cat.procraft".into(),
                Record {
                    stamp: Some(Stamp { size: 10, modified: 5 }),
                    artwork: Some(document.document.clone()),
                    revision: Some(document.revision.clone()),
                    named: Some(document.file_name.clone()),
                    ..Record::default()
                },
            )]
            .into_iter()
            .collect(),
            ..Notes::default()
        };
        let storage = StorageFolder::default();
        assert!(storage.kept_already(&notes, &listing, &document));
        assert!(!storage.kept_already(
            &notes,
            &listing,
            &Document { revision: "5".into(), ..document.clone() }
        ));
        assert!(!storage.kept_already(
            &notes,
            &[file("Cat.procraft", 10, 6)],
            &document
        ));
    }

    #[test]
    fn deletion_journal_merges_records_and_expires_them_after_ninety_days() {
        let old = 1_000_000;
        let recent = old + DELETION_TTL_MS;
        let mut first = Deletion {
            id: "1234567890abcdef1234567890abcdef".into(),
            path: "Cat.procraft".into(),
            versions: [7].into_iter().collect(),
            unidentified: false,
            deleted_ms: recent - 1,
        };
        let second = Deletion {
            versions: [8].into_iter().collect(),
            unidentified: true,
            deleted_ms: recent,
            ..first.clone()
        };
        let merged = combined_deletions(vec![first.clone(), second]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].versions, [7, 8].into_iter().collect());
        assert!(merged[0].unidentified);
        first.deleted_ms = old - 1;
        let mut deletions = vec![first, merged[0].clone()];
        let mut stacks = vec![
            StackDeletion { id: "stack-a".into(), name: "A".into(), deleted_ms: old - 1 },
            StackDeletion { id: "stack-b".into(), name: "B".into(), deleted_ms: old + 1 },
        ];
        retain_recent_deletions(&mut deletions, &mut stacks, old + DELETION_TTL_MS);
        assert_eq!(deletions, vec![merged[0].clone()]);
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].id, "stack-b");
    }

    fn file(name: &str, size: u64, modified: i64) -> FolderFile {
        FolderFile { name: name.to_owned(), size, modified, folder: false }
    }
}
