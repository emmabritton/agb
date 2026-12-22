use palette16::{Palette16OptimisationResults, Palette16Optimiser};
use palette256::Palette256;
use proc_macro::TokenStream;
use proc_macro2::Literal;
use syn::parse::{Parse, Parser};
use syn::{Expr, ExprLit, Lit, Token};
use syn::{parse_macro_input, punctuated::Punctuated};

use std::iter;
use std::{path::Path, str};

use quote::{ToTokens, quote};

mod colour;
mod config;
mod debug;
mod deduplicator;
mod font_loader;
mod image_loader;
mod loader;
mod palette16;
mod palette256;
mod rust_generator;

use image_loader::Image;

use colour::Colour;

mod sprite;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Colours {
    Colours16,
    Colours256,
}

struct BackgroundGfxOption {
    module_name: String,
    file_name: String,
    colours: Colours,
    deduplicate: bool,
}

impl config::Image for BackgroundGfxOption {
    fn filename(&self) -> String {
        self.file_name
            .clone()
            .replace(OUT_DIR_TOKEN, &get_out_dir(&self.file_name))
    }

    fn colours(&self) -> Colours {
        self.colours
    }

    fn deduplicate(&self) -> bool {
        self.deduplicate
    }
}

impl Parse for BackgroundGfxOption {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let module_name: syn::Ident = input.parse()?;
        let _: Token![=>] = input.parse()?;

        let lookahead = input.lookahead1();

        let colours = if lookahead.peek(syn::LitInt) {
            let num_colours: syn::LitInt = input.parse()?;

            match num_colours.base10_parse()? {
                16 => Colours::Colours16,
                256 => Colours::Colours256,
                _ => {
                    return Err(syn::Error::new_spanned(
                        num_colours,
                        "Number of colours must be 16 or 256",
                    ));
                }
            }
        } else {
            Colours::Colours16
        };

        let lookahead = input.lookahead1();

        let deduplicate = if lookahead.peek(syn::Ident) {
            let deduplicate: syn::Ident = input.parse()?;

            if deduplicate == "deduplicate" {
                true
            } else {
                return Err(syn::Error::new_spanned(
                    deduplicate,
                    "Must either be the literal deduplicate or missing",
                ));
            }
        } else {
            false
        };

        let file_name: syn::LitStr = input.parse()?;

        Ok(Self {
            module_name: module_name.to_string(),
            file_name: file_name.value(),
            colours,
            deduplicate,
        })
    }
}

struct IncludeBackgroundGfxInput {
    module_name: syn::Ident,
    visibility: syn::Visibility,
    transparent_colour: Colour,
    debug: Option<debug::DebugFlag>,
    background_gfx_options: Vec<BackgroundGfxOption>,
}

impl Parse for IncludeBackgroundGfxInput {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let visibility: syn::Visibility = input.parse()?;

        let _: Token![mod] = input.parse()?;
        let module_name: syn::Ident = input.parse()?;
        let _: Token![,] = input.parse()?;

        let lookahead = input.lookahead1();
        let transparent_colour: Colour = if lookahead.peek(syn::LitStr) {
            let colour_str: syn::LitStr = input.parse()?;
            let _: Token![,] = input.parse()?;
            colour_str
                .value()
                .parse()
                .map_err(|msg| syn::Error::new_spanned(colour_str, msg))?
        } else {
            Colour::from_rgb(255, 0, 255, 0)
        };

        let debug = debug::DebugFlag::parse_optional(input)?;

        let background_gfx_options =
            input.parse_terminated(BackgroundGfxOption::parse, Token![,])?;

        Ok(Self {
            module_name,
            visibility,
            transparent_colour,
            debug,
            background_gfx_options: background_gfx_options.into_iter().collect(),
        })
    }
}

impl config::Config for IncludeBackgroundGfxInput {
    fn images(&self) -> Vec<(String, &dyn config::Image)> {
        self.background_gfx_options
            .iter()
            .map(|options| (options.module_name.clone(), options as &dyn config::Image))
            .collect()
    }

