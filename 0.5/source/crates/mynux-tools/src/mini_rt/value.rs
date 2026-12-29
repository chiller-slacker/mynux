//! 子集解释器的值类型。
//!
//! 调试器 / profiler 当前只覆盖 Mynux 核心子集，值类型刻意保持最小：
//! Null / Bool / Int / Text。List、Object、Map、Enum、Native 等类型在本波
//! 不进入子集解释器，遇到时由上层报 Unsupported 而不是静默错算。

use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Text(String),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Bool",
            Value::Int(_) => "Int",
            Value::Text(_) => "Text",
        }
    }

    pub fn display(&self) -> String {
        match self {
            Value::Null => "null".to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Text(t) => t.clone(),
        }
    }

    pub fn truthy(&self) -> Result<bool, String> {
        match self {
            Value::Bool(b) => Ok(*b),
            other => Err(format!("条件必须是 Bool，实际是 {}", other.type_name())),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

/// 子集解释器执行错误。`span` 用于把位置回填到调试会话 / 诊断报告。
#[derive(Clone, Debug)]
pub struct ExecError {
    pub message: String,
    pub span: Option<mynux_ast::Span>,
}

impl ExecError {
    pub fn new(message: impl Into<String>, span: Option<mynux_ast::Span>) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(sp) => write!(f, "{} (line {}:{})", self.message, sp.line, sp.col),
            None => f.write_str(&self.message),
        }
    }
}
