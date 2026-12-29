//! The logo: a pixel-art cat and the wordmark, two pixels to a cell, in the theme's colours.

use crate::theme::UiTheme;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use std::time::Duration;

/// `#` outline and wordmark, `o` face, `G` eye, `n` nose.
const GRID: [&[u8; 35]; 12] = [
    b".##.......##.......................",
    b".#o#.....#o#.......................",
    b".#oo#####oo#....#...#.###..###..##.",
    b".#ooooooooo#....##.##..#..#....#..#",
    b"#ooooooooooo#...#.#.#..#..#....#..#",
    b"#ooooooooooo#...#...#..#...##..#..#",
    b"#oGGGoooGGGo#...#...#..#.....#.#..#",
    b"#ooooonooooo#...#...#..#.....#.#..#",
    b".#ooooooooo#....#...#.###.###...##.",
    b"..#ooooooo#........................",
    b"...##ooo##.........................",
    b".....###...........................",
];
/// The `(row, column)` pixels of the grid each open mouth covers.
const SMALL_MOUTH: [(usize, usize); 1] = [(8, 6)];
const OPEN_MOUTH: [(usize, usize); 4] = [(8, 5), (8, 6), (8, 7), (9, 6)];
/// A black cat in every theme.
const FACE: Color = Color::Rgb(0x15, 0x15, 0x1e);
/// The rows of pixels drawn: the grid and the one it bobs through.
const PIXEL_ROWS: usize = GRID.len() + 2;
/// Cells the logo takes, in every pose.
pub const WIDTH: u16 = GRID[0].len() as u16;
pub const ROWS: usize = PIXEL_ROWS / 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pixel {
    Outline,
    Face,
    Eye,
    Nose,
    Mouth,
}

