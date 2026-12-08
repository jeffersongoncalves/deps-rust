//! Terminal output shaped like Laravel's console components (INFO/WARN/ERROR
//! lines, tasks) so `deps` prints what the PHP version printed. Colours only on
//! a terminal, and never with NO_COLOR.

use std::cell::Cell;
use std::io::IsTerminal;

pub struct Out {
    color: bool,
    width: usize,
    /// Trailing newlines written so far (Laravel's newLinesWritten): a
    /// component adds only the blank lines needed for one empty line above it.
    newlines: Cell<usize>,
}

const RESET: &str = "\x1b[0m";

impl Out {
    pub fn new() -> Self {
        let color = std::io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
            && enable_ansi();
        let width = std::env::var("COLUMNS")
            .ok()
            .and_then(|c| c.parse().ok())
            .or_else(|| terminal_size::terminal_size().map(|(w, _)| w.0 as usize))
            .unwrap_or(80);
        Self {
            color,
            width,
            newlines: Cell::new(1),
        }
    }

    pub fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}{RESET}")
        } else {
            s.to_string()
        }
    }

    /// Render `<comment>...</comment>` highlights (yellow).
    fn markup(&self, s: &str) -> String {
        let (open, close) = if self.color {
            ("\x1b[33m", RESET)
        } else {
            ("", "")
        };
        s.replace("<comment>", open).replace("</comment>", close)
    }

    /// `$this->line()`, with `<comment>` markup.
    pub fn line(&self, message: &str) {
        println!("{}", self.markup(message));
        self.newlines.set(1);
    }

    /// `$this->newLine()`.
    pub fn newline(&self) {
        println!();
        self.newlines.set(self.newlines.get() + 1);
    }

    /// Something else wrote to the terminal (a prompt, a child process).
    pub fn reset(&self) {
        self.newlines.set(1);
    }

    fn component(&self, label: &str, code: &str, message: &str) {
        let mut message = message.to_string();
        if !message.ends_with(['.', '?', '!', ':']) {
            message.push('.');
        }
        println!(
            "{}  {} {}\n",
            "\n".repeat(2usize.saturating_sub(self.newlines.get())),
            self.paint(code, &format!(" {label} ")),
            self.markup(&message)
        );
        self.newlines.set(2);
    }

    pub fn info(&self, message: &str) {
        self.component("INFO", "44;37", message);
    }

    pub fn warn(&self, message: &str) {
        self.component("WARN", "43;30", message);
    }

    pub fn error(&self, message: &str) {
        self.component("ERROR", "41;37", message);
    }

    /// `$this->components->task($description)` without a callback:
    /// `  description ........ DONE`.
    pub fn done(&self, description: &str) {
        self.line(&self.task_line(description, "", true));
    }

    /// Run a step, then print `  description ...... 12ms DONE` (or FAIL).
    pub fn task<T, E>(&self, description: &str, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let start = std::time::Instant::now();
        let result = f();
        let time = format!(" {}ms", start.elapsed().as_millis());
        self.line(&self.task_line(description, &time, result.is_ok()));
        result
    }

    fn task_line(&self, description: &str, time: &str, ok: bool) -> String {
        let plain = description
            .replace("<comment>", "")
            .replace("</comment>", "");
        let dots = self
            .width
            .min(150)
            .saturating_sub(len(&plain) + len(time) + 10);
        let status = if ok {
            self.paint("1;32", "DONE")
        } else {
            self.paint("1;31", "FAIL")
        };
        format!(
            "  {} {}{} {status}",
            self.markup(description),
            self.paint("90", &".".repeat(dots)),
            self.paint("90", time)
        )
    }
}

fn len(s: &str) -> usize {
    s.chars().count()
}

/// Colours need virtual-terminal processing on the Windows console.
#[cfg(windows)]
fn enable_ansi() -> bool {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
        SetConsoleMode,
    };
    // SAFETY: plain console API calls on this process's own stdout handle.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(handle, &mut mode) != 0
            && SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

#[cfg(not(windows))]
fn enable_ansi() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_line_fills_the_width_like_laravel() {
        let out = Out {
            color: false,
            width: 40,
            newlines: Cell::new(1),
        };
        let line = out.task_line("Skipping <comment>npm.build</comment>", "", true);
        assert_eq!(
            line,
            format!("  Skipping npm.build {} DONE", ".".repeat(12))
        );
    }
}
