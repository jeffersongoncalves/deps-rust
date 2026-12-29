![deps-rust](banners/deps-rust.png)

# deps-rust

Detect `composer.json`, `package.json`, JS lockfiles, `go.mod` and `Cargo.toml` in a directory and run the matching install/build commands, in order, so you don't have to remember which package manager a given repo uses. One native `deps` binary.

```console
> deps --dry-run

   INFO  Directory: D:\projects\app.

  - composer install
  - composer run post-update-cmd
  - pnpm install
  - pnpm run build
```

It replaces [deps-cli](https://github.com/jeffersongoncalves/deps-cli), the PHP version: same `deps` command, same config files, no runtime to install.

## Install

**Scoop**

```console
scoop bucket add deps-rust https://github.com/jeffersongoncalves/deps-rust
scoop install deps-rust
```

**winget**

```console
winget install JeffersonGoncalves.DepsRust
```

**Cargo**

```console
cargo install jeffersongoncalves-deps-rust
```

Cargo reserves the target name `deps`, so `cargo install` puts the binary on your `PATH` as `deps-rust`. Rename (or copy) it to `deps` if you want the short command; Scoop, winget and the release archives already ship it as `deps`.

**Download**: grab the archive for your machine from [Releases](https://github.com/jeffersongoncalves/deps-rust/releases) (`x86_64-pc-windows-msvc` for most PCs, `aarch64-pc-windows-msvc` for ARM) and put `deps.exe` in a folder on your `PATH`. Linux (static musl) and macOS builds are there too.

Coming from deps-cli? Run `composer global remove jeffersongoncalves/deps-cli` first so the two `deps` commands don't clash. Your `~/.deps-cli/config.json` and per-repo files keep working.

`composer`/`npm`/`pnpm`/`yarn`/`bun`/`go`/`cargo` still need to be on `PATH`, as needed by the detected project.

## Usage

```console
deps                                   # detect and install in the current directory (the default command)
deps install /path/to/project          # target a specific directory
deps install --dry-run                 # show the detected steps without running them
deps install --package-manager=pnpm    # pick the manager when package.json has no lockfile, skips the prompt
deps install --no-config               # ignore the skip/run config for this run
```

## Detection rules

Each rule is independent, a directory can trigger several of them, and steps run in this order:

1. Inside a linked git worktree whose main worktree has a `.env`: copy it in, with `APP_URL`'s host rewritten to the worktree folder name (step `env.copy`).
2. `composer.json` → `composer install`, then `composer run post-update-cmd` when `composer.json` defines that script. On Windows, `--ignore-platform-req=ext-pcntl`/`ext-posix` is added when a locked package needs them and `config.platform` doesn't fake them.
3. A JS lockfile → `<manager> install`, then `<manager> run build` when `package.json` has `scripts.build`:

| Manager | Lockfile |
|---------|----------|
| npm | `package-lock.json` |
| pnpm | `pnpm-lock.yaml` |
| yarn | `yarn.lock` |
| bun | `bun.lock` or `bun.lockb` |

More than one lockfile can be present (a repo mid-migration): each manager gets its own steps.

4. `go.mod` → `go mod download` (step `go.download`).
5. `Cargo.toml` → `cargo fetch`, or `cargo fetch --locked` when `Cargo.lock` exists (step `cargo.fetch`).

Go and Rust steps only fetch what the lockfiles pin, the same idea as `composer install`; nothing is built or upgraded.

If `package.json` exists but **no** lockfile does, `deps` asks which manager to use (default: the first of npm/pnpm/yarn/bun found on `PATH`). Without a terminal, or with `-n`, it takes that default. `--package-manager=npm|pnpm|yarn|bun` answers upfront.

Nothing found → "Nothing to do", exit 0. Execution stops at the first failing step; output streams live.

## Configuration

Skip steps or append extra commands, at two levels:

- **Global**: `~/.deps-cli/config.json`, the default for every directory.
- **Per-repo**: `~/.config/deps-cli/<slug>.json` (`$XDG_CONFIG_HOME` aware), keyed by the origin remote (`owner-repo`) or, without one, the directory name plus a short hash of its path. A repo that defines `skip` or `run` **replaces** the global value for that key.

```console
deps config:skip npm.build --global              # never run npm's build step
deps config:skip composer.post-update-cmd        # this repo only
deps config:run "php artisan key:generate"       # extra command after the detected steps
deps config:unskip composer.post-update-cmd
deps config:unrun "php artisan key:generate"
deps config:show                                 # global / repo / effective config
```

Every `config:*` command takes an optional directory after its argument (default: the current one) and `--global` to write the global file.

Valid steps: `composer.install`, `composer.post-update-cmd`, `npm.install`, `npm.build`, `pnpm.install`, `pnpm.build`, `yarn.install`, `yarn.build`, `bun.install`, `bun.build`, `go.download`, `cargo.fetch`, `env.copy`.

## `self-update`

```console
deps self-update           # download the latest release and replace deps
deps self-update --check   # only check
```

If you installed with Scoop, winget or Cargo, update through them instead so they keep track of the version.

## Exit codes

| Code | |
|------|--|
| 0 | success, nothing to do, or a config entry that was already there / not there |
| 1 | a step failed, not a directory, invalid `--package-manager`, unknown step, or a usage error |

Colours are on in a terminal; `NO_COLOR=1` turns them off.

## Development

```console
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release      # target/release/deps-rust(.exe)
```

Releases: bump `version` in `Cargo.toml`, commit, then push a tag with the same version (`git tag 0.2.0 && git push origin 0.2.0`). The workflow builds every target, publishes the release with all archives (binary renamed to `deps`), and updates the Scoop manifest.

## License

MIT. See [LICENSE.md](LICENSE.md).
