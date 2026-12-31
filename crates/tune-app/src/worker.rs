//! Slow work off the window's thread, so the app never freezes.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use eframe::egui::{ColorImage, Context};
use image::{imageops, Rgb32FImage};
use tune_core::color::Space;
use tune_core::lut::Lut;
use tune_core::matching::{Controls, Look, Method, Sample};
use tune_core::palette::{swatches, Swatch};
use tune_io::picture::SaveOptions;
use tune_io::{picture, raw};

const PREVIEW: u32 = 1600;
const THUMB: u32 = 320;

pub type Outcome<T> = Result<T, String>;

pub struct Photo {
    pub full: Arc<Rgb32FImage>,
    pub preview: Arc<Rgb32FImage>,
    pub sample: Arc<Sample>,
    pub image: ColorImage,
    /// Colored where the photo has skin, clear elsewhere.
    pub overlay: Overlay<ColorImage>,
}

pub struct Style {
    pub sample: Arc<Sample>,
    pub image: ColorImage,
    pub colors: Vec<Swatch>,
    /// Its look in words.
    pub profile: Vec<String>,
}

pub struct Preview {
    pub image: ColorImage,
    pub colors: Vec<Swatch>,
}

/// A sharp picture of the part that is on screen.
pub struct Detail {
    pub before: ColorImage,
    pub after: Option<ColorImage>,
}

/// Everything that decides the new colors.
#[derive(Clone)]
pub struct Recipe {
    pub photo: Arc<Sample>,
    pub style: Arc<Sample>,
    pub method: Method,
    pub controls: Controls,
}

impl Recipe {
    fn fit(&self) -> Outcome<Look> {
        Look::fit(&*self.photo, &*self.style, self.method, self.controls).map_err(|e| e.to_string())
    }
}

/// Part of a photo in its own pixels.
#[derive(Clone, Copy)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub enum Done {
    Photo(PathBuf, Outcome<Photo>),
    Style(PathBuf, Outcome<Style>),
    StyleList(u64, Outcome<Vec<PathBuf>>),
    Thumb(u64, PathBuf, Option<ColorImage>),
    Preview(u64, Outcome<Preview>),
    Detail(u64, Option<Detail>),
    Saved(Outcome<PathBuf>),
    Skin(u64, PathBuf, Option<Skin>),
}

/// Pictures to lay over a photo, if there is anything to show.
#[derive(Clone)]
pub struct Overlay<T> {
    pub skin: Option<T>,
    /// Hair and what was marked to keep its own color.
    pub kept: Option<T>,
}

impl<T> Overlay<T> {
    pub fn map<U>(self, mut to: impl FnMut(T) -> U) -> Overlay<U> {
        Overlay { skin: self.skin.map(&mut to), kept: self.kept.map(&mut to) }
    }
}

/// A picture's skin, found again after painting on the mask.
pub struct Skin {
    pub sample: Arc<Sample>,
    pub overlay: Overlay<ColorImage>,
    pub profile: Vec<String>,
}

pub struct Worker {
    tx: Sender<Done>,
    pub rx: Receiver<Done>,
    ctx: Context,
}

const CRASH: &str = "Something went wrong with this file.";

