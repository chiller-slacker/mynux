//! Tokenizer for Mynux 0.3.
//!
//! Mynux keeps Linux command lines in their original spelling, so the lexer
//! does not pre-classify command arguments.  It emits small tokens together
//! with exact byte spans; the parser re-joins adjacent tokens into shell
//! words when it is parsing a command line.

use mynux_ast::Span;

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Number(String),
    StringSingle(String),
    StringDouble(String),
    Var(String), // $name or $?
    Dollar,      // a lone '$'
    DollarLParen,
    Escaped(char),
    LParen,
    RParen,
    LBrace,
    RBrace,
    Pipe,
    OrOr,
    AndAnd,
    Amp,
    Semi,
    Gt,
    GtGt,
    Lt,
    RedirectErr,       // 2>
    RedirectErrAppend, // 2>>
    RedirectErrToOut,  // 2>&1
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    GtEq,
    LtEq,
    Assign,
    Bang,
    Dot,
    Ellipsis,
    Colon,
    Comma,
    Question,
    Tilde,
    LBracket,
    RBracket,
    Symbol(char),
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// True when this token is directly glued to the previous token across a
    /// line continuation (backslash-newline).  Spans still point at the real
    /// source bytes, so the parser needs this hint to rejoin the word.
    pub glued: bool,
}

#[derive(Clone, Debug)]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