    fn transparent_colour(&self) -> Option<Colour> {
        Some(self.transparent_colour)
    }

    fn debug(&self) -> Option<&debug::DebugFlag> {
        self.debug.as_ref()
    }
}

#[proc_macro]
pub fn include_background_gfx(input: TokenStream) -> TokenStream {
    let config = Box::new(parse_macro_input!(input as IncludeBackgroundGfxInput));

    let root = std::env::var("CARGO_MANIFEST_DIR").expect("Failed to get cargo manifest dir");

    let module_name = config.module_name.clone();
    let visibility = config.visibility.clone();
    include_gfx_from_config(config, visibility, module_name, Path::new(&root))
}

struct LoadedImage<'a> {
    name: String,
    settings: &'a dyn config::Image,
    filename: std::path::PathBuf,
    image: Image,
    assignment_offset: Option<usize>,
}

impl LoadedImage<'_> {
    fn num_tiles(&self) -> usize {
        self.image.width * self.image.height / 8usize.pow(2)
    }
}

fn background_debug_report<'a>(
    flag: &'a debug::DebugFlag,
    module_name: &syn::Ident,
    images: &[LoadedImage],
    generated_tile_counts: &[usize],
    optimisation_results: &Palette16OptimisationResults,
) -> debug::Report<'a> {
    let transparent_colour = optimisation_results.transparent_colour;

    let all_colours: Vec<_> = optimisation_results
        .optimised_palettes
        .iter()
        .flat_map(|p| p.colours().map(Some).chain(iter::repeat(None)).take(16))
        .collect();

    let mut tracker = debug::ColourTracker::default();
    let mut files = vec![];

    for (loaded, &generated_tiles) in images.iter().zip(generated_tile_counts) {
        let image = &loaded.image;
        let pixels = (0..image.height)
            .flat_map(|y| (0..image.width).map(move |x| image.colour(x, y)))
            .map(|colour| match loaded.settings.colours() {
                Colours::Colours16 => {
                    let key = match (colour.is_transparent(), transparent_colour) {
                        (true, Some(transparent_colour)) => transparent_colour,
                        _ => colour,
                    };

                    if colour.is_transparent() || Some(key) == transparent_colour {
                        debug::Pixel::Transparent
                    } else {
                        debug::Pixel::Opaque { key, shown: colour }
                    }
                }
                Colours::Colours256 => debug::Pixel::Opaque {
                    key: colour,
                    shown: colour,
                },
            });
        let colours = tracker.record(pixels);

        let (kind, palettes) = match loaded.assignment_offset {
            Some(offset) => (
                "16 colours",
                optimisation_results.assignments[offset..offset + loaded.num_tiles()]
                    .iter()
                    .copied()
                    .collect(),
            ),
            None => (
                "256 colours",
                colours
                    .colours
                    .iter()
                    .filter_map(|colour| all_colours.iter().position(|c| *c == Some(colour.key)))
                    .map(|index| index / 16)
                    .collect(),
            ),
        };

        let tiles = if loaded.settings.deduplicate() {
            format!(
                "{generated_tiles} ({} before deduplicating)",
                loaded.num_tiles()
            )
        } else {
            generated_tiles.to_string()
        };

        files.push(debug::FileReport {
            name: format!(
                "{} => {:?} ({kind})",
                loaded.name,
                loaded.settings.filename()
            ),
            details: vec![("tiles", tiles)],
            colours,
            palettes,
        });
    }

    let tile_count = |colours_16: bool| -> usize {
        images
            .iter()
            .zip(generated_tile_counts)
            .filter(|(loaded, _)| loaded.assignment_offset.is_some() == colours_16)
            .map(|(_, count)| count)
            .sum()
    };
    let (tiles_16, tiles_256) = (tile_count(true), tile_count(false));
    let tiles = if tiles_16 != 0 && tiles_256 != 0 {
        format!(
            "{} ({tiles_16} 16 colour, {tiles_256} 256 colour)",
            tiles_16 + tiles_256
        )
    } else {
        (tiles_16 + tiles_256).to_string()
    };

    let palettes = optimisation_results
        .optimised_palettes
        .iter()
        .filter(|palette| palette.colours().next().is_some())
        .count();

    debug::Report {
        flag,
        macro_name: "include_background_gfx",
        module_name: Some(module_name.to_string()),
        summary: vec![
            ("tiles", tiles),
            ("palettes", palettes.to_string()),
            ("colours", tracker.total().to_string()),
        ],
        files,
    }
}

