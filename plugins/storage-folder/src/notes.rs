//! What it wrote to the folder and read from it, by file name (`files.note`), and what a save or a
//! rename does there, worked out from those notes and the folder's files as they are.

use std::collections::BTreeMap;

use procraft_plugin::files::FolderFile;
use procraft_plugin::serde_json::{Map, Value, json};

/// A file's size and when it was last changed (milliseconds since 1970), as it was last seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: i64,
}

impl Stamp {
    pub fn of(entry: &FolderFile) -> Stamp {
        Stamp { size: entry.size, modified: entry.modified }
    }
}

/// What it last knew of one of the folder's files.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    /// The file as it last wrote or read it.
    pub stamp: Option<Stamp>,
    /// The document it is a copy of, by the app's id for it, and that document's revision when the
    /// two were the same: none for a file that is no document's now (it comes in again if it
    /// changes).
    pub artwork: Option<String>,
    pub revision: Option<String>,
    /// The document's name (as a file's) as it was written there under it or brought in from it:
    /// the document renamed since, the file is renamed with it.
    pub named: Option<String>,
    /// Of what the file held as it was written or read: the same bytes again under a fresh time (a
    /// copy of the file made of it, say) isn't a change. None for a video, and for what was noted
    /// before these were.
    pub digest: Option<u64>,
    /// Identity shared by the devices and the fingerprints of earlier versions they observed.
    pub sync_id: Option<String>,
    pub ancestors: Vec<u64>,
    /// An imported file whose shared identity had not arrived yet.
    pub identity_pending: bool,
    /// This device has already applied the deletion; a restored document is a new artwork.
    pub deleted_locally: bool,
    /// A video it put there.
    pub video: bool,
}

/// What a save of a document does in the folder ([`Notes::file_for`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing: the folder has it as it is.
    Nothing,
    /// Its file written under this name.
    Write(String),
    /// Its file renamed from `from` to `to` (it was written under the name `was`), then written
    /// there.
    Rename { from: String, to: String, was: String },
}

/// A stack of the gallery, as one of the folder's own folders holds it: the gallery's id for the
/// stack (this device's own, empty while no stack of this gallery's is known for it yet), its name
/// as it was when the folder was last known, and the folder's own id — made once when the folder
/// was, kept in its `Stack.json`, and the same on every device: by it the folder is known, its
/// name never enters it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StackNote {
    pub stack: String,
    pub name: String,
    pub id: Option<String>,
}

/// The gallery's order as it was when it was last noted: the documents at the top by name, each
/// stack's by name, and the stacks themselves in the gallery's order; `at`, when it was noted
/// (milliseconds since 1970), so a later note of another device's is the one kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Order {
    pub at: i64,
    pub gallery: Vec<String>,
    pub stacks: BTreeMap<String, Vec<String>>,
    pub stacks_order: Vec<String>,
}

impl Order {
    pub fn to_json(&self) -> Value {
        json!({ "at": self.at, "gallery": self.gallery, "stacks": self.stacks, "stacks_order": self.stacks_order })
    }

    /// The order noted of the stack's folder `from`, and of the stacks among themselves, with
    /// its new name `to` (the folder renamed — by its stack here, or outside the apps).
    pub fn renamed(&mut self, from: &str, to: &str) {
        if let Some(docs) = self.stacks.remove(from) {
            self.stacks.insert(to.to_owned(), docs);
        }
        for name in &mut self.stacks_order {
            if name == from {
                *name = to.to_owned();
            }
        }
    }
}

/// What it wrote to the folder and read from it, by file name (a stack's file with its folder
/// before it, `Stacks/Cat.procraft`), and the stacks' folders as the gallery's stacks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notes {
    pub files: BTreeMap<String, Record>,
    pub stacks: BTreeMap<String, StackNote>,
    pub order: Option<Order>,
}

