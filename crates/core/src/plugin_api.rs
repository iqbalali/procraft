//! The API a version 2 plugin calls through `procraft@1`'s `call(method, args)`, JSON in and JSON
//! out (`docs/plugins/v2.md`, section 5). Methods are only ever added: none is taken away or changes
//! what it does, a reply may gain fields but never loses one, and an argument added is optional.
//! An unknown method answers `unknown_method`, so a plugin can tell what a newer app offers.
//!
//! Each method that changes the artwork begins the message's step ([`HostState::changing`]): what
//! one message changes is one step undo takes back.

mod files;
mod pictures;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::plugin_file::{safe_path, shows_plainly, valid_key};
use crate::plugin_host::{HostShared, HostState, MenuItem, OwnCommand, PluginEvent, ShownPanel};
use crate::plugins::{
    PluginAction, PluginColour, PluginControl, PluginFileKind, PluginPlace, PluginSlider, PluginSwitch,
};
use crate::{CanvasSession, ToolKind};
use procraft_engine::document::{LayerKind, LayerText, TextAlign, TextRun};
use procraft_engine::geom::{IRect, Vec2};

use crate::text::TextLookChange;
use crate::text_runs::TextStyleChange;

/// What went wrong with a call: a code a plugin can act on, and words for a person.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ApiError {
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError { code, message: message.into() }
    }

    pub(crate) fn bad(message: impl Into<String>) -> ApiError {
        ApiError::new("bad_arguments", message)
    }

    pub(crate) fn too_big() -> ApiError {
        ApiError::new("too_big", "the reply is too big")
    }

    fn no_document() -> ApiError {
        ApiError::new("no_document", "no artwork is open")
    }

    fn not_found(what: impl Into<String>) -> ApiError {
        ApiError::new("not_found", what)
    }

    fn refused(what: impl Into<String>) -> ApiError {
        ApiError::new("refused", what)
    }

    fn unsupported(what: impl Into<String>) -> ApiError {
        ApiError::new("unsupported", what)
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({ "error": self.code, "message": self.message })
    }
}

type Answer = Result<Value, ApiError>;

/// What a plugin stores and its settings' values, kept whole in `storage.json` beside its versions,
/// with its settings' rows as it last gave them (`ui.settings`), so its card shows them while it is
/// off and a value set then is kept for it.
#[derive(Debug, Default)]
pub(crate) struct Kept {
    pub settings: Map<String, Value>,
    pub storage: Map<String, Value>,
    pub rows: Vec<Value>,
    /// The menu items it last had once it had started, for its card while it is off.
    pub items: Vec<Value>,
}

/// The most bytes of all a plugin stores.
const MOST_KEPT: usize = 1 << 20;
/// The most bytes of a file a plugin reads or writes through the API, and of a request's body.
const MOST_FILE: usize = 32 << 20;
/// The most files and folders deep a plugin's folder holds, as listed.
const MOST_LISTED: usize = 10_000;
/// The most menu items kept for a plugin's card while it is off.
const MOST_ITEMS: usize = 32;
/// The shortest time a timer waits.
const LEAST_TIMER: Duration = Duration::from_millis(10);

fn storage_path(store: &Path, id: &str) -> PathBuf {
    store.join(id).join(crate::plugin_v2::STORAGE)
}

pub(crate) fn data_folder(store: &Path, id: &str) -> PathBuf {
    store.join(id).join(crate::plugin_v2::DATA)
}

/// `bytes` written to `path` whole: beside it first (a name starting with a dot, which a start
/// clears if it is left), then moved into place.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use craft_plugin_host::app::Storage as _;
    AppStorage.write_whole(path, bytes)
}

/// Files the plugin host writes, written as the app writes its own (a full storage noted).
pub(crate) struct AppStorage;

impl craft_plugin_host::app::Storage for AppStorage {
    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        crate::storage::write(path, bytes)
    }
}

impl Kept {
    /// What plugin `id` kept in `store`; nothing if there is nothing, or it doesn't read.
    pub(crate) fn read(store: Option<&Path>, id: &str) -> Kept {
        let read = store.and_then(|store| crate::plugin_file::read_capped(&storage_path(store, id), MOST_KEPT * 2));
        let value: Value = read.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);
        let part = |name: &str| value.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
        let list = |name: &str| value.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
        Kept { settings: part("settings"), storage: part("storage"), rows: list("rows"), items: list("items") }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut all = Map::new();
        all.insert("settings".into(), Value::Object(self.settings.clone()));
        all.insert("storage".into(), Value::Object(self.storage.clone()));
        if !self.rows.is_empty() {
            all.insert("rows".into(), Value::Array(self.rows.clone()));
        }
        if !self.items.is_empty() {
            all.insert("items".into(), Value::Array(self.items.clone()));
        }
        serde_json::to_vec(&Value::Object(all)).unwrap_or_default()
    }

    /// Plugin `id`'s settings as its card shows them, of the rows it last gave, at the values kept.
    pub(crate) fn controls(&self, id: &str) -> Vec<PluginControl> {
        self.rows.iter().filter_map(|row| setting_row(id, row, &self.rows, &self.settings).ok()).collect()
    }

    /// Plugin `id`'s menu items, as it last had them once it had started.
    pub(crate) fn actions(&self, id: &str) -> Vec<PluginAction> {
        let field = |item: &Value, name: &str| item.get(name).and_then(Value::as_str).map(str::to_owned);
        let action = |item: &Value| {
            let short = field(item, "key").filter(|key| valid_key(key))?;
            let label = field(item, "label").filter(|label| !label.is_empty())?;
            let place = PluginPlace::named(&field(item, "place")?)?;
            Some(PluginAction { key: format!("{id}.{short}"), label, place, icon: field(item, "icon") })
        };
        self.items.iter().filter_map(action).collect()
    }

    /// Plugin `id`'s setting `key` set to `value`, as its rows say it goes: the value it is set to;
    /// none if it isn't one of its settings or not of its kind.
    fn set(&mut self, id: &str, key: &str, value: &Value) -> Option<Value> {
        let short = key.strip_prefix(id)?.strip_prefix('.')?;
        let row = self.rows.iter().find(|row| row.get("key").and_then(Value::as_str) == Some(short))?;
        let mut control = setting_control(id, row, &self.settings).ok()?;
        match (&mut control, value) {
            (PluginControl::Switch { control }, Value::Bool(on)) => control.on = *on,
            (PluginControl::Slider { control }, Value::Number(n)) => {
                control.value = control.stepped(n.as_f64().unwrap_or(f64::from(control.value)) as f32);
            }
            _ => return None,
        }
        let set = setting_value(&control);
        self.settings.insert(short.to_owned(), set.clone());
        Some(set)
    }

    /// Kept whole in `store` for `id`; false if it couldn't be.
    pub(crate) fn write(&self, store: Option<&Path>, id: &str) -> bool {
        let Some(store) = store else { return true };
        write_whole(&storage_path(store, id), &self.bytes())
            .map_err(|e| log::warn!("a plugin's storage couldn't be kept: {id}: {e}"))
            .is_ok()
    }
}

// ---- arguments

fn arg<'a>(args: &'a Value, name: &str) -> Option<&'a Value> {
    args.get(name).filter(|v| !v.is_null())
}

fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    arg(args, name).and_then(Value::as_str).ok_or_else(|| ApiError::bad(format!("`{name}` must be text")))
}

fn opt_text<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>, ApiError> {
    arg(args, name).map(|v| v.as_str().ok_or_else(|| ApiError::bad(format!("`{name}` must be text")))).transpose()
}

fn number(args: &Value, name: &str) -> Result<f64, ApiError> {
    opt_number(args, name)?.ok_or_else(|| ApiError::bad(format!("`{name}` must be a number")))
}

fn opt_number(args: &Value, name: &str) -> Result<Option<f64>, ApiError> {
    arg(args, name)
        .map(|v| {
            v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| ApiError::bad(format!("`{name}` must be a number")))
        })
        .transpose()
}

fn whole(args: &Value, name: &str) -> Result<u64, ApiError> {
    arg(args, name).and_then(Value::as_u64).ok_or_else(|| ApiError::bad(format!("`{name}` must be a whole number")))
}

fn opt_whole(args: &Value, name: &str) -> Result<Option<u64>, ApiError> {
    arg(args, name)
        .map(|v| v.as_u64().ok_or_else(|| ApiError::bad(format!("`{name}` must be a whole number"))))
        .transpose()
}

fn flag(args: &Value, name: &str) -> Result<Option<bool>, ApiError> {
    arg(args, name)
        .map(|v| v.as_bool().ok_or_else(|| ApiError::bad(format!("`{name}` must be true or false"))))
        .transpose()
}

/// Words fit to show: some, at most `most` characters, nothing hidden or reordering.
fn plain(words: &str, most: usize) -> bool {
    !words.trim().is_empty() && shows_plainly(words, most)
}

fn labelled(args: &Value, name: &str, most: usize) -> Result<String, ApiError> {
    let words = text(args, name)?;
    plain(words, most).then(|| words.to_owned()).ok_or_else(|| ApiError::bad(format!("`{name}` isn't plain words")))
}

/// A name a plugin gives one of its own (a command, a menu item, a panel, a setting): lowercase
/// letters, digits, `-` and `_`, starting with a letter, at most 40.
fn own_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 40
        && bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

// ---- base64, for files and bodies

pub(crate) use craft_plugin_host::text::{base64_decode as unbase64, base64_encode as base64};

// ---- the methods

