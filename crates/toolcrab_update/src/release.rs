//! The releases GitHub lists (`GET /repos/<owner>/<repo>/releases`) and the choice of the one
//! to offer.

use std::fmt;

use serde::Deserialize;

use crate::version::Version;

/// A published release whose tag is a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// From the tag; it alone decides whether the release is a pre-release.
    pub version: Version,
    pub tag: String,
    /// The release's web page.
    pub page_url: String,
    /// The release notes in Markdown; empty when GitHub has none.
    pub notes: String,
    /// As GitHub writes it (RFC 3339), if given.
    pub published_at: Option<String>,
    pub assets: Vec<Asset>,
}

/// A file attached to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// In bytes.
    pub size: u64,
    pub url: String,
}

impl Release {
    /// The asset with exactly this name.
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// The answer is not a list of releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the release list cannot be read: {}", self.0)
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    draft: bool,
    html_url: String,
    body: Option<String>,
    published_at: Option<String>,
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// Reads GitHub's "list releases" answer, in its order. Drafts and releases whose tag is not a
/// version are left out; a document that is not that list (bad JSON, a missing or mistyped
/// field) is an error. GitHub's `prerelease` flag is not read: the tag decides.
pub fn parse(json: &str) -> Result<Vec<Release>, Error> {
    let raw: Vec<RawRelease> = serde_json::from_str(json).map_err(|e| Error(e.to_string()))?;
    Ok(raw
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            Some(Release {
                version: Version::parse(&release.tag_name)?,
                tag: release.tag_name,
                page_url: release.html_url,
                notes: release.body.unwrap_or_default(),
                published_at: release.published_at,
                assets: release
                    .assets
                    .into_iter()
                    .map(|asset| Asset {
                        name: asset.name,
                        size: asset.size,
                        url: asset.browser_download_url,
                    })
                    .collect(),
            })
        })
        .collect())
}

