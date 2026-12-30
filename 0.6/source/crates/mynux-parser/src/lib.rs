//! Recursive-descent parser for Mynux 0.3.
//!
//! The parser drives the lexer tokens in one pass.  Language keywords are
//! recognised only at statement / declaration positions; all other command
//! words stay command names and are resolved later by the runtime.

use std::collections::HashSet;

use mynux_ast::*;
use mynux_lexer::{lex, LexError, Token, TokenKind};

mod generics;
mod semantics;
mod static_check;

pub use static_check::{
    check_program as static_check_program,
    check_program_with_imports as static_check_program_with_imports,
    code_for_kind as static_code_for_kind, explain as static_explain, Severity as StaticSeverity,
    StaticDiagnostic,
};

#[derive(Clone, Debug)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
    /// Fatal errors (unsupported features, depth budget) must propagate even
    /// inside a declaration-vs-command disambiguation attempt; they are not
    /// rolled back to a raw Linux command line.
    pub fatal: bool,
}

impl ParseError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
            fatal: false,
        }
    }

    pub fn fatal(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
            fatal: true,
        }
    }
}

/// Unified recursion budget for the shared front-end.  Every nested context
/// (parenthesized expression, code block, command substitution, unary chain)
/// counts one layer; deeper input is reported as an ordinary parse diagnostic
/// instead of risking a stack overflow on the default thread stack.
pub const MAX_PARSE_DEPTH: usize = 512;

const DEPTH_LIMIT_MESSAGE: &str = "嵌套过深（超过 512 层）";

/// Span of a redirect token, used to point a diagnostic at the offending `>`.
fn redirect_span(r: &Redirect) -> Span {
    match r {
        Redirect::Out(_, s)
        | Redirect::Append(_, s)
        | Redirect::In(_, s)
        | Redirect::Err(_, s)
        | Redirect::ErrAppend(_, s)
        | Redirect::ErrToOut(s) => *s,
    }
}

pub fn parse_program(src: &str) -> Result<Program, Vec<ParseError>> {
    let tokens = match lex(src) {
        Ok(t) => t,
        Err(errs) => return Err(errs.into_iter().map(lex_to_parse).collect()),
    };
    let mut p = Parser::new(src, tokens);
    match p.parse_program_items() {
        Ok(mut program) => {
            semantics::normalize_program(&mut program)?;
            Ok(program)
        }
        Err(errors) => Err(errors),
    }
}

pub fn parse_command_line_fragment(src: &str) -> Result<CommandLine, Vec<ParseError>> {
    let tokens = match lex(src) {
        Ok(t) => t,
        Err(errs) => return Err(errs.into_iter().map(lex_to_parse).collect()),
    };
    let mut p = Parser::new(src, tokens);
    p.skip_newlines();
    if p.at_eof() {
        return Err(vec![ParseError::new("命令替换内容为空", p.peek().span)]);
    }
    let line = match p.parse_command_chain() {
        Ok(l) => l,
        Err(e) => return Err(vec![e]),
    };
    p.skip_newlines();
    if !p.at_eof() {
        return Err(vec![ParseError::new("命令替换后有多余内容", p.peek().span)]);
    }
    Ok(line)
}

fn lex_to_parse(e: LexError) -> ParseError {
    ParseError::new(e.message, e.span)
}

pub struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<ParseError>,
    loop_depth: usize,
    depth: usize,
    var_scopes: Vec<HashSet<String>>,
    callable_names: HashSet<String>,
}

/// Rollback point for a declaration-vs-command disambiguation attempt.
#[derive(Clone)]
struct ParseSnapshot {
    pos: usize,
    scopes: Vec<HashSet<String>>,
    loop_depth: usize,
    depth: usize,
    errors_len: usize,
}

