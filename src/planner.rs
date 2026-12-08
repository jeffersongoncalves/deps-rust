//! Detect composer.json/package.json/lockfiles and plan the install/build
//! steps, in order. Only reads files (and asks git about worktrees).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Every step key `config:skip` accepts.
pub const STEP_KEYS: &[&str] = &[
    "composer.install",
    "composer.post-update-cmd",
    "npm.install",
    "npm.build",
    "pnpm.install",
    "pnpm.build",
    "yarn.install",
    "yarn.build",
    "bun.install",
    "bun.build",
    "go.download",
    "cargo.fetch",
    "env.copy",
];

pub const MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];

/// Extensions that never exist on Windows PHP builds (required by e.g. laravel/horizon).
const UNIX_ONLY_EXTENSIONS: &[&str] = &["ext-pcntl", "ext-posix"];

#[derive(Debug, PartialEq)]
pub struct Step {
    pub label: String,
    pub command: String,
    pub key: Option<&'static str>,
    /// The main worktree's `.env` for the `env.copy` step.
    pub source: Option<String>,
}

impl Step {
    fn new(
        label: impl Into<String>,
        command: impl Into<String>,
        key: Option<&'static str>,
    ) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
            key,
            source: None,
        }
    }
}

fn is_file(cwd: &str, name: &str) -> bool {
    Path::new(cwd).join(name).is_file()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// PHP `isset($json['scripts'][$name])`.
fn has_script(path: &Path, name: &str) -> bool {
    read_json(path)
        .as_ref()
        .and_then(|j| j.get("scripts")?.as_object()?.get(name))
        .is_some_and(|v| !v.is_null())
}

/// Plan the ordered steps for `cwd`. `skip` holds step keys to leave out,
/// `extra_run` commands appended at the end, `manager` is used only when
/// package.json has no lockfile from any manager.
pub fn plan(
    cwd: &str,
    skip: &[String],
    extra_run: &[String],
    manager: Option<&str>,
    windows: bool,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let skipped = |key: &str| skip.iter().any(|s| s == key);
    let push = |steps: &mut Vec<Step>, key: &'static str, label: String, command: String| {
        if !skipped(key) {
            steps.push(Step::new(label, command, Some(key)));
        }
    };

    if let Some(step) = env_copy_step(cwd)
        && !skipped("env.copy")
    {
        steps.push(step);
    }

    if is_file(cwd, "composer.json") {
        let mut install = String::from("composer install");
        for ext in missing_unix_extensions(cwd, windows) {
            install.push_str(&format!(" --ignore-platform-req={ext}"));
        }
        push(
            &mut steps,
            "composer.install",
            "composer install".into(),
            install,
        );
        if has_script(&Path::new(cwd).join("composer.json"), "post-update-cmd") {
            let c = "composer run post-update-cmd".to_string();
            push(&mut steps, "composer.post-update-cmd", c.clone(), c);
        }
    }

    let has_package_json = is_file(cwd, "package.json");
    let has_build = has_package_json && has_script(&Path::new(cwd).join("package.json"), "build");

    let mut detected: Vec<&str> = [
        ("npm", is_file(cwd, "package-lock.json")),
        ("pnpm", is_file(cwd, "pnpm-lock.yaml")),
        ("yarn", is_file(cwd, "yarn.lock")),
        ("bun", is_file(cwd, "bun.lockb") || is_file(cwd, "bun.lock")),
    ]
    .into_iter()
    .filter_map(|(m, found)| found.then_some(m))
    .collect();
    if detected.is_empty()
        && has_package_json
        && let Some(m) = manager
    {
        detected.push(m);
    }

    for m in detected {
        let (install_key, build_key) = match m {
            "npm" => ("npm.install", "npm.build"),
            "pnpm" => ("pnpm.install", "pnpm.build"),
            "yarn" => ("yarn.install", "yarn.build"),
            _ => ("bun.install", "bun.build"),
        };
        let c = format!("{m} install");
        push(&mut steps, install_key, c.clone(), c);
        if has_build {
            let c = format!("{m} run build");
            push(&mut steps, build_key, c.clone(), c);
        }
    }

    // Go and Rust: fetch what go.sum / Cargo.lock pin, like `composer install`.
    if is_file(cwd, "go.mod") {
        let c = "go mod download".to_string();
        push(&mut steps, "go.download", c.clone(), c);
    }
    if is_file(cwd, "Cargo.toml") {
        let c = if is_file(cwd, "Cargo.lock") {
            "cargo fetch --locked"
        } else {
            "cargo fetch"
        };
        push(&mut steps, "cargo.fetch", "cargo fetch".into(), c.into());
    }

    for command in extra_run {
        steps.push(Step::new(format!("run: {command}"), command.clone(), None));
    }
    steps
}

