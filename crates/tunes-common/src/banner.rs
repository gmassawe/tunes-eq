//! Styled terminal banner for `tuneseq` and `tuneseqd` CLI help output.
//!
//! Renders a retro pixel-block `tunesEQ` wordmark with a subtle drop shadow in
//! the application's Studio Blue (`tunes`) and Studio Orange (`EQ`) palette.
//! Automatically degrades across TrueColor, 256-color, 16-color, and plain text
//! while honoring `NO_COLOR`, `CLICOLOR`, `CLICOLOR_FORCE`, and TTY detection.

use std::fmt::Write as _;
use std::io::IsTerminal;

/// Terminal color capability detected for CLI output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Plain,
    Ansi16,
    Ansi256,
    TrueColor,
}

impl ColorMode {
    /// Detect the best color mode for stdout, honoring `NO_COLOR` and TTY state.
    pub fn detect_stdout() -> Self {
        let is_tty = std::io::stdout().is_terminal();
        Self::detect_from_env(is_tty, |key| std::env::var(key).ok())
    }

    /// Testable color-mode detection using injected TTY and environment lookup.
    pub fn detect_from_env<F>(is_tty: bool, env_var: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(val) = env_var("NO_COLOR") {
            if !val.is_empty() {
                return Self::Plain;
            }
        }
        if let Some(val) = env_var("CLICOLOR") {
            if val == "0" {
                return Self::Plain;
            }
        }

        let force_color = env_var("CLICOLOR_FORCE")
            .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(false);

        if !is_tty && !force_color {
            return Self::Plain;
        }

        let term = env_var("TERM").unwrap_or_default().to_ascii_lowercase();
        if term == "dumb" && !force_color {
            return Self::Plain;
        }

        let colorterm = env_var("COLORTERM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if colorterm.contains("truecolor") || colorterm.contains("24bit") {
            return Self::TrueColor;
        }
        if term.contains("256color") || term.contains("kitty") || term.contains("alacritty") {
            return Self::Ansi256;
        }
        if force_color {
            return Self::TrueColor;
        }
        Self::Ansi16
    }
}

/// Logical style token for each cell in the block-art banner grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellStyle {
    Empty,
    BlueFg,
    BlueShadow,
    OrangeFg,
    OrangeShadow,
}

/// 7-row pixel-serif glyph rows for `tunesEQ` (uniform 2-column vertical stems).
const GLYPH_T: [&str; 7] = [
    "  ████ ",
    "   ██  ",
    " ██████",
    "   ██  ",
    "   ██  ",
    "   ██ █",
    "    ███",
];
const GLYPH_U: [&str; 7] = [
    "         ",
    "         ",
    "████ ████",
    " ██   ██ ",
    " ██   ██ ",
    " ██   ██ ",
    "  ███████",
];
const GLYPH_N: [&str; 7] = [
    "         ",
    "         ",
    "████████ ",
    " ██   ██ ",
    " ██   ██ ",
    " ██   ██ ",
    "████ ████",
];
const GLYPH_E_LOWER: [&str; 7] = [
    "        ",
    "        ",
    " ██████ ",
    "██    ██",
    "████████",
    "██      ",
    " ██████ ",
];
const GLYPH_S: [&str; 7] = [
    "       ",
    "       ",
    " ██████",
    "██     ",
    " █████ ",
    "     ██",
    "██████ ",
];
const GLYPH_E_UPPER: [&str; 7] = [
    "█████████",
    " ██     █",
    " ██  █   ",
    " █████   ",
    " ██  █   ",
    " ██     █",
    "█████████",
];
const GLYPH_Q: [&str; 7] = [
    "  ██████   ",
    " ██    ██  ",
    "██      ██ ",
    "██      ██ ",
    "██   ██ ██ ",
    " ██   ███  ",
    "  ██████ ██",
];

/// Render the `tunesEQ` CLI banner using auto-detected stdout color capabilities.
pub fn render_cli_banner(subtitle: &str, version: &str) -> String {
    render_cli_banner_with_mode(subtitle, version, ColorMode::detect_stdout())
}

