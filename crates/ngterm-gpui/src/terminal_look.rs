//! The look of the terminals here as an origin sends it to a phone (upstream's `GhosttyApp.presentationAppearance`).

use ngterm_core::ghostty_config::{GhosttyConfig, TerminalColor};
use ngterm_core::remote::frames::PresentationAppearance;
use ngterm_term::ThemeColors;

/// The look of `config`, whose colors are `theme`. A cursor color that follows the cell has none to send.
#[must_use]
pub fn look_of(config: &GhosttyConfig, theme: &ThemeColors) -> PresentationAppearance {
    let hex = |color: ngterm_term::Rgb| format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b);
    let cursor = match config.cursor.color {
        Some(TerminalColor::Color(_)) => theme.cursor.map(hex),
        _ => None,
    };
    let style: &'static str = config.cursor.style.into();
    PresentationAppearance {
        foreground: Some(hex(theme.foreground)),
        background: Some(hex(theme.background)),
        cursor,
        palette: theme
            .ansi()
            .map(|ansi| ansi.iter().copied().map(hex).collect())
            .unwrap_or_default(),
        cursor_style: Some(style.to_owned()),
        cursor_blink: config.cursor.style_blink,
    }
}

#[cfg(test)]
mod tests {
    use ngterm_core::chrome::Rgb;
    use ngterm_core::ghostty_config::{Colors, Cursor, CursorStyle};

    use super::*;

    fn look(cursor: Cursor) -> PresentationAppearance {
        let config = GhosttyConfig {
            cursor,
            ..GhosttyConfig::default()
        };
        look_of(&config, &ThemeColors::from_config(&Colors::default(), &config.cursor))
    }

    #[test]
    fn the_look_has_the_terminals_colors_and_cursor() {
        let sent = look(Cursor {
            style: CursorStyle::BlockHollow,
            style_blink: Some(false),
            color: Some(TerminalColor::Color(Rgb { r: 255, g: 1, b: 16 })),
            ..Cursor::default()
        });
        assert_eq!(sent.cursor.as_deref(), Some("#ff0110"));
        assert_eq!(sent.cursor_style.as_deref(), Some("block_hollow"));
        assert_eq!(sent.cursor_blink, Some(false));
        assert_eq!(sent.palette.len(), 16);
        for color in [&sent.foreground, &sent.background] {
            assert!(
                color
                    .as_deref()
                    .is_some_and(|hex| hex.len() == 7 && hex.starts_with('#'))
            );
        }
    }

    #[test]
    fn a_cursor_with_no_color_of_its_own_and_no_blink_leaves_both_to_the_phone() {
        for color in [None, Some(TerminalColor::CellForeground)] {
            let sent = look(Cursor {
                color,
                ..Cursor::default()
            });
            assert_eq!((sent.cursor, sent.cursor_blink), (None, None));
        }
    }
}
