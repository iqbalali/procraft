//! A plugin reaching an app's documents: listed, written out into its folders or handed over, and
//! files brought in as documents, through a fake app of documents in memory.

use std::path::PathBuf;
use std::sync::Mutex;

use super::*;
use crate::app::Storage;
use crate::folders::{Grants, PlainFolderAccess};

struct Files;

impl Storage for Files {}

/// A document of the fake app: its id, name, what it holds, and whether it is open.
#[derive(Clone)]
struct Doc {
    id: String,
    name: String,
    bytes: Vec<u8>,
    open: bool,
    stack: Option<String>,
}

/// An app whose documents are bytes, named, in order; written out as `DOC:<name>:<bytes>`.
#[derive(Default)]
struct Fake {
    docs: Mutex<Vec<Doc>>,
    busy: Mutex<bool>,
    stacks: Mutex<Vec<StackEntry>>,
}

impl Fake {
    fn with(docs: &[(&str, &str, &str)]) -> Fake {
        let docs = docs
            .iter()
            .map(|(id, name, bytes)| Doc {
                id: (*id).into(),
                name: (*name).into(),
                bytes: bytes.as_bytes().to_vec(),
                open: false,
                stack: None,
            })
            .collect();
        Fake { docs: Mutex::new(docs), busy: Mutex::new(false), stacks: Mutex::new(Vec::new()) }
    }

    fn entry(d: &Doc) -> DocumentEntry {
        DocumentEntry {
            document: d.id.clone(),
            name: d.name.clone(),
            file_name: d.name.replace(' ', "_"),
            extension: "doc".into(),
            revision: format!("{}", d.bytes.len() * 7 + d.bytes.first().copied().unwrap_or(0) as usize),
            open: d.open,
            stack: d.stack.clone(),
            modified_ms: 0,
        }
    }

    fn names(&self) -> Vec<String> {
        self.docs.lock().unwrap().iter().map(|d| d.name.clone()).collect()
    }
}

impl DocumentAccess for Fake {
    fn list(&self) -> Result<Vec<DocumentEntry>, DocumentError> {
        Ok(self.docs.lock().unwrap().iter().map(Fake::entry).collect())
    }

    fn export(&self, document: Option<&str>, format: &str, to: &Path) -> Result<Exported, DocumentError> {
        assert_eq!(format, "document");
        if *self.busy.lock().unwrap() {
            return Err(DocumentError::Busy("a stroke is under way".into()));
        }
        let docs = self.docs.lock().unwrap();
        let doc = match document {
            Some(id) => docs.iter().find(|d| d.id == id),
            None => docs.iter().find(|d| d.open),
        };
        let doc = doc.ok_or_else(|| DocumentError::NotFound("no such document".into()))?;
        let mut bytes = format!("DOC:{}:", doc.name).into_bytes();
        bytes.extend_from_slice(&doc.bytes);
        std::fs::write(to, bytes).map_err(|e| DocumentError::Failed(e.to_string()))?;
        Ok(Exported { revision: Fake::entry(doc).revision, extension: "doc".into() })
    }

    fn import(
        &self,
        from: &Path,
        file: &str,
        placing: Placing<'_>,
        naming: Naming<'_>,
    ) -> Result<DocumentEntry, DocumentError> {
        if !file.ends_with(".doc") {
            return Err(DocumentError::Unsupported(format!("{file} is no document")));
        }
        let read = std::fs::read(from).map_err(|e| DocumentError::Failed(e.to_string()))?;
        let text = String::from_utf8(read).map_err(|_| DocumentError::Failed("damaged".into()))?;
        let rest = text.strip_prefix("DOC:").ok_or_else(|| DocumentError::Failed("damaged".into()))?;
        let (came, bytes) = rest.split_once(':').ok_or_else(|| DocumentError::Failed("damaged".into()))?;
        let name = match naming {
            Naming::AsItCame => came.to_owned(),
            Naming::Named(name) => name.to_owned(),
            Naming::Suffixed(suffix) => format!("{came} ({suffix})"),
        };
        let mut docs = self.docs.lock().unwrap();
        let id = format!("d{}", docs.len() + 100);
        let mut doc = Doc { id, name, bytes: bytes.as_bytes().to_vec(), open: false, stack: None };
        match placing {
            Placing::New => docs.push(doc.clone()),
            Placing::Beside(other) => {
                let at = docs.iter().position(|d| d.id == other).ok_or(DocumentError::NotFound(other.into()))?;
                doc.stack.clone_from(&docs[at].stack);
                docs.insert(at + 1, doc.clone());
            }
            Placing::Replace(other) => {
                let at = docs.iter().position(|d| d.id == other).ok_or(DocumentError::NotFound(other.into()))?;
                if docs[at].open {
                    return Err(DocumentError::Busy("it is open".into()));
                }
                doc.stack.clone_from(&docs[at].stack);
                docs[at] = doc.clone();
            }
        }
        Ok(Fake::entry(&doc))
    }

