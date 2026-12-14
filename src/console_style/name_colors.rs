use ratatui::style::Color;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// Terminal color capability, including for views rendered by the daemon on the
/// terminal client's behalf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NameColors {
    #[default]
    Plain,
    Ansi16,
    Ansi256,
    Truecolor,
}

impl NameColors {
    pub(crate) fn for_stdout() -> Self {
        if !super::stdout_color_enabled() {
            return Self::Plain;
        }
        match supports_color::on_cached(supports_color::Stream::Stdout) {
            Some(level) if level.has_16m => Self::Truecolor,
            Some(level) if level.has_256 => Self::Ansi256,
            _ => Self::Ansi16,
        }
    }

    pub(crate) fn enabled(self) -> bool {
        self != Self::Plain
    }

    pub(crate) fn paint(self, text: &str, name: &str, bold: bool) -> String {
        let bold = if bold { "1;" } else { "" };
        let foreground = match self.foreground(name) {
            None => return text.to_string(),
            Some(Foreground::Rgb([r, g, b])) => format!("38;2;{r};{g};{b}"),
            Some(Foreground::Indexed(index)) => format!("38;5;{index}"),
            Some(Foreground::Basic(index)) if index < 8 => (30 + index).to_string(),
            Some(Foreground::Basic(index)) => (90 + index - 8).to_string(),
        };
        format!("\u{1b}[{bold}{foreground}m{text}\u{1b}[0m")
    }

    pub(crate) fn ratatui(self, name: &str) -> Color {
        match self.foreground(name) {
            None => Color::Reset,
            Some(Foreground::Rgb([r, g, b])) => Color::Rgb(r, g, b),
            Some(Foreground::Basic(index) | Foreground::Indexed(index)) => Color::Indexed(index),
        }
    }

    fn foreground(self, name: &str) -> Option<Foreground> {
        if self == Self::Plain {
            return None;
        }
        let rgb = base_rgb(hash_slot_and_hue(name).2);
        match self {
            Self::Plain => None,
            Self::Truecolor => Some(Foreground::Rgb(rgb)),
            Self::Ansi16 => Some(Foreground::Basic(nearest_index(rgb, 0..16))),
            // Entries 0–15 are theme-defined in a 256-color terminal.
            Self::Ansi256 => Some(Foreground::Indexed(nearest_index(rgb, 16..=255))),
        }
    }
}

enum Foreground {
    Basic(u8),
    Indexed(u8),
    Rgb([u8; 3]),
}

const HUES: [u16; 18] = [
    6, 20, 34, 48, 62, 100, 130, 172, 196, 214, 232, 250, 268, 286, 304, 322, 340, 354,
];

fn hash_slot_and_hue(name: &str) -> (u64, usize, u16) {
    let normalized: String = name
        .trim_matches([' ', '\t', '\r', '\n'])
        .to_ascii_lowercase()
        .nfc()
        .collect();
    let hash = normalized
        .bytes()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    let slot = if normalized.is_empty() {
        0
    } else {
        (hash % HUES.len() as u64) as usize
    };
    (hash, slot, HUES[slot])
}

fn base_rgb(hue: u16) -> [u8; 3] {
    const SATURATION: f64 = 0.55;
    const LIGHTNESS: f64 = 0.32;
    let chroma = (1.0 - (2.0 * LIGHTNESS - 1.0).abs()) * SATURATION;
    let sector = f64::from(hue) / 60.0;
    let secondary = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let offset = LIGHTNESS - chroma / 2.0;
    let rgb = match sector as u8 {
        0 => [chroma, secondary, 0.0],
        1 => [secondary, chroma, 0.0],
        2 => [0.0, chroma, secondary],
        3 => [0.0, secondary, chroma],
        4 => [secondary, 0.0, chroma],
        _ => [chroma, 0.0, secondary],
    };
    rgb.map(|channel| ((channel + offset) * 255.0).round() as u8)
}

fn nearest_index(rgb: [u8; 3], indices: impl Iterator<Item = u8>) -> u8 {
    indices
        .min_by_key(|&index| {
            rgb.into_iter()
                .zip(ansi_rgb(index))
                .map(|(target, available)| i32::from(target.abs_diff(available)).pow(2))
                .sum::<i32>()
        })
        .expect("ANSI color range is nonempty")
}