fn include_gfx_from_config(
    config: Box<dyn config::Config>,
    visibility: syn::Visibility,
    module_name: syn::Ident,
    parent: &Path,
) -> TokenStream {
    let images: Vec<_> = config
        .images()
        .into_iter()
        .map(|(name, settings)| {
            let filename = parent.join(settings.filename());
            let image = Image::load_from_file(&filename);

            LoadedImage {
                name,
                settings,
                filename,
                image,
                assignment_offset: None,
            }
        })
        .collect();
    let mut images = images;

    let mut optimiser = Palette16Optimiser::new(config.transparent_colour());
    let mut assignment_offset = 0;

    let mut palette256 = Palette256::new();

    for loaded in images.iter_mut() {
        let image = &loaded.image;

        match loaded.settings.colours() {
            Colours::Colours16 => {
                let tile_size = 8;
                if !image.width.is_multiple_of(tile_size) || !image.height.is_multiple_of(tile_size)
                {
                    panic!("Image size not a multiple of tile size");
                }

                add_to_optimiser(
                    &mut optimiser,
                    image,
                    tile_size,
                    tile_size,
                    config.transparent_colour(),
                );

                loaded.assignment_offset = Some(assignment_offset);
                assignment_offset += loaded.num_tiles();
            }
            Colours::Colours256 => {
                palette256.add_image(image);
            }
        }
    }

    let optimisation_results = optimiser
        .optimise_palettes()
        .expect("Failed to optimised palettes");
    let optimisation_results = palette256.extend_results(&optimisation_results);

    let mut image_code = vec![];
    let mut generated_tile_counts = vec![];

    for loaded in images.iter() {
        let (code, num_tiles) = rust_generator::generate_code(
            &loaded.name,
            &optimisation_results,
            &loaded.image,
            &loaded.filename.to_string_lossy(),
            loaded.assignment_offset,
            loaded.settings.deduplicate(),
        );

        image_code.push(code);
        generated_tile_counts.push(num_tiles);
    }

    if let Some(flag) = config.debug() {
        background_debug_report(
            flag,
            &module_name,
            &images,
            &generated_tile_counts,
            &optimisation_results,
        )
        .print();
    }

    let palette_code = rust_generator::generate_palette_code(&optimisation_results);

    let module = quote! {
        #visibility mod #module_name {
            #palette_code

            #(#image_code)*
        }
    };

    TokenStream::from(module)
}

use quote::TokenStreamExt;
struct ByteString<'a>(&'a [u8]);
impl ToTokens for ByteString<'_> {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        tokens.append(Literal::byte_string(self.0));
    }
}

struct IncludeColoursInput {
    module_name: syn::Path,
    filename: String,
}

impl Parse for IncludeColoursInput {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let module_name: syn::Path = input.parse()?;
        let _: Token![,] = input.parse()?;
        let filename: syn::LitStr = input.parse()?;

        Ok(Self {
            module_name,
            filename: filename.value(),
        })
    }
}

