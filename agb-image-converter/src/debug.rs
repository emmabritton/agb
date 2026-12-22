//! Support for the optional `debug` flag accepted by the graphics importing macros.
//!
//! The report is printed to stderr while the macro is being expanded, so it shows up
//! in the output of `cargo build` whenever the crate using the macro is recompiled.

use std::collections::{BTreeSet, HashSet};
use std::fmt;

use syn::{LitInt, Token, parse::ParseStream};

use crate::colour::Colour;

mod kw {
    syn::custom_keyword!(debug);
}

/// Print the number of tiles, palettes and colours
pub(crate) const LEVEL_SUMMARY: u8 = 1;
/// As above, plus the number of colours, new colours and the palettes used per file
pub(crate) const LEVEL_FILES: u8 = 2;
/// As above, plus the list of colours per file
pub(crate) const LEVEL_COLOURS: u8 = 3;

#[derive(Debug, Clone)]
pub(crate) struct DebugFlag {
    pub level: u8,
    /// Where the macro was invoked, as `file:line`
    pub location: String,
}

impl DebugFlag {
    /// Parses `debug,` or `debug = N,` (the comma is optional if it is the last thing in the input).
    ///
    /// Returns `None` without consuming anything if the input doesn't start with the debug flag.
    pub fn parse_optional(input: ParseStream) -> syn::Result<Option<Self>> {
        // `debug => "file"` is an image named debug in include_background_gfx
        if !input.peek(kw::debug) || input.peek2(Token![=>]) {
            return Ok(None);
        }

        let keyword: kw::debug = input.parse()?;

        let level = if input.peek(Token![=]) {
            let _: Token![=] = input.parse()?;
            let level: LitInt = input.parse()?;

            match level.base10_parse::<u8>() {
                Ok(value @ LEVEL_SUMMARY..=LEVEL_COLOURS) => value,
                _ => {
                    return Err(syn::Error::new_spanned(
                        level,
                        "Debug level must be 1, 2 or 3",
                    ));
                }
            }
        } else {
            LEVEL_SUMMARY
        };

        if !input.is_empty() {
            let _: Token![,] = input.parse()?;
        }

        let span = keyword.span.unwrap();

        Ok(Some(Self {
            level,
            location: format!("{}:{}", span.file(), span.line()),
        }))
    }
}

pub(crate) enum Pixel {
    /// Will end up as the transparent colour, so doesn't count as a colour
    Transparent,
    Opaque {
        /// What the converter considers this colour to be when deciding if two colours are the same
        key: Colour,
        /// The colour as it is in the source file
        shown: Colour,
    },
}

/// Keeps track of which colours have been seen so far in a single macro call
#[derive(Default)]
pub(crate) struct ColourTracker {
    seen: HashSet<Colour>,
}

impl ColourTracker {
    /// Records all the colours for a single file. Files must be passed in the order they
    /// are given to the macro, since a colour is new the first time it is seen.
    pub fn record(&mut self, pixels: impl IntoIterator<Item = Pixel>) -> FileColours {
        let mut in_this_file = HashSet::new();
        let mut file_colours = FileColours::default();

        for pixel in pixels {
            match pixel {
                Pixel::Transparent => file_colours.has_transparency = true,
                Pixel::Opaque { key, shown } => {
                    if in_this_file.insert(key) {
                        let is_new = self.seen.insert(key);
                        file_colours.colours.push(FileColour { key, shown, is_new });
                    }
                }
            }
        }

        file_colours
    }

    /// The total number of distinct colours seen so far
    pub fn total(&self) -> usize {
        self.seen.len()
    }
}

pub(crate) struct FileColour {
    pub key: Colour,
    pub shown: Colour,
    pub is_new: bool,
}

#[derive(Default)]
pub(crate) struct FileColours {
    /// In the order they were first seen in the file
    pub colours: Vec<FileColour>,
    pub has_transparency: bool,
}

impl FileColours {
    fn new_count(&self) -> usize {
        self.colours.iter().filter(|colour| colour.is_new).count()
    }
}

