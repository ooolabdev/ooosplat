use super::{incompatible, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

/// Never infer a common lens from a file name, resolution or encoding.
#[derive(Clone, Debug, Default)]
pub(in crate::desktop::steps) struct Camera {
    make: Option<String>,
    model: Option<String>,
    lens: Option<String>,
    focal_um: Option<u32>,
    equivalent_um: Option<u32>,
    zoom: Option<u32>,
}

fn name(s: &str) -> Option<String> {
    let v = s
        .trim_matches(|c: char| c.is_whitespace() || c == '\0')
        .to_lowercase();
    (!v.is_empty() && v.len() < 200 && !matches!(v.as_str(), "unknown" | "n/a")).then_some(v)
}

fn metric(value: f64) -> Option<u32> {
    (0.0 < value && value <= 10000.0)
        .then(|| (value * 1000.).round() as u32)
        .filter(|x| *x > 0)
}

impl Camera {
    pub(super) fn photo(path: &Path) -> Result<Self> {
        use exif::{In, Tag, Value as Field};
        let mut data = BufReader::new(File::open(path)?.take(4 * 1024 * 1024));
        let Ok(exif) = exif::Reader::new().read_from_container(&mut data) else {
            return Ok(Self::default());
        };
        let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
        let text = |tag| match field(tag)? {
            Field::Ascii(lines) => name(std::str::from_utf8(lines.first()?).ok()?),
            _ => None,
        };
        let number = |tag| match field(tag)? {
            Field::Rational(v) => metric(v.first()?.to_f64()),
            v => metric(v.get_uint(0)? as f64),
        };
        Ok(Self {
            make: text(Tag::Make),
            model: text(Tag::Model),
            lens: text(Tag::LensModel),
            focal_um: number(Tag::FocalLength),
            equivalent_um: number(Tag::FocalLengthIn35mmFilm),
            zoom: number(Tag::DigitalZoomRatio),
        })
    }

    pub(super) fn video(metadata: &Value) -> Result<Self> {
        // Camera tags can be present on the video stream, the container,
        // or both. A contradictory second tag must never be ignored.
        let mut result = Self::default();
        for tags in [&metadata["streams"][0]["tags"], &metadata["format"]["tags"]] {
            let Some(tags) = tags.as_object() else {
                continue;
            };
            for (k, v) in tags {
                let value = || name(v.as_str()?);
                let number = || metric(value()?.trim_end_matches("mm").trim().parse().ok()?);
                let mut next = Self::default();
                match k.to_ascii_lowercase().as_str() {
                    "com.apple.quicktime.make" | "make" | "manufacturer" => next.make = value(),
                    "com.apple.quicktime.model" | "model" | "camera_model" => next.model = value(),
                    "com.apple.quicktime.camera.lens_model" | "lens_model" | "lensmodel" => {
                        next.lens = value()
                    }
                    "focal_length" | "focallength" | "com.apple.quicktime.camera.focal_length" => {
                        next.focal_um = number()
                    }
                    "focal_length_in_35mm_film"
                    | "focallengthin35mmfilm"
                    | "com.apple.quicktime.camera.focal_length.35mm_equivalent" => {
                        next.equivalent_um = number()
                    }
                    "digital_zoom_ratio" | "digitalzoomratio" => next.zoom = number(),
                    _ => continue,
                }
                result.merge(next, false)?;
            }
        }
        Ok(result)
    }

    pub(super) fn merge(&mut self, camera: Self, strict: bool) -> Result<()> {
        if strict
            && (camera.model.is_none()
                || (camera.focal_um.is_none() && camera.equivalent_um.is_none()))
        {
            return Err(incompatible());
        }
        if strict
            && self.model.is_some()
            && !(self.focal_um.is_some() && camera.focal_um.is_some()
                || self.equivalent_um.is_some() && camera.equivalent_um.is_some())
        {
            return Err(incompatible());
        }
        fn agree<T: PartialEq>(old: &mut Option<T>, value: Option<T>) -> Result<()> {
            if old.is_some() && value.is_some() && *old != value {
                return Err(incompatible());
            }
            if old.is_none() {
                *old = value;
            }
            Ok(())
        }
        agree(&mut self.make, camera.make)?;
        agree(&mut self.model, camera.model)?;
        agree(&mut self.lens, camera.lens)?;
        agree(&mut self.focal_um, camera.focal_um)?;
        agree(&mut self.equivalent_um, camera.equivalent_um)?;
        agree(&mut self.zoom, camera.zoom)
    }
}