impl Notes {
    /// The notes kept, read leniently: a field that doesn't read is left out, an entry with nothing
    /// that reads goes, and notes that don't read at all are none (every file in the folder is then
    /// the folder's own, so nothing there is written over).
    ///
    /// The app's own notes from before (when it did this itself) read the same: what a document was
    /// as `artwork_changes`, or its file's `artwork_size` and `artwork_modified_ns`, which are the
    /// app's revisions of it written out.
    pub fn read(note: &Value) -> Notes {
        let mut files = BTreeMap::new();
        let entries = note.get("files").and_then(Value::as_object);
        for (name, entry) in entries.into_iter().flatten() {
            let record = record_of(entry);
            if record.stamp.is_some() || record.artwork.is_some() {
                files.insert(name.clone(), record);
            }
        }
        let mut stacks = BTreeMap::new();
        for (folder, entry) in note.get("stacks").and_then(Value::as_object).into_iter().flatten() {
            let stack = entry.get("stack").and_then(Value::as_str).unwrap_or_default().to_owned();
            let name = entry.get("name").and_then(Value::as_str).map(str::to_owned);
            let id = entry.get("id").and_then(Value::as_str).map(str::to_owned);
            if let Some(name) = name {
                stacks.insert(folder.clone(), StackNote { stack, name, id });
            }
        }
        let order = note.get("order").and_then(Value::as_object).map(|order| Order {
            at: order.get("at").and_then(Value::as_i64).unwrap_or(0),
            gallery: order.get("gallery").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default(),
            stacks: order
                .get("stacks")
                .and_then(Value::as_object)
                .map(|stacks| {
                    stacks
                        .iter()
                        .map(|(id, docs)| {
                            (id.clone(), docs.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())
                        })
                        .collect()
                })
                .unwrap_or_default(),
            stacks_order: order
                .get("stacks_order")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        });
        Notes { files, stacks, order }
    }

    pub fn to_json(&self) -> Value {
        let files: Map<String, Value> = self
            .files
            .iter()
            .map(|(name, r)| {
                let mut entry = Map::new();
                if let Some(s) = r.stamp {
                    entry.insert("size".into(), s.size.into());
                    entry.insert("modified_ms".into(), s.modified.into());
                }
                if let Some(a) = &r.artwork {
                    entry.insert("artwork".into(), a.clone().into());
                }
                if let Some(v) = &r.revision {
                    entry.insert("revision".into(), v.clone().into());
                }
                if let Some(n) = &r.named {
                    entry.insert("named".into(), n.clone().into());
                }
                if let Some(d) = &r.digest {
                    entry.insert("digest".into(), (*d).into());
                }
                if let Some(id) = &r.sync_id {
                    entry.insert("sync_id".into(), id.clone().into());
                }
                if !r.ancestors.is_empty() {
                    entry.insert("ancestors".into(), json!(r.ancestors));
                }
                if r.identity_pending {
                    entry.insert("identity_pending".into(), true.into());
                }
                if r.deleted_locally {
                    entry.insert("deleted_locally".into(), true.into());
                }
                if r.video {
                    entry.insert("video".into(), true.into());
                }
                (name.clone(), Value::Object(entry))
            })
            .collect();
        let stacks: Map<String, Value> = self
            .stacks
            .iter()
            .map(|(folder, note)| (folder.clone(), json!({ "stack": note.stack, "name": note.name, "id": note.id })))
            .collect();
        json!({ "files": files, "stacks": stacks, "order": self.order.as_ref().map(Order::to_json) })
    }

    /// The folder a stack of the gallery (`id`) is kept in, if it is one this folder has.
    pub fn stack_folder(&self, id: &str) -> Option<String> {
        self.stacks.iter().find(|(_, note)| note.stack == id).map(|(folder, _)| folder.clone())
    }

    /// The folder the folder-id `id` is kept in, if one here has it.
    pub fn folder_of_id(&self, id: &str) -> Option<String> {
        self.stacks
            .iter()
            .find(|(_, note)| note.id.as_deref() == Some(id))
            .map(|(folder, _)| folder.clone())
    }


