use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use image::{imageops, RgbImage};
use tune_core::color::Space;
use tune_core::lut::Lut;
use tune_core::matching::{Controls, Look, Method, Sample};
use tune_core::profile::color_name;
use tune_io::picture::{Format, SaveOptions};
use tune_io::{picture, raw};

const TIFF16: SaveOptions =
    SaveOptions { format: Format::Tiff, adobe_rgb: false, sixteen_bit: true };

#[derive(Parser)]
#[command(name = "tune", about = "Match photos to the tone of a reference photo")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Give photos the color tone of one reference photo
    Match(MatchArgs),
    /// Describe the look of style photos: palette, light, and how skin stands apart
    Profile {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
    },
    /// Develop RAW files and compare them with the camera's own JPG
    RawCheck {
        /// RAW files, or folders containing them
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Folder for the results
        #[arg(short, long, default_value = "raw-check")]
        out: PathBuf,
        /// Also save the full-size neutral picture as a 16-bit TIFF
        #[arg(long)]
        tiff: bool,
    },
}

#[derive(Args)]
struct MatchArgs {
    /// Photos to grade (RAW, JPG, PNG, TIFF), or folders containing them
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// The photo whose tone to copy
    #[arg(short, long)]
    reference: PathBuf,
    /// Folder for the results
    #[arg(short, long, default_value = "graded")]
    out: PathBuf,
    /// 0 = no change, 1 = full match
    #[arg(short, long, default_value_t = 1.0, value_parser = fraction)]
    strength: f32,
    /// 0 = skin like the reference's, 1 = keep the photo's own skin color
    #[arg(long, default_value_t = 0.0, value_parser = fraction)]
    protect_skin: f32,
    /// How much of the photo's own brightness to keep, 0 to 1
    #[arg(long, default_value_t = 0.0, value_parser = fraction)]
    keep_brightness: f32,
    /// Match part by part (background, clothes, skin) with the reference's major colors, not its overall color statistics
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    match_palette: bool,
    /// How much the rest of the photo takes the reference's other major colors, 0 to 1
    #[arg(long, default_value_t = 1.0, value_parser = fraction)]
    accents: f32,
    /// Treat skin on its own. Off: skin takes a major color of the reference like everything else
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    skin_mask: bool,
    /// Brighter or darker at the end, in stops, -2 to 2
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true, value_parser = stops)]
    exposure: f32,
    /// Less or more contrast at the end, -1 to 1
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true, value_parser = both_ways)]
    contrast: f32,
    #[arg(long, value_enum, default_value_t = MethodArg::Mkl)]
    method: MethodArg,
    /// File type of the results: jpg, png, tiff or dng
    #[arg(short, long, default_value = "jpg", value_parser = format)]
    format: Format,
    /// Save in the Adobe RGB color range instead of sRGB
    #[arg(long)]
    adobe_rgb: bool,
    /// Save PNG or TIFF with 16 bits per color (JPG is always 8, DNG always 16)
    #[arg(long)]
    sixteen_bit: bool,
    /// Also save a 16-bit TIFF
    #[arg(long)]
    tiff: bool,
    /// Also save the grade as a .cube LUT
    #[arg(long)]
    lut: bool,
    /// Grid size of the LUT
    #[arg(long, default_value_t = 33, value_parser = clap::value_parser!(u8).range(2..=129))]
    lut_size: u8,
}

#[derive(Clone, Copy, ValueEnum)]
enum MethodArg {
    /// Color match plus shadow and highlight curve
    Full,
    /// Color match only
    Mkl,
    Reinhard,
}

fn fraction(s: &str) -> Result<f32, String> {
    match s.parse::<f32>() {
        Ok(v) if (0.0..=1.0).contains(&v) => Ok(v),
        _ => Err("must be a number from 0 to 1".into()),
    }
}

fn stops(s: &str) -> Result<f32, String> {
    within(s, 2.0)
}

fn both_ways(s: &str) -> Result<f32, String> {
    within(s, 1.0)
}

fn within(s: &str, most: f32) -> Result<f32, String> {
    match s.parse::<f32>() {
        Ok(v) if v.abs() <= most => Ok(v),
        _ => Err(format!("must be a number from -{most} to {most}")),
    }
}

fn format(s: &str) -> Result<Format, String> {
    Format::from_ending(s).ok_or_else(|| "must be jpg, png, tiff or dng".into())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Match(args) => match_photos(&args),
        Command::Profile { inputs } => profiles(&inputs),
        Command::RawCheck { inputs, out, tiff } => raw_check(&inputs, &out, tiff),
    }
}

fn collect(inputs: &[PathBuf], wanted: fn(&Path) -> bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            for entry in std::fs::read_dir(input).with_context(|| format!("cannot read {}", input.display()))? {
                let path = entry?.path();
                if path.is_file() && wanted(&path) {
                    files.push(path);
                }
            }
        } else if input.is_file() {
            files.push(input.clone());
        } else {
            bail!("not found: {}", input.display());
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        bail!("no matching files found");
    }
    Ok(files)
}

fn profiles(inputs: &[PathBuf]) -> Result<()> {
    for file in collect(inputs, picture::is_picture)? {
        println!("{}", file.file_name().unwrap_or_default().to_string_lossy());
        let sample = picture::analyze(&picture::load(&file)?);
        if let Some(skin) = sample.skin {
            let [r, g, b] = skin.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            println!("  Skin: {} (RGB {r} {g} {b}), {} face(s)", color_name(skin), sample.faces.len());
        }
        let profile = sample.profile();
        for line in profile.iter().flat_map(|p| p.lines()) {
            println!("  {line}");
        }
    }
    Ok(())
}

