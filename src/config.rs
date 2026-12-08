//! Skip/run config, in the same files the PHP version used:
//! global `~/.deps-cli/config.json`, per-repo
//! `${XDG_CONFIG_HOME:-~/.config}/deps-cli/<slug>.json`. A repo that defines
//! `skip` or `run` replaces the global value for that key (no merging).

use serde_json::{Map, Value};
use std::path::Path;
use std::process::Command;

const APP: &str = "deps-cli";
const SEP: char = std::path::MAIN_SEPARATOR;

/// HOME, USERPROFILE, HOMEDRIVE+HOMEPATH, then the current directory.
fn home() -> String {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    var("HOME")
        .or_else(|| var("USERPROFILE"))
        .or_else(|| Some(var("HOMEDRIVE")? + &var("HOMEPATH")?))
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|d| d.display().to_string())
        })
        .unwrap_or_else(|| ".".into())
        .trim_end_matches(['/', '\\'])
        .to_string()
}

/// Lowercase, runs of anything outside `[a-z0-9._-]` become `-`, trim `-`.
pub fn sanitize(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in value.to_ascii_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// `owner-repo` from a git remote URL (SSH, scp-like or HTTP(S)).
pub fn remote_slug(url: &str) -> Option<String> {
    let url = url.trim();
    let scp = regex_lite::Regex::new(r"^(?:ssh://)?[^@/]+@([^/:]+):([^/]+)/(.+?)(?:\.git)?/?$")
        .expect("valid regex");
    let http = regex_lite::Regex::new(
        r"^(?:ssh|https?)://(?:[^@/]+@)?([^/:]+)(?::\d+)?/([^/]+)/(.+?)(?:\.git)?/?$",
    )
    .expect("valid regex");
    let caps = scp.captures(url).or_else(|| http.captures(url))?;
    let slug = format!("{}-{}", sanitize(&caps[2]), sanitize(&caps[3]));
    (!slug.trim_matches('-').is_empty()).then_some(slug)
}

/// Stable slug for the directory: the origin remote's `owner-repo`, else the
/// directory name plus the first 6 hex chars of sha1(path).
pub fn repo_slug(cwd: &str) -> String {
    let url = Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|u| !u.is_empty());
    if let Some(slug) = url.as_deref().and_then(remote_slug) {
        return slug;
    }
    let name = cwd
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let base = sanitize(name);
    let hash = sha1_smol::Sha1::from(cwd).digest().to_string();
    format!(
        "{}-{}",
        if base.is_empty() { "repo" } else { &base },
        &hash[..6]
    )
}

pub fn global_path() -> String {
    format!("{}{SEP}.{APP}{SEP}config.json", home())
}

pub fn repo_path(cwd: &str) -> String {
    let base = match std::env::var("XDG_CONFIG_HOME") {
        Ok(x) if !x.is_empty() => x.trim_end_matches(['/', '\\']).to_string(),
        _ => format!("{}{SEP}.config", home()),
    };
    let slug = sanitize(&repo_slug(cwd));
    let slug = if slug.is_empty() {
        "default".into()
    } else {
        slug
    };
    format!("{base}{SEP}{APP}{SEP}{slug}.json")
}

/// One JSON config file.
pub struct Store(pub String);

impl Store {
    pub fn global() -> Self {
        Self(global_path())
    }

    pub fn repo(cwd: &str) -> Self {
        Self(repo_path(cwd))
    }

    pub fn of(cwd: &str, global: bool) -> Self {
        if global {
            Self::global()
        } else {
            Self::repo(cwd)
        }
    }