    /// A folder for a stack `name`d, that no stack's folder here has (`2`, `3`, … after it when
    /// the name is taken), and no file at the top is named.
    pub fn fresh_folder(&self, name: &str, listing: &[FolderFile]) -> String {
        let first = crate::folder_name_of(name);
        let taken = |folder: &str| {
            self.stacks.contains_key(folder)
                || listing.iter().any(|e| !e.name.contains('/') && e.name.eq_ignore_ascii_case(folder))
        };
        if !taken(&first) {
            return first;
        }
        (2u32..).map(|n| format!("{first} {n}")).find(|folder| !taken(folder)).unwrap_or(first)
    }

    /// The stack's folder `folder` renamed for its being named `name` otherwise now: from where it
    /// is to where it is to go, or none where it is as it should be (the name is the same as it
    /// was noted, or comes to the folder it is).
    pub fn rename_folder(&self, folder: &str, name: &str, listing: &[FolderFile]) -> Option<(String, String)> {
        let noted = self.stacks.get(folder)?;
        if noted.name == name || name.trim().is_empty() {
            return None;
        }
        let to = crate::folder_name_of(name);
        if to == folder {
            return None;
        }
        let taken = |at: &str| {
            self.stacks.contains_key(at)
                || listing.iter().any(|e| !e.name.contains('/') && e.name.eq_ignore_ascii_case(at))
        };
        let to = if taken(&to) { self.fresh_folder(name, listing) } else { to };
        (to != folder).then(|| (folder.to_owned(), to))
    }

    /// Whether a file named `name` is taken, in `listing` or here (names alike but for case are
    /// one, as most folders take them).
    pub fn taken(&self, listing: &[FolderFile], name: &str) -> bool {
        let same = |other: &str| other.eq_ignore_ascii_case(name);
        listing.iter().any(|e| same(&e.name)) || self.files.keys().any(|k| same(k))
    }

    /// Whether `entry` is as it last wrote or read it.
    pub fn unchanged(&self, entry: &FolderFile) -> bool {
        self.files.get(&entry.name).and_then(|r| r.stamp) == Some(Stamp::of(entry))
    }

    /// The file named `base` with `ext`, or with a number after it from 2 (`sep` between them), that
    /// no file there or here has.
    pub fn fresh_name(&self, listing: &[FolderFile], base: &str, sep: &str, ext: &str) -> String {
        let first = format!("{base}.{ext}");
        if !self.taken(listing, &first) {
            return first;
        }
        (2u32..).map(|n| format!("{base}{sep}{n}.{ext}")).find(|name| !self.taken(listing, name)).unwrap_or(first)
    }

    /// What a save of document `id` (now at `revision`, named `base` as a file, `ext` its file's
    /// extension) does in a folder listed as `listing`:
    /// - its file there as it was left: written over if the document changed since, renamed first
    ///   if the document was, else left as it is (nothing written: a sync app would carry the same
    ///   picture to every device again, newer by its time);
    /// - its file there written since (another device): left to be brought in, unless the document
    ///   changed here too, when it goes under a name of its own beside it;
    /// - its file gone (taken away, or renamed on another device): not put back, unless the
    ///   document changed here since, when it goes under a name of its own;
    /// - none yet: under a name of its own (named after it, unless a file there or noted has that).
    ///
    /// A file it lets go of is no document's from then on: never written over, and brought in if
    /// it changes.
    pub fn file_for(&mut self, listing: &[FolderFile], id: &str, base: &str, ext: &str, revision: &str) -> Plan {
        let fresh = |notes: &Notes| Plan::Write(notes.fresh_name(listing, base, "_", ext));
        let mine = self
            .files
            .iter()
            .find(|(_, r)| !r.video && r.artwork.as_deref() == Some(id))
            .map(|(n, r)| (n.clone(), r.clone()));
        let Some((mine, record)) = mine else { return fresh(self) };
        // nothing changed here since the two were the same
        let same_here = record.revision.as_deref() == Some(revision);
        // the name as a file's, its folder's out of it: the folder renamed (the stack was), the
        // name is the same all the same
        let bare = base.rsplit_once('/').map(|(_, n)| n).unwrap_or(base);
        match listing.iter().find(|e| e.name == mine) {
            Some(entry) if self.unchanged(entry) => {
                let renamed = match &record.named {
                    Some(named) => named.rsplit_once('/').map(|(_, n)| n).unwrap_or(named) != bare,
                    // (noted before names were)
                    None => !named_after(mine.rsplit_once('/').map(|(_, n)| n).unwrap_or(mine.as_str()), bare, "_", ext),
                };
                let old_folder = mine.rsplit_once('/').map(|(folder, _)| folder);
                let new_folder = base.rsplit_once('/').map(|(folder, _)| folder);
                if renamed || old_folder != new_folder {
                    let to = self.fresh_name(listing, base, "_", ext);
                    let was = record.named.clone().unwrap_or_else(|| base.to_owned());
                    if !to.eq_ignore_ascii_case(&mine) {
                        return Plan::Rename { from: mine, to, was };
                    }
                }
                if same_here { Plan::Nothing } else { Plan::Write(mine) }
            }
            _ => {
                // nothing changed here: written there since, it comes in over this one; gone, it
                // isn't put back (nor, kept as its, at the next save as it was)
                if same_here {
                    return Plan::Nothing;
                }
                if let Some(r) = self.files.get_mut(&mine) {
                    r.artwork = None;
                    r.revision = None;
                }
                fresh(self)
            }
        }
    }