    fn reorder(&self, document: &str, stack: Option<&str>, at: i64) -> Result<(), DocumentError> {
        let mut docs = self.docs.lock().unwrap();
        let now = docs.iter().position(|d| d.id == document).ok_or(DocumentError::NotFound(document.into()))?;
        match stack {
            // (`` (empty): out of the stack)
            Some("") => docs[now].stack = None,
            Some(stack) => {
                if !docs.iter().any(|d| d.stack.as_deref() == Some(stack)) {
                    return Err(DocumentError::NotFound(format!("no stack `{stack}`")));
                }
                docs[now].stack = Some(stack.to_owned());
            }
            None => {}
        }
        let doc = docs.remove(now);
        let at = at.clamp(0, docs.len() as i64) as usize;
        docs.insert(at, doc);
        Ok(())
    }

    fn stacks(&self) -> Result<Vec<StackEntry>, DocumentError> {
        Ok(self.stacks.lock().unwrap().clone())
    }

    fn make_stack(&self, documents: &[&str], name: Option<&str>, at: Option<i64>) -> Result<StackEntry, DocumentError> {
        let mut docs = self.docs.lock().unwrap();
        let mut stacks = self.stacks.lock().unwrap();
        for id in documents {
            if !docs.iter().any(|d| &d.id == id) {
                return Err(DocumentError::NotFound(format!("no document `{id}`")));
            }
        }
        let entry = StackEntry { stack: format!("s{}", stacks.len() + 1), name: name.unwrap_or("Stack").to_owned() };
        for d in docs.iter_mut() {
            if documents.contains(&d.id.as_str()) {
                d.stack = Some(entry.stack.clone());
            }
        }
        let at = at.unwrap_or(stacks.len() as i64).clamp(0, stacks.len() as i64) as usize;
        stacks.insert(at, entry.clone());
        Ok(entry)
    }

    fn rename_stack(&self, stack: &str, name: &str) -> Result<(), DocumentError> {
        let mut stacks = self.stacks.lock().unwrap();
        let one = stacks
            .iter_mut()
            .find(|s| s.stack == stack)
            .ok_or_else(|| DocumentError::NotFound(format!("no stack `{stack}`")))?;
        one.name = name.to_owned();
        Ok(())
    }

    fn rename(&self, document: &str, name: &str) -> Result<(), DocumentError> {
        let mut docs = self.docs.lock().unwrap();
        let doc = docs
            .iter_mut()
            .find(|d| d.id == document)
            .ok_or_else(|| DocumentError::NotFound(format!("no artwork `{document}`")))?;
        if doc.open {
            return Err(DocumentError::Busy("it is open".into()));
        }
        if !name.trim().is_empty() {
            doc.name = name.trim().to_owned();
        }
        Ok(())
    }
}

/// An app with nothing but the trait's own methods: the stacks answer `unsupported`.
struct Bare;

impl DocumentAccess for Bare {
    fn list(&self) -> Result<Vec<DocumentEntry>, DocumentError> {
        Ok(Vec::new())
    }

    fn export(&self, _: Option<&str>, _: &str, _: &Path) -> Result<Exported, DocumentError> {
        Err(DocumentError::Unsupported("no".into()))
    }

    fn import(&self, _: &Path, _: &str, _: Placing<'_>, _: Naming<'_>) -> Result<DocumentEntry, DocumentError> {
        Err(DocumentError::Unsupported("no".into()))
    }

