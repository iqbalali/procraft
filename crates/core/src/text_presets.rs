//! The looks of text kept by name, the same in every app: the app names a file, each change is
//! written to it as it happens, and the next start finds the presets however this run ends
//! (closed, put away, or killed outright, which runs nothing of the app's on the way out). The
//! style sheet's dropdown and the QuickMenu's text presets picker list them; taking one onto text
//! lays its look whole onto the letters chosen (or what is typed next) and its own ways onto the
//! text.
//!
//! A preset is one look throughout: the letters' look as [`TextRunInfo`] says it, and the text's
//! own — its alignment, whether it runs down, every letter capital, and the space between its
//! lines. Nothing of where the text sits or what it says is kept.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use procraft_engine::document::TextAlign;

use crate::text::{TextAlignment, TextLookChange, TextRunInfo};
use crate::text_runs::TextStyleChange;

/// A look of text kept under a name, to be taken onto text as it is.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TextPreset {
    /// Its own id, kept apart from its name so it can be taken or deleted however its name changes.
    pub id: String,
    /// The name it is listed under.
    pub label: String,
    /// The look itself.
    pub look: TextPresetLook,
}

/// The look of a preset, kept whole: every letter's look (as [`TextRunInfo`] says it, its `len`
/// unused) and the text's own ways.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct TextPresetLook {
    pub run: TextRunInfo,
    pub align: TextAlignment,
    pub vertical: bool,
    pub all_caps: bool,
    /// The space between the lines, a fraction of the size, -1..1.
    pub leading: f32,
}

/// The presets of text kept at the file the app names.
#[derive(uniffi::Object)]
pub struct KeptTextPresets {
    kept: Arc<Kept>,
}

struct Kept {
    state: Mutex<Vec<TextPreset>>,
    file: Option<PathBuf>,
}

impl KeptTextPresets {
    fn with(file: Option<PathBuf>, presets: Vec<TextPreset>) -> Self {
        KeptTextPresets { kept: Arc::new(Kept { state: Mutex::new(presets), file }) }
    }

    fn state(&self) -> MutexGuard<'_, Vec<TextPreset>> {
        self.kept.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The presets written to the file, if there is one.
    fn write(&self, presets: &[TextPreset]) {
        let Some(file) = &self.kept.file else { return };
        let saved = Saved { presets: presets.iter().map(SavedOne::of).collect() };
        let text = match serde_json::to_string(&saved) {
            Ok(text) => text,
            Err(e) => {
                log::error!("keeping the text presets: {e}");
                return;
            }
        };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = crate::project::write_atomically(file, |tmp| {
            crate::storage::write(tmp, text).map_err(|e| crate::project::file_error(crate::message!("saving"), e))
        });
        if let Err(e) = written {
            log::error!("the text presets not kept: {e}");
        }
    }
}

#[uniffi::export]
impl KeptTextPresets {
    /// Presets kept only while the app runs, starting with none.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::with(None, Vec::new()))
    }

    /// The presets kept at `path`, as the app last left them; read leniently (no file, or one that
    /// isn't a whole list of presets, is none). Each change is written there.
    #[uniffi::constructor]
    pub fn open(path: String) -> Arc<Self> {
        let file = PathBuf::from(&path);
        let presets = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
            .map(|saved| saved.presets.iter().filter_map(SavedOne::preset).collect())
            .unwrap_or_default();
        Arc::new(Self::with(Some(file), presets))
    }

    /// The presets kept at `path` as [`KeptTextPresets::open`] opens them, as one store for the
    /// whole run: every interface of the app that asks for that path gets the same presets, with
    /// no write to wait for between them. The first ask opens them; they stay open for the rest of
    /// the run.
    #[uniffi::constructor]
    pub fn shared(path: String) -> Arc<Self> {
        static OPEN: Mutex<Vec<(PathBuf, Arc<KeptTextPresets>)>> = Mutex::new(Vec::new());
        let file = PathBuf::from(&path);
        let mut open = OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, presets)) = open.iter().find(|(at, _)| *at == file) {
            return presets.clone();
        }
        let presets = KeptTextPresets::open(path);
        open.push((file, presets.clone()));
        presets
    }

    /// The presets, by their names the way a person counts them (`Preset 2` before `Preset 10`).
    pub fn list(&self) -> Vec<TextPreset> {
        let mut presets = self.state().clone();
        presets.sort_by(|a, b| order(&a.label, &b.label));
        presets
    }

    /// `look` kept as a new preset, named for itself (`Preset 1`, then `Preset 2`, and so on: the
    /// first number no preset has). The preset as it is now.
    pub fn save(&self, look: TextPresetLook) -> TextPreset {
        let mut presets = self.state();
        let mut n = 1;
        while presets.iter().any(|one| one.id == n.to_string()) {
            n += 1;
        }
        let id = n.to_string();
        while presets.iter().any(|one| one.label == format!("Preset {n}")) {
            n += 1;
        }
        let label = format!("Preset {n}");
        let preset = TextPreset { id, label, look };
        presets.push(preset.clone());
        self.write(&presets);
        preset
    }

    /// The preset whose id is `id` is gone; nothing when there is no such one.
    pub fn delete(&self, id: String) {
        let mut presets = self.state();
        let before = presets.len();
        presets.retain(|one| one.id != id);
        if presets.len() != before {
            self.write(&presets);
        }
    }

    /// The preset whose id is `id` is kept under the `label` given (an empty one leaves it as it
    /// is); whether there was such a preset to name.
    pub fn rename(&self, id: String, label: String) -> bool {
        let label = label.trim().to_owned();
        if label.is_empty() {
            return false;
        }
        let mut presets = self.state();
        let Some(one) = presets.iter_mut().find(|one| one.id == id) else { return false };
        one.label = label;
        self.write(&presets);
        true
    }
}

