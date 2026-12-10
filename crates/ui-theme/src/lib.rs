//! Design tokens and theme presets, mapped onto the `gpui-component` theme.
//!
//! See ARCHITECTURE §2 and §5.

use gpui_kit::{
    App, Hsla, Pixels,
    component::{Theme, ThemeMode},
    hsla, px, rgb,
};

/// The window background.
fn background() -> Hsla {
    rgb(0x07_07_07).into()
}

/// Panels that sit on the background: the rail, cards, the search pill.
fn paper() -> Hsla {
    rgb(0x0B_0B_0B).into()
}

/// Surfaces raised above paper: popovers and menus.
fn elevated() -> Hsla {
    rgb(0x0D_0D_0D).into()
}

/// The one-pixel border between surfaces.
fn hairline() -> Hsla {
    hsla(0., 0., 1., 0.10)
}

/// The purple ramp behind every active, hover and pressed state.
///
/// The brand shade is `#6152DF` (ARCHITECTURE §5); the other steps come from
/// the ramp in `docs/research/SEANIME_UI_SPEC.md` §1 (behaviour only). All
/// shades belong to one family; contrast is stated against the two surfaces
/// that carry them.
///
/// | shade       | hex       | role                                                    |
/// |-------------|-----------|---------------------------------------------------------|
/// | brand       | `#6152DF` | active, selected, primary, focus rings, progress bars   |
/// | hover       | `#6B5CE5` | text-bearing hover surfaces (4.57:1 with foreground)    |
/// | bright      | `#9F92FF` | text-free hover accents (borders, scrollbar thumbs)     |
/// | text        | `#C7C2FF` | small text on the dark shell (12.1:1 on `#070707`)      |
/// | pressed     | `#3F2EB2` | pressed and active button surfaces (8.7:1 with text)    |
/// | wash        | `#1A144F` | large hover and muted surfaces                          |
/// | foreground  | `#F7F6FF` | text and icons on purple (5.2:1 on brand)               |
///
/// Light text on the bright step `#9F92FF` is only 2.4:1, so that step is
/// reserved for accents that carry no text. Brand purple on the dark shell is
/// only 3.6:1, so small status text uses the `text` step instead.
fn accent() -> Hsla {
    rgb(0x61_52_DF).into()
}

/// A slightly brighter purple for hover surfaces that carry text.
fn accent_hover_surface() -> Hsla {
    rgb(0x6B_5C_E5).into()
}

/// A bright purple for hover accents that carry no text.
fn accent_hover() -> Hsla {
    rgb(0x9F_92_FF).into()
}

/// A lighter purple for small text on the dark background.
fn accent_text() -> Hsla {
    rgb(0xC7_C2_FF).into()
}

/// A dimmer purple for pressed and active surfaces.
fn accent_pressed() -> Hsla {
    rgb(0x3F_2E_B2).into()
}

/// A subtle purple wash for large hover and muted surfaces.
fn accent_wash() -> Hsla {
    rgb(0x1A_14_4F).into()
}

/// Near-white lavender for text and icons on purple.
fn accent_foreground() -> Hsla {
    rgb(0xF7_F6_FF).into()
}

/// The corner radius of cards, buttons and inputs.
fn radius() -> Pixels {
    px(8.)
}

/// Body text on any surface.
fn foreground() -> Hsla {
    rgb(0xD1_D1_D1).into()
}

/// Secondary text and idle icons.
fn muted_foreground() -> Hsla {
    hsla(0., 0., 1., 0.45)
}

