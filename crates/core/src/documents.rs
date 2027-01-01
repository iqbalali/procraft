//! The artworks as version 2 plugins reach them (`gallery.list`, `document.export`,
//! `gallery.import`: the shared host's `documents`): each listed with what it holds as text (its
//! revision), written out as Share writes its package, and packages brought in as the gallery's
//! Import brings them, new, beside one, or in one's place.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_plugin_host::documents::{
    DocumentAccess, DocumentEntry, DocumentError, Exported, Naming, Placing, StackEntry,
};

use crate::CanvasSession;
use crate::folders::{self, BROUGHT_EXTENSIONS, PACKAGE_EXTENSION, artwork_name, folder_name, revision_of};
use crate::gallery::{ArtworkStore, GalleryEntry};

/// The artworks, as plugin calls reach them: the gallery the app shows (`folders` knows where it
/// is), and the artwork open (a plugin's "the one open").
pub(crate) struct AppDocuments<'a> {
    pub(crate) folders: &'a folders::Folders,
    pub(crate) open: Option<Arc<CanvasSession>>,
}

/// When the file at `path` was last changed, milliseconds since 1970.
fn modified_ms(path: &Path) -> i64 {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let since = modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok());
    since.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The artwork in `dir` (in stack `stack`, if it is in one) as a plugin is told it; none while it
/// has no file.
fn entry(dir: &Path, stack: Option<&Path>) -> Option<DocumentEntry> {
    let revision = revision_of(dir)?;
    let name = artwork_name(dir);
    Some(DocumentEntry {
        document: folder_name(dir),
        file_name: crate::project::export_file_name(name.clone(), true),
        name,
        extension: PACKAGE_EXTENSION.to_owned(),
        revision,
        open: folders::is_open(dir),
        stack: stack.map(folder_name),
        modified_ms: modified_ms(&dir.join("artwork.json")),
    })
}

/// Why nothing is brought in over an artwork a session has.
fn in_use() -> DocumentError {
    DocumentError::Busy("it is open".into())
}

impl AppDocuments<'_> {
    fn store(&self) -> Option<ArtworkStore> {
        self.folders.gallery().map(ArtworkStore::reading_keeping_empty)
    }

    /// The folder of the artwork `id`: in the gallery, or open.
    fn find(&self, id: &str) -> Option<PathBuf> {
        let root = self.folders.gallery();
        root.and_then(|root| folders::find_artwork(&root, id)).or_else(|| folders::open_dir_named(id))
    }
}

