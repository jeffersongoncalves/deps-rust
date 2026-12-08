use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Run {
    code: i32,
    stdout: String,
}

/// A fresh directory per call (a counter: macOS clocks are too coarse for parallel tests).
fn tmp() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "deps-rust-test-{}-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::create_dir_all(dir.join("xdg")).unwrap();
    std::fs::create_dir_all(dir.join("repo")).unwrap();
    dir
}

fn deps(root: &Path, args: &[&str]) -> Run {
    let out = Command::new(env!("CARGO_BIN_EXE_deps-rust"))
        .args(args)
        .current_dir(root.join("repo"))
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("NO_COLOR", "1")
        .env("COLUMNS", "80")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    Run {
        code: out.status.code().unwrap(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
    }
}

fn repo(root: &Path) -> String {
    root.join("repo").display().to_string()
}

fn put(root: &Path, name: &str, body: &str) {
    std::fs::write(root.join("repo").join(name), body).unwrap();
}

#[test]
fn nothing_to_do_in_an_empty_directory() {
    let root = tmp();
    for args in [&["install"][..], &[], &["--dry-run"]] {
        let run = deps(&root, args);
        assert_eq!(run.code, 0);
        assert!(
            run.stdout.contains(
                "  INFO  Nothing to do — no composer.json, package.json, JS lockfile, go.mod, or Cargo.toml found."
            ),
            "{}",
            run.stdout
        );
    }
}

#[test]
fn dry_run_lists_the_detected_steps() {
    let root = tmp();
    put(
        &root,
        "composer.json",
        r#"{"scripts":{"post-update-cmd":"SomeClass::postUpdate"}}"#,
    );
    put(
        &root,
        "package.json",
        r#"{"scripts":{"build":"vite build"}}"#,
    );
    put(&root, "pnpm-lock.yaml", "lockfileVersion: 6");

    let run = deps(&root, &["install", &repo(&root), "--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert!(run.stdout.contains("  INFO  Directory: "), "{}", run.stdout);
    assert!(run.stdout.contains("  - composer install\n"));
    assert!(run.stdout.contains("  - composer run post-update-cmd\n"));
    assert!(
        run.stdout
            .contains("  - pnpm install\n  - pnpm run build\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn dry_run_go_and_rust_projects() {
    let root = tmp();
    put(&root, "go.mod", "module example.com/x\n");
    put(&root, "Cargo.toml", "[package]\nname = \"x\"\n");
    put(&root, "Cargo.lock", "version = 4\n");

    let run = deps(&root, &["--dry-run"]);
    assert_eq!(run.code, 0, "{}", run.stdout);
    assert!(
        run.stdout
            .contains("  - go mod download\n  - cargo fetch --locked\n"),
        "{}",
        run.stdout
    );

    deps(&root, &["config:skip", "go.download"]);
    let run = deps(&root, &["--dry-run"]);
    assert!(!run.stdout.contains("go mod download"), "{}", run.stdout);
}

#[test]
fn package_manager_without_a_lockfile() {
    let root = tmp();
    put(&root, "package.json", "{}");

    let run = deps(&root, &["--dry-run", "--package-manager=pnpm"]);
    assert_eq!(run.code, 0);
    assert!(!run.stdout.contains("which package manager?"));
    assert!(run.stdout.contains("  - pnpm install\n"));

    // No terminal: the prompt takes its default (first manager on PATH, else npm).
    let run = deps(&root, &["install", "--dry-run"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains(" install\n"), "{}", run.stdout);

    let run = deps(&root, &["install", "--dry-run", "--package-manager=deno"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stdout
            .contains("Invalid --package-manager 'deno'. Use npm, pnpm, yarn, or bun.")
    );
}

#[test]
fn fails_for_a_missing_directory() {
    let root = tmp();
    let run = deps(
        &root,
        &["install", &root.join("ghost").display().to_string()],
    );
    assert_eq!(run.code, 1);
    assert!(run.stdout.contains("  ERROR  Not a directory: "));
}

#[test]
fn runs_the_steps_and_stops_at_the_first_failure() {
    let root = tmp();
    let marker = root.join("repo").join("ran.txt");
    deps(&root, &["config:run", "echo hi> ran.txt"]);
    deps(&root, &["config:run", "exit 3"]);
    deps(&root, &["config:run", "echo never> never.txt"]);

    let run = deps(&root, &[]);
    assert_eq!(run.code, 1, "{}", run.stdout);
    assert!(marker.is_file());
    assert!(!root.join("repo").join("never.txt").exists());
    assert!(run.stdout.contains("  ERROR  Failed: run: exit 3."));

    // --no-config ignores the run commands.
    let run = deps(&root, &["--no-config"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("Nothing to do"));
}

#[test]
fn skips_and_unskips_a_step() {
    let root = tmp();
    let run = deps(&root, &["config:skip", "deno.install"]);
    assert_eq!(run.code, 1);
    assert!(run.stdout.contains(
        "Unknown step 'deno.install'. Valid steps: composer.install, composer.post-update-cmd, npm.install, npm.build, pnpm.install, pnpm.build, yarn.install, yarn.build, bun.install, bun.build, go.download, cargo.fetch, env.copy"
    ));

    let run = deps(&root, &["config:skip", "npm.build", &repo(&root)]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .starts_with("  Skipping npm.build (this repo) ....")
    );
    assert!(run.stdout.ends_with(" DONE\n"));
    let run = deps(&root, &["config:skip", "npm.build"]);
    assert!(run.stdout.contains("  WARN  Already skipped: npm.build."));

    let files: Vec<_> = std::fs::read_dir(root.join("xdg").join("deps-cli"))
        .unwrap()
        .collect();
    assert_eq!(files.len(), 1);
    let file = files[0].as_ref().unwrap().path();
    assert!(
        file.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("repo-")
    );
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{{\n    \"skip\": [\n        \"npm.build\"\n    ]\n}}{eol}")
    );

    let run = deps(&root, &["config:unskip", "npm.build"]);
    assert!(
        run.stdout
            .starts_with("  No longer skipping npm.build (this repo)")
    );
    let run = deps(&root, &["config:unskip", "npm.build"]);
    assert!(run.stdout.contains("  WARN  Not skipped: npm.build."));
}

#[test]
fn global_config_and_show() {
    let root = tmp();
    let run = deps(&root, &["config:skip", "pnpm.build", "--global"]);
    assert!(run.stdout.contains("(global)"), "{}", run.stdout);
    assert!(
        root.join("home")
            .join(".deps-cli")
            .join("config.json")
            .is_file()
    );
    deps(
        &root,
        &["config:run", "php artisan key:generate", "--global"],
    );
    let run = deps(
        &root,
        &["config:run", "  php artisan key:generate ", "--global"],
    );
    assert!(
        run.stdout
            .contains("Already configured: php artisan key:generate")
    );

    let run = deps(&root, &["config:show"]);
    assert_eq!(run.code, 0);
    let s = &run.stdout;
    assert!(s.contains("  INFO  Slug: repo-"), "{s}");
    assert!(s.contains("  skip: pnpm.build\n  run: php artisan key:generate\n"));
    assert!(s.contains("  skip: inherits global\n  run: inherits global\n"));
    assert!(s.contains("  INFO  Effective:\n"));

    // A repo list replaces the global one.
    deps(&root, &["config:skip", "npm.build"]);
    let run = deps(&root, &["config:show"]);
    assert!(
        run.stdout.ends_with(
            "  INFO  Effective:\n\n  skip: npm.build\n  run: php artisan key:generate\n"
        )
    );

    deps(
        &root,
        &["config:unrun", "php artisan key:generate", "--global"],
    );
    let run = deps(
        &root,
        &["config:unrun", "php artisan key:generate", "--global"],
    );
    assert!(
        run.stdout
            .contains("Not configured: php artisan key:generate")
    );
    let run = deps(&root, &["config:run", " "]);
    assert_eq!(run.code, 1);
    assert!(run.stdout.contains("Command is required."));
}

#[test]
fn lists_every_command() {
    let run = deps(&tmp(), &["list"]);
    assert_eq!(run.code, 0);
    for cmd in [
        "install",
        "self-update",
        "config:run",
        "config:show",
        "config:skip",
        "config:unrun",
        "config:unskip",
    ] {
        assert!(run.stdout.contains(&format!("  {cmd} ")), "{}", run.stdout);
    }
}

#[test]
fn unknown_command_exits_1() {
    assert_eq!(deps(&tmp(), &["nope"]).code, 1);
}
