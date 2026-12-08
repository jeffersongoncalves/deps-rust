mod config;
mod out;
mod planner;

use clap::{Parser, Subcommand};
use config::Store;
use out::Out;
use planner::{MANAGERS, STEP_KEYS};
use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

const REPO_OWNER: &str = "jeffersongoncalves";
const REPO_NAME: &str = "deps-rust";

/// Detect and install project dependencies (Composer, npm, pnpm, yarn, bun, Go, Cargo) and run their build scripts.
#[derive(Parser)]
#[command(name = "deps", version)]
struct Cli {
    /// Do not ask any interactive question
    #[arg(short = 'n', long = "no-interaction", global = true, hide = true)]
    no_interaction: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Detect composer.json/package.json + lockfile (npm/pnpm/yarn/bun), go.mod, Cargo.toml and run install + build steps
    Install {
        /// Path to the project directory (defaults to the current directory)
        path: Option<String>,
        /// Show the detected steps without running them
        #[arg(long)]
        dry_run: bool,
        /// Ignore the global/per-repo config (skip + run) for this run
        #[arg(long)]
        no_config: bool,
        /// npm|pnpm|yarn|bun — used when package.json has no lockfile, skips the prompt
        #[arg(long)]
        package_manager: Option<String>,
    },
    /// Update the deps CLI to the latest version
    SelfUpdate {
        /// Only check for updates without installing
        #[arg(long)]
        check: bool,
    },
    /// Add an extra command to run after the detected steps (global or per-repo)
    #[command(name = "config:run")]
    ConfigRun {
        /// Extra command to run after the detected steps
        cmd: String,
        #[command(flatten)]
        target: Target,
    },
    /// Show the global, per-repo, and effective (resolved) skip/run config
    #[command(name = "config:show")]
    ConfigShow {
        /// Path to the project directory (defaults to the current directory)
        path: Option<String>,
    },
    /// Add a step to the skip list (global or per-repo)
    #[command(name = "config:skip")]
    ConfigSkip {
        /// Step to skip (composer.install, composer.post-update-cmd, npm.install, npm.build, pnpm.install, pnpm.build, yarn.install, yarn.build, bun.install, bun.build, go.download, cargo.fetch, env.copy)
        step: String,
        #[command(flatten)]
        target: Target,
    },
    /// Remove an extra run command (global or per-repo)
    #[command(name = "config:unrun")]
    ConfigUnrun {
        /// Extra command to remove
        cmd: String,
        #[command(flatten)]
        target: Target,
    },
    /// Remove a step from the skip list (global or per-repo)
    #[command(name = "config:unskip")]
    ConfigUnskip {
        /// Step to stop skipping
        step: String,
        #[command(flatten)]
        target: Target,
    },
    /// List commands
    #[command(hide = true)]
    List,
}

#[derive(clap::Args)]
struct Target {
    /// Path to the project directory (defaults to the current directory)
    path: Option<String>,
    /// Write to the global config instead of this repo
    #[arg(long)]
    global: bool,
}

impl Target {
    fn scope(&self) -> &'static str {
        if self.global { "global" } else { "this repo" }
    }
}

/// `install` is the default command: `deps`, `deps --dry-run`, ... run it,
/// like Laravel Zero's default command (a first positional is a command name).
fn argv() -> Vec<OsString> {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    let rest: Vec<String> = args
        .iter()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if runs_default(&rest) {
        args.insert(1, "install".into());
    }
    args
}

