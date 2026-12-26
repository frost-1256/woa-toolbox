//! Fonts, colours and the few widgets that all views share.
//!
//! The interface is black and white. Colour only ever means a state: green, amber, red.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Label, Margin, Response,
    RichText, Sense, Stroke, TextStyle, Theme, Ui, vec2,
};
use woa_core::doctor::Status;

const BOLD: &str = "bold";

/// File, face inside the file. The first that exists is used.
fn japanese_fonts(bold: bool) -> Vec<(PathBuf, u32)> {
    let mut list = Vec::new();
    if let Some(path) = std::env::var_os("WOA_TOOLBOX_FONT") {
        list.push((path.into(), 0));
    }
    if cfg!(windows) {
        let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from).join("Fonts");
        // Face 1 of the Yu Gothic files is the UI variant with narrower kana.
        let names: &[(&str, u32)] = if bold {
            &[("YuGothB.ttc", 1), ("meiryob.ttc", 2), ("YuGothM.ttc", 1), ("meiryo.ttc", 2), ("msgothic.ttc", 1)]
        } else {
            &[("YuGothM.ttc", 1), ("YuGothR.ttc", 1), ("meiryo.ttc", 2), ("msgothic.ttc", 1)]
        };
        list.extend(names.iter().map(|(name, face)| (dir.join(name), *face)));
    } else {
        let weight = if bold { "Bold" } else { "Regular" };
        for path in [
            format!("/usr/share/fonts/opentype/noto/NotoSansCJK-{weight}.ttc"),
            format!("/usr/share/fonts/noto-cjk/NotoSansCJK-{weight}.ttc"),
            format!("/usr/share/fonts/google-noto-cjk/NotoSansCJK-{weight}.ttc"),
            "/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc".into(),
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc".into(),
            "/usr/share/fonts/opentype/ipafont-gothic/ipagp.ttf".into(),
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf".into(),
            "/usr/share/fonts/OTF/ipag.ttf".into(),
            "/usr/share/fonts/ipa-gothic/ipag.ttf".into(),
            "/usr/share/fonts/truetype/takao-gothic/TakaoPGothic.ttf".into(),
            "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf".into(),
        ] {
            list.push((path.into(), 0));
        }
    }
    list
}

/// The fonts of the app, and the file of the Japanese one. `None`: no Japanese font was found.
pub fn fonts() -> (FontDefinitions, Option<PathBuf>) {
    let mut fonts = FontDefinitions::default();
    let mut load = |key: &str, candidates: Vec<(PathBuf, u32)>| {
        candidates.into_iter().find_map(|(path, face)| {
            let mut data = FontData::from_owned(std::fs::read(&path).ok()?);
            data.index = face;
            fonts.font_data.insert(key.to_owned(), Arc::new(data));
            Some(path)
        })
    };
    let regular = load("japanese", japanese_fonts(false));
    let bold = load("japanese-bold", japanese_fonts(true));
    // Japanese fonts draw a backslash as a yen sign. Segoe UI has the same Latin letters as Yu Gothic UI.
    let mut latin = |key: &str, file: &str| {
        cfg!(windows).then(|| load(key, vec![(format!("C:\\Windows\\Fonts\\{file}").into(), 0)])).flatten().is_some()
    };
    let (latin_regular, latin_bold) = (latin("latin", "segoeui.ttf"), latin("latin-bold", "segoeuib.ttf"));
    let mono = cfg!(windows).then(|| load("mono", vec![("C:\\Windows\\Fonts\\consola.ttf".into(), 0)])).flatten();

    let default: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let default_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let chain = |first: &[(&str, bool)], rest: &[String]| {
        let mut names: Vec<String> = first.iter().filter(|(_, ok)| *ok).map(|(n, _)| (*n).to_owned()).collect();
        names.extend(rest.iter().cloned());
        names
    };
    let has = regular.is_some();
    let families = [
        (FontFamily::Proportional, chain(&[("latin", latin_regular), ("japanese", has)], &default)),
        (FontFamily::Monospace, chain(&[("mono", mono.is_some())], &chain(&[], &default_mono))),
        (
            FontFamily::Name(BOLD.into()),
            chain(&[("latin-bold", latin_bold), ("japanese-bold", bold.is_some()), ("japanese", has)], &default),
        ),
    ];
    for (family, mut names) in families {
        if has && !names.iter().any(|n| n == "japanese") {
            // After the first monospaced font: Latin stays monospaced, Japanese comes from here.
            names.insert(1.min(names.len()), "japanese".into());
        }
        fonts.families.insert(family, names);
    }
    (fonts, regular)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub back: Color32,
    /// Navigation and bars.
    pub side: Color32,
    /// Raised or inset areas: code, inputs, table stripes.
    pub inset: Color32,
    pub line: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
}

