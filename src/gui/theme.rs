//! Visual identity: the slate "tunnel" of the mole icon, its cyan headlamp for
//! selection, and ore amber for anything that moves files to Trash.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};
use std::sync::Arc;

pub const BEDROCK: Color32 = Color32::from_rgb(0x1C, 0x23, 0x29);
pub const WELL: Color32 = Color32::from_rgb(0x14, 0x1A, 0x1F);
pub const SEAM: Color32 = Color32::from_rgb(0x24, 0x2D, 0x35);
pub const SHALE: Color32 = Color32::from_rgb(0x34, 0x40, 0x4A);
pub const RIDGE: Color32 = Color32::from_rgb(0x45, 0x53, 0x5F);
pub const CHALK: Color32 = Color32::from_rgb(0xE8, 0xED, 0xF0);
pub const SILT: Color32 = Color32::from_rgb(0x93, 0xA2, 0xAE);
pub const FROSTED_SILT: Color32 = Color32::from_rgb(0xC4, 0xCF, 0xD8);
pub const HEADLAMP: Color32 = Color32::from_rgb(0x66, 0xD6, 0xE8);
pub const ORE: Color32 = Color32::from_rgb(0xE3, 0xA9, 0x4B);
pub const FLARE: Color32 = Color32::from_rgb(0xE8, 0x65, 0x6F);
pub const DIVIDER: Color32 = Color32::from_rgb(0x5C, 0x6B, 0x78);
pub const EDGE: Color32 = Color32::from_rgba_unmultiplied_const(0xE8, 0xED, 0xF0, 0x70);
pub const WINDOW_CORNER: u8 = 12;
pub const TITLE_STRIP: f32 = 28.0;

/// How the window's panels are filled: translucent over the system blur, or
/// solid when there is no blur or Reduce Transparency is on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Frosted,
    Solid,
}

/// Fill colors for the window's areas under one [`Surface`].
#[derive(Clone, Copy, Debug)]
pub struct Fills {
    pub sidebar: Color32,
    pub content: Color32,
    pub rows: Color32,
    /// Secondary text, brighter over the blur so it keeps its contrast.
    pub secondary: Color32,
}

impl Surface {
    pub fn fills(self) -> Fills {
        let (sidebar, content, secondary) = match self {
            Surface::Frosted => (209, 230, FROSTED_SILT),
            Surface::Solid => (255, 255, SILT),
        };
        Fills {
            sidebar: with_alpha(SEAM, sidebar),
            content: with_alpha(BEDROCK, content),
            rows: BEDROCK,
            secondary,
        }
    }
}

fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Mineral tones for storage strata and treemap tiles. Muted so the headlamp
/// outline of the selected tile stays the brightest thing on screen.
pub const STRATA: [Color32; 10] = [
    Color32::from_rgb(0x4F, 0x7A, 0x8C),
    Color32::from_rgb(0x7E, 0x6A, 0x96),
    Color32::from_rgb(0x67, 0x86, 0x58),
    Color32::from_rgb(0x9C, 0x7B, 0x4C),
    Color32::from_rgb(0x58, 0x68, 0x96),
    Color32::from_rgb(0x88, 0x5E, 0x5E),
    Color32::from_rgb(0x4E, 0x86, 0x7C),
    Color32::from_rgb(0x96, 0x6A, 0x84),
    Color32::from_rgb(0x6E, 0x78, 0x86),
    Color32::from_rgb(0x8E, 0x86, 0x5A),
];

pub fn condensed(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("condensed".into()))
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

const AVENIR: &str = "/System/Library/Fonts/Avenir Next.ttc";
const AVENIR_CONDENSED: &str = "/System/Library/Fonts/Avenir Next Condensed.ttc";

