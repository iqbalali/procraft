//! The app's documents (its artworks, its projects: [`crate::format::App::calling_documents`]) as a
//! plugin reaches them: listed as the gallery has them (`gallery.list`, `gallery.stacks`), one
//! written out as the app's own file, the file Share makes (`document.export`), a file brought in
//! as a document (`gallery.import`): new, beside another, or in another's place, and the stacks
//! (`gallery.stack`, `gallery.rename_stack`, `gallery.move`).
//!
//! Files go to and come from the plugin's own folder or one of its granted folders
//! ([`crate::folders::Place`]) without passing through its memory; or, small enough, as base64.
//!
//! - [`DocumentAccess`]: the app's side, over its own documents.
//! - [`call`]: the methods, answered through it.

use std::path::Path;

use serde_json::{Value, json};

use crate::app::{Answer, ApiError};
use crate::folders::{FolderCall, Place, passing};

/// The most bytes of a document handed over as base64 (`document.export` without `to`, and
/// `gallery.import` with `data`): past it, a file goes through a folder.
pub const MOST_DATA: usize = 32 << 20;

/// A document, as the gallery has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentEntry {
    /// The app's id for it: the same while it is there, never another's.
    pub document: String,
    pub name: String,
    /// What Share names its file, without the extension.
    pub file_name: String,
    /// Its file's extension, as Share names it.
    pub extension: String,
    /// What it holds, as text: another whenever what it holds changes, and only then (one opened
    /// and left as it was keeps it). Compared, never read.
    pub revision: String,
    /// Whether it is open now.
    pub open: bool,
    /// The stack (a folder of documents) it is in, by the app's id for it; none at the top.
    pub stack: Option<String>,
    /// When it was last changed, milliseconds since 1970.
    pub modified_ms: i64,
}

/// A stack (a folder of documents) in the gallery, as a plugin is told it: its id and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackEntry {
    pub stack: String,
    pub name: String,
}

impl StackEntry {
    pub fn to_json(&self) -> Value {
        json!({ "stack": self.stack, "name": self.name })
    }
}

impl DocumentEntry {
    pub fn to_json(&self) -> Value {
        json!({
            "document": self.document,
            "name": self.name,
            "file_name": self.file_name,
            "extension": self.extension,
            "revision": self.revision,
            "open": self.open,
            "stack": self.stack,
            "modified": self.modified_ms,
        })
    }
}

/// A document written out: what it held as it was written (its revision, read before), and the
/// extension Share gives such a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exported {
    pub revision: String,
    pub extension: String,
}