/// Runs `method` with `args` for the plugin `state` is.
pub(crate) fn call(state: &mut HostState, method: &str, args: Value) -> Answer {
    match method {
        "app.info" => {
            let app = crate::plugin_v2::app();
            Ok(json!({
                "id": app.id,
                "version": crate::plugin_v2::APP_VERSION,
                "api": [crate::plugin_v2::API],
                "platform": std::env::consts::OS,
                "time_ms": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX)),
                "documents": app.documents,
                "document_extensions": crate::folders::BROUGHT_EXTENSIONS,
            }))
        }
        // the interface showing: a host without one of its own (the desktop's, the iPad's) is full
        "app.interface" => Ok(json!(
            state.shared.plugins.upgrade().map_or(crate::plugins::PluginInterface::Full, |p| p.interface()).name()
        )),
        "app.values" => {
            let registry = state.shared.registry();
            let values: Vec<Value> =
                crate::app_values::VALUES.iter().map(|v| v.described(registry.held.get(v.key))).collect();
            Ok(json!(values))
        }
        "app.hold" | "app.release" => app_hold(state, method, &args),
        // the generated methods (they may change with the app), and their list
        "app.api" => Ok(crate::app_api::listing()),
        _ if method.starts_with("app.canvas.") || method.starts_with("app.plugins.") => {
            app_method(state, method, &args)
        }
        "doors.open" | "doors.close" => doors_change(state, method, &args),
        "doors.give" => {
            let data = match opt_text(&args, "data")? {
                Some(data) => Some(unbase64(data).ok_or_else(|| ApiError::bad("`data` is base64"))?),
                None => None,
            };
            if data.as_ref().is_some_and(|data| data.len() > crate::plugin_run::MOST_KEPT) {
                return Err(ApiError::new("too_big", "a plugin gives its doors at most 64 KiB"));
            }
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            plugins.give_doors(&state.shared, data);
            mark(state);
            Ok(json!({}))
        }
        "shortcuts.list" => {
            let drags = flag(&args, "drags")?.unwrap_or(false);
            let told = crate::keys::shortcuts_listed(crate::keys::DESKTOP, crate::keys::MAC, drags);
            let listed: Vec<Value> = told
                .into_iter()
                .map(|s| json!({ "group": s.group, "does": s.does, "presses": s.presses, "fixed": s.fixed }))
                .collect();
            Ok(Value::Array(listed))
        }
        "doors.list" => {
            let names: Vec<&str> = state.shared.registry().doors.iter().filter_map(|d| d.door_name()).collect();
            Ok(json!(names))
        }
        "commands.list" => commands_list(state),
        "commands.run" => commands_run(state, &args),
        "commands.register" => commands_register(state, &args),
        "commands.wrap" | "commands.replace" | "commands.unwrap" | "commands.pass" | "commands.wrapped" => {
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            plugins.dispatch_call(&state.shared.id, method, &args).map_err(|e| ApiError::new(e.code, e.message))
        }
        "document.info" => document_info(state),
        "layers.list" => layers_list(state),
        "layers.add" => layers_add(state, &args),
        "layers.delete" => with_layer(state, &args, |s, id| s.delete_layer(id)),
        "layers.duplicate" => {
            let id = whole(&args, "id")?;
            let session = state.changing().ok_or_else(ApiError::no_document)?;
            let copy =
                session.duplicate_layer(id).ok_or_else(|| ApiError::refused("that layer can't be duplicated"))?;
            Ok(json!({ "id": copy }))
        }
        "layers.move" => {
            let to = u32::try_from(whole(&args, "to")?).map_err(|_| ApiError::bad("`to` is too far"))?;
            with_layer(state, &args, |s, id| s.move_layer(id, to))
        }
        "layers.select" => with_layer(state, &args, |s, id| s.select_layer(id)),
        "layers.set" => layers_set(state, &args),
        "layers.mark" => {
            let id = whole(&args, "id")?;
            let owner = marks_owner(state)?;
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            if !session.layers().iter().any(|l| l.id == id) {
                return Err(ApiError::not_found("no such layer"));
            }
            Ok(json!({ "mark": session.layer_mark(&owner, id) }))
        }
        "layers.set_mark" => {
            let mark = arg(&args, "mark")
                .and_then(Value::as_i64)
                .ok_or_else(|| ApiError::bad("`mark` must be a whole number: 0 takes it off"))?;
            let owner = marks_owner(state)?;
            with_layer(state, &args, |s, id| s.set_layer_mark(&owner, id, mark))
        }
        "selection.get" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let bounds = session.plugin_selection_bounds();
            Ok(json!({ "active": bounds.is_some(), "bounds": bounds }))
        }
        "selection.set_rect" => selection_set_rect(state, &args),
        "selection.clear" => {
            state.changing().ok_or_else(ApiError::no_document)?.select_none();
            Ok(json!({}))
        }
        "selection.invert" => {
            state.changing().ok_or_else(ApiError::no_document)?.select_invert();
            Ok(json!({}))
        }
        "fill.selection" => {
            // what is filled: the paint colour where no `colour` is given
            let colour = match opt_whole(&args, "colour")? {
                None => None,
                Some(rgb) if rgb <= 0xFF_FFFF => Some(rgb),
                Some(_) => return Err(ApiError::bad("`colour` is 0xRRGGBB")),
            };
            let session = state.changing().ok_or_else(ApiError::no_document)?;
            if !session.fill_selection_taking(colour) {
                return Err(ApiError::refused("nothing is selected, or the layer can't be filled"));
            }
            mark(state);
            Ok(json!({}))
        }
        "brush.get" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let (info, brush) = (session.info(), session.current_brush());
            Ok(json!({
                "name": brush.name, "set": brush.set, "index": brush.index,
                "brush": session.plugin_current_brush(), "size": info.size, "opacity": info.opacity, "tool": tool_name(info.tool),
            }))
        }
        "brush.set" => {
            let (size, opacity) = (opt_number(&args, "size")?, opt_number(&args, "opacity")?);
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            if let Some(size) = size {
                session.set_brush_size(size as f32);
            }
            if let Some(opacity) = opacity {
                session.set_brush_opacity(opacity as f32);
            }
            mark(state);
            Ok(json!({}))
        }
        "brushes.recent" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let brushes: Vec<Value> = session
                .recent_brushes()
                .into_iter()
                .map(|b| {
                    let key = crate::brushes::plugin_brush_key(b.set, b.index);
                    json!({ "brush": key, "name": b.name, "set": b.set, "index": b.index, "pinned": b.pinned })
                })
                .collect();
            Ok(json!({ "brushes": brushes }))
        }
        "brushes.choose" => {
            let key = arg(&args, "brush").and_then(Value::as_i64).ok_or_else(|| {
                ApiError::bad("`brush` is a brush's key, as `brush.get` and `brushes.recent` give it")
            })?;
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            if !session.plugin_choose_brush(key) {
                return Err(ApiError::not_found("there is no such brush in the library now"));
            }
            mark(state);
            Ok(json!({}))
        }
        "brush.data" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let data = session
                .edited_brush_data(&state.shared.id)
                .ok_or_else(|| ApiError::not_found("the brush isn't one of this plugin's brush engines' brushes"))?;
            Ok(json!({ "data": base64(&data) }))
        }
        "brush.set_data" => {
            let data = unbase64(text(&args, "data")?).ok_or_else(|| ApiError::bad("`data` is base64"))?;
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            if !session.set_edited_brush_data(&state.shared.id, data) {
                return Err(ApiError::not_found("the brush isn't one of this plugin's brush engines' brushes"));
            }
            mark(state);
            Ok(json!({}))
        }
        "colour.get" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let c = session.color();
            let byte = |i: usize| (c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u32;
            Ok(json!({ "rgb": (byte(0) << 16) | (byte(1) << 8) | byte(2) }))
        }
        "colour.recent" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            Ok(json!({ "colours": session.plugin_recent_colours() }))
        }
        "colour.set" => {
            let rgb = whole(&args, "rgb")
                .ok()
                .filter(|&rgb| rgb <= 0xFF_FFFF)
                .ok_or_else(|| ApiError::bad("`rgb` is 0xRRGGBB"))?;
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            let part = |shift: u64| ((rgb >> shift) & 0xFF) as f32 / 255.0;
            session.set_color(part(16), part(8), part(0));
            mark(state);
            Ok(json!({}))
        }
        "view.get" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            Ok(json!({ "turn": session.view_turn() }))
        }
        "view.set" => {
            let turn = opt_number(&args, "turn")?;
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            if let Some(turn) = turn.filter(|t| t.is_finite()) {
                session.turn_view_to(turn as f32);
            }
            mark(state);
            Ok(json!({}))
        }
        "view.show" => {
            let rect = pictures::numbers::<4>(&args, "rect")?
                .filter(|[.., w, h]| *w > 0.0 && *h > 0.0)
                .ok_or_else(|| ApiError::bad("`rect` is left, top, width and height, canvas pixels"))?; // i18n: literal
            state.reading().ok_or_else(ApiError::no_document)?.settle_to_show(rect);
            mark(state);
            Ok(json!({}))
        }
        "tool.get" => {
            let session = state.reading().ok_or_else(ApiError::no_document)?;
            Ok(json!({ "tool": tool_name(session.info().tool) }))
        }
        "tool.set" => {
            let tool = text(&args, "tool")?;
            if !matches!(tool, "paint" | "erase" | "smudge") {
                return Err(ApiError::bad("`tool` is paint, erase or smudge"));
            }
            // as the person would choose it, so the interface shows it chosen
            run_app_command(state, &format!("tool.{tool}"), &Value::Null)
        }
        "layers.at" => layers_at(state, &args),
        "text.style.get" => text_style_get(state, &args),
        "text.style.set" => text_style_set(state, &args),
        "text.presets.list" => text_presets_list(state),
        "text.presets.save" | "text.presets.delete" | "text.presets.apply" => text_presets_change(state, method, &args),
        "ui.menu_item" => ui_menu_item(state, &args),
        "ui.quickmenu_item" => ui_quickmenu_item(state, &args),
        "ui.action_badge" => {
            let key = format!("{}.{}", state.shared.id, text(&args, "id")?);
            let pending = args.get("pending").and_then(Value::as_bool)
                .ok_or_else(|| ApiError::bad("`pending` must be a boolean"))?;
            {
                let mut registry = state.shared.registry();
                if !registry.menu_items.iter().any(|item| item.action.key == key) {
                    return Err(ApiError::not_found("no such menu item"));
                }
                if pending {
                    registry.badged_actions.insert(key);
                } else {
                    registry.badged_actions.remove(&key);
                }
            }
            mark(state);
            Ok(json!({}))
        }
        "ui.remove_menu_item" => {
            let key = format!("{}.{}", state.shared.id, text(&args, "id")?);
            let removed = {
                let mut registry = state.shared.registry();
                let before = registry.menu_items.len();
                registry.menu_items.retain(|m| m.action.key != key);
                let quick_before = registry.quick_menu_items.len();
                let short = text(&args, "id")?;
                registry.quick_menu_items.retain(|m| m.plugin_id != state.shared.id || m.id != short);
                registry.badged_actions.remove(&key);
                registry.menu_items.len() != before || registry.quick_menu_items.len() != quick_before
            };
            mark(state);
            Ok(json!({ "removed": removed }))
        }
        "ui.show_panel" => ui_show_panel(state, &args),
        "ui.draw_panel" => ui_draw_panel(state, &args),
        "ui.draw" => ui_draw(state, &args),
        "ui.web_panel" => ui_web_panel(state, &args),
        "ui.web_post" => {
            let post = craft_plugin_host::web::read_post(&args).map_err(|e| ApiError::new(e.code, e.message))?;
            let ready = {
                let mut registry = state.shared.registry();
                let web = registry.web.as_mut().filter(|w| w.asked.id == post.panel);
                let web = web.ok_or_else(|| ApiError::not_found(format!("no web panel `{}` shows", post.panel)))?;
                web.post(post.data)
            };
            if ready {
                // (the interface takes it as it is woken)
                mark(state);
            }
            Ok(json!({}))
        }
        "ui.redraw" => {
            let panel = text(&args, "panel")?;
            let message = {
                let mut registry = state.shared.registry();
                let drawn = registry.drawn.as_mut().filter(|d| d.asked.id == panel);
                drawn.ok_or_else(|| ApiError::not_found(format!("no drawn panel `{panel}` shows")))?.ask()
            };
            if let Some(message) = message {
                state.shared.post(message);
            }
            Ok(json!({}))
        }
        "ui.close_panel" => {
            {
                let mut registry = state.shared.registry();
                registry.panel = None;
                registry.drawn = None;
                registry.web = None;
            }
            if let Some(plugins) = state.shared.plugins.upgrade() {
                plugins.release_panel(&state.shared);
            }
            mark(state);
            Ok(json!({}))
        }
        "ui.translate" => {
            let source = text(&args, "text")?;
            let values = arg(&args, "values")
                .and_then(Value::as_array)
                .ok_or_else(|| ApiError::bad("values must be strings"))?; // i18n: literal
            if source.chars().count() > 400 || values.len() > 16 || values.iter().any(|v| !v.is_string()) {
                return Err(ApiError::bad("the message is too long or has invalid arguments")); // i18n: literal
            }
            let encoded = format!("{}{}", crate::i18n::PLUGIN_TEMPLATE, json!([source, values]));
            Ok(json!({ "text": state.shared.messages.text(encoded), "language": crate::app_language() }))
        }
        "ui.notice" => {
            let words = state.shared.messages.text(labelled(&args, "text", 200)?);
            if let Some(plugins) = state.shared.plugins.upgrade() {
                plugins.say(&words);
            }
            mark(state);
            Ok(json!({}))
        }
        "ui.settings" => ui_settings(state, &args),
        "settings.get" => {
            let mut values = Map::new();
            let card = state.shared.plugins.upgrade().map(|p| p.card_controls(&state.shared.id)).unwrap_or_default();
            let registry = state.shared.registry();
            // (a colour is its sliders)
            let valued = |c: &&PluginControl| !matches!(c, PluginControl::Colour { .. });
            for control in registry.settings.iter().chain(&card).filter(valued) {
                let short = control.key().rsplit('.').next().unwrap_or_default().to_owned();
                values.insert(short, setting_value(control));
            }
            Ok(Value::Object(values))
        }
        "settings.set" => {
            let key = text(&args, "key")?;
            let value = arg(&args, "value").ok_or_else(|| ApiError::bad("`value` is what the control is set to"))?;
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            let set = plugins.set_own_control(&state.shared, key, value).ok_or_else(|| {
                ApiError::bad(format!("`{key}` is no switch, slider or texture of this plugin's that takes that value"))
            })?;
            mark(state);
            Ok(json!({ "value": set }))
        }
        "events.subscribe" | "events.unsubscribe" => {
            let names =
                arg(&args, "events").and_then(Value::as_array).ok_or_else(|| ApiError::bad("`events` is a list"))?;
            let mut bits = 0;
            for name in names {
                let event = name.as_str().and_then(PluginEvent::named).filter(|e| crate::plugin_host::TOLD.contains(e));
                bits |= event.ok_or_else(|| ApiError::bad(format!("no event {name}")))?.bit();
            }
            let now = state.shared.events();
            let was = now;
            state.shared.set_events(if method == "events.subscribe" { now | bits } else { now & !bits });
            if let Some(plugins) = state.shared.plugins.upgrade() {
                plugins.rehook_v2();
            }
            // the app started, everything of it ready: told as it is first asked for (the plugin
            // asks again as its settings change; the app started once)
            if method == "events.subscribe" && bits & PluginEvent::AppStart.bit() != 0 && was & PluginEvent::AppStart.bit() == 0 {
                state.shared.post_event(PluginEvent::AppStart, &json!({}));
            }
            Ok(json!({}))
        }
        "storage.get" => {
            let key = text(&args, "key")?;
            Ok(json!({ "value": state.shared.kept.lock().map(|k| k.storage.get(key).cloned()).ok().flatten() }))
        }
        "storage.set" | "storage.delete" => storage_change(state, method, &args),
        "storage.version_1" => {
            let kept = state.shared.store.as_deref().and_then(|s| crate::plugin_file::read_kept(s, &state.shared.id));
            Ok(json!({ "data": kept.map(|data| base64(&data)) }))
        }
        "storage.keys" => {
            let keys: Vec<String> =
                state.shared.kept.lock().map(|k| k.storage.keys().cloned().collect()).unwrap_or_default();
            Ok(json!(keys))
        }
        "files.read" | "files.write" | "files.list" | "files.rename" | "files.remove" if arg(&args, "folder").is_some() => {
            not_counted(state, |state| folder_call(state, method, &args))
        }
        "files.folders" | "files.note" | "files.set_note" => folder_call(state, method, &args),
        "files.copy" => {
            state.before_long_call();
            not_counted(state, |state| folder_call(state, method, &args))
        }
        "files.digest" => {
            state.before_long_call();
            not_counted(state, |state| folder_digest(state, &args))
        }
        "gallery.contains" => {
            let id = text(&args, "document")?;
            if !craft_plugin_host::folders::plain_name(id) {
                return Err(ApiError::bad("`document` isn't an artwork id"));
            }
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            let root = plugins.folders().gallery().ok_or_else(|| ApiError::unsupported("the gallery wasn't read yet"))?;
            let exists = |path: &std::path::Path| path.try_exists().map_err(|e| ApiError::refused(e.to_string()));
            let mut found = exists(&root.join(id))?;
            if !found {
                let entries = std::fs::read_dir(&root).map_err(|e| ApiError::refused(e.to_string()))?;
                for entry in entries {
                    let entry = entry.map_err(|e| ApiError::refused(e.to_string()))?;
                    if entry.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    if entry.file_type().map_err(|e| ApiError::refused(e.to_string()))?.is_dir()
                        && exists(&entry.path().join(id))?
                    {
                        found = true;
                        break;
                    }
                }
            }
            Ok(json!({ "present": found }))
        }
        "gallery.delete_revision" => {
            let id = text(&args, "document")?;
            let revision = text(&args, "revision")?;
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            let root = plugins.folders().gallery().ok_or_else(|| ApiError::unsupported("the gallery wasn't read yet"))?;
            let dir = crate::folders::find_artwork(&root, id)
                .ok_or_else(|| ApiError::not_found("the artwork isn't in the gallery"))?;
            let store = crate::gallery::ArtworkStore::reading_keeping_empty(root);
            match crate::folders::unless_in_use(&dir, || store.delete_revision(&dir, revision)) {
                None => Err(ApiError::new("busy", "the artwork is open")),
                Some(Err("changed")) => Err(ApiError::new("changed", "the artwork changed")),
                Some(Err(_)) => Err(ApiError::refused("the artwork couldn't be deleted")),
                Some(Ok(())) => Ok(json!({})),
            }
        }
        "gallery.delete_empty_stack" => {
            let id = text(&args, "stack")?;
            let name = text(&args, "name")?;
            if !craft_plugin_host::folders::plain_name(id) {
                return Err(ApiError::bad("`stack` isn't a stack id"));
            }
            let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
            let root = plugins.folders().gallery().ok_or_else(|| ApiError::unsupported("the gallery wasn't read yet"))?;
            let dir = root.join(id);
            let store = crate::gallery::ArtworkStore::reading_keeping_empty(root);
            match store.delete_empty_stack(&dir, name) {
                Err("missing") => Err(ApiError::not_found("the stack isn't in the gallery")),
                Err("changed") => Err(ApiError::new("changed", "the stack changed or isn't empty")),
                Err(_) => Err(ApiError::refused("the stack couldn't be deleted")),
                Ok(()) => Ok(json!({})),
            }
        }
        "gallery.list" | "gallery.move" | "gallery.stacks" | "gallery.stack" | "gallery.rename_stack"
        | "gallery.rename" => {
            not_counted(state, |state| documents_call(state, method, &args))
        }
        "document.export" | "gallery.import" => {
            state.before_long_call();
            not_counted(state, |state| documents_call(state, method, &args))
        }
        "files.read" => {
            let path = data_path(state, &args)?;
            let bytes =
                crate::plugin_file::read_capped(&path, MOST_FILE).ok_or_else(|| ApiError::not_found("no such file"))?;
            Ok(json!({ "data": base64(&bytes) }))
        }
        "files.write" => {
            let path = data_path(state, &args)?;
            let data = unbase64(text(&args, "data")?).ok_or_else(|| ApiError::bad("`data` is base64"))?;
            if data.len() > MOST_FILE {
                return Err(ApiError::new("too_big", "the file is too big"));
            }
            write_whole(&path, &data).map_err(|e| ApiError::refused(format!("it couldn't be written: {e}")))?;
            Ok(json!({}))
        }
        "files.delete" => {
            let path = data_path(state, &args)?;
            let gone = std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir_all(&path)).is_ok();
            Ok(json!({ "deleted": gone }))
        }
        "files.list" => files_list(state, &args),
        "assets.read" => {
            let path = text(&args, "path")?;
            let store = state.shared.store.clone().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
            let bytes = crate::plugin_v2::read_asset(&store, &state.shared.id, &state.shared.version, path)
                .ok_or_else(|| ApiError::not_found("no such asset"))?;
            Ok(json!({ "data": base64(&bytes) }))
        }
        "files.pick" => files::pick(state, &args),
        "files.save" => files::save(state, &args),
        "files.zip" | "files.unzip" => {
            state.before_long_call();
            not_counted(state, |state| files::packed(state, method, &args))
        }
        "files.pick_folder" => {
            let platform = state.shared.plugins.upgrade().and_then(|p| p.platform());
            let platform = platform.map(crate::plugins::HostPlatform);
            let platform = platform.as_ref().map(|p| p as &dyn craft_plugin_host::app::PluginPlatform);
            let request = state.shared.number();
            craft_plugin_host::folders::pick_folder(platform, &state.shared.id, request)
                .map_err(|e| ApiError::new(e.code, e.message))
        }
        "timers.after" | "timers.every" => {
            let ms = number(&args, "ms")?;
            let wait = Duration::from_secs_f64((ms / 1000.0).clamp(0.0, 86_400.0));
            // (a test's app may run plugins' timers sooner)
            #[cfg(test)]
            let wait = state.shared.plugins.upgrade().map_or(wait, |p| wait.mul_f64(p.timer_scale()));
            let wait = wait.max(LEAST_TIMER);
            let every = (method == "timers.every").then_some(wait);
            Ok(json!({ "timer": state.shared.set_timer(wait, every) }))
        }
        "timers.cancel" => Ok(json!({ "cancelled": state.shared.cancel_timer(whole(&args, "timer")?) })),
        "http.request" => http_request(state, &args),
        "jobs.start" | "jobs.cancel" | "jobs.list" => {
            crate::plugin_work::jobs_call(state, method, &args).map_err(|(code, why)| ApiError::new(code, why))
        }
        _ if method.starts_with("pictures.") => pictures::call(state, method, &args),
        "gpu.compute" => crate::plugin_work::compute(state, &args).map_err(|(code, why)| ApiError::new(code, why)),
        _ => Err(ApiError::new("unknown_method", format!("this app has no method `{method}`"))),
    }
}