/// Loads Avenir Next from macOS at run time (it ships with every supported
/// macOS release and is not bundled). Falls back to egui's own fonts when a
/// file is missing, so the named families always resolve.
pub fn install(ctx: &egui::Context, surface: Surface) {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut load = |key: &str, path: &str, index: u32| -> Option<String> {
        let bytes = std::fs::read(path).ok()?;
        fonts.font_data.insert(
            key.to_string(),
            Arc::new(FontData::from_blob(Arc::new(bytes), index)),
        );
        Some(key.to_string())
    };
    // Face indices from `fc-scan`: 7 Regular, 5 Medium, 2 Demi Bold.
    let regular = load("avenir-regular", AVENIR, 7);
    let medium_face = load("avenir-medium", AVENIR, 5);
    let condensed_face = load("avenir-condensed-demi", AVENIR_CONDENSED, 2);
    let family = |primary: Option<String>| {
        let mut list: Vec<String> = primary.into_iter().collect();
        list.extend(fallback.iter().cloned());
        list
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family(regular));
    fonts
        .families
        .insert(FontFamily::Name("medium".into()), family(medium_face));
    fonts
        .families
        .insert(FontFamily::Name("condensed".into()), family(condensed_face));
    ctx.set_fonts(fonts);

    // The same dark style is used whatever the system appearance.
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.5)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, medium(14.0)),
            (TextStyle::Heading, condensed(26.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 5.0);
        style.spacing.interact_size.y = 26.0;

        let visuals = &mut style.visuals;
        *visuals = egui::Visuals::dark();
        visuals.panel_fill = surface.fills().content;
        visuals.window_fill = SEAM;
        // Text fields sit a step darker than the page so they read as inputs.
        visuals.extreme_bg_color = WELL;
        visuals.text_edit_bg_color = Some(WELL);
        visuals.faint_bg_color = SEAM;
        visuals.override_text_color = Some(CHALK);
        visuals.weak_text_color = Some(surface.fills().secondary);
        visuals.hyperlink_color = HEADLAMP;
        visuals.selection.bg_fill = HEADLAMP.gamma_multiply(0.22);
        visuals.selection.stroke = Stroke::new(1.0, HEADLAMP);
        visuals.window_stroke = Stroke::new(1.0, SHALE);
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.menu_corner_radius = CornerRadius::same(8);
        let widgets = &mut visuals.widgets;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
            &mut widgets.noninteractive,
        ] {
            state.corner_radius = CornerRadius::same(5);
        }
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, SHALE);
        widgets.noninteractive.fg_stroke = Stroke::new(1.0, CHALK);
        widgets.inactive.weak_bg_fill = SHALE;
        widgets.inactive.bg_fill = SHALE;
        widgets.inactive.fg_stroke = Stroke::new(1.0, CHALK);
        widgets.hovered.weak_bg_fill = RIDGE;
        widgets.hovered.bg_fill = RIDGE;
        widgets.hovered.bg_stroke = Stroke::new(1.0, SILT);
        widgets.active.weak_bg_fill = RIDGE;
        widgets.active.bg_stroke = Stroke::new(1.0, HEADLAMP);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: [f32; 3]) -> f32 {
        let channel = |value: f32| {
            let value = value / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color[0]) + 0.7152 * channel(color[1]) + 0.0722 * channel(color[2])
    }

    fn over(fill: Color32, backdrop: f32) -> [f32; 3] {
        let alpha = f32::from(fill.a()) / 255.0;
        let [r, g, b, _] = fill.to_srgba_unmultiplied();
        [r, g, b].map(|channel| alpha * f32::from(channel) + (1.0 - alpha) * backdrop)
    }

    fn contrast(text: Color32, background: [f32; 3]) -> f32 {
        let text = luminance([text.r(), text.g(), text.b()].map(f32::from));
        let background = luminance(background);
        (text.max(background) + 0.05) / (text.min(background) + 0.05)
    }

    fn installed(surface: Surface) -> egui::Visuals {
        let ctx = egui::Context::default();
        install(&ctx, surface);
        ctx.global_style().visuals.clone()
    }

    #[test]
    fn frosted_panels_are_translucent_and_solid_panels_are_opaque() {
        let frosted = Surface::Frosted.fills();
        assert!(frosted.sidebar.a() < 255);
        assert!(frosted.content.a() < 255);
        let solid = Surface::Solid.fills();
        assert_eq!(solid.sidebar.a(), 255);
        assert_eq!(solid.content.a(), 255);
        assert!(installed(Surface::Frosted).panel_fill.a() < 255);
        assert_eq!(installed(Surface::Solid).panel_fill.a(), 255);
    }

    #[test]
    fn secondary_text_is_brighter_only_over_the_blur() {
        assert_eq!(Surface::Solid.fills().secondary, SILT);
        assert_eq!(installed(Surface::Solid).weak_text_color(), SILT);
        assert_eq!(Surface::Frosted.fills().secondary, FROSTED_SILT);
        assert_eq!(installed(Surface::Frosted).weak_text_color(), FROSTED_SILT);
        assert!(luminance(rgb(FROSTED_SILT)) > luminance(rgb(SILT)));
    }

    fn rgb(color: Color32) -> [f32; 3] {
        [color.r(), color.g(), color.b()].map(f32::from)
    }

    #[test]
    fn rows_fields_dialogs_and_tooltips_stay_opaque_on_both_surfaces() {
        for surface in [Surface::Frosted, Surface::Solid] {
            assert_eq!(surface.fills().rows.a(), 255);
            let visuals = installed(surface);
            assert_eq!(visuals.window_fill.a(), 255);
            assert_eq!(visuals.extreme_bg_color.a(), 255);
            assert_eq!(visuals.text_edit_bg_color.map(|fill| fill.a()), Some(255));
            assert_eq!(visuals.faint_bg_color.a(), 255);
        }
    }

    #[test]
    fn text_keeps_body_contrast_over_a_black_or_white_backdrop() {
        let fills = Surface::Frosted.fills();
        for panel in [fills.sidebar, fills.content] {
            for backdrop in [0.0, 255.0] {
                for text in [CHALK, fills.secondary] {
                    let ratio = contrast(text, over(panel, backdrop));
                    assert!(
                        ratio >= 4.5,
                        "{text:?} on {panel:?} over {backdrop}: {ratio:.2}"
                    );
                }
            }
        }
    }
}