    fn all(&self) -> Map<String, Value> {
        std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| match v {
                Value::Object(o) => Some(o),
                _ => None,
            })
            .unwrap_or_default()
    }

    pub fn has(&self, key: &str) -> bool {
        self.all().contains_key(key)
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        clean_list(self.all().get(key))
    }

    /// Write `key` and persist as PHP's pretty JSON (4 spaces) + newline.
    pub fn set(&self, key: &str, values: &[String]) -> std::io::Result<()> {
        let mut config = self.all();
        config.insert(
            key.into(),
            Value::Array(values.iter().cloned().map(Value::String).collect()),
        );
        let path = Path::new(&self.0);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut json = pretty(&config);
        json.push_str(if cfg!(windows) { "\r\n" } else { "\n" });
        std::fs::write(path, json)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    /// Add `value` to the list; false when it is already there.
    pub fn add(&self, key: &str, value: &str) -> std::io::Result<bool> {
        let mut list = self.list(key);
        if list.iter().any(|v| v == value) {
            return Ok(false);
        }
        list.push(value.into());
        self.set(key, &list).map(|_| true)
    }

    /// Remove `value` from the list; false when it was not there.
    pub fn remove(&self, key: &str, value: &str) -> std::io::Result<bool> {
        let list = self.list(key);
        let filtered: Vec<String> = list.iter().filter(|v| *v != value).cloned().collect();
        if filtered.len() == list.len() {
            return Ok(false);
        }
        self.set(key, &filtered).map(|_| true)
    }
}

/// The repo's own list when it defines `key`, otherwise the global one.
pub fn resolve(cwd: &str, key: &str) -> Vec<String> {
    let repo = Store::repo(cwd);
    if repo.has(key) {
        repo.list(key)
    } else {
        Store::global().list(key)
    }
}

fn pretty(config: &Map<String, Value>) -> String {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    serde::Serialize::serialize(config, &mut ser).expect("JSON map serializes");
    String::from_utf8(buf).expect("JSON is UTF-8")
}

/// PHP's cleanList: values cast to string, trimmed, empties dropped, unique.
fn clean_list(values: Option<&Value>) -> Vec<String> {
    let items: Vec<&Value> = match values {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Object(o)) => o.values().collect(),
        _ => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for v in items {
        let s = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(true) => "1".into(),
            Value::Bool(false) | Value::Null => String::new(),
            Value::Array(_) | Value::Object(_) => "Array".into(),
        };
        let s = s
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
            .to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_remote_slugs() {
        for url in [
            "git@github.com:Owner/Repo.git",
            "ssh://git@github.com/owner/repo.git",
            "https://github.com/owner/repo.git",
            "https://user@github.com/owner/repo/",
            "http://example.com/owner/repo",
        ] {
            assert_eq!(remote_slug(url).as_deref(), Some("owner-repo"), "{url}");
        }
        // Same as the PHP parser: the scp-like pattern wins, the port becomes the owner.
        assert_eq!(
            remote_slug("ssh://git@github.com:22/owner/repo").as_deref(),
            Some("22-owner-repo")
        );
        assert_eq!(
            remote_slug("https://gitlab.com/group/sub/My Repo.git").as_deref(),
            Some("group-sub-my-repo")
        );
        assert_eq!(remote_slug("/local/path"), None);
    }

    #[test]
    fn sanitizes_like_php() {
        assert_eq!(sanitize("  My Project!! "), "my-project");
        assert_eq!(sanitize("a.b_c-d"), "a.b_c-d");
        assert_eq!(sanitize("a-!b"), "a--b");
        assert_eq!(sanitize("çãõ"), "");
    }

    #[test]
    fn cleans_lists_like_php() {
        let v = json!([" npm.build ", "", "npm.build", 1, true, false, null]);
        assert_eq!(clean_list(Some(&v)), vec!["npm.build", "1"]);
        assert!(clean_list(Some(&json!("x"))).is_empty());
        assert!(clean_list(None).is_empty());
    }

    #[test]
    fn hashes_the_path_for_dirs_without_a_remote() {
        let dir = std::env::temp_dir().join(format!("deps-rust-slug-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.display().to_string();
        let slug = repo_slug(&path);
        let expected = sha1_smol::Sha1::from(&path).digest().to_string();
        assert_eq!(
            slug,
            format!("deps-rust-slug-{}-{}", std::process::id(), &expected[..6])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