    /// Files of a document's renamed in the folder as they were, by another device whose document
    /// was renamed (a sync app carries a rename across as one, its size and time kept), followed:
    /// the note of the file goes with it, and nothing comes in. Only where it can be told for sure:
    /// a file noted gone, and one file it never had there just as that one was.
    pub fn follow_renames(&mut self, listing: &[FolderFile], files: &[&FolderFile]) {
        let gone: Vec<String> = self
            .files
            .iter()
            .filter(|(name, r)| r.artwork.is_some() && !r.video && !listing.iter().any(|e| &e.name == *name))
            .map(|(name, _)| name.clone())
            .collect();
        let new: Vec<&FolderFile> = files.iter().copied().filter(|e| !self.files.contains_key(&e.name)).collect();
        for entry in &new {
            let stamp = Some(Stamp::of(entry));
            let was: Vec<String> =
                gone.iter().filter(|g| self.files.get(*g).is_some_and(|r| r.stamp == stamp)).cloned().collect();
            let newcomers = new.iter().filter(|e| Some(Stamp::of(e)) == stamp).count();
            if let ([was], 1) = (was.as_slice(), newcomers)
                && let Some(record) = self.files.remove(was)
            {
                self.files.insert(entry.name.clone(), record);
            }
        }
    }
}

/// Of `bytes`: 64 bits gathered up and flattened (FNV-1a, then splitmix64's last rounds), so the
/// same bytes come to the same, and the least difference to another.
pub fn digest_of(bytes: &[u8]) -> u64 {
    crate::mixed(bytes, 0x9E37_79B9_7F4A_7C15)
}

/// Whether the other device's record is the best match for the current file.
pub fn shared_from_other(ours: &Record, theirs: &Record, current: Option<Stamp>) -> bool {
    let newer = || match (ours.stamp, theirs.stamp) {
        (Some(o), Some(t)) if o.modified != t.modified => t.modified > o.modified,
        _ => theirs.digest.is_some() && ours.digest.is_none(),
    };
    match current {
        Some(stamp) if theirs.stamp == Some(stamp) && ours.stamp != Some(stamp) => true,
        Some(stamp) if ours.stamp == Some(stamp) => false,
        Some(_) if ours.digest.is_some() && ours.digest == theirs.digest => false,
        _ => newer(),
    }
}