/// Where a document brought in goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placing<'a> {
    /// At the top of the gallery, as a new one.
    New,
    /// Beside document `id`, in its stack.
    Beside(&'a str),
    /// In document `id`'s place, which goes (refused while it is open, or if it changed as the file
    /// was read).
    Replace(&'a str),
}

/// What a document brought in is named: as it came, `name`, or as it came with `suffix` after it
/// in brackets (`Cat (from folder)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Naming<'a> {
    AsItCame,
    Named(&'a str),
    Suffixed(&'a str),
}

/// Why the app couldn't do something with a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentError {
    /// No such document (or none open, where one was meant).
    NotFound(String),
    /// Not now: something under way on it, or it is open. Try again before long.
    Busy(String),
    /// Something this app can't do (a format it doesn't write, a file it doesn't read).
    Unsupported(String),
    /// Anything else (a file that doesn't read, no room): nothing was changed.
    Failed(String),
}

impl DocumentError {
    pub fn to_api(&self) -> ApiError {
        match self {
            DocumentError::NotFound(why) => ApiError::not_found(why.clone()),
            DocumentError::Busy(why) => ApiError::new("busy", why.clone()),
            DocumentError::Unsupported(why) => ApiError::unsupported(why.clone()),
            DocumentError::Failed(why) => ApiError::refused(why.clone()),
        }
    }
}

/// The app's documents, as a plugin reaches them. Each call may take a while (a document opened to
/// be written out): the host doesn't count it against the plugin's time.
pub trait DocumentAccess {
    /// Every document, the stacks' too, in the gallery's order.
    fn list(&self) -> Result<Vec<DocumentEntry>, DocumentError>;
    /// Document `document` (none: the one open) written to the local file `to` as `format`
    /// (`document`: the app's own file, as Share makes it).
    fn export(&self, document: Option<&str>, format: &str, to: &Path) -> Result<Exported, DocumentError>;
    /// The local file `from` (named `file`, by which its kind is told) brought in as a document,
    /// `placing` it and `naming` it so: the new document, as the gallery has it now.
    fn import(
        &self,
        from: &Path,
        file: &str,
        placing: Placing<'_>,
        naming: Naming<'_>,
    ) -> Result<DocumentEntry, DocumentError>;
    /// Document `document` put at `at` (its place in the stack's order, as the gallery shows them,
    /// counting from 0 and kept within it) in `stack`: none, its own; `` (empty), the gallery,
    /// out of it.
    fn reorder(&self, document: &str, stack: Option<&str>, at: i64) -> Result<(), DocumentError>;
    /// Every stack, in the gallery's order.
    fn stacks(&self) -> Result<Vec<StackEntry>, DocumentError> {
        let _ = self;
        Err(DocumentError::Unsupported("this app's stacks can't be listed by plugins yet".into()))
    }
    /// A new stack of the `documents`, `name`d (the app's word for one if none), put `at` in the
    /// gallery's order (or where its first document was). The stack, as `stacks` lists one.
    fn make_stack(&self, documents: &[&str], name: Option<&str>, at: Option<i64>) -> Result<StackEntry, DocumentError> {
        let _ = (documents, name, at);
        Err(DocumentError::Unsupported("this app's stacks can't be made by plugins yet".into()))
    }
    /// The stack `stack` named `name`.
    fn rename_stack(&self, stack: &str, name: &str) -> Result<(), DocumentError> {
        let _ = (stack, name);
        Err(DocumentError::Unsupported("this app's stacks can't be named by plugins yet".into()))
    }
    /// The document `document` named `name` (an empty name keeps the one it has, as the app's own
    /// rename does).
    fn rename(&self, document: &str, name: &str) -> Result<(), DocumentError> {
        let _ = (document, name);
        Err(DocumentError::Unsupported("this app's documents can't be named by plugins yet".into()))
    }
}

/// The formats `document.export` writes.
pub const FORMATS: [&str; 1] = ["document"];

fn opt_text<'v>(args: &'v Value, key: &str) -> Result<Option<&'v str>, ApiError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ApiError::bad(format!("`{key}` is text"))),
    }
}

