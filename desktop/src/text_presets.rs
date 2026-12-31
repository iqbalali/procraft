//! Text presets' list, as the Android app's: the looks of text kept by name, one taken onto text
//! as it is — the QuickMenu's Text presets lists them where the menu was opened, and the style
//! sheet's dropdown hangs them from its row. A tap elsewhere, or Escape, closes the list. With a
//! [`Managing`] given, the list keeps them instead: each is renamed as its name is typed, or
//! deleted at its trash.

use crate::look::{Look, Weight, argb, text};
use egui::{Rect, vec2};
use procraft_core::{TextPreset, tr};

const SHEET: u32 = 0xFF373737;
const ROW: u32 = 0xFF2E2E2E;
const INK: u32 = 0xFFC5C5C5;
const TITLE_INK: u32 = 0xFFC4C4C4;
/// The panel, its title and its rows (as the pickers are measured): 220 wide, corners 30, a title
/// 55.5 tall, rows 47 tall on a 50 pitch, 8.5 in from the sides, and 10 clear of the foot.
const WIDTH: f32 = 220.0;
const TITLE: f32 = 55.5;
const ROW_HEIGHT: f32 = 47.0;
const ROW_GAP: f32 = 3.0;
const ROW_INSET: f32 = 8.5;
const CORNER_CLEAR: f32 = 10.0;
const MARGIN: f32 = 8.0;
const HANG: f32 = 14.0;

/// The list kept as its presets are looked after: each renamed as its name is typed, or deleted.
pub struct Managing<'a> {
    pub rename: &'a mut dyn FnMut(String, String),
    pub delete: &'a mut dyn FnMut(String),
}

/// The dropdown's chevron, at the row's end but for the cog beside it.
pub fn chevron_rect(row: Rect) -> Rect {
    Rect::from_center_size(egui::pos2(row.right() - 16.0 - 22.0 - 20.0 - 8.0, row.center().y), vec2(22.0, 22.0))
}

/// The cog, at the row's very end, past the dropdown's chevron.
pub fn gear_rect(row: Rect) -> Rect {
    Rect::from_center_size(egui::pos2(row.right() - 16.0 - 12.0, row.center().y), vec2(24.0, 24.0))
}

/// The list of `looks` hung from the `anchor`'s rect, kept in the window. Whether it is done: a
/// look was taken, or a tap elsewhere (or Escape) closed it.
pub fn show(ctx: &egui::Context, anchor: egui::Rect, looks: &[TextPreset], look: &mut Look, mut take: impl FnMut(&TextPreset)) -> bool {
    show_with(ctx, anchor, looks, look, &mut take, None)
}

