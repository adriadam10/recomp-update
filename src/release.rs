//! What GitHub says of a repository's releases.

use crate::{Error, Result, net};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The longest wait GitHub's answer can ask for, in seconds: a wrong date must not stop the updates for good.
const LONGEST_WAIT: u64 = 24 * 60 * 60;

/// Where the releases are, and which of their files is this program's.
#[derive(Clone, Debug)]
pub struct Source {
    /// `owner/name` on GitHub.
    pub repo: String,
    /// How the name of this system's package ends: `-linux-x86_64.AppImage`.
    pub package: String,
    /// A folder that remembers until when GitHub wants no more questions, for runs of the program that follow one another.
    pub cache: Option<PathBuf>,
}

/// A release's package for this system.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// As it is on GitHub: `v1.2.0`.
    pub tag: String,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
    /// The list of the package's files, if the release has one: with it only what changed is downloaded.
    pub files: Option<Listed>,
}

/// The file `NAME.files` of a release, for its package `NAME`.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub url: String,
    pub sha256: String,
}

impl Source {
    /// The latest release that is neither a draft nor a beta.
    pub fn latest(&self) -> Result<Release> {
        parse(&self.ask("releases/latest")?, &self.package)
    }

    /// The newest releases with their notes, as text. For each, `release<TAB>tag<TAB>YYYY-MM-DD<TAB>0|1` (1: a beta) and then its
    /// notes, each line after a `|`: something a program without a JSON reader reads with few lines.
    pub fn notes(&self, how_many: u32) -> Result<String> {
        notes(&self.ask(&format!("releases?per_page={how_many}"))?)
    }

    fn ask(&self, what: &str) -> Result<Value> {
        // For tests: another server, which gets neither the player's token nor GitHub's waits.
        if let Ok(api) = std::env::var("RECOMP_UPDATE_API") {
            return read(net::ask(&format!("{api}/{what}"), None)?).map_err(|(e, _)| e);
        }
        // (One that cannot be a token is no reason to have no updates.)
        let real = |token: &String| !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || "._~+/=-".contains(c));
        let token = std::env::var("RECOMP_UPDATE_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(real);
        // (A player who adds a token has a quota of their own.)
        let name = if token.is_some() { "github-retry-auth" } else { "github-retry" };
        let file = self.cache.as_ref().map(|folder| folder.join(name));
        let until = file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok()?.trim().parse::<u64>().ok());
        if let Some(until) = until.filter(|until| (now()..=now() + LONGEST_WAIT).contains(until)) {
            return Err(limited(until));
        }
        let answer = net::ask(&format!("https://api.github.com/repos/{}/{what}", self.repo), token.as_deref())?;
        read(answer).map_err(|(e, until)| {
            if let (Some(file), Some(until)) = (file, until) {
                let _ = std::fs::create_dir_all(file.parent().unwrap_or(&file));
                let _ = std::fs::write(file, until.to_string());
            }
            e
        })
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

fn limited(until: u64) -> Error {
    format!(
        "GitHub answers no more questions from this network for {} minutes",
        until.saturating_sub(now()).div_ceil(60)
    )
    .into()
}

/// The answer's JSON; or what went wrong and, if GitHub wants no more questions, until when.
fn read(answer: net::Answer) -> std::result::Result<Value, (Error, Option<u64>)> {
    if answer.status == 200 {
        return serde_json::from_str(&answer.text).map_err(|e| (e.into(), None));
    }
    match wait(&answer, now()) {
        Some(until) => Err((limited(until), Some(until))),
        None if answer.status == 401 => Err(("GitHub does not accept the token".into(), None)),
        None => Err((format!("GitHub answers {}", answer.status).into(), None)),
    }
}

/// Until when GitHub wants no more questions. (It says so with a 403, which can also be a matter of permissions, or a 429.)
fn wait(answer: &net::Answer, now: u64) -> Option<u64> {
    let number = |name: &str| answer.headers.get(name).and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    let (retry, spent) = (number("retry-after"), number("x-ratelimit-remaining") == Some(0));
    let said = retry.is_some() || spent || answer.text.to_lowercase().contains("rate limit");
    if answer.status != 429 && !(answer.status == 403 && said) {
        return None;
    }
    let until = retry
        .map(|seconds| now.saturating_add(seconds))
        .or(number("x-ratelimit-reset").filter(|_| spent));
    // GitHub asks for a minute at least when it does not say how long.
    Some(
        until
            .filter(|until| (now + 1..=now + LONGEST_WAIT).contains(until))
            .unwrap_or(now + 60),
    )
}

fn parse(release: &Value, package: &str) -> Result<Release> {
    let tag = release["tag_name"]
        .as_str()
        .filter(|tag| !tag.contains(char::is_whitespace))
        .ok_or("the release has no tag")?
        .to_string();
    if release["draft"] == true || release["prerelease"] == true {
        return Err(format!("{tag} is not a published release").into());
    }
    let assets = release["assets"].as_array().ok_or("the release has no files")?;
    let asset = assets
        .iter()
        .find(|a| a["name"].as_str().is_some_and(|name| name.ends_with(package)));
    let asset = asset.ok_or_else(|| format!("{tag} has no package for this system"))?;
    let digest = |asset: &Value| Some(asset["digest"].as_str()?.strip_prefix("sha256:")?.to_string());
    let sha256 = digest(asset).ok_or("the package has no SHA-256")?;
    let url = asset["browser_download_url"].as_str().ok_or("the package has no address")?;
    let name = format!("{}.files", asset["name"].as_str().unwrap_or(""));
    let files = assets.iter().find(|a| a["name"] == name.as_str()).and_then(|list| {
        Some(Listed {
            url: list["browser_download_url"].as_str()?.into(),
            sha256: digest(list)?,
        })
    });
    Ok(Release {
        tag,
        url: url.into(),
        sha256,
        bytes: asset["size"].as_u64().unwrap_or(0),
        files,
    })
}

fn notes(releases: &Value) -> Result<String> {
    let mut out = String::new();
    for release in releases.as_array().ok_or("that is not a list of releases")? {
        let Some(tag) = release["tag_name"].as_str().filter(|_| release["draft"] != true) else {
            continue;
        };
        let tag: String = tag.split_whitespace().collect();
        let date = release["published_at"].as_str().or(release["created_at"].as_str()).unwrap_or("");
        let beta = u8::from(release["prerelease"] == true);
        out += &format!("release\t{tag}\t{}\t{beta}\n", date.get(..10).unwrap_or(""));
        let body = release["body"].as_str().unwrap_or("").replace("\r\n", "\n").replace('\r', "\n");
        let body = body.trim_matches('\n');
        if !body.trim().is_empty() {
            body.split('\n').for_each(|line| out += &format!("|{line}\n"));
        }
    }
    Ok(out)
}

/// `1.2.3` of a tag, or of a build between two releases (`v1.2.3-4-gabcdef`); none if it is no version.
fn numbers(version: &str) -> Option<Vec<u32>> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut numbers = version
        .split('-')
        .next()?
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<Vec<u32>>>()?;
    numbers.resize(numbers.len().max(3), 0);
    Some(numbers)
}