/// A value of the app's own feature held (`app.hold { key, value }`) or let go (`app.release { key }`):
/// it lasts while the plugin runs, the app's usual coming back as it stops.
fn app_hold(state: &HostState, method: &str, args: &Value) -> Answer {
    let key = text(args, "key")?;
    let feature = crate::app_values::named(key).ok_or_else(|| ApiError::not_found(format!("no value `{key}`")))?;
    if method == "app.hold" && feature.kind == crate::app_values::Kind::Picture {
        let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
        let control = arg(args, "value").and_then(Value::as_str).unwrap_or_default();
        if !plugins.card_controls(&state.shared.id).iter().any(|c| takes_pictures(c, control)) {
            return Err(ApiError::bad(format!(
                "`value` is the key of a `file` control on the plugin's card that takes pictures, and `{control}` is none"
            )));
        }
    }
    let changed = {
        let mut registry = state.shared.registry();
        if method == "app.hold" {
            let value = arg(args, "value")
                .and_then(|v| feature.take(v))
                .ok_or_else(|| ApiError::bad(format!("`value` isn't one `{key}` takes: see app.values")))?;
            registry.held.insert(key.to_owned(), value.clone()) != Some(value)
        } else {
            registry.held.remove(key).is_some()
        }
    };
    if changed && let Some(plugins) = state.shared.plugins.upgrade() {
        plugins.held_changed();
    }
    mark(state);
    Ok(json!({}))
}

/// Whether `control` is the `file` control a plugin knows as `key`, one of pictures.
fn takes_pictures(control: &PluginControl, key: &str) -> bool {
    let picks = matches!(control, PluginControl::File { control } if control.accepts == PluginFileKind::Picture);
    picks && crate::plugins::short_key(control.key()) == key
}

/// The id the marks this plugin keeps with layers go by.
fn marks_owner(state: &HostState) -> Result<String, ApiError> {
    let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
    Ok(plugins.marks_id(&state.shared.id))
}

/// One of the generated methods (`app.canvas.<method>` on the artwork open, as one step of its
/// history, or `app.plugins.<method>`): its answer, or why it has none.
fn app_method(state: &mut HostState, method: &str, args: &Value) -> Answer {
    let unknown = || ApiError::new("unknown_method", format!("this app has no method `{method}`"));
    let answered = if let Some(name) = method.strip_prefix("app.canvas.") {
        let session = state.changing().ok_or_else(ApiError::no_document)?;
        crate::app_api::call_canvas(&session, name, args).ok_or_else(unknown)?
    } else {
        let name = method.strip_prefix("app.plugins.").ok_or_else(unknown)?;
        let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is ending"))?;
        crate::app_api::call_plugins(&plugins, name, args).ok_or_else(unknown)?
    };
    mark(state);
    answered.map_err(ApiError::bad)
}

/// A door opened (`doors.open { door }`) or closed (`doors.close { door }`): the copy of the plugin's
/// code its doors go through started again on those open, told its settings.
fn doors_change(state: &HostState, method: &str, args: &Value) -> Answer {
    let name = text(args, "door")?;
    let door =
        crate::plugin_run::Hook::door_named(name).ok_or_else(|| ApiError::not_found(format!("no door `{name}`")))?;
    let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
    let doors = {
        let registry = state.shared.registry();
        let mut doors = registry.doors.clone();
        if method == "doors.open" {
            if doors.contains(&door) {
                return Ok(json!({}));
            }
            doors.push(door);
        } else {
            if !doors.contains(&door) {
                return Ok(json!({}));
            }
            doors.retain(|d| *d != door);
        }
        doors
    };
    plugins.open_doors(&state.shared, doors).map_err(ApiError::refused)?;
    mark(state);
    Ok(json!({}))
}

/// Something the interface shows changed: it is woken once the message is done.
fn mark(state: &HostState) {
    state.shared.mark_dirty();
}

pub(crate) fn tool_name(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Paint => "paint",
        ToolKind::Erase => "erase",
        ToolKind::Smudge => "smudge",
    }
}

fn commands_list(state: &HostState) -> Answer {
    let listed = state.shared.plugins.upgrade().map(|p| p.commands()).unwrap_or_default();
    let listed: Vec<Value> = listed
        .into_iter()
        .map(|c| json!({ "name": c.name, "label": c.label, "group": c.group, "args": c.args }))
        .collect();
    Ok(Value::Array(listed))
}

/// Where a canvas point (`x`, `y`) shows in the window, if it does.
type WindowPoint = Box<dyn Fn(f32, f32) -> Option<(f32, f32)>>;

/// The window point where canvas point (`x`, `y`) shows in `session`, and the window's middle.
fn window_of(session: Option<&Arc<CanvasSession>>) -> (WindowPoint, (f32, f32)) {
    let Some(session) = session else { return (Box::new(|_, _| None), (0.0, 0.0)) };
    let st = session.shared.lock();
    let (w, h) = st.window_size;
    let view = st.view;
    let at = move |x: f32, y: f32| {
        let p = view?.to_screen().apply(procraft_engine::geom::Vec2::new(x, y));
        p.is_finite().then_some((p.x, p.y))
    };
    (Box::new(at), (w as f32 / 2.0, h as f32 / 2.0))
}

fn run_app_command(state: &HostState, name: &str, args: &Value) -> Answer {
    let session = state.reading();
    let (at, middle) = window_of(session.as_ref());
    let command = crate::commands::resolve(name, args, &at, middle).map_err(|why| match why {
        crate::commands::CommandRefused::Unknown => ApiError::not_found(format!("no command `{name}`")),
        crate::commands::CommandRefused::BadArguments => {
            ApiError::bad(format!("`{name}` was given arguments it can't take"))
        }
    })?;
    let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
    plugins.queue_command(command);
    mark(state);
    Ok(json!({ "queued": true }))
}

fn commands_run(state: &HostState, args: &Value) -> Answer {
    let name = text(args, "name")?;
    let given = arg(args, "args").cloned().unwrap_or(Value::Null);
    if name.contains(':') {
        let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
        return if plugins.run_plugin_command(name, given) {
            Ok(json!({ "queued": true }))
        } else {
            Err(ApiError::not_found(format!("no plugin that's on has the command `{name}`")))
        };
    }
    run_app_command(state, name, &given)
}

fn commands_register(state: &HostState, args: &Value) -> Answer {
    let name = text(args, "name")?;
    if !own_name(name) {
        return Err(ApiError::bad("a command's name is lowercase letters, digits, - and _"));
    }
    let label = state.shared.messages.text(labelled(args, "label", 60)?);
    let group = match opt_text(args, "group")? {
        Some(group) if plain(group, 40) => state.shared.messages.text(group.to_owned()),
        Some(_) => return Err(ApiError::bad("`group` isn't plain words")),
        None => crate::tr("Plugins").to_owned(),
    };
    let full = format!("{}:{name}", state.shared.id);
    {
        let mut registry = state.shared.registry();
        registry.commands.retain(|c| c.name != full);
        registry.commands.push(OwnCommand { name: full.clone(), label, group });
    }
    mark(state);
    Ok(json!({ "name": full }))
}

fn document_info(state: &HostState) -> Answer {
    let Some(session) = state.reading() else { return Ok(json!({ "open": false })) };
    let info = session.info();
    Ok(json!({ "open": true, "width": info.width, "height": info.height, "dpi": info.dpi, "revision": info.revision }))
}

fn layers_list(state: &HostState) -> Answer {
    let session = state.reading().ok_or_else(ApiError::no_document)?;
    let layers: Vec<Value> = session
        .layers()
        .into_iter()
        .map(|l| {
            let kind = match l.kind {
                crate::layers::LayerType::Paint if l.text => "text",
                crate::layers::LayerType::Paint if l.plugin_kind.is_some() => "plugin",
                crate::layers::LayerType::Paint => "paint",
                crate::layers::LayerType::Group => "group",
                crate::layers::LayerType::Mask => "mask",
            };
            json!({
                "id": l.id, "name": l.name, "kind": kind, "visible": l.visible, "opacity": l.opacity,
                "blend": l.blend, "alpha_lock": l.alpha_lock, "clipped": l.clipped, "locked": l.locked,
                "current": l.current, "parent": l.parent, "depth": l.depth, "reference": l.reference,
            })
        })
        .collect();
    Ok(Value::Array(layers))
}