impl Pixel {
    /// `None` is the terminal's own text colour.
    fn color(self, theme: &UiTheme) -> Option<Color> {
        match self {
            Self::Outline => theme.primary.fg,
            Self::Face => Some(FACE),
            Self::Eye => theme.diff_add.fg,
            Self::Nose => theme.muted.fg,
            Self::Mouth => theme.diff_delete.fg,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouth {
    Shut,
    Small,
    Open,
}

/// One frame of the animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pose {
    /// Bobbed up a pixel.
    pub up: bool,
    pub eyes_shut: bool,
    pub mouth: Mouth,
}

impl Pose {
    pub const REST: Self = Self {
        up: false,
        eyes_shut: false,
        mouth: Mouth::Shut,
    };
}

/// The pose `elapsed` into the animation, which plays once and then rests.
pub fn pose_at(elapsed: Duration) -> Pose {
    let (up, eyes_shut, mouth) = match elapsed.as_millis() {
        250..350 | 1450..1550 => (false, true, Mouth::Shut),
        650..800 | 1300..1350 => (true, false, Mouth::Small),
        800..1300 => (true, false, Mouth::Open),
        1350..1450 => (false, false, Mouth::Small),
        _ => return Pose::REST,
    };
    Pose {
        up,
        eyes_shut,
        mouth,
    }
}

/// The pixels of `pose`, `None` where the terminal shows through.
fn canvas(pose: Pose) -> [[Option<Pixel>; 35]; PIXEL_ROWS] {
    let mouth: &[(usize, usize)] = match pose.mouth {
        Mouth::Shut => &[],
        Mouth::Small => &SMALL_MOUTH,
        Mouth::Open => &OPEN_MOUTH,
    };
    let top = usize::from(!pose.up);
    let mut canvas = [[None; 35]; PIXEL_ROWS];
    for (y, row) in GRID.iter().enumerate() {
        for (x, byte) in row.iter().enumerate() {
            canvas[top + y][x] = match byte {
                _ if mouth.contains(&(y, x)) => Some(Pixel::Mouth),
                b'#' => Some(Pixel::Outline),
                b'o' => Some(Pixel::Face),
                b'G' if !pose.eyes_shut => Some(Pixel::Eye),
                b'G' | b'n' => Some(Pixel::Nose),
                _ => None,
            };
        }
    }
    canvas
}

/// The cell showing `top` over `bottom`. An outline pixel is always the foreground, as it may
/// have no colour to be a background with. The face is always the background, so that where
/// styles are dropped the glyphs alone still draw the cat.
fn cell(top: Option<Pixel>, bottom: Option<Pixel>, theme: &UiTheme) -> Span<'static> {
    let color = |pixel: Pixel| pixel.color(theme);
    let (glyph, fg, bg) = match (top, bottom) {
        (None, None) => (" ", None, None),
        (Some(top), None) => ("\u{2580}", color(top), None),
        (None, Some(bottom)) => ("\u{2584}", color(bottom), None),
        (Some(Pixel::Face), Some(Pixel::Face)) => (" ", None, color(Pixel::Face)),
        (Some(top), Some(bottom)) if color(top) == color(bottom) => ("\u{2588}", color(top), None),
        (Some(top @ Pixel::Face), Some(bottom)) | (Some(top), Some(bottom @ Pixel::Outline)) => {
            ("\u{2584}", color(bottom), color(top))
        }
        (Some(top), Some(bottom)) => ("\u{2580}", color(top), color(bottom)),
    };
    let style = Style {
        fg,
        bg,
        ..Style::default()
    };
    Span::styled(glyph, style)
}

/// The logo's rows, a span for each cell.
pub fn lines(pose: Pose, theme: &UiTheme) -> Vec<Line<'static>> {
    canvas(pose)
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[top, bottom]| {
            Line::from_iter(
                top.iter()
                    .zip(bottom)
                    .map(|(&top, &bottom)| cell(top, bottom, theme)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::colors;
    use miso_core::config::ThemeName;
    use ratatui::style::Color;

    const ART: [&str; 7] = [
        " ▄▄       ▄▄",
        " █ ▀▄▄▄▄▄▀ █    ▄   ▄ ▄▄▄  ▄▄▄  ▄▄",
        "▄▀         ▀▄   █▀▄▀█  █  █    █  █",
        "█ ▄▄▄   ▄▄▄ █   █   █  █   ▀▀▄ █  █",
        "▀▄    ▀    ▄▀   █   █ ▄█▄ ▄▄▄▀ ▀▄▄▀",
        "  ▀▄▄   ▄▄▀",
        "     ▀▀▀",
    ];

    const THEMES: [ThemeName; 5] = [
        ThemeName::Default,
        ThemeName::Catppuccin,
        ThemeName::Dracula,
        ThemeName::Gruvbox,
        ThemeName::Solarized,
    ];

    fn glyphs(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.spans.iter().map(|span| &*span.content).collect())
            .collect()
    }

    /// The top and bottom pixel of a cell of the logo, as colours; `None` is transparent and
    /// `Some(None)` the terminal's own text colour.
    fn pixels(
        pose: Pose,
        theme: &UiTheme,
        row: usize,
        column: usize,
    ) -> [Option<Option<Color>>; 2] {
        let span = lines(pose, theme)[row / 2].spans[column].clone();
        let (fg, bg) = (span.style.fg, span.style.bg);
        match &*span.content {
            "█" => [Some(fg), Some(fg)],
            "▀" => [Some(fg), bg.map(Some)],
            "▄" => [bg.map(Some), Some(fg)],
            _ => [bg.map(Some), bg.map(Some)],
        }
    }

    fn pixel(pose: Pose, theme: &UiTheme, y: usize, x: usize) -> Option<Option<Color>> {
        pixels(pose, theme, y, x)[y % 2]
    }

    #[test]
    fn the_glyphs_alone_draw_the_cat() {
        for name in THEMES {
            let glyphs = glyphs(&lines(Pose::REST, colors(name)));
            let trimmed: Vec<&str> = glyphs.iter().map(|row| row.trim_end()).collect();
            assert_eq!(trimmed, ART);
        }
    }

    #[test]
    fn every_pose_is_35_by_7_cells() {
        for ms in (0..3000).step_by(50) {
            let lines = lines(
                pose_at(Duration::from_millis(ms)),
                colors(ThemeName::Default),
            );
            assert_eq!(lines.len(), 7);
            assert!(lines.iter().all(|line| line.width() == 35), "{ms}");
            assert!(lines.iter().all(|line| line.spans.len() == 35), "{ms}");
        }
    }

    #[test]
    fn each_part_takes_its_colour_from_the_theme() {
        let face = Some(Some(Color::Rgb(0x15, 0x15, 0x1e)));
        let open = Pose {
            mouth: Mouth::Open,
            ..Pose::REST
        };
        let shut = Pose {
            eyes_shut: true,
            ..Pose::REST
        };
        for name in THEMES {
            let theme = colors(name);
            // Grid rows sit a canvas row lower at rest.
            assert_eq!(pixel(Pose::REST, theme, 1, 1), Some(theme.primary.fg));
            assert_eq!(pixel(Pose::REST, theme, 3, 2), face);
            assert_eq!(pixel(Pose::REST, theme, 7, 2), Some(theme.diff_add.fg));
            assert_eq!(pixel(Pose::REST, theme, 8, 6), Some(theme.muted.fg));
            assert_eq!(pixel(shut, theme, 7, 2), Some(theme.muted.fg));
            assert_eq!(pixel(Pose::REST, theme, 9, 5), face);
            assert_eq!(pixel(open, theme, 9, 5), Some(theme.diff_delete.fg));
            assert_eq!(pixel(open, theme, 10, 6), Some(theme.diff_delete.fg));
            assert_eq!(pixel(Pose::REST, theme, 1, 0), None);
            // The wordmark is in the outline's colour.
            assert_eq!(pixel(Pose::REST, theme, 3, 16), Some(theme.primary.fg));
        }
    }

    #[test]
    fn themes_differ_only_in_colour() {
        assert_ne!(
            lines(Pose::REST, colors(ThemeName::Dracula)),
            lines(Pose::REST, colors(ThemeName::Gruvbox))
        );
        // The default theme's outline is the terminal's text colour, so it cannot be a
        // background: the glyph is turned instead, but the pixels are the same.
        for name in THEMES {
            for row in 0..14 {
                for column in 0..35 {
                    let shape = |name| pixel(Pose::REST, colors(name), row, column).is_some();
                    assert_eq!(shape(name), shape(ThemeName::Default), "{row} {column}");
                }
            }
        }
    }

    #[test]
    fn transparent_halves_leave_the_background_unset() {
        let theme = colors(ThemeName::Default);
        for span in lines(Pose::REST, theme).iter().flat_map(|line| &line.spans) {
            if let Some(bg) = span.style.bg {
                assert!(matches!(&*span.content, " " | "▀" | "▄"), "{bg}");
            }
        }
        assert_eq!(
            glyphs(&lines(Pose::REST, theme))[0].chars().next(),
            Some(' ')
        );
        assert_eq!(
            lines(Pose::REST, theme)[0].spans[0].style,
            Default::default()
        );
    }

    #[test]
    fn a_bob_up_lifts_the_cat_and_the_wordmark_by_a_pixel() {
        let theme = colors(ThemeName::Catppuccin);
        let up = Pose {
            up: true,
            ..Pose::REST
        };
        for y in 0..13 {
            for x in 0..35 {
                assert_eq!(pixel(up, theme, y, x), pixel(Pose::REST, theme, y + 1, x));
            }
        }
    }

    #[test]
    fn the_timeline_gives_each_pose_from_its_start_and_then_rests() {
        let shut = Pose {
            eyes_shut: true,
            ..Pose::REST
        };
        let pose = |up, mouth| Pose {
            up,
            mouth,
            ..Pose::REST
        };
        let timeline = [
            (0, 250, Pose::REST),
            (250, 350, shut),
            (350, 650, Pose::REST),
            (650, 800, pose(true, Mouth::Small)),
            (800, 1300, pose(true, Mouth::Open)),
            (1300, 1350, pose(true, Mouth::Small)),
            (1350, 1450, pose(false, Mouth::Small)),
            (1450, 1550, shut),
            (1550, 60_000, Pose::REST),
        ];
        for (from, to, pose) in timeline {
            for ms in [from, to - 1] {
                assert_eq!(pose_at(Duration::from_millis(ms)), pose, "{ms}");
            }
        }
    }
}
