//! Native backend diagnostics.
//!
//! The native backend deliberately fails loud and early on anything outside
//! its proven subset. `Unsupported` is reported to the top-level CLI, which is
//! responsible for falling back to the tree-walk / VM interpreter; the native
//! backend itself never silently substitutes a tree walk or VM execution.

use std::fmt;

/// Kind of a native backend error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The source uses a language feature outside the proven pure Int/Bool/Text
    /// subset (command, pipe, module, container, closure, exception, ...).
    Unsupported,
    /// Parser / static validation failure.
    Parse,
    /// Cranelift module / code-generation failure.
    Compile,
    /// A runtime fault detected by generated code (division / modulo by zero).
    Runtime,
}

/// A structured native backend error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeError {
    pub kind: ErrorKind,
    pub message: String,
}

impl NativeError {
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Unsupported,
            message: message.into(),
        }
    }

    pub fn parse(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Parse,
            message: message.into(),
        }
    }

    pub fn compile(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Compile,
            message: message.into(),
        }
    }

    pub fn runtime(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Runtime,
            message: message.into(),
        }
    }

    pub fn is_unsupported(&self) -> bool {
        self.kind == ErrorKind::Unsupported
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self.kind {
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::Parse => "parse",
            ErrorKind::Compile => "compile",
            ErrorKind::Runtime => "runtime",
        };
        write!(f, "[native:{label}] {}", self.message)
    }
}

impl std::error::Error for NativeError {}