const DARK: Palette = Palette {
    back: Color32::from_rgb(0x12, 0x13, 0x15),
    side: Color32::from_rgb(0x0B, 0x0C, 0x0D),
    inset: Color32::from_rgb(0x1C, 0x1E, 0x21),
    line: Color32::from_rgb(0x30, 0x33, 0x38),
    text: Color32::from_rgb(0xEC, 0xED, 0xEE),
    weak: Color32::from_rgb(0xA2, 0xA7, 0xAE),
    good: Color32::from_rgb(0x4F, 0xC0, 0x7F),
    warn: Color32::from_rgb(0xE8, 0xAE, 0x3C),
    bad: Color32::from_rgb(0xF2, 0x62, 0x5E),
};

const LIGHT: Palette = Palette {
    back: Color32::from_rgb(0xFC, 0xFC, 0xFB),
    side: Color32::from_rgb(0xF0, 0xF0, 0xEE),
    inset: Color32::from_rgb(0xF1, 0xF1, 0xEF),
    line: Color32::from_rgb(0xD5, 0xD6, 0xD4),
    text: Color32::from_rgb(0x17, 0x18, 0x1A),
    weak: Color32::from_rgb(0x5C, 0x61, 0x68),
    good: Color32::from_rgb(0x1B, 0x7A, 0x43),
    warn: Color32::from_rgb(0x94, 0x5D, 0x00),
    bad: Color32::from_rgb(0xC2, 0x2B, 0x2B),
};

pub fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

impl Palette {
    pub fn status(&self, status: Status) -> Color32 {
        match status {
            Status::Pass => self.good,
            Status::Warn => self.warn,
            Status::Fail => self.bad,
            Status::Skip => self.weak,
        }
    }
}

fn visuals(p: Palette, dark: bool) -> egui::Visuals {
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let radius = CornerRadius::same(4);
    v.panel_fill = p.back;
    v.window_fill = p.back;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.extreme_bg_color = p.inset;
    v.text_edit_bg_color = Some(p.inset);
    v.faint_bg_color = p.inset;
    v.code.bg_color = p.inset;
    v.code.stroke = Stroke::NONE;
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.text;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.bad;
    v.selection.bg_fill = if dark { Color32::from_rgb(0x3D, 0x42, 0x49) } else { Color32::from_rgb(0xD3, 0xD6, 0xDA) };
    v.selection.stroke = Stroke::new(1.0, p.text);
    let hover = if dark { Color32::from_rgb(0x2A, 0x2D, 0x31) } else { Color32::from_rgb(0xE3, 0xE4, 0xE2) };
    let press = if dark { Color32::from_rgb(0x36, 0x3A, 0x40) } else { Color32::from_rgb(0xD3, 0xD5, 0xD3) };
    for (w, fill, line, text) in [
        (&mut v.widgets.noninteractive, p.back, p.line, p.text),
        (&mut v.widgets.inactive, p.inset, p.line, p.text),
        (&mut v.widgets.hovered, hover, p.weak, p.text),
        (&mut v.widgets.active, press, p.text, p.text),
        (&mut v.widgets.open, hover, p.weak, p.text),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, line);
        w.fg_stroke = Stroke::new(1.0, text);
        w.corner_radius = radius;
        w.expansion = 0.0;
    }
    v
}

pub fn install(ctx: &egui::Context, dark: bool) -> Option<PathBuf> {
    let (fonts, japanese) = fonts();
    ctx.set_fonts(fonts);
    ctx.set_visuals_of(Theme::Dark, visuals(DARK, true));
    ctx.set_visuals_of(Theme::Light, visuals(LIGHT, false));
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
            (TextStyle::Heading, FontId::new(22.0, FontFamily::Name(BOLD.into()))),
        ]
        .into();
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.icon_width = 18.0;
        style.spacing.icon_width_inner = 10.0;
        style.spacing.combo_height = 320.0;
        style.interaction.tooltip_delay = 0.3;
        // Text in lists is read, not dragged; code blocks opt in to selection themselves.
        style.interaction.selectable_labels = true;
    });
    set_dark(ctx, dark);
    japanese
}

pub fn set_dark(ctx: &egui::Context, dark: bool) {
    ctx.set_theme(if dark { Theme::Dark } else { Theme::Light });
}

// -------------------------------------------------------------------------------------------- widgets

pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name(BOLD.into()))
}

/// The title of a view with one sentence below it.
pub fn title(ui: &mut Ui, text: &str, about: &str) {
    ui.heading(text);
    ui.add(Label::new(RichText::new(about).color(palette(ui).weak)).wrap());
    ui.add_space(10.0);
}

/// The heading of a part of a view.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    ui.label(bold(text).size(16.0));
    ui.add_space(2.0);
}

pub fn weak(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = palette(ui).weak;
    ui.add(Label::new(RichText::new(text).color(color)).wrap())
}

/// The one most important action of a view: solid in the text colour.
pub fn primary(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    let p = palette(ui);
    let button = Button::new(bold(text).color(p.back)).fill(p.text).stroke(Stroke::new(1.0, p.text));
    ui.add_enabled(enabled, button)
}

/// A button whose colour names the state it leads to.
pub fn signal(ui: &mut Ui, enabled: bool, text: &str, color: Color32) -> Response {
    let back = palette(ui).back;
    let button = Button::new(bold(text).color(back)).fill(color).stroke(Stroke::new(1.0, color));
    ui.add_enabled(enabled, button)
}

