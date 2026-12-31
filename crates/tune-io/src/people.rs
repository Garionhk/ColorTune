//! Finds faces, skin color and people in a picture.

use image::Rgb32FImage;
use tune_core::color::{oklab, oklab_to_rgb, Rgb};
use tune_core::matching::{typical, Face};

#[derive(Default)]
pub struct Found {
    pub skin: Option<Rgb>,
    pub faces: Vec<Face>,
    /// 0..1 for each pixel of the wanted size; empty if nothing was found.
    pub subject: Vec<f32>,
    pub has_person: bool,
}

struct Mask {
    w: usize,
    h: usize,
    values: Vec<f32>,
}

impl Mask {
    fn average(&self) -> f32 {
        self.values.iter().sum::<f32>() / self.values.len().max(1) as f32
    }

    fn resize(&self, (w, h): (u32, u32)) -> Vec<f32> {
        let (w, h) = (w as usize, h as usize);
        let span = |i: usize, n: usize, m: usize| {
            let from = i * m / n;
            from..((i + 1) * m / n).clamp(from + 1, m)
        };
        (0..w * h)
            .map(|i| {
                let (mut sum, mut n) = (0.0, 0.0);
                for y in span(i / w, h, self.h) {
                    for x in span(i % w, w, self.w) {
                        sum += self.values[y * self.w + x];
                        n += 1.0;
                    }
                }
                sum / n
            })
            .collect()
    }
}

/// `size`: wanted size of the subject mask.
pub fn look_for(img: &Rgb32FImage, size: (u32, u32)) -> Found {
    let small = crate::picture::shrink(img, 1600);
    let (mut faces, person, front) = find(&small);
    faces.sort_by(|a, b| (b.w * b.h).total_cmp(&(a.w * a.h)));
    let person = person.filter(|m| m.average() > 0.01);
    let has_person = person.is_some();
    let skin = skin_color(&small, &faces, person.as_ref());
    let subject = person.or(front).map(|m| m.resize(size)).unwrap_or_default();
    Found { skin, faces, subject, has_person }
}

/// Skin color of the largest faces. Counts only pixels of a person, inside the
/// oval of a face, and of nearly the same color as the rest of it: a box would
/// take in background, hair or collar when a face is turned to the side.
fn skin_color(small: &Rgb32FImage, faces: &[Face], person: Option<&Mask>) -> Option<Rgb> {
    let (w, h) = small.dimensions();
    let on_person = |x: f32, y: f32| {
        person.is_none_or(|m| {
            let at = |v: f32, n: usize| ((v * n as f32) as usize).min(n - 1);
            m.values[at(y, m.h) * m.w + at(x, m.w)] > 0.6
        })
    };
    let mut skin = Vec::new();
    for f in faces.iter().take(3) {
        let span = |from: f32, to: f32, n: u32| {
            let at = |v: f32| ((v * n as f32).max(0.0) as u32).min(n - 1);
            at(from)..=at(to)
        };
        // Between the eyes and the chin.
        let face = |check: bool| -> Vec<[f32; 3]> {
            span(f.y + 0.3 * f.h, f.y + 0.9 * f.h, h)
                .flat_map(|y| span(f.x + 0.1 * f.w, f.x + 0.9 * f.w, w).map(move |x| (x, y)))
                .filter(|(x, y)| {
                    let (x, y) = ((*x as f32 + 0.5) / w as f32, (*y as f32 + 0.5) / h as f32);
                    let (u, v) = ((x - f.x) / f.w - 0.5, (y - f.y) / f.h - 0.55);
                    !check || (u / 0.36).hypot(v / 0.38) < 1.0 && on_person(x, y)
                })
                .map(|(x, y)| oklab(small.get_pixel(x, y).0))
                .collect()
        };
        let mut inside = face(true);
        if inside.len() < 12 {
            inside = face(false);
        }
        // Leave out shadows, beards and eyes, and shine.
        inside.sort_by(|a, b| a[0].total_cmp(&b[0]));
        skin.extend_from_slice(&inside[inside.len() * 35 / 100..=(inside.len() - 1) * 9 / 10]);
    }
    typical(skin).map(oklab_to_rgb)
}