#[proc_macro]
pub fn include_colours_inner(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as IncludeColoursInput);
    let input_filename = input.filename;

    let module_name = input.module_name.clone();

    let input_filename = resolve_path(&input_filename);

    let image = Image::load_from_file(Path::new(&input_filename));

    let mut palette_data = Vec::with_capacity(image.width * image.height);
    for y in 0..image.height {
        for x in 0..image.width {
            let rgb15 = image.colour(x, y).to_rgb15();
            palette_data.push(quote!(#module_name::display::Rgb15(#rgb15)));
        }
    }

    let filename = input_filename.to_string_lossy();

    TokenStream::from(quote! {
        {
            const _: &[u8] = include_bytes!(#filename);
            [#(#palette_data),*]
        }
    })
}

#[proc_macro]
pub fn include_aseprite_inner(input: TokenStream) -> TokenStream {
    sprite::include_regular(input)
}

#[proc_macro]
pub fn include_aseprite_256_inner(input: TokenStream) -> TokenStream {
    sprite::include_multi(input)
}

fn add_to_optimiser(
    palette_optimiser: &mut palette16::Palette16Optimiser,
    image: &Image,
    tile_width: usize,
    tile_height: usize,
    transparent_colour: Option<Colour>,
) {
    let tiles_x = image.width / tile_width;
    let tiles_y = image.height / tile_height;

    for y in 0..tiles_y {
        for x in 0..tiles_x {
            let mut palette = palette16::Palette16::new();

            for j in 0..tile_height {
                for i in 0..tile_width {
                    let colour = image.colour(x * tile_width + i, y * tile_height + j);

                    palette.add_colour(match (colour.is_transparent(), transparent_colour) {
                        (true, Some(transparent_colour)) => transparent_colour,
                        _ => colour,
                    });
                }
            }

            palette_optimiser.add_palette(palette);
        }
    }
}

fn collapse_to_4bpp(tile_data: &[u8]) -> Vec<u8> {
    tile_data
        .chunks(2)
        .map(|chunk| chunk[0] | (chunk[1] << 4))
        .collect()
}

fn add_image_to_tile_data(
    tile_data: &mut Vec<u8>,
    image: &Image,
    optimiser: &Palette16OptimisationResults,
    assignment_offset: usize,
    is_sprite: bool,
    remap_index: &[usize],
) {
    let tile_size = 8;
    let tiles_x = image.width / tile_size;
    let tiles_y = image.height / tile_size;

    for y in 0..tiles_y {
        for x in 0..tiles_x {
            let assignment = if is_sprite {
                assignment_offset
            } else {
                remap_index[y * tiles_x + x] + assignment_offset
            };

            let palette_index = optimiser.assignments[assignment];
            let palette = &optimiser.optimised_palettes[palette_index];

            for inner_y in 0..tile_size / 8 {
                for inner_x in 0..tile_size / 8 {
                    for j in inner_y * 8..inner_y * 8 + 8 {
                        for i in inner_x * 8..inner_x * 8 + 8 {
                            let colour = image.colour(x * tile_size + i, y * tile_size + j);
                            tile_data.push(palette.colour_index(colour));
                        }
                    }
                }
            }
        }
    }
}

fn add_image_256_to_tile_data(
    tile_data: &mut Vec<u8>,
    image: &Image,
    optimiser: &Palette16OptimisationResults,
) {
    let tile_size = 8;
    let tiles_x = image.width / tile_size;
    let tiles_y = image.height / tile_size;

    let all_colours: Vec<_> = optimiser
        .optimised_palettes
        .iter()
        .flat_map(|p| {
            p.colours()
                .chain(iter::repeat(Colour::from_rgb(0, 0, 0, 0)))
                .take(16)
        })
        .collect();

    for y in 0..tiles_y {
        for x in 0..tiles_x {
            for inner_y in 0..tile_size / 8 {
                for inner_x in 0..tile_size / 8 {
                    for j in inner_y * 8..inner_y * 8 + 8 {
                        for i in inner_x * 8..inner_x * 8 + 8 {
                            let colour = image.colour(x * tile_size + i, y * tile_size + j);
                            tile_data
                                .push(all_colours.iter().position(|c| *c == colour).unwrap() as u8);
                        }
                    }
                }
            }
        }
    }
}

fn flatten_group(expr: &Expr) -> &Expr {
    match expr {
        Expr::Group(group) => &group.expr,
        _ => expr,
    }
}

#[proc_macro]
pub fn include_font(input: TokenStream) -> TokenStream {
    let parser = Punctuated::<Expr, syn::Token![,]>::parse_separated_nonempty;
    let parsed = match parser.parse(input) {
        Ok(e) => e,
        Err(e) => return e.to_compile_error().into(),
    };

    let all_args: Vec<_> = parsed.into_iter().collect();
    if all_args.len() != 2 {
        panic!("include_font requires 2 arguments, got {}", all_args.len());
    }

    let filename = match flatten_group(&all_args[0]) {
        Expr::Lit(ExprLit {
            lit: Lit::Str(str_lit),
            ..
        }) => str_lit.value(),
        _ => panic!("Expected literal string as first argument to include_font"),
    };

    if filename.ends_with(".json") {
        let image_filename = match flatten_group(&all_args[1]) {
            Expr::Lit(ExprLit {
                lit: Lit::Str(str_lit),
                ..
            }) => str_lit.value(),
            _ => {
                panic!("Expected literal string as second argument to include_font for JSON fonts")
            }
        };

        let json_path = resolve_path(&filename);
        let image_path = resolve_path(&image_filename);

        let json_data = std::fs::read_to_string(&json_path).expect("Failed to read font JSON file");

        let rendered = font_loader::from_json::load_font_from_json(&json_data, &image_path);

        let json_include_path = json_path.to_string_lossy();
        let image_include_path = image_path.to_string_lossy();

        quote!({
            let _ = include_bytes!(#json_include_path);
            let _ = include_bytes!(#image_include_path);

            #rendered
        })
        .into()
    } else {
        let font_size = match flatten_group(&all_args[1]) {
            Expr::Lit(ExprLit {
                lit: Lit::Float(value),
                ..
            }) => value.base10_parse::<f32>().expect("Invalid float literal"),
            Expr::Lit(ExprLit {
                lit: Lit::Int(value),
                ..
            }) => value
                .base10_parse::<i32>()
                .expect("Invalid integer literal") as f32,
            _ => panic!("Expected literal float or integer as second argument to include_font"),
        };

        let path = resolve_path(&filename);

        let file_content = std::fs::read(&path).expect("Failed to read ttf file");

        let rendered = font_loader::from_ttf::load_font(&file_content, font_size);

        let include_path = path.to_string_lossy();

        quote!({
            let _ = include_bytes!(#include_path);

            #rendered
        })
        .into()
    }
}

const OUT_DIR_TOKEN: &str = "$OUT_DIR";

fn get_out_dir(raw_input: &str) -> String {
    if raw_input.contains(OUT_DIR_TOKEN) {
        std::env::var("OUT_DIR").expect("Failed to get OUT_DIR")
    } else {
        String::new()
    }
}

/// Resolve a file path relative to CARGO_MANIFEST_DIR, with fallback to workspace context
pub(crate) fn resolve_path(file_path: &str) -> std::path::PathBuf {
    use std::path::Path;

    let path = Path::new(file_path);
    if path.is_absolute() {
        return path.to_path_buf();
    }

    let root = std::env::var("CARGO_MANIFEST_DIR").expect("Failed to get cargo manifest dir");
    let root = Path::new(&root);

    // Try relative to CARGO_MANIFEST_DIR first
    let manifest_relative = root.join(path);
    if manifest_relative.exists() {
        manifest_relative
    } else {
        // If not found, try one level up (workspace context)
        let workspace_relative = root
            .parent()
            .map(|parent| parent.join(path))
            .unwrap_or_else(|| manifest_relative.clone());

        if workspace_relative.exists() {
            workspace_relative
        } else {
            // Fall back to original behavior
            manifest_relative
        }
    }
}

#[cfg(test)]
mod tests {
    use asefile::AnimationDirection;

    #[test]
    // These directions defined in agb and have these values. This is important
    // when outputting code for agb. If more animation directions are added then
    // we will have to support them there.
    fn directions_to_agb() {
        assert_eq!(AnimationDirection::Forward as usize, 0);
        assert_eq!(AnimationDirection::Reverse as usize, 1);
        assert_eq!(AnimationDirection::PingPong as usize, 2);
    }
}