/// `take` on any text: the preset's letters' look laid onto the letters and its own ways onto the
/// text, each part of it a change of its own.
pub(crate) fn look_change(look: &TextPresetLook) -> TextLookChange {
    TextLookChange {
        changes: run_changes(&look.run),
        align: Some(align_of(look.align)),
        vertical: Some(look.vertical),
        all_caps: Some(look.all_caps),
        leading: Some(look.leading),
    }
}

/// The changes that take a preset's letters' look onto letters: one for every part of it.
pub fn run_changes(run: &TextRunInfo) -> Vec<TextStyleChange> {
    vec![
        TextStyleChange::Font { family: run.font.clone() },
        TextStyleChange::Style { name: run.style.clone() },
        TextStyleChange::Size { size: run.size },
        TextStyleChange::Kerning { value: run.kerning },
        TextStyleChange::Tracking { value: run.tracking },
        TextStyleChange::Baseline { value: run.baseline },
        TextStyleChange::Opacity { value: run.opacity },
        TextStyleChange::Underline { on: run.underline },
        TextStyleChange::Outline { on: run.outline },
        TextStyleChange::Colour { r: run.r, g: run.g, b: run.b },
    ]
}

fn align_of(align: TextAlignment) -> TextAlign {
    match align {
        TextAlignment::Left => TextAlign::Left,
        TextAlignment::Center => TextAlign::Center,
        TextAlignment::Right => TextAlign::Right,
        TextAlignment::Justify => TextAlign::Justify,
    }
}

/// A name's place among others the way a person counts them: by the number at the end where both
/// have one (`Preset 2` before `Preset 10`), else by the words themselves.
fn order(a: &str, b: &str) -> std::cmp::Ordering {
    match (trailing_number(a), trailing_number(b)) {
        (Some(a), Some(b)) => a.cmp(&b).then_with(|| a.cmp(&b)),
        _ => a.cmp(b),
    }
}

/// The number a name ends in, if any (`Preset 12` is 12).
fn trailing_number(label: &str) -> Option<u64> {
    let digits = label.trim_end().rsplit_once(' ')?.1;
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then(|| digits.parse().ok())?
}

/// The presets as the file keeps them.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    #[serde(default)]
    presets: Vec<SavedOne>,
}

/// One preset as the file keeps it: its id and name, and its look flat.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedOne {
    id: String,
    label: String,
    /// The typeface's family and style names.
    font: String,
    style: String,
    /// Letter height, canvas pixels.
    size: f32,
    /// Fractions of the size, -1..1.
    kerning: f32,
    tracking: f32,
    /// The space between the lines, a fraction of the size.
    leading: f32,
    baseline: f32,
    align: String,
    vertical: bool,
    all_caps: bool,
    /// The letters' colour, sRGB 0..1.
    red: f32,
    green: f32,
    blue: f32,
    opacity: f32,
    underline: bool,
    outline: bool,
}

impl SavedOne {
    fn of(preset: &TextPreset) -> Self {
        let look = &preset.look;
        let run = &look.run;
        let align = match look.align {
            TextAlignment::Left => "left",
            TextAlignment::Center => "center",
            TextAlignment::Right => "right",
            TextAlignment::Justify => "justify",
        };
        let part = |c: f32| c.clamp(0.0, 1.0);
        SavedOne {
            id: preset.id.clone(),
            label: preset.label.clone(),
            size: run.size,
            kerning: run.kerning,
            tracking: run.tracking,
            leading: look.leading,
            baseline: run.baseline,
            align: align.to_owned(),
            vertical: look.vertical,
            all_caps: look.all_caps,
            red: part(run.r),
            green: part(run.g),
            blue: part(run.b),
            opacity: run.opacity,
            underline: run.underline,
            outline: run.outline,
            font: run.font.clone(),
            style: run.style.clone(),
        }
    }

