//! Pure-Rust semantic version parsing and update comparison helpers.

/// Parsed `major.minor.patch` semantic version (ignoring any leading `v` and
/// optional pre-release suffix for ordering).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_prerelease: bool,
}

impl SemVer {
    /// Parses a version string such as `"0.0.4"`, `"v0.0.5"`, or `"v0.1.0-rc.1"`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, is_prerelease) = match trimmed.split_once('-') {
            Some((c, _)) => (c, true),
            None => (trimmed, false),
        };
        let core = core.split_once('+').map_or(core, |(c, _)| c);
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        Some(Self {
            major,
            minor,
            patch,
            is_prerelease,
        })
    }

    /// Returns `true` when `self` is strictly newer than `other`.
    #[must_use]
    pub const fn is_newer_than(self, other: Self) -> bool {
        if self.major != other.major {
            return self.major > other.major;
        }
        if self.minor != other.minor {
            return self.minor > other.minor;
        }
        if self.patch != other.patch {
            return self.patch > other.patch;
        }
        // Final release is newer than a pre-release of the same major.minor.patch.
        !self.is_prerelease && other.is_prerelease
    }
}

/// Returns `true` when `latest` parses to a strictly newer semantic version
/// than `current`.
#[must_use]
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    let (Some(cur), Some(lat)) = (SemVer::parse(current), SemVer::parse(latest)) else {
        return false;
    };
    lat.is_newer_than(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compares_tags_and_prereleases() {
        assert!(is_newer_version("0.0.4", "v0.0.5"));
        assert!(is_newer_version("0.0.4", "0.1.0"));
        assert!(is_newer_version("v0.0.4-rc.1", "v0.0.4"));
        assert!(!is_newer_version("0.0.5", "v0.0.5"));
        assert!(!is_newer_version("0.0.5", "v0.0.4"));
        assert!(!is_newer_version("0.0.5", "v0.0.5-beta.1"));
        assert!(!is_newer_version("invalid", "v0.0.5"));
    }
}