/// No command name among the arguments (only options), and not help/version.
fn runs_default(args: &[String]) -> bool {
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "-h" | "--help" | "-V" | "--version" => return false,
            "--package-manager" => {
                rest.next();
            }
            a if !a.starts_with('-') => return false,
            _ => {}
        }
    }
    true
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse_from(argv()) {
        Ok(cli) => cli,
        Err(e) => {
            let _ = e.print();
            // Like Symfony Console: usage errors exit 1, help/version exit 0.
            return ExitCode::from(u8::from(e.use_stderr()));
        }
    };
    let out = Out::new();
    let interactive = !cli.no_interaction;
    let ok = match cli.command {
        Command::List => {
            summary();
            true
        }
        Command::Install {
            path,
            dry_run,
            no_config,
            package_manager,
        } => install(&out, path, dry_run, no_config, package_manager, interactive),
        Command::SelfUpdate { check } => self_update(&out, check),
        Command::ConfigRun { cmd, target } => config_run(&out, &cmd, &target),
        Command::ConfigShow { path } => config_show(&out, path),
        Command::ConfigSkip { step, target } => config_skip(&out, &step, &target),
        Command::ConfigUnrun { cmd, target } => config_unrun(&out, &cmd, &target),
        Command::ConfigUnskip { step, target } => config_unskip(&out, &step, &target),
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Laravel Zero's command summary.
fn summary() {
    println!(
        "Deps  {}

  USAGE:  <command> [options] [arguments]

  install       Detect composer.json/package.json + lockfile (npm/pnpm/yarn/bun), go.mod, Cargo.toml and run install + build steps
  self-update   Update the deps CLI to the latest version

  config:run    Add an extra command to run after the detected steps (global or per-repo)
  config:show   Show the global, per-repo, and effective (resolved) skip/run config
  config:skip   Add a step to the skip list (global or per-repo)
  config:unrun  Remove an extra run command (global or per-repo)
  config:unskip Remove a step from the skip list (global or per-repo)",
        env!("CARGO_PKG_VERSION")
    );
}

/// The path argument (or the current directory), as its realpath when it exists.
fn resolve_path(arg: Option<String>) -> String {
    let path = arg.filter(|a| !a.is_empty()).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default()
    });
    planner::realpath(Path::new(&path)).unwrap_or(path)
}

// ---- install ----

fn install(
    out: &Out,
    path: Option<String>,
    dry_run: bool,
    no_config: bool,
    package_manager: Option<String>,
    interactive: bool,
) -> bool {
    let cwd = resolve_path(path);
    if !Path::new(&cwd).is_dir() {
        out.error(&format!("Not a directory: {cwd}"));
        return false;
    }

    let (skip, extra_run) = if no_config {
        (Vec::new(), Vec::new())
    } else {
        (config::resolve(&cwd, "skip"), config::resolve(&cwd, "run"))
    };

    let file = |name: &str| Path::new(&cwd).join(name).is_file();
    let has_known_lock = [
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "bun.lockb",
        "bun.lock",
    ]
    .iter()
    .any(|l| file(l));

    let mut manager = None;
    if file("package.json") && !has_known_lock {
        manager = match package_manager {
            Some(m) if !MANAGERS.contains(&m.as_str()) => {
                out.error(&format!(
                    "Invalid --package-manager '{m}'. Use npm, pnpm, yarn, or bun."
                ));
                return false;
            }
            Some(m) => Some(m),
            None => {
                let default = MANAGERS
                    .iter()
                    .copied()
                    .find(|m| on_path(m))
                    .unwrap_or("npm");
                Some(choose(
                    out,
                    "No lockfile found for package.json — which package manager?",
                    MANAGERS,
                    default,
                    interactive,
                ))
            }
        };
    }

    let steps = planner::plan(&cwd, &skip, &extra_run, manager.as_deref(), cfg!(windows));
    if steps.is_empty() {
        out.info("Nothing to do — no composer.json, package.json, JS lockfile, go.mod, or Cargo.toml found.");
        return true;
    }

    out.info(&format!("Directory: <comment>{cwd}</comment>"));

    if dry_run {
        for step in &steps {
            out.line(&format!("  - <comment>{}</comment>", step.command));
        }
        return true;
    }

    for step in &steps {
        out.newline();
        out.info(&step.label);

        let ok = if step.key == Some("env.copy") {
            step.source
                .as_deref()
                .is_some_and(|s| planner::apply_env_copy(s, &cwd))
        } else {
            let ok = shell(&step.command, &cwd);
            out.reset();
            ok
        };
        if !ok {
            out.error(&format!("Failed: {}", step.label));
            return false;
        }
    }

    out.newline();
    out.info("Done.");
    true
}

