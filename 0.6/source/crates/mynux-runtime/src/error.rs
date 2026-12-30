use std::fmt;

use mynux_ast::Span;

use crate::diagnostics::{ErrorCategory, StackFrame};

/// Structured diagnostic metadata attached to a [`RuntimeError`].
///
/// This is separate from the catch-visible error object: when a `try/catch`
/// catches the error, only `message` and `code` are exposed to Mynux code;
/// the span, source location and call stack are never copied into
/// `error.message` and never surface as `error.code`.
#[derive(Clone, Debug, Default)]
pub struct Diagnostic {
    /// Error category derived from the constructor that produced the error.
    pub category: ErrorCategory,
    /// Offending source span, when the evaluator could record one.
    pub span: Option<Span>,
    /// Source file / module label for [`span`](Self::span), when known.
    pub file: Option<String>,
    /// User function / method / constructor frames, oldest first.
    pub stack: Vec<StackFrame>,
}

#[derive(Clone, Debug)]
pub struct RuntimeError {
    pub message: String,
    /// Error code exposed on the catchable error object (`error.code`).
    pub code: i64,
    /// Process exit code for an uncaught error (guide 6.10: type/parse errors
    /// use 2; ordinary runtime/command errors use 1).
    pub cli_code: i32,
    /// Structured diagnostic metadata.  `None` for internal errors raised
    /// without a recorded location; such errors keep working unchanged.
    pub diag: Option<Diagnostic>,
}

fn diag(category: ErrorCategory) -> Option<Diagnostic> {
    Some(Diagnostic {
        category,
        ..Diagnostic::default()
    })
}

impl RuntimeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 1,
            cli_code: 1,
            diag: diag(ErrorCategory::Runtime),
        }
    }

    pub fn with_code(message: impl Into<String>, code: i64) -> Self {
        Self {
            message: message.into(),
            code,
            cli_code: 1,
            diag: diag(ErrorCategory::Runtime),
        }
    }

    pub fn syntax_error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 2,
            cli_code: 2,
            diag: diag(ErrorCategory::SyntaxError),
        }
    }

    pub fn type_error(message: impl Into<String>) -> Self {
        Self {
            message: format!("TypeError: {}", message.into()),
            code: 1,
            cli_code: 2,
            diag: diag(ErrorCategory::TypeError),
        }
    }

    /// Entry-point diagnostic (no `main`, misspelled `main`).  Invalid program
    /// shape rather than a runtime fault: exits 2 like a syntax/type error.
    pub fn entry_error(message: impl Into<String>) -> Self {
        Self {
            message: format!("EntryError: {}", message.into()),
            code: 2,
            cli_code: 2,
            diag: diag(ErrorCategory::EntryError),
        }
    }

    pub fn command_error(message: impl Into<String>, code: i64) -> Self {
        Self {
            message: format!("CommandError: {}", message.into()),
            code,
            cli_code: 1,
            diag: diag(ErrorCategory::CommandError),
        }
    }

    /// Access the structured diagnostic metadata, if any.
    pub fn diagnostic(&self) -> Option<&Diagnostic> {
        self.diag.as_ref()
    }

    /// Mutable access to the structured diagnostic metadata, creating an
    /// empty one when the error currently has none.
    pub fn diagnostic_mut(&mut self) -> &mut Diagnostic {
        if self.diag.is_none() {
            self.diag = Some(Diagnostic::default());
        }
        self.diag.as_mut().unwrap()
    }

    /// Attach the nearest enclosing span and source file, but only when the
    /// error does not already carry one.  Errors raised deeper in the tree
    /// keep their own more precise location.
    pub fn note_location(&mut self, span: Option<Span>, file: Option<String>) {
        let d = self.diagnostic_mut();
        if d.span.is_none() {
            d.span = span;
        }
        if d.file.is_none() {
            d.file = file;
        }
    }

    /// Replace the recorded call stack (used at function entry/exit
    /// boundaries when an error escapes a user function).
    pub fn set_stack(&mut self, stack: Vec<StackFrame>) {
        self.diagnostic_mut().stack = stack;
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl From<String> for RuntimeError {
    fn from(s: String) -> Self {
        RuntimeError::new(s)
    }
}

impl From<&str> for RuntimeError {
    fn from(s: &str) -> Self {
        RuntimeError::new(s.to_string())
    }
}

impl std::error::Error for RuntimeError {}