/// The list as [`show`] hangs it, or, with `manage`, keeps it: a preset's name typed there renames
/// it, its trash deletes it.
pub fn show_with(
    ctx: &egui::Context,
    anchor: egui::Rect,
    looks: &[TextPreset],
    look: &mut Look,
    mut take: impl FnMut(&TextPreset),
    mut manage: Option<&mut Managing<'_>>,
) -> bool {
    // Escape closes it, as a tap beside it does
    if crate::ui::escape(ctx) {
        return true;
    }
    let screen = ctx.content_rect();
    let height = TITLE + looks.len() as f32 * (ROW_HEIGHT + ROW_GAP) + CORNER_CLEAR;
    // as wide as what it hangs from (a dropdown row spans the sheet; a cog is small), at least
    // WIDTH, and touching it: hanging from its foot, or, when there is no room below, above it
    let width = anchor.width().max(WIDTH).min(screen.width() - 2.0 * MARGIN);
    let below = anchor.bottom() + height <= screen.bottom() - MARGIN;
    let left = (anchor.center().x - width / 2.0)
        .clamp(screen.left() + MARGIN, (screen.right() - width - MARGIN).max(screen.left() + MARGIN));
    let top = if below { anchor.bottom() } else { anchor.top() - height };
    let panel = egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
    let mut done = false;
    let mut taken = None;
    // the name being typed (which preset's id, and as it stands), kept between the frames
    let renaming = egui::Id::unique("text presets renaming");
    let mut typed = ctx.memory(|m| m.data.get_temp::<(String, String)>(renaming));
    egui::Area::new(egui::Id::unique("text presets")).fixed_pos(screen.min).order(egui::Order::Tooltip).show(
        ctx,
        |ui| {
            // a tap anywhere outside closes it
            if ui.allocate_rect(screen, egui::Sense::click()).clicked() {
                done = true;
            }
            let painter = ui.painter();
            let shadow = egui::epaint::Shadow { offset: [0, 4], blur: 24, spread: 0, ..Default::default() };
            painter.add(shadow.as_shape(panel, 30.0));
            painter.rect_filled(panel, 30.0, argb(SHEET));
            let header = egui::Rect::from_min_size(panel.min, egui::vec2(width, TITLE));
            text(
                painter,
                egui::pos2(header.left() + 21.0, header.top() + 15.0),
                egui::Align2::LEFT_TOP,
                tr(if manage.is_some() { "Manage presets" } else { "Text presets" }),
                19.3,
                Weight::Bold,
                argb(TITLE_INK),
            );
            let painter = ui.painter_at(panel);
            for (k, preset) in looks.iter().enumerate() {
                let row = egui::Rect::from_min_size(
                    egui::pos2(header.left() + ROW_INSET, header.bottom() + ROW_GAP + ROW_HEIGHT * k as f32),
                    egui::vec2(width - 2.0 * ROW_INSET, ROW_HEIGHT),
                );
                painter.rect_filled(row, ROW_HEIGHT / 2.0, argb(ROW));
                if let Some(manage) = &mut manage {
                    // the preset's name typed as it stands (kept between the frames), and its
                    // trash beside it
                    let name = match &typed {
                        Some((id, name)) if *id == preset.id => name.clone(),
                        _ => preset.label.clone(),
                    };
                    let mut name = name;
                    let field = Rect::from_min_size(
                        egui::pos2(row.left() + 16.0, row.center().y - 14.0),
                        egui::vec2(row.width() - 16.0 - 44.0, 28.0),
                    );
                    ui.put(
                        field,
                        egui::TextEdit::singleline(&mut name)
                            .id(egui::Id::unique("text preset name").with(preset.id.clone()))
                            .frame(egui::Frame::NONE)
                            .desired_width(field.width()),
                    );
                    if name != preset.label && !name.trim().is_empty() {
                        (manage.rename)(preset.id.clone(), name.clone());
                    }
                    typed = Some((preset.id.clone(), name));
                    let trash = Rect::from_center_size(egui::pos2(row.right() - 8.0 - 14.0, row.center().y), vec2(28.0, 28.0));
                    look.icon_on(ui, &painter, &crate::icons::TRASH, trash.center(), 22.0, argb(INK));
                    if ui.interact(trash, ui.scope_id().with(("text preset trash", k)), egui::Sense::click()).clicked() {
                        (manage.delete)(preset.id.clone());
                    }
                } else {
                    text(
                        &painter,
                        egui::pos2(16.0 + row.left(), row.center().y),
                        egui::Align2::LEFT_CENTER,
                        &preset.label,
                        15.1,
                        Weight::Regular,
                        argb(INK),
                    );
                    if ui.interact(row, ui.scope_id().with(("text preset", k)), egui::Sense::click()).clicked() {
                        taken = Some(preset.clone());
                    }
                }
            }
        },
    );
    ctx.memory_mut(|m| {
        if let Some((id, name)) = typed {
            m.data.insert_temp(renaming, (id, name));
        } else {
            m.data.remove::<(String, String)>(renaming);
        }
    });
    if let Some(preset) = taken {
        take(&preset);
        return true;
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    fn preset(id: &str, label: &str) -> TextPreset {
        TextPreset {
            id: id.to_owned(),
            label: label.to_owned(),
            look: procraft_core::TextPresetLook {
                run: procraft_core::TextRunInfo {
                    len: 0, font: String::new(), style: String::new(), size: 12.0, kerning: 0.0, tracking: 0.0,
                    baseline: 0.0, opacity: 1.0, underline: false, outline: false, r: 0.0, g: 0.0, b: 0.0,
                },
                align: procraft_core::TextAlignment::Left,
                vertical: false,
                all_caps: false,
                leading: 0.0,
            },
        }
    }

    /// The rects the icons stand at, as the style sheet's row lays them out (a row 300 wide).
    #[test]
    fn icons_ordered_dropdown_then_cog() {
        let row = Rect::from_min_size(egui::pos2(100.0, 100.0), vec2(300.0, 40.0));
        let (chevron, gear) = (chevron_rect(row), gear_rect(row));
        // both stand in the row, the chevron first and the cog at its very end
        assert!(row.contains_rect(chevron) && row.contains_rect(gear));
        assert!(chevron.right() < gear.left(), "the dropdown's chevron comes before the cog");
        assert!((row.right() - 16.0 - gear.right()).abs() < 0.01, "the cog ends 16 in from the row's end");
    }

    /// A preset's row tapped is the preset taken.
    #[test]
    fn a_row_tapped_is_taken() {
        let ctx = egui::Context::default();
        let looks = [preset("1", "Preset 1"), preset("2", "Preset 2")];
        let anchor = Rect::from_min_size(egui::pos2(200.0, 300.0), vec2(400.0, 40.0));
        // where the list hangs and its first row stands: as wide as the anchor it hangs from,
        // touching its foot
        let width = anchor.width().max(WIDTH);
        let panel = Rect::from_min_size(
            egui::pos2(anchor.center().x - width / 2.0, anchor.bottom()),
            vec2(width, TITLE + 2.0 * (ROW_HEIGHT + ROW_GAP) + CORNER_CLEAR),
        );
        let first = Rect::from_min_size(
            egui::pos2(panel.left() + ROW_INSET, panel.top() + TITLE + ROW_GAP),
            vec2(width - 2.0 * ROW_INSET, ROW_HEIGHT),
        );
        let at = first.center();
        let taken = std::rc::Rc::new(std::cell::RefCell::new(None));
        let done_log = std::rc::Rc::new(std::cell::RefCell::new(Vec::<bool>::new()));
        let (told, done_log) = (taken.clone(), done_log.clone());
        let mut look = crate::look::Look::default();
        let mut frames = |events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let (told, done_log) = (told.clone(), done_log.clone());
            let mut out = ctx.run_pass(input, |ctx| {
                let done = show(ctx, anchor, &looks, &mut look, |preset| *told.borrow_mut() = Some(preset.clone()));
                done_log.borrow_mut().push(done);
            });
            out.textures_delta.clear();
        };
        // a first pass for egui's hit-testing to warm up, then over the row, pressed, let go
        frames(vec![]);
        frames(vec![Event::PointerMoved(at)]);
        frames(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        assert!(taken.borrow().is_none(), "nothing taken before the click is let go");
        frames(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        println!("done log: {:?}", done_log.borrow());
        assert_eq!(taken.borrow().as_ref().map(|p| p.id.clone()).as_deref(), Some("1"));
    }

    /// A tap beside the list closes it without taking one.
    #[test]
    fn a_tap_beside_closes_it() {
        let ctx = egui::Context::default();
        let looks = [preset("1", "Preset 1")];
        let anchor = Rect::from_min_size(egui::pos2(200.0, 100.0), vec2(400.0, 40.0));
        let taken = std::rc::Rc::new(std::cell::RefCell::new(None));
        let told = taken.clone();
        let mut look = crate::look::Look::default();
        let mut frames = |events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let told = told.clone();
            let mut out = ctx.run_pass(input, |ctx| {
                let done = show(ctx, anchor, &looks, &mut look, |preset| *told.borrow_mut() = Some(preset.clone()));
                if done {
                    assert!(told.borrow().is_none(), "closed without taking one");
                }
            });
            out.textures_delta.clear();
        };
        let beside = egui::pos2(60.0, 60.0);
        frames(vec![]);
        frames(vec![Event::PointerMoved(beside)]);
        frames(vec![Event::PointerButton { pos: beside, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        frames(vec![Event::PointerButton { pos: beside, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        assert!(taken.borrow().is_none());
    }
}
