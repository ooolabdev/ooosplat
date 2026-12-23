//! Transaction-local replay. The normal successful run consumes these files
//! by rename; only an unfinished selection leaves pixels to reuse. Never use
//! an old directory as a new extraction target or trust an external path.
use super::*;
use sha2::{Digest, Sha256};

// CPU and shader arithmetic need not round the last colour bit identically.
pub(super) fn render_key(key: &str, gpu: bool) -> std::borrow::Cow<'_, str> {
    if gpu {
        format!("gpu-v1-{key}").into()
    } else {
        key.into()
    }
}

pub(super) struct Cache {
    dir: PathBuf,
    namespace: String,
}

impl Cache {
    pub(super) fn open(dir: PathBuf, identity: &str, side: u32, png: bool) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            namespace: format!("insv-erp-v1/{identity}/{side}/{png}"),
        })
    }

    pub(super) fn key(&self, index: usize, lenses: [&RgbImage; 2]) -> String {
        let mut hash = Sha256::new();
        hash.update(self.namespace.as_bytes());
        hash.update((index as u64).to_le_bytes());
        for lens in lenses {
            hash.update(lens.as_raw());
        }
        format!("{:x}", hash.finalize())
    }

    fn regular(path: &Path) -> Option<u64> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
        meta.is_file().then_some(meta.len())
    }

    pub(super) fn verified(&self, key: &str, side: u32) -> Option<PathBuf> {
        let file = self.dir.join(key);
        let stamp = file.with_extension("sha256");
        if Self::regular(&file)? > 8 * u64::from(side).pow(2) + 65536
            || Self::regular(&stamp)? != 64
        {
            return None;
        }
        let expected = std::fs::read_to_string(stamp).ok()?;
        if crate::video::panorama::fingerprint(&file).ok()? != expected {
            return None;
        }
        let dimensions = image::ImageReader::open(&file)
            .ok()?
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?;
        (dimensions == (side * 2, side)).then_some(file)
    }

    /// Failed checkpointing must not turn an otherwise good stitch into a
    /// failure. A stale, damaged or unrecognized file is never overwritten.
    pub(super) fn checkpoint(&self, key: &str, path: &Path) -> Option<PathBuf> {
        use std::io::Write;
        let target = self.dir.join(key);
        let digest = crate::video::panorama::fingerprint(path).ok()?;
        let mut stamp = std::fs::File::create_new(target.with_extension("sha256")).ok()?;
        stamp.write_all(digest.as_bytes()).ok()?;
        std::fs::hard_link(path, &target).ok()?;
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_cache_verifies_pixels_source_and_dimensions_before_consumption() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("cache");
        let cache = Cache::open(dir.clone(), "source", 32, true).unwrap();
        let a = RgbImage::new(32, 32);
        let b = RgbImage::from_pixel(32, 32, image::Rgb([2, 3, 4]));
        let key = cache.key(17, [&a, &b]);
        let path = tmp.path().join("frame.png");
        RgbImage::new(64, 32).save(&path).unwrap();
        let staged = cache.checkpoint(&key, &path).unwrap();
        let gpu_key = render_key(&key, true);
        assert_eq!(render_key(&key, false), key);
        assert_eq!(cache.verified(&gpu_key, 32), None);
        assert_eq!(cache.verified(&key, 32), Some(staged.clone()));
        assert_eq!(cache.verified(&key, 64), None);
        assert_eq!(cache.verified(&cache.key(17, [&a, &a]), 32), None);
        assert_eq!(cache.verified(&cache.key(17, [&b, &a]), 32), None);
        for (source, side, png) in [
            ("other", 32, true),
            ("source", 64, true),
            ("source", 32, false),
        ] {
            let other = Cache::open(dir.clone(), source, side, png).unwrap();
            assert_eq!(other.verified(&other.key(17, [&a, &b]), side), None);
        }
        let adopted = tmp.path().join("adopted.png");
        std::fs::rename(staged, &adopted).unwrap();
        assert!(adopted.is_file());
        assert_eq!(cache.verified(&key, 32), None);
        let shader_frame = cache.checkpoint(&gpu_key, &adopted).unwrap();
        assert_eq!(cache.verified(&gpu_key, 32), Some(shader_frame));
        assert_eq!(cache.verified(&render_key(&key, false), 32), None);
        let next = cache.key(18, [&a, &b]);
        let next_path = tmp.path().join("next.png");
        std::fs::copy(adopted, &next_path).unwrap();
        let damaged = cache.checkpoint(&next, &next_path).unwrap();
        std::fs::write(&damaged, b"truncated").unwrap();
        assert_eq!(cache.verified(&next, 32), None);
        assert!(cache.checkpoint(&next, &path).is_none());
        assert_eq!(std::fs::read(damaged).unwrap(), b"truncated");
    }
}
