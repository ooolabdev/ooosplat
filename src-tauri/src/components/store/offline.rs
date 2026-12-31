//! Inspect only the selected directory. Never interpret an external index,
//! use a filename as proof of identity or extract anything during a scan.
use super::{
    blocking, check, component, download, install_file, invalid, Active, Dir, File, Package, Path,
    Result, ServiceError,
};
use tokio_util::sync::CancellationToken;

const MAX_NAMES: usize = 32_768;
const MAX_COPIES: usize = 8;

pub(in crate::components) struct Folder {
    dir: Dir,
    names: Vec<String>,
}

pub(in crate::components) struct Verified<'a> {
    pub package: &'a Package,
    pub name: String,
    file: File,
}

impl Verified<'_> {
    pub async fn install_model(self, root: &Path, cancel: &CancellationToken) -> Result<()> {
        check(cancel)?;
        let pkg = self.package.clone();
        let file = self.file;
        let root = root.to_owned();
        let cancel = cancel.child_token();
        let _on_drop = cancel.clone().drop_guard();
        blocking(move || {
            use crate::components::{catalog, hardware};
            if !catalog::MODELS.contains(&pkg.id.as_str()) {
                return Err(invalid());
            }
            check(&cancel)?;
            if hardware::disk(&root).ok_or_else(crate::components::storage)?
                < catalog::required(&pkg)
            {
                return Err(ServiceError::new("COMPONENT_SPACE", "模型目录可用空间不足"));
            }
            let _base = Dir::walk(&root, true)?.ok_or_else(invalid)?;
            let temp = tempfile::tempdir_in(&root).map_err(super::storage)?;
            let slot = Dir::walk(temp.path(), false)?.ok_or_else(invalid)?;
            super::archive::unpack(&slot, file, &pkg, &Active::new(&pkg), &cancel)?;
            let data = slot.child(super::PAYLOAD, false)?.ok_or_else(invalid)?;
            // The online and offline installations have an identical layout.
            // License and notice remain in the original distribution archive.
            data.remove_file("NOTICE.txt")?;
            data.remove_file("LICENSE.txt")?;
            let candidate = data.path.clone();
            drop(data);
            check(&cancel)?;
            crate::mask_models::publish_archive(&root, &pkg.id, &pkg.version, &candidate, &cancel)
                .map_err(|error| match error {
                    "paused" => super::cancelled(),
                    "busy" | "exists" => crate::components::busy(),
                    "storage" => crate::components::storage(),
                    "space" => ServiceError::new("COMPONENT_SPACE", "模型目录可用空间不足"),
                    code if code.starts_with("COMPONENT_") => {
                        ServiceError::new(code, "模型硬件不兼容")
                    }
                    _ => invalid(),
                })
        })
        .await
    }

    pub async fn install(self, root: &Path, cancel: &CancellationToken) -> Result<()> {
        check(cancel)?;
        let dir = component(root, &self.package.id, true)?.ok_or_else(invalid)?;
        let previous = Active::read(&dir, &self.package.id)?;
        install_file(dir, self.package, previous, self.file, false, cancel).await
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::components) enum Issue {
    Missing,
    Incomplete,
    Invalid,
    Unreadable,
}

// Match only known archives and the numeric suffixes added by browsers
// and drive clients. A Downloads directory can contain unrelated software.
fn priority(name: &str, id: &str) -> Option<u8> {
    let folded = name.to_ascii_lowercase();
    let suffix = folded.strip_prefix(id)?.strip_suffix(".ooc")?;
    if suffix.is_empty() {
        return Some(0);
    }
    let trimmed = suffix.trim_start();
    let digits = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .or_else(|| {
            trimmed
                .strip_prefix('（')
                .and_then(|s| s.strip_suffix('）'))
        })?;
    ((1..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())).then_some(1)
}

impl Folder {
    pub fn contains(&self, id: &str) -> bool {
        self.names.iter().any(|name| priority(name, id).is_some())
    }

    pub async fn open(source: &Path) -> Result<Self> {
        let path = source.to_owned();
        blocking(move || {
            let dir = Dir::walk(&path, false)?.ok_or_else(invalid)?;
            let names = dir.names_up_to(MAX_NAMES).map_err(|_| {
                ServiceError::new(
                    "COMPONENT_FOLDER",
                    "无法读取目录或目录项目过多，请把组件包放入独立文件夹",
                )
            })?;
            Ok(Self { dir, names })
        })
        .await
    }

    pub async fn find<'a>(
        &self,
        package: &'a Package,
        cancel: &CancellationToken,
        progress: impl Fn(u64) + Send + Sync,
    ) -> Result<std::result::Result<Verified<'a>, Issue>> {
        check(cancel)?;
        package.validate()?;
        let mut copies: Vec<_> = self
            .names
            .iter()
            .filter_map(|name| priority(name, &package.id).map(|rank| (rank, name)))
            .collect();
        copies.sort_unstable();
        let mut issue = Issue::Missing;
        for (_, name) in copies.into_iter().take(MAX_COPIES) {
            check(cancel)?;
            let Ok(Some(file)) = self.dir.file(name) else {
                if issue == Issue::Missing {
                    issue = Issue::Unreadable;
                }
                continue;
            };
            let Ok(meta) = file.metadata() else {
                issue = Issue::Unreadable;
                continue;
            };
            if meta.len() != package.bytes {
                if issue != Issue::Invalid {
                    issue = if meta.len() < package.bytes {
                        Issue::Incomplete
                    } else {
                        Issue::Invalid
                    };
                }
                continue;
            }
            match download::authenticate(file, package, cancel, &progress).await {
                Ok(file) => {
                    return Ok(Ok(Verified {
                        package,
                        file,
                        name: name.clone(),
                    }))
                }
                Err(e) if e.code == "CANCELLED" => return Err(e),
                Err(e) if e.code == "COMPONENT_INVALID" => issue = Issue::Invalid,
                Err(_) => issue = Issue::Unreadable,
            }
        }
        Ok(Err(issue))
    }
}