impl DocumentAccess for AppDocuments<'_> {
    fn list(&self) -> Result<Vec<DocumentEntry>, DocumentError> {
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        let mut listed = Vec::new();
        for shown in store.list(None) {
            match shown {
                GalleryEntry::Artwork { artwork } => listed.extend(entry(Path::new(&artwork.dir), None)),
                GalleryEntry::Stack { dir, artworks, .. } => {
                    let stack = Path::new(&dir);
                    listed.extend(artworks.iter().filter_map(|a| entry(Path::new(&a.dir), Some(stack))));
                }
            }
        }
        Ok(listed)
    }

    fn export(&self, document: Option<&str>, _format: &str, to: &Path) -> Result<Exported, DocumentError> {
        let dir = match document {
            Some(id) => self.find(id).ok_or_else(|| DocumentError::NotFound(format!("no artwork `{id}`")))?,
            None => {
                let open = self.open.as_ref().ok_or_else(|| DocumentError::NotFound("no artwork is open".into()))?;
                folders::dir_of(open)
                    .ok_or_else(|| DocumentError::NotFound("the artwork open isn't saved yet".into()))?
            }
        };
        // what it is as saved, before the package is made: one saved again meanwhile counts as
        // changed, so it is never taken for the package's
        let revision = revision_of(&dir).ok_or_else(|| DocumentError::NotFound("it isn't saved yet".into()))?;
        let session = folders::session_of(&dir);
        // (made from the artwork open, one that changed as it was read is tried again)
        let live = session.as_ref().is_some_and(|s| s.shows_canvas());
        match self.folders.maker().make(session, &dir, to) {
            Ok(true) => Ok(Exported { revision, extension: PACKAGE_EXTENSION.to_owned() }),
            Ok(false) => Err(DocumentError::Busy("something under way on it".into())),
            Err(e) if live => Err(DocumentError::Busy(e)),
            Err(e) => Err(DocumentError::Failed(e)),
        }
    }

    fn import(
        &self,
        from: &Path,
        file: &str,
        placing: Placing<'_>,
        naming: Naming<'_>,
    ) -> Result<DocumentEntry, DocumentError> {
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        let ext = Path::new(file).extension().map(|x| x.to_string_lossy().to_lowercase());
        if !ext.is_some_and(|x| BROUGHT_EXTENSIONS.contains(&x.as_str())) {
            return Err(DocumentError::Unsupported(format!("{file} isn't an artwork's file")));
        }
        let root = PathBuf::from(store.root());
        let local = |id: &str| {
            folders::find_artwork(&root, id).ok_or_else(|| DocumentError::NotFound(format!("no artwork `{id}`")))
        };
        // the artwork replaced, with what it holds as the package starts being read
        let (into, old) = match placing {
            Placing::New => (root.clone(), None),
            Placing::Beside(id) => (local(id)?.parent().map_or_else(|| root.clone(), Path::to_path_buf), None),
            Placing::Replace(id) => {
                let old = local(id)?;
                // an open one is never brought in over
                let held = folders::unless_in_use(&old, || revision_of(&old)).ok_or_else(in_use)?;
                (old.parent().map_or_else(|| root.clone(), Path::to_path_buf), Some((old, held)))
            }
        };
        let new = folders::bring_package_named(&store, from, &into, naming).map_err(DocumentError::Failed)?;
        #[cfg(test)]
        brought_hook::brought();
        match (&old, placing) {
            (Some((old, held)), _) => {
                // (nor one opened while the package was read, which takes seconds with a big one, or
                // painted on and shut again meanwhile)
                let changed = revision_of(old) != *held;
                if changed || folders::put_over(&store, old, &new).is_none() {
                    let _ = std::fs::remove_dir_all(&new);
                    let why = DocumentError::Busy("it changed as the file was read".into());
                    return Err(if changed { why } else { in_use() });
                }
                self.folders.note_brought(|b| b.updated += 1);
            }
            (None, Placing::Beside(_)) => self.folders.note_brought(|b| b.copies += 1),
            (None, _) => self.folders.note_brought(|b| b.added += 1),
        }
        let stack = (into != root).then_some(into.as_path());
        entry(&new, stack).ok_or_else(|| DocumentError::Failed("it came in without its file".into()))
    }

    fn reorder(&self, document: &str, stack: Option<&str>, at: i64) -> Result<(), DocumentError> {
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        let root = PathBuf::from(store.root());
        let dir = folders::find_artwork(&root, document)
            .ok_or_else(|| DocumentError::NotFound(format!("no artwork `{document}`")))?;
        let into = match stack {
            None => dir.parent().map_or_else(|| root.clone(), Path::to_path_buf),
            // (`` (empty): out of the stack, to the gallery)
            Some("") => root.clone(),
            Some(id) => {
                if id.contains(['/', '\\']) || id == "." || id == ".." {
                    return Err(DocumentError::NotFound(format!("no stack `{id}`")));
                }
                let target = root.join(id);
                if !target.join("stack.json").is_file() {
                    return Err(DocumentError::NotFound(format!("no stack `{id}`")));
                }
                target
            }
        };
        // the place the gallery's own drag would give: `at` is where the artwork is to be in the
        // order as it shows, `move_entry` counts from the order without it, which comes to the same
        store.move_entry(
            dir.to_string_lossy().into_owned(),
            at,
            (dir.parent() != Some(into.as_path())).then(|| into.to_string_lossy().into_owned()),
        );
        Ok(())
    }

    fn stacks(&self) -> Result<Vec<StackEntry>, DocumentError> {
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        Ok(store
            .list(None)
            .iter()
            .filter_map(|shown| match shown {
                GalleryEntry::Stack { dir, name, .. } => {
                    Some(StackEntry { stack: folder_name(Path::new(dir)), name: name.clone() })
                }
                GalleryEntry::Artwork { .. } => None,
            })
            .collect())
    }

    fn make_stack(&self, documents: &[&str], name: Option<&str>, at: Option<i64>) -> Result<StackEntry, DocumentError> {
        if documents.is_empty() {
            return Err(DocumentError::Failed("a stack holds at least one artwork".into()));
        }
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        let root = PathBuf::from(store.root());
        let dirs: Vec<PathBuf> = documents
            .iter()
            .map(|id| {
                folders::find_artwork(&root, id).ok_or_else(|| DocumentError::NotFound(format!("no artwork `{id}`")))
            })
            .collect::<Result<_, _>>()?;
        let dir = store.stack(dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect());
        if !Path::new(&dir).join(crate::gallery::STACK_FILE).is_file() {
            return Err(DocumentError::Failed("the stack couldn't be made".into()));
        }
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            store.rename_stack(dir.clone(), name.to_owned());
        }
        if let Some(at) = at {
            store.move_entry(dir.clone(), at, None);
        }
        Ok(StackEntry { stack: folder_name(Path::new(&dir)), name: stack_name(Path::new(&dir)) })
    }

    fn rename_stack(&self, stack: &str, name: &str) -> Result<(), DocumentError> {
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        let dir = stack_dir(&store.root(), stack)?;
        store.rename_stack(dir.to_string_lossy().into_owned(), name.to_owned());
        Ok(())
    }

    fn rename(&self, document: &str, name: &str) -> Result<(), DocumentError> {
        // the app's own rename keeps the name it has over an empty one (see `Gallery::rename`),
        // and `rename` there is a quiet nothing over the name it already has
        if name.trim().is_empty() {
            return Ok(());
        }
        let dir = self.find(document).ok_or_else(|| DocumentError::NotFound(format!("no artwork `{document}`")))?;
        let store = self.store().ok_or_else(|| DocumentError::Unsupported("the gallery wasn't read yet".into()))?;
        if crate::folders::unless_in_use(&dir, || store.rename(dir.to_string_lossy().into_owned(), name.to_owned()))
            .is_none()
        {
            return Err(DocumentError::Busy("it is open".into()));
        }
        Ok(())
    }
}

