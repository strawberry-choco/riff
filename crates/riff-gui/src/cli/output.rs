//! The CLI's output contract: one report per command, printed on stdout as
//! aligned human text or as one JSON document, with every diagnostic on
//! stderr.
//!
//! A command produces a [`Report`]: the human lines it shows and the JSON
//! value it hands a script. The two views come from one source, so the
//! human text and the JSON can never disagree about what happened.
//!
//! - Human mode prints the report's lines on stdout, one per line, and
//!   prints nothing at all when the report has no lines.
//! - JSON mode prints one pretty-printed JSON document on stdout.
//! - Errors print `error: <message>` on stderr.
//! - Progress and logs go to stderr, never to stdout, so a script that
//!   pipes stdout into a JSON parser never sees a log line.

use std::io::Write;

/// One command's result: the human lines it shows and the JSON value a
/// script reads.
pub struct Report {
    /// The human-readable lines, in order. Empty when the command has
    /// nothing to show (an empty list, for instance).
    pub lines: Vec<String>,
    /// The JSON value the command answers with.
    pub json: serde_json::Value,
    /// Whether the command completed but reported failures. A failed report
    /// still prints; the process exits 1.
    pub failed: bool,
}

impl Report {
    /// A report with human lines and a JSON value, successful.
    #[must_use]
    pub fn new(lines: Vec<String>, json: serde_json::Value) -> Self {
        Self {
            lines,
            json,
            failed: false,
        }
    }

    /// A report with only a JSON value and no human lines.
    #[must_use]
    pub fn json_only(json: serde_json::Value) -> Self {
        Self {
            lines: Vec::new(),
            json,
            failed: false,
        }
    }

    /// Mark this report as failed: the command completed, but it reported
    /// failures, so the process must exit non-zero.
    #[must_use]
    pub fn failed(mut self) -> Self {
        self.failed = true;
        self
    }
}

/// A command that could not finish: the message the user sees, and the
/// process's exit code.
#[derive(Debug)]
pub struct CliError {
    /// The message, already rendered as an English sentence where the
    /// backend supplied a keyed one.
    pub message: String,
}

impl CliError {
    /// A failure with a plain message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<crate::cli::messages::BackendMessage> for CliError {
    fn from(message: crate::cli::messages::BackendMessage) -> Self {
        Self {
            message: message.text,
        }
    }
}

/// The result every command returns: a report, or a failure.
pub type CommandResult = Result<Report, CliError>;

/// Print `report` on stdout in the shape `json` selects, and return whether
/// the command succeeded.
///
/// Human mode prints the report's lines, one per line, and prints nothing
/// when the report has none. JSON mode prints one pretty-printed document.
/// Either way stdout carries the result and nothing else.
pub fn print_report(report: &Report, json: bool) -> bool {
    let mut out = std::io::stdout();
    if json {
        let rendered = serde_json::to_string_pretty(&report.json).unwrap_or_else(|e| {
            format!("{{\"error\":\"could not render the report as JSON: {e}\"}}")
        });
        let _ = writeln!(out, "{rendered}");
    } else {
        for line in &report.lines {
            let _ = writeln!(out, "{line}");
        }
    }
    let _ = out.flush();
    !report.failed
}

/// Print `message` on stderr in the CLI's error shape: `error: <message>`.
///
/// The exit code is the caller's business; this only reports.
pub fn print_error(message: &str) {
    let mut out = std::io::stderr();
    let _ = writeln!(out, "error: {message}");
    let _ = out.flush();
}

/// Print one progress line on stderr.
///
/// Progress never goes to stdout: stdout carries the command's result, and
/// a script that pipes it into a parser must not see a progress line.
pub fn print_progress(message: &str) {
    let mut out = std::io::stderr();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// One aligned table of rows, printed as `label  value` pairs with the
/// labels padded to one width.
///
/// The width is the longest label in the table, so a table's values line
/// up under one another.
pub struct Table {
    /// The padded label of each row.
    rows: Vec<(String, String)>,
}

impl Table {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    /// Add one row: a label and its value.
    pub fn push(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.rows.push((label.into(), value.into()));
    }

    /// The table's lines, with the labels padded to one width.
    ///
    /// The labels are padded to the longest label in the table plus one
    /// space, so every value starts in the same column and the label and
    /// the value never touch.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let width = self
            .rows
            .iter()
            .map(|(label, _)| label.chars().count())
            .max()
            .unwrap_or(0);
        self.rows
            .iter()
            .map(|(label, value)| {
                let padding = width.saturating_sub(label.chars().count()) + 1;
                format!("{label}{}{value}", " ".repeat(padding))
            })
            .collect()
    }
}

impl Default for Table {
    fn default() -> Self {
        Self::new()
    }
}

/// A listing table: one header row, then one row per item, with every
/// column padded to the widest cell in it.
///
/// The CLI's one table style for listings — `path list`, the `library`
/// listings and the scan report all render through it, so a script that
/// reads one command's table reads every command's table the same way.
///
/// A listing with no rows renders no lines at all: the human output of an
/// empty listing is empty, which is the CLI's contract for an empty list.
pub struct ListTable {
    /// The column headers.
    headers: Vec<String>,
    /// One cell per column, per row.
    rows: Vec<Vec<String>>,
}

impl ListTable {
    /// An empty listing table with these column headers.
    #[must_use]
    pub fn new(headers: &[&str]) -> Self {
        Self {
            headers: headers.iter().map(|header| (*header).to_string()).collect(),
            rows: Vec::new(),
        }
    }

    /// Add one row: one cell per column, in header order.
    pub fn push(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    /// Whether the listing has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The table's lines: the header row, then one line per row.
    ///
    /// Empty when the listing has no rows — an empty listing prints nothing.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let widths = self.column_widths();
        let mut lines = Vec::with_capacity(self.rows.len() + 1);
        lines.push(render_row(&self.headers, &widths));
        for row in &self.rows {
            lines.push(render_row(row, &widths));
        }
        lines
    }

    /// The width of each column: the widest cell in it, header included.
    fn column_widths(&self) -> Vec<usize> {
        let mut widths: Vec<usize> = self
            .headers
            .iter()
            .map(|header| header.chars().count())
            .collect();
        for row in &self.rows {
            for (index, cell) in row.iter().enumerate() {
                if let Some(width) = widths.get_mut(index) {
                    *width = (*width).max(cell.chars().count());
                }
            }
        }
        widths
    }
}

/// Render one row with every column padded to its width, the last column
/// unpadded so no line carries trailing spaces.
fn render_row(cells: &[String], widths: &[usize]) -> String {
    let last = cells.len().saturating_sub(1);
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        if index == last {
            line.push_str(cell);
        } else {
            let width = widths.get(index).copied().unwrap_or(0);
            let padding = width.saturating_sub(cell.chars().count());
            line.push_str(cell);
            line.push_str(&" ".repeat(padding));
        }
    }
    line
}