pub(crate) struct FileReport {
    pub name: String,
    pub details: Vec<(&'static str, String)>,
    pub colours: FileColours,
    pub palettes: BTreeSet<usize>,
}

pub(crate) struct Report<'a> {
    pub flag: &'a DebugFlag,
    pub macro_name: &'static str,
    pub module_name: Option<String>,
    pub summary: Vec<(&'static str, String)>,
    pub files: Vec<FileReport>,
}

impl Report<'_> {
    pub fn print(&self) {
        // a single write so that it doesn't get interleaved with the output of other crates
        eprint!("{self}");
    }
}

fn write_rows(
    f: &mut fmt::Formatter<'_>,
    indent: &str,
    rows: &[(&'static str, String)],
) -> fmt::Result {
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0) + 1;

    for (label, value) in rows {
        let label = format!("{label}:");
        writeln!(f, "{indent}{label:<width$} {value}")?;
    }

    Ok(())
}

impl fmt::Display for Report<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[agb] {}!", self.macro_name)?;
        if let Some(module_name) = &self.module_name {
            write!(f, " mod {module_name}")?;
        }
        writeln!(f, " ({})", self.flag.location)?;

        write_rows(f, "  ", &self.summary)?;

        if self.flag.level < LEVEL_FILES {
            return Ok(());
        }

        for file in &self.files {
            writeln!(f, "  {}", file.name)?;

            let mut rows = file.details.clone();

            let mut colours = format!(
                "{} ({} new)",
                file.colours.colours.len(),
                file.colours.new_count()
            );
            if file.colours.has_transparency {
                colours.push_str(" + transparent");
            }
            rows.push(("colours", colours));

            let palettes = if file.palettes.is_empty() {
                "none".to_string()
            } else {
                file.palettes
                    .iter()
                    .map(|palette| palette.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            rows.push(("palettes", palettes));

            write_rows(f, "    ", &rows)?;

            if self.flag.level < LEVEL_COLOURS {
                continue;
            }

            for colour in &file.colours.colours {
                let new = if colour.is_new { " new" } else { "" };
                writeln!(f, "      {:?}{new}", colour.shown)?;
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque(r: u8, g: u8, b: u8) -> Pixel {
        let colour = Colour::from_rgb(r, g, b, 255);
        Pixel::Opaque {
            key: colour,
            shown: colour,
        }
    }

    fn report(level: u8) -> String {
        let flag = DebugFlag {
            level,
            location: "src/main.rs:10".to_string(),
        };

        let mut tracker = ColourTracker::default();
        let first = tracker.record([
            opaque(255, 0, 0),
            Pixel::Transparent,
            opaque(0, 255, 0),
            opaque(255, 0, 0),
        ]);
        let second = tracker.record([opaque(0, 255, 0), opaque(0, 0, 255)]);

        Report {
            flag: &flag,
            macro_name: "include_background_gfx",
            module_name: Some("backgrounds".to_string()),
            summary: vec![
                ("tiles", "3".to_string()),
                ("palettes", "2".to_string()),
                ("colours", tracker.total().to_string()),
            ],
            files: vec![
                FileReport {
                    name: "FIRST".to_string(),
                    details: vec![("tiles", "2".to_string())],
                    colours: first,
                    palettes: BTreeSet::from([0, 1]),
                },
                FileReport {
                    name: "SECOND".to_string(),
                    details: vec![("tiles", "1".to_string())],
                    colours: second,
                    palettes: BTreeSet::from([1]),
                },
            ],
        }
        .to_string()
    }

    const SUMMARY: &str = "\
[agb] include_background_gfx! mod backgrounds (src/main.rs:10)
  tiles:    3
  palettes: 2
  colours:  3
";

    #[test]
    fn level_1_is_only_the_summary() {
        assert_eq!(report(1), SUMMARY);
    }

    #[test]
    fn level_2_adds_per_file_counts() {
        assert_eq!(
            report(2),
            format!(
                "{SUMMARY}  FIRST
    tiles:    2
    colours:  2 (2 new) + transparent
    palettes: 0, 1
  SECOND
    tiles:    1
    colours:  2 (1 new)
    palettes: 1
"
            )
        );
    }

    #[test]
    fn level_3_adds_the_colours() {
        assert_eq!(
            report(3),
            format!(
                "{SUMMARY}  FIRST
    tiles:    2
    colours:  2 (2 new) + transparent
    palettes: 0, 1
      #ff0000 new
      #00ff00 new
  SECOND
    tiles:    1
    colours:  2 (1 new)
    palettes: 1
      #00ff00
      #0000ff new
"
            )
        );
    }
}