/// The stack's folder in the gallery, by its id (its folder's name): checked as a plain name, there
/// and holding its name file.
fn stack_dir(root: &str, stack: &str) -> Result<PathBuf, DocumentError> {
    if stack.is_empty() || stack.contains(['/', '\\']) || stack == "." || stack == ".." {
        return Err(DocumentError::NotFound(format!("no stack `{stack}`")));
    }
    let dir = PathBuf::from(root).join(stack);
    if !dir.join(crate::gallery::STACK_FILE).is_file() {
        return Err(DocumentError::NotFound(format!("no stack `{stack}`")));
    }
    Ok(dir)
}

/// A stack's name, as its folder holds it (`{"name": …}`, "Stack" if it came to hold none).
fn stack_name(dir: &Path) -> String {
    std::fs::read(dir.join(crate::gallery::STACK_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|j| j.get("name").and_then(serde_json::Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| "Stack".to_owned())
}
/// What runs as a package was made into an artwork, before it is put in another's place: in tests,
/// something done in the app while a big one was being read.
#[cfg(test)]
pub(crate) mod brought_hook {
    use std::cell::RefCell;

    type Hook = Box<dyn FnOnce()>;

    thread_local! {
        static BROUGHT: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// What runs, once, on this thread.
    #[cfg_attr(not(feature = "sync-tests"), allow(dead_code))]
    pub(crate) fn on_brought(hook: Hook) {
        BROUGHT.set(Some(hook));
    }

    pub(crate) fn brought() {
        if let Some(hook) = BROUGHT.take() {
            hook();
        }
    }
}