    fn reorder(&self, _: &str, _: Option<&str>, _: i64) -> Result<(), DocumentError> {
        Ok(())
    }
}

/// The documents, the first written on (saved, and shut again) between one look at them and the next.
struct WrittenOn(Fake);

impl DocumentAccess for WrittenOn {
    fn list(&self) -> Result<Vec<DocumentEntry>, DocumentError> {
        let listed = self.0.list();
        self.0.docs.lock().unwrap()[0].bytes.push(b'!');
        listed
    }

    fn export(&self, document: Option<&str>, format: &str, to: &Path) -> Result<Exported, DocumentError> {
        self.0.export(document, format, to)
    }

    fn import(
        &self,
        from: &Path,
        file: &str,
        to: Placing<'_>,
        naming: Naming<'_>,
    ) -> Result<DocumentEntry, DocumentError> {
        self.0.import(from, file, to, naming)
    }

    fn reorder(&self, document: &str, stack: Option<&str>, at: i64) -> Result<(), DocumentError> {
        self.0.reorder(document, stack, at)
    }
}

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("craft-documents-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A plugin's folders: its own `data/`, and one granted folder (`f1`).
struct Folders {
    store: PathBuf,
    folder: PathBuf,
    grants: Grants,
}

impl Folders {
    fn new(name: &str) -> Folders {
        let (store, folder) = (dir(&format!("{name}-store")), dir(&format!("{name}-folder")));
        let mut grants = Grants::default();
        assert_eq!(grants.grant(&folder.to_string_lossy(), "Sync").as_deref(), Some("f1"));
        Folders { store, folder, grants }
    }

    fn data(&self) -> PathBuf {
        self.store.join("data")
    }

    fn scratch(&self) -> PathBuf {
        self.store.join("scratch")
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.store);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

macro_rules! at {
    ($f:expr, $data:ident, $scratch:ident) => {
        FolderCall {
            grants: &$f.grants,
            access: Some(&PlainFolderAccess),
            scratch: &$scratch,
            data: Some($data.as_path()),
            storage: &Files,
        }
    };
}

#[test]
fn documents_are_listed_as_the_gallery_has_them_one_or_all() {
    let app = Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof")]);
    let f = Folders::new("list");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    let all = call("gallery.list", &json!({}), Some(&app), &at).unwrap();
    assert_eq!(all.as_array().map(Vec::len), Some(2));
    assert_eq!(
        all[1],
        json!({ "document": "a2", "name": "Dog", "file_name": "Dog", "extension": "doc",
                "revision": "147", "open": false, "stack": null, "modified": 0 })
    );
    let one = call("gallery.list", &json!({ "document": "a1" }), Some(&app), &at).unwrap();
    assert_eq!(one.as_array().map(|a| a[0]["name"].clone()), Some(json!("Cat")));
    assert_eq!(call("gallery.list", &json!({ "document": "zz" }), Some(&app), &at), Ok(json!([])));
    assert_eq!(
        call("gallery.list", &json!({ "document": 3 }), Some(&app), &at).map_err(|e| e.code),
        Err("bad_arguments")
    );
    // an app with no documents to reach
    assert_eq!(call("gallery.list", &json!({}), None, &at).map_err(|e| e.code), Err("unsupported"));
}

#[test]
fn a_document_is_written_into_a_granted_folder_or_its_own_or_handed_over() {
    let app = Fake::with(&[("a1", "Cat", "meow")]);
    let f = Folders::new("export");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    // straight into the folder, never through the plugin
    let args = json!({ "document": "a1", "to": { "folder": "f1", "path": "Cat.doc" } });
    let written = call("document.export", &args, Some(&app), &at).unwrap();
    assert_eq!(written["name"], "Cat.doc");
    assert_eq!((written["revision"].as_str(), written["extension"].as_str()), (Some("137"), Some("doc")));
    assert_eq!(written["size"], 12);
    assert_eq!(std::fs::read(f.folder.join("Cat.doc")).unwrap(), b"DOC:Cat:meow");
    // into its own folder
    let args = json!({ "document": "a1", "to": { "path": "out/Cat.doc" } });
    assert_eq!(call("document.export", &args, Some(&app), &at).unwrap()["size"], 12);
    assert_eq!(std::fs::read(data.join("out").join("Cat.doc")).unwrap(), b"DOC:Cat:meow");
    // handed over
    let handed = call("document.export", &json!({ "document": "a1" }), Some(&app), &at).unwrap();
    assert_eq!(handed["data"].as_str().and_then(crate::text::base64_decode), Some(b"DOC:Cat:meow".to_vec()));
    // none open, none such, a format it doesn't write, busy
    assert_eq!(call("document.export", &json!({}), Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let none = json!({ "document": "zz" });
    assert_eq!(call("document.export", &none, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let png = json!({ "document": "a1", "format": "png" });
    assert_eq!(call("document.export", &png, Some(&app), &at).map_err(|e| e.code), Err("unsupported"));
    *app.busy.lock().unwrap() = true;
    let busy = call(
        "document.export",
        &json!({ "document": "a1", "to": { "folder": "f1", "path": "B.doc" } }),
        Some(&app),
        &at,
    );
    assert_eq!(busy.map_err(|e| e.code), Err("busy"));
    assert!(!f.folder.join("B.doc").exists(), "nothing written while busy");
    // nothing out of a folder
    let out = json!({ "document": "a1", "to": { "folder": "f1", "path": "../Cat.doc" } });
    assert_eq!(call("document.export", &out, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    assert!(std::fs::read_dir(&scratch).map(|d| d.count()).unwrap_or(0) == 0, "no file left on its way");
}

#[test]
fn a_document_written_on_as_the_file_is_read_is_not_replaced() {
    let app = WrittenOn(Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof")]));
    let f = Folders::new("written-on");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    std::fs::write(f.folder.join("Cat.doc"), b"DOC:Cat:purr").unwrap();
    let import = |to: &str, id: &str| {
        let mut args = json!({ "folder": "f1", "path": "Cat.doc" });
        args[to] = json!(id);
        call("gallery.import", &args, Some(&app), &at).map(|_| ()).map_err(|e| e.code)
    };
    assert_eq!(import("replace", "a1"), Err("busy"));
    assert_eq!(app.0.names(), ["Cat", "Dog"]);
    assert_eq!(std::fs::read_dir(&scratch).map(|d| d.count()).unwrap_or(0), 0, "no file left on its way");
    // beside it, or in the place of one nothing was done to, it comes in
    assert_eq!((import("beside", "a1"), import("replace", "a2")), (Ok(()), Ok(())));
}

#[test]
fn a_file_comes_in_as_a_new_document_beside_another_or_in_its_place() {
    let app = Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof")]);
    let f = Folders::new("import");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    std::fs::write(f.folder.join("Bird.doc"), b"DOC:Bird:tweet").unwrap();
    std::fs::write(f.folder.join("Cat.doc"), b"DOC:Cat:purr").unwrap();
    // new, from the folder
    let new = call("gallery.import", &json!({ "folder": "f1", "path": "Bird.doc" }), Some(&app), &at).unwrap();
    assert_eq!((new["name"].as_str(), new["file_name"].as_str()), (Some("Bird"), Some("Bird")));
    assert!(new["document"].as_str().is_some() && new["revision"].as_str().is_some());
    // beside another, named after it came with a suffix
    let args = json!({ "folder": "f1", "path": "Cat.doc", "beside": "a1", "suffix": "from folder" });
    let copy = call("gallery.import", &args, Some(&app), &at).unwrap();
    assert_eq!(copy["name"], "Cat (from folder)");
    // in another's place
    let args = json!({ "folder": "f1", "path": "Cat.doc", "replace": "a1" });
    call("gallery.import", &args, Some(&app), &at).unwrap();
    assert_eq!(app.names(), ["Cat", "Cat (from folder)", "Dog", "Bird"]);
    assert_eq!(app.docs.lock().unwrap()[0].bytes, b"purr");
    // handed over, named
    let handed = json!({ "data": crate::text::base64_encode(b"DOC:Fish:blub"), "file": "x.doc", "name": "Goldfish" });
    assert_eq!(call("gallery.import", &handed, Some(&app), &at).unwrap()["name"], "Goldfish");
    // from its own folder
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("Ant.doc"), b"DOC:Ant:tick").unwrap();
    assert_eq!(call("gallery.import", &json!({ "path": "Ant.doc" }), Some(&app), &at).unwrap()["name"], "Ant");
    // open: not in its place
    app.docs.lock().unwrap()[2].open = true;
    let open = json!({ "folder": "f1", "path": "Cat.doc", "replace": "a2" });
    assert_eq!(call("gallery.import", &open, Some(&app), &at).map_err(|e| e.code), Err("busy"));
    // what isn't a document, isn't there, or asks two things
    std::fs::write(f.folder.join("clip.mp4"), b"video").unwrap();
    let video = json!({ "folder": "f1", "path": "clip.mp4" });
    assert_eq!(call("gallery.import", &video, Some(&app), &at).map_err(|e| e.code), Err("unsupported"));
    let none = json!({ "folder": "f1", "path": "None.doc" });
    assert_eq!(call("gallery.import", &none, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let both = json!({ "folder": "f1", "path": "Cat.doc", "replace": "a1", "beside": "a2" });
    assert_eq!(call("gallery.import", &both, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let unnamed = json!({ "data": crate::text::base64_encode(b"DOC:A:b") });
    assert_eq!(call("gallery.import", &unnamed, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    assert!(std::fs::read_dir(&scratch).map(|d| d.count()).unwrap_or(0) == 0, "no file left on its way");
    // nothing in the folder was taken away
    let mut left: Vec<String> =
        std::fs::read_dir(&f.folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["Bird.doc", "Cat.doc", "clip.mp4"]);
}

#[test]
fn a_document_is_named_and_left_again() {
    let app = Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof")]);
    let f = Folders::new("rename");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    call("gallery.rename", &json!({ "document": "a1", "name": "Tabby" }), Some(&app), &at).unwrap();
    assert_eq!(call("gallery.list", &json!({}), Some(&app), &at).unwrap()[0]["name"], "Tabby");
    // named what it already is, and an empty name: quiet nothings, the name kept
    call("gallery.rename", &json!({ "document": "a1", "name": "Tabby" }), Some(&app), &at).unwrap();
    call("gallery.rename", &json!({ "document": "a1", "name": "  " }), Some(&app), &at).unwrap();
    assert_eq!(call("gallery.list", &json!({}), Some(&app), &at).unwrap()[0]["name"], "Tabby");
    // what isn't so: no such document, one open, the arguments not as asked, an app that can't
    let none = json!({ "document": "zz", "name": "X" });
    assert_eq!(call("gallery.rename", &none, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let no_name = json!({ "document": "a1" });
    assert_eq!(call("gallery.rename", &no_name, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let no_document = json!({ "name": "X" });
    assert_eq!(call("gallery.rename", &no_document, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let open = {
        app.docs.lock().unwrap()[1].open = true;
        json!({ "document": "a2", "name": "Hound" })
    };
    assert_eq!(call("gallery.rename", &open, Some(&app), &at).map_err(|e| e.code), Err("busy"));
    let bare = Bare;
    assert_eq!(
        call("gallery.rename", &json!({ "document": "a1", "name": "X" }), Some(&bare), &at).map_err(|e| e.code),
        Err("unsupported")
    );
    assert_eq!(call("gallery.rename", &json!({}), None, &at).map_err(|e| e.code), Err("unsupported"));
}

#[test]
fn a_document_is_moved_in_the_gallery_or_into_a_stack() {
    let app = Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof"), ("a3", "Bird", "tweet")]);
    let f = Folders::new("move");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    // to the end, by its place there
    call("gallery.move", &json!({ "document": "a1", "at": 2 }), Some(&app), &at).unwrap();
    assert_eq!(app.names(), ["Dog", "Bird", "Cat"]);
    // counted from where it was: a1 (last) to the front
    call("gallery.move", &json!({ "document": "a1", "at": 0 }), Some(&app), &at).unwrap();
    assert_eq!(app.names(), ["Cat", "Dog", "Bird"]);
    // past either end is kept within the order
    call("gallery.move", &json!({ "document": "a2", "at": 99 }), Some(&app), &at).unwrap();
    assert_eq!(app.names(), ["Cat", "Bird", "Dog"]);
    // no such document, or the place missing
    let none = json!({ "document": "zz", "at": 0 });
    assert_eq!(call("gallery.move", &none, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let missing = json!({ "document": "a1" });
    assert_eq!(call("gallery.move", &missing, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
}

#[test]
fn a_stack_is_made_named_listed_and_left_again() {
    let app = Fake::with(&[("a1", "Cat", "meow"), ("a2", "Dog", "woof"), ("a3", "Bird", "tweet")]);
    let f = Folders::new("stack");
    let (data, scratch) = (f.data(), f.scratch());
    let at = at!(f, data, scratch);
    // made of two, named
    let made =
        call("gallery.stack", &json!({ "documents": ["a1", "a2"], "name": "Sketched" }), Some(&app), &at).unwrap();
    assert_eq!(made, json!({ "stack": "s1", "name": "Sketched" }));
    // listed, and its documents in it
    assert_eq!(
        call("gallery.stacks", &json!({}), Some(&app), &at).unwrap(),
        json!([{ "stack": "s1", "name": "Sketched" }])
    );
    let listed = call("gallery.list", &json!({}), Some(&app), &at).unwrap();
    assert_eq!(listed[0]["stack"], "s1");
    assert_eq!(listed[1]["stack"], "s1");
    assert_eq!(listed[2]["stack"], Value::Null);
    // out of it again, and back in at its end
    call("gallery.move", &json!({ "document": "a1", "at": 0, "stack": "" }), Some(&app), &at).unwrap();
    assert_eq!(call("gallery.list", &json!({ "document": "a1" }), Some(&app), &at).unwrap()[0]["stack"], Value::Null);
    call("gallery.move", &json!({ "document": "a1", "at": 9, "stack": "s1" }), Some(&app), &at).unwrap();
    assert_eq!(call("gallery.list", &json!({ "document": "a1" }), Some(&app), &at).unwrap()[0]["stack"], "s1");
    // named again
    call("gallery.rename_stack", &json!({ "stack": "s1", "name": "Drafts" }), Some(&app), &at).unwrap();
    assert_eq!(call("gallery.stacks", &json!({}), Some(&app), &at).unwrap()[0]["name"], "Drafts");
    // at the front of the stacks' order
    call("gallery.stack", &json!({ "documents": ["a3"], "at": 0 }), Some(&app), &at).unwrap();
    let stacks = call("gallery.stacks", &json!({}), Some(&app), &at).unwrap();
    assert_eq!((stacks[0]["stack"].as_str(), stacks[1]["name"].as_str()), (Some("s2"), Some("Drafts")));
    // what isn't so: no such document or stack, none to hold, the arguments not as asked
    let none = json!({ "documents": ["zz"] });
    assert_eq!(call("gallery.stack", &none, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let empty = json!({ "documents": [] });
    assert_eq!(call("gallery.stack", &empty, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let missing = json!({ "name": "X" });
    assert_eq!(call("gallery.stack", &missing, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let bad = json!({ "documents": ["a1", 3] });
    assert_eq!(call("gallery.stack", &bad, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    let no_stack = json!({ "stack": "s9", "name": "X" });
    assert_eq!(call("gallery.rename_stack", &no_stack, Some(&app), &at).map_err(|e| e.code), Err("not_found"));
    let no_name = json!({ "stack": "s1" });
    assert_eq!(call("gallery.rename_stack", &no_name, Some(&app), &at).map_err(|e| e.code), Err("bad_arguments"));
    // an app with nothing but the trait's own methods: the stacks are unsupported
    let bare = Bare;
    assert_eq!(
        call("gallery.stack", &json!({ "documents": ["a1"] }), Some(&bare), &at).map_err(|e| e.code),
        Err("unsupported")
    );
    assert_eq!(call("gallery.stacks", &json!({}), Some(&bare), &at).map_err(|e| e.code), Err("unsupported"));
    assert_eq!(
        call("gallery.rename_stack", &json!({ "stack": "s1", "name": "X" }), Some(&bare), &at).map_err(|e| e.code),
        Err("unsupported")
    );
}