/// When `cwd` is a linked git worktree and the main worktree has a .env,
/// the step that copies it in before the install commands.
fn env_copy_step(cwd: &str) -> Option<Step> {
    let main = main_worktree_path(cwd)?;
    let source = format!("{main}/.env");
    if !Path::new(&source).is_file() {
        return None;
    }
    Some(Step {
        label: format!("copy .env from main worktree ({main})"),
        command: format!("copy {source} -> {cwd}/.env"),
        key: Some("env.copy"),
        source: Some(source),
    })
}

/// PHP `realpath()`: canonical path without Windows' `\\?\` prefix.
pub fn realpath(path: &Path) -> Option<String> {
    let p = std::fs::canonicalize(path).ok()?.display().to_string();
    Some(match p.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => p,
    })
}

fn main_worktree_path(cwd: &str) -> Option<String> {
    let git_dir = git(cwd, &["rev-parse", "--git-dir"])?;
    let common_dir = git(cwd, &["rev-parse", "--git-common-dir"])?;
    let real = |d: &str| realpath(&Path::new(cwd).join(d)).or_else(|| realpath(Path::new(d)));
    let git_dir = real(&git_dir)?;
    let common_dir = real(&common_dir)?;
    if git_dir == common_dir {
        return None;
    }
    Some(PathBuf::from(common_dir).parent()?.display().to_string())
}

fn git(cwd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// On Windows, the Unix-only extensions some locked package requires that
/// composer.json doesn't already fake via config.platform.
fn missing_unix_extensions(cwd: &str, windows: bool) -> Vec<&'static str> {
    if !windows {
        return Vec::new();
    }
    let Some(lock) = read_json(&Path::new(cwd).join("composer.lock")) else {
        return Vec::new();
    };
    let json = read_json(&Path::new(cwd).join("composer.json"));
    let keys = |v: Option<&Value>| -> Vec<String> {
        v.and_then(Value::as_object)
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    };
    let required: Vec<String> = ["packages", "packages-dev"]
        .iter()
        .filter_map(|k| lock.get(k)?.as_array())
        .flatten()
        .flat_map(|p| keys(p.get("require")))
        .collect();
    let platform = keys(json.as_ref().and_then(|j| j.get("config")?.get("platform")));
    UNIX_ONLY_EXTENSIONS
        .iter()
        .copied()
        .filter(|e| required.iter().any(|r| r == e) && !platform.iter().any(|p| p == e))
        .collect()
}