fn layer_name(args: &Value) -> Result<Option<String>, ApiError> {
    match opt_text(args, "name")? {
        Some(name) if plain(name, 200) => Ok(Some(name.to_owned())),
        Some(_) => Err(ApiError::bad("`name` isn't plain words")),
        None => Ok(None),
    }
}

fn layers_add(state: &mut HostState, args: &Value) -> Answer {
    let name = layer_name(args)?;
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    let id = session.add_layer_quietly();
    if id == 0 {
        return Err(ApiError::refused("there's no room for another layer"));
    }
    if let Some(name) = name {
        session.rename_layer(id, name);
    }
    Ok(json!({ "id": id }))
}

/// The style of text as plugins say it: `{ "font": "sans-serif", "style": "Bold", "size": 52,
/// "kerning": 0.0, "tracking": 0.04, "leading": 0.15, "baseline": 0.0, "opacity": 1.0, "align":
/// "left", "underline": false, "all_caps": false, "vertical": false, "outline": false, "rgb":
/// 0xRRGGBB }`, every field optional: what is left out stays as it is.
fn style_changes(style: &Value) -> Result<TextLookChange, ApiError> {
    let Some(asked) = style.as_object() else { return Err(ApiError::bad("`style` is what to change of the look")) };
    let mut take = TextLookChange::default();
    let word = |name: &str| {
        asked.get(name).filter(|v| !v.is_null()).map(|v| v.as_str().ok_or_else(|| ApiError::bad(format!("`{name}` must be words")))).transpose()
    };
    let number = |name: &str, at_least: f64, at_most: f64| -> Result<Option<f32>, ApiError> {
        let Some(v) = asked.get(name).filter(|v| !v.is_null()) else { return Ok(None) };
        let n = v.as_f64().filter(|n| n.is_finite()).ok_or_else(|| ApiError::bad(format!("`{name}` must be a number")))?;
        if !(at_least..=at_most).contains(&n) {
            return Err(ApiError::bad(format!("`{name}` is {at_least} to {at_most}")));
        }
        Ok(Some(n as f32))
    };
    let flag = |name: &str| -> Result<Option<bool>, ApiError> {
        asked.get(name).filter(|v| !v.is_null()).map(|v| v.as_bool().ok_or_else(|| ApiError::bad(format!("`{name}` must be true or false")))).transpose()
    };
    if let Some(family) = word("font")? {
        take.changes.push(TextStyleChange::Font { family: family.to_owned() });
    }
    if let Some(name) = word("style")? {
        take.changes.push(TextStyleChange::Style { name: name.to_owned() });
    }
    if let Some(size) = asked.get("size").filter(|v| !v.is_null()) {
        let size = size
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0 && *n <= 4096.0)
            .ok_or_else(|| ApiError::bad("`size` is a positive size, 4096.0 at most"))?;
        take.changes.push(TextStyleChange::Size { size: size as f32 });
    }
    if let Some(value) = number("kerning", -1.0, 1.0)? {
        take.changes.push(TextStyleChange::Kerning { value });
    }
    if let Some(value) = number("tracking", -1.0, 1.0)? {
        take.changes.push(TextStyleChange::Tracking { value });
    }
    if let Some(value) = number("baseline", -1.0, 1.0)? {
        take.changes.push(TextStyleChange::Baseline { value });
    }
    if let Some(value) = number("opacity", 0.0, 1.0)? {
        take.changes.push(TextStyleChange::Opacity { value });
    }
    if let Some(rgb) = asked.get("rgb").filter(|v| !v.is_null()) {
        let rgb = rgb.as_u64().filter(|n| *n <= 0xFF_FFFF).ok_or_else(|| ApiError::bad("`rgb` is 0xRRGGBB"))?;
        let part = |shift: u64| ((rgb >> shift) & 0xFF) as f32 / 255.0;
        take.changes.push(TextStyleChange::Colour { r: part(16), g: part(8), b: part(8) });
    }
    if let Some(on) = flag("underline")? {
        take.changes.push(TextStyleChange::Underline { on });
    }
    if let Some(on) = flag("outline")? {
        take.changes.push(TextStyleChange::Outline { on });
    }
    take.align = asked.get("align").filter(|v| !v.is_null()).map(|v| match v.as_str() {
        Some("left") => Ok(TextAlign::Left),
        Some("center") => Ok(TextAlign::Center),
        Some("right") => Ok(TextAlign::Right),
        Some("justify") => Ok(TextAlign::Justify),
        _ => Err(ApiError::bad("`align` is left, center, right or justify")),
    }).transpose()?;
    take.vertical = flag("vertical")?;
    take.all_caps = flag("all_caps")?;
    take.leading = number("leading", -1.0, 1.0)?;
    Ok(take)
}

/// `style` as an answer says it: every look it has, whatever it is.
fn text_style_json(style: &LayerText) -> Value {
    let align = match style.align {
        TextAlign::Left => "left",
        TextAlign::Center => "center",
        TextAlign::Right => "right",
        TextAlign::Justify => "justify",
    };
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u32;
    let [r, g, b] = style.color;
    json!({
        "font": style.font, "style": style.style, "size": style.size,
        "kerning": style.kerning, "tracking": style.tracking, "leading": style.leading, "baseline": style.baseline,
        "opacity": style.opacity, "align": align, "underline": style.underline, "outline": style.outline,
        "vertical": style.vertical, "all_caps": style.all_caps,
        "rgb": (byte(r) << 16) | (byte(g) << 8) | byte(b),
    })
}

/// One stretch of a text's letters, its look and how many letters it covers.
fn text_run_json(run: &TextRun) -> Value {
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u32;
    let [r, g, b] = run.color;
    json!({
        "len": run.len, "font": run.font, "style": run.style, "size": run.size,
        "kerning": run.kerning, "tracking": run.tracking, "baseline": run.baseline,
        "opacity": run.opacity, "underline": run.underline, "outline": run.outline,
        "rgb": (byte(r) << 16) | (byte(g) << 8) | byte(b),
    })
}

/// The layers whose paint is under the canvas point (`x`, `y`), topmost first: each visible layer
/// painted there. Nothing open (no artwork, or the point off the canvas): an empty list.
fn layers_at(state: &mut HostState, args: &Value) -> Answer {
    let (x, y) = (number(args, "x")?, number(args, "y")?);
    let session = state.reading().ok_or_else(ApiError::no_document)?;
    let mut shown = Vec::new();
    let mut st = session.shared.lock();
    let at = st.view.and_then(|v| v.screen_to_canvas(Vec2::new(x as f32, y as f32)));
    if let Some(at) = at
        && at.x >= 0.0
        && at.y >= 0.0
        && at.x < st.doc.width() as f32
        && at.y < st.doc.height() as f32
    {
        let one = IRect::new(at.x as i32, at.y as i32, at.x as i32 + 1, at.y as i32 + 1);
        let layers = st.doc.layers().iter().rev().map(|l| (l.id, l.visible, l.kind)).collect::<Vec<_>>();
        for (id, visible, kind) in layers {
            if !visible || matches!(kind, LayerKind::Group | LayerKind::Mask) {
                continue;
            }
            if st.layer_part(id, one).is_some_and(|px| px.len() >= 4 && px[3] > 0) {
                shown.push(id.0);
            }
        }
    }
    Ok(json!({ "layers": shown }))
}

/// The style of the text layer `layer`: its look above (the first stretch's where its stretches
/// differ, `alike` false then), or with no `layer`, the style a new text starts with.
fn text_style_get(state: &HostState, args: &Value) -> Answer {
    let layer = opt_whole(args, "layer")?;
    let session = state.reading().ok_or_else(ApiError::no_document)?;
    match session.text_look_of(layer) {
        Some((look, alike, runs)) => {
            let mut said = json!({ "style": text_style_json(&look), "alike": alike });
            if !alike {
                said["runs"] = json!(runs.iter().map(text_run_json).collect::<Vec<_>>());
            }
            Ok(said)
        }
        None => match layer {
            Some(id) => {
                if session.layers().iter().any(|layer| layer.id == id) {
                    Err(ApiError::refused("that layer isn't a text layer"))
                } else {
                    Err(ApiError::not_found("no such layer"))
                }
            }
            None => Err(ApiError::not_found("no text has been styled yet")),
        },
    }
}

/// Text layer `layer`'s every stretch takes `style` (only what it sets); with no `layer`, the
/// style a new text starts with alone. `remember` has what results kept as that style; `select`
/// makes the layer the current one. One artwork change is one undo step.
fn text_style_set(state: &mut HostState, args: &Value) -> Answer {
    let layer = opt_whole(args, "layer")?;
    let style = arg(args, "style").ok_or_else(|| ApiError::bad("`style` is what to change of the look"))?;
    let take = style_changes(style)?;
    let remember = flag(args, "remember")?.unwrap_or(false);
    let select = flag(args, "select")?.unwrap_or(false);
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    if let Some(id) = layer
        && !session.layers().iter().any(|one| one.id == id)
    {
        return Err(ApiError::not_found("no such layer"));
    }
    let Some(look) = session.text_take_look(layer, take) else {
        return Err(ApiError::refused("the style couldn't be taken"));
    };
    if remember {
        session.text_keep_look(look);
    }
    if select
        && let Some(id) = layer
    {
        session.select_layer(id);
    }
    mark(state);
    Ok(json!({}))
}

/// Where a plugin's styles of text are kept in its storage: a key of the app's own (`storage.set`
/// won't take one).
const TEXT_PRESETS: &str = "app.text_presets";

/// The styles of text this plugin keeps, as its storage has them: by their own ids.
fn text_presets_kept(state: &HostState) -> Result<Map<String, Value>, ApiError> {
    let Ok(kept) = state.shared.kept.lock() else { return Err(ApiError::refused("storage is unavailable")) };
    Ok(kept.storage.get(TEXT_PRESETS).and_then(Value::as_object).cloned().unwrap_or_default())
}

/// The styles of text this plugin keeps are `presets`.
fn text_presets_keep(state: &HostState, presets: Map<String, Value>) -> Result<(), ApiError> {
    let Ok(mut kept) = state.shared.kept.lock() else { return Err(ApiError::refused("storage is unavailable")) };
    if presets.is_empty() {
        kept.storage.remove(TEXT_PRESETS);
    } else {
        kept.storage.insert(TEXT_PRESETS.to_owned(), Value::Object(presets));
    }
    if kept.bytes().len() > MOST_KEPT {
        return Err(ApiError::new("too_big", "a plugin stores at most 1 MiB"));
    }
    Ok(())
}

/// The styles of text this plugin keeps: each its id (the plugin's and its own, as one), its label
/// and its style, by their labels.
fn text_presets_list(state: &HostState) -> Answer {
    let kept = text_presets_kept(state)?;
    let mut presets = kept
        .into_iter()
        .filter_map(|(id, one)| {
            let label = one.get("label").and_then(Value::as_str).filter(|s| !s.is_empty())?;
            let style = one.get("style").filter(|s| s.is_object())?;
            Some((label.to_owned(), json!({ "id": format!("{}.{}", state.shared.id, id), "label": label, "style": style })))
        })
        .collect::<Vec<_>>();
    presets.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(json!({ "presets": presets.into_iter().map(|(_, one)| one).collect::<Vec<_>>() }))
}

/// A style's own id: `id` as the plugin's and its own (`its.own`), or its own alone. Error: `id`
/// is another plugin's.
fn own_preset_id<'a>(state: &HostState, args: &'a Value) -> Result<&'a str, ApiError> {
    let id = text(args, "id")?;
    Ok(id.strip_prefix(&format!("{}.", state.shared.id)).unwrap_or(id))
}

/// A style of text kept under `id`, named `label`: the style `style` asks for over the style a
/// new text starts with, or the style of the text layer `layer` when it is one look throughout,
/// or that style where neither is given. A style already there is replaced.
fn text_preset_save(state: &mut HostState, args: &Value) -> Answer {
    let id = text(args, "id")?;
    if !own_name(id) {
        return Err(ApiError::bad("`id` is lowercase letters and digits, with - and _, beginning with a letter"));
    }
    let id = id.to_owned();
    let label = labelled(args, "label", 60)?;
    let session = state.reading().ok_or_else(ApiError::no_document)?;
    let look = match (arg(args, "style"), opt_whole(args, "layer")?) {
        (Some(style), _) => crate::text::taken_look(session.text_new_look(), &style_changes(style)?),
        (None, Some(id)) => {
            let Some((look, alike, _)) = session.text_look_of(Some(id)) else {
                return Err(ApiError::not_found("no such layer"));
            };
            if !alike {
                return Err(ApiError::refused("that layer's letters have looks of their own; a style kept is one throughout"));
            }
            look
        }
        (None, None) => session
            .text_look_of(None)
            .map(|(look, _, _)| look)
            .ok_or_else(|| ApiError::not_found("no text has been styled yet"))?,
    };
    let mut kept = text_presets_kept(state)?;
    kept.insert(id, json!({ "label": label, "style": text_style_json(&look) }));
    text_presets_keep(state, kept)?;
    Ok(json!({}))
}

/// The style kept under `id` is gone. Only this plugin's styles: another's, or the app's, isn't.
fn text_preset_delete(state: &mut HostState, args: &Value) -> Answer {
    let id = own_preset_id(state, args)?.to_owned();
    let mut kept = text_presets_kept(state)?;
    if kept.remove(&id).is_none() {
        return Err(ApiError::not_found("no such style"));
    }
    text_presets_keep(state, kept)?;
    Ok(json!({ "removed": true }))
}