impl Worker {
    pub fn new(ctx: Context) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { tx, rx, ctx }
    }

    /// `if_crashed` is sent if `work` panics, so nothing waits forever.
    fn run(&self, if_crashed: Done, work: impl FnOnce() -> Done + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let done = catch_unwind(AssertUnwindSafe(work)).unwrap_or(if_crashed);
            tx.send(done).ok();
            ctx.request_repaint();
        });
    }

    pub fn load_photo(&self, path: PathBuf) {
        self.run(Done::Photo(path.clone(), Err(CRASH.into())), move || {
            let photo = picture::load(&path).map_err(|e| e.to_string()).map(|full| {
                let preview = picture::shrink(&full, PREVIEW);
                let sample = picture::analyze(&full);
                Photo {
                    overlay: overlay(&sample),
                    sample: Arc::new(sample),
                    image: color_image(&preview),
                    preview: Arc::new(preview),
                    full: Arc::new(full),
                }
            });
            Done::Photo(path, photo)
        });
    }

    pub fn load_style(&self, path: PathBuf) {
        self.run(Done::Style(path.clone(), Err(CRASH.into())), move || {
            let sample = picture::load(&path)
                .map(|p| {
                    let sample = Arc::new(picture::analyze(&p));
                    let image = color_image(&picture::shrink(&p, PREVIEW));
                    let profile = sample.profile().map_or_else(Vec::new, |p| p.lines());
                    Style { colors: swatches(&sample.pixels), image, profile, sample }
                })
                .map_err(|e| e.to_string());
            Done::Style(path, sample)
        });
    }

    /// `marks`: painted by hand, or empty.
    pub fn find_skin(&self, id: u64, path: PathBuf, found: Arc<Sample>, marks: Vec<i8>) {
        self.run(Done::Skin(id, path.clone(), None), move || {
            let sample = if marks.is_empty() { found } else { Arc::new(found.with_marks(&marks)) };
            let overlay = overlay(&sample);
            let profile = sample.profile().map_or_else(Vec::new, |p| p.lines());
            Done::Skin(id, path, Some(Skin { sample, overlay, profile }))
        });
    }

    pub fn list_styles(&self, scan: u64, folder: PathBuf) {
        self.run(Done::StyleList(scan, Err(CRASH.into())), move || {
            let list = std::fs::read_dir(&folder).map_err(|e| e.to_string()).map(|entries| {
                // RAW files are large and slow, and finished looks are not RAW.
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file() && picture::is_picture(p) && !raw::is_raw(p))
                    .collect();
                files.sort();
                files
            });
            Done::StyleList(scan, list)
        });
    }

    pub fn load_thumbs(&self, scan: u64, files: Vec<PathBuf>) {
        let queue = Arc::new(Mutex::new(files.into_iter()));
        for _ in 0..3 {
            let (queue, tx, ctx) = (queue.clone(), self.tx.clone(), self.ctx.clone());
            std::thread::spawn(move || loop {
                let Some(path) = queue.lock().ok().and_then(|mut q| q.next()) else { break };
                let thumb = catch_unwind(|| {
                    picture::load(&path).ok().map(|p| color_image(&picture::shrink(&p, THUMB)))
                });
                if tx.send(Done::Thumb(scan, path, thumb.ok().flatten())).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
    }

    pub fn preview(&self, id: u64, photo: Arc<Rgb32FImage>, recipe: Recipe) {
        self.run(Done::Preview(id, Err(CRASH.into())), move || {
            let preview = recipe.fit().map(|look| {
                let mut img = (*photo).clone();
                picture::apply(&mut img, &look);
                Preview { image: color_image(&img), colors: swatches(&picture::sample(&img)) }
            });
            Done::Preview(id, preview)
        });
    }

    /// `longest`: longest side of the result in pixels.
    pub fn detail(
        &self,
        id: u64,
        photo: Arc<Rgb32FImage>,
        r: Region,
        longest: u32,
        recipe: Option<Recipe>,
    ) {
        self.run(Done::Detail(id, None), move || {
            let part = imageops::crop_imm(&*photo, r.x, r.y, r.w, r.h).to_image();
            let mut img = if longest < r.w.max(r.h) { picture::shrink(&part, longest) } else { part };
            let before = color_image(&img);
            let (w, h) = (photo.width() as f32, photo.height() as f32);
            let place = [r.x as f32 / w, r.y as f32 / h, r.w as f32 / w, r.h as f32 / h];
            let after = recipe.and_then(|r| r.fit().ok()).map(|look| {
                picture::apply_part(&mut img, &look, place);
                color_image(&img)
            });
            Done::Detail(id, Some(Detail { before, after }))
        });
    }

    pub fn save(&self, job: SaveJob) {
        self.run(Done::Saved(Err(CRASH.into())), move || Done::Saved(job.run()));
    }
}

pub struct SaveJob {
    pub photo: PathBuf,
    pub full: Arc<Rgb32FImage>,
    pub style: PathBuf,
    pub recipe: Recipe,
    pub to: PathBuf,
    pub options: SaveOptions,
    pub lut: bool,
}

impl SaveJob {
    fn run(mut self) -> Outcome<PathBuf> {
        // The file's ending must say what is inside.
        let endings = self.options.format.endings();
        let ending = self.to.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !endings.contains(&ending.as_str()) {
            let mut name = self.to.file_name().unwrap_or_default().to_owned();
            name.push(format!(".{}", endings[0]));
            self.to.set_file_name(name);
            // The save dialog asked about a different name.
            if self.to.exists() {
                let name = self.to.file_name().unwrap_or_default().to_string_lossy();
                return Err(format!("{name} already exists. Please choose another name."));
            }
        }
        let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if same(&self.to, &self.photo) || same(&self.to, &self.style) {
            return Err("That would replace your original photo. Please choose another name.".into());
        }
        let look = self.recipe.fit()?;
        let mut img = (*self.full).clone();
        picture::apply(&mut img, &look);
        picture::save(&img, &self.to, self.options).map_err(|e| e.to_string())?;
        if self.lut {
            let name = self.to.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            // The save dialog only asked about replacing the photo.
            let path = (1..)
                .map(|i| if i == 1 { format!("{name}.cube") } else { format!("{name} {i}.cube") })
                .map(|n| self.to.with_file_name(n))
                .find(|p| !p.exists())
                .ok_or("no free file name")?;
            let lut = Lut::new(33, |c| look.apply(c));
            std::fs::write(path, lut.to_cube(&name)).map_err(|e| e.to_string())?;
        }
        Ok(self.to)
    }
}

fn overlay(sample: &Sample) -> Overlay<ColorImage> {
    let (w, h) = (sample.width, sample.height());
    let draw = |color: [u8; 3], cover: &dyn Fn([f32; 3], f32, f32) -> f32| {
        let place = |v: usize, n: usize| (v as f32 + 0.5) / n as f32;
        let pixels: Vec<u8> = sample
            .pixels
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                let much = cover(*c, place(i % w, w), place(i / w, h));
                [color[0], color[1], color[2], (much * 170.0).round() as u8]
            })
            .collect();
        let any = pixels.chunks(4).any(|p| p[3] > 0);
        any.then(|| ColorImage::from_rgba_unmultiplied([w, h], &pixels))
    };
    Overlay {
        skin: draw([0, 200, 255], &|c, x, y| sample.skin_at(c, x, y)),
        kept: draw([190, 90, 255], &|c, x, y| sample.hair_at(c, x, y)),
    }
}

fn color_image(img: &Rgb32FImage) -> ColorImage {
    ColorImage::from_rgb([img.width() as usize, img.height() as usize], &picture::to_rgb8(img, Space::Srgb))
}