/// Copy the main worktree's .env into `dest_dir/.env`, rewriting APP_URL's
/// host to the worktree folder name (keep scheme/port/path, replace only the
/// subdomain, keep the TLD after the first dot; `http://<folder>.test` when
/// APP_URL can't be parsed).
pub fn apply_env_copy(source: &str, dest_dir: &str) -> bool {
    let Ok(bytes) = std::fs::read(source) else {
        return false;
    };
    // PHP file(FILE_IGNORE_NEW_LINES): split on \n, drop a \r before it.
    let mut lines: Vec<&[u8]> = bytes
        .split(|b| *b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .collect();
    if bytes.ends_with(b"\n") {
        lines.pop();
    }
    let folder = dest_dir
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    let current = lines
        .iter()
        .find_map(|l| l.strip_prefix(b"APP_URL="))
        .map(|v| {
            String::from_utf8_lossy(v)
                .trim_matches([' ', '"', '\''])
                .to_string()
        });
    let new_url = match current {
        Some(url) => replace_url_host(&url, folder),
        None => format!("http://{folder}.test"),
    }
    .to_ascii_lowercase();
    let new_line = format!("APP_URL={new_url}").into_bytes();
    let updated: Vec<&[u8]> = lines
        .iter()
        .map(|l| {
            if l.starts_with(b"APP_URL=") {
                &new_line[..]
            } else {
                *l
            }
        })
        .collect();
    std::fs::write(Path::new(dest_dir).join(".env"), updated.join(&b'\n')).is_ok()
}

/// PHP's parse_url-based host swap for `scheme://[user@]host[:port][/path]`.
fn replace_url_host(url: &str, new_host: &str) -> String {
    let fallback = format!("http://{new_host}.test");
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) if !s.is_empty() => (s, r),
        _ => match url.strip_prefix("//") {
            Some(r) => ("http", r),
            None => return fallback,
        },
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p).filter(|p| !p.is_empty())),
        None => (authority, None),
    };
    if host.is_empty() {
        return fallback;
    }
    let tail = &rest[end..];
    let path = &tail[..tail.find(['?', '#']).unwrap_or(tail.len())];
    let hostname = match host.find('.') {
        Some(dot) => format!("{new_host}{}", &host[dot..]),
        None => new_host.to_string(),
    };
    let port = port.map(|p| format!(":{p}")).unwrap_or_default();
    format!("{scheme}://{hostname}{port}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "deps-rust-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        realpath(&dir).unwrap()
    }

    fn put(dir: &str, name: &str, body: &str) {
        std::fs::write(Path::new(dir).join(name), body).unwrap();
    }

    fn commands(dir: &str) -> Vec<String> {
        plan(dir, &[], &[], None, false)
            .into_iter()
            .map(|s| s.command)
            .collect()
    }

    const BUILD: &str = r#"{"scripts":{"build":"vite build"}}"#;
    const POST_UPDATE: &str = r#"{"scripts":{"post-update-cmd":"SomeClass::postUpdate"}}"#;

    #[test]
    fn empty_directory_has_no_steps() {
        assert!(commands(&tmp("empty")).is_empty());
    }

    #[test]
    fn composer_install_and_post_update() {
        let d = tmp("composer");
        put(&d, "composer.json", "{}");
        assert_eq!(commands(&d), ["composer install"]);
        put(&d, "composer.json", POST_UPDATE);
        assert_eq!(
            commands(&d),
            ["composer install", "composer run post-update-cmd"]
        );
    }

    #[test]
    fn ignores_unix_only_extensions_on_windows() {
        let d = tmp("ext");
        put(
            &d,
            "composer.json",
            r#"{"config":{"platform":{"ext-posix":"8.4"}}}"#,
        );
        put(
            &d,
            "composer.lock",
            r#"{"packages":[{"name":"laravel/horizon","require":{"php":"^8.0","ext-pcntl":"*","ext-posix":"*"}}]}"#,
        );
        assert_eq!(
            plan(&d, &[], &[], None, true)[0].command,
            "composer install --ignore-platform-req=ext-pcntl"
        );
        assert_eq!(
            plan(&d, &[], &[], None, false)[0].command,
            "composer install"
        );
    }

    #[test]
    fn js_managers_by_lockfile() {
        let d = tmp("npm");
        put(&d, "package.json", "{}");
        put(&d, "package-lock.json", "{}");
        assert_eq!(commands(&d), ["npm install"]);

        let d = tmp("pnpm-only");
        put(&d, "pnpm-lock.yaml", "lockfileVersion: 6");
        assert_eq!(commands(&d), ["pnpm install"]);

        for (lock, m) in [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("bun.lock", "bun"),
            ("bun.lockb", "bun"),
        ] {
            let d = tmp(m);
            put(&d, "package.json", BUILD);
            put(&d, lock, "x");
            assert_eq!(
                commands(&d),
                [format!("{m} install"), format!("{m} run build")]
            );
        }
    }

    #[test]
    fn no_lockfile_needs_a_manager() {
        let d = tmp("nolock");
        put(&d, "package.json", BUILD);
        assert!(commands(&d).is_empty());
        let steps: Vec<String> = plan(&d, &[], &[], Some("npm"), false)
            .into_iter()
            .map(|s| s.command)
            .collect();
        assert_eq!(steps, ["npm install", "npm run build"]);
    }

    #[test]
    fn combines_composer_npm_and_pnpm_in_order() {
        let d = tmp("all");
        put(&d, "composer.json", POST_UPDATE);
        put(&d, "package.json", BUILD);
        put(&d, "package-lock.json", "{}");
        put(&d, "pnpm-lock.yaml", "lockfileVersion: 6");
        assert_eq!(
            commands(&d),
            [
                "composer install",
                "composer run post-update-cmd",
                "npm install",
                "npm run build",
                "pnpm install",
                "pnpm run build",
            ]
        );
    }

    #[test]
    fn go_and_rust_projects() {
        let d = tmp("go");
        put(&d, "go.mod", "module example.com/x\n");
        assert_eq!(commands(&d), ["go mod download"]);

        let d = tmp("cargo");
        put(&d, "Cargo.toml", "[package]\nname = \"x\"\n");
        assert_eq!(commands(&d), ["cargo fetch"]);
        put(&d, "Cargo.lock", "version = 4\n");
        assert_eq!(commands(&d), ["cargo fetch --locked"]);
        assert!(plan(&d, &["cargo.fetch".into()], &[], None, false).is_empty());

        let d = tmp("mixed");
        put(&d, "composer.json", "{}");
        put(&d, "go.mod", "module x\n");
        put(&d, "Cargo.toml", "");
        assert_eq!(
            commands(&d),
            ["composer install", "go mod download", "cargo fetch"]
        );
    }

    #[test]
    fn skip_list_and_extra_run() {
        let d = tmp("skip");
        put(&d, "composer.json", POST_UPDATE);
        let steps = plan(&d, &["composer.post-update-cmd".into()], &[], None, false);
        assert_eq!(steps.len(), 1);
        let steps = plan(&d, &[], &["php artisan key:generate".into()], None, false);
        assert_eq!(steps[2].command, "php artisan key:generate");
        assert_eq!(steps[2].label, "run: php artisan key:generate");
        assert_eq!(steps[2].key, None);
    }

    #[test]
    fn env_copy_step_in_a_linked_worktree() {
        let main = tmp("wt-main");
        let linked = format!("{main}-linked");
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&main)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        put(&main, ".env", "APP_KEY=secret");
        put(&main, "composer.json", "{}");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        git(&["worktree", "add", "-q", &linked, "-b", "feature"]);
        put(&linked, "composer.json", "{}");

        let steps = plan(&linked, &[], &[], None, false);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].key, Some("env.copy"));
        assert_eq!(
            realpath(Path::new(steps[0].source.as_ref().unwrap())),
            realpath(&Path::new(&main).join(".env"))
        );
        assert_eq!(steps[1].command, "composer install");
        // Skippable like any other step.
        assert_eq!(
            plan(&linked, &["env.copy".into()], &[], None, false).len(),
            1
        );
        // Not added in the main worktree itself.
        assert_eq!(commands(&main), ["composer install"]);

        git(&["worktree", "remove", &linked, "--force"]);
        let _ = std::fs::remove_dir_all(&main);
    }

    #[test]
    fn rewrites_app_url_when_copying_env() {
        let main = tmp("env-main");
        let wt = tmp("My-Feature");
        let folder = Path::new(&wt).file_name().unwrap().to_str().unwrap();
        put(
            &main,
            ".env",
            "APP_NAME=App\r\nAPP_URL=\"http://myapp.test:8080/api?x=1\"\nDB_DATABASE=app\n",
        );
        assert!(apply_env_copy(&format!("{main}/.env"), &wt));
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt).join(".env")).unwrap(),
            format!(
                "APP_NAME=App\nAPP_URL=http://{}.test:8080/api\nDB_DATABASE=app",
                folder.to_lowercase()
            )
        );

        put(&main, ".env", "DB_DATABASE=app\n");
        assert!(apply_env_copy(&format!("{main}/.env"), &wt));
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt).join(".env")).unwrap(),
            "DB_DATABASE=app"
        );
        assert!(!apply_env_copy(&format!("{main}/missing"), &wt));
    }

    #[test]
    fn replaces_url_hosts_like_parse_url() {
        assert_eq!(
            replace_url_host("https://app.example.com/x", "wt"),
            "https://wt.example.com/x"
        );
        assert_eq!(
            replace_url_host("http://localhost:8000", "wt"),
            "http://wt:8000"
        );
        assert_eq!(replace_url_host("not a url", "wt"), "http://wt.test");
    }
}