/// RAII guard that releases one parse-depth layer when the enclosing
/// recursive context returns (success or error).  It holds a raw pointer to
/// the depth counter instead of a `&mut Parser` so the parser can keep using
/// `self` throughout the guarded body without borrow-checker interference.
struct DepthGuard {
    depth: *mut usize,
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        // Safety: the guard is created from `&mut self.depth` and lives only
        // for the duration of the enclosing parser method; the Parser is not
        // moved while the guard exists.
        unsafe {
            *self.depth = (*self.depth).saturating_sub(1);
        }
    }
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a str, tokens: Vec<Token>) -> Self {
        let mut callable_names = HashSet::new();
        for pair in tokens.windows(2) {
            if let TokenKind::Ident(k) = &pair[0].kind {
                if (k == "function" || k == "class") && !pair[0].glued {
                    if let TokenKind::Ident(name) = &pair[1].kind {
                        callable_names.insert(name.clone());
                    }
                }
            }
        }
        Self {
            src,
            tokens,
            pos: 0,
            errors: Vec::new(),
            loop_depth: 0,
            depth: 0,
            var_scopes: vec![HashSet::new()],
            callable_names,
        }
    }

    fn push_scope(&mut self, bindings: &[String]) {
        let mut set = HashSet::new();
        for b in bindings {
            set.insert(b.clone());
        }
        self.var_scopes.push(set);
    }

    fn pop_scope(&mut self) {
        if self.var_scopes.len() > 1 {
            self.var_scopes.pop();
        }
    }

    fn snapshot(&self) -> ParseSnapshot {
        ParseSnapshot {
            pos: self.pos,
            scopes: self.var_scopes.clone(),
            loop_depth: self.loop_depth,
            depth: self.depth,
            errors_len: self.errors.len(),
        }
    }

    fn restore(&mut self, snap: ParseSnapshot) {
        self.pos = snap.pos;
        self.var_scopes = snap.scopes;
        self.loop_depth = snap.loop_depth;
        self.depth = snap.depth;
        self.errors.truncate(snap.errors_len);
    }

    /// Check the shared recursion budget before entering a nested context.
    fn enter_depth(&mut self, span: Span) -> Result<(), ParseError> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(ParseError::fatal(DEPTH_LIMIT_MESSAGE, span));
        }
        self.depth += 1;
        Ok(())
    }

    /// RAII wrapper around [`enter_depth`](Self::enter_depth); the layer is
    /// released automatically when the guard goes out of scope.
    fn depth_guard(&mut self, span: Span) -> Result<DepthGuard, ParseError> {
        self.enter_depth(span)?;
        Ok(DepthGuard {
            depth: &mut self.depth,
        })
    }

    /// Try to parse a declaration.  Only a complete, well-formed statement at
    /// a statement boundary is kept as a declaration; anything else rolls
    /// back and is interpreted as a raw Linux command line.  This keeps a
    /// leading keyword from shadowing an identically named external command
    /// or shell builtin.
    fn try_declaration<F>(&mut self, decl: F) -> Result<Stmt, ParseError>
    where
        F: FnOnce(&mut Self) -> Result<Stmt, ParseError>,
    {
        let snap = self.snapshot();
        let mut decl_error: Option<ParseError> = None;
        let committed = match decl(self) {
            Ok(stmt) if self.at_stmt_end() => Some(stmt),
            Ok(_) => None,
            // Fatal diagnostics (unsupported features, depth budget) must not
            // be rolled back to a raw command line.
            Err(e) if e.fatal => return Err(e),
            Err(e) => {
                decl_error = Some(e);
                None
            }
        };
        match committed {
            Some(stmt) => Ok(stmt),
            None => {
                self.restore(snap);
                let fallback = self.parse_command_chain();
                // A declaration keyword can legitimately be an external command
                // name, so the fallback is kept — but only when it consumes the
                // whole statement.  If tokens are left over (typically the `{`
                // that opens the declaration's body) the fallback merely matched
                // a prefix, and reporting its own "语句末尾有多余内容 '{'" would
                // hide the real error found inside the declaration.
                let fallback_ok = matches!(&fallback, Ok(_)) && self.at_stmt_end();
                if fallback_ok {
                    let line = fallback.expect("checked above");
                    return Ok(Stmt::Command {
                        span: line.span,
                        line,
                    });
                }
                Err(match (decl_error, fallback) {
                    (Some(de), _) => de,
                    (None, Ok(_)) => ParseError::new("声明之后还有多余内容", self.peek().span),
                    (None, Err(e)) => e,
                })
            }
        }
    }

    fn declare_var(&mut self, name: &str) {
        if let Some(scope) = self.var_scopes.last_mut() {
            scope.insert(name.to_string());
        }
    }

    /// Reject a language keyword used as a bound name (ISS-P0-06).
    /// The error is fatal: a declaration/parameter/field/method/match binding
    /// name position cannot roll back to a raw Linux command line when the name
    /// is a keyword.
    fn reject_keyword_name(&self, name: &str, span: Span, what: &str) -> Result<(), ParseError> {
        if is_keyword_name(name) {
            Err(ParseError::fatal(
                format!("{} 不能使用关键字 '{}' 作为名字", what, name),
                span,
            ))
        } else {
            Ok(())
        }
    }

    fn is_declared_var(&self, name: &str) -> bool {
        self.var_scopes.iter().rev().any(|s| s.contains(name))
    }

    // ------------------------------------------------------------------
    // token helpers
    // ------------------------------------------------------------------

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        let idx = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn check(&self, kind: &TokenKind) -> bool {
        std::mem::discriminant(self.peek_kind()) == std::mem::discriminant(kind)
    }

    fn is_ident(&self, name: &str) -> bool {
        matches!(self.peek_kind(), TokenKind::Ident(s) if s == name)
    }

    #[allow(dead_code)]
    fn is_ident_at(&self, n: usize, name: &str) -> bool {
        matches!(&self.peek_n(n).kind, TokenKind::Ident(s) if s == name)
    }

    fn eat_ident(&mut self, name: &str) -> bool {
        if self.is_ident(name) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek_kind(), TokenKind::Newline) {
            self.advance();
        }
    }

    fn expect_kind(&mut self, kind: &TokenKind, msg: &str) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.advance())
        } else {
            Err(ParseError::new(msg.to_string(), self.peek().span))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<(String, Span), ParseError> {
        let tok = self.peek().clone();
        if let TokenKind::Ident(name) = tok.kind {
            self.advance();
            Ok((name, tok.span))
        } else {
            Err(ParseError::new(format!("需要{}", what), tok.span))
        }
    }

    fn at_stmt_end(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Newline | TokenKind::Eof | TokenKind::RBrace | TokenKind::RParen
        )
    }

    fn expect_stmt_end(&mut self) -> Result<(), ParseError> {
        match self.peek_kind() {
            TokenKind::Newline => {
                self.advance();
                Ok(())
            }
            TokenKind::Eof | TokenKind::RBrace => Ok(()),
            _ => Err(ParseError::new(
                format!("语句末尾有多余内容 {}", self.token_desc(self.peek())),
                self.peek().span,
            )),
        }
    }

    fn token_desc(&self, tok: &Token) -> String {
        match &tok.kind {
            TokenKind::Newline => "换行".into(),
            TokenKind::Eof => "文件结尾".into(),
            TokenKind::Ident(s) => format!("'{}'", s),
            TokenKind::Number(s) => format!("'{}'", s),
            TokenKind::StringSingle(_) | TokenKind::StringDouble(_) => "字符串".into(),
            TokenKind::Var(n) => format!("'${}'", n),
            TokenKind::Dollar => "'$'".into(),
            TokenKind::DollarLParen => "'$('".into(),
            TokenKind::LParen => "'('".into(),
            TokenKind::RParen => "')'".into(),
            TokenKind::LBrace => "'{'".into(),
            TokenKind::RBrace => "'}'".into(),
            TokenKind::Pipe => "'|'".into(),
            TokenKind::OrOr => "'||'".into(),
            TokenKind::AndAnd => "'&&'".into(),
            TokenKind::Amp => "'&'".into(),
            TokenKind::Semi => "';'".into(),
            TokenKind::Gt => "'>'".into(),
            TokenKind::GtGt => "'>>'".into(),
            TokenKind::Lt => "'<'".into(),
            TokenKind::RedirectErr => "'2>'".into(),
            TokenKind::RedirectErrAppend => "'2>>'".into(),
            TokenKind::RedirectErrToOut => "'2>&1'".into(),
            TokenKind::Plus => "'+'".into(),
            TokenKind::Minus => "'-'".into(),
            TokenKind::Star => "'*'".into(),
            TokenKind::Slash => "'/'".into(),
            TokenKind::Percent => "'%'".into(),
            TokenKind::EqEq => "'=='".into(),
            TokenKind::NotEq => "'!='".into(),
            TokenKind::GtEq => "'>='".into(),
            TokenKind::LtEq => "'<='".into(),
            TokenKind::Assign => "'='".into(),
            TokenKind::Bang => "'!'".into(),
            TokenKind::Dot => "'.'".into(),
            TokenKind::Ellipsis => "'...'".into(),
            TokenKind::Colon => "':'".into(),
            TokenKind::Comma => "','".into(),
            TokenKind::Question => "'?'".into(),
            TokenKind::Tilde => "'~'".into(),
            TokenKind::LBracket => "'['".into(),
            TokenKind::RBracket => "']'".into(),
            TokenKind::Escaped(c) => format!("'\\{}'", c),
            TokenKind::Symbol(c) => format!("'{}'", c),
        }
    }

    // ------------------------------------------------------------------
    // program / statements
    // ------------------------------------------------------------------

    fn parse_program_items(&mut self) -> Result<Program, Vec<ParseError>> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                break;
            }
            match self.parse_statement() {
                Ok(stmt) => {
                    if let Err(e) = self.expect_stmt_end() {
                        self.errors.push(e);
                        self.recover_to_next_line();
                        continue;
                    }
                    items.push(stmt);
                }
                Err(e) => {
                    self.errors.push(e);
                    self.recover_to_next_line();
                }
            }
        }
        if self.errors.is_empty() {
            Ok(Program { items })
        } else {
            Err(std::mem::take(&mut self.errors))
        }
    }

    fn recover_to_next_line(&mut self) {
        while !matches!(self.peek_kind(), TokenKind::Newline | TokenKind::Eof) {
            self.advance();
        }
        if matches!(self.peek_kind(), TokenKind::Newline) {
            self.advance();
        }
    }

    fn parse_statement(&mut self) -> Result<Stmt, ParseError> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Ident(name) => match name.as_str() {
                "let" => self.parse_let(false),
                "const" => self.parse_const(false),
                "set" => self.parse_set(),
                "function" => self.try_declaration(|p| p.parse_function(false, false)),
                "class" => self.try_declaration(|p| p.parse_class(false)),
                "interface" => self.try_declaration(|p| p.parse_interface(false)),
                "enum" => self.try_declaration(|p| p.parse_enum(false)),
                "type" => self.try_declaration(|p| p.parse_type_alias()),
                "pub" => self.try_declaration(|p| p.parse_pub()),
                "if" => self.parse_if(),
                "for" => self.parse_for(),
                "while" => self.parse_while(),
                "match" => self.parse_match(),
                "try" => self.parse_try(),
                "throw" => self.parse_throw(),
                "return" => self.parse_return(),
                "break" => {
                    let sp = self.advance().span;
                    if self.loop_depth == 0 {
                        return Err(ParseError::new("break 只能出现在 for/while 循环内", sp));
                    }
                    Ok(Stmt::Break { span: sp })
                }
                "continue" => {
                    let sp = self.advance().span;
                    if self.loop_depth == 0 {
                        return Err(ParseError::new("continue 只能出现在 for/while 循环内", sp));
                    }
                    Ok(Stmt::Continue { span: sp })
                }
                "module" => self.parse_module(),
                "import" => self.parse_import(),
                // `super.method ...` statement start is an expression statement;
                // a bare `super` alone keeps the Linux command fallback below.
                "super" if matches!(self.peek_n(1).kind, TokenKind::Dot) => {
                    let expr = self.parse_expression()?;
                    let sp = expr.span();
                    Ok(Stmt::Expr { expr, span: sp })
                }
                "async" => {
                    // `async function f(...) { ... }` is an async function
                    // declaration.  A bare `async ...` command line (not
                    // followed by `function`) keeps its original argv.
                    if matches!(self.peek_n(1).kind, TokenKind::Ident(ref s) if s == "function") {
                        self.advance(); // `async`
                        self.try_declaration(|p| p.parse_function(false, true))
                    } else {
                        let line = self.parse_command_chain()?;
                        Ok(Stmt::Command {
                            span: line.span,
                            line,
                        })
                    }
                }
                "capture" => {
                    let sp = self.advance().span;
                    let pipe = self.parse_pipeline(CaptureMode::Capture)?;
                    let line = CommandLine {
                        span: Span::merge(sp, pipe.span),
                        items: vec![ChainItem {
                            op: ChainOp::First,
                            background: false,
                            pipeline: pipe,
                        }],
                    };
                    Ok(Stmt::Command { line, span: sp })
                }
                "run" => {
                    let sp = self.advance().span;
                    let pipe = self.parse_pipeline(CaptureMode::Run)?;
                    let line = CommandLine {
                        span: Span::merge(sp, pipe.span),
                        items: vec![ChainItem {
                            op: ChainOp::First,
                            background: false,
                            pipeline: pipe,
                        }],
                    };
                    Ok(Stmt::Command { line, span: sp })
                }
                "command" | "shell" => {
                    let line = self.parse_command_chain()?;
                    Ok(Stmt::Command {
                        span: line.span,
                        line,
                    })
                }
                "else" | "case" | "default" | "catch" => Err(ParseError::new(
                    format!("'{}' 没有对应的前置语句", name),
                    tok.span,
                )),
                "true" | "false" | "null" => {
                    // A standalone literal at statement start is a command
                    // invocation (e.g. `true`, `false`), not a discarded
                    // expression statement.  Inside an expression (`if true`,
                    // `let x false`) the expression parser still yields Bool/Null.
                    let line = self.parse_command_chain()?;
                    Ok(Stmt::Command {
                        span: line.span,
                        line,
                    })
                }
                "not" | "and" | "or" => {
                    let expr = self.parse_expression()?;
                    let sp = expr.span();
                    Ok(Stmt::Expr { expr, span: sp })
                }
                _ => {
                    // If the first word is a variable declared in lexical
                    // scope, the statement is an expression statement (try
                    // expression first, fall back to a method command such as
                    // `user.greet "Bob"`).  Otherwise it is a command line.
                    if self.is_declared_var(name) {
                        let save = self.pos;
                        match self.parse_expression() {
                            Ok(expr) if self.at_stmt_end() => {
                                let sp = expr.span();
                                return Ok(Stmt::Expr { expr, span: sp });
                            }
                            Ok(_) => {}
                            // Fatal diagnostics (depth budget, unsupported
                            // features) must not be rolled back to a command.
                            Err(e) if e.fatal => return Err(e),
                            Err(_) => {}
                        }
                        self.pos = save;
                    }
                    let line = self.parse_command_chain()?;
                    Ok(Stmt::Command {
                        span: line.span,
                        line,
                    })
                }
            },
            TokenKind::Number(_) | TokenKind::Minus => {
                // A command name may start with digits (e.g. Linux `7z`), and a
                // leading `-` (e.g. `-5`) is likewise attempted as a command
                // rather than silently evaluated and discarded.  Glued
                // number+ident (e.g. `7z`) is still combined by the command
                // word parser.
                let line = self.parse_command_chain()?;
                Ok(Stmt::Command {
                    span: line.span,
                    line,
                })
            }
            TokenKind::StringSingle(_) | TokenKind::StringDouble(_) => {
                // A quoted executable path is a command name, just like an
                // unquoted path.  Expression strings still occur after `let`
                // and inside parentheses, where their own parsers handle
                // them before reaching statement dispatch.
                let line = self.parse_command_chain()?;
                Ok(Stmt::Command {
                    span: line.span,
                    line,
                })
            }
            TokenKind::LParen | TokenKind::Plus | TokenKind::DollarLParen => {
                let expr = self.parse_expression()?;
                let sp = expr.span();
                Ok(Stmt::Expr { expr, span: sp })
            }
            // External command paths and the `[` test command must be usable
            // without a `command` prefix (zero-rewrite Linux rule).
            TokenKind::Dot | TokenKind::Slash | TokenKind::Tilde | TokenKind::LBracket => {
                let line = self.parse_command_chain()?;
                Ok(Stmt::Command {
                    span: line.span,
                    line,
                })
            }
            TokenKind::LBrace => Err(ParseError::new("这里不能直接出现代码块", tok.span)),
            _ => Err(ParseError::new(
                format!("无法识别的语句开头 {}", self.token_desc(&tok)),
                tok.span,
            )),
        }
    }

    #[allow(dead_code)]
    fn next_is_expression_operator(&self) -> bool {
        matches!(
            self.peek_n(1).kind,
            TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Star
                | TokenKind::Slash
                | TokenKind::Percent
                | TokenKind::EqEq
                | TokenKind::NotEq
                | TokenKind::Lt
                | TokenKind::Gt
                | TokenKind::LtEq
                | TokenKind::GtEq
        ) || matches!(&self.peek_n(1).kind, TokenKind::Ident(s) if s == "and" || s == "or")
    }

    fn parse_pub(&mut self) -> Result<Stmt, ParseError> {
        let pub_tok = self.advance();
        let is_async = self.eat_ident("async");
        if self.is_ident("function") {
            return self.parse_function(true, is_async);
        }
        if self.is_ident("class") {
            return self.parse_class(true);
        }
        if self.is_ident("enum") {
            return self.parse_enum(true);
        }
        if self.is_ident("interface") {
            return self.parse_interface(true);
        }
        if self.is_ident("let") {
            return self.parse_let(true);
        }
        if self.is_ident("const") {
            return self.parse_const(true);
        }
        Err(ParseError::new(
            "pub 只能放在 function、class、interface、enum（或 let/const）声明前",
            pub_tok.span,
        ))
    }

    fn parse_let(&mut self, is_pub: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, name_sp) = self.expect_ident("变量名")?;
        self.reject_keyword_name(&name, name_sp, "变量")?;
        let mut span = Span::merge(kw.span, name_sp);
        let ty = self.parse_optional_type()?;
        if self.at_stmt_end() {
            return Err(ParseError::new("let 缺少初始值", self.peek().span));
        }
        let value = if self.is_ident("capture") {
            let cap = self.advance();
            let pipe = self.parse_pipeline(CaptureMode::Capture)?;
            span = Span::merge(span, Span::merge(cap.span, pipe.span));
            ValueSource::Command(pipe)
        } else if self.is_ident("run") {
            let run = self.advance();
            let pipe = self.parse_pipeline(CaptureMode::Run)?;
            span = Span::merge(span, Span::merge(run.span, pipe.span));
            ValueSource::Command(pipe)
        } else {
            // Guide 3.12: let value is an expression when the first word is a
            // literal, variable, '(', unary op or member access; otherwise it
            // is a command/pipeline.  We approximate the compile-time
            // declaration check with the parser's lexical variable table.
            let try_expr_first = self.let_value_starts_expression();
            let mut leftover_after_expr = false;
            let mut expr_error: Option<ParseError> = None;
            if try_expr_first {
                let save = self.pos;
                match self.parse_expression() {
                    Ok(expr) => {
                        if self.at_stmt_end() {
                            let sp = Span::merge(span, expr.span());
                            self.declare_var(&name);
                            return Ok(Stmt::Let {
                                name,
                                ty,
                                value: ValueSource::Expr(expr),
                                is_pub,
                                span: sp,
                            });
                        }
                        leftover_after_expr = true;
                    }
                    Err(e) => {
                        self.pos = save;
                        // Fatal diagnostics (depth budget, unsupported features,
                        // keyword declaration names) must not be rolled back to a
                        // command pipeline parse.  Non-fatal expression parse
                        // failures fall through to the pipeline retry below: a
                        // module-qualified shell call such as
                        // `collections.list (collections.list 1 2) (collections.list 3 4)`
                        // starts with a dotted identifier, which the expression
                        // scanner would otherwise misread as a member access.
                        if e.fatal {
                            return Err(e);
                        }
                        // A `(` right where the value should start is a
                        // parenthesised expression, not a command line.  Its
                        // diagnostic (e.g. the ambiguous `>` guard) is the real
                        // cause, so surface it instead of retrying as a pipeline.
                        if matches!(
                            self.tokens.get(save).map(|t| &t.kind),
                            Some(TokenKind::LParen)
                        ) {
                            return Err(e);
                        }
                        expr_error = Some(e);
                    }
                }
                self.pos = save;
            }
            if matches!(self.peek_kind(), TokenKind::Ident(_)) {
                let pipe_res = self.parse_pipeline(CaptureMode::None);
                match pipe_res {
                    Ok(pipe) if self.at_stmt_end() => {
                        // ISS-P0-06: a single bare unknown identifier as the let
                        // value is neither a declared binding/callable nor a
                        // parameter-bearing command call; reject it as a grammar
                        // error instead of silently falling through to a
                        // runtime "command not found".
                        if let Some(st) = pipe.stages.first() {
                            let bare_unknown = !st.name.contains('.')
                                && !self.is_declared_var(&st.name)
                                && !self.callable_names.contains(&st.name)
                                && !is_shell_command_name(&st.name)
                                && st.args.is_empty();
                            if bare_unknown {
                                return Err(ParseError::new(
                                    format!(
                                        "let 值 '{}' 既不是已声明变量/函数，也不是带参数的命令调用；表达式请放在括号内，或用 `capture`/`run` 引入命令管道",
                                        st.name
                                    ),
                                    st.span,
                                ));
                            }
                        }
                        let sp = Span::merge(span, pipe.span);
                        ValueSource::Command(pipe_into_span(pipe, sp))
                    }
                    Ok(pipe) => {
                        return Err(ParseError::new(
                            format!("let 值后有多余内容 {}", self.token_desc(self.peek())),
                            Span::merge(pipe.span, self.peek().span),
                        ));
                    }
                    Err(pipe_err) => return Err(pipe_err),
                }
            } else if leftover_after_expr {
                return Err(ParseError::new(
                    format!("let 值后有多余内容 {}", self.token_desc(self.peek())),
                    self.peek().span,
                ));
            } else {
                return Err(expr_error.unwrap_or_else(|| {
                    ParseError::new(
                        format!("let 值无效，遇到 {}", self.token_desc(self.peek())),
                        self.peek().span,
                    )
                }));
            }
        };
        if !self.at_stmt_end() {
            return Err(ParseError::new(
                format!("let 值后有多余内容 {}", self.token_desc(self.peek())),
                self.peek().span,
            ));
        }
        let sp = Span::merge(span, self.prev_span());
        self.declare_var(&name);
        Ok(Stmt::Let {
            name,
            ty,
            value,
            is_pub,
            span: sp,
        })
    }

    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.peek().span
        } else {
            self.tokens[self.pos - 1].span
        }
    }

    fn let_value_starts_expression(&self) -> bool {
        match self.peek_kind() {
            TokenKind::Number(_)
            | TokenKind::StringSingle(_)
            | TokenKind::StringDouble(_)
            | TokenKind::LParen
            | TokenKind::Minus
            | TokenKind::Plus
            | TokenKind::DollarLParen => true,
            TokenKind::Ident(n) => {
                // `await <expr>` always starts an expression in let/set value.
                if n == "await" {
                    return true;
                }
                if self.callable_names.contains(n) && !self.is_declared_var(n) {
                    // A declared function/class is a command word: `let x f -1`
                    // is a call, not the expression `f - 1`.
                    return false;
                }
                if matches!(
                    n.as_str(),
                    "true" | "false" | "null" | "not" | "self" | "status" | "last_job" | "args"
                ) || self.is_declared_var(n)
                {
                    return true;
                }
                match &self.peek_n(1).kind {
                    TokenKind::Plus
                    | TokenKind::Minus
                    | TokenKind::Star
                    | TokenKind::Slash
                    | TokenKind::Percent
                    | TokenKind::EqEq
                    | TokenKind::NotEq
                    | TokenKind::Lt
                    | TokenKind::Gt
                    | TokenKind::LtEq
                    | TokenKind::GtEq
                    | TokenKind::Dot
                    | TokenKind::Colon => true,
                    TokenKind::Ident(s) => s == "and" || s == "or",
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Reject generic argument lists (`List<Int>`, `C<T>`) at a type or
    /// declaration position that does not accept them in this version.
    fn reject_generic_args(&self, name_span: Span) -> Result<(), ParseError> {
        if matches!(self.peek_kind(), TokenKind::Lt) {
            Err(ParseError::fatal(
                "当前版本尚不支持泛型类型参数（如 List<Int>）",
                self.peek().span,
            ))
        } else {
            let _ = name_span;
            Ok(())
        }
    }

    /// Parse an optional declaration-level generic parameter list after a
    /// function/class name: `<T, U>`.  Returns an empty list when the next
    /// token is not `<`.  Generic parameters are erased at runtime; they are
    /// static-check metadata only.
    fn parse_generic_params(&mut self) -> Result<Vec<GenericParam>, ParseError> {
        if !self.check(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let _lt = self.advance();
        let mut params: Vec<GenericParam> = Vec::new();
        loop {
            let (name, span) = self.expect_ident("类型参数名")?;
            self.reject_keyword_name(&name, span, "类型参数")?;
            if params.iter().any(|p| p.name == name) {
                return Err(ParseError::fatal(
                    format!("类型参数 '{}' 重复声明", name),
                    span,
                ));
            }
            params.push(GenericParam { name, span });
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            break;
        }
        self.expect_kind(&TokenKind::Gt, "泛型参数列表需要用 '>' 闭合")?;
        Ok(params)
    }

    /// Speculatively parse a call-site type argument list `<Int, Text>` after
    /// a callable expression.  The list commits only when it closes with `>`
    /// and is immediately followed by `(`; otherwise the parser rolls back and
    /// the `<` is treated as the comparison operator.  Returns the parsed
    /// type arguments (empty on non-match), so no extra parentheses are
    /// needed to disambiguate `f<T>(x)` from `f < T`.
    fn try_parse_call_type_args(&mut self) -> Vec<TypeArg> {
        let snap = self.snapshot();
        if !self.check(&TokenKind::Lt) {
            return Vec::new();
        }
        self.advance();
        let mut args: Vec<TypeArg> = Vec::new();
        let mut ok = true;
        loop {
            match self.peek().clone() {
                Token {
                    kind: TokenKind::Ident(n),
                    span,
                    ..
                } => {
                    self.advance();
                    args.push(TypeArg { name: n, span });
                }
                _ => {
                    ok = false;
                    break;
                }
            }
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            break;
        }
        if !ok || !self.check(&TokenKind::Gt) {
            self.restore(snap);
            return Vec::new();
        }
        self.advance(); // '>'
        if !self.check(&TokenKind::LParen) {
            self.restore(snap);
            return Vec::new();
        }
        args
    }

    /// Parse a glued bare type-argument list `<Int, Text>` that is **not**
    /// followed by `(` — the command-first call form `f<Int> x`.  Commits only
    /// for a plain identifier list closed by `>` that is followed by an
    /// argument, a stage end or a newline; anything else rolls back so `<`
    /// keeps its input-redirect meaning.
    fn try_parse_bare_type_args(&mut self) -> Vec<TypeArg> {
        let snap = self.snapshot();
        if !self.check(&TokenKind::Lt) {
            return Vec::new();
        }
        self.advance();
        let mut args: Vec<TypeArg> = Vec::new();
        loop {
            match self.peek().clone() {
                Token {
                    kind: TokenKind::Ident(n),
                    span,
                    ..
                } if !matches!(n.as_str(), "true" | "false" | "null") => {
                    self.advance();
                    args.push(TypeArg { name: n, span });
                }
                _ => {
                    self.restore(snap);
                    return Vec::new();
                }
            }
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            break;
        }
        if !self.check(&TokenKind::Gt) {
            self.restore(snap);
            return Vec::new();
        }
        self.advance(); // '>'
                        // A type-argument list must be followed by arguments, the end of the
                        // stage, or a newline; `>` immediately followed by another word would
                        // mean the `<...>` was a redirect target expression.
        if self.check(&TokenKind::RParen) {
            self.restore(snap);
            return Vec::new();
        }
        args
    }

    fn parse_optional_type(&mut self) -> Result<Option<String>, ParseError> {
        if matches!(self.peek_kind(), TokenKind::Colon) {
            self.advance();
            let (ty, ty_span) = self.expect_ident("类型名")?;
            self.reject_generic_args(ty_span)?;
            Ok(Some(ty))
        } else {
            Ok(None)
        }
    }

    fn parse_const(&mut self, is_pub: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, name_sp) = self.expect_ident("常量名")?;
        self.reject_keyword_name(&name, name_sp, "常量")?;
        let ty = self.parse_optional_type()?;
        if self.at_stmt_end() {
            return Err(ParseError::new("const 缺少表达式", self.peek().span));
        }
        let expr = self.parse_expression()?;
        let sp = Span::merge(kw.span, expr.span());
        self.declare_var(&name);
        Ok(Stmt::Const {
            name,
            ty,
            value: expr,
            is_pub,
            span: sp,
        })
    }

    fn parse_set(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, name_sp) = self.expect_ident("赋值目标")?;
        // A dotted member receiver (`self.name`) keeps the receiver keyword;
        // only a plain keyword target is rejected.
        if !matches!(self.peek_kind(), TokenKind::Dot) {
            self.reject_keyword_name(&name, name_sp, "赋值目标")?;
        }
        let mut expr = Expr::Var(name, name_sp);
        let mut span = Span::merge(kw.span, name_sp);
        while matches!(self.peek_kind(), TokenKind::Dot) {
            self.advance();
            let (field, fsp) = self.expect_ident("字段名")?;
            expr = Expr::Member(Box::new(expr), field, fsp);
            span = Span::merge(span, fsp);
        }
        if self.at_stmt_end() {
            return Err(ParseError::new("set 缺少值", self.peek().span));
        }
        // A malformed `set` value is a hard grammar error: once the assignment
        // target commits, the declaration must not roll back to a raw command
        // line (which would surface a spurious `{`/`}` recovery span ahead of
        // the real `=` error).
        let value = match self.parse_expression() {
            Ok(v) => v,
            Err(e) => return Err(ParseError::fatal(e.message, e.span)),
        };
        span = Span::merge(span, value.span());
        let target = match &expr {
            Expr::Var(n, s) => AssignTarget::Var(n.clone(), *s),
            Expr::Member(_, _, _) => {
                // flatten only the last member for the AST assignment target
                let (base, field, fsp) = match expr_unwrap_member(expr) {
                    Some(v) => v,
                    None => return Err(ParseError::new("无效的赋值目标", span)),
                };
                AssignTarget::Member(Box::new(base), field, fsp)
            }
            _ => return Err(ParseError::new("无效的赋值目标", span)),
        };
        Ok(Stmt::Set {
            target,
            value,
            span,
        })
    }

    fn parse_function(&mut self, is_pub: bool, is_async: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance(); // function
        let (name, name_span) = self.expect_ident("函数名")?;
        self.reject_keyword_name(&name, name_span, "函数")?;
        let type_params = self.parse_generic_params()?;
        // The documented generic form `function f<T>(x:T) returns:T` writes the
        // parameter list in parentheses.  That is the single place the
        // command-first style is ambiguous, so the parenthesized form is
        // accepted as an alias for the ordinary space-separated list.
        let params = if self.check(&TokenKind::LParen) {
            self.parse_paren_params()?
        } else {
            self.parse_params()?
        };
        let returns = self.parse_returns()?;
        let saved_loop = self.loop_depth;
        self.loop_depth = 0;
        let bindings: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        let body = self.parse_block_with_bindings(&bindings)?;
        self.loop_depth = saved_loop;
        let span = Span::merge(kw.span, body.span);
        Ok(Stmt::Function(FunctionDef {
            name,
            params,
            returns,
            body,
            is_pub,
            span,
            type_params,
            is_async,
        }))
    }

    /// `(a:Int, b:Text)` parameter list: the parenthesized alias for the
    /// command-first `a:Int b:Text` form used by the documented generic syntax.
    fn parse_paren_params(&mut self) -> Result<Vec<Param>, ParseError> {
        let open = self.advance(); // '('
        let mut params = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            let (pname, pspan) = self.expect_ident("参数名")?;
            self.reject_keyword_name(&pname, pspan, "参数")?;
            let ty = self.parse_optional_type()?;
            params.push(Param {
                name: pname,
                ty,
                span: pspan,
            });
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            return Err(ParseError::new(
                "参数列表需要用 ',' 分隔，并用 ')' 闭合",
                open.span,
            ));
        }
        Ok(params)
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, ParseError> {
        let mut params = Vec::new();
        loop {
            match self.peek().clone() {
                Token {
                    kind: TokenKind::Ident(s),
                    span,
                    ..
                } => {
                    if s == "returns" && matches!(self.peek_n(1).kind, TokenKind::Colon) {
                        break;
                    }
                    if s == "returns" {
                        break;
                    }
                    // Stop if a block starts unexpectedly; valid params are identifiers.
                    self.advance();
                    self.reject_keyword_name(&s, span, "参数")?;
                    let ty = self.parse_optional_type()?;
                    params.push(Param { name: s, ty, span });
                }
                _ => break,
            }
        }
        Ok(params)
    }

    fn parse_returns(&mut self) -> Result<Option<String>, ParseError> {
        if self.is_ident("returns") && matches!(self.peek_n(1).kind, TokenKind::Colon) {
            self.advance();
            self.advance();
            let (ty, ty_span) = self.expect_ident("返回类型")?;
            self.reject_generic_args(ty_span)?;
            Ok(Some(ty))
        } else {
            Ok(None)
        }
    }

    fn parse_class(&mut self, is_pub: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance(); // class
        let (name, name_span) = self.expect_ident("类名")?;
        self.reject_keyword_name(&name, name_span, "类")?;
        let type_params = self.parse_generic_params()?;
        let extends = if self.eat_ident("extends") {
            // The parent may be a locally defined class or a module-qualified
            // class (`utils.Base`); the dotted form is resolved at runtime.
            let (parent, parent_span) = self.parse_dotted_name()?;
            self.reject_generic_args(parent_span)?;
            Some(parent)
        } else {
            None
        };
        let mut implements = Vec::new();
        if self.eat_ident("implements") {
            loop {
                let (iface, iface_span) = self.expect_ident("接口名")?;
                self.reject_generic_args(iface_span)?;
                implements.push(iface);
                if !matches!(self.peek_kind(), TokenKind::Comma) {
                    break;
                }
                self.advance();
            }
        }
        self.expect_kind(&TokenKind::LBrace, "class 后需要 '{'")?;
        let mut fields = Vec::new();
        let mut methods = Vec::new();
        let mut constructor = None;
        let mut seen_default = false;
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                let close = self.advance();
                let span = Span::merge(kw.span, close.span);
                return Ok(Stmt::Class(ClassDef {
                    name,
                    extends: extends.clone(),
                    implements: implements.clone(),
                    fields,
                    methods,
                    constructor,
                    is_pub,
                    span,
                    type_params,
                }));
            }
            if self.at_eof() {
                return Err(ParseError::new("class 缺少 '}'", self.peek().span));
            }
            let mut member_pub = false;
            if self.is_ident("pub") {
                self.advance();
                member_pub = true;
            }
            if self.is_ident("field") {
                let fkw = self.advance();
                let (fname, fspan) = self.expect_ident("字段名")?;
                self.reject_keyword_name(&fname, fspan, "字段")?;
                let (fty, fty_span) = self.expect_ident("字段类型")?;
                self.reject_generic_args(fty_span)?;
                if fields.iter().any(|f: &FieldDef| f.name == fname) {
                    return Err(ParseError::new(
                        format!("字段 '{}' 重复声明", fname),
                        fkw.span,
                    ));
                }
                fields.push(FieldDef {
                    name: fname,
                    ty: fty,
                    is_pub: member_pub,
                    span: fkw.span,
                });
                self.expect_stmt_end()?;
            } else if self.is_ident("constructor") {
                let ckw = self.advance();
                if constructor.is_some() {
                    return Err(ParseError::new("一个类只能有一个 constructor", ckw.span));
                }
                let params = self.parse_params()?;
                let saved_loop = self.loop_depth;
                self.loop_depth = 0;
                let bindings: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                let body = self.parse_block_with_bindings(&bindings)?;
                self.loop_depth = saved_loop;
                constructor = Some(ConstructorDef {
                    params,
                    body: body.clone(),
                    span: Span::merge(ckw.span, body.span),
                });
                self.expect_stmt_end()?;
            } else if self.is_ident("method") {
                let mkw = self.advance();
                let (mname, mspan) = self.expect_ident("方法名")?;
                self.reject_keyword_name(&mname, mspan, "方法")?;
                let type_params = self.parse_generic_params()?;
                let params = self.parse_params()?;
                let returns = self.parse_returns()?;
                let saved_loop = self.loop_depth;
                self.loop_depth = 0;
                let bindings: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
                let body = self.parse_block_with_bindings(&bindings)?;
                self.loop_depth = saved_loop;
                if methods.iter().any(|m: &FunctionDef| m.name == mname) {
                    return Err(ParseError::new(
                        format!("方法 '{}' 重复声明", mname),
                        mkw.span,
                    ));
                }
                let span = Span::merge(mkw.span, body.span);
                methods.push(FunctionDef {
                    name: mname,
                    params,
                    returns,
                    body,
                    is_pub: member_pub,
                    span,
                    type_params,
                    is_async: false,
                });
                self.expect_stmt_end()?;
            } else {
                return Err(ParseError::new(
                    format!(
                        "class 内需要 field/method/constructor，遇到 {}",
                        self.token_desc(self.peek())
                    ),
                    self.peek().span,
                ));
            }
            let _ = &mut seen_default;
        }
    }

    fn parse_interface(&mut self, is_pub: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, name_span) = self.expect_ident("接口名")?;
        self.reject_keyword_name(&name, name_span, "接口")?;
        self.reject_generic_args(name_span)?;
        let mut extends = Vec::new();
        if self.eat_ident("extends") {
            loop {
                let (parent, parent_span) = self.expect_ident("父接口名")?;
                self.reject_generic_args(parent_span)?;
                extends.push(parent);
                if !matches!(self.peek_kind(), TokenKind::Comma) {
                    break;
                }
                self.advance();
            }
        }
        let open = self.expect_kind(&TokenKind::LBrace, "interface 后需要 '{'")?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                let close = self.advance();
                return Ok(Stmt::Interface(InterfaceDef {
                    name,
                    extends,
                    methods,
                    is_pub,
                    span: Span::merge(kw.span, close.span),
                }));
            }
            if self.at_eof() {
                return Err(ParseError::new("interface 缺少 '}'", open.span));
            }
            let mkw = self.advance();
            if !matches!(mkw.kind, TokenKind::Ident(ref s) if s == "method") {
                return Err(ParseError::new(
                    "interface 内只能声明 method 签名",
                    mkw.span,
                ));
            }
            let (mname, _) = self.expect_ident("接口方法名")?;
            let params = self.parse_params()?;
            let returns = self.parse_returns()?;
            if methods.iter().any(|m: &FunctionDef| m.name == mname) {
                return Err(ParseError::new(
                    format!("接口方法 '{}' 重复声明", mname),
                    mkw.span,
                ));
            }
            let body = Block {
                stmts: Vec::new(),
                span: mkw.span,
            };
            methods.push(FunctionDef {
                name: mname,
                params,
                returns,
                body,
                is_pub: false,
                span: mkw.span,
                type_params: Vec::new(),
                is_async: false,
            });
            self.expect_stmt_end()?;
        }
    }

    fn parse_enum(&mut self, is_pub: bool) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, name_span) = self.expect_ident("枚举名")?;
        self.reject_keyword_name(&name, name_span, "枚举")?;
        self.reject_generic_args(name_span)?;
        self.expect_kind(&TokenKind::LBrace, "enum 后需要 '{'")?;
        let mut variants = Vec::new();
        let mut variant_params: Vec<Vec<String>> = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            if self.check(&TokenKind::RBrace) {
                let close = self.advance();
                if variants.is_empty() {
                    return Err(ParseError::new("enum 至少需要一个变体", kw.span));
                }
                self.declare_var(&name);
                return Ok(Stmt::Enum(EnumDef {
                    name,
                    variants,
                    variant_params,
                    is_pub,
                    span: Span::merge(kw.span, close.span),
                }));
            }
            let (variant, span) = self.expect_ident("枚举变体名")?;
            if variants.contains(&variant) {
                return Err(ParseError::new(
                    format!("枚举变体 '{}' 重复声明", variant),
                    span,
                ));
            }
            let params = self.parse_enum_payload_params()?;
            for p in &params {
                if params.iter().filter(|x| *x == p).count() > 1 {
                    return Err(ParseError::new(
                        format!("枚举变体 '{}' 的关联值参数 '{}' 重复声明", variant, p),
                        span,
                    ));
                }
            }
            variants.push(variant);
            variant_params.push(params);
        }
    }

    /// Parse the optional `(param, ...)` payload list after an enum variant.
    /// Returns an empty list when the variant carries no associated value.
    fn parse_enum_payload_params(&mut self) -> Result<Vec<String>, ParseError> {
        if !matches!(self.peek_kind(), TokenKind::LParen) {
            return Ok(Vec::new());
        }
        let open = self.advance();
        let mut params = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            let (p, _) = self.expect_ident("关联值参数名")?;
            params.push(p);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            return Err(ParseError::new(
                "枚举关联值参数列表需要用 ',' 分隔，并用 ')' 闭合",
                open.span,
            ));
        }
        Ok(params)
    }

    fn parse_type_alias(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, nspan) = self.expect_ident("类型别名")?;
        self.reject_keyword_name(&name, nspan, "类型别名")?;
        let (target, tspan) = self.expect_ident("目标类型")?;
        self.reject_generic_args(tspan)?;
        // A type alias commits as a declaration only when it does not shadow a
        // shell builtin/external command name.  An undeclared or cyclic target
        // still commits; cycle/undeclared checking lives in the semantics pass.
        // Anything else rolls back through `try_declaration` and runs as a raw
        // Linux command line (e.g. `type echo extra`), keeping the original
        // token/argv/meaning.
        if is_shell_command_name(&name) {
            return Err(ParseError::new(
                format!("类型别名 '{}' 遮蔽命令，按原命令处理", name),
                nspan,
            ));
        }
        let span = Span::merge(kw.span, kw.span);
        Ok(Stmt::TypeAlias(TypeAliasDef { name, target, span }))
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        self.parse_block_with_bindings(&[])
    }

    fn parse_block_with_bindings(&mut self, bindings: &[String]) -> Result<Block, ParseError> {
        let open = self.expect_kind(&TokenKind::LBrace, "代码块需要 '{'")?;
        let _guard = self.depth_guard(open.span)?;
        self.push_scope(bindings);
        let result = (|| -> Result<Block, ParseError> {
            let mut stmts = Vec::new();
            loop {
                self.skip_newlines();
                if self.check(&TokenKind::RBrace) {
                    let close = self.advance();
                    return Ok(Block {
                        stmts,
                        span: Span::merge(open.span, close.span),
                    });
                }
                if self.at_eof() {
                    return Err(ParseError::new("代码块缺少 '}'", open.span));
                }
                let stmt = self.parse_statement()?;
                self.expect_stmt_end()?;
                stmts.push(stmt);
            }
        })();
        self.pop_scope();
        result
    }

    fn parse_if(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let cond = self.parse_expression()?;
        let then_block = self.parse_block()?;
        let mut span = Span::merge(kw.span, then_block.span);
        let mut else_block = None;
        // Look ahead past newlines without consuming them unless an else exists.
        let mut j = self.pos;
        while matches!(
            self.tokens.get(j).map(|t| &t.kind),
            Some(TokenKind::Newline)
        ) {
            j += 1;
        }
        if matches!(self.tokens.get(j).map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "else") {
            self.pos = j;
            let else_tok = self.advance();
            self.skip_newlines();
            if self.is_ident("if") {
                // `else if` recurses through parse_if directly; count this
                // chain edge as one nesting layer alongside blocks and parens.
                let _guard = self.depth_guard(else_tok.span)?;
                let nested = self.parse_if()?;
                let nsp = stmt_span(&nested);
                let block = Block {
                    stmts: vec![nested],
                    span: Span::merge(else_tok.span, nsp),
                };
                span = Span::merge(span, block.span);
                else_block = Some(block);
            } else {
                let block = self.parse_block()?;
                span = Span::merge(span, block.span);
                else_block = Some(block);
            }
        }
        Ok(Stmt::If {
            cond,
            then_block,
            else_block,
            span,
        })
    }

    fn parse_for(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (var, _) = self.expect_ident("循环变量名")?;
        if !self.eat_ident("in") {
            return Err(ParseError::new(
                "for 语法为 for item in list { ... }",
                self.peek().span,
            ));
        }
        let iter = self.parse_expression()?;
        self.loop_depth += 1;
        let body = self.parse_block_with_bindings(&[var.clone()]);
        self.loop_depth -= 1;
        let body = body?;
        let span = Span::merge(kw.span, body.span);
        Ok(Stmt::For {
            var,
            iter,
            body,
            span,
        })
    }

    fn parse_while(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let cond = self.parse_expression()?;
        self.loop_depth += 1;
        let body = self.parse_block();
        self.loop_depth -= 1;
        let body = body?;
        let span = Span::merge(kw.span, body.span);
        Ok(Stmt::While { cond, body, span })
    }

    fn parse_match(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let subject = self.parse_expression()?;
        self.expect_kind(&TokenKind::LBrace, "match 后需要 '{'")?;
        let mut cases = Vec::new();
        let mut default = None;
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RBrace) {
                let close = self.advance();
                let span = Span::merge(kw.span, close.span);
                return Ok(Stmt::Match {
                    subject,
                    cases,
                    default,
                    span,
                });
            }
            if self.at_eof() {
                return Err(ParseError::new("match 缺少 '}'", kw.span));
            }
            if self.is_ident("case") {
                let ckw = self.advance();
                if default.is_some() {
                    return Err(ParseError::new("default 之后不能再出现 case", ckw.span));
                }
                let (pattern, bindings) = self.parse_match_pattern()?;
                let body = self.parse_block()?;
                let span = Span::merge(ckw.span, body.span);
                cases.push(MatchCase {
                    pattern,
                    bindings,
                    body,
                    span,
                });
            } else if self.is_ident("default") {
                let dkw = self.advance();
                if default.is_some() {
                    return Err(ParseError::new("match 只能有一个 default", dkw.span));
                }
                let block = self.parse_block()?;
                let _ = block.span;
                default = Some(block);
            } else {
                return Err(ParseError::new(
                    format!(
                        "match 内需要 case 或 default，遇到 {}",
                        self.token_desc(self.peek())
                    ),
                    self.peek().span,
                ));
            }
        }
    }

    /// Parse a match case pattern.  Besides plain expressions (literals, member
    /// equality), this recognizes enum payload patterns:
    ///
    /// - `Enum.Variant`        — qualified equality, no binding
    /// - `Enum.Variant(a, b)`  — qualified payload, bind `a`, `b`
    /// - `Variant(a, b)`       — bare variant, match by variant only
    fn parse_match_pattern(&mut self) -> Result<(Expr, Vec<String>), ParseError> {
        let tok = self.peek().clone();
        if let TokenKind::Ident(first) = &tok.kind {
            let dot_next = matches!(self.peek_n(1).kind, TokenKind::Dot) && self.peek_n(1).glued;
            let lpar_next = matches!(self.peek_n(1).kind, TokenKind::LParen);
            if dot_next {
                self.advance(); // Enum
                self.advance(); // Dot
                let (variant, vspan) = self.expect_ident("枚举变体名")?;
                let bindings = self.parse_match_bindings()?;
                let pat = Expr::Member(
                    Box::new(Expr::Var(first.clone(), tok.span)),
                    variant,
                    Span::merge(tok.span, vspan),
                );
                return Ok((pat, bindings));
            }
            if lpar_next {
                self.advance(); // Variant
                let bindings = self.parse_match_bindings()?;
                let pat = Expr::Member(
                    Box::new(Expr::Var(String::new(), tok.span)),
                    first.clone(),
                    tok.span,
                );
                return Ok((pat, bindings));
            }
        }
        let expr = self.parse_expression()?;
        Ok((expr, Vec::new()))
    }

    /// Parse the optional `(a, b, ...)` binding list after an enum payload
    /// pattern.  Returns an empty list for a plain variant pattern.
    fn parse_match_bindings(&mut self) -> Result<Vec<String>, ParseError> {
        if !matches!(self.peek_kind(), TokenKind::LParen) {
            return Ok(Vec::new());
        }
        let open = self.advance();
        let mut bindings = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            let (b, bsp) = self.expect_ident("绑定变量名")?;
            self.reject_keyword_name(&b, bsp, "绑定变量")?;
            bindings.push(b);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            return Err(ParseError::new(
                "match 绑定变量列表需要用 ',' 分隔，并用 ')' 闭合",
                open.span,
            ));
        }
        Ok(bindings)
    }

    fn parse_try(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let body = self.parse_block()?;
        let mut j = self.pos;
        while matches!(
            self.tokens.get(j).map(|t| &t.kind),
            Some(TokenKind::Newline)
        ) {
            j += 1;
        }
        if !matches!(self.tokens.get(j).map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "catch")
        {
            return Err(ParseError::new(
                "try 后需要 catch error { ... }",
                self.peek().span,
            ));
        }
        self.pos = j;
        self.advance(); // catch
        let (catch_var, _) = self.expect_ident("catch 错误变量名")?;
        let catch_block = self.parse_block_with_bindings(&[catch_var.clone()])?;
        let span = Span::merge(kw.span, catch_block.span);
        Ok(Stmt::Try {
            body,
            catch_var,
            catch_block,
            span,
        })
    }

    fn parse_throw(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        if self.at_stmt_end() {
            return Err(ParseError::new(
                "throw 缺少数值或错误表达式",
                self.peek().span,
            ));
        }
        let value = self.parse_expression()?;
        let span = Span::merge(kw.span, value.span());
        Ok(Stmt::Throw { value, span })
    }

    fn parse_return(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let value = if self.at_stmt_end() {
            None
        } else {
            Some(self.parse_expression()?)
        };
        let span = if let Some(v) = &value {
            Span::merge(kw.span, v.span())
        } else {
            kw.span
        };
        Ok(Stmt::Return { value, span })
    }

    fn parse_module(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, sp) = self.parse_hyphenated_dotted_name()?;
        Ok(Stmt::Module {
            name,
            span: Span::merge(kw.span, sp),
        })
    }

    fn parse_import(&mut self) -> Result<Stmt, ParseError> {
        let kw = self.advance();
        let (name, sp) = self.parse_hyphenated_dotted_name()?;
        if let Some(short) = name.rsplit('.').next() {
            self.declare_var(short);
        }
        Ok(Stmt::Import {
            name,
            span: Span::merge(kw.span, sp),
        })
    }

    /// module / import 名段允许连字符（`demo-core.core`，P1-15）：首段与
    /// 后续段都经 expect_hyphen_ident 并入 glued 的 `-标识符` 后缀。
    /// class extends 的父类名仍用纯标识符版 parse_dotted_name。
    fn parse_hyphenated_dotted_name(&mut self) -> Result<(String, Span), ParseError> {
        let (mut name, mut span) = self.expect_hyphen_ident("模块名")?;
        loop {
            if !matches!(self.peek_kind(), TokenKind::Dot) {
                break;
            }
            if self.peek().span.start != span.end && !self.peek().glued {
                break;
            }
            self.advance();
            let (seg, seg_sp) = self.expect_hyphen_ident("点分模块名的下一段")?;
            name.push('.');
            name.push_str(&seg);
            span = Span::merge(span, seg_sp);
        }
        Ok((name, span))
    }

    fn parse_dotted_name(&mut self) -> Result<(String, Span), ParseError> {
        let (first, first_sp) = self.expect_ident("模块名")?;
        let mut name = first;
        let mut span = first_sp;
        loop {
            if !matches!(self.peek_kind(), TokenKind::Dot) {
                break;
            }
            if self.peek().span.start != span.end && !self.peek().glued {
                break;
            }
            self.advance();
            let (seg, seg_sp) = self.expect_ident("点分模块名的下一段")?;
            name.push('.');
            name.push_str(&seg);
            span = Span::merge(span, seg_sp);
        }
        Ok((name, span))
    }

    /// 包名允许连字符（`import demo-core.core`，P1-15）：读取一个标识符并
    /// 把紧贴的 `-标识符` 后缀并入同一段。邻接用 span 判定（lexer 的 glued
    /// 标志只覆盖行续接）；空格分隔的 `-x` 不并入，表达式语句等非模块上下文
    /// 不受影响——本函数只在 module/import 段调用。
    fn expect_hyphen_ident(&mut self, what: &str) -> Result<(String, Span), ParseError> {
        let (mut name, mut span) = self.expect_ident(what)?;
        loop {
            let next = self.peek().clone();
            if next.kind != TokenKind::Minus {
                break;
            }
            // 只有与上一段零空格紧贴的 `-` 才属于名字段。
            if next.span.start != span.end {
                break;
            }
            // 只有后面零空格紧跟标识符才构成连字符名段，`a- 1` / `a--` 不在此列。
            let after = self.peek_n(1).clone();
            let TokenKind::Ident(seg) = after.kind else {
                break;
            };
            if after.span.start != next.span.end {
                break;
            }
            self.advance(); // '-'
            self.advance(); // ident
            name.push('-');
            name.push_str(&seg);
            span = Span::merge(span, after.span);
        }
        Ok((name, span))
    }

    // ------------------------------------------------------------------
    // expressions
    // ------------------------------------------------------------------

    fn parse_expression(&mut self) -> Result<Expr, ParseError> {
        self.parse_bp(0)
    }

    /// Infix operator with its right-binding power (higher = tighter).
    fn infix_binding(&self) -> Option<(BinOp, u8)> {
        let kind = self.peek_kind();
        if let TokenKind::Ident(name) = &kind {
            return match name.as_str() {
                "or" => Some((BinOp::Or, 1)),
                "and" => Some((BinOp::And, 2)),
                _ => None,
            };
        }
        match kind {
            TokenKind::EqEq => Some((BinOp::Eq, 3)),
            TokenKind::NotEq => Some((BinOp::Ne, 3)),
            TokenKind::Lt => Some((BinOp::Lt, 3)),
            TokenKind::Gt => Some((BinOp::Gt, 3)),
            TokenKind::LtEq => Some((BinOp::Le, 3)),
            TokenKind::GtEq => Some((BinOp::Ge, 3)),
            TokenKind::Plus => Some((BinOp::Add, 4)),
            TokenKind::Minus => Some((BinOp::Sub, 4)),
            TokenKind::Star => Some((BinOp::Mul, 5)),
            TokenKind::Slash => Some((BinOp::Div, 5)),
            TokenKind::Percent => Some((BinOp::Mod, 5)),
            _ => None,
        }
    }

    /// Precedence-climbing expression parser.  Folds the old per-precedence
    /// recursive layers into a single loop so nested parentheses consume far
    /// fewer stack frames per nesting level.
    fn parse_bp(&mut self, min_bp: u8) -> Result<Expr, ParseError> {
        let mut left = self.parse_prefix()?;
        while let Some((op, bp)) = self.infix_binding() {
            if bp < min_bp {
                break;
            }
            self.advance();
            let right = self.parse_bp(bp + 1)?;
            // Reject chained comparisons (`a < b < c`), matching the old grammar.
            if matches!(
                op,
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge
            ) && matches!(
                self.peek_kind(),
                TokenKind::EqEq
                    | TokenKind::NotEq
                    | TokenKind::Lt
                    | TokenKind::Gt
                    | TokenKind::LtEq
                    | TokenKind::GtEq
            ) {
                return Err(ParseError::new(
                    "不支持链式比较，请写成 a > 1 and a < 10",
                    self.peek().span,
                ));
            }
            let sp = Span::merge(left.span(), right.span());
            left = Expr::Binary(Box::new(left), op, Box::new(right), sp);
        }
        Ok(left)
    }

    fn parse_prefix(&mut self) -> Result<Expr, ParseError> {
        if self.is_ident("await") {
            let tok = self.advance();
            let _guard = self.depth_guard(tok.span)?;
            let inner = self.parse_bp(3)?;
            let sp = Span::merge(tok.span, inner.span());
            return Ok(Expr::Await(Box::new(inner), sp));
        }
        if self.is_ident("not") {
            let tok = self.advance();
            let _guard = self.depth_guard(tok.span)?;
            // `not` binds tighter than `and`/`or` but its operand is a full
            // comparison-level expression (matching the old grammar:
            // `not 1 == 2` means `not (1 == 2)`).
            let inner = self.parse_bp(3)?;
            let sp = Span::merge(tok.span, inner.span());
            return Ok(Expr::Unary(UnaryOp::Not, Box::new(inner), sp));
        }
        match self.peek_kind() {
            TokenKind::Minus => {
                let tok = self.advance();
                let _guard = self.depth_guard(tok.span)?;
                let inner = self.parse_prefix()?;
                let sp = Span::merge(tok.span, inner.span());
                Ok(Expr::Unary(UnaryOp::Neg, Box::new(inner), sp))
            }
            TokenKind::Plus => {
                let tok = self.advance();
                let _guard = self.depth_guard(tok.span)?;
                let inner = self.parse_prefix()?;
                let sp = Span::merge(tok.span, inner.span());
                Ok(Expr::Unary(UnaryOp::Pos, Box::new(inner), sp))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        let mut pending_type_args: Vec<TypeArg> = Vec::new();
        loop {
            match self.peek_kind() {
                TokenKind::Dot => {
                    pending_type_args = Vec::new();
                    self.advance();
                    let (field, fsp) = self.expect_ident("成员名")?;
                    let sp = Span::merge(expr.span(), fsp);
                    expr = Expr::Member(Box::new(expr), field, sp);
                }
                // Generic call-site type arguments: `f<Int>(x)`.  Commits only
                // when the `<...>` list closes and is followed by `(`;
                // otherwise `<` is the comparison operator.
                TokenKind::Lt => match &expr {
                    Expr::Member(_, _, _) | Expr::Var(_, _) => {
                        let args = self.try_parse_call_type_args();
                        if args.is_empty() {
                            break;
                        }
                        pending_type_args = args;
                    }
                    _ => break,
                },
                // `base[i]` indexing: element / character access.  Glued to the
                // base so `$a[0]` in command-argument position is never a
                // literal, and a non-glued `a [x]` stays a command word.
                TokenKind::LBracket => {
                    if self.peek().span.start != expr.span().end && !self.peek().glued {
                        break;
                    }
                    self.advance();
                    let idx = self.parse_expression()?;
                    self.expect_kind(&TokenKind::RBracket, "索引需要用 ']' 闭合")?;
                    let sp = Span::merge(expr.span(), self.prev_span());
                    expr = Expr::Index(Box::new(expr), Box::new(idx), sp);
                    pending_type_args = Vec::new();
                }
                // Parenthesized call sugar for member/qualified callables and
                // enum variants: `Result.Ok(42)`.  Plain `Var(...)` without a
                // member is left to the existing inline-command disambiguation.
                TokenKind::LParen => match &expr {
                    Expr::Member(_, _, _) | Expr::Var(_, _) => {
                        let call =
                            self.parse_paren_call(&expr, std::mem::take(&mut pending_type_args))?;
                        expr = call;
                    }
                    _ => break,
                },
                _ => break,
            }
        }
        Ok(expr)
    }

    /// Parse `callee(arg, ...)` after an already-parsed member/var expression.
    /// Produces an inline-command pipeline so the existing command argument
    /// evaluation and internal stage dispatch handle argument values.
    /// `type_args` carries explicit generic call-site type arguments (erased
    /// at runtime; consumed by the static generic check).
    fn parse_paren_call(
        &mut self,
        callee: &Expr,
        type_args: Vec<TypeArg>,
    ) -> Result<Expr, ParseError> {
        let lpar = self.advance();
        let mut args = Vec::new();
        loop {
            self.skip_newlines();
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            let e = self.parse_expression()?;
            args.push(Arg::Expr(e));
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.advance();
                continue;
            }
            if self.check(&TokenKind::RParen) {
                self.advance();
                break;
            }
            return Err(ParseError::new(
                "调用参数需要用 ',' 分隔，并用 ')' 闭合",
                lpar.span,
            ));
        }
        let name = match callee {
            Expr::Var(n, _) => n.clone(),
            Expr::Member(base, m, _) => match &**base {
                Expr::Var(n, _) => format!("{}.{}", n, m),
                _ => {
                    return Err(ParseError::new(
                        "暂不支持多级成员链上的括号调用，请先取到中间成员",
                        callee.span(),
                    ))
                }
            },
            _ => return Err(ParseError::new("此处不能使用括号调用", callee.span())),
        };
        let stage = CommandStage {
            name,
            args,
            redirects: Vec::new(),
            env_prefix: Vec::new(),
            force_external: false,
            span: Span::merge(lpar.span, callee.span()),
            type_args,
        };
        let span = Span::merge(lpar.span, callee.span());
        let pipe = Pipeline {
            mode: CaptureMode::None,
            stages: vec![stage],
            span,
        };
        Ok(Expr::InlineCommand(Box::new(pipe), span))
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Number(raw) => {
                self.advance();
                if raw.contains('.') {
                    let f: f64 = raw
                        .parse()
                        .map_err(|_| ParseError::new("无效的浮点数", tok.span))?;
                    Ok(Expr::Literal(Literal::Float(f), tok.span))
                } else {
                    let i: i64 = raw
                        .parse()
                        .map_err(|_| ParseError::new("整数超出 64 位范围", tok.span))?;
                    Ok(Expr::Literal(Literal::Int(i), tok.span))
                }
            }
            TokenKind::StringSingle(raw) => {
                self.advance();
                Ok(Expr::Literal(Literal::Text(raw.clone()), tok.span))
            }
            TokenKind::StringDouble(raw) => {
                self.advance();
                // A double-quoted string in expression position uses the same
                // interpolation grammar as a command argument (`${name}`,
                // `${name[index]}`, positionals, `$?` and nested
                // substitutions), but keeps language escape decoding (`\n`).
                if !raw.contains('$') {
                    return Ok(Expr::Literal(
                        Literal::Text(decode_lang_string(raw)),
                        tok.span,
                    ));
                }
                let parts = parse_interp_mode(raw, tok.span, InterpMode::Expression)?;
                if parts
                    .iter()
                    .all(|part| matches!(part, WordPart::Lit { .. }))
                {
                    let mut text = String::new();
                    for part in &parts {
                        if let WordPart::Lit { text: piece, .. } = part {
                            text.push_str(piece);
                        }
                    }
                    Ok(Expr::Literal(Literal::Text(text), tok.span))
                } else {
                    Ok(Expr::Interp(parts, tok.span))
                }
            }
            TokenKind::DollarLParen => {
                self.advance();
                let line = self.parse_command_substitution(tok.span)?;
                let sp = self.prev_span();
                Ok(Expr::CommandSubst(
                    Box::new(line),
                    Span::merge(tok.span, sp),
                ))
            }
            TokenKind::LParen => {
                self.advance();
                let expr = self.parse_paren_group(tok.span)?;
                Ok(expr)
            }
            TokenKind::Ident(name) => {
                self.advance();
                match name.as_str() {
                    "true" => Ok(Expr::Literal(Literal::Bool(true), tok.span)),
                    "false" => Ok(Expr::Literal(Literal::Bool(false), tok.span)),
                    "null" => Ok(Expr::Literal(Literal::Null, tok.span)),
                    // `super` is a contextual receiver: it resolves to the
                    // enclosing method's superclass at runtime, and only appears
                    // as `super.方法`.  A bare `super` is not a valid expression.
                    "super" => {
                        if matches!(self.peek_n(1).kind, TokenKind::Dot) {
                            Ok(Expr::Var("super".to_string(), tok.span))
                        } else {
                            Err(ParseError::new(
                                "super 不支持单独作为表达式使用：仅支持在子类方法内以 super.方法(...) 形式调用父类方法"
                                    .to_string(),
                                tok.span,
                            ))
                        }
                    }
                    "and" | "or" => Err(ParseError::new(
                        format!("'{}' 前面缺少左操作数", name),
                        tok.span,
                    )),
                    _ => Ok(Expr::Var(name.clone(), tok.span)),
                }
            }
            TokenKind::Var(name) => Err(ParseError::fatal(
                format!(
                    "表达式里引用变量直接写 {}，不要写 ${}（命令参数里才使用 $name）",
                    name, name
                ),
                tok.span,
            )),
            _ => Err(ParseError::new(
                format!("这里需要表达式，遇到 {}", self.token_desc(&tok)),
                tok.span,
            )),
        }
    }

    /// Parse one parenthesized group starting at `first_open`.
    ///
    /// Consecutive transparent paren layers (`((...(v)...))`) are collapsed in
    /// an explicit loop so a deep nest does not consume one parser frame per
    /// layer (ISS-P0-02 / g44-g45).  The collapse is speculative: a real
    /// grouping expression such as `((a + b) * c)` opens two parens but only
    /// the inner one belongs to the group, so when the closing run does not
    /// match the number of collapsed opens we roll back and parse a single
    /// layer.  Without this, valid grouping like `((2 + 3) * 4)` failed with
    /// "括号没有闭合".
    fn skip_newlines_before_rparen(&mut self) {
        let save = self.pos;
        self.skip_newlines();
        if !self.check(&TokenKind::RParen) {
            self.pos = save;
        }
    }

    fn parse_paren_group(&mut self, first_open: Span) -> Result<Expr, ParseError> {
        let _guard = self.depth_guard(first_open)?;
        // Position/depth immediately after the first '(' — the restart point for
        // the single-layer fallback below.
        let pos_after_first = self.pos;
        let depth_after_first = self.depth;
        let mut opens = vec![first_open];
        while self.check(&TokenKind::LParen) {
            let t = self.advance();
            self.enter_depth(t.span)?;
            opens.push(t.span);
        }
        if opens.len() > 1 {
            let save_pos = self.pos;
            let save_depth = self.depth;
            match self.parse_parenthesized_inner(first_open) {
                Ok(expr) => {
                    let mut span = expr.span();
                    let mut ok = true;
                    for _ in 0..opens.len() {
                        self.skip_newlines_before_rparen();
                        if self.check(&TokenKind::RParen) {
                            let close = self.advance();
                            span = Span::merge(span, close.span);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        return Ok(expr);
                    }
                }
                Err(e) if e.fatal => return Err(e),
                Err(_) => {}
            }
            // Not a transparent layer stack (e.g. `((a + b) * c)`): restart just
            // after the opening '(' and parse one ordinary grouping expression,
            // which re-enters this function for the inner layer.
            self.pos = pos_after_first;
            self.depth = depth_after_first;
            opens.truncate(1);
            let _ = (save_pos, save_depth);
        }
        let expr = self.parse_parenthesized_inner(first_open)?;
        let mut span = expr.span();
        for _ in 0..opens.len() {
            self.skip_newlines_before_rparen();
            let close = self.expect_kind(&TokenKind::RParen, "括号没有闭合，缺少 ')'")?;
            span = Span::merge(span, close.span);
        }
        Ok(expr)
    }

    /// Parse one already-opened parenthesized group.  Consecutive transparent
    /// paren layers are grouped by [`Self::parse_paren_group`] so a deep
    /// `((...(v)...))` does not consume one parser frame per layer (debug-stack
    /// budget, ISS-P0-02 / g44-g45).
    fn parse_parenthesized_inner(&mut self, open_span: Span) -> Result<Expr, ParseError> {
        self.skip_newlines();
        if self.is_ident("capture") {
            self.advance();
            let pipe = self.parse_pipeline(CaptureMode::Capture)?;
            let sp = Span::merge(open_span, pipe.span);
            Ok(Expr::CommandExpr(Box::new(pipe), sp))
        } else if self.is_ident("run") {
            self.advance();
            let pipe = self.parse_pipeline(CaptureMode::Run)?;
            let sp = Span::merge(open_span, pipe.span);
            Ok(Expr::CommandExpr(Box::new(pipe), sp))
        } else {
            if self.at_eof() {
                return Err(ParseError::new("括号内缺少表达式", self.peek().span));
            }
            // Known functions/classes (and builtins) look like command calls
            // inside parentheses, so `(f -1)` is a call with a negative
            // argument rather than the subtraction `f - 1`.
            let first_ident = match self.peek_kind() {
                TokenKind::Ident(n) => Some(n.clone()),
                _ => None,
            };
            if let Some(name) = &first_ident {
                if matches!(
                    name.as_str(),
                    "cd" | "echo" | "export" | "unset" | "exit" | "command" | "shell"
                ) {
                    return Err(ParseError::fatal(
                        format!(
                            "括号表达式不能隐式执行有副作用的命令 '{name}'；请改用 $(...) 捕获输出，或把命令移到括号外"
                        ),
                        self.peek().span,
                    ));
                }
                let is_builtin = matches!(name.as_str(), "pwd" | "read");
                if !self.is_declared_var(name) && (self.callable_names.contains(name) || is_builtin)
                {
                    let pipe = self.parse_pipeline(CaptureMode::None)?;
                    // `(f 5 > out.txt)`: the caller almost certainly meant a
                    // comparison, but a redirect parse would truncate the file.
                    // Reject it here too — this fast path bypasses the general
                    // guard further down.  `>` in a redirect position on the
                    // *first* stage of a parenthesised call is never intended.
                    if let Some(first) = pipe.stages.first() {
                        if let Some(r) = first.redirects.first() {
                            return Err(ParseError::new(
                                "括号内出现 '>' 无法判定是比较还是文件重定向；请写成 `((a > b))` 做比较，或把命令重定向写在括号外",
                                redirect_span(r),
                            ));
                        }
                    }
                    let sp = Span::merge(open_span, pipe.span);
                    return Ok(Expr::InlineCommand(Box::new(pipe), sp));
                }
            }
            // `(obj.method -5)` with a space before `-` and no space before
            // `5` is a command call with a negative literal argument.
            if let Some(_) = &first_ident {
                if self.is_declared_var(first_ident.as_ref().unwrap())
                    && matches!(self.peek_n(1).kind, TokenKind::Dot)
                    && matches!(self.peek_n(2).kind, TokenKind::Ident(_))
                {
                    let member_end = self.peek_n(2).span.end;
                    let sign_ok = matches!(self.peek_n(3).kind, TokenKind::Minus | TokenKind::Plus);
                    let num_ok = matches!(self.peek_n(4).kind, TokenKind::Number(_));
                    let rparen_ok = matches!(self.peek_n(5).kind, TokenKind::RParen);
                    let minus = self.peek_n(3).span;
                    let num = self.peek_n(4).span;
                    if sign_ok
                        && num_ok
                        && rparen_ok
                        && minus.start > member_end
                        && minus.end == num.start
                    {
                        let pipe = self.parse_pipeline(CaptureMode::None)?;
                        let sp = Span::merge(open_span, pipe.span);
                        return Ok(Expr::InlineCommand(Box::new(pipe), sp));
                    }
                }
            }
            // Try a pure expression first; if tokens remain before ')', parse
            // the content as an inline command (e.g. `(fact 5)` or
            // `(user.greet "Bob")`) whose last_value becomes the expression value.
            let save = self.pos;
            let save_depth = self.depth;
            match self.parse_expression() {
                Ok(expr) => {
                    self.skip_newlines();
                    if matches!(self.peek_kind(), TokenKind::RParen) {
                        return Ok(expr);
                    }
                }
                // Fatal diagnostics (depth budget, unsupported features and
                // shell-style variables in expressions) must not be rolled back
                // to an inline command parse.
                Err(e) if e.fatal => return Err(e),
                Err(_) => {}
            }
            self.pos = save;
            self.depth = save_depth;
            // An expression that ended at a comparison/redirect token means the
            // caller wrote a comparison such as `(f 5 > out.txt)`: re-reading
            // that `>` as a file redirect would silently truncate a file.  The
            // inline-command form cannot express a comparison here, so this is
            // a hard error rather than a guess.
            if matches!(self.peek_kind(), TokenKind::Gt | TokenKind::GtGt) {
                return Err(ParseError::new(
                    "括号内出现 '>' 无法判定是比较还是文件重定向；请写成 `((a > b))` 做比较，或把命令重定向写在括号外",
                    self.peek().span,
                ));
            }
            let pipe = self.parse_pipeline(CaptureMode::None)?;
            let sp = Span::merge(open_span, pipe.span);
            Ok(Expr::InlineCommand(Box::new(pipe), sp))
        }
    }

    fn parse_command_substitution(&mut self, open_span: Span) -> Result<CommandLine, ParseError> {
        let _guard = self.depth_guard(open_span)?;
        self.skip_newlines();
        if self.at_eof() {
            return Err(ParseError::new("$() 内缺少命令", open_span));
        }
        let line = self.parse_command_chain()?;
        self.skip_newlines();
        if !self.check(&TokenKind::RParen) {
            return Err(ParseError::new(
                "$() 缺少右括号 ')'",
                Span::merge(open_span, line.span),
            ));
        }
        self.advance();
        Ok(line)
    }

    // ------------------------------------------------------------------
    // commands, pipelines, arguments
    // ------------------------------------------------------------------

    fn parse_command_chain(&mut self) -> Result<CommandLine, ParseError> {
        let start = self.peek().span;
        let first = self.parse_pipeline(CaptureMode::None)?;
        let mut end = first.span;
        let mut items = vec![ChainItem {
            op: ChainOp::First,
            background: false,
            pipeline: first,
        }];
        loop {
            match self.peek_kind() {
                TokenKind::Semi => {
                    self.advance();
                    if self.at_chain_end() {
                        break;
                    }
                    let p = self.parse_pipeline(CaptureMode::None)?;
                    end = p.span;
                    items.push(ChainItem {
                        op: ChainOp::Always,
                        background: false,
                        pipeline: p,
                    });
                }
                TokenKind::AndAnd => {
                    self.advance();
                    self.skip_newlines();
                    let p = self.parse_pipeline(CaptureMode::None)?;
                    end = p.span;
                    items.push(ChainItem {
                        op: ChainOp::And,
                        background: false,
                        pipeline: p,
                    });
                }
                TokenKind::OrOr => {
                    self.advance();
                    self.skip_newlines();
                    let p = self.parse_pipeline(CaptureMode::None)?;
                    end = p.span;
                    items.push(ChainItem {
                        op: ChainOp::Or,
                        background: false,
                        pipeline: p,
                    });
                }
                TokenKind::Amp => {
                    self.advance();
                    if let Some(last) = items.last_mut() {
                        last.background = true;
                    }
                    if self.at_chain_end() {
                        break;
                    }
                    let p = self.parse_pipeline(CaptureMode::None)?;
                    end = p.span;
                    items.push(ChainItem {
                        op: ChainOp::Always,
                        background: false,
                        pipeline: p,
                    });
                }
                _ => break,
            }
        }
        Ok(CommandLine {
            items,
            span: Span::merge(start, end),
        })
    }

    fn at_chain_end(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Newline
                | TokenKind::Eof
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::Semi
        )
    }

    fn parse_pipeline(&mut self, mode: CaptureMode) -> Result<Pipeline, ParseError> {
        let mut stages = Vec::new();
        let first = self.parse_stage()?;
        let mut span = first.span;
        stages.push(first);
        while matches!(self.peek_kind(), TokenKind::Pipe) {
            self.advance();
            self.skip_newlines();
            let stage = self.parse_stage()?;
            span = Span::merge(span, stage.span);
            stages.push(stage);
        }
        Ok(Pipeline { mode, stages, span })
    }

    fn at_stage_end(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Newline
                | TokenKind::Eof
                | TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::Pipe
                | TokenKind::OrOr
                | TokenKind::AndAnd
                | TokenKind::Amp
                | TokenKind::Semi
                | TokenKind::LBrace
        )
    }

    /// Consume the second and later glued `[...]` of a chained word index.
    /// `$m[0][1]` used to stop after the first lookup and stringify the rest as
    /// literal text (`[1, 2][1]`); chaining now behaves like `Expr::Index`.
    fn parse_chained_word_indices(&mut self) -> Result<Vec<Expr>, ParseError> {
        let mut extra = Vec::new();
        while self.check(&TokenKind::LBracket)
            && (self.peek().span.start == self.prev_span().end || self.peek().glued)
        {
            self.advance();
            let idx = self.parse_expression()?;
            self.expect_kind(&TokenKind::RBracket, "索引需要用 ']' 闭合")?;
            extra.push(idx);
        }
        Ok(extra)
    }

    fn parse_stage(&mut self) -> Result<CommandStage, ParseError> {
        let start_span = self.peek().span;
        let mut env_prefix = Vec::new();
        while self.try_parse_env_assign(&mut env_prefix)? {}
        if self.at_stage_end() {
            // ISS-P0-05 仲裁：孤立 glued `NAME=value`（`x=1`）在命令位置保持
            // POSIX shell 变量赋值语义——解析为 env-only 阶段（运行期
            // EnvAssign），不产生空命令名阶段、不隐式绑定 Mynux Text 变量。
            // spaced `x = 1` 由下方按普通命令 + argv `=` `1` 分派，同样不被
            // 解释成语言赋值。
            if !env_prefix.is_empty() {
                let span = env_prefix
                    .iter()
                    .map(|a| a.span)
                    .fold(None, |acc, sp| match acc {
                        Some(prev) => Some(Span::merge(prev, sp)),
                        None => Some(sp),
                    })
                    .unwrap_or(self.peek().span);
                return Ok(CommandStage {
                    name: String::new(),
                    args: Vec::new(),
                    redirects: Vec::new(),
                    env_prefix,
                    force_external: false,
                    span,
                    type_args: Vec::new(),
                });
            }
            return Err(ParseError::new("管道阶段缺少命令名", self.peek().span));
        }
        let mut force_external = false;
        if self.is_ident("command") {
            let cmd_tok = self.advance();
            force_external = true;
            if self.at_stage_end() {
                return Err(ParseError::new("command 后需要外部命令名", cmd_tok.span));
            }
        }
        let (name, name_span) = self.parse_command_word()?;
        let mut args = Vec::new();
        let mut redirects = Vec::new();
        let mut type_args: Vec<TypeArg> = Vec::new();
        // Accept the conventional glued call spelling `f(1, 2)` in addition
        // to Mynux's command style `f 1 2`.  A spaced `f (1)` remains a normal
        // command argument and keeps shell grouping semantics.
        if matches!(self.peek_kind(), TokenKind::LParen)
            && (self.peek().span.start == name_span.end || self.peek().glued)
        {
            self.advance();
            if !self.check(&TokenKind::RParen) {
                loop {
                    let expr = self.parse_expression()?;
                    args.push(Arg::Expr(expr));
                    if self.check(&TokenKind::Comma) {
                        self.advance();
                        continue;
                    }
                    break;
                }
            }
            self.expect_kind(&TokenKind::RParen, "函数调用需要用 ')' 闭合")?;
            if matches!(self.peek_kind(), TokenKind::Ident(_))
                && matches!(self.peek_n(1).kind, TokenKind::LParen)
            {
                return Err(ParseError::new(
                    "括号调用后紧跟另一次括号调用；请用 ';' 或换行分隔",
                    self.peek().span,
                ));
            }
        }
        loop {
            if self.at_stage_end() {
                break;
            }
            match self.peek_kind().clone() {
                TokenKind::Gt => {
                    let tok = self.advance();
                    let target = self.parse_redirect_target("'>' 后缺少重定向目标")?;
                    redirects.push(Redirect::Out(target, tok.span));
                }
                TokenKind::GtGt => {
                    let tok = self.advance();
                    let target = self.parse_redirect_target("'>>' 后缺少重定向目标")?;
                    redirects.push(Redirect::Append(target, tok.span));
                }
                TokenKind::Lt => {
                    // Generic call-site type arguments `f<Int>(x)` take
                    // priority over the `<` input redirect; the speculative
                    // parser rolls back on any non-call list.
                    let generic = self.try_parse_call_type_args();
                    if !generic.is_empty() {
                        type_args = generic;
                        continue;
                    }
                    // Documented command-first call form `f<Int> x y` (no
                    // parentheses): a glued `<Ident,...>` right after a
                    // declared function/class name is a type-argument list, not
                    // an input redirect.  `cat <file` (spaced or non-callable)
                    // still redirects.
                    let glued_to_name =
                        self.peek().span.start == name_span.end || self.peek().glued;
                    if self.callable_names.contains(&name) && glued_to_name {
                        let generic = self.try_parse_bare_type_args();
                        if !generic.is_empty() {
                            type_args = generic;
                            continue;
                        }
                    }
                    let tok = self.advance();
                    let target = self.parse_redirect_target("'<' 后缺少输入文件")?;
                    redirects.push(Redirect::In(target, tok.span));
                }
                TokenKind::RedirectErr => {
                    let tok = self.advance();
                    let target = self.parse_redirect_target("'2>' 后缺少重定向目标")?;
                    redirects.push(Redirect::Err(target, tok.span));
                }
                TokenKind::RedirectErrAppend => {
                    let tok = self.advance();
                    let target = self.parse_redirect_target("'2>>' 后缺少重定向目标")?;
                    redirects.push(Redirect::ErrAppend(target, tok.span));
                }
                TokenKind::RedirectErrToOut => {
                    let tok = self.advance();
                    redirects.push(Redirect::ErrToOut(tok.span));
                }
                TokenKind::Ellipsis if matches!(self.peek_n(1).kind, TokenKind::Var(_)) => {
                    self.advance(); // ...
                    let vtok = self.advance();
                    let name = match vtok.kind {
                        TokenKind::Var(n) => n,
                        _ => unreachable!(),
                    };
                    let mut vref = VarRef {
                        name,
                        fields: Vec::new(),
                        is_status: false,
                        span: vtok.span,
                    };
                    let mut end = vtok.span;
                    while matches!(self.peek_kind(), TokenKind::Dot)
                        && (self.peek().span.start == end.end || self.peek().glued)
                    {
                        self.advance();
                        let (field, fsp) = self.expect_ident("字段名")?;
                        vref.fields.push(field);
                        end = fsp;
                    }
                    let expr = varref_to_expr(vref, Span::merge(vtok.span, end));
                    args.push(Arg::Spread(expr));
                }
                TokenKind::LParen => {
                    let open = self.advance();
                    let expr = self.parse_paren_group(open.span)?;
                    args.push(Arg::Expr(expr));
                    if matches!(self.peek_kind(), TokenKind::Ident(_))
                        && matches!(self.peek_n(1).kind, TokenKind::LParen)
                    {
                        return Err(ParseError::new(
                            "括号调用后紧跟另一次括号调用；请用 ';' 或换行分隔",
                            self.peek().span,
                        ));
                    }
                }
                TokenKind::StringDouble(raw) if name == "shell" => {
                    // The `shell "..."` escape hatch hands the string to the
                    // system shell verbatim: only unescape outer \" here so the
                    // shell still sees $HOME, $?, &&, pipes, etc.
                    let tok = self.advance();
                    let text = raw.replace("\\\"", "\"");
                    let w = Word {
                        parts: vec![WordPart::Lit { text, quoted: true }],
                        literal: None,
                        bare_ident: None,
                        quoted_any: true,
                        span: tok.span,
                    };
                    args.push(Arg::Word(w));
                }
                TokenKind::Star | TokenKind::Slash | TokenKind::Percent => {
                    // ISS-P0-06: a bare arithmetic operator at command-argument
                    // position is not a glob and not a valid argv word; an
                    // expression must be written inside parentheses.  A glued
                    // glob/path/pattern token such as `*.rs`, `/usr` or `%s`
                    // stays a plain shell argv word and keeps the zero-rewrite form.
                    let tok = self.peek().clone();
                    let next = self.peek_n(1);
                    let glued_next = matches!(
                        next.kind,
                        TokenKind::Ident(_)
                            | TokenKind::Number(_)
                            | TokenKind::Dot
                            | TokenKind::Slash
                            | TokenKind::Star
                            | TokenKind::Question
                            | TokenKind::LBracket
                            | TokenKind::RBracket
                            | TokenKind::Minus
                            | TokenKind::Plus
                            | TokenKind::Tilde
                    ) && (next.span.start == tok.span.end || next.glued);
                    if !glued_next {
                        return Err(ParseError::new(
                            "裸运算符不能作为命令参数；表达式请写在括号内，如 `((1 + 2) * 3)`",
                            tok.span,
                        ));
                    }
                    let word = self.parse_word_arg()?;
                    args.push(Arg::Word(word));
                }
                _ => {
                    let word = self.parse_word_arg()?;
                    args.push(Arg::Word(word));
                }
            }
        }
        let end_span = self.prev_span();
        Ok(CommandStage {
            name,
            args,
            redirects,
            env_prefix,
            force_external,
            span: Span::merge(start_span, Span::merge(name_span, end_span)),
            type_args,
        })
    }

    fn parse_redirect_target(&mut self, msg: &str) -> Result<Arg, ParseError> {
        if self.at_stage_end() {
            return Err(ParseError::new(msg, self.peek().span));
        }
        if matches!(self.peek_kind(), TokenKind::LParen | TokenKind::Ellipsis) {
            return Err(ParseError::new(msg, self.peek().span));
        }
        Ok(Arg::Word(self.parse_word_arg()?))
    }

    fn try_parse_env_assign(&mut self, out: &mut Vec<EnvAssign>) -> Result<bool, ParseError> {
        let t0 = self.peek().clone();
        let t1 = self.peek_n(1).clone();
        let name = match &t0.kind {
            TokenKind::Ident(n) => n.clone(),
            _ => return Ok(false),
        };
        if !matches!(t1.kind, TokenKind::Assign) || (t1.span.start != t0.span.end && !t1.glued) {
            return Ok(false);
        }
        self.advance(); // name
        self.advance(); // =
        let assign_end = t1.span.end;
        let value = if !self.at_stage_end()
            && !matches!(self.peek_kind(), TokenKind::LParen)
            && (self.peek().span.start == assign_end || self.peek().glued)
        {
            Arg::Word(self.parse_word_arg()?)
        } else {
            Arg::Word(Word {
                parts: Vec::new(),
                literal: Some(String::new()),
                bare_ident: None,
                quoted_any: false,
                span: Span::new(assign_end, assign_end, t0.span.line, t0.span.col),
            })
        };
        out.push(EnvAssign {
            name,
            value,
            span: Span::merge(t0.span, t1.span),
        });
        Ok(true)
    }

    fn parse_command_word(&mut self) -> Result<(String, Span), ParseError> {
        let tok = self.peek().clone();
        let start = tok.span;
        let mut name = String::new();
        let mut prev_end = start.start;
        let mut first = true;
        loop {
            let t = self.peek().clone();
            if !first && t.span.start != prev_end && !t.glued {
                break;
            }
            match &t.kind {
                TokenKind::Ident(s) => {
                    name.push_str(s);
                }
                TokenKind::Number(s) => name.push_str(s),
                TokenKind::Dot => name.push('.'),
                TokenKind::Minus => name.push('-'),
                TokenKind::Plus => name.push('+'),
                TokenKind::Slash => name.push('/'),
                TokenKind::Colon => name.push(':'),
                TokenKind::Escaped(c) => name.push(*c),
                TokenKind::Symbol(c) => name.push(*c),
                TokenKind::Question => name.push('?'),
                TokenKind::Tilde => name.push('~'),
                TokenKind::LBracket => name.push('['),
                TokenKind::RBracket => name.push(']'),
                TokenKind::Assign => name.push('='),
                TokenKind::StringSingle(raw) | TokenKind::StringDouble(raw) => {
                    if !first {
                        break;
                    }
                    // Quoted executable paths are valid shell command names.
                    name.push_str(raw);
                }
                TokenKind::Var(_) | TokenKind::Dollar | TokenKind::DollarLParen => {
                    if first {
                        return Err(ParseError::new(
                            "命令名不能是字符串、变量或命令替换",
                            t.span,
                        ));
                    }
                    break;
                }
                _ if t.is_structural() => break,
                _ => {
                    if first {
                        return Err(ParseError::new(
                            format!("无法识别的命令名 {}", self.token_desc(&t)),
                            t.span,
                        ));
                    }
                    break;
                }
            }
            if first {
                first = false;
            }
            prev_end = t.span.end;
            self.advance();
            if self.at_stage_end() {
                break;
            }
        }
        if name.is_empty() {
            return Err(ParseError::new("缺少命令名", start));
        }
        Ok((
            name,
            Span::merge(start, Span::new(prev_end, prev_end, start.line, start.col)),
        ))
    }

    fn parse_word_arg(&mut self) -> Result<Word, ParseError> {
        let start_span = self.peek().span;
        let mut parts: Vec<WordPart> = Vec::new();
        let mut quoted_any = false;
        let mut first = true;
        let mut prev_end = start_span.start;
        loop {
            let tok = self.peek().clone();
            if !first && tok.span.start != prev_end && !tok.glued {
                break;
            }
            if tok.is_structural() || matches!(tok.kind, TokenKind::LParen) {
                break;
            }
            match &tok.kind {
                TokenKind::StringSingle(raw) => {
                    parts.push(WordPart::Lit {
                        text: raw.clone(),
                        quoted: true,
                    });
                    quoted_any = true;
                    prev_end = tok.span.end;
                    self.advance();
                }
                TokenKind::StringDouble(raw) => {
                    let interp = parse_interp_mode(raw, tok.span, InterpMode::Command)?;
                    parts.extend(interp);
                    quoted_any = true;
                    prev_end = tok.span.end;
                    self.advance();
                }
                TokenKind::Var(name) => {
                    let raw_name = name.clone();
                    let (name, inline_indices) = split_var_inline_indices(&raw_name)
                        .map_err(|message| ParseError::new(message, tok.span))?;
                    self.advance();
                    let mut fields = Vec::new();
                    let vspan_start = tok.span;
                    let mut end = tok.span;
                    // A trailing `.field` is member access only when the
                    // variable is the first part of the word.  When it glues to
                    // a preceding literal (`pre$Y.post`), the dot and the rest
                    // stay plain text per shell concatenation rules.
                    if parts.is_empty() {
                        while matches!(self.peek_kind(), TokenKind::Dot)
                            && (self.peek().span.start == end.end || self.peek().glued)
                        {
                            self.advance();
                            let (field, fsp) = self.expect_ident("字段名")?;
                            fields.push(field);
                            end = fsp;
                        }
                    }
                    let vref = VarRef {
                        is_status: name == "?",
                        name,
                        fields,
                        span: Span::merge(tok.span, end),
                    };
                    if !inline_indices.is_empty() {
                        let mut raw_indices = inline_indices.into_iter();
                        let first_raw = raw_indices.next().expect("non-empty inline indices");
                        let index = parse_interp_index_expr(&first_raw, tok.span, None)?;
                        let mut extra = Vec::new();
                        for raw_index in raw_indices {
                            extra.push(parse_interp_index_expr(&raw_index, tok.span, None)?);
                        }
                        // Keep supporting `${m[0]}[1]`: brackets written after
                        // the closing brace continue the same access chain.
                        extra.extend(self.parse_chained_word_indices()?);
                        prev_end = self.prev_span().end;
                        parts.push(WordPart::Index {
                            base: vref,
                            index: Box::new(index),
                            extra,
                        });
                        first = false;
                        if self.at_stage_end() {
                            break;
                        }
                        continue;
                    }
                    // Glued `$v[...]` is an index access, not literal text: the
                    // shell-esque `$a[0]` form used to silently concatenate.
                    if self.check(&TokenKind::LBracket)
                        && (self.peek().span.start == end.end || self.peek().glued)
                    {
                        self.advance();
                        let idx = self.parse_expression()?;
                        self.expect_kind(&TokenKind::RBracket, "索引需要用 ']' 闭合")?;
                        prev_end = self.prev_span().end;
                        let extra = self.parse_chained_word_indices()?;
                        // Chained brackets advance the parser; keep prev_end
                        // glued to the last `]` so `$m[0][1]suffix` remains one
                        // word instead of splitting `suffix` into a new argument.
                        prev_end = self.prev_span().end;
                        parts.push(WordPart::Index {
                            base: vref,
                            index: Box::new(idx),
                            extra,
                        });
                        let _ = vspan_start;
                        first = false;
                        if self.at_stage_end() {
                            break;
                        }
                        continue;
                    }
                    parts.push(WordPart::Expand(vref));
                    prev_end = end.end;
                    let _ = vspan_start;
                }
                TokenKind::DollarLParen => {
                    let open = tok.span;
                    self.advance();
                    let line = self.parse_command_substitution(open)?;
                    let close_end = self.prev_span();
                    parts.push(WordPart::CmdSubst(Box::new(line)));
                    prev_end = close_end.end;
                }
                TokenKind::Escaped(c) => {
                    parts.push(WordPart::Lit {
                        text: c.to_string(),
                        quoted: true,
                    });
                    quoted_any = true;
                    prev_end = tok.span.end;
                    self.advance();
                }
                TokenKind::Dollar => {
                    parts.push(WordPart::Lit {
                        text: "$".into(),
                        quoted: false,
                    });
                    prev_end = tok.span.end;
                    self.advance();
                }
                _ => {
                    let raw = &self.src[tok.span.start..tok.span.end];
                    parts.push(WordPart::Lit {
                        text: raw.to_string(),
                        quoted: false,
                    });
                    prev_end = tok.span.end;
                    self.advance();
                }
            }
            first = false;
            if self.at_stage_end() {
                break;
            }
        }
        if parts.is_empty() {
            return Err(ParseError::new("缺少参数", start_span));
        }
        let literal = if parts.iter().all(|p| matches!(p, WordPart::Lit { .. })) {
            let mut s = String::new();
            for p in &parts {
                if let WordPart::Lit { text, .. } = p {
                    s.push_str(text);
                }
            }
            Some(s)
        } else {
            None
        };
        let bare_ident = if parts.len() == 1 {
            match &parts[0] {
                WordPart::Lit {
                    text,
                    quoted: false,
                } if is_identifier_like(text) => Some(text.clone()),
                _ => None,
            }
        } else {
            None
        };
        let end_span = self.prev_span();
        Ok(Word {
            parts,
            literal,
            bare_ident,
            quoted_any,
            span: Span::merge(start_span, end_span),
        })
    }

    // ------------------------------------------------------------------
    // double-quoted interpolation
    // ------------------------------------------------------------------

    fn parse_fragment_line(&self, inner: &str, outer: Span) -> Result<CommandLine, ParseError> {
        match parse_command_line_fragment(inner) {
            Ok(line) => Ok(line),
            Err(errs) => {
                let mut msg = errs
                    .first()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| "命令替换解析失败".into());
                msg = format!("双引号内的命令替换无效：{}", msg);
                Err(ParseError::new(msg, outer))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InterpMode {
    /// Command-argument double quotes: shell-style backslash handling and word
    /// splitting/globbing metadata.
    Command,
    /// Expression double quotes: language escape decoding, interpolation only.
    Expression,
}

fn parse_interp_mode(raw: &str, span: Span, mode: InterpMode) -> Result<Vec<WordPart>, ParseError> {
    // Parse the inside of a double quoted string into literal and expansion
    // parts.  Literal parts stay marked quoted so globbing is off.  Both
    // command arguments and expression strings use this grammar; only escape
    // handling differs (command strings are shell-like, expression strings
    // decode `\n`/`\t`/`\0` like other language strings).
    let mut parts: Vec<WordPart> = Vec::new();
    let mut lit = String::new();
    let mut i = 0usize;
    let bytes = raw.as_bytes();
    let flush = |lit: &mut String, parts: &mut Vec<WordPart>| {
        if !lit.is_empty() {
            parts.push(WordPart::Lit {
                text: std::mem::take(lit),
                quoted: true,
            });
        }
    };
    while i < raw.len() {
        let c = raw[i..].chars().next().unwrap();
        if c == '\\' {
            let next_start = i + 1;
            if next_start < raw.len() {
                let n = raw[next_start..].chars().next().unwrap();
                if mode == InterpMode::Command {
                    match n {
                        '"' => lit.push('"'),
                        '\\' => lit.push('\\'),
                        '$' => lit.push('$'),
                        '\n' => {}
                        '\r' => {
                            lit.push('\r');
                        }
                        other => {
                            lit.push('\\');
                            lit.push(other);
                        }
                    }
                } else {
                    // Must stay identical to `decode_lang_string`; a test locks
                    // this down because the two paths are easy to drift apart.
                    match n {
                        'n' => lit.push('\n'),
                        't' => lit.push('\t'),
                        'r' => lit.push('\r'),
                        '\\' => lit.push('\\'),
                        '"' => lit.push('"'),
                        '\'' => lit.push('\''),
                        '0' => lit.push('\0'),
                        '\n' => {}
                        other => lit.push(other),
                    }
                }
                i = next_start + n.len_utf8();
            } else {
                lit.push('\\');
                i += 1;
            }
            continue;
        }
        if c == '$' {
            if i + 1 < raw.len() && raw[i + 1..].starts_with('(') {
                flush(&mut lit, &mut parts);
                let inner_start = i + 2;
                let close = find_matching_paren(raw, inner_start)
                    .ok_or_else(|| ParseError::new("双引号内的 $() 缺少右括号 ')'", span))?;
                let inner = &raw[inner_start..close];
                let line = parse_interp_command_line(inner, span)?;
                parts.push(WordPart::CmdSubst(Box::new(line)));
                i = close + 1;
                continue;
            }
            let rest = &raw[i + 1..];
            if rest.starts_with('{') {
                flush(&mut lit, &mut parts);
                let content_start = i + 2;
                let close = find_matching_interp_brace(raw, content_start)
                    .ok_or_else(|| ParseError::new("双引号内的 ${...} 缺少右花括号 '}'", span))?;
                let content = &raw[content_start..close];
                let (var, mut indices) = parse_interp_braced_content(content, span, mode)?;
                i = close + 1;
                // Also accept the `${m[0]}[1]` spelling: further glued
                // brackets after the closing brace join the same chain.
                indices.extend(parse_chained_interp_indices(raw, &mut i, span, mode)?);
                if indices.is_empty() {
                    parts.push(WordPart::Expand(var));
                } else {
                    let mut chain = indices.into_iter();
                    let index = chain.next().expect("non-empty index chain");
                    parts.push(WordPart::Index {
                        base: var,
                        index: Box::new(index),
                        extra: chain.collect(),
                    });
                }
                continue;
            }
            if rest.starts_with('?') {
                flush(&mut lit, &mut parts);
                parts.push(WordPart::Expand(VarRef {
                    name: "?".into(),
                    fields: Vec::new(),
                    is_status: true,
                    span,
                }));
                i += 2;
                continue;
            }
            // Shell positionals inside "...": $0..$9, $@, $# (exactly one
            // character, so "$10" is $1 followed by a literal 0).
            if let Some(p) = rest.chars().next() {
                if p.is_ascii_digit() || p == '@' || p == '#' {
                    flush(&mut lit, &mut parts);
                    parts.push(WordPart::Expand(VarRef {
                        name: p.to_string(),
                        fields: Vec::new(),
                        is_status: false,
                        span,
                    }));
                    i += 1 + p.len_utf8();
                    continue;
                }
            }
            let first = rest.chars().next();
            if let Some(f) = first {
                if is_ident_start_char(f) {
                    flush(&mut lit, &mut parts);
                    let mut j = i + 1;
                    let mut name = String::new();
                    while j < raw.len() {
                        let ch = raw[j..].chars().next().unwrap();
                        if is_ident_continue_char(ch) {
                            name.push(ch);
                            j += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let mut fields = Vec::new();
                    while j < raw.len() && raw[j..].starts_with('.') {
                        if let Some(after_txt) = raw[j..].strip_prefix(".txt") {
                            if after_txt
                                .chars()
                                .next()
                                .map(|ch| !is_ident_continue_char(ch))
                                .unwrap_or(true)
                            {
                                break;
                            }
                        }
                        let after = j + 1;
                        if after < raw.len() {
                            let ch = raw[after..].chars().next().unwrap();
                            if is_ident_start_char(ch) {
                                let mut field = String::new();
                                let mut k = after;
                                while k < raw.len() {
                                    let c2 = raw[k..].chars().next().unwrap();
                                    if is_ident_continue_char(c2) {
                                        field.push(c2);
                                        k += c2.len_utf8();
                                    } else {
                                        break;
                                    }
                                }
                                fields.push(field);
                                j = k;
                                continue;
                            }
                        }
                        break;
                    }
                    // `.txt` is a common filename suffix; preserve it and any
                    // following extension as shell text. Existing object-field
                    // forms like `$result.code` remain member accesses.
                    if j < raw.len() && raw[j..].starts_with(".txt") {
                        let mut suffix_end = j + 4;
                        while suffix_end < raw.len() {
                            let ch = raw[suffix_end..].chars().next().unwrap();
                            if is_ident_continue_char(ch) || ch == '.' {
                                suffix_end += ch.len_utf8();
                            } else {
                                break;
                            }
                        }
                        let suffix = &raw[j..suffix_end];
                        parts.push(WordPart::Expand(VarRef {
                            name,
                            fields,
                            is_status: false,
                            span,
                        }));
                        lit.push_str(suffix);
                        i = suffix_end;
                        continue;
                    }
                    let var = VarRef {
                        name,
                        fields,
                        is_status: false,
                        span,
                    };
                    if j < raw.len() && raw[j..].starts_with('[') {
                        let index_start = j + 1;
                        let index_end =
                            find_matching_bracket(raw, index_start).ok_or_else(|| {
                                ParseError::new("双引号内的变量索引缺少右方括号 ']'", span)
                            })?;
                        let index = parse_interp_index_expr(
                            &raw[index_start..index_end],
                            span,
                            Some(mode),
                        )?;
                        i = index_end + 1;
                        let extra = parse_chained_interp_indices(raw, &mut i, span, mode)?;
                        parts.push(WordPart::Index {
                            base: var,
                            index: Box::new(index),
                            extra,
                        });
                    } else {
                        parts.push(WordPart::Expand(var));
                        i = j;
                    }
                    continue;
                }
            }
            lit.push('$');
            i += 1;
            continue;
        }
        lit.push(c);
        i += c.len_utf8();
    }
    flush(&mut lit, &mut parts);
    if parts.is_empty() {
        parts.push(WordPart::Lit {
            text: String::new(),
            quoted: true,
        });
    }
    let _ = bytes;
    Ok(parts)
}

fn parse_interp_var_ref(raw: &str, span: Span) -> Option<VarRef> {
    let mut segments = raw.split('.');
    let name = segments.next()?;
    if !is_identifier_like(name) {
        return None;
    }
    let mut fields = Vec::new();
    for field in segments {
        if !is_identifier_like(field) {
            return None;
        }
        fields.push(field.to_string());
    }
    Some(VarRef {
        name: name.to_string(),
        fields,
        is_status: false,
        span,
    })
}

/// Split a lexer `Var` payload such as `m[0][1]` into its base name and the
/// raw text of each top-level bracket group.  The lexer deliberately keeps the
/// groups glued to the variable so the parser can apply full expression parsing
/// to each index; nested brackets and quoted strings are handled here.
fn split_var_inline_indices(raw: &str) -> Result<(String, Vec<String>), String> {
    let Some(open) = raw.find('[') else {
        return Ok((raw.to_string(), Vec::new()));
    };
    if open == 0 {
        return Err("花括号变量索引缺少变量名".into());
    }
    let mut indices = Vec::new();
    let mut pos = open;
    while pos < raw.len() {
        if !raw[pos..].starts_with('[') {
            return Err("花括号变量索引后有无法识别的内容".into());
        }
        let end = find_matching_bracket(raw, pos + 1)
            .ok_or_else(|| "花括号变量索引缺少右方括号 ']'".to_string())?;
        indices.push(raw[pos + 1..end].to_string());
        pos = end + 1;
    }
    Ok((raw[..open].to_string(), indices))
}

/// Parse the inside of `${...}`: a variable/field reference followed by zero
/// or more fully bracketed index expressions (`items[0][1]`).
fn parse_interp_braced_content(
    content: &str,
    span: Span,
    outer_mode: InterpMode,
) -> Result<(VarRef, Vec<Expr>), ParseError> {
    let Some(open) = content.find('[') else {
        let var = parse_interp_var_ref(content, span)
            .ok_or_else(|| ParseError::new("双引号内的 ${...} 需要变量名或点分字段名", span))?;
        return Ok((var, Vec::new()));
    };
    let var = parse_interp_var_ref(&content[..open], span)
        .ok_or_else(|| ParseError::new("双引号内的 ${...} 需要变量名或点分字段名", span))?;
    let mut indices = Vec::new();
    let mut pos = open;
    while pos < content.len() {
        if !content[pos..].starts_with('[') {
            return Err(ParseError::new(
                "双引号内的 ${...} 在索引后有多余内容",
                span,
            ));
        }
        let index_start = pos + 1;
        let index_end = find_matching_bracket(content, index_start)
            .ok_or_else(|| ParseError::new("双引号内的变量索引缺少右方括号 ']'", span))?;
        indices.push(parse_interp_index_expr(
            &content[index_start..index_end],
            span,
            Some(outer_mode),
        )?);
        pos = index_end + 1;
    }
    Ok((var, indices))
}

/// Decode the outer double-quoted-string escape layer of an index expression
/// before it is lexed as standalone language code.  Otherwise a nested string
/// literal written as `\"ab\"` inside an outer string is seen as four literal
/// characters (length 4) instead of the two-character string `"ab"`.
fn decode_index_expression(raw: &str, mode: InterpMode) -> String {
    match mode {
        InterpMode::Expression => decode_lang_string(raw),
        InterpMode::Command => {
            let mut out = String::new();
            let mut chars = raw.chars().peekable();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('$') => out.push('$'),
                    Some('\n') => {}
                    Some('\r') => out.push('\r'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            }
            out
        }
    }
}

fn parse_interp_index_expr(
    raw: &str,
    span: Span,
    outer_mode: Option<InterpMode>,
) -> Result<Expr, ParseError> {
    let decoded = outer_mode.map(|mode| decode_index_expression(raw, mode));
    let raw = decoded.as_deref().unwrap_or(raw);
    let tokens = lex(raw).map_err(|errors| {
        ParseError::new(
            errors
                .first()
                .map(|error| error.message.clone())
                .unwrap_or_else(|| "双引号内的变量索引无效".into()),
            span,
        )
    })?;
    let mut parser = Parser::new(raw, tokens);
    let mut expr = parser
        .parse_expression()
        .map_err(|error| ParseError::new(error.message, span))?;
    if !parser.at_eof() {
        return Err(ParseError::new("双引号内的变量索引表达式无效", span));
    }
    // The index expression was lexed from a detached substring, so every node
    // span is relative to line 1 of that substring.  Leaving them that way made
    // a runtime/static error in `"v=$xs[(1 / 0)]"` point at line 1 of the file.
    // Anchor diagnostics to the outer string instead; the string's token span
    // is the only position that maps back to the real source without carrying
    // offsets through every interpolation branch.
    let fallback = Span::new(
        span.start,
        span.start.saturating_add(1),
        span.line,
        span.col,
    );
    rebase_expr_spans(&mut expr, fallback);
    Ok(expr)
}

fn rebase_expr_spans(expr: &mut Expr, fallback: Span) {
    match expr {
        Expr::Literal(_, span)
        | Expr::Var(_, span)
        | Expr::CommandSubst(_, span)
        | Expr::CommandExpr(_, span)
        | Expr::InlineCommand(_, span) => *span = fallback,
        Expr::Member(base, _, span) | Expr::Unary(_, base, span) | Expr::Await(base, span) => {
            *span = fallback;
            rebase_expr_spans(base, fallback);
        }
        Expr::Binary(left, _, right, span) => {
            *span = fallback;
            rebase_expr_spans(left, fallback);
            rebase_expr_spans(right, fallback);
        }
        Expr::Index(base, index, span) => {
            *span = fallback;
            rebase_expr_spans(base, fallback);
            rebase_expr_spans(index, fallback);
        }
        Expr::Interp(parts, span) => {
            *span = fallback;
            for part in parts {
                if let WordPart::Index { index, extra, .. } = part {
                    rebase_expr_spans(index, fallback);
                    for step in extra {
                        rebase_expr_spans(step, fallback);
                    }
                }
            }
        }
    }
}

/// Parse the second and later `[i]` of a chained index inside a double-quoted
/// interpolation string, advancing `i` past each one.
fn parse_chained_interp_indices(
    raw: &str,
    i: &mut usize,
    span: Span,
    outer_mode: InterpMode,
) -> Result<Vec<Expr>, ParseError> {
    let mut extra = Vec::new();
    while *i < raw.len() && raw[*i..].starts_with('[') {
        let index_start = *i + 1;
        let index_end = find_matching_bracket(raw, index_start)
            .ok_or_else(|| ParseError::new("双引号内的变量索引缺少右方括号 ']'", span))?;
        extra.push(parse_interp_index_expr(
            &raw[index_start..index_end],
            span,
            Some(outer_mode),
        )?);
        *i = index_end + 1;
    }
    Ok(extra)
}

/// Find the closing `}` of a `${...}` interpolation without stopping at a
/// brace that is inside a quoted string in the index expression.  Escaped
/// characters inside a quote are skipped with the quote's escape convention.
fn find_matching_interp_brace(s: &str, start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<char> = None;
    while i < s.len() {
        let c = s[i..].chars().next()?;
        if let Some(q) = quote {
            if c == '\\' {
                i += 1;
                if i < s.len() {
                    let next = s[i..].chars().next()?;
                    i += next.len_utf8();
                    // The backslash layer belongs to the outer string, so an
                    // escaped quote is the inner expression's closing quote.
                    if next == q {
                        quote = None;
                    }
                }
                continue;
            }
            if c == q {
                quote = None;
            }
            i += c.len_utf8();
            continue;
        }
        // Inside the raw body of a double-quoted interpolation, an inner quote
        // is written `\"`; treat it as opening an inner quoted string so
        // delimiters inside that string do not close the interpolation.
        if c == '\\' {
            i += 1;
            if i < s.len() {
                let next = s[i..].chars().next()?;
                i += next.len_utf8();
                if next == '\'' || next == '"' {
                    quote = Some(next);
                }
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                i += c.len_utf8();
            }
            '}' => return Some(i),
            _ => i += c.len_utf8(),
        }
    }
    None
}

fn find_matching_bracket(s: &str, start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut i = start;
    let mut quote: Option<char> = None;
    while i < s.len() {
        let c = s[i..].chars().next()?;
        if let Some(q) = quote {
            if c == '\\' {
                i += c.len_utf8();
                if i < s.len() {
                    let next = s[i..].chars().next()?;
                    i += next.len_utf8();
                    if next == q {
                        quote = None;
                    }
                }
                continue;
            }
            if c == q {
                quote = None;
            }
            i += c.len_utf8();
            continue;
        }
        if c == '\\' {
            // See find_matching_interp_brace: an outer-layer `\"` opens an
            // inner quoted string, so `]`/`}` inside it stays literal.
            i += 1;
            if i < s.len() {
                let next = s[i..].chars().next()?;
                i += next.len_utf8();
                if next == '\'' || next == '"' {
                    quote = Some(next);
                }
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                i += c.len_utf8();
            }
            '[' => {
                depth += 1;
                i += c.len_utf8();
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += c.len_utf8();
            }
            _ => i += c.len_utf8(),
        }
    }
    None
}

fn parse_interp_command_line(inner: &str, span: Span) -> Result<CommandLine, ParseError> {
    match parse_command_line_fragment(inner) {
        Ok(line) => Ok(line),
        Err(errs) => {
            let msg = errs
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "命令替换解析失败".into());
            Err(ParseError::new(
                format!("双引号内的命令替换无效：{}", msg),
                span,
            ))
        }
    }
}

fn find_matching_paren(s: &str, start: usize) -> Option<usize> {
    // start points just after "$("; depth starts at 1.
    let mut depth = 1usize;
    let mut i = start;
    while i < s.len() {
        let c = s[i..].chars().next()?;
        match c {
            '\\' => {
                i += 1;
                if i < s.len() {
                    let n = s[i..].chars().next()?;
                    i += n.len_utf8();
                }
            }
            '\'' => {
                i += 1;
                while i < s.len() {
                    let n = s[i..].chars().next()?;
                    i += n.len_utf8();
                    if n == '\'' {
                        break;
                    }
                }
            }
            '"' => {
                i += 1;
                while i < s.len() {
                    let n = s[i..].chars().next()?;
                    if n == '\\' {
                        i += 1;
                        if i < s.len() {
                            let m = s[i..].chars().next()?;
                            i += m.len_utf8();
                        }
                        continue;
                    }
                    i += n.len_utf8();
                    if n == '"' {
                        break;
                    }
                }
            }
            '(' => {
                depth += 1;
                i += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += c.len_utf8(),
        }
    }
    None
}

fn decode_lang_string(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('0') => out.push('\0'),
            Some('\n') => {}
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn is_ident_start_char(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn is_identifier_like(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if is_ident_start_char(c) => {}
        _ => return false,
    }
    chars.all(is_ident_continue_char)
}

/// Names that are always interpreted as shell builtins / external commands, so
/// a declaration using one as its name would shadow the original command.
/// Mirrors the resolver's builtin and shell-builtin lists.
fn is_shell_command_name(s: &str) -> bool {
    matches!(
        s,
        "cd" | "pwd"
            | "echo"
            | "read"
            | "export"
            | "unset"
            | "exit"
            | "command"
            | "shell"
            | "true"
            | "false"
            | "null"
            | "set"
            | "umask"
            | "alias"
            | "unalias"
            | "source"
            | "."
            | "jobs"
            | "bg"
            | "fg"
            | "trap"
            | "ulimit"
            | "shift"
            | "wait"
            | "hash"
            | "type"
            | "readonly"
            | "local"
            | "declare"
            | "typeset"
    )
}

/// Language keywords that may not appear as a bound name (variable, parameter,
/// function/class/interface/enum/type-alias name or match binding).  Mirrors
/// `mynux-resolver::KEYWORDS_02`; keep the two tables in sync.
fn is_keyword_name(name: &str) -> bool {
    matches!(
        name,
        "let"
            | "const"
            | "set"
            | "function"
            | "return"
            | "class"
            | "field"
            | "method"
            | "constructor"
            | "if"
            | "else"
            | "for"
            | "in"
            | "while"
            | "match"
            | "case"
            | "default"
            | "break"
            | "continue"
            | "module"
            | "import"
            | "pub"
            | "try"
            | "catch"
            | "throw"
            | "capture"
            | "run"
            | "command"
            | "shell"
            | "true"
            | "false"
            | "null"
            | "self"
            | "async"
            | "await"
    )
}

fn expr_unwrap_member(expr: Expr) -> Option<(Expr, String, Span)> {
    match &expr {
        Expr::Member(base, field, sp) => Some(((**base).clone(), field.clone(), *sp)),
        _ => None,
    }
}

fn varref_to_expr(v: VarRef, span: Span) -> Expr {
    let mut e = Expr::Var(v.name, span);
    for f in v.fields {
        e = Expr::Member(Box::new(e), f, span);
    }
    e
}

fn pipe_into_span(mut pipe: Pipeline, span: Span) -> Pipeline {
    pipe.span = span;
    pipe
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Const { span, .. }
        | Stmt::Set { span, .. }
        | Stmt::If { span, .. }
        | Stmt::For { span, .. }
        | Stmt::While { span, .. }
        | Stmt::Match { span, .. }
        | Stmt::Try { span, .. }
        | Stmt::Throw { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Module { span, .. }
        | Stmt::Import { span, .. }
        | Stmt::Expr { span, .. }
        | Stmt::Command { span, .. } => *span,
        Stmt::Function(f) => f.span,
        Stmt::Class(c) => c.span,
        Stmt::Interface(d) => d.span,
        Stmt::Enum(d) => d.span,
        Stmt::TypeAlias(d) => d.span,
    }
}

// silence unused warning for helper kept for future diagnostics
#[allow(dead_code)]
fn _unused_parse_fragment(p: &Parser, s: &str, sp: Span) -> Result<CommandLine, ParseError> {
    p.parse_fragment_line(s, sp)
}

#[cfg(test)]
mod tests;
