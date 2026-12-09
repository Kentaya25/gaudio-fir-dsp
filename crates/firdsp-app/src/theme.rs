//! Identité visuelle Gaudio (voir CHARTE.md du projet maître), commune avec Gaudio Rack Live :
//! le noir et la crème du site gaudio.pro, Inter Tight, des filets plutôt que des boîtes, et une couleur
//! seulement quand elle a un sens (vert : en marche, ambre : à surveiller, rouge : coupé ou erreur).

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, RichText, Sense, Stroke, TextStyle};

pub const FOND: Color32 = Color32::from_rgb(0x12, 0x12, 0x12);
pub const CREUX: Color32 = Color32::from_rgb(0x0B, 0x0B, 0x0B);
pub const SURFACE: Color32 = Color32::from_rgb(0x1B, 0x1B, 0x1A);
pub const SURFACE_HAUTE: Color32 = Color32::from_rgb(0x25, 0x25, 0x23);
pub const TRAIT: Color32 = Color32::from_rgb(0x33, 0x32, 0x2F);

pub const ENCRE: Color32 = Color32::from_rgb(0xF3, 0xF1, 0xEA);
pub const DISCRET: Color32 = Color32::from_rgb(0xB9, 0xB7, 0xB0);
pub const EFFACE: Color32 = Color32::from_rgb(0xA5, 0xA3, 0x9C);

pub const SIGNAL: Color32 = Color32::from_rgb(0x27, 0xD8, 0x5E);
pub const ATTENTION: Color32 = Color32::from_rgb(0xF2, 0xB3, 0x3D);
pub const ALERTE: Color32 = Color32::from_rgb(0xFF, 0x3B, 0x30);

/// Couleurs des sorties sur la courbe : distinctes entre elles et lisibles sur le fond nuit.
pub const PALETTE: [Color32; 6] = [
    Color32::from_rgb(0x5B, 0x8C, 0xFF),
    Color32::from_rgb(0xFF, 0x6B, 0x5E),
    Color32::from_rgb(0x27, 0xD8, 0x5E),
    Color32::from_rgb(0xF2, 0xB3, 0x3D),
    Color32::from_rgb(0xC3, 0x8B, 0xFF),
    Color32::from_rgb(0x4F, 0xD6, 0xD6),
];

pub fn strong() -> FontFamily {
    FontFamily::Name("strong".into())
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("inter".into(), FontData::from_static(include_bytes!("../assets/fonts/InterTight-Medium.ttf")));
    fonts.font_data.insert("inter_sb".into(), FontData::from_static(include_bytes!("../assets/fonts/InterTight-SemiBold.ttf")));
    fonts.font_data.insert("jbm".into(), FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf")));
    if let Some(p) = fonts.families.get_mut(&FontFamily::Proportional) {
        p.insert(0, "inter".into());
    }
    if let Some(m) = fonts.families.get_mut(&FontFamily::Monospace) {
        m.insert(0, "jbm".into());
    }
    let mut strong_list = vec!["inter_sb".to_string()];
    strong_list.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(strong(), strong_list);
    ctx.set_fonts(fonts);

    ctx.set_visuals(egui::Visuals::dark());
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(20.0, strong())),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(14.5, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 5.0);
        let v = &mut s.visuals;
        v.panel_fill = FOND;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0_f32, TRAIT);
        v.extreme_bg_color = CREUX;
        v.faint_bg_color = SURFACE;
        v.override_text_color = Some(ENCRE);
        v.selection.bg_fill = ATTENTION.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0_f32, ATTENTION);
        v.hyperlink_color = ATTENTION;
        v.warn_fg_color = ATTENTION;
        v.error_fg_color = ALERTE;
        for w in [&mut v.widgets.inactive, &mut v.widgets.open] {
            w.bg_fill = SURFACE_HAUTE;
            w.weak_bg_fill = SURFACE_HAUTE;
            w.bg_stroke = Stroke::new(1.0_f32, TRAIT);
            w.fg_stroke = Stroke::new(1.0_f32, ENCRE);
        }
        v.widgets.noninteractive.bg_fill = FOND;
        v.widgets.noninteractive.weak_bg_fill = FOND;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, TRAIT);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, ENCRE);
        // Survol : l'encre s'inverse, comme les liens du site.
        v.widgets.hovered.bg_fill = ENCRE;
        v.widgets.hovered.weak_bg_fill = ENCRE;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ENCRE);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, FOND);
        v.widgets.hovered.expansion = 0.0;
        // Appui : fond gris clair. Le texte « fort » d'egui prend la couleur de cet état : il reste donc en encre.
        v.widgets.active.bg_fill = DISCRET;
        v.widgets.active.weak_bg_fill = DISCRET;
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, DISCRET);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, ENCRE);
        v.widgets.active.expansion = 0.0;
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
            &mut v.widgets.noninteractive,
        ] {
            w.rounding = egui::Rounding::same(2.0);
        }
        v.window_rounding = egui::Rounding::same(2.0);
        v.menu_rounding = egui::Rounding::same(2.0);
        v.window_shadow = egui::epaint::Shadow::NONE;
        v.popup_shadow = egui::epaint::Shadow::NONE;
    });
}

/// Marque Gaudio : les trois anneaux de la trichromie nuit, décalés comme le logo du site, puis le nom.
pub fn brand(ui: &mut egui::Ui, product: &str) {
    let (mark, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), Sense::hover());
    let c = mark.center();
    for (d, col) in [
        (egui::vec2(-1.7, -0.9), Color32::from_rgb(0xFF, 0x3B, 0x30)),
        (egui::vec2(1.6, -0.4), Color32::from_rgb(0x27, 0xD8, 0x5E)),
        (egui::vec2(0.2, 1.7), Color32::from_rgb(0x2F, 0x6B, 0xFF)),
    ] {
        ui.painter().circle_stroke(c + d, 9.0, Stroke::new(2.3_f32, col.gamma_multiply(0.9)));
    }
    ui.label(RichText::new("Gaudio").font(FontId::new(13.5, FontFamily::Proportional)).color(EFFACE));
    ui.label(RichText::new(product).font(FontId::new(23.0, strong())).color(ENCRE));
}

/// Titre de section : texte semi-gras et filet fin sur toute la largeur.
/// La première section, collée à l'en-tête, n'a pas de filet (l'en-tête en a déjà un).
pub fn section(ui: &mut egui::Ui, title: &str, hint: &str) {
    let first = ui.min_rect().height() < 1.0;
    ui.add_space(if first { 6.0 } else { 14.0 });
    if !first {
        let r = ui.available_rect_before_wrap();
        ui.painter().line_segment([r.left_top(), r.right_top()], Stroke::new(1.0_f32, TRAIT));
        ui.add_space(8.0);
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(FontId::new(16.5, strong())));
        if !hint.is_empty() {
            ui.label(RichText::new(hint).color(EFFACE));
        }
    });
}