pub fn lex(src: &str) -> Result<Vec<Token>, Vec<LexError>> {
    let mut lx = Lexer::new(src);
    // NUL bytes are not legal Mynux source.  Reject them up front so the
    // diagnostic is identical on every platform and every entry point that
    // shares this frontend, instead of surfacing as a stray Symbol token.
    if src.as_bytes().contains(&0u8) {
        lx.errors.push(LexError {
            message: "源码包含 NUL 字节".into(),
            span: Span::new(0, 0, 1, 1),
        });
        return Err(lx.errors);
    }
    let tokens = lx.run();
    if lx.errors.is_empty() {
        Ok(tokens)
    } else {
        Err(lx.errors)
    }
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    line: u32,
    col: u32,
    at_word_start: bool,
    pending_glue: bool,
    tokens: Vec<Token>,
    errors: Vec<LexError>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            line: 1,
            col: 1,
            at_word_start: true,
            pending_glue: false,
            tokens: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut it = self.rest().chars();
        it.next()?;
        it.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn span_from(&self, start: usize, line: u32, col: u32) -> Span {
        Span::new(start, self.pos, line, col)
    }

    fn push(&mut self, kind: TokenKind, start: usize, line: u32, col: u32) {
        let span = self.span_from(start, line, col);
        let glued = self.pending_glue;
        self.pending_glue = false;
        self.tokens.push(Token { kind, span, glued });
    }

    fn run(&mut self) -> Vec<Token> {
        // Accept a single leading UTF-8 BOM (U+FEFF); it is editor metadata,
        // not source syntax, and must not reach the parser as a stray symbol.
        if self.pos == 0 && self.peek() == Some('\u{FEFF}') {
            self.bump();
        }
        while let Some(ch) = self.peek() {
            match ch {
                ' ' | '\t' | '\r' => {
                    self.bump();
                    self.at_word_start = true;
                    self.pending_glue = false;
                }
                '\n' => {
                    let start = self.pos;
                    let (line, col) = (self.line, self.col);
                    self.bump();
                    self.push(TokenKind::Newline, start, line, col);
                    self.at_word_start = true;
                    self.pending_glue = false;
                }
                '\\' => {
                    // line continuation or escaped single character
                    let start = self.pos;
                    let (line, col) = (self.line, self.col);
                    let in_word = !self.at_word_start;
                    self.bump(); // backslash
                    match self.peek() {
                        Some('\n') => {
                            self.bump();
                            // A line continuation does not start a new word.
                            if in_word {
                                self.pending_glue = true;
                            }
                        }
                        Some('\r') => {
                            self.bump();
                            if self.peek() == Some('\n') {
                                self.bump();
                            }
                            if in_word {
                                self.pending_glue = true;
                            }
                        }
                        Some(other) => {
                            self.bump();
                            self.push(TokenKind::Escaped(other), start, line, col);
                            self.at_word_start = false;
                        }
                        None => {
                            self.errors.push(LexError {
                                message: "行尾反斜杠后没有可续行的内容".into(),
                                span: Span::new(start, self.pos, line, col),
                            });
                        }
                    }
                }
                '#' if self.at_word_start => {
                    // comment until end of line (newline is emitted next)
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                '\'' => self.lex_single_quote(),
                '"' => self.lex_double_quote(),
                '$' => self.lex_dollar(),
                '0'..='9' => self.lex_number_or_redirect(),
                c if is_ident_start(c) => self.lex_ident(),
                _ => self.lex_operator(),
            }
        }
        let span = Span::new(self.pos, self.pos, self.line, self.col);
        let glued = self.pending_glue;
        self.pending_glue = false;
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span,
            glued,
        });
        std::mem::take(&mut self.tokens)
    }

    fn lex_single_quote(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        self.bump(); // opening '
        self.at_word_start = false;
        let mut raw = String::new();
        let mut closed = false;
        while let Some(c) = self.peek() {
            if c == '\'' {
                self.bump();
                closed = true;
                break;
            }
            raw.push(c);
            self.bump();
        }
        if !closed {
            self.errors.push(LexError {
                message: "单引号字符串没有闭合".into(),
                span: Span::new(start, self.pos, line, col),
            });
        }
        self.push(TokenKind::StringSingle(raw), start, line, col);
    }

    fn lex_double_quote(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        self.bump(); // opening "
        self.at_word_start = false;
        let mut raw = String::new();
        let mut closed = false;
        while let Some(c) = self.peek() {
            if c == '"' {
                self.bump();
                closed = true;
                break;
            }
            if c == '\\' {
                raw.push(c);
                self.bump();
                if let Some(n) = self.peek() {
                    raw.push(n);
                    self.bump();
                }
                continue;
            }
            // Inside double quotes, "$(...)" may contain nested quotes; scan
            // the substitution as balanced parentheses so inner "..." does not
            // terminate the outer string.
            if c == '$' && self.peek_second() == Some('(') {
                raw.push('$');
                self.bump();
                raw.push('(');
                self.bump();
                let mut depth = 1usize;
                while depth > 0 {
                    match self.peek() {
                        None => break,
                        Some('\'') => {
                            raw.push('\'');
                            self.bump();
                            while let Some(q) = self.peek() {
                                raw.push(q);
                                self.bump();
                                if q == '\'' {
                                    break;
                                }
                            }
                        }
                        Some('"') => {
                            raw.push('"');
                            self.bump();
                            while let Some(q) = self.peek() {
                                if q == '\\' {
                                    raw.push(q);
                                    self.bump();
                                    if let Some(n) = self.peek() {
                                        raw.push(n);
                                        self.bump();
                                    }
                                    continue;
                                }
                                raw.push(q);
                                self.bump();
                                if q == '"' {
                                    break;
                                }
                            }
                        }
                        Some('\\') => {
                            raw.push('\\');
                            self.bump();
                            if let Some(n) = self.peek() {
                                raw.push(n);
                                self.bump();
                            }
                        }
                        Some('(') => {
                            depth += 1;
                            raw.push('(');
                            self.bump();
                        }
                        Some(')') => {
                            depth -= 1;
                            raw.push(')');
                            self.bump();
                        }
                        Some(other) => {
                            raw.push(other);
                            self.bump();
                        }
                    }
                }
                continue;
            }
            raw.push(c);
            self.bump();
        }
        if !closed {
            self.errors.push(LexError {
                message: "双引号字符串没有闭合".into(),
                span: Span::new(start, self.pos, line, col),
            });
        }
        self.push(TokenKind::StringDouble(raw), start, line, col);
    }

    fn lex_dollar(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        self.bump(); // $
        self.at_word_start = false;
        if self.peek() == Some('(') {
            self.bump();
            self.push(TokenKind::DollarLParen, start, line, col);
            // `$(` starts a fresh command context inside the substitution.
            self.at_word_start = true;
        } else if self.peek() == Some('?') {
            self.bump();
            self.push(TokenKind::Var("?".into()), start, line, col);
        } else if self.peek() == Some('{') {
            // Shell-style `${name}` brace expansion; consume the closing brace
            // so the parser sees one Var token glued to any following bare word.
            self.bump(); // {
            let mut name = String::new();
            while let Some(ch) = self.peek() {
                if is_ident_continue(ch) {
                    name.push(ch);
                    self.bump();
                } else {
                    break;
                }
            }
            if self.peek() == Some('}') {
                self.bump();
            }
            self.push(TokenKind::Var(name), start, line, col);
        } else if let Some(c) = self.peek() {
            if is_ident_start(c) {
                let mut name = String::new();
                while let Some(ch) = self.peek() {
                    if is_ident_continue(ch) {
                        name.push(ch);
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.push(TokenKind::Var(name), start, line, col);
            } else {
                self.push(TokenKind::Dollar, start, line, col);
            }
        } else {
            self.push(TokenKind::Dollar, start, line, col);
        }
    }

    fn lex_number_or_redirect(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        // Shell-style stderr redirects: 2>, 2>>, 2>&1
        if self.at_word_start && self.rest().starts_with("2>&1") {
            for _ in 0..4 {
                self.bump();
            }
            self.push(TokenKind::RedirectErrToOut, start, line, col);
            self.at_word_start = false;
            return;
        }
        if self.at_word_start && self.rest().starts_with("2>>") {
            for _ in 0..3 {
                self.bump();
            }
            self.push(TokenKind::RedirectErrAppend, start, line, col);
            self.at_word_start = false;
            return;
        }
        if self.at_word_start && self.rest().starts_with("2>") {
            self.bump();
            self.bump();
            self.push(TokenKind::RedirectErr, start, line, col);
            self.at_word_start = false;
            return;
        }
        let mut raw = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                raw.push(c);
                self.bump();
            } else {
                break;
            }
        }
        // decimal fraction only when followed by a digit; keeps "1.txt" intact
        if self.peek() == Some('.') {
            if let Some(n) = self.peek_second() {
                if n.is_ascii_digit() {
                    raw.push('.');
                    self.bump();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() {
                            raw.push(c);
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
            }
        }
        self.push(TokenKind::Number(raw), start, line, col);
        self.at_word_start = false;
    }

    fn lex_ident(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                name.push(c);
                self.bump();
            } else {
                break;
            }
        }
        self.push(TokenKind::Ident(name), start, line, col);
        self.at_word_start = false;
    }

    fn lex_operator(&mut self) {
        let start = self.pos;
        let (line, col) = (self.line, self.col);
        let rest = self.rest();
        let (kind, len) = if rest.starts_with("&&") {
            (TokenKind::AndAnd, 2)
        } else if rest.starts_with("||") {
            (TokenKind::OrOr, 2)
        } else if rest.starts_with(">>") {
            (TokenKind::GtGt, 2)
        } else if rest.starts_with("...") {
            (TokenKind::Ellipsis, 3)
        } else if rest.starts_with("==") {
            (TokenKind::EqEq, 2)
        } else if rest.starts_with("!=") {
            (TokenKind::NotEq, 2)
        } else if rest.starts_with("<=") {
            (TokenKind::LtEq, 2)
        } else if rest.starts_with(">=") {
            (TokenKind::GtEq, 2)
        } else {
            let c = self.peek().unwrap();
            let kind = match c {
                '(' => TokenKind::LParen,
                ')' => TokenKind::RParen,
                '{' => TokenKind::LBrace,
                '}' => TokenKind::RBrace,
                '|' => TokenKind::Pipe,
                '&' => TokenKind::Amp,
                ';' => TokenKind::Semi,
                '>' => TokenKind::Gt,
                '<' => TokenKind::Lt,
                '+' => TokenKind::Plus,
                '-' => TokenKind::Minus,
                '*' => TokenKind::Star,
                '/' => TokenKind::Slash,
                '%' => TokenKind::Percent,
                '=' => TokenKind::Assign,
                '!' => TokenKind::Bang,
                '.' => TokenKind::Dot,
                ':' => TokenKind::Colon,
                ',' => TokenKind::Comma,
                '?' => TokenKind::Question,
                '~' => TokenKind::Tilde,
                '[' => TokenKind::LBracket,
                ']' => TokenKind::RBracket,
                other => TokenKind::Symbol(other),
            };
            (kind, c.len_utf8())
        };
        for _ in 0..len {
            self.bump();
        }
        self.push(kind.clone(), start, line, col);
        // `#` starts a comment only at the beginning of a command word.
        // Word-internal operators (`.`, `/`, `-`, `=`, redirection signs,
        // etc.) and a `)` closing `$()` keep us inside the same word.
        self.at_word_start = matches!(
            kind,
            TokenKind::Semi
                | TokenKind::Amp
                | TokenKind::Pipe
                | TokenKind::AndAnd
                | TokenKind::OrOr
                | TokenKind::LParen
                | TokenKind::LBrace
                | TokenKind::RBrace
        );
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

impl Token {
    pub fn is_structural(&self) -> bool {
        matches!(
            self.kind,
            TokenKind::Newline
                | TokenKind::Eof
                | TokenKind::Pipe
                | TokenKind::OrOr
                | TokenKind::AndAnd
                | TokenKind::Amp
                | TokenKind::Semi
                | TokenKind::Gt
                | TokenKind::GtGt
                | TokenKind::Lt
                | TokenKind::RedirectErr
                | TokenKind::RedirectErrAppend
                | TokenKind::RedirectErrToOut
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::LParen
                | TokenKind::RParen
        )
    }
}