/// Render the `tunesEQ` CLI banner for a specific [`ColorMode`].
///
/// The block art is 68 columns wide so it fits cleanly inside 80-column terminals
/// without wrapping.
pub fn render_cli_banner_with_mode(subtitle: &str, version: &str, mode: ColorMode) -> String {
    let glyphs: [(&[&str; 7], bool, usize); 7] = [
        (&GLYPH_T, true, 0),
        (&GLYPH_U, true, 1),
        (&GLYPH_N, true, 1),
        (&GLYPH_E_LOWER, true, 1),
        (&GLYPH_S, true, 1),
        (&GLYPH_E_UPPER, false, 2),
        (&GLYPH_Q, false, 1),
    ];

    let mut mask_rows: [Vec<(bool, bool)>; 7] = std::array::from_fn(|_| Vec::with_capacity(68));
    for (glyph, is_blue, gap) in glyphs {
        for (r, row) in glyph.iter().enumerate() {
            for _ in 0..gap {
                mask_rows[r].push((false, is_blue));
            }
            for ch in row.chars() {
                mask_rows[r].push((ch == '█', is_blue));
            }
        }
    }

    let width = mask_rows[0].len() + 1;
    let mut grid = vec![vec![(' ', CellStyle::Empty); width]; 8];

    // Pass 1: shaded drop shadow offset down-left by (dx = -1, dy = +1).
    for (r, row) in mask_rows.iter().enumerate() {
        for (c, &(filled, is_blue)) in row.iter().enumerate() {
            if filled {
                let style = if is_blue {
                    CellStyle::BlueShadow
                } else {
                    CellStyle::OrangeShadow
                };
                grid[r + 1][c] = ('░', style);
            }
        }
    }

    // Pass 2: crisp foreground blocks on top.
    for (r, row) in mask_rows.iter().enumerate() {
        for (c, &(filled, is_blue)) in row.iter().enumerate() {
            if filled {
                let style = if is_blue {
                    CellStyle::BlueFg
                } else {
                    CellStyle::OrangeFg
                };
                grid[r][c + 1] = ('█', style);
            }
        }
    }

    let mut out = String::with_capacity(2048);
    for (row_idx, row) in grid.iter().enumerate() {
        let trimmed_len = row
            .iter()
            .rposition(|&(ch, _)| ch != ' ')
            .map(|i| i + 1)
            .unwrap_or(0);
        let mut active_style = CellStyle::Empty;
        for &(ch, style) in &row[..trimmed_len] {
            if mode != ColorMode::Plain && style != active_style {
                write_cell_ansi(&mut out, style, row_idx, mode);
                active_style = style;
            }
            out.push(ch);
        }
        if mode != ColorMode::Plain && active_style != CellStyle::Empty {
            out.push_str("\x1b[0m");
        }
        out.push('\n');
    }

    // Compact metadata block directly beneath the wordmark using matching blue/orange accents.
    const AUTHOR: &str = "George Massawe";
    const REPO: &str = "https://github.com/gmassawe/tunes-eq";
    out.push('\n');
    match mode {
        ColorMode::Plain => {
            let _ = write!(
                out,
                " tunesEQ v{version} - {subtitle}\n Author: {AUTHOR} - {REPO}"
            );
        }
        ColorMode::TrueColor => {
            // Studio Blue (#60a5fa), Studio Orange (#fb923c), Muted Slate (#94a3b8).
            let _ = write!(
                out,
                " \x1b[1;38;2;96;165;250mtunes\x1b[38;2;251;146;60mEQ\x1b[0m \x1b[38;2;56;189;248mv{version}\x1b[0m \x1b[38;2;148;163;184m- {subtitle}\x1b[0m\n \x1b[1;38;2;251;146;60mAuthor:\x1b[0m \x1b[1;38;2;238;242;248m{AUTHOR}\x1b[0m \x1b[38;2;148;163;184m-\x1b[0m \x1b[38;2;96;165;250m{REPO}\x1b[0m"
            );
        }
        ColorMode::Ansi256 => {
            let _ = write!(
                out,
                " \x1b[1;38;5;75mtunes\x1b[38;5;208mEQ\x1b[0m \x1b[38;5;39mv{version}\x1b[0m \x1b[38;5;246m- {subtitle}\x1b[0m\n \x1b[1;38;5;208mAuthor:\x1b[0m \x1b[1;39m{AUTHOR}\x1b[0m \x1b[38;5;246m-\x1b[0m \x1b[38;5;75m{REPO}\x1b[0m"
            );
        }
        ColorMode::Ansi16 => {
            let _ = write!(
                out,
                " \x1b[1;94mtunes\x1b[33mEQ\x1b[0m \x1b[96mv{version}\x1b[0m \x1b[90m-\x1b[0m {subtitle}\n \x1b[1;33mAuthor:\x1b[0m \x1b[1;39m{AUTHOR}\x1b[0m \x1b[90m-\x1b[0m \x1b[94m{REPO}\x1b[0m"
            );
        }
    }

    out
}

