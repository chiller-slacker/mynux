//! Structured runtime diagnostics: error categories, user-function call frames,
//! a source-text registry and the public diagnostic renderer.
//!
//! The diagnostic metadata is deliberately kept separate from the catch-visible
//! error value (`error.message` / `error.code`).  Rendering to a multi-line
//! human-readable report is the responsibility of the public [`render_error`]
//! API below; the tree-walk evaluator only records locations and frames.

use std::rc::Rc;

use mynux_ast::Span;

use crate::error::RuntimeError;

/// Categorization of a runtime failure, independent of the `message` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ErrorCategory {
    /// Ordinary runtime failure: undefined variable, arithmetic, assignment,
    /// scope/name problems, ...
    #[default]
    Runtime,
    /// A value does not satisfy an expected type.
    TypeError,
    /// An external command / pipeline exited with a non-zero status.
    CommandError,
    /// A parse / module syntax problem surfaced through the runtime layer.
    SyntaxError,
    /// Missing / misspelled program entry point (`main`).
    EntryError,
    /// Defensive internal consistency failure with no user source location.
    Internal,
}

impl ErrorCategory {
    /// Short label used at the head of a rendered diagnostic.
    pub fn label(self) -> &'static str {
        match self {
            ErrorCategory::Runtime => "运行时错误",
            ErrorCategory::TypeError => "TypeError",
            ErrorCategory::CommandError => "CommandError",
            ErrorCategory::SyntaxError => "语法错误",
            ErrorCategory::EntryError => "入口错误",
            ErrorCategory::Internal => "内部错误",
        }
    }
}

/// One user function / constructor / method frame on the call stack.
///
/// The name and source-file label are immutable interned-at-definition
/// `Rc<str>` values.  Cloning a frame (e.g. on error unwind) only bumps two
/// reference counts; lexical environments are never retained here.  Names and
/// files are precomputed on `FunctionValue` / `ClassValue` so a call frame
/// needs no string allocation on the hot path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    /// Function, method or constructor name.
    pub function: Rc<str>,
    /// Source file / module label where the frame was defined, if known.
    pub file: Option<Rc<str>>,
    /// Declaration span of the called function.
    pub span: Span,
    /// `true` for a class method or constructor frame.
    pub is_method: bool,
}

/// One registered source plus its cached line-start byte offsets.
///
/// The offset index is computed once when the source is registered, so later
/// source-line lookups are O(1) instead of rescanning the whole text for every
/// reported diagnostic.  A source that surfaces several errors previously paid
/// an O(L) rescan per error; this keeps the rendering linear in the number of
/// reported locations rather than quadratic in source length.
#[derive(Clone, Debug, Default)]
struct SourceEntry {
    source: String,
    /// Byte offset of the first byte of each 1-based line; index 0 is 0.
    line_starts: Vec<usize>,
}

impl SourceEntry {
    fn new(source: String) -> Self {
        let mut line_starts = Vec::with_capacity(source.len() / 8 + 1);
        line_starts.push(0);
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Self {
            source,
            line_starts,
        }
    }

    /// Return the trimmed text of the 1-based source line `line`, if present.
    fn line(&self, line: u32) -> Option<&str> {
        if line == 0 {
            return None;
        }
        let idx = (line - 1) as usize;
        let start = *self.line_starts.get(idx)?;
        let end = self
            .line_starts
            .get(idx + 1)
            .copied()
            .unwrap_or(self.source.len());
        let mut l = &self.source[start..end];
        if l.ends_with('\n') {
            l = &l[..l.len() - 1];
        }
        let l = l.strip_suffix('\r').unwrap_or(l);
        Some(l)
    }
}

/// Registered source texts used by the renderer to print the offending source
/// line and caret.  Labels are file paths or module names; the runtime fills
/// this in via [`crate::Runtime::register_source`].
#[derive(Clone, Debug, Default)]
pub struct SourceRegistry {
    entries: Vec<(String, SourceEntry)>,
}

impl SourceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (or replace) the source text for a label.
    pub fn add(&mut self, label: impl Into<String>, source: impl Into<String>) {
        let label = label.into();
        let entry = SourceEntry::new(source.into());
        if let Some(slot) = self.entries.iter_mut().find(|(l, _)| l == &label) {
            slot.1 = entry;
        } else {
            self.entries.push((label, entry));
        }
    }

    /// Look up the full source text for a label.
    pub fn source(&self, label: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, s)| s.source.as_str())
    }

    /// Return the trimmed text of the 1-based source line `line`, if present.
    pub fn line(&self, label: &str, line: u32) -> Option<&str> {
        self.entries
            .iter()
            .find(|(l, _)| l == label)
            .and_then(|(_, e)| e.line(line))
    }
}

fn caret_width(span: Span, src: &str) -> usize {
    if span.end > span.start && span.end > 0 {
        let end = (span.end as usize).min(src.len());
        let start = (span.start as usize).min(end);
        end.saturating_sub(start).max(1)
    } else {
        1
    }
}

