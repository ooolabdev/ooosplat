//! Application BA scope, independent of frame sampling and training recipes.
//! Missing versions retain the old per-route scope, not today's defaults.
use crate::error::{Result, SplatError};

pub const VERSION: u32 = if cfg!(feature = "sfm-ba-130-default") {
    5
} else if cfg!(feature = "sfm-ba-scoped") {
    4
} else if cfg!(feature = "sfm-ba-130") {
    3
} else if cfg!(feature = "sfm-ba-120") {
    2
} else {
    1
};

/// The persisted policy, not today's build flags, determines both growth triggers.
pub(crate) fn growth_ratio(
    version: Option<u32>,
    ordinary_visual_ceres: bool,
) -> Result<Option<&'static str>> {
    match version {
        None | Some(1) => Ok(None),
        Some(2) => Ok(Some("1.20")),
        // The original pilot (v3) and the released all-route schedule (v5)
        // use the same ratios, but retain distinct creation identities.
        Some(3 | 5) => Ok(Some("1.30")),
        Some(4) => Ok(ordinary_visual_ceres.then_some("1.30")),
        Some(_) => Err(SplatError::UnsupportedEngine(
            "Unsupported saved bundle-adjustment policy".into(),
        )),
    }
}

pub fn shared_scope(version: Option<u32>) -> Result<bool> {
    growth_ratio(version, false).map(|_| version.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_is_opt_in_for_saved_work_and_never_guesses_future_versions() {
        assert!(!shared_scope(None).unwrap());
        assert!(shared_scope(Some(VERSION)).unwrap());
        assert!(shared_scope(Some(0)).is_err());
        assert!(shared_scope(Some(4)).unwrap());
        assert!(shared_scope(Some(5)).unwrap());
        assert!(shared_scope(Some(6)).is_err());
        for eligible in [false, true] {
            assert_eq!(growth_ratio(None, eligible).unwrap(), None);
            assert_eq!(growth_ratio(Some(1), eligible).unwrap(), None);
            assert_eq!(growth_ratio(Some(2), eligible).unwrap(), Some("1.20"));
            assert_eq!(growth_ratio(Some(3), eligible).unwrap(), Some("1.30"));
            assert_eq!(growth_ratio(Some(5), eligible).unwrap(), Some("1.30"));
        }
        assert_eq!(growth_ratio(Some(4), false).unwrap(), None);
        assert_eq!(growth_ratio(Some(4), true).unwrap(), Some("1.30"));
    }
}