/// The style kept under `id` laid on the text layer `layer` (or the current one): `remember` has
/// what results kept as the style a new text starts with, `select` makes the layer the current
/// one. One artwork change is one undo step.
fn text_preset_apply(state: &mut HostState, args: &Value) -> Answer {
    let id = own_preset_id(state, args)?;
    let kept = text_presets_kept(state)?;
    let style = kept.get(id).and_then(|one| one.get("style").filter(|s| s.is_object())).ok_or_else(|| ApiError::not_found("no such style"))?;
    let take = style_changes(style)?;
    let layer = match opt_whole(args, "layer")? {
        Some(id) => id,
        None => state
            .reading()
            .ok_or_else(ApiError::no_document)?
            .layers()
            .iter()
            .find(|one| one.current)
            .map(|one| one.id)
            .ok_or_else(|| ApiError::not_found("no layer is current"))?,
    };
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    if !session.layers().iter().any(|one| one.id == layer) {
        return Err(ApiError::not_found("no such layer"));
    }
    let Some(look) = session.text_take_look(Some(layer), take) else {
        return Err(ApiError::refused("that layer can't be styled"));
    };
    if flag(args, "remember")?.unwrap_or(false) {
        session.text_keep_look(look);
    }
    if flag(args, "select")?.unwrap_or(false) {
        session.select_layer(layer);
    }
    mark(state);
    Ok(json!({}))
}

fn text_presets_change(state: &mut HostState, method: &str, args: &Value) -> Answer {
    match method {
        "text.presets.save" => text_preset_save(state, args),
        "text.presets.delete" => text_preset_delete(state, args),
        "text.presets.apply" => text_preset_apply(state, args),
        _ => unreachable!(),
    }
}

/// `change` made to layer `args.id`: an answer of whether it did.
fn with_layer(state: &mut HostState, args: &Value, change: impl FnOnce(&CanvasSession, u64) -> bool) -> Answer {
    let id = whole(args, "id")?;
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    if !session.layers().iter().any(|l| l.id == id) {
        return Err(ApiError::not_found("no such layer"));
    }
    Ok(json!({ "done": change(&session, id) }))
}

fn layers_set(state: &mut HostState, args: &Value) -> Answer {
    let id = whole(args, "id")?;
    let name = layer_name(args)?;
    let opacity = opt_number(args, "opacity")?;
    let blend = arg(args, "blend")
        .map(|b| {
            b.as_u64()
                .and_then(|b| u32::try_from(b).ok())
                .ok_or_else(|| ApiError::bad("`blend` is a blend mode's number"))
        })
        .transpose()?;
    let (visible, alpha_lock, clipped, locked) =
        (flag(args, "visible")?, flag(args, "alpha_lock")?, flag(args, "clipped")?, flag(args, "locked")?);
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    if !session.layers().iter().any(|l| l.id == id) {
        return Err(ApiError::not_found("no such layer"));
    }
    if let Some(name) = name {
        session.rename_layer(id, name);
    }
    if let Some(opacity) = opacity {
        session.set_layer_opacity(id, opacity.clamp(0.0, 1.0) as f32, true);
    }
    if let Some(blend) = blend {
        session.set_layer_blend(id, blend);
    }
    if let Some(on) = visible {
        session.set_layer_visible(id, on);
    }
    if let Some(on) = alpha_lock {
        session.set_layer_alpha_lock(id, on);
    }
    if let Some(on) = clipped {
        session.set_layer_clipped(id, on);
    }
    if let Some(on) = locked {
        session.set_layer_locked(id, on);
    }
    Ok(json!({}))
}

fn selection_set_rect(state: &mut HostState, args: &Value) -> Answer {
    use procraft_engine::geom::Vec2;
    use procraft_engine::selection::Mask;
    let (x, y, w, h) = (number(args, "x")?, number(args, "y")?, number(args, "w")?, number(args, "h")?);
    if w <= 0.0 || h <= 0.0 {
        return Err(ApiError::bad("a rectangle has a width and a height"));
    }
    let ellipse = flag(args, "ellipse")?.unwrap_or(false);
    let session = state.changing().ok_or_else(ApiError::no_document)?;
    let info = session.info();
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    let mask = if ellipse {
        let (cx, cy, rx, ry) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let points: Vec<Vec2> = (0..256)
            .map(|i| {
                let t = i as f32 / 256.0 * std::f32::consts::TAU;
                Vec2::new(cx + rx * t.cos(), cy + ry * t.sin())
            })
            .collect();
        Mask::polygon(info.width, info.height, &points)
    } else {
        Mask::rect(info.width, info.height, Vec2::new(x, y), Vec2::new(x + w, y + h))
    };
    session.plugin_set_selection(Some(mask));
    Ok(json!({}))
}

fn ui_menu_item(state: &HostState, args: &Value) -> Answer {
    let id = text(args, "id")?;
    if !valid_key(id) {
        return Err(ApiError::bad("a menu item's id is lowercase letters, digits and _"));
    }
    let label = state.shared.messages.text(labelled(args, "label", 40)?);
    let command = text(args, "command")?;
    if command.is_empty() || command.len() > 200 {
        return Err(ApiError::bad("`command` names a command"));
    }
    let place = match opt_text(args, "place")? {
        None => PluginPlace::Card,
        Some(name) => PluginPlace::named(name).ok_or_else(|| ApiError::bad(format!("no place `{name}`")))?,
    };
    // an icon drawn on the interface icons' 24-unit grid, filled even-odd, where the place shows
    // one (a toolbar button's, say)
    let icon = match opt_text(args, "icon")? {
        None => None,
        Some(icon) => Some(crate::plugin_icon::icon_path(&icon).ok_or_else(|| {
            ApiError::bad("`icon` is path data on the icons' 24-unit grid (0 to 24 each way)")
        })?),
    };
    let key = format!("{}.{id}", state.shared.id);
    // its own command by its name alone, or anyone's by its whole name
    let command = if command.contains(':') || crate::commands::is_app_command(command) {
        command.to_owned()
    } else {
        format!("{}:{command}", state.shared.id)
    };
    {
        let mut registry = state.shared.registry();
        let item = MenuItem { action: PluginAction { key: key.clone(), label, place, icon }, command };
        match registry.menu_items.iter_mut().find(|m| m.action.key == key) {
            Some(was) => *was = item,
            None => registry.menu_items.push(item),
        }
    }
    mark(state);
    Ok(json!({ "key": key }))
}

fn ui_quickmenu_item(state: &HostState, args: &Value) -> Answer {
    let id = text(args, "id")?;
    if !valid_key(id) {
        return Err(ApiError::bad("a QuickMenu item's id is lowercase letters, digits and _"));
    }
    let label = state.shared.messages.text(labelled(args, "label", 40)?);
    let command = text(args, "command")?;
    if command.is_empty() || command.len() > 200 {
        return Err(ApiError::bad("`command` names a command"));
    }
    let command = if command.contains(':') || crate::commands::is_app_command(command) {
        command.to_owned()
    } else {
        format!("{}:{command}", state.shared.id)
    };
    let item = crate::plugins::PluginQuickItem {
        id: id.to_owned(),
        plugin_id: state.shared.id.clone(),
        command,
        label,
    };
    {
        let mut registry = state.shared.registry();
        match registry.quick_menu_items.iter_mut().find(|m| m.plugin_id == state.shared.id && m.id == item.id) {
            Some(was) => *was = item,
            None => registry.quick_menu_items.push(item),
        }
    }
    mark(state);
    Ok(json!({ "key": format!("{}.{}", state.shared.id, id) }))
}

fn ui_show_panel(state: &HostState, args: &Value) -> Answer {
    let id = text(args, "id")?;
    if !own_name(id) {
        return Err(ApiError::bad("a panel's id is lowercase letters, digits, - and _"));
    }
    let title = text(args, "title")?;
    let rows = arg(args, "rows").and_then(Value::as_array).ok_or_else(|| ApiError::bad("`rows` is a list"))?;
    let ring = flag(args, "ring")?.unwrap_or(false);
    // it asks for the next key pressed, with `key_drags` modifier keys alone counting as one
    let drags = flag(args, "key_drags")?.unwrap_or(false);
    let key_press = flag(args, "key_press")?.unwrap_or(false);
    // shown again only if the person hasn't closed it meanwhile
    let closed = || state.shared.registry().panel.as_ref().is_none_or(|p| p.id != id);
    if flag(args, "if_open")?.unwrap_or(false) && closed() {
        return Ok(json!({ "shown": false }));
    }
    let card = state.shared.plugins.upgrade().map(|p| p.card_controls(&state.shared.id)).unwrap_or_default();
    // each row's key kept here, the rest drawn as version 1's panels are
    let mut keys = Vec::with_capacity(rows.len());
    let mut plain_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let mut row = row.as_object().cloned().ok_or_else(|| ApiError::bad("a row is an object"))?;
        // (a `control` row's key is the control it shows: nothing is told of it but its setting)
        let own = row.get("type").and_then(Value::as_str) == Some("control");
        let key = match if own { None } else { row.remove("key") } {
            None | Some(Value::Null) => None,
            Some(Value::String(key)) if own_name(&key) => Some(key),
            Some(_) => return Err(ApiError::bad("a row's key is lowercase letters, digits, - and _")),
        };
        keys.push(key);
        plain_rows.push(Value::Object(row));
    }
    let described = json!({ "title": title, "rows": plain_rows, "ring": ring, "key_press": key_press }).to_string();
    let session = state.reading();
    let brush = |key: i64| session.as_ref().and_then(|s| s.plugin_brush(key));
    // (a texture's alone: what the interfaces draw in a panel as a card does)
    let control = |key: &str| {
        let textures = card.iter().filter(|c| matches!(c, PluginControl::Texture { .. })).map(PluginControl::key);
        textures.into_iter().find(|kept| crate::plugins::short_key(kept) == key).map(str::to_owned)
    };
    let mut shows = crate::plugin_panel::read_panel_with(&described, &brush, &control)
        .ok_or_else(|| ApiError::bad("the panel doesn't hold up: see the rows a panel may have"))?;
    shows.localize(&state.shared.messages);
    {
        let mut registry = state.shared.registry();
        shows.at = if ring { registry.at } else { None };
        // (closed while it was read: it stays closed)
        if flag(args, "if_open")?.unwrap_or(false) && registry.panel.as_ref().is_none_or(|p| p.id != id) {
            return Ok(json!({ "shown": false }));
        }
        registry.panel = Some(ShownPanel { id: id.to_owned(), keys, shows, drags });
        registry.drawn = None;
        registry.web = None;
    }
    if let Some(plugins) = state.shared.plugins.upgrade() {
        plugins.claim_panel(&state.shared);
    }
    mark(state);
    Ok(json!({ "shown": true }))
}

/// `ui.draw_panel { id, title?, size }`: a panel it draws itself shown (in place of any panel it
/// showed), asked for its picture with a `draw` message. Shown again with the same id, it keeps
/// its picture until it draws anew.
fn ui_draw_panel(state: &HostState, args: &Value) -> Answer {
    let mut asked = craft_plugin_host::draw::read_panel(args).map_err(|e| ApiError::new(e.code, e.message))?;
    asked.title = asked.title.map(|title| state.shared.messages.text(title));
    let message = {
        let mut registry = state.shared.registry();
        registry.panel = None;
        registry.web = None;
        let drawn = match registry.drawn.take() {
            Some(mut was) if was.asked.id == asked.id => {
                (was.width, was.height) = (asked.width, asked.height);
                was.asked = asked;
                was
            }
            _ => crate::plugin_host::DrawnState::new(asked),
        };
        registry.drawn.insert(drawn).ask()
    };
    if let Some(message) = message {
        state.shared.post(message);
    }
    if let Some(plugins) = state.shared.plugins.upgrade() {
        plugins.claim_panel(&state.shared);
    }
    mark(state);
    Ok(json!({ "shown": true }))
}

/// `ui.web_panel { id, title?, html, size }`: a panel of its own page shown in the platform's web
/// view (in place of any panel it showed), the page a file in its assets. Shown again with the same
/// id, its page keeps what it was posted.
fn ui_web_panel(state: &HostState, args: &Value) -> Answer {
    let mut asked = craft_plugin_host::web::read_panel(args).map_err(|e| ApiError::new(e.code, e.message))?;
    asked.title = asked.title.map(|title| state.shared.messages.text(title));
    let shared = &state.shared;
    let store = shared.store.as_deref().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
    if crate::plugin_v2::read_asset(store, &shared.id, &shared.version, &asked.html).is_none() {
        return Err(ApiError::not_found(format!("its assets hold no page `{}`", asked.html)));
    }
    {
        let mut registry = shared.registry();
        registry.panel = None;
        registry.drawn = None;
        match registry.web.as_mut() {
            Some(was) if was.asked.id == asked.id => was.asked = asked,
            _ => registry.web = Some(crate::plugin_host::WebState::new(asked)),
        }
    }
    if let Some(plugins) = shared.plugins.upgrade() {
        plugins.claim_panel(shared);
    }
    mark(state);
    Ok(json!({ "shown": true }))
}

