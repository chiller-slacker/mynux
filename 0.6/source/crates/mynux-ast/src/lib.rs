//! Mynux 0.3 AST definitions.
//!
//! The AST is deliberately runtime-independent: no handles, environments or
//! process objects are stored here.  Every node carries a byte/line/column
//! span so parser and runtime diagnostics can point back at source.

use std::mem;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub col: u32,
}

impl Span {
    pub fn new(start: usize, end: usize, line: u32, col: u32) -> Self {
        Self {
            start,
            end,
            line,
            col,
        }
    }

    pub fn merge(a: Span, b: Span) -> Span {
        if a.end == 0 && a.line == 0 {
            return b;
        }
        if b.end == 0 && b.line == 0 {
            return a;
        }
        let (line, col) = if a.start <= b.start {
            (a.line, a.col)
        } else {
            (b.line, b.col)
        };
        Span {
            start: a.start.min(b.start),
            end: a.end.max(b.end),
            line,
            col,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub items: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

/// Generic type parameter declared on a function or class (wave-3).
///
/// Generics are erased at runtime: the parameter names are static-check
/// metadata only and do not produce runtime types or instructions.
#[derive(Clone, Debug)]
pub struct GenericParam {
    pub name: String,
    pub span: Span,
}

/// Explicit type argument supplied at a generic call site (wave-3).
/// Stored as static-check metadata; erased together with the generic declaration.
#[derive(Clone, Debug)]
pub struct TypeArg {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FunctionDef {
    pub name: String,
    pub params: Vec<Param>,
    pub returns: Option<String>,
    pub body: Block,
    pub is_pub: bool,
    pub span: Span,
    /// Generic type parameters declared after the function name, e.g.
    /// `function id<T>(x T) returns T`.  Empty for non-generic functions.
    pub type_params: Vec<GenericParam>,
    /// True for `async function f(...) { ... }`.  The runtime Future
    /// wrapping / scheduler wiring belongs to the runtime backend; the
    /// front end only records the flag.
    pub is_async: bool,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: Option<String>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub name: String,
    pub ty: String,
    pub is_pub: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ConstructorDef {
    pub params: Vec<Param>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ClassDef {
    pub name: String,
    pub extends: Option<String>,
    pub implements: Vec<String>,
    pub fields: Vec<FieldDef>,
    pub methods: Vec<FunctionDef>,
    pub constructor: Option<ConstructorDef>,
    pub is_pub: bool,
    pub span: Span,
    /// Generic type parameters declared after the class name, e.g.
    /// `class Box<T> { ... }`.  Empty for non-generic classes.
    pub type_params: Vec<GenericParam>,
}

#[derive(Clone, Debug)]
pub struct InterfaceDef {
    pub name: String,
    pub extends: Vec<String>,
    pub methods: Vec<FunctionDef>,
    pub is_pub: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<String>,
    /// Position-aligned with `variants`: for every variant, the declared
    /// payload parameter names (empty list = no-payload variant).
    pub variant_params: Vec<Vec<String>>,
    pub is_pub: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TypeAliasDef {
    pub name: String,
    pub target: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum AssignTarget {
    Var(String, Span),
    Member(Box<Expr>, String, Span),
}

#[derive(Clone, Debug)]
pub enum ValueSource {
    Expr(Expr),
    Command(Pipeline),
}

#[derive(Clone, Debug)]
pub struct MatchCase {
    pub pattern: Expr,
    /// Payload binding names aligned with the matched enum variant's slots.
    /// Empty for a plain equality pattern.
    pub bindings: Vec<String>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let {
        name: String,
        ty: Option<String>,
        value: ValueSource,
        is_pub: bool,
        span: Span,
    },
    Const {
        name: String,
        ty: Option<String>,
        value: Expr,
        is_pub: bool,
        span: Span,
    },
    Set {
        target: AssignTarget,
        value: Expr,
        span: Span,
    },
    Function(FunctionDef),
    Class(ClassDef),
    Interface(InterfaceDef),
    Enum(EnumDef),
    TypeAlias(TypeAliasDef),
    If {
        cond: Expr,
        then_block: Block,
        else_block: Option<Block>,
        span: Span,
    },
    For {
        var: String,
        iter: Expr,
        body: Block,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    Match {
        subject: Expr,
        cases: Vec<MatchCase>,
        default: Option<Block>,
        span: Span,
    },
    Try {
        body: Block,
        catch_var: String,
        catch_block: Block,
        span: Span,
    },
    Throw {
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Module {
        name: String,
        span: Span,
    },
    Import {
        name: String,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
    Command {
        line: CommandLine,
        span: Span,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainOp {
    First,
    Always,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub struct CommandLine {
    pub items: Vec<ChainItem>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ChainItem {
    pub op: ChainOp,
    pub background: bool,
    pub pipeline: Pipeline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    None,
    Capture,
    Run,
}

#[derive(Clone, Debug)]
pub struct Pipeline {
    pub mode: CaptureMode,
    pub stages: Vec<CommandStage>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct CommandStage {
    pub name: String,
    pub args: Vec<Arg>,
    pub redirects: Vec<Redirect>,
    pub env_prefix: Vec<EnvAssign>,
    pub force_external: bool,
    pub span: Span,
    /// Explicit type arguments supplied at a generic call site, e.g.
    /// `id<Int>(1)`.  Empty for ordinary calls; erased at runtime.
    pub type_args: Vec<TypeArg>,
}

#[derive(Clone, Debug)]
pub struct EnvAssign {
    pub name: String,
    pub value: Arg,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Redirect {
    Out(Arg, Span),
    Append(Arg, Span),
    In(Arg, Span),
    Err(Arg, Span),
    ErrAppend(Arg, Span),
    ErrToOut(Span),
}

#[derive(Clone, Debug)]
pub enum Arg {
    Word(Word),
    Expr(Expr),
    Spread(Expr),
}

#[derive(Clone, Debug)]
pub struct Word {
    pub parts: Vec<WordPart>,
    pub literal: Option<String>,
    pub bare_ident: Option<String>,
    pub quoted_any: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum WordPart {
    Lit {
        text: String,
        quoted: bool,
    },
    Expand(VarRef),
    CmdSubst(Box<CommandLine>),
    /// `$name[i]`: index / character access inside a command argument.  Kept
    /// distinct from [`WordPart::Expand`] so the value type is preserved and an
    /// out-of-range index is a hard error instead of silent text concatenation.
    ///
    /// `extra` holds the second and later `[...]` of a chained form such as
    /// `$m[0][1]`; each is applied left to right on top of the first index.
    /// Before this existed, `$m[0][1]` silently degraded to one lookup and
    /// printed `[1, 2][1]` as text.
    Index {
        base: VarRef,
        index: Box<Expr>,
        extra: Vec<Expr>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarRef {
    pub name: String,
    pub fields: Vec<String>,
    pub is_status: bool,
    /// Span of the `$name` token, used for static diagnostics.
    pub span: Span,
}

impl VarRef {
    pub fn plain(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            fields: Vec::new(),
            is_status: false,
            span: Span::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Literal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Pos,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub enum Expr {
    Literal(Literal, Span),
    Var(String, Span),
    Member(Box<Expr>, String, Span),
    Unary(UnaryOp, Box<Expr>, Span),
    Binary(Box<Expr>, BinOp, Box<Expr>, Span),
    CommandSubst(Box<CommandLine>, Span),
    CommandExpr(Box<Pipeline>, Span),
    InlineCommand(Box<Pipeline>, Span),
    /// `await <expr>`: take the result of the evaluated Future expression.
    /// Static rule: only allowed inside an `async function` body.  Runtime
    /// scheduler wiring belongs to the runtime backend (wave-3 front end
    /// records the node only).
    Await(Box<Expr>, Span),
    /// `base[index]`: element / character access with an out-of-range error.
    /// The base is a value (usually a variable or member read), the index is an
    /// Int expression.
    Index(Box<Expr>, Box<Expr>, Span),
    /// Double-quoted string in expression position containing at least one
    /// interpolation part, e.g. `let s "id=${n}"`.
    ///
    /// The parts are the same `WordPart` values used by command arguments, so
    /// `$name`, `${name[index]}`, chained indices, positionals and command
    /// substitutions have one grammar in both contexts.  Expression strings
    /// still use language escapes (`\n` etc.); only the interpolation grammar
    /// is shared.  Interpolation always produces Text here, even when it has a
    /// single `$name` part.
    Interp(Vec<WordPart>, Span),
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Literal(_, s)
            | Expr::Var(_, s)
            | Expr::Member(_, _, s)
            | Expr::Unary(_, _, s)
            | Expr::Binary(_, _, _, s)
            | Expr::CommandSubst(_, s)
            | Expr::CommandExpr(_, s)
            | Expr::InlineCommand(_, s)
            | Expr::Await(_, s)
            | Expr::Index(_, _, s)
            | Expr::Interp(_, s) => *s,
        }
    }

    /// Leaf placeholder swapped in for a removed child so the compiler's
    /// default drop glue only touches a shallow literal.
    fn placeholder() -> Expr {
        Expr::Literal(Literal::Null, Span::default())
    }

    /// Move every directly-owned child expression into `out`, replacing each
    /// with a leaf placeholder.  This is borrow-only: a type that implements
    /// `Drop` cannot have its fields moved out by value, so children are pulled
    /// out through `mem::replace` on a `&mut` reference.
    fn take_expr_children(&mut self, out: &mut Vec<Expr>) {
        match self {
            Expr::Member(base, _, _) => {
                let base = mem::replace(base, Box::new(Self::placeholder()));
                out.push(*base);
            }
            Expr::Unary(_, inner, _) => {
                let inner = mem::replace(inner, Box::new(Self::placeholder()));
                out.push(*inner);
            }
            Expr::Binary(left, _, right, _) => {
                let left = mem::replace(left, Box::new(Self::placeholder()));
                let right = mem::replace(right, Box::new(Self::placeholder()));
                out.push(*left);
                out.push(*right);
            }
            Expr::Await(inner, _) => {
                let inner = mem::replace(inner, Box::new(Self::placeholder()));
                out.push(*inner);
            }
            Expr::Index(base, idx, _) => {
                let base = mem::replace(base, Box::new(Self::placeholder()));
                let idx = mem::replace(idx, Box::new(Self::placeholder()));
                out.push(*base);
                out.push(*idx);
            }
            // Command-substitution / pipeline children are separate command
            // subtrees; their default drop glue is left intact.
            _ => {}
        }
    }
}

impl Drop for Expr {
    /// Iterative destructor (ISS-P0-02).  A long left-associative
    /// binary/member/unary chain builds a deep left spine; the compiler's
    /// default drop glue would walk that spine on the call stack and overflow
    /// the default main-thread stack during check / AST teardown.  Children
    /// are drained through a heap vector instead, so destruction stays
    /// iterative regardless of chain length.
    fn drop(&mut self) {
        let mut work: Vec<Expr> = Vec::new();
        self.take_expr_children(&mut work);
        while let Some(mut child) = work.pop() {
            child.take_expr_children(&mut work);
        }
    }
}
