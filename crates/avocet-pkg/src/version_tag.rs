//! Release tags of Git dependencies (RFC-0032): `[v]MAJOR.MINOR.PATCH[-PRERELEASE]`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

/// The version a release tag names, ordered by Semantic Versioning 2.0.0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionTag {
    core: [u64; 3],
    prerelease: Vec<Identifier>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identifier {
    /// Decimal digits without a leading zero, kept as text so that any length compares.
    Numeric(String),
    Text(String),
}

impl VersionTag {
    /// `None` when `tag` is not a release tag. The accepted characters are also valid in a
    /// directory name on every supported platform.
    pub(crate) fn parse(tag: &str) -> Option<Self> {
        let version = tag.strip_prefix('v').unwrap_or(tag);
        let (core, prerelease) = match version.split_once('-') {
            Some((core, prerelease)) => (core, Some(prerelease)),
            None => (version, None),
        };
        let mut numbers = core.split('.').map(|part| {
            is_canonical_number(part)
                .then(|| part.parse().ok())
                .flatten()
        });
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() {
            return None;
        }
        let prerelease = match prerelease {
            Some(text) => text
                .split('.')
                .map(Identifier::parse)
                .collect::<Option<_>>()?,
            None => Vec::new(),
        };
        Some(Self { core, prerelease })
    }

    pub(crate) fn is_stable(&self) -> bool {
        self.prerelease.is_empty()
    }
}

fn is_canonical_number(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text.len() == 1 || !text.starts_with('0'))
}

impl Identifier {
    fn parse(text: &str) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        if text.bytes().all(|b| b.is_ascii_digit()) {
            return is_canonical_number(text).then(|| Self::Numeric(text.to_owned()));
        }
        text.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
            .then(|| Self::Text(text.to_owned()))
    }
}

impl Ord for Identifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
            (Self::Numeric(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Identifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VersionTag {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| {
            // A release is higher than its own pre-releases.
            match (self.is_stable(), other.is_stable()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.prerelease.cmp(&other.prerelease),
            }
        })
    }
}

impl PartialOrd for VersionTag {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn validate_tag(tag: &str) -> Result<(), String> {
    if VersionTag::parse(tag).is_some() {
        return Ok(());
    }
    Err(format!(
        "TAG_INVALID: '{tag}' is not a release tag; use MAJOR.MINOR.PATCH with an optional 'v' prefix and an optional lowercase pre-release, such as 'v1.2.0' or 'v1.2.0-rc.1'"
    ))
}

/// The stable tags of the highest version. Several when a version is tagged both as `1.2.0` and
/// as `v1.2.0`.
pub(crate) fn highest_stable(tags: &BTreeMap<String, String>) -> Vec<&str> {
    highest(tags.keys().filter_map(|tag| {
        let version = VersionTag::parse(tag)?;
        version.is_stable().then_some((version, tag.as_str()))
    }))
}

/// The highest tag that names commit `rev`.
pub(crate) fn highest_tag_of_commit<'a>(
    tags: &'a BTreeMap<String, String>,
    rev: &str,
) -> Option<&'a str> {
    highest(
        tags.iter()
            .filter(|(_, commit)| *commit == rev)
            .filter_map(|(tag, _)| Some((VersionTag::parse(tag)?, tag.as_str()))),
    )
    // `1.2.0` and `v1.2.0` on one commit are the same source; take the last in name order.
    .pop()
}

fn highest<'a>(tags: impl Iterator<Item = (VersionTag, &'a str)>) -> Vec<&'a str> {
    let mut tags: Vec<_> = tags.collect();
    let Some(top) = tags.iter().map(|(version, _)| version).max().cloned() else {
        return Vec::new();
    };
    tags.retain(|(version, _)| *version == top);
    tags.into_iter().map(|(_, tag)| tag).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_release_tags() {
        for tag in [
            "0.1.4",
            "v0.1.4",
            "v0.1.5-rc.1",
            "1.0.0-a-b.0.x1",
            "v1.0.0--",
        ] {
            assert!(validate_tag(tag).is_ok(), "{tag}");
        }
        for tag in [
            "",
            "v",
            "latest",
            "release/1.0",
            "v1.2",
            "1.2.3.4",
            "v1.0.0+build",
            "V1.0.0",
            "vv1.0.0",
            "v01.0.0",
            "v1.0.0-",
            "v1.0.0-RC.1",
            "v1.0.0-rc..1",
            "v1.0.0-01",
            "v1.0.0-rc.1/../x",
            "v1.0.0\\x",
            "v1.0.0-rc_1",
            " v1.0.0",
            "+1.0.0",
            "v1.0.99999999999999999999",
        ] {
            let error = validate_tag(tag).unwrap_err();
            assert!(error.starts_with("TAG_INVALID"), "{tag}: {error}");
        }
    }

    #[test]
    fn orders_tags_by_semantic_version() {
        let ordered = [
            "1.0.0-0",
            "v1.0.0-9",
            "1.0.0-10",
            "1.0.0-99999999999999999999999",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "v1.0.0",
            "1.0.1",
            "v1.2.0",
            "1.10.0",
            "2.0.0",
        ];
        for pair in ordered.windows(2) {
            let [low, high] = pair else { unreachable!() };
            assert!(
                VersionTag::parse(low) < VersionTag::parse(high),
                "{low} < {high}"
            );
        }
        assert_eq!(VersionTag::parse("v1.0.0"), VersionTag::parse("1.0.0"));
    }

    #[test]
    fn selects_the_highest_stable_tag() {
        let tags = |names: &[(&str, &str)]| -> BTreeMap<String, String> {
            names
                .iter()
                .map(|(tag, rev)| ((*tag).to_owned(), (*rev).to_owned()))
                .collect()
        };
        let all = tags(&[("v0.9.0", "a"), ("v0.10.0", "b"), ("v0.11.0-rc.1", "c")]);
        assert_eq!(highest_stable(&all), ["v0.10.0"]);
        assert_eq!(highest_tag_of_commit(&all, "a"), Some("v0.9.0"));
        assert_eq!(highest_tag_of_commit(&all, "c"), Some("v0.11.0-rc.1"));
        assert_eq!(highest_tag_of_commit(&all, "d"), None);
        let both = tags(&[("v0.1.4", "a"), ("0.1.4", "b"), ("0.1.3", "c")]);
        assert_eq!(highest_stable(&both), ["0.1.4", "v0.1.4"]);
        assert!(highest_stable(&tags(&[("v1.0.0-rc.1", "a")])).is_empty());
    }
}