/// Faces, people, and the main object. The Mac's own finders; they run on this
/// computer and nothing is uploaded.
#[cfg(target_os = "macos")]
fn find(img: &Rgb32FImage) -> (Vec<Face>, Option<Mask>, Option<Mask>) {
    use image::codecs::jpeg::JpegEncoder;
    use objc2::rc::autoreleasepool;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary};
    use objc2_vision::{
        VNDetectFaceRectanglesRequest, VNGenerateForegroundInstanceMaskRequest,
        VNGeneratePersonSegmentationRequest, VNGeneratePersonSegmentationRequestQualityLevel,
        VNImageRequestHandler, VNRequest,
    };

    let mut jpg = Vec::new();
    let picture = crate::picture::to_rgb8(img, tune_core::color::Space::Srgb);
    if JpegEncoder::new_with_quality(&mut jpg, 92).encode_image(&picture).is_err() {
        return Default::default();
    }
    autoreleasepool(|_| {
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &NSData::with_bytes(&jpg),
            &NSDictionary::new(),
        );
        // One at a time: if the Mac cannot do one, the others still work.
        let run = |r: &VNRequest| handler.performRequests_error(&NSArray::from_slice(&[r])).is_ok();

        // SAFETY: plain constructors and getters of Apple's Vision classes,
        // used on one thread and read only after the request has finished.
        unsafe {
            let request = VNDetectFaceRectanglesRequest::new();
            let found = run(&request).then(|| request.results()).flatten();
            let faces = found.iter().flatten().map(|f| {
                let b = f.boundingBox();
                // Vision counts from the bottom.
                Face {
                    x: b.origin.x as f32,
                    y: (1.0 - b.origin.y - b.size.height) as f32,
                    w: b.size.width as f32,
                    h: b.size.height as f32,
                }
            });

            let request = VNGeneratePersonSegmentationRequest::new();
            request.setQualityLevel(VNGeneratePersonSegmentationRequestQualityLevel::Accurate);
            let found = run(&request).then(|| request.results()).flatten();
            let person = found.and_then(|r| r.firstObject()).and_then(|o| read(&o.pixelBuffer()));

            let request = VNGenerateForegroundInstanceMaskRequest::new();
            let found = run(&request).then(|| request.results()).flatten();
            let front = found.and_then(|r| r.firstObject()).and_then(|o| {
                let all = o.allInstances();
                let mask = o.generateScaledMaskForImageForInstances_fromRequestHandler_error(&all, &handler);
                read(&*mask.ok()?)
            });
            (faces.collect(), person, front)
        }
    })
}

#[cfg(target_os = "macos")]
fn read(buffer: &objc2_core_video::CVPixelBuffer) -> Option<Mask> {
    use objc2_core_video::*;
    let (w, h) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
    let bytes = match CVPixelBufferGetPixelFormatType(buffer) {
        t if t == kCVPixelFormatType_OneComponent8 => 1,
        t if t == kCVPixelFormatType_OneComponent32Float => 4,
        _ => return None,
    };
    let lock = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: the rows are read while the buffer is locked, `w` values each,
    // in the format checked above.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, lock) != 0 {
            return None;
        }
        let (base, row) = (CVPixelBufferGetBaseAddress(buffer) as *const u8, CVPixelBufferGetBytesPerRow(buffer));
        let mask = (!base.is_null() && w > 0 && h > 0 && row >= w * bytes).then(|| {
            let mut values = Vec::with_capacity(w * h);
            for y in 0..h {
                let line = std::slice::from_raw_parts(base.add(y * row), w * bytes);
                if bytes == 1 {
                    values.extend(line.iter().map(|v| *v as f32 / 255.0));
                } else {
                    let value = |b: &[u8]| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]).clamp(0.0, 1.0);
                    values.extend(line.chunks_exact(4).map(value));
                }
            }
            Mask { w, h, values }
        });
        CVPixelBufferUnlockBaseAddress(buffer, lock);
        mask
    }
}

#[cfg(not(target_os = "macos"))]
fn find(_: &Rgb32FImage) -> (Vec<Face>, Option<Mask>, Option<Mask>) {
    Default::default()
}
