//! Structured runtime diagnostics: error categories, user-function call frames,
//! a source-text registry and the public diagnostic renderer.
//!
//! The diagnostic metadata is deliberately kept separate from the catch-visible
//! error value (`error.message` / `error.code`).  Rendering to a multi-line
//! human-readable report is the responsibility of the public [`render_error`]
//! API below; the tree-walk evaluator only records locations and frames.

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
            ErrorCategory::Internal => "内部错误",
        }
    }
}

/// One user function / constructor / method frame on the call stack.
///
/// Holds only plain owned data (strings and the [`Copy`] [`Span`]); there is
/// no `Rc`/`RefCell`, so an error can clone the whole frame list without
/// keeping lexical environments alive or creating reference cycles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    /// Function, method or constructor name.
    pub function: String,
    /// Source file / module label where the frame was defined, if known.
    pub file: Option<String>,
    /// Declaration span of the called function.
    pub span: Span,
    /// `true` for a class method or constructor frame.
    pub is_method: bool,
}

/// Registered source texts used by the renderer to print the offending source
/// line and caret.  Labels are file paths or module names; the runtime fills
/// this in via [`crate::Runtime::register_source`].
#[derive(Clone, Debug, Default)]
pub struct SourceRegistry {
    entries: Vec<(String, String)>,
}

impl SourceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (or replace) the source text for a label.
    pub fn add(&mut self, label: impl Into<String>, source: impl Into<String>) {
        let label = label.into();
        let source = source.into();
        if let Some(slot) = self.entries.iter_mut().find(|(l, _)| l == &label) {
            slot.1 = source;
        } else {
            self.entries.push((label, source));
        }
    }

    /// Look up the full source text for a label.
    pub fn source(&self, label: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, s)| s.as_str())
    }

    /// Return the trimmed text of the 1-based source line `line`, if present.
    pub fn line(&self, label: &str, line: u32) -> Option<&str> {
        let src = self.source(label)?;
        line_of(src, line)
    }
}

fn line_of(src: &str, line: u32) -> Option<&str> {
    if line == 0 {
        return None;
    }
    src.split('\n')
        .nth((line - 1) as usize)
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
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
        _ => err.message.as_str(),
    };
    out.push_str(&format!("{}: {}", category.label(), message));

    if let Some(d) = diag {
        if let Some(span) = d.span {
            let loc = d.file.clone().unwrap_or_else(|| "<unknown>".to_string());
            out.push_str(&format!("\n{}:{}:{}", loc, span.line, span.col));

            if let Some(src) = d.file.as_ref().and_then(|f| sources.source(f)) {
                if let Some(line_text) = line_of(src, span.line) {
                    let visual = line_text.replace('\t', "    ");
                    out.push_str(&format!("\n{}", visual));
                    let width = caret_width(span, src);
                    let col = span.col.saturating_sub(1) as usize;
                    let caret = " ".repeat(col) + &"^".repeat(width.max(1));
                    out.push_str(&format!("\n{}", caret));
                }
            }
        }

        for frame in &d.stack {
            let loc = frame
                .file
                .clone()
                .unwrap_or_else(|| "<unknown>".to_string());
            let kind = if frame.is_method {
                "method"
            } else {
                "function"
            };
            out.push_str(&format!(
                "\n  at {} {} ({}:{}:{})",
                kind, frame.function, loc, frame.span.line, frame.span.col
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