/// `ui.draw { panel, ops }`, on a `draw` message for that panel: its picture, shown once it holds
/// up (else the last good one stays, and the error says what doesn't). One answers each `draw`.
fn ui_draw(state: &HostState, args: &Value) -> Answer {
    let panel = text(args, "panel")?;
    let (next, problem) = {
        let mut registry = state.shared.registry();
        let drawn = registry.drawn.as_mut().filter(|d| d.asked.id == panel);
        let drawn = drawn.ok_or_else(|| ApiError::not_found(format!("no drawn panel `{panel}` shows")))?;
        if !drawn.on_draw || drawn.drew {
            return Err(ApiError::bad("`ui.draw` answers a `draw` message for its panel, once"));
        }
        drawn.drew = true;
        let next = drawn.drawing.answered(Some(args)).then(|| drawn.message());
        (next, drawn.drawing.problem().is_some())
    };
    if let Some(next) = next {
        state.shared.post(next);
    }
    if problem {
        // (read again for its error: only when it doesn't hold up)
        if let Err(e) = craft_plugin_host::draw::read(args) {
            return Err(ApiError::new(e.code, e.message));
        }
    }
    mark(state);
    Ok(json!({}))
}

/// A setting's value as a plugin is told it: a switch true or false, a slider its number.
pub(crate) fn setting_value(control: &PluginControl) -> Value {
    match control {
        PluginControl::Switch { control } => json!(control.on),
        PluginControl::Slider { control } => json!(control.value),
        // (a folder: whether one is chosen; the plugin reaches it through `files.*` by its key)
        PluginControl::Folder { control } => json!(control.location.is_some()),
        // (a file: whether one is picked; the copy behind its doors is handed it)
        PluginControl::File { control } => json!(control.chosen.is_some()),
        PluginControl::Texture { control } => json!(control.value),
        // (a colour is its sliders, told each by itself)
        PluginControl::Colour { .. } => Value::Null,
    }
}

fn ui_settings(state: &HostState, args: &Value) -> Answer {
    let rows = arg(args, "rows").and_then(Value::as_array).ok_or_else(|| ApiError::bad("`rows` is a list"))?;
    if rows.len() > 32 {
        return Err(ApiError::bad("a plugin has at most 32 settings"));
    }
    let id = &state.shared.id;
    let kept = state.shared.kept.lock().map(|k| k.settings.clone()).unwrap_or_default();
    let mut controls = Vec::with_capacity(rows.len());
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let short = text(row, "key")?;
        if !seen.insert(short.to_owned()) {
            return Err(ApiError::bad("each setting has a key of its own: lowercase letters, digits and _"));
        }
        let mut control = setting_row(id, row, rows, &kept)?;
        crate::i18n::with_languages(|languages| control.localize(&state.shared.messages, languages));
        controls.push(control);
    }
    // the rows kept, for its card while it is off
    if let Ok(mut kept) = state.shared.kept.lock()
        && kept.rows != *rows
    {
        kept.rows.clone_from(rows);
        kept.write(state.shared.store.as_deref(), id);
    }
    let doors = {
        let mut registry = state.shared.registry();
        registry.settings = controls;
        registry.doors.clone()
    };
    if !doors.is_empty()
        && let Some(plugins) = state.shared.plugins.upgrade()
    {
        plugins.open_doors(&state.shared, doors).map_err(ApiError::refused)?;
    }
    mark(state);
    Ok(json!({}))
}

/// Plugin `id`'s setting `row` as its card shows it, among all its `rows`: a `colour` standing for the
/// three sliders among them it names (`hue`, `saturation`, `brightness`), or as [`setting_control`]
/// has it.
fn setting_row(id: &str, row: &Value, rows: &[Value], kept: &Map<String, Value>) -> Result<PluginControl, ApiError> {
    if text(row, "type")? != "colour" {
        return setting_control(id, row, kept);
    }
    let short = text(row, "key")?;
    if !valid_key(short) {
        return Err(ApiError::bad("each setting has a key of its own: lowercase letters, digits and _"));
    }
    let named = [text(row, "hue")?, text(row, "saturation")?, text(row, "brightness")?];
    let is = |r: &&Value| r.get("key").and_then(Value::as_str).is_some_and(|key| named.contains(&key));
    let sliders = rows.iter().filter(is).filter(|r| r.get("type").and_then(Value::as_str) == Some("slider"));
    let sliders = sliders.map(|r| setting_control(id, r, kept)).collect::<Result<Vec<_>, _>>()?;
    let once = rows.iter().filter(|r| r.get("type").and_then(Value::as_str) == Some("colour")).all(|r| {
        let others = ["hue", "saturation", "brightness"].map(|part| r.get(part).and_then(Value::as_str));
        r.get("key").and_then(Value::as_str) == Some(short) || !others.iter().flatten().any(|k| named.contains(k))
    });
    let colour = PluginColour::of(
        format!("{id}.{short}"),
        labelled(row, "label", 40)?,
        named.map(|key| format!("{id}.{key}")),
        &sliders,
    );
    let control = colour.filter(|_| once).ok_or_else(|| {
        ApiError::bad(
            "a colour names three sliders of its own: `hue` 0 to 360, `saturation` and `brightness` within 0 to 1", // i18n: literal
        )
    })?;
    Ok(PluginControl::Colour { control: Box::new(control) })
}

/// Plugin `id`'s setting `row` (of `ui.settings`) as its card shows it, at the value `kept` for it if
/// there is one of its kind.
pub(crate) fn setting_control(id: &str, row: &Value, kept: &Map<String, Value>) -> Result<PluginControl, ApiError> {
    let short = text(row, "key")?;
    if !valid_key(short) {
        return Err(ApiError::bad("each setting has a key of its own: lowercase letters, digits and _")); // i18n: literal
    }
    let key = format!("{id}.{short}");
    let label = labelled(row, "label", 40)?;
    let was = kept.get(short);
    Ok(match text(row, "type")? {
        "switch" => {
            let starts = flag(row, "value")?.unwrap_or(false);
            let on = was.and_then(Value::as_bool).unwrap_or(starts);
            PluginControl::Switch { control: PluginSwitch { key, label, on, starts } }
        }
        "slider" => {
            let (least, most) = (number(row, "least")?, number(row, "most")?);
            let step = opt_number(row, "step")?.unwrap_or(1.0);
            if least >= most || step <= 0.0 || (most - least) / step > 100_000.0 {
                return Err(ApiError::bad("a slider runs from `least` to `most` in steps"));
            }
            let unit = opt_text(row, "unit")?.unwrap_or_default().to_owned();
            if !shows_plainly(&unit, 8) {
                return Err(ApiError::bad("`unit` is a few plain characters"));
            }
            // shown as its value times this (a share as a percentage), 1 to 1000
            let shown_times = opt_number(row, "shown_times")?.unwrap_or(1.0);
            if !(1.0..=1000.0).contains(&shown_times) {
                return Err(ApiError::bad("`shown_times` is 1 to 1000"));
            }
            // a word shown in place of its least value ("None")
            let at_least = match opt_text(row, "least_label")? {
                Some(words) if plain(words, 20) => Some(words.to_owned()),
                Some(_) => return Err(ApiError::bad("`least_label` is a word or two")),
                None => None,
            };
            let mut slider = PluginSlider {
                key,
                label,
                least: least as f32,
                most: most as f32,
                step: step as f32,
                value: 0.0,
                starts: 0.0,
                shown_times: shown_times as f32,
                unit,
                at_least,
                names: Vec::new(),
                live: false,
                // dragged in a small window over everything, rather than in its row
                lifts: flag(row, "lifts")?.unwrap_or(false),
                resets_to: None,
            };
            // what a double-tap on its knob sets it to; without one a double-tap does nothing
            slider.resets_to = opt_number(row, "default")?.map(|v| slider.stepped(v as f32));
            slider.starts = slider.stepped(opt_number(row, "value")?.unwrap_or(least) as f32);
            let value = was.and_then(Value::as_f64).map_or(slider.starts, |v| slider.stepped(v as f32));
            slider.value = value;
            PluginControl::Slider { control: slider }
        }
        other => return Err(ApiError::bad(format!("no kind of setting `{other}`: switch, slider or colour"))), // i18n: literal
    })
}

/// `value` set for plugin `id`'s setting `key` while it is off, as [`set_setting`] sets one while it
/// runs: kept in `store` for it, to read as it next starts. The value it is set to; none if it isn't
/// one of its settings or not of its kind.
pub(crate) fn set_kept_setting(store: Option<&Path>, id: &str, key: &str, value: Value) -> Option<Value> {
    let mut kept = Kept::read(store, id);
    let set = kept.set(id, key, &value)?;
    kept.write(store, id).then_some(set)
}

/// The same for plugin `shared` turned on and still starting, its settings not given yet: it reads
/// the value as it gives them.
pub(crate) fn set_starting_setting(shared: &HostShared, key: &str, value: &Value) -> Option<Value> {
    let mut kept = shared.kept.lock().ok()?;
    let set = kept.set(&shared.id, key, value)?;
    kept.write(shared.store.as_deref(), &shared.id).then_some(set)
}

/// The menu items plugin `shared` has now that it has started, kept for its card while it is off.
pub(crate) fn keep_items(shared: &HostShared) {
    let short = |key: &str| key.rsplit('.').next().unwrap_or_default().to_owned();
    let item = |a: &PluginAction| {
        let mut one = json!({ "key": short(&a.key), "label": a.label, "place": a.place.name() });
        if let Some(icon) = &a.icon {
            one["icon"] = json!(icon);
        }
        one
    };
    let items: Vec<Value> = shared.registry().menu_items.iter().take(MOST_ITEMS).map(|m| item(&m.action)).collect();
    if let Ok(mut kept) = shared.kept.lock()
        && kept.items != items
    {
        kept.items = items;
        kept.write(shared.store.as_deref(), &shared.id);
    }
}

/// A setting of plugin `shared` set from its card (kept under `key`): kept, and the plugin told.
/// The value it is set to; none if it isn't one of its settings.
pub(crate) fn set_setting(shared: &HostShared, key: &str, value: Value) -> Option<Value> {
    set_setting_told(shared, key, value, true)
}

/// The same; the plugin's own code told only if `tell` (not of what it set itself).
pub(crate) fn set_setting_told(shared: &HostShared, key: &str, value: Value, tell: bool) -> Option<Value> {
    let set = {
        let mut registry = shared.registry();
        let control = registry.settings.iter_mut().find(|c| c.key() == key)?;
        match (control, &value) {
            (PluginControl::Switch { control }, Value::Bool(on)) => control.on = *on,
            (PluginControl::Slider { control }, Value::Number(n)) => {
                control.value = control.stepped(n.as_f64().unwrap_or(f64::from(control.value)) as f32);
            }
            _ => return None,
        }
        let control = registry.settings.iter().find(|c| c.key() == key)?;
        setting_value(control)
    };
    let short = key.rsplit('.').next().unwrap_or_default().to_owned();
    if let Ok(mut kept) = shared.kept.lock() {
        kept.settings.insert(short.clone(), set.clone());
        kept.write(shared.store.as_deref(), &shared.id);
    }
    // its doors told it, by its place among the settings, as version 1's controls are
    let told = {
        let registry = shared.registry();
        let at = registry.settings.iter().position(|c| c.key() == key).filter(|_| !registry.doors.is_empty());
        at.and_then(|at| Some((at, registry.settings.get(at)?.number())))
    };
    if let (Some((at, number)), Some(plugins)) = (told, shared.plugins.upgrade()) {
        plugins.tell_doors(&shared.id, at, number);
    }
    if tell {
        shared.post(json!({ "type": "setting", "key": short, "value": set }));
    }
    Some(set)
}

fn storage_change(state: &HostState, method: &str, args: &Value) -> Answer {
    let key = text(args, "key")?;
    if key.is_empty() || key.len() > 200 {
        return Err(ApiError::bad("`key` is 1 to 200 characters"));
    }
    let Ok(mut kept) = state.shared.kept.lock() else { return Err(ApiError::refused("storage is unavailable")) };
    let before = kept.storage.get(key).cloned();
    if method == "storage.set" {
        kept.storage.insert(key.to_owned(), arg(args, "value").cloned().unwrap_or(Value::Null));
    } else {
        kept.storage.remove(key);
    }
    if kept.bytes().len() > MOST_KEPT {
        match before {
            Some(was) => kept.storage.insert(key.to_owned(), was),
            None => kept.storage.remove(key),
        };
        return Err(ApiError::new("too_big", "a plugin stores at most 1 MiB"));
    }
    if !kept.write(state.shared.store.as_deref(), &state.shared.id) {
        return Err(ApiError::refused("it couldn't be kept"));
    }
    Ok(json!({}))
}

/// `call` made, its time not counted against the message's: the app's own work (a document
/// opened and written out, a folder of another app's reached) is no mistake of the plugin's.
fn not_counted(state: &mut HostState, call: impl FnOnce(&HostState) -> Answer) -> Answer {
    let started = std::time::Instant::now();
    let answer = call(state);
    state.not_counted(started.elapsed());
    answer
}