fn write_cell_ansi(out: &mut String, style: CellStyle, row_idx: usize, mode: ColorMode) {
    match (mode, style) {
        (_, CellStyle::Empty) => out.push_str("\x1b[0m"),
        // TrueColor palette derived directly from resources/styles/tokens-dark.css:
        // Studio Blue top-lit gradient (#38bdf8 -> #60a5fa -> #3b82f6)
        // Studio Orange top-lit gradient (#f5b041 -> #fb923c -> #f97316)
        (ColorMode::TrueColor, CellStyle::BlueFg) => {
            let seq = match row_idx {
                0..=2 => "\x1b[38;2;56;189;248m",
                3..=4 => "\x1b[38;2;96;165;250m",
                _ => "\x1b[38;2;59;130;246m",
            };
            out.push_str(seq);
        }
        (ColorMode::TrueColor, CellStyle::OrangeFg) => {
            let seq = match row_idx {
                0..=2 => "\x1b[38;2;245;176;65m",
                3..=4 => "\x1b[38;2;251;146;60m",
                _ => "\x1b[38;2;249;115;22m",
            };
            out.push_str(seq);
        }
        (ColorMode::TrueColor, CellStyle::BlueShadow) => {
            out.push_str("\x1b[38;2;62;82;117m");
        }
        (ColorMode::TrueColor, CellStyle::OrangeShadow) => {
            out.push_str("\x1b[38;2;122;71;32m");
        }
        (ColorMode::Ansi256, CellStyle::BlueFg) => {
            let seq = match row_idx {
                0..=2 => "\x1b[38;5;39m",
                3..=4 => "\x1b[38;5;75m",
                _ => "\x1b[38;5;33m",
            };
            out.push_str(seq);
        }
        (ColorMode::Ansi256, CellStyle::OrangeFg) => {
            let seq = match row_idx {
                0..=2 => "\x1b[38;5;214m",
                3..=4 => "\x1b[38;5;208m",
                _ => "\x1b[38;5;202m",
            };
            out.push_str(seq);
        }
        (ColorMode::Ansi256, CellStyle::BlueShadow | CellStyle::OrangeShadow) => {
            out.push_str("\x1b[38;5;240m");
        }
        (ColorMode::Ansi16, CellStyle::BlueFg) => out.push_str("\x1b[1;94m"),
        (ColorMode::Ansi16, CellStyle::OrangeFg) => out.push_str("\x1b[1;33m"),
        (ColorMode::Ansi16, CellStyle::BlueShadow | CellStyle::OrangeShadow) => {
            out.push_str("\x1b[90m");
        }
        (ColorMode::Plain, _) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_banner_has_no_ansi_and_fits_80_columns() {
        let rendered = render_cli_banner_with_mode(
            "Native Linux desktop music equalizer",
            "0.1.0",
            ColorMode::Plain,
        );
        assert!(
            !rendered.contains('\x1b'),
            "plain banner must not emit ANSI escapes"
        );
        assert!(rendered.contains("tunesEQ v0.1.0 - Native Linux desktop music equalizer"));
        assert!(rendered.contains("Author: George Massawe - https://github.com/gmassawe/tunes-eq"));
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(
            lines.len(),
            11,
            "expected 8 art rows + 1 spacer + 2 metadata rows"
        );
        for line in lines {
            assert!(
                line.chars().count() <= 80,
                "banner line exceeded 80 columns: {} chars",
                line.chars().count()
            );
        }
    }

    #[test]
    fn truecolor_banner_uses_app_blue_and_orange_palette() {
        let rendered = render_cli_banner_with_mode(
            "Native Linux desktop music equalizer",
            "0.1.0",
            ColorMode::TrueColor,
        );
        assert!(rendered.contains("\x1b[38;2;56;189;248m"));
        assert!(rendered.contains("\x1b[38;2;59;130;246m"));
        assert!(rendered.contains("\x1b[38;2;245;176;65m"));
        assert!(rendered.contains("\x1b[38;2;249;115;22m"));
        assert!(rendered.contains("\x1b[0m"));
    }

    #[test]
    fn color_detection_respects_no_color_and_non_tty() {
        let no_color = ColorMode::detect_from_env(true, |k| match k {
            "NO_COLOR" => Some("1".to_string()),
            "COLORTERM" => Some("truecolor".to_string()),
            _ => None,
        });
        assert_eq!(no_color, ColorMode::Plain);

        let non_tty = ColorMode::detect_from_env(false, |k| match k {
            "COLORTERM" => Some("truecolor".to_string()),
            _ => None,
        });
        assert_eq!(non_tty, ColorMode::Plain);

        let tty_truecolor = ColorMode::detect_from_env(true, |k| match k {
            "COLORTERM" => Some("truecolor".to_string()),
            _ => None,
        });
        assert_eq!(tty_truecolor, ColorMode::TrueColor);

        let forced = ColorMode::detect_from_env(false, |k| match k {
            "CLICOLOR_FORCE" => Some("1".to_string()),
            "COLORTERM" => Some("truecolor".to_string()),
            _ => None,
        });
        assert_eq!(forced, ColorMode::TrueColor);
    }
}