/// Switches to the dark theme and applies Autumn's tokens to it.
///
/// Call it once at boot, after `gpui_kit::init`. Widgets then read the
/// tokens through `cx.theme()`, so a later theme change reaches them.
pub fn init(cx: &mut App) {
    // Changing the mode reloads that mode's colors, so the tokens are applied
    // in a second update (see `Theme::update`).
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let colors = &mut theme.colors;
        colors.background = background();
        colors.foreground = foreground();
        colors.title_bar = background();
        colors.sidebar = paper();
        colors.sidebar_foreground = foreground();
        colors.popover = elevated();
        colors.popover_foreground = foreground();
        colors.border = hairline();
        colors.title_bar_border = hairline();
        colors.sidebar_border = hairline();
        colors.accent = accent();
        colors.accent_foreground = accent_foreground();
        colors.secondary_active = accent_pressed();
        colors.list_hover = accent_wash();
        colors.list_active = accent();
        colors.list_active_border = accent_hover();
        colors.muted = accent_wash();
        colors.muted_foreground = muted_foreground();
        // The light accent step doubles as readable accent text on dark
        // surfaces (status pills): #C7C2FF is 12.1:1 on #070707.
        colors.list_highlight_foreground = accent_text();
        colors.primary = accent();
        colors.primary_hover = accent_hover_surface();
        colors.primary_active = accent_pressed();
        colors.primary_foreground = accent_foreground();
        colors.sidebar_primary = accent();
        colors.sidebar_primary_foreground = accent_foreground();
        colors.ring = accent();
        colors.progress_bar = accent();
        // These component tokens are not in gpui-component's dark preset.
        // Leaving them at their defaults lets light input, editor and
        // scrollbar surfaces show up as bright strips on a dark screen (#361).
        colors.input = paper();
        colors.scrollbar = background();
        colors.scrollbar_thumb = hairline();
        colors.scrollbar_thumb_hover = accent_hover();
        colors.selection = accent();
        colors.tab_bar = background();
        colors.tab = background();
        colors.tab_active = paper();
        colors.table = background();
        // Button tokens are copied straight into the component theme. Without
        // them, primary buttons fall back to white on the dark shell (#361).
        colors.button = paper();
        colors.button_hover = accent_hover_surface();
        colors.button_active = accent_pressed();
        colors.button_foreground = accent_foreground();
        colors.button_primary = accent();
        colors.button_primary_hover = accent_hover_surface();
        colors.button_primary_active = accent_pressed();
        colors.button_primary_foreground = accent_foreground();
        colors.button_secondary = paper();
        colors.button_secondary_hover = accent_wash();
        colors.button_secondary_active = accent_pressed();
        colors.button_secondary_foreground = accent_foreground();
        theme.radius = radius();
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, component::Theme, hsla, px, rgb};

    #[gpui_kit::test]
    fn init_applies_the_tokens_to_the_component_theme(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);

            // The expected values are the spec's literals (ARCHITECTURE §5),
            // not the token functions, so a wrong token fails here.
            let theme = Theme::global(cx);
            assert!(theme.mode.is_dark(), "the shell is dark");
            assert_eq!(theme.background, rgb(0x07_07_07).into(), "background token");
            assert_eq!(theme.sidebar, rgb(0x0B_0B_0B).into(), "paper token");
            assert_eq!(theme.popover, rgb(0x0D_0D_0D).into(), "elevated token");
            assert_eq!(theme.border, hsla(0., 0., 1., 0.10), "hairline token");
            assert_eq!(
                theme.title_bar,
                rgb(0x07_07_07).into(),
                "titlebar uses background"
            );
            assert_eq!(theme.primary, rgb(0x61_52_DF).into(), "accent token");
            assert_eq!(theme.radius, px(8.), "radius token");
            assert_eq!(
                theme.input,
                rgb(0x0B_0B_0B).into(),
                "inputs use the paper token"
            );
            assert_eq!(
                theme.scrollbar,
                rgb(0x07_07_07).into(),
                "scrollbars use the background token"
            );
            assert_eq!(
                theme.tab_bar,
                rgb(0x07_07_07).into(),
                "tab bars use the background token"
            );
            assert_eq!(
                theme.button_primary,
                rgb(0x61_52_DF).into(),
                "primary buttons use the accent token"
            );
            assert_eq!(
                theme.button,
                rgb(0x0B_0B_0B).into(),
                "buttons use the paper token"
            );
            assert_eq!(
                theme.scrollbar_thumb,
                hsla(0., 0., 1., 0.10),
                "scrollbar thumbs use the hairline token"
            );
            assert_eq!(
                theme.scrollbar_thumb_hover,
                rgb(0x9F_92_FF).into(),
                "hovered scrollbar thumbs use the brighter purple"
            );
            assert_eq!(
                theme.selection,
                rgb(0x61_52_DF).into(),
                "selection uses the accent token"
            );
            assert_eq!(
                theme.tab,
                rgb(0x07_07_07).into(),
                "inactive tabs use the background token"
            );
            assert_eq!(
                theme.tab_active,
                rgb(0x0B_0B_0B).into(),
                "active tabs use the paper token"
            );
            assert_eq!(
                theme.table,
                rgb(0x07_07_07).into(),
                "tables use the background token"
            );
        });
    }

    #[gpui_kit::test]
    fn active_and_hover_states_use_the_purple_ramp(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);

            let theme = Theme::global(cx);
            // Brand #6152DF from ARCHITECTURE §5 drives every active state.
            assert_eq!(theme.accent, rgb(0x61_52_DF).into(), "accent token");
            assert_eq!(theme.primary, rgb(0x61_52_DF).into(), "primary token");
            assert_eq!(
                theme.list_active,
                rgb(0x61_52_DF).into(),
                "active rows use the brand purple"
            );
            assert_eq!(
                theme.progress_bar,
                rgb(0x61_52_DF).into(),
                "progress bars use the brand purple"
            );
            assert_eq!(
                theme.button_primary,
                rgb(0x61_52_DF).into(),
                "primary buttons use the brand purple"
            );
            // Brighter #9F92FF is for hover accents that carry no text.
            assert_eq!(
                theme.list_active_border,
                rgb(0x9F_92_FF).into(),
                "active row border uses the brighter purple"
            );
            assert_eq!(
                theme.scrollbar_thumb_hover,
                rgb(0x9F_92_FF).into(),
                "hovered scrollbar thumbs use the brighter purple"
            );
            // Dimmer #3F2EB2 is the pressed shade.
            assert_eq!(
                theme.primary_active,
                rgb(0x3F_2E_B2).into(),
                "pressed primary uses the dimmer purple"
            );
            assert_eq!(
                theme.button_active,
                rgb(0x3F_2E_B2).into(),
                "pressed buttons use the dimmer purple"
            );
            assert_eq!(
                theme.button_primary_active,
                rgb(0x3F_2E_B2).into(),
                "pressed primary buttons use the dimmer purple"
            );
            assert_eq!(
                theme.button_secondary_active,
                rgb(0x3F_2E_B2).into(),
                "pressed secondary buttons use the dimmer purple"
            );
            // Subtle #1A144F is the purple wash for large surfaces.
            assert_eq!(
                theme.list_hover,
                rgb(0x1A_14_4F).into(),
                "hovered rows use a purple wash, not white"
            );
            assert_eq!(
                theme.muted,
                rgb(0x1A_14_4F).into(),
                "muted surfaces use a purple wash"
            );
            assert_eq!(
                theme.button_secondary_hover,
                rgb(0x1A_14_4F).into(),
                "hovered secondary buttons use a purple wash"
            );
            // #6B5CE5 is one step brighter than the brand, and stays at
            // 4.57:1 with the near-white foreground.
            assert_eq!(
                theme.primary_hover,
                rgb(0x6B_5C_E5).into(),
                "hovered primary uses the hover purple"
            );
            assert_eq!(
                theme.button_hover,
                rgb(0x6B_5C_E5).into(),
                "hovered buttons use the hover purple"
            );
            assert_eq!(
                theme.button_primary_hover,
                rgb(0x6B_5C_E5).into(),
                "hovered primary buttons use the hover purple"
            );
        });
    }

    #[gpui_kit::test]
    fn foreground_and_ghost_tokens_use_the_purple_family(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);

            let theme = Theme::global(cx);
            // Near-white #F7F6FF stays readable on purple (5.2:1 on the brand).
            assert_eq!(
                theme.accent_foreground,
                rgb(0xF7_F6_FF).into(),
                "text on purple"
            );
            assert_eq!(
                theme.primary_foreground,
                rgb(0xF7_F6_FF).into(),
                "primary text on purple"
            );
            assert_eq!(
                theme.button_primary_foreground,
                rgb(0xF7_F6_FF).into(),
                "primary button text on purple"
            );
            assert_eq!(
                theme.button_foreground,
                rgb(0xF7_F6_FF).into(),
                "button text stays readable on purple hovers"
            );
            assert_eq!(
                theme.button_secondary_foreground,
                rgb(0xF7_F6_FF).into(),
                "secondary button text stays readable on purple"
            );
            assert_eq!(
                theme.sidebar_primary_foreground,
                rgb(0xF7_F6_FF).into(),
                "sidebar primary text stays readable on purple"
            );
            // #C7C2FF is the light purple for small text on #070707 (12.1:1),
            // while brand purple on dark is only 3.6:1.
            assert_eq!(
                theme.list_highlight_foreground,
                rgb(0xC7_C2_FF).into(),
                "text-on-dark purple"
            );
            // Ghost selected buttons (the folded "More") paint from this.
            assert_eq!(
                theme.secondary_active,
                rgb(0x3F_2E_B2).into(),
                "selected ghost buttons use the dimmer purple"
            );
        });
    }
}