/// What the shared host's file methods need of this app for plugin `state`: its folders granted,
/// the app's way into them, its own folder and a scratch one beside it; `f` given them.
fn with_folders(state: &HostState, f: impl FnOnce(&craft_plugin_host::folders::FolderCall<'_>) -> Answer) -> Answer {
    let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
    let store = state.shared.store.as_deref().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
    let grants = plugins.folder_grants(&state.shared.id);
    let access =
        plugins.folder_access().map(|plain| crate::folders::HostAccess { plain, paths: plugins.folder_path_access() });
    let scratch = store.join(&state.shared.id).join(crate::plugin_file::PASSING);
    let data = data_folder(store, &state.shared.id);
    let at = craft_plugin_host::folders::FolderCall {
        grants: &grants,
        access: access.as_ref().map(|a| a as &dyn craft_plugin_host::folders::FolderAccess),
        scratch: &scratch,
        data: Some(data.as_path()),
        storage: &AppStorage,
    };
    f(&at)
}

/// `method` on a folder granted to the plugin (a `folder` control on its card, by its key), or a
/// file copied between its folders: through the shared host, and the app's way into folders.
fn folder_call(state: &HostState, method: &str, args: &Value) -> Answer {
    with_folders(state, |at| {
        craft_plugin_host::folders::call(method, args, at).map_err(|e| ApiError::new(e.code, e.message))
    })
}

fn content_digest(mut file: impl std::io::Read) -> std::io::Result<u64> {
    let mut buffer = [0u8; 64 * 1024];
    let mut hash = 0x9E37_79B9_7F4A_7C15u64;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        for byte in buffer.iter().take(count) {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    Ok(hash ^ (hash >> 31))
}

fn folder_digest(state: &HostState, args: &Value) -> Answer {
    with_folders(state, |at| {
        let place = craft_plugin_host::folders::Place::of(args, at).map_err(|e| ApiError::new(e.code, e.message))?;
        let (path, _passing) = place.local(at.scratch).map_err(|e| ApiError::new(e.code, e.message))?;
        let file = std::fs::File::open(path).map_err(|e| ApiError::refused(e.to_string()))?;
        let digest = content_digest(file).map_err(|e| ApiError::refused(e.to_string()))?;
        Ok(json!({ "digest": digest }))
    })
}

/// `method` on the artworks (`gallery.list`, `document.export`, `gallery.import`): through the
/// shared host, the artworks as `documents.rs` reaches them.
fn documents_call(state: &HostState, method: &str, args: &Value) -> Answer {
    let plugins = state.shared.plugins.upgrade().ok_or_else(|| ApiError::refused("the app is closing"))?;
    let folders = plugins.folders();
    let documents = crate::documents::AppDocuments { folders: &folders, open: state.shared.artwork() };
    with_folders(state, |at| {
        craft_plugin_host::documents::call(method, args, Some(&documents), at)
            .map_err(|e| ApiError::new(e.code, e.message))
    })
}

/// Where `args.path` is in the plugin's own folder: never out of it.
fn data_path(state: &HostState, args: &Value) -> Result<PathBuf, ApiError> {
    let path = text(args, "path")?;
    if !safe_path(path) {
        return Err(ApiError::bad("a path is plain names, `/` between them, inside the plugin's folder"));
    }
    let store = state.shared.store.as_deref().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
    Ok(data_folder(store, &state.shared.id).join(path))
}

fn files_list(state: &HostState, args: &Value) -> Answer {
    let store = state.shared.store.as_deref().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
    let folder = match opt_text(args, "path")? {
        Some(path) if safe_path(path) => data_folder(store, &state.shared.id).join(path),
        Some(_) => return Err(ApiError::bad("a path is plain names inside the plugin's folder")),
        None => data_folder(store, &state.shared.id),
    };
    let mut listed = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&folder) {
        for entry in entries.flatten().take(MOST_LISTED) {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            // (what is being written beside a file)
            if name.starts_with('.') {
                continue;
            }
            let meta = entry.metadata().ok();
            listed.push(json!({
                "name": name,
                "folder": meta.as_ref().is_some_and(std::fs::Metadata::is_dir),
                "size": meta.map_or(0, |m| m.len()),
            }));
        }
    }
    Ok(Value::Array(listed))
}

fn http_request(state: &HostState, args: &Value) -> Answer {
    let url = text(args, "url")?;
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.len() > craft_plugin_host::network::LONGEST_URL
    {
        return Err(ApiError::bad("`url` is an http or https address"));
    }
    let method = opt_text(args, "method")?.unwrap_or("GET").to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS") {
        return Err(ApiError::bad("no such method"));
    }
    let headers: Vec<(String, String)> = match arg(args, "headers") {
        None => Vec::new(),
        Some(Value::Object(headers)) => headers
            .iter()
            .map(|(name, value)| {
                value
                    .as_str()
                    .map(|v| (name.clone(), v.to_owned()))
                    .ok_or_else(|| ApiError::bad("a header's value is text"))
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(ApiError::bad("`headers` is an object")),
    };
    let body = match opt_text(args, "body")? {
        Some(body) => unbase64(body).ok_or_else(|| ApiError::bad("`body` is base64"))?,
        None => Vec::new(),
    };
    if body.len() > MOST_FILE {
        return Err(ApiError::new("too_big", "the body is too big"));
    }
    let (plugins, platform) = state
        .shared
        .plugins
        .upgrade()
        .and_then(|p| p.platform().map(|platform| (p, platform)))
        .ok_or_else(|| ApiError::unsupported("this app can't make requests for plugins yet"))?;
    // made only once the person let it, to the domains its manifest names
    let store = state.shared.store.as_deref().ok_or_else(|| ApiError::unsupported("no plugin folder"))?;
    let (name, domains) =
        plugins.network_of(&state.shared.id).ok_or_else(|| ApiError::new("not_allowed", "this plugin isn't listed"))?;
    let check = craft_plugin_host::network::check(&AppStorage, store, &state.shared.id, &domains, url);
    if check == craft_plugin_host::network::Check::Asking {
        plugins.network_asked(&name);
    }
    if let Some(error) = check.error() {
        return Err(ApiError::new(error.code, error.message));
    }
    drop(plugins);
    let request = state.shared.number();
    let asked = craft_plugin_host::app::Request { method, url: url.to_owned(), headers, body };
    let shared = Arc::downgrade(&state.shared);
    let spawned = std::thread::Builder::new().name("plugin request".into()).spawn(move || {
        let message = fetched(platform, &domains, request, asked);
        if let Some(shared) = shared.upgrade() {
            shared.post(message);
        }
    });
    spawned.map_err(|_| ApiError::refused("the request couldn't start"))?;
    Ok(json!({ "request": request }))
}

/// The `http` message plugin request `request` comes back as: made through `platform` (which
/// follows no redirect), each redirect followed only to an address within `domains`
/// (`craft_plugin_host::network::follow`), with the address its answer came from.
pub(crate) fn fetched(
    platform: Arc<dyn crate::plugins::PluginPlatform>,
    domains: &[String],
    request: u64,
    asked: craft_plugin_host::app::Request,
) -> Value {
    use craft_plugin_host::app::PluginPlatform as _;
    let platform = crate::plugins::HostPlatform(platform);
    let followed = craft_plugin_host::network::follow(domains, asked, |hop| platform.fetch(hop));
    let answer = followed.response;
    let headers: Map<String, Value> =
        answer.headers.into_iter().map(|(name, value)| (name.to_ascii_lowercase(), Value::String(value))).collect();
    let mut message = json!({
        "type": "http", "request": request, "status": answer.status, "headers": headers,
        "body": base64(&answer.body), "url": followed.url,
    });
    if let (Some(error), Some(m)) = (answer.error, message.as_object_mut()) {
        m.insert("error".into(), Value::String(error));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_digest_matches_folder_notes_across_multiple_chunks() {
        assert_eq!(content_digest(&b"cat"[..]).unwrap(), 3614926429796791838);
        assert_eq!(content_digest(&vec![b'a'; 150_000][..]).unwrap(), 3604223473299198850);
    }

    #[test]
    fn a_setting_s_slider_lifts_and_goes_back_only_as_its_row_says() {
        let row = |more: Value| {
            let mut row = json!({ "type": "slider", "key": "size", "label": "Size", "least": 0, "most": 1, "step": 0.1, "value": 0.2 });
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            match setting_control("a.b", &row, &Map::new()) {
                Ok(PluginControl::Slider { control }) => Ok((control.lifts, control.resets_to)),
                Ok(other) => panic!("{other:?}"),
                Err(e) => Err(e),
            }
        };
        assert_eq!(row(json!({})).unwrap(), (false, None));
        assert_eq!(row(json!({ "lifts": true, "default": 0.5 })).unwrap(), (true, Some(0.5)));
        assert_eq!(row(json!({ "default": 7 })).unwrap(), (false, Some(1.0)), "kept to its range");
        assert!(row(json!({ "default": "half" })).is_err() && row(json!({ "lifts": 1 })).is_err());
    }

    #[test]
    fn a_plugin_is_told_which_interface_shows_full_until_the_app_says_pocket() {
        use crate::plugins::{PluginInterface, Plugins};
        // no app around it (the desktop's and the iPad's hosts say nothing): full
        assert_eq!(call(&mut crate::plugin_host::tests::state(), "app.interface", Value::Null).unwrap(), json!("full"));
        let plugins = Plugins::new();
        let shared = crate::plugin_host::HostShared::new(
            "jane.test".into(),
            "1.0.0".into(),
            None,
            Arc::downgrade(&plugins),
            Default::default(),
        );
        let mut state = crate::plugin_host::tests::state_of(shared);
        assert_eq!(call(&mut state, "app.interface", Value::Null).unwrap(), json!("full"));
        plugins.set_interface(PluginInterface::Pocket);
        assert_eq!(call(&mut state, "app.interface", Value::Null).unwrap(), json!("pocket"));
        plugins.set_interface(PluginInterface::Full);
        assert_eq!(call(&mut state, "app.interface", json!({})).unwrap(), json!("full"));
    }

    #[test]
    fn base64_goes_there_and_back() {
        for bytes in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0, 255, 128, 7]] {
            let text = base64(bytes);
            assert_eq!(unbase64(&text).unwrap(), bytes, "{text}");
        }
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(unbase64("Zm9v YmE=").unwrap(), b"fooba");
        assert!(unbase64("Zm9v*").is_none());
    }

    /// The functions the language-neutral description (docs/plugins/procraft-plugin.wit) gives
    /// through `call`, as methods: `interface.function`, in snake_case.
    fn described() -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/plugins/procraft-plugin.wit");
        let text = std::fs::read_to_string(path).unwrap();
        let mut methods = Vec::new();
        let mut interface = String::new();
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix("interface ").and_then(|l| l.strip_suffix(" {")) {
                interface = name.to_owned();
            } else if let Some((name, _)) = line.split_once(": func(") {
                // its own core functions, and what the plugin exports, aren't methods
                if !matches!(interface.as_str(), "pixels" | "masks" | "guest") {
                    let name = name.trim_start_matches('%').replace('-', "_");
                    let dotted = match interface.as_str() {
                        "text-style" if name.starts_with("presets_") => format!("text.presets.{}", name.strip_prefix("presets_").unwrap()),
                        "text-style" => format!("text.style.{name}"),
                        _ => format!("{}.{}", interface, name),
                    };
                    methods.push(dotted);
                }
            }
        }
        methods
    }

    #[test]
    fn every_method_the_interface_describes_is_one_the_app_answers() {
        let methods = described();
        assert!(methods.len() > 40, "{methods:?}");
        let mut state = crate::plugin_host::tests::state();
        for method in &methods {
            if let Err(e) = call(&mut state, method, Value::Null) {
                assert_ne!(e.code, "unknown_method", "{method} is described but the app doesn't answer it");
            }
        }
        assert_eq!(call(&mut state, "layers.explode", Value::Null).unwrap_err().code, "unknown_method");
    }

    #[test]
    fn own_names_are_plain() {
        assert!(own_name("add-grid") && own_name("a_1"));
        assert!(!own_name("Add") && !own_name("1a") && !own_name("a.b") && !own_name("") && !own_name(&"a".repeat(41)));
    }

    #[test]
    fn what_a_plugin_stores_is_kept_whole_and_read_again() {
        let dir = std::env::temp_dir().join(format!("procraft-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut kept = Kept::default();
        kept.storage.insert("count".into(), json!(3));
        kept.settings.insert("spacing".into(), json!(24.0));
        assert!(kept.write(Some(&dir), "jane.grid"));
        let read = Kept::read(Some(&dir), "jane.grid");
        assert_eq!(read.storage.get("count"), Some(&json!(3)));
        assert_eq!(read.settings.get("spacing"), Some(&json!(24.0)));
        // nothing left beside it
        let names: Vec<String> = std::fs::read_dir(dir.join("jane.grid"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["storage.json"]);
        // a file that doesn't read is nothing kept
        std::fs::write(dir.join("jane.grid").join("storage.json"), b"{").unwrap();
        assert!(Kept::read(Some(&dir), "jane.grid").storage.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A style's field as it was given: numbers are kept as the app's own (f32), so near enough.
    fn whole_or_near(got: &Value, want: &Value, what: &str) {
        match (got.as_f64(), want.as_f64()) {
            (Some(a), Some(b)) if want.as_u64() == Some(b as u64) && b > 1.0 => {
                // an rgb gone through the colour's own conversion, a step of it wide at most
                assert!((a - b).abs() < 100.0, "{what}: {a} beside {b}");
            }
            (Some(a), Some(b)) => assert!((a - b).abs() < 1e-5, "{what}: {a} beside {b}"),
            _ => assert_eq!(got, want, "{what}"),
        }
    }

    fn text_state() -> (crate::plugin_host::HostState, std::sync::Arc<crate::CanvasSession>, std::sync::Arc<crate::plugins::Plugins>) {
        let plugins = crate::plugins::Plugins::new();
        let shared = crate::plugin_host::HostShared::new(
            "jane.text".into(),
            "1.0.0".into(),
            None,
            Arc::downgrade(&plugins),
            Default::default(),
        );
        let state = crate::plugin_host::tests::state_of(shared);
        let session = crate::tests::session(400, 400).expect("a headless GPU");
        plugins.take_up_artwork(&session);
        (state, session, plugins)
    }

    /// A text layer's pixels, all the canvas's work done first.
    fn layer_pixels(session: &std::sync::Arc<crate::CanvasSession>, id: u64) -> Vec<u8> {
        let mut st = session.shared.lock();
        st.flush();
        let gpu = st.gpu.clone().unwrap();
        st.canvas.as_ref().unwrap().read_layer(&gpu, procraft_engine::document::LayerId(id)).unwrap()
    }

    fn a_layer_with_text(session: &std::sync::Arc<crate::CanvasSession>) -> u64 {
        crate::add_text_font(include_bytes!("../../../android/app/src/main/assets/fonts/Inter-Regular.ttf").to_vec());
        let hello = crate::text::tests::text("Hello");
        let id = session.text_begin(None, hello.clone()).unwrap();
        session.set_text(crate::TextInfo { text: "Hello there".to_owned(), ..hello }).unwrap();
        assert!(session.draw_text_into_layer());
        session.text_end(true);
        id
    }

    #[test]
    fn a_style_of_text_is_kept_read_and_taken() {
        let (mut state, session, _plugins) = text_state();
        // nothing styled yet
        assert_eq!(call(&mut state, "text.style.get", json!({})).unwrap_err().code, "not_found");
        // one kept: its size, colour and spacing, and nothing forgotten
        call(&mut state, "text.style.set", json!({ "style": { "size": 32.0, "rgb": 0xFF0000, "tracking": 0.05 } })).unwrap();
        let said = call(&mut state, "text.style.get", json!({})).unwrap();
        assert_eq!(said["alike"], json!(true));
        assert_eq!(said["style"]["size"], json!(32.0));
        assert_eq!(said["style"]["rgb"], json!(0xFF0000));
        assert!((said["style"]["tracking"].as_f64().unwrap() - 0.05).abs() < 1e-5);
        // the next new text takes every part of it
        let next = session.new_text_placed(crate::text::tests::text(""), 400.0, 400.0, 2.0);
        assert_eq!(next.size, 32.0);
        assert_eq!(next.tracking, 0.05);
        assert_eq!((next.r * 255.0).round() as u32, 0xFF);
        // out of range, or the wrong kind: refused
        assert_eq!(call(&mut state, "text.style.set", json!({ "style": { "size": 0.0 } })).unwrap_err().code, "bad_arguments");
        assert_eq!(call(&mut state, "text.style.set", json!({ "style": { "tracking": 2.0 } })).unwrap_err().code, "bad_arguments");
        assert_eq!(call(&mut state, "text.style.set", json!({ "style": { "rgb": (0xFFFFFF_u32 as f64 + 1.0) } })).unwrap_err().code, "bad_arguments");
        assert_eq!(call(&mut state, "text.style.set", json!({ "style": { "align": "middle" } })).unwrap_err().code, "bad_arguments");
    }

    #[test]
    fn the_whole_last_style_is_kept_and_said_whole() {
        let (mut state, session, _plugins) = text_state();
        crate::add_text_font(include_bytes!("../../../android/app/src/main/assets/fonts/Inter-Regular.ttf").to_vec());
        let whole = json!({
            "font": "inter", "style": "Regular", "size": 21.0, "kerning": 0.25, "tracking": -0.5,
            "leading": 0.75, "baseline": 0.1, "opacity": 0.5, "align": "center", "underline": true,
            "outline": false, "vertical": true, "all_caps": true, "rgb": 0x123456,
        });
        call(&mut state, "text.style.set", json!({ "style": whole })).unwrap();
        let said = call(&mut state, "text.style.get", json!({})).unwrap();
        assert_eq!(said["alike"], json!(true));
        for (key, want) in whole.as_object().unwrap() {
            whole_or_near(&said["style"][key.as_str()], want, &format!("{key} kept whole"));
        }
        // a new text starts with it: nothing forgotten
        let next = session.new_text_placed(crate::text::tests::text(""), 400.0, 400.0, 2.0);
        assert_eq!((next.size, next.kerning, next.tracking, next.leading, next.baseline), (21.0, 0.25, -0.5, 0.75, 0.1));
        assert_eq!((next.underline, next.vertical, next.all_caps, next.opacity), (true, true, true, 0.5));
        assert_eq!((next.r * 255.0).round() as u32, 0x12);
    }

    #[test]
    fn a_preset_of_the_whole_style_is_kept_taken_and_the_same() {
        let (mut state, session, _plugins) = text_state();
        crate::add_text_font(include_bytes!("../../../android/app/src/main/assets/fonts/Inter-Regular.ttf").to_vec());
        let id = a_layer_with_text(&session);
        let whole = json!({
            "font": "inter", "style": "Regular", "size": 18.0, "kerning": -0.25, "tracking": 0.5,
            "leading": 0.15, "baseline": 0.2, "opacity": 0.75, "align": "right", "underline": false,
            "outline": true, "vertical": false, "all_caps": true, "rgb": 0xABCDEF,
        });
        call(&mut state, "text.presets.save", json!({ "id": "whole", "label": "Whole", "style": whole })).unwrap();
        let listed = call(&mut state, "text.presets.list", json!({})).unwrap();
        let kept = &listed["presets"][0];
        assert_eq!(kept["label"], json!("Whole"));
        assert_eq!(kept["id"], json!("jane.text.whole"));
        for (key, want) in whole.as_object().unwrap() {
            whole_or_near(&kept["style"][key.as_str()], want, &format!("{key} kept whole in the preset"));
        }
        // taken onto the layer, its letters, place and width staying
        call(&mut state, "text.presets.apply", json!({ "id": "jane.text.whole", "layer": id })).unwrap();
        let said = call(&mut state, "text.style.get", json!({ "layer": id })).unwrap();
        assert_eq!(said["alike"], json!(true));
        for (key, want) in whole.as_object().unwrap() {
            whole_or_near(&said["style"][key.as_str()], want, &format!("{key} taken whole onto the layer"));
        }
    }

    #[test]
    fn a_text_layer_is_styled_and_read_back() {
        let (mut state, session, _plugins) = text_state();
        crate::add_text_font(include_bytes!("../../../android/app/src/main/assets/fonts/Inter-Regular.ttf").to_vec());
        let id = a_layer_with_text(&session);
        let before = layer_pixels(&session, id);
        // one part taken, the rest kept, its pixels drawn again
        call(&mut state, "text.style.set", json!({ "layer": id, "style": { "size": 12.0 } })).unwrap();
        let said = call(&mut state, "text.style.get", json!({ "layer": id })).unwrap();
        assert_eq!(said["alike"], json!(true));
        assert_eq!(said["style"]["size"], json!(12.0));
        assert_eq!(said["style"]["font"], json!("inter"));
        assert_ne!(layer_pixels(&session, id), before, "the pixels drawn again");
        // a layer that isn't text any more: refused
        let plain = call(&mut state, "layers.add", json!({ "name": "Plain" })).unwrap()["id"].as_u64().unwrap();
        let err = call(&mut state, "text.style.get", json!({ "layer": plain })).unwrap_err();
        assert_eq!(err.code, "refused");
    }

    #[test]
    fn styles_of_text_are_saved_listed_taken_back_and_deleted() {
        let (mut state, session, _plugins) = text_state();
        let id = a_layer_with_text(&session);
        // saved from the layer, and by its own style
        call(&mut state, "text.presets.save", json!({ "id": "heading", "label": "Heading", "layer": id })).unwrap();
        call(&mut state, "text.presets.save", json!({ "id": "small", "label": "Small", "style": { "size": 8.0 } })).unwrap();
        // taken back onto the layer
        call(&mut state, "text.presets.apply", json!({ "id": "small", "layer": id })).unwrap();
        let said = call(&mut state, "text.style.get", json!({ "layer": id })).unwrap();
        assert_eq!(said["style"]["size"], json!(8.0));
        // listed, by their labels, their ids the plugin's and their own
        let listed = call(&mut state, "text.presets.list", json!({})).unwrap();
        let presets = listed["presets"].as_array().unwrap();
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0]["label"], json!("Heading"));
        assert_eq!(presets[0]["id"], json!("jane.text.heading"));
        assert_eq!(presets[1]["id"], json!("jane.text.small"));
        // a mixed-run layer without a style of its own: refused
        // gone; one not there, or another plugin's, isn't
        assert_eq!(call(&mut state, "text.presets.delete", json!({ "id": "jane.text.small" })).unwrap(), json!({ "removed": true }));
        assert_eq!(call(&mut state, "text.presets.delete", json!({ "id": "jane.text.small" })).unwrap_err().code, "not_found");
        assert_eq!(call(&mut state, "text.presets.apply", json!({ "id": "jane.text.small", "layer": id })).unwrap_err().code, "not_found");
    }

    #[test]
    fn layers_under_a_point_are_said_topmost_first() {
        let (mut state, session, _plugins) = text_state();
        crate::add_text_font(include_bytes!("../../../android/app/src/main/assets/fonts/Inter-Regular.ttf").to_vec());
        let words = crate::text::tests::text("Hi");
        let id = session.text_begin(None, words).unwrap();
        session.set_text(crate::TextInfo { text: "Hello there".to_owned(), ..crate::text::tests::text("Hi") }).unwrap();
        assert!(session.draw_text_into_layer());
        session.text_end(true);
        // where a letter is, on the canvas, as the window has it
        let (wide, _tall) = { let st = session.shared.lock(); (st.doc.width(), st.doc.height()) };
        let pixels = layer_pixels(&session, id);
        let at = pixels.chunks(4).enumerate().find(|(_, px)| px[3] > 0).map(|(at, _)| {
            let (x, y) = ((at as u32 % wide) as f32, (at as u32 / wide) as f32);
            (x + 0.5, y + 0.5)
        });
        let Some((x, y)) = at else { panic!("the text drawn") };
        assert_eq!(call(&mut state, "layers.at", json!({ "x": x, "y": y })), Ok(json!({ "layers": [id] })));
        // nowhere painted: none
        assert_eq!(call(&mut state, "layers.at", json!({ "x": 395.0, "y": 395.0 })).unwrap(), json!({ "layers": [] }));
    }

    #[test]
    fn fill_selection_fills_the_selected_layer_and_ends_the_selection() {
        let (mut state, session, _plugins) = text_state();
        let layer = |id: u64| {
            let pixels = layer_pixels(&session, id);
            let (wide, _) = { let st = session.shared.lock(); (st.doc.width(), st.doc.height()) };
            let at = ((6 * wide + 6) * 4) as usize;
            pixels[at..at + 3].to_vec()
        };
        // nothing selected: refused
        assert_eq!(call(&mut state, "fill.selection", json!({})).unwrap_err().code, "refused");
        // a layer with a rectangle selected, filled white
        let id = call(&mut state, "layers.add", json!({})).unwrap()["id"].as_u64().unwrap();
        call(&mut state, "layers.select", json!({ "id": id })).unwrap();
        call(&mut state, "selection.set_rect", json!({ "x": 2, "y": 2, "w": 10, "h": 10 })).unwrap();
        call(&mut state, "fill.selection", json!({ "colour": 0xFFFFFF })).unwrap();
        assert_eq!(layer(id), vec![255, 255, 255], "white inside the selection");
        // the selection ended with the fill, as Color Fill ends it
        assert_eq!(call(&mut state, "selection.get", json!({})).unwrap()["active"], json!(false));
        // the paint colour where none is given: red set, red filled
        call(&mut state, "colour.set", json!({ "rgb": 0xFF0000 })).unwrap();
        call(&mut state, "selection.set_rect", json!({ "x": 2, "y": 2, "w": 10, "h": 10 })).unwrap();
        call(&mut state, "fill.selection", json!({})).unwrap();
        assert_eq!(layer(id), vec![255, 0, 0], "red inside the selection");
        // a whole colour too big is refused
        assert_eq!(call(&mut state, "fill.selection", json!({ "colour": 0x1FF_FFFF })).unwrap_err().code, "bad_arguments");
    }

    #[test]
    fn a_menu_item_has_a_place_an_icon_is_checked_and_kept() {
        let (mut state, _session, _plugins) = text_state();
        // an icon of its own, in a place of the app's own
        call(&mut state, "ui.menu_item", json!({
            "id": "white_out", "label": "White-out", "command": "white-out",
            "place": "selection", "icon": "M0 0h24v24H0z",
        }))
        .unwrap();
        let (place, icon) = {
            let registry = state.shared.registry();
            let item = registry.menu_items.iter().find(|m| m.action.key == "jane.text.white_out").unwrap();
            (item.action.place, item.action.icon.clone())
        };
        assert_eq!(place, crate::plugins::PluginPlace::SelectionTool);
        assert_eq!(icon.as_deref(), Some("M0 0L24 0L24 24L0 24Z"), "the icon kept as it is written by the app");
        // no icon, none kept; a place this app doesn't have is refused
        call(&mut state, "ui.menu_item", json!({ "id": "plain", "label": "Plain", "command": "plain" })).unwrap();
        let icon = {
            let registry = state.shared.registry();
            registry.menu_items.iter().find(|m| m.action.key == "jane.text.plain").unwrap().action.icon.clone()
        };
        assert_eq!(icon, None);
        assert_eq!(
            call(&mut state, "ui.menu_item", json!({ "id": "far", "label": "Far", "command": "far", "place": "nowhere" }))
                .unwrap_err()
                .code,
            "bad_arguments"
        );
        // an icon that doesn't hold up is refused
        assert_eq!(
            call(&mut state, "ui.menu_item", json!({ "id": "drawn", "label": "Drawn", "command": "drawn", "icon": "M300 0" }))
                .unwrap_err()
                .code,
            "bad_arguments"
        );
    }
}