pub fn button(ui: &mut Ui, enabled: bool, text: &str) -> Response {
    ui.add_enabled(enabled, Button::new(text))
}

/// A place to go inside the app. Underlined: colour is reserved for states.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    ui.link(RichText::new(text).underline())
}

/// Coloured text on a tinted ground, always the same width so that lists line up.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = FontId::new(11.5, FontFamily::Name(BOLD.into()));
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = vec2(galley.size().x.max(36.0) + 14.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 4.0, color.gamma_multiply(0.16));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

pub fn status_badge(ui: &mut Ui, status: Status) {
    let color = palette(ui).status(status);
    badge(ui, status.label(), color);
}

/// A message that has to be seen: a coloured mark at the left edge.
pub fn notice(ui: &mut Ui, color: Color32, add: impl FnOnce(&mut Ui)) {
    let p = palette(ui);
    let shown = Frame::new()
        .fill(p.inset)
        .corner_radius(4)
        .inner_margin(Margin { left: 16, right: 14, top: 11, bottom: 11 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    let mut edge = shown.response.rect;
    edge.set_width(4.0);
    ui.painter().rect_filled(edge, CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 }, color);
}

/// Commands and logs: monospaced, selectable, wrapped at any character.
pub fn code(ui: &mut Ui, lines: &[impl AsRef<str>]) {
    let p = palette(ui);
    Frame::new().fill(p.inset).corner_radius(4).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        for line in lines {
            let mut job = egui::text::LayoutJob::single_section(
                line.as_ref().to_owned(),
                egui::TextFormat::simple(TextStyle::Monospace.resolve(ui.style()), p.text),
            );
            job.wrap.break_anywhere = true;
            ui.add(Label::new(job).wrap());
        }
    });
}

/// Name and value lines with aligned columns.
pub fn facts<'a>(ui: &mut Ui, id: &str, rows: impl IntoIterator<Item = (&'a str, String)>) {
    egui::Grid::new(id).num_columns(2).min_row_height(24.0).spacing([20.0, 6.0]).show(ui, |ui| {
        for (name, value) in rows {
            // Without this the column shrinks until every name breaks.
            ui.add(Label::new(RichText::new(name).color(palette(ui).weak)).extend());
            ui.add(Label::new(value).wrap());
            ui.end_row();
        }
    });
}

/// A line of a checklist: badge, title, explanation below or beside it.
pub fn check_row(ui: &mut Ui, status: Status, title: &str, detail: &str) {
    let narrow = ui.available_width() < 560.0;
    ui.horizontal_top(|ui| {
        status_badge(ui, status);
        if narrow {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(title);
                weak(ui, detail);
            });
        } else {
            ui.allocate_ui_with_layout(vec2(210.0, 20.0), egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.set_width(210.0);
                ui.add(Label::new(title).wrap());
            });
            ui.vertical(|ui| {
                weak(ui, detail);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// Every character in the sources of the app and the core.
    fn characters() -> BTreeSet<char> {
        fn visit(dir: &std::path::Path, out: &mut BTreeSet<char>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.extend(std::fs::read_to_string(path).unwrap().chars().filter(|c| !c.is_control()));
                }
            }
        }
        let mut out = BTreeSet::new();
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        visit(&crates.join("woa-gui/src"), &mut out);
        visit(&crates.join("woa-core/src"), &mut out);
        out
    }

    /// No box instead of a character, in any font the app uses.
    #[test]
    fn every_character_of_the_app_has_a_glyph() {
        let (definitions, japanese) = fonts();
        let Some(path) = japanese else {
            if cfg!(windows) {
                panic!("every Windows has a Japanese font");
            }
            eprintln!("no Japanese font on this machine, nothing to check");
            return;
        };
        let ctx = egui::Context::default();
        ctx.set_fonts(definitions);
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        let wanted = characters();
        assert!(wanted.len() > 500, "only {} characters found", wanted.len());
        for family in [FontFamily::Proportional, FontFamily::Monospace, FontFamily::Name(BOLD.into())] {
            let font = FontId::new(14.0, family.clone());
            let missing: String = ctx.fonts_mut(|f| wanted.iter().filter(|c| !f.has_glyph(&font, **c)).collect());
            assert!(missing.is_empty(), "{family:?} with {}: {missing}", path.display());
            // The check itself works: nobody has a glyph for a private character.
            assert!(!ctx.fonts_mut(|f| f.has_glyph(&font, char::from_u32(0xF_FF00).unwrap())));
        }
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for (name, p) in [("dark", DARK), ("light", LIGHT)] {
            for ground in [p.back, p.side, p.inset] {
                for (what, color) in
                    [("text", p.text), ("weak", p.weak), ("good", p.good), ("warn", p.warn), ("bad", p.bad)]
                {
                    let ratio = contrast(color, ground);
                    assert!(ratio >= 4.5, "{name} {what}: {ratio:.2}");
                }
            }
        }
    }
}