    /// The preset a saved one says, if it is there whole enough to be one.
    fn preset(&self) -> Option<TextPreset> {
        let align = match self.align.as_str() {
            "left" => TextAlignment::Left,
            "center" => TextAlignment::Center,
            "right" => TextAlignment::Right,
            "justify" => TextAlignment::Justify,
            _ => return None,
        };
        let part = |at: f32| at.clamp(0.0, 1.0);
        let run = TextRunInfo {
            len: 0,
            font: self.font.clone(),
            style: self.style.clone(),
            size: self.size,
            kerning: self.kerning,
            tracking: self.tracking,
            baseline: self.baseline,
            opacity: self.opacity,
            underline: self.underline,
            outline: self.outline,
            r: part(self.red),
            g: part(self.green),
            b: part(self.blue),
        };
        Some(TextPreset {
            id: self.id.clone(),
            label: self.label.clone(),
            look: TextPresetLook {
                run,
                align,
                vertical: self.vertical,
                all_caps: self.all_caps,
                leading: self.leading,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("procraft-text-presets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    fn look(size: f32, r: f32) -> TextPresetLook {
        TextPresetLook {
            run: TextRunInfo {
                len: 7,
                font: "sans-serif".into(),
                style: "Book".into(),
                size,
                kerning: 0.0,
                tracking: -0.04,
                baseline: 0.1,
                opacity: 1.0,
                underline: false,
                outline: true,
                r,
                g: 0.5,
                b: 1.0,
            },
            align: TextAlignment::Center,
            vertical: false,
            all_caps: true,
            leading: 0.15,
        }
    }

    #[test]
    fn a_look_saved_is_named_for_itself_and_kept_for_the_next_start() {
        let dir = dir("kept");
        let file = std::path::Path::new(&dir).join("text-presets.json");
        let kept = KeptTextPresets::open(file.to_string_lossy().into_owned());
        assert!(kept.list().is_empty(), "a first start");
        let first = kept.save(look(52.0, 0.0));
        assert_eq!(first.label, "Preset 1");
        let second = kept.save(look(24.0, 1.0));
        assert_eq!(second.label, "Preset 2");
        assert_eq!(second.look, look(24.0, 1.0), "the look kept whole");
        assert_eq!(second.look.run.tracking, -0.04);
        assert_eq!(second.look.run.r, 1.0, "the colour kept whole");
        assert_eq!(second.look.align, TextAlignment::Center);
        assert!(second.look.all_caps);
        assert_eq!(second.look.leading, 0.15);
        drop(kept);

        let again = KeptTextPresets::open(file.to_string_lossy().into_owned());
        let kept = again.list();
        assert_eq!(kept.len(), 2);
        assert_eq!((kept[0].label.as_str(), kept[1].label.as_str()), ("Preset 1", "Preset 2"));
        // a preset keeps no count of the letters it covers: its run's len comes back 0
        let mut round_tripped = look(24.0, 1.0);
        round_tripped.run.len = 0;
        assert_eq!(kept[1].look, round_tripped);
        drop(again);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_preset_deleted_lets_its_name_be_kept_again() {
        let kept = KeptTextPresets::new();
        let first = kept.save(look(52.0, 0.0));
        kept.save(look(24.0, 1.0));
        kept.delete(first.id);
        assert_eq!(kept.list().len(), 1);
        assert_eq!(kept.save(look(10.0, 0.5)).label, "Preset 1", "the name free again");
    }

    #[test]
    fn presets_are_listed_by_name_the_way_a_person_counts() {
        let kept = KeptTextPresets::new();
        for _ in 0..10 {
            kept.save(look(12.0, 0.0));
        }
        let labels: Vec<String> = kept.list().into_iter().map(|one| one.label).collect();
        assert_eq!(
            labels,
            [
                "Preset 1",
                "Preset 2",
                "Preset 3",
                "Preset 4",
                "Preset 5",
                "Preset 6",
                "Preset 7",
                "Preset 8",
                "Preset 9",
                "Preset 10"
            ]
        );
    }

    #[test]
    fn a_file_cut_short_or_damaged_keeps_the_presets_there_whole() {
        let dir = dir("damaged");
        let file = std::path::Path::new(&dir).join("text-presets.json");
        let kept = KeptTextPresets::open(file.to_string_lossy().into_owned());
        kept.save(look(52.0, 0.0));
        drop(kept);
        // a write cut off half-way: read as none, and the next change writes whole
        std::fs::write(&file, b"{\"presets\":[{\"id\":\"1\"}").unwrap();
        let kept = KeptTextPresets::open(file.to_string_lossy().into_owned());
        assert!(kept.list().is_empty());
        assert_eq!(kept.save(look(8.0, 0.0)).label, "Preset 1");
        drop(kept);
        let again = KeptTextPresets::open(file.to_string_lossy().into_owned());
        assert_eq!(again.list().len(), 1);
        drop(again);
        let _ = std::fs::remove_dir_all(dir);
    }
}