fn match_photos(args: &MatchArgs) -> Result<()> {
    let files = collect(&args.inputs, picture::is_picture)?;
    let reference = picture::load(&args.reference)
        .with_context(|| format!("reference {}", args.reference.display()))?;
    let ref_pixels = picture::analyze(&reference);
    let ref_panel = picture::to_rgb8(&reference, Space::Srgb);
    let ref_name = args.reference.file_stem().unwrap_or_default().to_string_lossy();
    std::fs::create_dir_all(&args.out)?;

    let mut failed = 0;
    for file in &files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let start = Instant::now();
        match grade_one(file, &plain(&format!("{name}__{ref_name}")), &ref_pixels, &ref_panel, args) {
            Ok(()) => println!("OK   {name} ({:.1}s)", start.elapsed().as_secs_f32()),
            Err(e) => {
                failed += 1;
                println!("FAIL {name}: {e:#}");
            }
        }
    }
    println!("{} of {} graded. Results in {}", files.len() - failed, files.len(), args.out.display());
    if failed > 0 {
        bail!("{failed} file(s) failed");
    }
    Ok(())
}

fn grade_one(file: &Path, name: &str, reference: &Sample, ref_panel: &RgbImage, args: &MatchArgs) -> Result<()> {
    let mut photo = picture::load(file)?;
    let before = picture::to_rgb8(&photo, Space::Srgb);
    let method = match args.method {
        MethodArg::Full => Method::Full,
        MethodArg::Mkl => Method::Mkl,
        MethodArg::Reinhard => Method::Reinhard,
    };
    let controls = Controls {
        strength: args.strength,
        protect_skin: args.protect_skin,
        keep_brightness: args.keep_brightness,
        match_palette: args.match_palette,
        accents: args.accents,
        skin_mask: args.skin_mask,
        exposure: args.exposure,
        contrast: args.contrast,
    };
    let colors = picture::analyze(&photo);
    let look = Look::fit(&colors, reference, method, controls)?;
    picture::apply(&mut photo, &look);

    let save = |suffix: &str| args.out.join(format!("{name}{suffix}"));
    let options = SaveOptions {
        format: args.format,
        adobe_rgb: args.adobe_rgb,
        sixteen_bit: args.sixteen_bit,
    };
    let ending = args.format.endings()[0];
    picture::save(&photo, &save(&format!(".{ending}")), options)
        .with_context(|| format!("saving {}", args.format.name()))?;
    panels(&[ref_panel, &before, &picture::to_rgb8(&photo, Space::Srgb)])
        .save(save("_compare.jpg"))
        .context("saving comparison")?;
    if args.tiff && args.format != Format::Tiff {
        picture::save(&photo, &save(".tif"), TIFF16).context("saving TIFF")?;
    }
    if args.lut {
        let lut = Lut::new(args.lut_size as usize, |c| look.apply(c));
        std::fs::write(save(".cube"), lut.to_cube(name)).context("saving LUT")?;
    }
    Ok(())
}

/// macOS screenshot names contain an invisible special space that breaks file
/// paths in other programs.
fn plain(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join("_")
}

fn raw_check(inputs: &[PathBuf], out: &Path, tiff: bool) -> Result<()> {
    let files = collect(inputs, raw::is_raw)?;
    std::fs::create_dir_all(out)?;
    let mut failed = 0;
    for file in &files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if let Err(e) = check_one(file, &name, out, tiff) {
            failed += 1;
            println!("FAIL {name}: {e:#}");
        }
    }
    println!("{} of {} opened. Results in {}", files.len() - failed, files.len(), out.display());
    if failed > 0 {
        bail!("{failed} file(s) failed");
    }
    Ok(())
}

fn check_one(file: &Path, name: &str, out: &Path, tiff: bool) -> Result<()> {
    let start = Instant::now();
    let photo = raw::load(file)?;
    let neutral = photo.neutral();
    let secs = start.elapsed().as_secs_f32();
    let ours = picture::to_rgb8(&neutral, Space::Srgb);

    let (w, h) = ours.dimensions();
    let camera_jpg = match &photo.preview {
        None => "no camera JPG".to_string(),
        Some(p) => match raw::color_difference(p, &ours) {
            Some(d) => format!("difference from camera JPG {d:.1}"),
            None => "camera JPG has a different shape".to_string(),
        },
    };
    println!("OK   {name}: {}, {w}x{h}, {camera_jpg}, {secs:.1}s", photo.camera);
    // The full file name keeps IMG_1.CR3 and IMG_1.NEF apart.
    let sheet: Vec<&RgbImage> = photo.preview.iter().chain([&ours]).collect();
    panels(&sheet)
        .save(out.join(format!("{name}_compare.jpg")))
        .context("saving comparison")?;
    if tiff {
        picture::save(&neutral, &out.join(format!("{name}_neutral.tif")), TIFF16)
            .context("saving TIFF")?;
    }
    Ok(())
}

/// Pictures next to each other at the same height.
fn panels(images: &[&RgbImage]) -> RgbImage {
    const H: u32 = 900;
    let images: Vec<RgbImage> = images
        .iter()
        .map(|i| {
            let w = (i.width() as u64 * H as u64 / i.height() as u64).max(1) as u32;
            imageops::resize(*i, w, H, imageops::FilterType::Triangle)
        })
        .collect();
    let width = images.iter().map(|p| p.width() + 10).sum::<u32>() - 10;
    let mut sheet = RgbImage::new(width, H);
    let mut x = 0;
    for p in &images {
        imageops::replace(&mut sheet, p, x, 0);
        x += p.width() as i64 + 10;
    }
    sheet
}

#[cfg(test)]
mod tests {
    #[test]
    fn output_names_have_no_spaces() {
        assert_eq!(super::plain("a.CR3__Shot at 5.21\u{202f}PM"), "a.CR3__Shot_at_5.21_PM");
    }
}