/// What an entry of the notes (this device's, or the folder's shared file's) says of one file.
pub fn record_of(entry: &Value) -> Record {
    let number = |k: &str| entry.get(k).and_then(Value::as_i64);
    let text = |k: &str| entry.get(k).and_then(Value::as_str).map(str::to_owned);
    let stamp =
        (|| Some(Stamp { size: u64::try_from(number("size")?).ok()?, modified: number("modified_ms")? }))();
    let before = || {
        if let Some(n) = entry.get("artwork_changes").and_then(Value::as_u64) {
            return Some(n.to_string());
        }
        Some(format!("{}:{}", u64::try_from(number("artwork_size")?).ok()?, number("artwork_modified_ns")?))
    };
    Record {
        stamp,
        artwork: text("artwork"),
        revision: text("revision").or_else(before),
        named: text("named"),
        digest: entry.get("digest").and_then(Value::as_u64),
        sync_id: text("sync_id"),
        ancestors: entry.get("ancestors").and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        identity_pending: entry.get("identity_pending").and_then(Value::as_bool).unwrap_or(false),
        deleted_locally: entry.get("deleted_locally").and_then(Value::as_bool).unwrap_or(false),
        video: entry.get("video").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// What a device shares of a file it wrote or read, by the file's path in the folder: what it was
/// as it was written or read (its stamp, of what it holds), and by what document of whose gallery
/// it is. The devices merge these by the file's path — what both hold the same of, they agree on;
/// what they hold differently of, the one as the file is now is the one.
pub fn shared_of(records: &BTreeMap<String, Record>) -> Value {
    let files: Map<String, Value> = records
        .iter()
        .map(|(name, r)| {
            let mut entry = Map::new();
            if let Some(s) = r.stamp {
                entry.insert("size".into(), s.size.into());
                entry.insert("modified_ms".into(), s.modified.into());
            }
            if let Some(a) = &r.artwork {
                entry.insert("artwork".into(), a.clone().into());
            }
            if let Some(v) = &r.revision {
                entry.insert("revision".into(), v.clone().into());
            }
            if let Some(n) = &r.named {
                entry.insert("named".into(), n.clone().into());
            }
            if let Some(d) = &r.digest {
                entry.insert("digest".into(), (*d).into());
            }
            if let Some(id) = &r.sync_id {
                entry.insert("sync_id".into(), id.clone().into());
            }
            if !r.ancestors.is_empty() {
                entry.insert("ancestors".into(), json!(r.ancestors));
            }
            if r.video {
                entry.insert("video".into(), true.into());
            }
            (name.clone(), Value::Object(entry))
        })
        .collect();
    Value::Object(files)
}

/// Whether `file` is named `base` with `ext`, or with a number after it (`sep` between).
fn named_after(file: &str, base: &str, sep: &str, ext: &str) -> bool {
    let Some(stem) = file.strip_suffix(&format!(".{ext}")) else { return false };
    stem == base
        || stem
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix(sep))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64, modified: i64) -> FolderFile {
        FolderFile { name: name.to_owned(), size, modified, folder: false }
    }

    fn mine(name: &str, stamp: (u64, i64), revision: &str, named: &str) -> (String, Record) {
        let record = Record {
            stamp: Some(Stamp { size: stamp.0, modified: stamp.1 }),
            artwork: Some("a1".into()),
            revision: Some(revision.into()),
            named: Some(named.into()),
            digest: None,
            sync_id: None,
            ancestors: Vec::new(),
            identity_pending: false,
            deleted_locally: false,
            video: false,
        };
        (name.to_owned(), record)
    }

    #[test]
    fn notes_read_leniently_and_the_app_s_own_from_before_read_the_same() {
        let before = json!({ "location": "/x", "files": {
            "Cat.procraft": { "size": 10, "modified_ms": 5, "artwork": "a1", "artwork_changes": 3, "named": "Cat", "digest": 7 },
            "Dog.procraft": { "size": 7, "modified_ms": 6, "artwork": "a2", "artwork_size": 99, "artwork_modified_ns": 123 },
            "Cat time-lapse.mp4": { "size": 1, "modified_ms": 2, "video": true },
            "junk": { "size": "big" },
            "half": { "artwork": "a3", "size": -1 },
        }});
        let notes = Notes::read(&before);
        assert_eq!(notes.files["Cat.procraft"].revision.as_deref(), Some("3"));
        assert_eq!(notes.files["Cat.procraft"].digest, Some(7));
        assert_eq!(notes.files["Dog.procraft"].revision.as_deref(), Some("99:123"));
        assert!(notes.files["Cat time-lapse.mp4"].video);
        assert!(!notes.files.contains_key("junk"));
        assert_eq!(notes.files["half"].stamp, None);
        // written and read again, the same
        assert_eq!(Notes::read(&notes.to_json()), notes);
        assert_eq!(Notes::read(&Value::Null), Notes::default());
        assert_eq!(Notes::read(&json!("nonsense")), Notes::default());
    }

    #[test]
    fn a_save_writes_renames_or_leaves_the_file_as_what_changed_where_says() {
        let listing = [file("Cat.procraft", 10, 5), file("Other.procraft", 3, 3)];
        let notes = |entries: Vec<(String, Record)>| Notes { files: entries.into_iter().collect(), ..Notes::default() };
        // new: named after it, never over a file there
        let mut n = Notes::default();
        assert_eq!(n.file_for(&listing, "a1", "Bird", "procraft", "1"), Plan::Write("Bird.procraft".into()));
        assert_eq!(n.file_for(&listing, "a1", "Other", "procraft", "1"), Plan::Write("Other_2.procraft".into()));
        // as it was left, the same here: nothing; changed here: over it
        let mut n = notes(vec![mine("Cat.procraft", (10, 5), "4", "Cat")]);
        assert_eq!(n.file_for(&listing, "a1", "Cat", "procraft", "4"), Plan::Nothing);
        assert_eq!(n.file_for(&listing, "a1", "Cat", "procraft", "5"), Plan::Write("Cat.procraft".into()));
        // renamed here: the file renamed
        let plan = n.file_for(&listing, "a1", "Lion", "procraft", "4");
        assert_eq!(plan, Plan::Rename { from: "Cat.procraft".into(), to: "Lion.procraft".into(), was: "Cat".into() });
        assert_eq!(
            n.file_for(&listing, "a1", "Stack/Cat", "procraft", "4"),
            Plan::Rename { from: "Cat.procraft".into(), to: "Stack/Cat.procraft".into(), was: "Cat".into() }
        );
        let stacked = [file("Stack/Cat.procraft", 10, 5), file("Cat.procraft", 3, 3)];
        let mut n = notes(vec![mine("Stack/Cat.procraft", (10, 5), "4", "Cat")]);
        assert_eq!(
            n.file_for(&stacked, "a1", "Cat", "procraft", "4"),
            Plan::Rename { from: "Stack/Cat.procraft".into(), to: "Cat_2.procraft".into(), was: "Cat".into() }
        );
        // written there since (another device): left to come in, unless changed here too
        let mut n = notes(vec![mine("Cat.procraft", (10, 1), "4", "Cat")]);
        assert_eq!(n.file_for(&listing, "a1", "Cat", "procraft", "4"), Plan::Nothing);
        assert_eq!(n.file_for(&listing, "a1", "Cat", "procraft", "5"), Plan::Write("Cat_2.procraft".into()));
        assert_eq!(n.files["Cat.procraft"].artwork, None, "let go of: no document's now");
        // gone from there: not put back unless changed here
        let mut n = notes(vec![mine("Gone.procraft", (1, 1), "4", "Gone")]);
        assert_eq!(n.file_for(&listing, "a1", "Gone", "procraft", "4"), Plan::Nothing);
        assert_eq!(n.file_for(&listing, "a1", "Gone", "procraft", "5"), Plan::Write("Gone_2.procraft".into()));
    }

    #[test]
    fn a_stack_s_folder_is_made_fresh_and_renamed_with_the_stack() {
        let listing = [file("Cat.procraft", 10, 5)];
        let mut n = Notes::default();
        // a folder for a stack named Sketched, none taken
        assert_eq!(n.fresh_folder("Sketched", &listing), "Sketched");
        n.stacks
        .insert("Sketched".into(), StackNote { stack: "s1".into(), name: "Sketched".into(), id: Some("i1".into()) });
        // its name taken: a number after it; a name that reaches out, made one's own
        assert_eq!(n.fresh_folder("Sketched", &listing), "Sketched 2");
        assert_eq!(n.fresh_folder("a/b", &listing), "a b");
        assert_eq!(n.fresh_folder("  ", &listing), "Stack");
        // the stack named otherwise: the folder to follow it, its note's name not yet so
        assert_eq!(n.rename_folder("Sketched", "Sketched", &listing), None);
        assert_eq!(n.rename_folder("Sketched", "Drafts", &listing), Some(("Sketched".into(), "Drafts".into())));
        // a name another stack's folder has: a fresh one
        n.stacks.insert("Drafts".into(), StackNote { stack: "s2".into(), name: "Drafts".into(), id: None });
        assert_eq!(n.rename_folder("Sketched", "Drafts", &listing), Some(("Sketched".into(), "Drafts 2".into())));
        // no such stack's folder
        assert_eq!(n.rename_folder("Gone", "Drafts", &listing), None);
        // read and written, the stacks' notes and the order with them
        n.order = Some(Order { gallery: vec!["Cat".into()], ..Order::default() });
        assert_eq!(Notes::read(&n.to_json()), n);
    }

    #[test]
    fn what_a_device_shares_of_a_file_reads_and_writes_the_same() {
        let entry = json!({ "size": 10, "modified_ms": 5, "artwork": "a1", "revision": "4", "named": "Cat", "digest": 7 });
        let record = record_of(&entry);
        assert_eq!(record.stamp, Some(Stamp { size: 10, modified: 5 }));
        assert_eq!(record.digest, Some(7));
        // written out for the folder's file, and read again, the same
        let shared = shared_of(&[("Cat.procraft".into(), record.clone())].into_iter().collect());
        assert_eq!(record_of(&shared["Cat.procraft"]), record);
        // a device's own artwork id isn't what the devices share of it (ids don't cross)
        let own = json!({ "size": 10, "modified_ms": 5, "artwork": "a1" });
        let record = record_of(&own);
        assert_eq!(record.artwork.as_deref(), Some("a1"), "its own, as the notes keep it");
    }

    #[test]
    fn shared_records_prefer_the_current_file_then_the_newer_stamp() {
        let (_, older) = mine("Cat.procraft", (10, 5), "1", "Cat");
        let (_, newer) = mine("Cat.procraft", (12, 9), "2", "Cat");
        assert!(shared_from_other(&older, &newer, None));
        assert!(!shared_from_other(&newer, &older, None));
        assert!(shared_from_other(&newer, &older, older.stamp));
        assert!(!shared_from_other(&older, &newer, older.stamp));
    }

    #[test]
    fn a_stack_s_folder_id_is_kept_with_it_and_read_leniently() {
        let before = json!({ "stacks": {
            "Sketched": { "stack": "s1", "name": "Sketched", "id": "0197f1a2-3b4c-7d5e-8f90-1a2b3c4d5e6f" },
            "Old": { "stack": "s2", "name": "Old" },
            "New": { "name": "New", "id": "abc" },
        }});
        let notes = Notes::read(&before);
        assert_eq!(notes.stacks["Sketched"].id.as_deref(), Some("0197f1a2-3b4c-7d5e-8f90-1a2b3c4d5e6f"));
        assert_eq!(notes.stacks["Old"].id, None, "noted before ids were");
        assert_eq!(notes.stacks["New"].stack, "", "another device's, not this gallery's yet");
        // written and read again, the same
        assert_eq!(Notes::read(&notes.to_json()), notes);
    }

    #[test]
    fn a_file_renamed_there_as_it_was_is_followed_only_when_it_is_sure() {
        let (old, _) = mine("Cat.procraft", (10, 5), "4", "Cat");
        let start = || Notes { files: [mine(&old, (10, 5), "4", "Cat")].into_iter().collect(), ..Notes::default() };
        let renamed = [file("Lion.procraft", 10, 5)];
        let mut n = start();
        n.follow_renames(&renamed, &renamed.iter().collect::<Vec<_>>());
        assert!(n.files.contains_key("Lion.procraft") && !n.files.contains_key("Cat.procraft"));
        // two just like it: no telling which
        let two = [file("Lion.procraft", 10, 5), file("Tiger.procraft", 10, 5)];
        let mut n = start();
        n.follow_renames(&two, &two.iter().collect::<Vec<_>>());
        assert!(n.files.contains_key("Cat.procraft"));
    }
}