/// Render a [`RuntimeError`] into a human-readable diagnostic report.
///
/// The report contains:
/// * the error category and message;
/// * `path:line:col` for the offending location (when a span is recorded);
/// * the offending source line and an insertion caret (when the source text
///   is available in `sources`);
/// * the recorded user-function call stack, oldest frame last.
///
/// The catch-visible `message` and `code` are not modified by this function;
/// the stack is rendered only here, never copied into the error message.
pub fn render_error(err: &RuntimeError, sources: &SourceRegistry) -> String {
    let mut out = String::new();
    let diag = err.diag.as_ref();
    let category = diag.map(|d| d.category).unwrap_or(ErrorCategory::Internal);

    let message = match category {
        ErrorCategory::TypeError => err
            .message
            .strip_prefix("TypeError: ")
            .unwrap_or(&err.message),
        ErrorCategory::CommandError => err
            .message
            .strip_prefix("CommandError: ")
            .unwrap_or(&err.message),
        ErrorCategory::EntryError => err
            .message
            .strip_prefix("EntryError: ")
            .unwrap_or(&err.message),
        _ => err.message.as_str(),
    };
    out.push_str(&format!("{}: {}", category.label(), message));

    if let Some(d) = diag {
        if let Some(span) = d.span {
            let loc = d.file.clone().unwrap_or_else(|| "<unknown>".to_string());
            out.push_str(&format!("\n{}:{}:{}", loc, span.line, span.col));

            if let Some(src) = d.file.as_ref().and_then(|f| sources.source(f)) {
                if let Some(line_text) = d.file.as_ref().and_then(|f| sources.line(f, span.line)) {
                    let visual = line_text.replace('\t', "    ");
                    out.push_str(&format!("\n{}", visual));
                    let width = caret_width(span, src);
                    let col = span.col.saturating_sub(1) as usize;
                    let caret = " ".repeat(col) + &"^".repeat(width.max(1));
                    out.push_str(&format!("\n{}", caret));
                }
            }
        }

        // Cap the rendered call stack: a runaway recursive call can record
        // hundreds of identical frames; dumping all of them produces tens of
        // KB of internal frame noise (ISS-P0-01/03).  Keep the first few and
        // last few frames and collapse the middle into a single note.
        const FRAME_HEAD: usize = 4;
        const FRAME_TAIL: usize = 4;
        const FRAME_MAX: usize = FRAME_HEAD + FRAME_TAIL;
        let frames = &d.stack;
        let rendered: Vec<&StackFrame> = if frames.len() <= FRAME_MAX {
            frames.iter().collect()
        } else {
            let mut head: Vec<&StackFrame> = frames.iter().take(FRAME_HEAD).collect();
            head.extend(frames.iter().skip(frames.len() - FRAME_TAIL));
            head
        };
        for frame in rendered {
            let loc = frame.file.as_deref().unwrap_or("<unknown>");
            let kind = if frame.is_method {
                "method"
            } else {
                "function"
            };
            out.push_str(&format!(
                "\n  at {} {} ({}:{}:{})",
                kind,
                frame.function.as_ref(),
                loc,
                frame.span.line,
                frame.span.col
            ));
        }
        if frames.len() > FRAME_MAX {
            out.push_str(&format!(
                "\n  … 其余 {} 帧略（共 {} 帧）",
                frames.len() - FRAME_MAX,
                frames.len()
            ));
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RuntimeError;

    #[test]
    fn renders_category_message_and_caret_without_registry() {
        let err = RuntimeError::new("plain failure");
        let text = render_error(&err, &SourceRegistry::new());
        assert_eq!(text, "运行时错误: plain failure");
    }

    #[test]
    fn registry_line_index_handles_crlf_trailing_and_out_of_range() {
        let mut reg = SourceRegistry::new();
        reg.add("demo.mynux", "let a = 1\r\nlet b = 2\r\nlet c = 3\r\n");
        assert_eq!(reg.line("demo.mynux", 1), Some("let a = 1"));
        assert_eq!(reg.line("demo.mynux", 2), Some("let b = 2"));
        assert_eq!(reg.line("demo.mynux", 3), Some("let c = 3"));
        // 末行（换行之后的空行）与越界行返回 None。
        assert_eq!(reg.line("demo.mynux", 4), Some(""));
        assert_eq!(reg.line("demo.mynux", 5), None);
        assert_eq!(reg.line("demo.mynux", 0), None);
        assert_eq!(reg.line("missing.mynux", 1), None);

        // 无尾换行的单行源。
        let mut one = SourceRegistry::new();
        one.add("one", "echo hello");
        assert_eq!(one.line("one", 1), Some("echo hello"));
        assert_eq!(one.line("one", 2), None);
    }

    #[test]
    fn render_uses_registered_source_line() {
        use mynux_ast::Span;
        let mut err = RuntimeError::type_error("bad operand");
        let span = Span::new(4, 5, 2, 5);
        if let Some(d) = err.diag.as_mut() {
            d.span = Some(span);
            d.file = Some("demo.mynux".to_string());
        }
        let mut reg = SourceRegistry::new();
        reg.add("demo.mynux", "let a = 1\nlet b = -\"x\"\nlet c = 3\n");
        let text = render_error(&err, &reg);
        assert!(text.contains("TypeError: bad operand"));
        assert!(text.contains("demo.mynux:2:5"));
        assert!(text.contains("let b = -\"x\""));
        assert!(text.contains("    ^"));
    }
}