fn ansi_rgb(index: u8) -> [u8; 3] {
    const BASIC: [[u8; 3]; 16] = [
        [0, 0, 0],
        [128, 0, 0],
        [0, 128, 0],
        [128, 128, 0],
        [0, 0, 128],
        [128, 0, 128],
        [0, 128, 128],
        [192, 192, 192],
        [128, 128, 128],
        [255, 0, 0],
        [0, 255, 0],
        [255, 255, 0],
        [0, 0, 255],
        [255, 0, 255],
        [0, 255, 255],
        [255, 255, 255],
    ];
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match index {
        0..=15 => BASIC[usize::from(index)],
        16..=231 => {
            let cube_index = usize::from(index - 16);
            [
                CUBE[cube_index / 36],
                CUBE[cube_index / 6 % 6],
                CUBE[cube_index % 6],
            ]
        }
        232..=255 => [8 + 10 * (index - 232); 3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_color_recipe_vectors() {
        for (name, hash, slot, hue, expected_rgb) in [
            ("tts29", 0xfac844d74b4d1ebb, 1, 20, [0x7e, 0x43, 0x25]),
            ("household", 0x351ec05e8db2f43a, 0, 6, [0x7e, 0x2e, 0x25]),
            ("mosaico", 0x13fa5d15ad0d3e42, 10, 232, [0x25, 0x31, 0x7e]),
            (
                "work-organizer",
                0x5115c793aa26f1f0,
                6,
                130,
                [0x25, 0x7e, 0x34],
            ),
            ("codex", 0x2ffb778dfae54384, 12, 268, [0x4f, 0x25, 0x7e]),
            ("claude", 0x239194803edf98f7, 9, 214, [0x25, 0x4c, 0x7e]),
            ("digdig", 0xd25732a9a2b95581, 9, 214, [0x25, 0x4c, 0x7e]),
            ("spiti", 0x8b6b5e8adbd32936, 16, 340, [0x7e, 0x25, 0x43]),
            ("Café", 0x48e8823acfa40d89, 11, 250, [0x34, 0x25, 0x7e]),
        ] {
            assert_eq!(hash_slot_and_hue(name), (hash, slot, hue), "{name}");
            let actual_rgb = base_rgb(hue);
            for (actual, expected) in actual_rgb.into_iter().zip(expected_rgb) {
                assert!(actual.abs_diff(expected) <= 1, "{name}: {actual_rgb:?}");
            }
        }
    }

    #[test]
    fn names_trim_ascii_space_fold_ascii_case_and_compose() {
        assert_eq!(
            hash_slot_and_hue(" \tTTS29\r\n"),
            (0xfac844d74b4d1ebb, 1, 20)
        );
        assert_eq!(
            hash_slot_and_hue(" CAFE\u{301} "),
            (0x48e8823acfa40d89, 11, 250)
        );
        assert_ne!(hash_slot_and_hue("CAFÉ"), hash_slot_and_hue("café"));
        assert_ne!(
            hash_slot_and_hue("\u{2003}tts29"),
            hash_slot_and_hue("tts29")
        );
        assert_eq!(hash_slot_and_hue(" \t\n"), (0xcbf29ce484222325, 0, 6));
    }

    #[test]
    fn terminal_colors_use_rgb_or_the_nearest_available_index() {
        assert_eq!(NameColors::Plain.paint("codex", "codex", true), "codex");
        assert_eq!(
            NameColors::Truecolor.paint("codex", "codex", true),
            "\u{1b}[1;38;2;79;37;126mcodex\u{1b}[0m",
        );
        assert_eq!(
            NameColors::Ansi256.paint("codex", "codex", false),
            "\u{1b}[38;5;54mcodex\u{1b}[0m",
        );
        assert_eq!(
            NameColors::Ansi16.paint("codex", "codex", false),
            "\u{1b}[35mcodex\u{1b}[0m",
        );
        assert_eq!(
            NameColors::Truecolor.ratatui("codex"),
            Color::Rgb(79, 37, 126)
        );
        assert_eq!(NameColors::Ansi256.ratatui("codex"), Color::Indexed(54));
    }
}