/// The release to offer to a program at `current`: the highest version above both `current`
/// and `skipped`. A program on a final version is offered finals only; one on a pre-release
/// also newer pre-releases. Never a downgrade or the same version.
pub fn choose<'a>(
    current: &Version,
    releases: &'a [Release],
    skipped: Option<&Version>,
) -> Option<&'a Release> {
    let floor = match skipped {
        Some(skipped) if skipped > current => skipped,
        _ => current,
    };
    releases
        .iter()
        .filter(|release| release.version > *floor)
        .filter(|release| current.is_prerelease() || !release.version.is_prerelease())
        .max_by(|a, b| a.version.cmp(&b.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn release(tag: &str) -> Release {
        Release {
            version: v(tag),
            tag: tag.to_owned(),
            page_url: format!("https://github.com/toolcrab/toolcrab/releases/tag/{tag}"),
            notes: String::new(),
            published_at: None,
            assets: Vec::new(),
        }
    }

    fn releases(tags: &[&str]) -> Vec<Release> {
        tags.iter().map(|tag| release(tag)).collect()
    }

    fn chosen(current: &str, tags: &[&str], skipped: Option<&str>) -> Option<String> {
        let list = releases(tags);
        let skipped = skipped.map(v);
        choose(&v(current), &list, skipped.as_ref()).map(|r| r.tag.clone())
    }

    const ANSWER: &str = r#"[
      {
        "tag_name": "v0.2.0",
        "draft": false,
        "prerelease": false,
        "html_url": "https://github.com/toolcrab/toolcrab/releases/tag/v0.2.0",
        "body": "Notes",
        "published_at": "2026-11-20T10:00:00Z",
        "id": 7,
        "assets": [
          {"name": "SHA256SUMS", "size": 300, "browser_download_url": "https://x/SHA256SUMS", "id": 1},
          {"name": "Toolcrab-0.2.0-macos-arm64.zip", "size": 12345678901, "browser_download_url": "https://x/z"}
        ]
      },
      {
        "tag_name": "v0.3.0-beta.1", "draft": true, "prerelease": true,
        "html_url": "https://x/draft", "body": null, "published_at": null, "assets": []
      },
      {
        "tag_name": "nightly", "draft": false, "prerelease": true,
        "html_url": "https://x/nightly", "body": "", "published_at": null, "assets": []
      },
      {
        "tag_name": "0.1.0", "draft": false, "prerelease": true,
        "html_url": "https://x/0.1.0", "body": null, "published_at": null, "assets": []
      }
    ]"#;

    #[test]
    fn parses_the_github_answer() {
        let list = parse(ANSWER).unwrap();
        assert_eq!(list.len(), 2, "the draft and the nightly tag are left out");
        let first = &list[0];
        assert_eq!(first.version, v("0.2.0"));
        assert_eq!(first.tag, "v0.2.0");
        assert_eq!(
            first.page_url,
            "https://github.com/toolcrab/toolcrab/releases/tag/v0.2.0"
        );
        assert_eq!(first.notes, "Notes");
        assert_eq!(first.published_at.as_deref(), Some("2026-11-20T10:00:00Z"));
        assert_eq!(
            first.assets[1],
            Asset {
                name: "Toolcrab-0.2.0-macos-arm64.zip".into(),
                size: 12_345_678_901,
                url: "https://x/z".into()
            }
        );
        assert_eq!(first.asset("SHA256SUMS").unwrap().size, 300);
        assert_eq!(first.asset("sha256sums"), None);
        assert_eq!(list[1].tag, "0.1.0");
        assert_eq!(list[1].notes, "", "a null body is empty notes");
    }

    #[test]
    fn empty_list_and_drafts_only() {
        assert_eq!(parse("[]").unwrap(), Vec::new());
        assert_eq!(parse(" [ ] \n").unwrap(), Vec::new());
        let drafts = r#"[{"tag_name": "v1.0.0", "draft": true, "html_url": "u", "body": null,
            "published_at": null, "assets": []}]"#;
        assert_eq!(parse(drafts).unwrap(), Vec::new());
    }

    #[test]
    fn malformed_documents_are_errors() {
        let truncated = &ANSWER[..ANSWER.len() / 2];
        for json in [
            "",
            "   ",
            "null",
            "{}",
            r#"{"message": "API rate limit exceeded"}"#,
            "[",
            truncated,
            "[1]",
            r#"[{"tag_name": "v1.0.0"}]"#,
            r#"[{"tag_name": 1, "draft": false, "html_url": "u", "assets": []}]"#,
            r#"[{"tag_name": "v1.0.0", "draft": "no", "html_url": "u", "assets": []}]"#,
            r#"[{"tag_name": "v1.0.0", "draft": false, "html_url": "u",
                 "assets": [{"name": "a", "size": -1, "browser_download_url": "u"}]}]"#,
            r#"[{"tag_name": "v1.0.0", "draft": false, "html_url": "u", "assets": [{"name": "a"}]}]"#,
        ] {
            assert!(parse(json).is_err(), "must be an error: {json:?}");
        }
    }

    #[test]
    fn missing_body_and_date_fields_are_fine() {
        let json = r#"[{"tag_name": "v1.0.0", "draft": false, "html_url": "u", "assets": []}]"#;
        let list = parse(json).unwrap();
        assert_eq!(list[0].notes, "");
        assert_eq!(list[0].published_at, None);
    }

    #[test]
    fn the_tag_wins_over_the_prerelease_flag() {
        let json = r#"[
          {"tag_name": "v1.1.0", "draft": false, "prerelease": true, "html_url": "a", "assets": []},
          {"tag_name": "v1.2.0-beta.1", "draft": false, "prerelease": false, "html_url": "b", "assets": []}
        ]"#;
        let list = parse(json).unwrap();
        let offered = choose(&v("1.0.0"), &list, None).unwrap();
        assert_eq!(
            offered.tag, "v1.1.0",
            "flagged pre-release but a final tag: offered"
        );
        let offered = choose(&v("1.2.0-alpha"), &list, None).unwrap();
        assert_eq!(offered.tag, "v1.2.0-beta.1");
    }

    #[test]
    fn highest_newer_version_in_any_order() {
        assert_eq!(
            chosen("1.0.0", &["1.0.1", "1.2.0", "1.1.0"], None).as_deref(),
            Some("1.2.0")
        );
        assert_eq!(
            chosen("1.0.0", &["1.2.0", "1.0.1"], None).as_deref(),
            Some("1.2.0")
        );
    }

    #[test]
    fn nothing_newer() {
        assert_eq!(chosen("1.0.0", &[], None), None);
        assert_eq!(chosen("1.0.0", &["1.0.0"], None), None, "same version");
        assert_eq!(
            chosen("1.0.0", &["1.0.0+build.2"], None),
            None,
            "build metadata only"
        );
        assert_eq!(
            chosen("2.0.0", &["1.9.9", "1.0.0"], None),
            None,
            "never a downgrade"
        );
        assert_eq!(
            chosen("1.0.0", &["1.0.0-rc.1"], None),
            None,
            "the pre-release of mine"
        );
    }

    #[test]
    fn a_final_user_is_offered_finals_only() {
        assert_eq!(chosen("1.0.0", &["1.1.0-beta.1"], None), None);
        assert_eq!(
            chosen("1.0.0", &["1.1.0-beta.1", "1.0.1"], None).as_deref(),
            Some("1.0.1")
        );
        assert_eq!(
            chosen("1.0.0", &["2.0.0-rc.1", "1.5.0"], None).as_deref(),
            Some("1.5.0")
        );
    }

    #[test]
    fn a_prerelease_user_is_offered_prereleases_and_finals() {
        let tags = ["0.1.0-beta.2", "0.1.0-beta.11", "0.1.0-beta.1"];
        assert_eq!(
            chosen("0.1.0-beta.1", &tags, None).as_deref(),
            Some("0.1.0-beta.11")
        );
        let tags = ["0.1.0-beta.2", "0.1.0", "0.2.0-beta.1"];
        assert_eq!(
            chosen("0.1.0-beta.1", &tags, None).as_deref(),
            Some("0.2.0-beta.1")
        );
        assert_eq!(
            chosen("0.1.0-beta.1", &["0.1.0"], None).as_deref(),
            Some("0.1.0")
        );
        assert_eq!(chosen("0.1.0-beta.2", &["0.1.0-beta.1"], None), None);
    }

    #[test]
    fn a_skipped_version_is_not_offered_but_a_newer_one_is() {
        assert_eq!(chosen("1.0.0", &["1.1.0"], Some("1.1.0")), None);
        assert_eq!(
            chosen("1.0.0", &["1.1.0", "1.2.0"], Some("1.1.0")).as_deref(),
            Some("1.2.0")
        );
        assert_eq!(
            chosen("1.0.0", &["1.1.0", "1.2.0"], Some("1.2.0")),
            None,
            "nor an older one"
        );
        assert_eq!(
            chosen("1.0.0", &["1.1.0"], Some("1.1.0+x")),
            None,
            "build metadata ignored"
        );
    }

    #[test]
    fn an_old_skipped_version_changes_nothing() {
        assert_eq!(
            chosen("1.5.0", &["1.6.0"], Some("1.2.0")).as_deref(),
            Some("1.6.0")
        );
        assert_eq!(
            chosen("1.5.0", &["1.6.0"], Some("1.5.0")).as_deref(),
            Some("1.6.0")
        );
    }

    #[test]
    fn a_skipped_prerelease_still_lets_the_final_through() {
        let tags = ["0.2.0-beta.1", "0.2.0"];
        assert_eq!(
            chosen("0.1.0-beta.1", &tags, Some("0.2.0-beta.1")).as_deref(),
            Some("0.2.0")
        );
    }
}