/// `document.export { document?, format?, to? }`, `gallery.list { document? }`,
/// `gallery.import { path, folder? | data, file, replace? | beside?, name? | suffix? }`,
/// `gallery.move { document, at, stack? }`, `gallery.stacks {}`,
/// `gallery.stack { documents, name?, at? }`, `gallery.rename_stack { stack, name }` and
/// `gallery.rename { document, name }`: their
/// answers, through the app's `access` (none: the app has no documents to reach) and the plugin's
/// folders `at`.
pub fn call(method: &str, args: &Value, access: Option<&dyn DocumentAccess>, at: &FolderCall<'_>) -> Answer {
    let access = access.ok_or_else(|| ApiError::unsupported("this app's documents can't be reached by plugins"))?;
    match method {
        "gallery.list" => {
            let only = opt_text(args, "document")?;
            let listed = access.list().map_err(|e| e.to_api())?;
            Ok(Value::Array(
                listed.iter().filter(|d| only.is_none_or(|id| d.document == id)).map(DocumentEntry::to_json).collect(),
            ))
        }
        "document.export" => {
            let document = opt_text(args, "document")?;
            let format = opt_text(args, "format")?.unwrap_or("document");
            if !FORMATS.contains(&format) {
                return Err(ApiError::unsupported(format!("this app doesn't write `{format}`")));
            }
            let to = args.get("to").filter(|t| !t.is_null()).map(|t| Place::of(t, at)).transpose()?;
            let file = passing(at.scratch)?;
            let exported = access.export(document, format, file.path()).map_err(|e| e.to_api())?;
            let mut answer = match to {
                Some(to) => to.write_from(file.path(), at.storage)?,
                None => {
                    let bytes = std::fs::read(file.path()).map_err(|e| ApiError::refused(e.to_string()))?;
                    if bytes.len() > MOST_DATA {
                        return Err(ApiError::new("too_big", "the file is too big to hand over: give `to`"));
                    }
                    json!({ "data": crate::text::base64_encode(&bytes), "size": bytes.len() })
                }
            };
            if let Some(fields) = answer.as_object_mut() {
                fields.insert("revision".into(), json!(exported.revision));
                fields.insert("extension".into(), json!(exported.extension));
            }
            Ok(answer)
        }
        "gallery.import" => {
            let placing = match (opt_text(args, "replace")?, opt_text(args, "beside")?) {
                (Some(_), Some(_)) => return Err(ApiError::bad("`replace` or `beside`, not both")),
                (Some(id), None) => Placing::Replace(id),
                (None, Some(id)) => Placing::Beside(id),
                (None, None) => Placing::New,
            };
            let naming = match (opt_text(args, "name")?, opt_text(args, "suffix")?) {
                (Some(_), Some(_)) => return Err(ApiError::bad("`name` or `suffix`, not both")),
                (Some(name), None) => Naming::Named(name),
                (None, Some(suffix)) => Naming::Suffixed(suffix),
                (None, None) => Naming::AsItCame,
            };
            let entry = match opt_text(args, "data")? {
                Some(data) => {
                    let file = opt_text(args, "file")?.ok_or_else(|| ApiError::bad("`file` names what `data` is"))?;
                    let bytes = crate::text::base64_decode(data).ok_or_else(|| ApiError::bad("`data` isn't base64"))?;
                    if bytes.len() > MOST_DATA {
                        return Err(ApiError::new("too_big", "the file is too big to hand over: give `path`"));
                    }
                    let local = passing(at.scratch)?;
                    std::fs::write(local.path(), &bytes)
                        .map_err(|e| ApiError::refused(format!("no room for the file: {e}")))?;
                    access.import(local.path(), file, placing, naming)
                }
                None => {
                    let from = Place::of(args, at)?;
                    // (what the document replaced holds, before and after the file is read, which
                    // takes a while with a big one or a folder far away: changed meanwhile, it stays)
                    let held = || -> Result<Option<String>, ApiError> {
                        let Placing::Replace(id) = placing else { return Ok(None) };
                        let listed = access.list().map_err(|e| e.to_api())?;
                        Ok(listed.into_iter().find(|d| d.document == id).map(|d| d.revision))
                    };
                    let before = held()?;
                    let (local, _passing) = from.local(at.scratch)?;
                    if held()? != before {
                        return Err(DocumentError::Busy("it changed as the file was read".into()).to_api());
                    }
                    access.import(&local, &from.name(), placing, naming)
                }
            };
            Ok(entry.map_err(|e| e.to_api())?.to_json())
        }
        "gallery.move" => {
            let document =
                opt_text(args, "document")?.ok_or_else(|| ApiError::bad("`document` is the artwork to move"))?;
            let stack = opt_text(args, "stack")?;
            let at = args
                .get("at")
                .and_then(Value::as_i64)
                .ok_or_else(|| ApiError::bad("`at` is the place in the order, counting from 0"))?;
            access.reorder(document, stack, at).map_err(|e| e.to_api())?;
            Ok(Value::Null)
        }
        "gallery.stacks" => {
            Ok(Value::Array(access.stacks().map_err(|e| e.to_api())?.iter().map(StackEntry::to_json).collect()))
        }
        "gallery.stack" => {
            let documents = match args.get("documents") {
                None | Some(Value::Null) => return Err(ApiError::bad("`documents` are the artworks the stack holds")),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned).ok_or_else(|| ApiError::bad("`documents` are ids, as text")))
                    .collect::<Result<Vec<String>, ApiError>>()?,
                Some(_) => return Err(ApiError::bad("`documents` are the artworks the stack holds")),
            };
            if documents.is_empty() {
                return Err(ApiError::bad("`documents` are the artworks the stack holds"));
            }
            let name = opt_text(args, "name")?;
            let at = args.get("at").and_then(Value::as_i64);
            Ok(access
                .make_stack(&documents.iter().map(String::as_str).collect::<Vec<_>>(), name, at)
                .map_err(|e| e.to_api())?
                .to_json())
        }
        "gallery.rename_stack" => {
            let stack = opt_text(args, "stack")?.ok_or_else(|| ApiError::bad("`stack` is the stack to name"))?;
            let name = opt_text(args, "name")?.ok_or_else(|| ApiError::bad("`name` is what the stack is called"))?;
            access.rename_stack(stack, name).map_err(|e| e.to_api())?;
            Ok(Value::Null)
        }
        "gallery.rename" => {
            let document =
                opt_text(args, "document")?.ok_or_else(|| ApiError::bad("`document` is the artwork to name"))?;
            let name = opt_text(args, "name")?.ok_or_else(|| ApiError::bad("`name` is what the artwork is called"))?;
            access.rename(document, name).map_err(|e| e.to_api())?;
            Ok(Value::Null)
        }
        _ => Err(ApiError::unknown_method(method)),
    }
}

#[cfg(test)]
mod tests;