/// Whether the version `new` comes after `old`.
pub fn newer(new: &str, old: &str) -> bool {
    matches!((numbers(new), numbers(old)), (Some(new), Some(old)) if new > old)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_later_version_is_news() {
        assert!(newer("v0.2.0", "0.1.9") && newer("0.10.0", "0.9.0") && newer("1.0.1", "1.0"));
        assert!(!newer("0.1.0", "0.1.0") && !newer("v0.1.0", "0.2.0") && !newer("beta", "0.1.0") && !newer("1.0.0", "dev"));
        assert!(!newer("1.0.0", "1.0"), "the same one, written shorter");
        assert!(newer("0.1.3", "0.1.2-12-g1c15097") && !newer("0.1.2", "0.1.2-12-g1c15097"));
    }

    fn release() -> Value {
        json!({"tag_name": "v0.2.0", "assets": [
            {"name": "a-0.2.0-windows-x86_64.zip", "browser_download_url": "https://a/w", "digest": "sha256:aa", "size": 5},
            {"name": "a-0.2.0-linux-x86_64.AppImage", "browser_download_url": "https://a/l", "digest": "sha256:bb", "size": 6},
            {"name": "a-0.2.0-old.zip", "browser_download_url": "https://a/o", "size": 7}]})
    }

    #[test]
    fn the_package_of_this_system_is_chosen() {
        let found = parse(&release(), "-linux-x86_64.AppImage").unwrap();
        assert_eq!(
            found,
            Release {
                tag: "v0.2.0".into(),
                url: "https://a/l".into(),
                sha256: "bb".into(),
                bytes: 6,
                files: None
            }
        );
        let mut listed = release();
        listed["assets"].as_array_mut().unwrap().push(
            json!({"name": "a-0.2.0-windows-x86_64.zip.files", "browser_download_url": "https://a/f", "digest": "sha256:cc", "size": 1}),
        );
        let found = parse(&listed, "-windows-x86_64.zip").unwrap();
        assert_eq!((found.url.as_str(), found.files.unwrap().sha256.as_str()), ("https://a/w", "cc"));
        assert_eq!(parse(&listed, ".AppImage").unwrap().files, None, "another package's");
        assert!(parse(&release(), "-macos.zip").is_err());
        assert!(parse(&release(), "-old.zip").is_err(), "nothing without a SHA-256");
        assert!(parse(&json!({"message": "Not Found"}), ".zip").is_err());
        let mut beta = release();
        beta["prerelease"] = true.into();
        assert!(parse(&beta, ".zip").is_err());
    }

    #[test]
    fn a_wait_is_told_from_a_refusal() {
        let answer = |status, headers: &[(&'static str, &str)], text: &str| {
            let headers = headers
                .iter()
                .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()))
                .collect();
            net::Answer {
                status,
                headers,
                text: text.into(),
            }
        };
        assert_eq!(wait(&answer(403, &[], "Forbidden"), 1000), None);
        assert_eq!(wait(&answer(404, &[("retry-after", "5")], ""), 1000), None);
        assert_eq!(wait(&answer(429, &[("retry-after", "5")], ""), 1000), Some(1005));
        assert_eq!(
            wait(
                &answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "2000")], ""),
                1000
            ),
            Some(2000)
        );
        assert_eq!(
            wait(
                &answer(403, &[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "99999999")], ""),
                1000
            ),
            Some(1060)
        );
        assert_eq!(
            wait(&answer(403, &[], "You have exceeded a secondary rate limit"), 1000),
            Some(1060)
        );
    }

    #[test]
    fn the_notes_are_lines() {
        let list = json!([
            {"tag_name": "v2", "published_at": "2026-12-01T10:00:00Z", "prerelease": true, "body": "\r\nOne\r\n\r\nTwo\n"},
            {"tag_name": "v1.5", "draft": true, "body": "not yet"},
            {"tag_name": "v1", "created_at": "2026-11-01T10:00:00Z", "body": null}]);
        assert_eq!(
            notes(&list).unwrap(),
            "release\tv2\t2026-12-01\t1\n|One\n|\n|Two\nrelease\tv1\t2026-11-01\t0\n"
        );
        assert!(notes(&json!({"message": "Not Found"})).is_err());
    }
}
