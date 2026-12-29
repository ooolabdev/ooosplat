use super::{failed, Client, Result};
use std::path::{Path, PathBuf};

pub(super) fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

#[derive(Clone)]
pub(super) struct Environment {
    pub data: PathBuf,
    profile: PathBuf,
    isolated: bool,
}

impl Environment {
    pub fn current() -> Result<Self> {
        #[cfg(test)]
        return Err(failed()); // Unit tests must supply an explicit, temporary profile.
        #[cfg(not(test))]
        {
            let data = crate::project::catalog::app_data_root()?;
            if !data.is_absolute() || !regular(&data, true) {
                return Err(failed());
            }
            #[cfg(any(feature = "e2e", ooosplat_native_qa))]
            let profile = data.parent().ok_or_else(failed)?.join("agent-home");
            #[cfg(not(any(feature = "e2e", ooosplat_native_qa)))]
            let profile = dirs::home_dir()
                .filter(|p| p.is_absolute())
                .ok_or_else(failed)?;
            Ok(Self {
                data,
                profile,
                isolated: cfg!(any(feature = "e2e", ooosplat_native_qa)),
            })
        }
    }

    pub fn legacy_case(&self) -> bool {
        cfg!(feature = "e2e") && self.isolated && !self.profile.exists()
    }

    fn config(&self, client: Client) -> Option<PathBuf> {
        let key = match client {
            Client::Claude => Some("CLAUDE_CONFIG_DIR"),
            Client::Dsh => Some("DSH_HOME"),
            Client::Codex | Client::WorkBuddy => None,
        };
        if !self.isolated {
            if let Some(path) = key.and_then(std::env::var_os).filter(|v| !v.is_empty()) {
                let path = PathBuf::from(path);
                // Never resolve a relative override against the app's cwd.
                return path.is_absolute().then_some(path);
            }
        }
        Some(self.profile.join(format!(".{}", client.key())))
    }

    pub fn root(&self, client: Client) -> Option<PathBuf> {
        // Use dsh's native root, not its fallback to the Codex/agents root.
        let base = if client == Client::Codex {
            self.profile.join(".agents")
        } else {
            self.config(client)?
        };
        let root = base.join("skills");
        // Reject explicit collisions between independent integrations.
        let collides = super::CLIENTS
            .into_iter()
            .filter(|c| *c != client)
            .any(|c| {
                let other = if c == Client::Codex {
                    Some(self.profile.join(".agents"))
                } else {
                    self.config(c)
                };
                other.is_some_and(|p| p.join("skills") == root)
            });
        (!collides).then_some(root)
    }

    pub fn installed(&self, client: Client) -> bool {
        if self
            .config(client)
            .as_deref()
            .is_some_and(|p| regular(p, true))
        {
            return true;
        }
        if self.isolated {
            return false;
        }
        let program = match client {
            Client::WorkBuddy => "WorkBuddy",
            other => other.key(),
        };
        let binary = format!("{program}{}", std::env::consts::EXE_SUFFIX);
        let by_path = std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .any(|p| {
                    regular(&p.join(&binary), false)
                        || (cfg!(windows) && regular(&p.join(format!("{program}.cmd")), false))
                })
        });
        if by_path || regular(&self.profile.join(".local/bin").join(&binary), false) {
            return true;
        }
        if client == Client::WorkBuddy {
            #[cfg(windows)]
            if dirs::data_local_dir()
                .is_some_and(|p| regular(&p.join("Programs/WorkBuddy/WorkBuddy.exe"), false))
            {
                return true;
            }
            #[cfg(target_os = "macos")]
            if regular(Path::new("/Applications/WorkBuddy.app"), true) {
                return true;
            }
        }
        false
    }
}
