//! Map a verified recording to one virtual, already-projected video. Never
//! present one of the fisheye streams as a normal perspective video.
use super::insv::{self, Clip, InsvError};
use crate::error::{Result, SplatError};
use std::path::{Path, PathBuf};

pub(crate) const UNSUPPORTED: &str =
    "无法拼接这段视频，请用 Insta360 Studio 导出全景 MP4 后再导入。";
const MISSING: &str = "请将同一段视频的两份 INSV 原片放在同一文件夹。";

/// Drop companion previews only for selected originals from the same
/// recording. Never infer an original from a preview-only selection.
pub(crate) fn selected_proxies<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
) -> std::collections::HashSet<PathBuf> {
    let mut originals = std::collections::HashSet::new();
    let mut previews = Vec::new();
    for path in paths {
        let Some(extension) = path.extension() else {
            continue;
        };
        if !insv::is_insv(path) && !extension.eq_ignore_ascii_case("lrv") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let mut parts = stem.split('_');
        let (Some(kind), Some(date), Some(time), Some(lens), Some(number), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        if date.len() != 8
            || time.len() != 6
            || !(3..=4).contains(&number.len())
            || ![date, time, number]
                .iter()
                .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let key = (path.parent(), date, time, number);
        if kind.eq_ignore_ascii_case("VID") && matches!(lens, "00" | "10") && insv::is_insv(path) {
            originals.insert(key);
        } else if kind.eq_ignore_ascii_case("LRV") && matches!(lens, "00" | "01" | "10" | "11") {
            previews.push((path, key));
        }
    }
    previews
        .into_iter()
        .filter(|(path, key)| originals.contains(key) && path.is_file())
        .map(|(path, _)| path.to_owned())
        .collect()
}

impl From<InsvError> for SplatError {
    fn from(error: InsvError) -> Self {
        match error {
            InsvError::Io(error) => Self::Io(error),
            InsvError::Cancelled => Self::Cancelled,
            InsvError::MissingPair => Self::InvalidVideo(MISSING.into()),
            InsvError::Unsupported | InsvError::Invalid | InsvError::Mismatch => {
                Self::InvalidVideo(UNSUPPORTED.into())
            }
        }
    }
}

pub(crate) fn members(path: &Path) -> Result<Vec<PathBuf>> {
    let members = insv::sources(path)?;
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        let root = crate::testing::data_root()?.parent().unwrap().to_path_buf();
        for member in &members {
            crate::testing::validate_path(&root, member)?;
        }
    }
    Ok(members)
}

pub(crate) fn recording(path: &Path) -> Result<Clip> {
    let files = members(path)?;
    Ok(insv::open(&files[0], files.get(1).map(PathBuf::as_path))?)
}