/// Run a command line through the platform shell, output streamed live.
fn shell(command: &str, cwd: &str) -> bool {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("cmd");
        c.raw_arg(format!("/D /S /C \"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    let _ = std::io::stdout().flush();
    cmd.current_dir(cwd).status().is_ok_and(|s| s.success())
}

/// Whether `name` is an executable on PATH (with PATHEXT on Windows).
fn on_path(name: &str) -> bool {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.BAT;.CMD;.COM".into())
            .split(';')
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|dir| {
        exts.iter()
            .any(|e| dir.join(format!("{name}{e}")).is_file())
    })
}

/// Symfony's choice question: answer with the value or its index, Enter
/// takes the default. Without a terminal (or with -n) the default is used.
fn choose(out: &Out, question: &str, options: &[&str], default: &str, interactive: bool) -> String {
    if !interactive || !std::io::stdin().is_terminal() {
        return default.into();
    }
    let stdin = std::io::stdin();
    let answer = loop {
        println!(
            "\n {} [{}]:",
            out.paint("32", question),
            out.paint("33", default)
        );
        for (i, o) in options.iter().enumerate() {
            println!("  [{}] {o}", out.paint("33", &i.to_string()));
        }
        print!(" > ");
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        if stdin.lock().read_line(&mut answer).unwrap_or(0) == 0 {
            break default.to_string();
        }
        let answer = answer.trim();
        if answer.is_empty() {
            break default.to_string();
        }
        if let Some(o) = options.iter().find(|o| **o == answer) {
            break o.to_string();
        }
        if let Some(o) = answer.parse::<usize>().ok().and_then(|i| options.get(i)) {
            break o.to_string();
        }
        println!(
            "\n {}",
            out.paint("37;41", &format!(" [ERROR] Value \"{answer}\" is invalid "))
        );
    };
    out.reset();
    out.newline();
    answer
}

// ---- config:* ----

fn saved(out: &Out, result: std::io::Result<bool>) -> Option<bool> {
    result
        .map_err(|e| out.error(&format!("Failed to save configuration: {e}")))
        .ok()
}

fn config_skip(out: &Out, step: &str, target: &Target) -> bool {
    if !STEP_KEYS.contains(&step) {
        out.error(&format!(
            "Unknown step '{step}'. Valid steps: {}",
            STEP_KEYS.join(", ")
        ));
        return false;
    }
    let cwd = resolve_path(target.path.clone());
    match saved(out, Store::of(&cwd, target.global).add("skip", step)) {
        None => false,
        Some(false) => {
            out.warn(&format!("Already skipped: {step}"));
            true
        }
        Some(true) => {
            out.done(&format!(
                "Skipping <comment>{step}</comment> ({})",
                target.scope()
            ));
            true
        }
    }
}

fn config_unskip(out: &Out, step: &str, target: &Target) -> bool {
    let cwd = resolve_path(target.path.clone());
    match saved(out, Store::of(&cwd, target.global).remove("skip", step)) {
        None => false,
        Some(false) => {
            out.warn(&format!("Not skipped: {step}"));
            true
        }
        Some(true) => {
            out.done(&format!(
                "No longer skipping <comment>{step}</comment> ({})",
                target.scope()
            ));
            true
        }
    }
}

fn config_run(out: &Out, command: &str, target: &Target) -> bool {
    let command = command.trim();
    if command.is_empty() {
        out.error("Command is required.");
        return false;
    }
    let cwd = resolve_path(target.path.clone());
    match saved(out, Store::of(&cwd, target.global).add("run", command)) {
        None => false,
        Some(false) => {
            out.warn(&format!("Already configured: {command}"));
            true
        }
        Some(true) => {
            out.done(&format!(
                "Added run command <comment>{command}</comment> ({})",
                target.scope()
            ));
            true
        }
    }
}

fn config_unrun(out: &Out, command: &str, target: &Target) -> bool {
    let command = command.trim();
    let cwd = resolve_path(target.path.clone());
    match saved(out, Store::of(&cwd, target.global).remove("run", command)) {
        None => false,
        Some(false) => {
            out.warn(&format!("Not configured: {command}"));
            true
        }
        Some(true) => {
            out.done(&format!(
                "Removed run command <comment>{command}</comment> ({})",
                target.scope()
            ));
            true
        }
    }
}

fn config_show(out: &Out, path: Option<String>) -> bool {
    let cwd = resolve_path(path);
    let global = Store::global();
    let repo = Store::repo(&cwd);
    let list = |label: &str, values: Vec<String>, empty: &str| {
        let shown = if values.is_empty() {
            empty.to_string()
        } else {
            values.join(", ")
        };
        out.line(&format!("{label}: <comment>{shown}</comment>"));
    };
    let inherits = |defined: bool| if defined { "none" } else { "inherits global" };

    out.info(&format!(
        "Slug: <comment>{}</comment>",
        config::repo_slug(&cwd)
    ));
    out.newline();
    out.info(&format!("Global: <comment>{}</comment>", global.0));
    list("  skip", global.list("skip"), "none");
    list("  run", global.list("run"), "none");
    out.newline();
    out.info(&format!("Repo: <comment>{}</comment>", repo.0));
    list("  skip", repo.list("skip"), inherits(repo.has("skip")));
    list("  run", repo.list("run"), inherits(repo.has("run")));
    out.newline();
    out.info("Effective:");
    list("  skip", config::resolve(&cwd, "skip"), "none");
    list("  run", config::resolve(&cwd, "run"), "none");
    true
}

// ---- self-update ----

fn self_update(out: &Out, check: bool) -> bool {
    let current = env!("CARGO_PKG_VERSION");
    out.info(&format!("Current version: <comment>{current}</comment>"));

    let releases = match self_update::backends::github::Update::configure()
        .repo_owner(REPO_OWNER)
        .repo_name(REPO_NAME)
        .bin_name("deps")
        .current_version(current)
        .build()
        .and_then(|u| u.get_latest_release())
    {
        Ok(r) => r,
        Err(e) => {
            out.error(&format!("Failed to fetch latest release from GitHub: {e}"));
            return false;
        }
    };
    let Some(release) = releases.latest() else {
        out.error("Invalid release data from GitHub.");
        return false;
    };
    let latest = release.version().trim_start_matches('v').to_string();

    if !self_update::version::bump_is_greater(current, &latest).unwrap_or(false) {
        out.info("You are already using the latest version.");
        return true;
    }
    out.info(&format!(
        "A new version is available: <comment>{latest}</comment>"
    ));
    if check {
        return true;
    }

    let target = self_update::get_target();
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    let asset_name = format!("{REPO_NAME}-{latest}-{target}.{ext}");
    let Some(asset) = release.assets().iter().find(|a| a.name() == asset_name) else {
        out.error(&format!(
            "Release asset {asset_name} not found in the latest release."
        ));
        return false;
    };

    let result = (|| -> Result<(), String> {
        let tmp = std::env::temp_dir().join(format!("deps_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let archive = tmp.join(&asset_name);
        out.task("Downloading update", || {
            let mut file = std::fs::File::create(&archive).map_err(|e| e.to_string())?;
            self_update::Download::from_url(asset.download_url())
                .request_header("Accept", "application/octet-stream")
                .download_to(&mut file)
                .map_err(|e| format!("Failed to download the update: {e}"))
        })?;
        let bin = format!("deps{}", std::env::consts::EXE_SUFFIX);
        let replaced = out.task("Replacing binary", || {
            self_update::Extract::from_source(&archive)
                .extract_file(&tmp, &bin)
                .map_err(|e| format!("Failed to extract the update: {e}"))?;
            self_replace::self_replace(tmp.join(&bin))
                .map_err(|e| format!("Failed to replace the binary: {e}"))
        });
        let _ = std::fs::remove_dir_all(&tmp);
        replaced
    })();

    if let Err(e) = result {
        out.error(&e);
        return false;
    }
    out.newline();
    out.info(&format!(
        "Successfully updated to <comment>{latest}</comment>."
    ));
    true
}

#[cfg(test)]
mod tests {
    use super::runs_default;

    #[test]
    fn install_is_the_default_command() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(runs_default(&v(&[])));
        assert!(runs_default(&v(&["--dry-run", "--no-config"])));
        assert!(runs_default(&v(&["--package-manager", "pnpm"])));
        assert!(runs_default(&v(&["-n"])));
        assert!(!runs_default(&v(&["install", "--dry-run"])));
        assert!(!runs_default(&v(&["-n", "config:show"])));
        assert!(!runs_default(&v(&["--help"])));
        assert!(!runs_default(&v(&["-V"])));
    }
}
