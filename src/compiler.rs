use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::fmt;

// The browser compiler also includes this module from its own crate root.
#[path = "compiler/affine.rs"]
pub(crate) mod affine;
#[path = "compiler/buffers.rs"]
pub mod buffers;
#[path = "compiler/diagnostics.rs"]
pub mod diagnostics;
#[path = "compiler/ownership.rs"]
pub mod ownership;
#[path = "compiler/sources.rs"]
pub mod sources;
#[path = "compiler/generics.rs"]
pub mod generics;

#[path = "compiler/laws.rs"]
pub mod laws;
#[path = "compiler/contracts.rs"]
pub mod contracts;
#[path = "compiler/surface.rs"]
pub mod surface;
#[path = "compiler/tasks.rs"]
pub(crate) mod tasks;

pub const EFFECTS: &[&str] = &[
    "args", "buffer", "clock", "console", "env", "entropy", "ffi", "fs", "memory", "pipe", "process",
];

#[derive(Debug, Clone)]
pub struct CompileError(pub String);

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for CompileError {}

pub type Result<T> = std::result::Result<T, CompileError>;

fn err<T>(message: impl Into<String>) -> Result<T> {
    Err(CompileError(message.into()))
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: &'static str,
    pub value: String,
    pub pos: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

/// Token kinds are fixed words, so tokens share them instead of allocating.
macro_rules! fixed {
    ($name:ident: $($word:literal)*) => {
        fn $name(text: &str) -> Option<&'static str> {
            match text { $($word => Some($word),)* _ => None }
        }
    };
}
fixed!(keyword: "fn" "let" "mut" "return" "if" "else" "while" "true" "false" "with" "break" "continue" "import" "tuple" "enum" "match" "par_map" "foreign");
fixed!(two_char: "==" "!=" "<=" ">=" "&&" "||" "->" "<<" ">>" "::" "=>" ".." "+=" "-=" "*=" "/=" "%=" "&=" "|=" "^=");
const LONG_OPS: &[&str] = &[">>>=", ">>>", "<<=", ">>=", "..="];
const ASSIGN: &[&str] = &[
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>=",
];
const ONE_CHAR: &str = "(){}[],:;+-*/%<>=!&|^.?";

pub fn lex(source: &str) -> Result<Vec<Token>> {
    lex_prefix(source, false)
}

fn lex_prefix(source: &str, imports_only: bool) -> Result<Vec<Token>> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 1usize;

    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_whitespace() {
            if bytes[i] == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
            continue;
        }
        if c == '#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
                col += 1;
            }
            continue;
        }
        // Import declarations form a contiguous header, each consisting
        // of the keyword, a string token and a semicolon. Cache probes use
        // the same lexer and resolver without tokenizing a function body.
        if imports_only && tokens.len() % 3 == 0 && !bytes[i..].starts_with(b"import") {
            break;
        }
        let start = i;
        let start_line = line;
        let start_col = col;
        if c.is_ascii_alphabetic() || c == '_' {
            while i < bytes.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let value = source[start..i].to_string();
            let kind = keyword(&value).unwrap_or("ident");
            tokens.push(Token { kind, value, pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        // Triple quotes delimit verbatim UTF-8. Keep indentation, newlines,
        // CRLF and backslashes exactly as the author wrote them.
        if bytes[i..].starts_with(b"\"\"\"") {
            i += 3;
            col += 3;
            let content = i;
            while !bytes[i..].starts_with(b"\"\"\"") {
                if i == bytes.len() {
                    return err(format!(
                        "lex error at {start_line}:{start_col}: unterminated raw string literal"
                    ));
                }
                if bytes[i] == b'\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            let value = source[content..i].to_string();
            i += 3;
            col += 3;
            tokens.push(Token {
                kind: "string",
                value,
                pos: start,
                end: i,
                line: start_line,
                col: start_col,
            });
            continue;
        }
        if c == '"' {
            i += 1;
            col += 1;
            // Preserve the original UTF-8 bytes between escapes. Casting
            // individual bytes to char re-encodes non-ASCII literals.
            let mut value = String::new();
            let mut chunk = i;
            loop {
                if i >= bytes.len() {
                    return err(format!("lex error at {start_line}:{start_col}: unterminated string literal"));
                }
                let ch = bytes[i] as char;
                if ch == '"' {
                    value.push_str(&source[chunk..i]);
                    i += 1;
                    col += 1;
                    break;
                }
                if ch == '\\' {
                    value.push_str(&source[chunk..i]);
                    i += 1;
                    col += 1;
                    if i >= bytes.len() {
                        return err(format!("lex error at {start_line}:{start_col}: unterminated string escape"));
                    }
                    let escaped = match bytes[i] {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'0' => '\0',
                        b'\\' => '\\',
                        b'"' => '"',
                        other => return err(format!("lex error at {line}:{col}: unknown string escape \\{}", other as char)),
                    };
                    value.push(escaped);
                    i += 1;
                    chunk = i;
                    col += 1;
                    continue;
                }
                if bytes[i] == b'\n' {
                    return err(format!("lex error at {line}:{col}: newline in string literal"));
                }
                i += 1;
                col += 1;
            }
            tokens.push(Token { kind: "string", value, pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        // A hex literal denotes a bit pattern of the selected width. Keep
        // the ordinary integer tokens so downstream hashing is radix agnostic.
        if bytes[i..].starts_with(b"0x") {
            i += 2;
            let first = i;
            while bytes.get(i).is_some_and(u8::is_ascii_hexdigit) {
                i += 1;
            }
            let digits = &source[first..i];
            let wide = source[i..].starts_with("i64");
            if wide { i += 3; }
            if digits.is_empty() || bytes.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
                return err(format!("lex error at {start_line}:{start_col}: invalid hexadecimal literal"));
            }
            let value = if wide {
                u64::from_str_radix(digits, 16).map(|x| (x as i64).to_string())
            } else {
                u32::from_str_radix(digits, 16).map(|x| (x as i32).to_string())
            }.map_err(|_| CompileError(format!(
                "lex error at {start_line}:{start_col}: hexadecimal literal exceeds {} bits",
                if wide { 64 } else { 32 }
            )))?;
            col = start_col + i - start;
            tokens.push(Token {
                kind: if wide { "int64" } else { "int" },
                value, pos: start, end: i, line: start_line, col: start_col,
            });
            continue;
        }
        if c.is_ascii_digit() {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut kind = "int";
            // Do not absorb the second projection in e.g. tuple.0.1.
            let projection = tokens.last().is_some_and(|t| t.kind == ".");
            if !projection
                && bytes.get(i) == Some(&b'.')
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
            {
                kind = "float64";
                i += 1;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
            if !projection && matches!(bytes.get(i), Some(b'e' | b'E')) {
                kind = "float64";
                i += 1;
                if matches!(bytes.get(i), Some(b'+' | b'-')) {
                    i += 1;
                }
                if !bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    return err(format!(
                        "lex error at {start_line}:{start_col}: missing exponent digits"
                    ));
                }
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
            let digits_end = i;
            for (suffix, suffix_kind) in [("i64", "int64"), ("f32", "float32"), ("f64", "float64")] {
                if (kind == "int" || suffix_kind != "int64") && source[i..].starts_with(suffix) {
                    let after = i + suffix.len();
                    if after == bytes.len()
                        || !bytes[after].is_ascii_alphanumeric() && bytes[after] != b'_'
                    {
                        kind = suffix_kind;
                        i = after;
                        break;
                    }
                }
            }
            col = start_col + i - start;
            tokens.push(Token {
                kind,
                value: source[start..digits_end].to_string(),
                pos: start,
                end: i,
                line: start_line,
                col: start_col,
            });
            continue;
        }
        if matches!(bytes[i], b'<' | b'>' | b'.') && let Some(&triple) = LONG_OPS.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            i += triple.len();
            col += triple.len();
            tokens.push(Token { kind: triple, value: triple.to_string(), pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        if let Some(pair) = source.get(i..i + 2) {
            if let Some(pair) = two_char(pair) {
                i += 2;
                col += 2;
                tokens.push(Token { kind: pair, value: pair.to_string(), pos: start, end: i, line: start_line, col: start_col });
                continue;
            }
        }
        if let Some(at) = ONE_CHAR.find(c) {
            i += 1;
            col += 1;
            tokens.push(Token { kind: &ONE_CHAR[at..=at], value: c.to_string(), pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        let unexpected = source[i..].chars().next().unwrap();
        return err(format!(
            "lex error at {start_line}:{start_col}: unexpected character {unexpected:?}"
        ));
    }
    tokens.push(Token {
        kind: "eof",
        value: String::new(),
        pos: i,
        end: i,
        line,
        col,
    });
    Ok(tokens)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    I32,
    I64,
    F32,
    F64,
    Bool,
    Str,
    Ptr,
    Array(Box<Type>, usize),
    Slice(Box<Type>),
    MutSlice(Box<Type>),
    Tuple(Vec<Type>),
    Record(Vec<(String, Type)>),
    Enum(String),
    /// A generic enum before its instance is made. Later passes never see it.
    Apply(String, Vec<Type>),
    Borrow { elem: Box<Type>, mutable: bool },
    Unit,
    Never,
}

pub fn peel_borrow(typ: &Type) -> &Type {
    match typ {
        Type::Borrow { elem, .. } => peel_borrow(elem),
        other => other,
    }
}

impl Type {
    fn parse(text: &str, _line: usize, _col: usize) -> Result<Type> {
        match text {
            "i32" => Ok(Type::I32),
            "i64" => Ok(Type::I64),
            "f32" => Ok(Type::F32),
            "f64" => Ok(Type::F64),
            "bool" => Ok(Type::Bool),
            "str" => Ok(Type::Str),
            "ptr" => Ok(Type::Ptr),
            "unit" => Ok(Type::Unit),
            _ => Ok(Type::Enum(text.to_string())),
        }
    }

    pub fn canonical_name(&self) -> String {
        match self {
            Type::Array(elem, len) => format!("[{}; {len}]", elem.canonical_name()),
            Type::Slice(elem) => format!("[{}]", elem.canonical_name()),
            Type::MutSlice(elem) => format!("[mut {}]", elem.canonical_name()),
            Type::Tuple(items) => format!("({})", items.iter().map(Type::canonical_name).collect::<Vec<_>>().join(", ")),
            Type::Record(fields) => format!("{{ {} }}", fields.iter().map(|(name, typ)| format!("{name}: {}", typ.canonical_name())).collect::<Vec<_>>().join(", ")),
            Type::Enum(name) => name.clone(),
            Type::Apply(name, items) => format!("{name}<{}>", items.iter().map(Type::canonical_name).collect::<Vec<_>>().join(", ")),
            Type::Borrow { elem, mutable } => {
                if *mutable {
                    format!("&mut {}", elem.canonical_name())
                } else {
                    format!("&{}", elem.canonical_name())
                }
            }
            _ => self.as_str().to_string(),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::Bool => "bool",
            Type::Str => "str",
            Type::Ptr => "ptr",
            Type::Array(_, _) => "array",
            Type::Slice(_) => "slice",
            Type::MutSlice(_) => "mutable slice",
            Type::Tuple(_) => "tuple",
            Type::Record(_) => "record",
            Type::Enum(_) | Type::Apply(..) => "enum",
            Type::Borrow { mutable: false, .. } => "shared borrow",
            Type::Borrow { mutable: true, .. } => "mutable borrow",
            Type::Unit => "unit",
            Type::Never => "never",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WasmTarget {
    Wasm32,
    Wasm64,
}

impl WasmTarget {
    pub fn ptr_bytes(self) -> u32 {
        match self {
            Self::Wasm32 => 4,
            Self::Wasm64 => 8,
        }
    }

    pub fn ptr_valtype(self) -> u8 {
        match self {
            Self::Wasm32 => 0x7f,
            Self::Wasm64 => 0x7e,
        }
    }

    pub fn memory_limits_flag(self) -> u8 {
        match self {
            Self::Wasm32 => 0x00,
            Self::Wasm64 => 0x04,
        }
    }

    pub fn is_wasm64(self) -> bool {
        matches!(self, Self::Wasm64)
    }
}

pub fn type_is_pointer(typ: &Type) -> bool {
    matches!(
        peel_borrow(typ),
        Type::Str
            | Type::Ptr
            | Type::Array(_, _)
            | Type::Slice(_)
            | Type::MutSlice(_)
            | Type::Tuple(_)
            | Type::Record(_)
            | Type::Enum(_)
    )
}

pub fn type_width_for(typ: &Type, ptr_bytes: u32) -> u32 {
    match peel_borrow(typ) {
        Type::I64 | Type::F64 => 8,
        t if type_is_pointer(t) => ptr_bytes,
        _ => 4,
    }
}

pub fn type_width(typ: &Type) -> u32 {
    type_width_for(typ, 4)
}

pub fn record_layout_for(fields: &[(String, Type)], ptr_bytes: u32) -> (Vec<u32>, u32) {
    let types = fields.iter().map(|(_, typ)| typ.clone()).collect::<Vec<_>>();
    tuple_layout_for(&types, ptr_bytes)
}

pub fn record_layout(fields: &[(String, Type)]) -> (Vec<u32>, u32) {
    record_layout_for(fields, 4)
}

pub fn tuple_layout_for(types: &[Type], ptr_bytes: u32) -> (Vec<u32>, u32) {
    let mut offset = 4u32;
    let mut offsets = Vec::new();
    for typ in types {
        let width = type_width_for(typ, ptr_bytes);
        if ptr_bytes == 8 && width == 8 {
            offset = (offset + 7) & !7;
        }
        offsets.push(offset);
        offset += width;
    }
    (offsets, offset)
}

pub fn tuple_layout(types: &[Type]) -> (Vec<u32>, u32) {
    tuple_layout_for(types, 4)
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub typ: Type,
}

#[derive(Clone, Debug)]
pub enum Expr {
    IntLit(i32),
    I64Lit(i64),
    /// IEEE 754 bits preserve signed zero and avoid host float equality.
    F32Lit(u32),
    F64Lit(u64),
    BoolLit(bool),
    StringLit(String),
    Var(String),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    If(Box<Expr>, Block, Block),
    ArrayLit(Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    TupleIndex(Box<Expr>, usize),
    RecordLit(Vec<(String, Expr)>),
    Field(Box<Expr>, String),
    EnumConstruct { enum_name: String, variant: String, payload: Option<Box<Expr>> },
    Match(Box<Expr>, Vec<MatchArm>),
    Borrow { target: Box<Expr>, mutable: bool },
    ParMap { var: String, start: Box<Expr>, end: Box<Expr>, body: Block },
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let { name: String, typ: Option<Type>, expr: Expr, mutable: bool },
    Assign { name: String, expr: Expr },
    Return(Expr),
    ExprStmt(Expr),
    FinalExpr(Expr),
    While { cond: Expr, body: Block },
    IndexAssign { array: Expr, index: Expr, expr: Expr },
    Break,
    Continue,
}

pub type Block = Vec<Stmt>;

// Keep iteration semantics shared by the type checker, canonicalizer and all
// targets. Dotted names cannot be written as identifiers. Each expansion has
// a fresh lexical scope, including when the user nests loops with the same name.
pub(crate) const FOR_INDEX: &str = ".for.index";
pub(crate) const FOR_LIMIT: &str = ".for.limit";
pub(crate) const FOR_ITEMS: &str = ".for.items";

fn lower_for(name: String, first: Expr, end: Option<Expr>, inclusive: bool, body: Block) -> Stmt {
    let index = || Expr::Var(FOR_INDEX.into());
    let items = || Expr::Var(FOR_ITEMS.into());
    // A literal bound below the maximum has an equivalent exclusive bound,
    // which keeps the loop shape that the vectorizers recognize.
    let (end, inclusive) = match end {
        Some(Expr::IntLit(n)) if inclusive && n < i32::MAX => (Some(Expr::IntLit(n + 1)), false),
        end => (end, inclusive),
    };
    let mut scope = Vec::with_capacity(4);
    let (start, limit, value) = if let Some(end) = end {
        (first, end, index())
    } else {
        scope.push(Stmt::Let {
            name: FOR_ITEMS.into(),
            typ: None,
            expr: first,
            mutable: false,
        });
        (
            Expr::IntLit(0),
            Expr::Call("len".into(), vec![items()]),
            Expr::Index(Box::new(items()), Box::new(index())),
        )
    };
    scope.push(Stmt::Let {
        name: FOR_INDEX.into(),
        typ: Some(Type::I32),
        expr: start,
        mutable: true,
    });
    scope.push(Stmt::Let {
        name: FOR_LIMIT.into(),
        typ: Some(Type::I32),
        expr: limit,
        mutable: inclusive,
    });
    let mut iteration = Vec::with_capacity(body.len() + 2);
    iteration.push(Stmt::Let {
        name,
        typ: None,
        expr: value,
        mutable: false,
    });
    // Advance before the user's body so even a nested continue makes progress.
    // The exclusive i32 bound guarantees that this increment cannot overflow.
    let advance = Stmt::Assign {
        name: FOR_INDEX.into(),
        expr: Expr::Binary("+".into(), Box::new(index()), Box::new(Expr::IntLit(1))),
    };
    iteration.push(if inclusive {
        // An inclusive bound can be the maximum, which has no successor.
        // Lower the bound instead, so the next comparison ends the loop.
        Stmt::ExprStmt(Expr::If(
            Box::new(Expr::Binary("==".into(), Box::new(index()), Box::new(Expr::IntLit(i32::MAX)))),
            vec![Stmt::Assign { name: FOR_LIMIT.into(), expr: Expr::IntLit(i32::MIN) }],
            vec![advance],
        ))
    } else {
        advance
    });
    iteration.extend(body);
    scope.push(Stmt::While {
        cond: Expr::Binary(
            if inclusive { "<=" } else { "<" }.into(),
            Box::new(index()),
            Box::new(Expr::Var(FOR_LIMIT.into())),
        ),
        body: iteration,
    });
    Stmt::ExprStmt(Expr::If(Box::new(Expr::BoolLit(true)), scope, vec![]))
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub effects: Vec<String>,
    pub body: Block,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: String,
    pub payload: Option<Type>,
}

#[derive(Clone, Debug)]
pub struct ForeignFunction {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<VariantDecl>,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub enum_name: String,
    pub variant: String,
    pub binding: Option<String>,
    pub body: Block,
}

#[derive(Clone, Debug)]
pub struct TypeAlias {
    pub name: String,
    pub typ: Type,
    pub public: bool,
    pub start: usize,
    pub end: usize,
    nodes: usize,
    height: usize,
}

type AliasMap = HashMap<String, TypeAlias>;

#[derive(Clone, Default)]
struct TypeExports {
    aliases: AliasMap,
    constants: HashMap<String, surface::ConstDecl>,
    enums: HashSet<String>,
}

#[derive(Clone, Debug)]
pub struct ModuleAst {
    pub aliases: Vec<TypeAlias>,
    /// Uses of a constant are replaced by its value while parsing.
    pub constants: Vec<surface::ConstDecl>,
    /// Templates. Calls refer to instances in `functions` after expansion.
    pub generics: Vec<generics::Generic>,
    pub enum_templates: Vec<generics::EnumTemplate>,
    pub enum_instances: generics::EnumInstances,
    /// Source notation for the generated name of each instance.
    pub instances: HashMap<String, String>,
    pub functions: Vec<Function>,
    /// Each law has a function named `law.NAME` until checking ends.
    pub laws: Vec<laws::Law>,
    /// True if a function or loop makes claims for `heme prove`.
    pub contracts: bool,
    pub enums: Vec<EnumDecl>,
    pub foreigns: Vec<ForeignFunction>,
    pub imports: Vec<String>,
}

impl ModuleAst {
    /// True if the source has a law, or declares or uses a generic function or enum.
    pub fn has_generics(&self) -> bool {
        !self.generics.is_empty()
            || !self.instances.is_empty()
            || !self.laws.is_empty()
            || self.contracts
            || self.enum_templates.iter().any(|t| !t.prelude)
    }

    /// Functions visible to a host. Instances of templates stay private.
    pub fn exported(&self) -> impl Iterator<Item = &Function> {
        self.functions.iter().filter(|f| !generics::is_instance(&f.name))
    }
}

pub const SYNTAX_DEPTH: usize = 128;
pub const EXPRESSION_HEIGHT: usize = 256;

pub struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    index: usize,
    // Public aliases from imports and aliases declared earlier in this file.
    aliases: AliasMap,
    constants: HashMap<String, surface::ConstDecl>,
    type_params: Vec<String>,
    alias_size: Option<(usize, usize)>,
    // Statements copied while lowering matches.
    copies: usize,
    locations: Option<diagnostics::FileLocations>,
    depth: usize,
    height: usize,
    contracts: bool,
}

impl<'a> Parser<'a> {
    pub fn new(source: &'a str) -> Result<Self> {
        Self::new_prefix(source, false)
    }

    fn new_prefix(source: &'a str, imports_only: bool) -> Result<Self> {
        Ok(Self {
            source,
            tokens: lex_prefix(source, imports_only)?,
            index: 0,
            aliases: HashMap::new(),
            constants: HashMap::new(),
            type_params: Vec::new(),
            alias_size: None,
            copies: 0,
            locations: None,
            depth: 0,
            height: 0,
            contracts: false,
        })
    }

    fn peek(&self, offset: usize) -> &Token {
        &self.tokens[usize::min(self.index + offset, self.tokens.len() - 1)]
    }

    // The parser asks this many times for each token. Most kinds differ in
    // length or in the first byte.
    #[inline]
    fn at(&self, kind: &str) -> bool {
        let found = self.peek(0).kind;
        found.len() == kind.len() && found.as_bytes().first() == kind.as_bytes().first() && found == kind
    }

    fn take(&mut self, kind: Option<&str>) -> Result<Token> {
        let tok = self.peek(0).clone();
        if let Some(kind) = kind {
            if tok.kind != kind {
                return err(format!("parse error at {}:{}: expected {kind:?}, got {:?}",
                    tok.line, tok.col, tok.value));
            }
        }
        self.index += 1;
        Ok(tok)
    }

    fn accept(&mut self, kind: &str) -> bool {
        if self.at(kind) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn parse_imports(&mut self) -> Result<Vec<String>> {
        let mut imports = Vec::new();
        while self.accept("import") {
            let path = self.take(Some("string"))?.value;
            self.take(Some(";"))?;
            imports.push(path);
        }
        Ok(imports)
    }

    pub fn parse_module(&mut self) -> Result<ModuleAst> {
        let imports = self.parse_imports()?;
        self.parse_declarations(imports, &HashSet::new())
    }

    fn parse_declarations(
        &mut self,
        imports: Vec<String>,
        imported_enums: &HashSet<String>,
    ) -> Result<ModuleAst> {
        let mut aliases = Vec::new();
        let mut constants = Vec::new();
        // Contextual keywords: identifiers named "type" inside existing
        // programs remain valid. Aliases and constants may refer to earlier
        // ones. Functions and enums may appear before them.
        let first = self.index;
        let mut parsed = HashMap::new();
        for item in self.header_items() {
            self.index = item;
            let start = self.peek(0).pos;
            let public = self.peek(0).value == "pub";
            if public {
                self.take(None)?;
            }
            if self.at_word("const") {
                constants.push(self.constant(public, start)?);
                parsed.insert(item, self.index);
                continue;
            }
            if !self.at("ident") || self.peek(0).value != "type" {
                return err(format!(
                    "parse error at {}:{}: expected type or const after pub",
                    self.peek(0).line,
                    self.peek(0).col
                ));
            }
            self.take(None)?;
            let name = self.take(Some("ident"))?;
            if name.value == buffers::TYPE || self.aliases.contains_key(&name.value)
                || imported_enums.contains(&name.value)
                || !matches!(
                    Type::parse(&name.value, name.line, name.col)?,
                    Type::Enum(_)
                )
            {
                return err(format!(
                    "parse error at {}:{}: duplicate or reserved type alias {}",
                    name.line, name.col, name.value
                ));
            }
            self.take(Some("="))?;
            self.alias_size = Some((0, 0));
            let typ = self.parse_type()?;
            let (nodes, height) = self.alias_size.take().unwrap();
            let end = self.take(Some(";"))?.end;
            let alias = TypeAlias {
                name: name.value,
                typ,
                nodes,
                height,
                start,
                end,
                public,
            };
            self.aliases.insert(alias.name.clone(), alias.clone());
            aliases.push(alias);
            parsed.insert(item, self.index);
        }
        self.index = first;
        let mut functions = Vec::new();
        let mut enums = Vec::new();
        let mut foreigns = Vec::new();
        let mut generics = Vec::new();
        let mut laws = Vec::new();
        let mut instances = HashMap::new();
        let mut enum_templates: Vec<generics::EnumTemplate> = Vec::new();
        while !self.at("eof") {
            if let Some(end) = parsed.get(&self.index) {
                self.index = *end;
            } else if self.at("enum") {
                let (params, decl) = self.parse_enum()?;
                if params.is_empty() {
                    enums.push(decl);
                } else {
                    enum_templates.push(generics::EnumTemplate { params, decl, prelude: false });
                }
            } else if self.at_law() {
                let (law, function) = self.law()?;
                instances.insert(function.name.clone(), format!("law {}", law.name));
                laws.push(law);
                functions.push(function);
            } else if self.at("foreign") {
                foreigns.push(self.parse_foreign_function()?);
            } else {
                let function = self.parse_function()?;
                let params = std::mem::take(&mut self.type_params);
                if params.is_empty() {
                    functions.push(function);
                } else {
                    generics.push(generics::Generic { params, function });
                }
            }
        }
        // Unlike an alias, a named enum is an indirection. A structural
        // alias may therefore mention an enum declared later in the file.
        // Resolve these names after parsing, without following payloads.
        for alias in &aliases {
            validate_type_names(
                &alias.typ,
                &|name| imported_enums.contains(name) || enums.iter().any(|decl| decl.name == name)
                    || enum_templates.iter().any(|t| t.decl.name == name) || generics::PRELUDE.contains(&name),
                true,
            )?;
        }
        Ok(ModuleAst {
            aliases,
            constants,
            generics,
            enum_templates,
            enum_instances: Default::default(),
            instances,
            functions,
            laws,
            contracts: self.contracts,
            enums,
            foreigns,
            imports,
        })
    }

    fn parse_enum(&mut self) -> Result<(Vec<String>, EnumDecl)> {
        let start_tok = self.take(Some("enum"))?;
        let name = self.take(Some("ident"))?.value;
        if self.aliases.contains_key(&name) {
            return err(format!(
                "parse error at {}:{}: enum {name} conflicts with type alias",
                start_tok.line, start_tok.col
            ));
        }
        let aliases = std::mem::take(&mut self.aliases);
        let params = self.type_params(&aliases);
        self.aliases = aliases;
        let params = params?;
        self.take(Some("{"))?;
        let mut variants = Vec::new();
        while !self.at("}") {
            let variant_name = self.take(Some("ident"))?.value;
            let payload = if self.accept("(") {
                let typ = self.parse_type()?;
                self.take(Some(")"))?;
                Some(typ)
            } else {
                None
            };
            variants.push(VariantDecl { name: variant_name, payload });
            if !self.accept(",") { break; }
        }
        let end = self.take(Some("}"))?.end;
        Ok((params, EnumDecl { name, variants, start: start_tok.pos, end }))
    }

    fn parse_foreign_function(&mut self) -> Result<ForeignFunction> {
        let start_tok = self.take(Some("foreign"))?;
        let abi_tok = self.take(Some("string"))?;
        if abi_tok.value != "C" {
            return err(format!(
                "parse error at {}:{}: unsupported foreign ABI {:?}; only \"C\" is implemented",
                abi_tok.line, abi_tok.col, abi_tok.value
            ));
        }
        self.take(Some("fn"))?;
        let name = self.take(Some("ident"))?.value;
        self.take(Some("("))?;
        let mut params = Vec::new();
        if !self.at(")") {
            loop {
                let pname = self.take(Some("ident"))?.value;
                self.take(Some(":"))?;
                let ptype = self.parse_type()?;
                params.push(Param { name: pname, typ: ptype });
                if !self.accept(",") { break; }
            }
        }
        self.take(Some(")"))?;
        self.take(Some("->"))?;
        let return_type = self.parse_type()?;
        let end = self.take(Some(";"))?.end;
        Ok(ForeignFunction { name, params, return_type, start: start_tok.pos, end })
    }

    fn parse_function(&mut self) -> Result<Function> {
        let start_tok = self.take(Some("fn"))?;
        let name = self.take(Some("ident"))?.value;
        if let Some(map) = &mut self.locations {
            map.functions
                .insert(name.clone(), (start_tok.line, start_tok.col));
        }
        let aliases = std::mem::take(&mut self.aliases);
        let type_params = self.type_params(&aliases);
        self.aliases = aliases;
        self.type_params = type_params?;
        self.take(Some("("))?;
        let mut params = Vec::new();
        if !self.at(")") {
            loop {
                let pname = self.binder()?;
                self.take(Some(":"))?;
                let ptype = self.parse_type()?;
                params.push(Param { name: pname, typ: ptype });
                if !self.accept(",") { break; }
            }
        }
        self.take(Some(")"))?;
        if let Some(name) = self.type_params.iter().find(|name| !params.iter().any(|p| generics::mentions(&p.typ, name))) {
            return err(format!(
                "parse error at {}:{}: type parameter {name} must appear in a parameter type, so that calls can infer it",
                start_tok.line, start_tok.col
            ));
        }
        self.take(Some("->"))?;
        let return_type = self.parse_type()?;
        let mut effects = Vec::new();
        if self.accept("with") {
            loop {
                effects.push(self.take(Some("ident"))?.value);
                if !self.accept(",") { break; }
            }
        }
        effects.sort();
        effects.dedup();
        let claims = self.claims(&[("requires", contracts::REQUIRES)])?;
        let body = self.claimed(claims)?;
        let end = self.tokens[self.index - 1].end;
        let _ = self.source;
        Ok(Function { name, params, return_type, effects, body, start: start_tok.pos, end })
    }

    fn parse_type(&mut self) -> Result<Type> {
        self.parse_nested_type(0)
    }

    fn parse_nested_type(&mut self, depth: usize) -> Result<Type> {
        // Charge the already expanded size before cloning, so a short
        // sequence of type T = (Previous, Previous) cannot grow unbounded.
        let token = self.peek(0);
        let alias = if self.at("ident") {
            self.aliases.get(&token.value)
        } else {
            None
        };
        let height = depth + alias.map_or(1, |item| item.height);
        if height > 128 {
            return err(format!(
                "parse error at {}:{}: type nesting exceeds 128 levels",
                token.line, token.col
            ));
        }
        if let Some((count, deepest)) = self.alias_size {
            let nodes = count + alias.map_or(1, |item| item.nodes);
            if nodes > 4096 {
                return err(format!(
                    "parse error at {}:{}: type alias exceeds 4096 nodes",
                    token.line, token.col
                ));
            }
            self.alias_size = Some((nodes, deepest.max(height)));
        }
        if let Some(item) = alias {
            self.index += 1;
            return Ok(item.typ.clone());
        }
        if self.accept("&") {
            let mutable = self.accept("mut");
            let elem = self.parse_nested_type(depth + 1)?;
            return Ok(Type::Borrow { elem: Box::new(elem), mutable });
        }
        if self.accept("{") {
            let mut fields = Vec::new();
            if !self.at("}") {
                loop {
                    let name = self.take(Some("ident"))?.value;
                    self.take(Some(":"))?;
                    let typ = self.parse_nested_type(depth + 1)?;
                    fields.push((name, typ));
                    if !self.accept(",") { break; }
                }
            }
            self.take(Some("}"))?;
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            return Ok(Type::Record(fields));
        }
        if self.accept("(") {
            let mut items = vec![self.parse_nested_type(depth + 1)?];
            while self.accept(",") {
                items.push(self.parse_nested_type(depth + 1)?);
            }
            self.take(Some(")"))?;
            if items.len() < 2 {
                let tok = self.peek(0);
                return err(format!("parse error at {}:{}: tuple types need at least two elements", tok.line, tok.col));
            }
            return Ok(Type::Tuple(items));
        }
        if self.accept("[") {
            let mutable_slice = self.accept("mut");
            let elem = self.parse_nested_type(depth + 1)?;
            if self.accept("]") {
                return Ok(if mutable_slice { Type::MutSlice(Box::new(elem)) } else { Type::Slice(Box::new(elem)) });
            }
            if mutable_slice {
                let tok = self.peek(0);
                return err(format!("parse error at {}:{}: use [mut T] for allocated slices or [T; N] for fixed arrays", tok.line, tok.col));
            }
            self.take(Some(";"))?;
            let len_tok = self.take(Some("int"))?;
            let len = len_tok.value.parse::<usize>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid array length", len_tok.line, len_tok.col)))?;
            self.take(Some("]"))?;
            return Ok(Type::Array(Box::new(elem), len));
        }
        let tok = self.take(Some("ident"))?;
        let typ = Type::parse(&tok.value, tok.line, tok.col)?;
        if let Type::Enum(name) = &typ
            && self.accept("<")
        {
            let mut items = vec![self.parse_nested_type(depth + 1)?];
            while self.accept(",") {
                items.push(self.parse_nested_type(depth + 1)?);
            }
            self.close_angle()?;
            return Ok(Type::Apply(name.clone(), items));
        }
        Ok(typ)
    }

    fn parse_block(&mut self) -> Result<Block> {
        self.nested(Self::parse_block_inner)
    }

    fn parse_block_inner(&mut self) -> Result<Block> {
        self.take(Some("{"))?;
        let mut statements = Vec::new();
        let mut starts = Vec::new();
        while !self.at("}") {
            if self.at("eof") {
                let tok = self.peek(0);
                return err(format!(
                    "parse error at {}:{}: unterminated block",
                    tok.line, tok.col
                ));
            }
            if self.locations.is_some() {
                let tok = self.peek(0);
                starts.push((tok.line, tok.col));
            }
            if self.at("let") && matches!(self.peek(1).kind, "(" | "{") {
                let position = statements.len();
                statements.append(&mut self.destructure(position)?);
                if let Some(start) = starts.last().copied() {
                    starts.resize(statements.len(), start);
                }
                continue;
            }
            statements.push(self.parse_statement()?);
        }
        self.take(Some("}"))?;
        if let Some(map) = &mut self.locations {
            map.record(&statements, starts);
        }
        Ok(statements)
    }

    fn parse_statement(&mut self) -> Result<Stmt> {
        if self.at("let") {
            return self.parse_let();
        }
        // Contextual, so existing functions and locals named 'for' still work.
        if self.at("ident") && self.peek(0).value == "for" && self.peek(1).kind == "ident" {
            self.take(None)?;
            let name = self.binder()?;
            let token = self.take(None)?;
            if token.kind != "ident" || token.value != "in" {
                return err(format!(
                    "parse error at {}:{}: expected 'in' after for binding {name}",
                    token.line, token.col
                ));
            }
            let first = self.parse_expr()?;
            let inclusive = self.at("..=");
            let end = if self.accept("..") || self.accept("..=") {
                Some(self.parse_expr()?)
            } else {
                None
            };
            let claims = self.loop_claims()?;
            let body = self.claimed(claims)?;
            self.accept(";");
            let body_starts = self.locations.as_mut().map(|map| map.take_starts(&body));
            let lowered = lower_for(name, first, end, inclusive, body);
            if let (Some(map), Some(starts)) = (&mut self.locations, body_starts) {
                map.record_for_body(&lowered, starts);
            }
            return Ok(lowered);
        }
        if self.at("return") {
            self.take(None)?;
            // Empty branches already represent the unit value in every
            // backend. Keep the ordinary return type and effect checks.
            let expr = if self.at(";") {
                Expr::If(Box::new(Expr::BoolLit(true)), Vec::new(), Vec::new())
            } else if self.starts_await() {
                self.await_value()?
            } else {
                self.parse_expr()?
            };
            self.take(Some(";"))?;
            return Ok(Stmt::Return(expr));
        }
        if self.at_word("loop") && (self.peek(1).kind == "{" || self.peek(1).kind == "ident" && matches!(self.peek(1).value.as_str(), "invariant" | "decreases")) {
            self.take(None)?;
            let claims = self.loop_claims()?;
            let body = self.claimed(claims)?;
            self.accept(";");
            return Ok(Stmt::While { cond: Expr::BoolLit(true), body });
        }
        if self.at("while") {
            self.take(None)?;
            let cond = self.parse_expr()?;
            let claims = self.loop_claims()?;
            let body = self.claimed(claims)?;
            self.accept(";");
            return Ok(Stmt::While { cond, body });
        }
        if self.at("break") {
            self.take(None)?;
            self.take(Some(";"))?;
            return Ok(Stmt::Break);
        }
        if self.at("continue") {
            self.take(None)?;
            self.take(Some(";"))?;
            return Ok(Stmt::Continue);
        }
        if self.at("ident") && ASSIGN.contains(&self.peek(1).kind) {
            let name = self.binder()?;
            let op = self.take(None)?.kind.to_string();
            let mut expr = if op == "=" && self.starts_await() { self.await_value()? } else { self.parse_expr()? };
            if op != "=" {
                expr = Expr::Binary(
                    op[..op.len() - 1].into(),
                    Box::new(Expr::Var(name.clone())),
                    Box::new(expr),
                );
            }
            self.take(Some(";"))?;
            return Ok(Stmt::Assign { name, expr });
        }
        let start = self.peek(0).clone();
        let expr = if self.starts_await() { self.await_value()? } else { self.parse_expr()? };
        if ASSIGN.contains(&self.peek(0).kind) {
            let op = self.take(None)?.kind.to_string();
            if !matches!(expr, Expr::Index(..)) {
                let help = if matches!(expr, Expr::Field(..) | Expr::TupleIndex(..)) {
                    ". Records and tuples are immutable, so assign a whole new value"
                } else {
                    ""
                };
                return err(format!(
                    "parse error at {}:{}: assignment target must be a variable or array index{help}",
                    start.line, start.col
                ));
            }
            let value = self.parse_expr()?;
            self.take(Some(";"))?;
            if op != "=" {
                return self.compound_index(&start, expr, &op[..op.len() - 1], value);
            }
            let Expr::Index(array, index) = expr else { unreachable!("indexed target") };
            return Ok(Stmt::IndexAssign { array: *array, index: *index, expr: value });
        }
        if self.accept(";") || (!self.at("}") && matches!(expr, Expr::If(..) | Expr::Match(..))) {
            return Ok(Stmt::ExprStmt(expr));
        }
        if !self.at("}") {
            let tok = self.peek(0);
            return err(format!("parse error at {}:{}: expected ';' or end of block", tok.line, tok.col));
        }
        Ok(Stmt::FinalExpr(expr))
    }

    fn parse_let(&mut self) -> Result<Stmt> {
        self.take(Some("let"))?;
        let mutable = self.accept("mut");
        let name = self.binder()?;
        let typ = if self.accept(":") { Some(self.parse_type()?) } else { None };
        self.take(Some("="))?;
        if self.at("ident") && self.peek(0).value == "async" && self.peek(1).kind == "{" {
            return self.task_binding(name, mutable, typ);
        }
        let expr = if self.starts_await() { self.await_value()? } else { self.parse_expr()? };
        self.take(Some(";"))?;
        Ok(Stmt::Let { name, typ, expr, mutable })
    }

    // Bound both recursive syntax (e.g. parentheses, unary prefixes and
    // nested blocks) and the trees built iteratively by left-associative
    // operators and postfixes. Sibling arguments and statements contribute
    // their maximum depth, never their count.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= SYNTAX_DEPTH {
            let tok = self.peek(0);
            return err(format!("parse error at {}:{}: syntax nesting exceeds {SYNTAX_DEPTH} levels",
                tok.line, tok.col));
        }
        self.depth += 1;
        let outer = std::mem::replace(&mut self.height, 0);
        let value = parse(self);
        self.depth -= 1;
        let height = self.height + 1;
        self.height = outer.max(height);
        let result = value?;
        self.check_height()?;
        Ok(result)
    }

    fn check_height(&self) -> Result<()> {
        if self.height > EXPRESSION_HEIGHT {
            let tok = self.peek(0);
            return err(format!(
                "parse error at {}:{}: expression nesting exceeds {EXPRESSION_HEIGHT} levels. Split the expression into local bindings",
                tok.line, tok.col));
        }
        Ok(())
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.nested(|p| p.parse_binary(1))
    }

    fn parse_binary(&mut self, minimum: u8) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        loop {
            let precedence = match self.peek(0).kind {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | "<=" | ">" | ">=" => 7,
                "<<" | ">>" | ">>>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if precedence < minimum { break; }
            let op = self.take(None)?.kind.to_string();
            // Equal precedence continues on the left. Only a strictly
            // higher precedence operator can recurse on the right.
            let left = std::mem::take(&mut self.height);
            let rhs = self.parse_binary(precedence + 1)?;
            self.height = left.max(self.height) + 1;
            self.check_height()?;
            expr = Expr::Binary(op, Box::new(expr), Box::new(rhs));
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.accept("&") {
            let mutable = self.accept("mut");
            return Ok(Expr::Borrow { target: Box::new(self.nested(Self::parse_unary)?), mutable });
        }
        if self.at("-") || self.at("!") {
            let op = self.take(None)?.kind.to_string();
            // The smallest integers have no positive counterpart to negate.
            let least = match (self.peek(0).kind, self.peek(0).value.as_str()) {
                ("int", "2147483648") => Some(Expr::IntLit(i32::MIN)),
                ("int64", "9223372036854775808") => Some(Expr::I64Lit(i64::MIN)),
                _ => None,
            };
            if op == "-" && let Some(least) = least {
                self.take(None)?;
                return Ok(least);
            }
            return Ok(Expr::Unary(op, Box::new(self.nested(Self::parse_unary)?)));
        }
        self.parse_call()
    }

    fn parse_call(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.at("(") {
                let name = match expr {
                    Expr::Var(name) => name,
                    // A parenthesized statement can follow a standalone block.
                    Expr::If(..) | Expr::Match(..) if self.tokens[self.index - 1].kind == "}" => break,
                    _ => return err("parse error: only direct function calls are supported in the bootstrap compiler"),
                };
                let mut args = Vec::new();
                self.call_args(&mut args)?;
                expr = self.short_call(name, args);
            } else if self.at("?") {
                expr = self.propagate(expr)?;
            } else if self.accept(".") {
                if self.at("int") {
                    let tok = self.take(Some("int"))?;
                    let index = tok.value.parse::<usize>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid tuple field index", tok.line, tok.col)))?;
                    expr = Expr::TupleIndex(Box::new(expr), index);
                } else {
                    let field = self.take(Some("ident"))?.value;
                    // x.f(y) is f(x, y).
                    expr = if self.at("(") {
                        let mut args = vec![expr];
                        self.call_args(&mut args)?;
                        Expr::Call(field, args)
                    } else {
                        Expr::Field(Box::new(expr), field)
                    };
                }
            } else if self.accept("[") {
                let index = self.parse_expr()?;
                self.take(Some("]"))?;
                expr = Expr::Index(Box::new(expr), Box::new(index));
            } else {
                break;
            }
            self.height += 1;
            self.check_height()?;
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let tok = self.peek(0).clone();
        if self.at("ident") && tok.value == "await" && self.peek(1).kind == "["
            && (self.peek(2).kind == "]" || (self.peek(2).value == "async" && self.peek(3).kind == "{")) {
            return self.group();
        }
        if self.at_quantifier() {
            return self.quantifier();
        }
        if self.accept("int") {
            let value = tok.value.parse::<i32>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid i32 literal", tok.line, tok.col)))?;
            return Ok(Expr::IntLit(value));
        }
        if self.accept("int64") {
            let value = tok.value.parse::<i64>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid i64 literal", tok.line, tok.col)))?;
            return Ok(Expr::I64Lit(value));
        }
        if self.accept("float32") {
            // Parse directly to binary32 to avoid double rounding.
            let value = tok.value.parse::<f32>().ok().filter(|n| n.is_finite())
                .ok_or_else(|| CompileError(format!(
                    "parse error at {}:{}: invalid or overflowing f32 literal", tok.line, tok.col
                )))?;
            return Ok(Expr::F32Lit(value.to_bits()));
        }
        if self.accept("float64") {
            let value = tok
                .value
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| {
                    CompileError(format!(
                        "parse error at {}:{}: invalid or overflowing f64 literal",
                        tok.line, tok.col
                    ))
                })?;
            return Ok(Expr::F64Lit(value.to_bits()));
        }
        if self.accept("string") { return Ok(Expr::StringLit(tok.value)); }
        if self.at("{") && self.peek(1).kind != "}" && !(self.peek(1).kind == "ident" && self.peek(2).kind == ":") {
            return Ok(surface::block_expr(self.parse_block()?));
        }
        if self.accept("{") {
            let mut fields = Vec::new();
            if self.at("}") {
                return err(format!("parse error at {}:{}: records need at least one field", tok.line, tok.col));
            }
            loop {
                let name = self.take(Some("ident"))?.value;
                self.take(Some(":"))?;
                let value = self.parse_expr()?;
                fields.push((name, value));
                if !self.accept(",") { break; }
            }
            self.take(Some("}"))?;
            return Ok(Expr::RecordLit(fields));
        }
        if self.accept("[") {
            let mut items = Vec::new();
            if !self.at("]") {
                loop {
                    items.push(self.parse_expr()?);
                    if !self.accept(",") { break; }
                }
            }
            self.take(Some("]"))?;
            return Ok(Expr::ArrayLit(items));
        }
        if self.accept("true") { return Ok(Expr::BoolLit(true)); }
        if self.accept("false") { return Ok(Expr::BoolLit(false)); }
        if self.accept("tuple") {
            self.take(Some("("))?;
            let mut args = Vec::new();
            if !self.at(")") {
                loop {
                    args.push(self.parse_expr()?);
                    if !self.accept(",") { break; }
                }
            }
            self.take(Some(")"))?;
            return Ok(Expr::Call("tuple".to_string(), args));
        }
        if self.accept("par_map") {
            let var = self.binder()?;
            let in_tok = self.take(Some("ident"))?;
            if in_tok.value != "in" {
                return err(format!(
                    "parse error at {}:{}: expected 'in' after par_map binding {}, got '{}'",
                    in_tok.line, in_tok.col, var, in_tok.value
                ));
            }
            let start = self.parse_expr()?;
            self.take(Some(".."))?;
            let end = self.parse_expr()?;
            let body = self.parse_block()?;
            return Ok(Expr::ParMap {
                var,
                start: Box::new(start),
                end: Box::new(end),
                body,
            });
        }
        if self.at("match") {
            return self.match_expr();
        }
        if self.at("ident") && self.peek(1).kind == "::" {
            let enum_name = self.take(Some("ident"))?.value;
            self.take(Some("::"))?;
            let variant = self.take(Some("ident"))?.value;
            let payload = if self.accept("(") {
                let value = self.parse_expr()?;
                self.take(Some(")"))?;
                Some(Box::new(value))
            } else {
                None
            };
            return Ok(Expr::EnumConstruct { enum_name, variant, payload });
        }
        if self.accept("ident") {
            if !self.at("(") && let Some(constant) = self.constants.get(&tok.value) {
                return Ok(constant.value.clone());
            }
            if tok.value == "None" && !self.at("(") {
                return Ok(Expr::EnumConstruct { enum_name: "Option".into(), variant: tok.value, payload: None });
            }
            return Ok(Expr::Var(tok.value));
        }
        if self.accept("(") {
            let expr = self.parse_expr()?;
            if self.accept(",") {
                let mut items = vec![expr, self.parse_expr()?];
                while self.accept(",") && !self.at(")") {
                    items.push(self.parse_expr()?);
                }
                self.take(Some(")"))?;
                return Ok(Expr::Call("tuple".into(), items));
            }
            self.take(Some(")"))?;
            return Ok(expr);
        }
        if self.accept("if") {
            let cond = self.parse_expr()?;
            let then_block = self.parse_block()?;
            // An omitted arm is unit. The existing branch type check
            // still rejects a value-producing if without an else.
            let else_block = if !self.accept("else") {
                Vec::new()
            } else if self.at("if") {
                vec![Stmt::FinalExpr(self.nested(Self::parse_primary)?)]
            } else {
                self.parse_block()?
            };
            return Ok(Expr::If(Box::new(cond), then_block, else_block));
        }
        err(format!("parse error at {}:{}: expected expression, got {:?}", tok.line, tok.col, tok.value))
    }
}

pub fn parse(source: &str) -> Result<ModuleAst> {
    let mut module = Parser::new(source)?.parse_module()?;
    generics::expand(&mut module);
    Ok(module)
}

pub fn load_module(path: &Path) -> Result<ModuleAst> {
    load_module_mapped(path, None)
}

fn load_module_mapped(
    path: &Path,
    trace: Option<&mut diagnostics::SourceMap>,
) -> Result<ModuleAst> {
    load_module_from(path, trace, None)
}

fn load_module_from(
    path: &Path,
    trace: Option<&mut diagnostics::SourceMap>,
    sources: Option<&sources::Snapshot>,
) -> Result<ModuleAst> {
    // A traced load expands later, when it can locate copied statements.
    let untraced = trace.is_none();
    let mut module = ModuleAst {
        constants: Vec::new(),
        generics: Vec::new(),
        enum_templates: Vec::new(),
        enum_instances: Default::default(),
        instances: HashMap::new(),
        functions: Vec::new(),
        laws: Vec::new(),
        contracts: false,
        enums: Vec::new(),
        foreigns: Vec::new(),
        aliases: Vec::new(),
        imports: Vec::new(),
    };
    let exports = load_module_into(
        path,
        &mut HashSet::new(),
        &mut HashMap::new(),
        &mut module,
        trace,
        sources,
    )?;
    module.aliases = exports.aliases.into_values().collect();
    module.aliases.sort_by(|a, b| a.name.cmp(&b.name));
    module.constants = exports.constants.into_values().collect();
    module.constants.sort_by(|a, b| a.name.cmp(&b.name));
    for decl in module.enums.iter().chain(module.enum_templates.iter().map(|t| &t.decl)) {
        if module.aliases.iter().any(|a| a.name == decl.name) {
            return err(format!(
                "enum {} conflicts with public type alias",
                decl.name
            ));
        }
    }
    if untraced {
        generics::expand(&mut module);
    }
    Ok(module)
}

// Parse dependency headers first. Sharing only the exports of each loaded
// file keeps private names out of siblings and handles diamond imports.
fn load_module_into(
    path: &Path,
    visiting: &mut HashSet<PathBuf>,
    loaded: &mut HashMap<PathBuf, TypeExports>,
    result: &mut ModuleAst,
    mut trace: Option<&mut diagnostics::SourceMap>,
    sources: Option<&sources::Snapshot>,
) -> Result<TypeExports> {
    let builtin = sources::builtin(path);
    let key = if builtin.is_some() || sources.is_some() {
        path.to_path_buf()
    } else {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    };
    if let Some(map) = trace.as_deref_mut() {
        map.current = path.to_path_buf();
        if map.imports_only && builtin.is_none() && !key.is_file() {
            return err("only regular sources can be probed for caching");
        }
        map.fingerprint(0, key.as_os_str().as_encoded_bytes());
    }
    if let Some(exports) = loaded.get(&key) {
        return Ok(exports.clone());
    }
    if visiting.len() >= 128 {
        return err("import nesting exceeds 128 files");
    }
    if !visiting.insert(key.clone()) {
        return err(format!("circular import involving {}", key.display()));
    }
    let disk;
    let source = if let Some(name) = builtin {
        sources::standard(name).ok_or_else(|| CompileError(format!("unknown standard module std:{name}")))?
    } else if let Some(sources) = sources {
        sources.files.get(path).ok_or_else(|| CompileError(format!("missing snapshot of {}", path.display())))?.as_str()
    } else {
        disk = fs::read_to_string(path)
            .map_err(|e| CompileError(format!("failed to read {}: {e}", path.display())))?;
        &disk
    };
    if let Some(map) = trace.as_deref_mut() {
        map.fingerprint(1, source.as_bytes());
    }
    let imports_only = trace.as_ref().is_some_and(|map| map.imports_only);
    let mut parser = Parser::new_prefix(source, imports_only)?;
    parser.locations = trace
        .as_ref()
        .map(|_| diagnostics::FileLocations::default());
    let imports = parser.parse_imports()?;
    let mut enums = HashSet::new();
    for import in &imports {
        let import_path = sources::resolve(&key, import, sources)?;
        let imported = load_module_into(
            &import_path, visiting, loaded, result, trace.as_deref_mut(), sources,
        )?;
        if let Some(map) = trace.as_deref_mut() {
            map.current = path.to_path_buf();
        }
        enums.extend(imported.enums);
        for (name, constant) in imported.constants {
            if let Some(prev) = parser.constants.insert(name.clone(), constant)
                && canonical_expr(&prev.value) != canonical_expr(&parser.constants[&name].value) {
                return err(format!("{}: conflicting public constant {name}", path.display()));
            }
        }
        for (name, alias) in imported.aliases {
            if let Some(prev) = parser.aliases.insert(name.clone(), alias) {
                if prev.typ != parser.aliases[&name].typ {
                    return err(format!(
                        "{}: conflicting public type alias {name}",
                        path.display()
                    ));
                }
            }
        }
    }
    if imports_only {
        let exports = TypeExports {
            aliases: AliasMap::new(),
            constants: HashMap::new(),
            enums,
        };
        visiting.remove(&key);
        loaded.insert(key, exports.clone());
        return Ok(exports);
    }
    let module = parser.parse_declarations(imports, &enums)?;
    if let (Some(map), Some(locations)) = (trace, parser.locations) {
        map.finish_file(path, &module, locations);
    }
    enums.extend(module.enums.iter().map(|decl| decl.name.clone()));
    enums.extend(module.enum_templates.iter().map(|t| t.decl.name.clone()));
    let aliases = parser
        .aliases
        .into_iter()
        .filter(|(_, item)| item.public)
        .collect();
    let constants = parser.constants.into_iter().filter(|(_, item)| item.public).collect();
    let exports = TypeExports { aliases, constants, enums };
    visiting.remove(&key);
    loaded.insert(key, exports.clone());
    result.functions.extend(module.functions);
    result.laws.extend(module.laws);
    result.contracts |= module.contracts;
    result.instances.extend(module.instances);
    result.generics.extend(module.generics);
    result.enums.extend(module.enums);
    result.enum_templates.extend(module.enum_templates);
    result.foreigns.extend(module.foreigns);
    Ok(exports)
}

#[derive(Clone)]
pub struct Signature {
    pub params: Vec<Type>,
    pub result: Type,
    pub effects: Vec<String>,
}

pub(crate) fn types_compatible(expected: &Type, actual: &Type) -> bool {
    if expected == actual { return true; }
    // Records and tuples are immutable. Their members can lose write
    // access just like a top-level argument. Writable containers must
    // still agree on the exact element type.
    match (expected, actual) {
        (Type::Record(a), Type::Record(b)) => {
            return a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((k, t), (l, u))| k == l && types_compatible(t, u));
        }
        (Type::Tuple(a), Type::Tuple(b)) => {
            return a.len() == b.len() && a.iter().zip(b).all(|(t, u)| types_compatible(t, u));
        }
        _ => {}
    }
    if let (Type::Borrow { elem: expected_elem, mutable: false }, Type::Borrow { elem: actual_elem, mutable: true }) = (expected, actual) {
        if expected_elem == actual_elem {
            return true;
        }
    }
    if let Type::Slice(expected_elem) = expected {
        return match actual {
            Type::Array(actual_elem, _) | Type::MutSlice(actual_elem) | Type::Slice(actual_elem) => expected_elem == actual_elem,
            _ => false,
        };
    }
    if let Type::Borrow { elem: expected_inner, mutable: false } = expected {
        if let Type::Slice(expected_elem) = expected_inner.as_ref() {
            if let Type::Borrow { elem: actual_inner, .. } = actual {
                return match actual_inner.as_ref() {
                    Type::Array(actual_elem, _) | Type::MutSlice(actual_elem) | Type::Slice(actual_elem) => expected_elem == actual_elem,
                    _ => false,
                };
            }
        }
    }
    if let Type::Borrow { elem: expected_inner, mutable: true } = expected {
        if let Type::MutSlice(expected_elem) = expected_inner.as_ref() {
            if let Type::Borrow { elem: actual_inner, mutable: true } = actual {
                return match actual_inner.as_ref() {
                    Type::Array(actual_elem, _) | Type::MutSlice(actual_elem) => expected_elem == actual_elem,
                    _ => false,
                };
            }
        }
    }
    if matches!(
        expected,
        Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool | Type::Unit | Type::Str
    ) {
        if let Type::Borrow { elem, .. } = actual {
            return **elem == *expected;
        }
    }
    false
}

pub fn array_element_type(typ: &Type) -> Option<Type> {
    match peel_borrow(typ) {
        Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => Some((**elem).clone()),
        _ => None,
    }
}

fn validate_type(typ: &Type, enums: &HashMap<String, EnumDecl>, allow_borrow: bool) -> Result<()> {
    validate_type_names(typ, &|name| enums.contains_key(name), allow_borrow)
}

fn validate_type_names(
    typ: &Type,
    known: &impl Fn(&str) -> bool,
    allow_borrow: bool,
) -> Result<()> {
    match typ {
        Type::Borrow { elem, .. } => {
            if !allow_borrow {
                return err(format!(
                    "type error: second-class borrow {} is only allowed in function parameters and local let bindings",
                    typ.canonical_name()
                ));
            }
            if matches!(elem.as_ref(), Type::Borrow { .. }) {
                return err(format!("type error: nested borrow {} is not supported", typ.canonical_name()));
            }
            validate_type_names(elem, known, false)?;
        }
        Type::Tuple(items) => {
            for item in items {
                validate_type_names(item, known, false)?;
            }
        }
        Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => {
            validate_type_names(elem, known, false)?
        }
        Type::Record(fields) => {
            for (_, item) in fields {
                validate_type_names(item, known, false)?;
            }
        }
        Type::Apply(name, items) => {
            if !known(name) {
                return err(format!(
                    "type error: no generic enum {name} takes {} type argument(s), or {} is too large",
                    items.len(), generics::short(typ.canonical_name())
                ));
            }
            for item in items {
                validate_type_names(item, known, false)?;
            }
        }
        Type::Enum(name) if name != buffers::TYPE && !known(name) => {
            return err(format!("type error: unknown enum type {name}"));
        }
        _ => {}
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum PathElem {
    Field(String),
    Tuple(usize),
    Index,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BorrowPlace {
    root: String,
    scope_depth: usize,
    path: Vec<PathElem>,
}

impl BorrowPlace {
    fn display_name(&self) -> String {
        let mut out = self.root.clone();
        for elem in &self.path {
            match elem {
                PathElem::Field(name) => {
                    out.push('.');
                    out.push_str(name);
                }
                PathElem::Tuple(index) => {
                    out.push('.');
                    out.push_str(&index.to_string());
                }
                PathElem::Index => out.push_str("[_]"),
            }
        }
        out
    }
}


pub fn sys_bytes_result_type() -> Type {
    Type::Record(vec![
        ("data".to_string(), Type::Str),
        ("errno".to_string(), Type::I32),
    ])
}

pub fn sys_statx_result_type() -> Type {
    Type::Record(vec![
        ("blocks".to_string(), Type::I64),
        ("dev_major".to_string(), Type::I32),
        ("dev_minor".to_string(), Type::I32),
        ("errno".to_string(), Type::I32),
        ("gid".to_string(), Type::I32),
        ("ino".to_string(), Type::I64),
        ("mode".to_string(), Type::I32),
        ("mtime_ns".to_string(), Type::I64),
        ("nlink".to_string(), Type::I32),
        ("size".to_string(), Type::I64),
        ("uid".to_string(), Type::I32),
    ])
}

pub fn sys_pipe_result_type() -> Type {
    Type::Record(vec![
        ("errno".to_string(), Type::I32),
        ("read_fd".to_string(), Type::I32),
        ("write_fd".to_string(), Type::I32),
    ])
}

pub fn sys_wait_result_type() -> Type {
    Type::Record(vec![
        ("errno".to_string(), Type::I32),
        ("pid".to_string(), Type::I32),
        ("status".to_string(), Type::I32),
    ])
}

/// Result type for the built-in numeric conversions and float operations.
/// Callers check for shadowing by a user function before using this table.
pub fn numeric_result(name: &str) -> Option<Type> {
    match name {
        "i32" | "f32_bits" => Some(Type::I32),
        "i64" | "f64_bits" => Some(Type::I64),
        "f32" | "f32_from_bits" | "f32_sqrt" => Some(Type::F32),
        "f64" | "f64_from_bits" | "f64_sqrt" => Some(Type::F64),
        _ => None,
    }
}

pub fn is_intrinsic_function_name(name: &str) -> bool {
    matches!(name, "array" | "len" | "concat" | "substring" | "byte_string" | "bytepack" | "str_find_byte" | "str_count_byte" | "str_find" | "tuple" | "sys_is_err" | "sys_errno")
        || numeric_result(name).is_some()
        || buffers::intrinsic(name)
        || all_host_import_specs().iter().any(|spec| spec.name == name)
}

pub fn insert_host_import_signatures(functions: &mut HashMap<String, Signature>) {
    for spec in all_host_import_specs() {
        functions.insert(spec.name.to_string(), Signature {
            params: spec.params.iter().map(|param| param.typ.clone()).collect(),
            result: spec.result,
            effects: if spec.name == "sys_read_ptr" {
                vec![spec.effect.to_string(), "memory".to_string()]
            } else { vec![spec.effect.to_string()] },
        });
    }
}

#[derive(Clone, Debug)]
struct ActiveBorrow {
    place: BorrowPlace,
    mutable: bool,
}

fn places_overlap(a: &BorrowPlace, b: &BorrowPlace) -> bool {
    if a.root != b.root || a.scope_depth != b.scope_depth {
        return false;
    }
    for (left, right) in a.path.iter().zip(b.path.iter()) {
        match (left, right) {
            (PathElem::Field(f1), PathElem::Field(f2)) if f1 != f2 => return false,
            (PathElem::Tuple(i1), PathElem::Tuple(i2)) if i1 != i2 => return false,
            (PathElem::Index, PathElem::Index) => return true,
            _ => {}
        }
    }
    true
}

pub struct TypeChecker<'a> {
    module: &'a ModuleAst,
    functions: HashMap<String, Signature>,
    enums: HashMap<String, EnumDecl>,
    current_stmt: std::cell::Cell<Option<usize>>,
    uses: Option<std::cell::RefCell<ownership::Uses>>,
    task_arrays: std::cell::Cell<bool>,
    // Type arguments by call identity, with the index of the template.
    generic_calls: std::cell::RefCell<HashMap<usize, (usize, Vec<Type>)>>,
    instances: std::cell::RefCell<generics::EnumInstances>,
    resolved: std::cell::RefCell<HashMap<usize, generics::Resolved>>,
    // The type that the context of the next checked expression or block
    // expects. It only guides inference, and the usual checks still apply.
    expected: std::cell::RefCell<Option<Type>>,
    retries: std::cell::Cell<usize>,
    declarations: std::cell::RefCell<HashMap<String, std::rc::Rc<EnumDecl>>>,
}

impl<'a> TypeChecker<'a> {
    pub fn new(module: &'a ModuleAst) -> Result<Self> {
        Self::new_tracked(module, &mut None)
    }

    fn new_tracked(module: &'a ModuleAst, index: &mut Option<usize>) -> Result<Self> {
        Self::new_inner(module, index, false)
    }

    fn new_inner(module: &'a ModuleAst, index: &mut Option<usize>, buffer_runtime: bool) -> Result<Self> {
        let mut functions = HashMap::new();
        insert_host_import_signatures(&mut functions);
        if !buffer_runtime {
            buffers::register(&mut functions);
            buffers::check_names(module)?;
        }
        functions.insert("str_count_byte".to_string(), Signature {
            params: vec![Type::Str, Type::I32, Type::I32, Type::I32],
            result: Type::I32,
            effects: vec![],
        });
        functions.insert("sys_is_err".to_string(), Signature {
            params: vec![Type::I64],
            result: Type::Bool,
            effects: vec![],
        });
        functions.insert("sys_errno".to_string(), Signature {
            params: vec![Type::I64],
            result: Type::I32,
            effects: vec![],
        });
        let mut enums = HashMap::new();
        for declaration in &module.enums {
            if !buffer_runtime && declaration.name == buffers::TYPE {
                return err("type error: ByteBuffer is an opaque runtime type");
            }
            if declaration.variants.is_empty() {
                return err(format!("type error: enum {} has no variants", declaration.name));
            }
            let mut variants = HashSet::new();
            for variant in &declaration.variants {
                if !variants.insert(variant.name.clone()) {
                    return err(format!("type error: duplicate variant {} in enum {}", variant.name, declaration.name));
                }
            }
            if enums.insert(declaration.name.clone(), declaration.clone()).is_some() {
                return err(format!("type error: duplicate enum {}", declaration.name));
            }
        }
        for declaration in &module.enums {
            for variant in &declaration.variants {
                if let Some(payload) = &variant.payload {
                    validate_type(payload, &enums, false)?;
                }
            }
        }
        for foreign in &module.foreigns {
            if is_intrinsic_function_name(&foreign.name) {
                return err(format!(
                    "type error in foreign {}: foreign declarations may not capture intrinsic function names",
                    foreign.name
                ));
            }
            let mut param_names = HashSet::new();
            for param in &foreign.params {
                if !param_names.insert(param.name.clone()) {
                    return err(format!("type error in foreign {}: duplicate parameter {}", foreign.name, param.name));
                }
                validate_type(&param.typ, &enums, false)?;
                if !matches!(
                    param.typ,
                    Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Ptr | Type::Str
                ) {
                    return err(format!(
                        "type error in foreign {}: C ABI parameter {} has unsupported type {}; supported parameter types are i32, i64, f32, f64, ptr, and str",
                        foreign.name,
                        param.name,
                        param.typ.canonical_name()
                    ));
                }
            }
            validate_type(&foreign.return_type, &enums, false)?;
            if !matches!(
                foreign.return_type,
                Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Ptr | Type::Unit
            ) {
                return err(format!(
                    "type error in foreign {}: unsupported C ABI return type {}; supported return types are i32, i64, f32, f64, ptr, and unit",
                    foreign.name,
                    foreign.return_type.canonical_name()
                ));
            }
            if functions.insert(foreign.name.clone(), Signature {
                params: foreign.params.iter().map(|p| p.typ.clone()).collect(),
                result: foreign.return_type.clone(),
                effects: vec!["ffi".to_string()],
            }).is_some() {
                return err(format!("type error: duplicate function or foreign name {}", foreign.name));
            }
        }
        for (i, f) in module.functions.iter().enumerate() {
            *index = Some(i);
            for effect in &f.effects {
                if !EFFECTS.contains(&effect.as_str()) {
                    return err(format!("type error in {}: unknown effect {effect}", f.name));
                }
            }
            for param in &f.params {
                validate_type(&param.typ, &enums, true)?;
            }
            validate_type(&f.return_type, &enums, false)?;
            if functions.insert(f.name.clone(), Signature {
                params: f.params.iter().map(|p| p.typ.clone()).collect(),
                result: f.return_type.clone(),
                effects: f.effects.clone(),
            }).is_some() {
                return err(format!("type error: duplicate function name {}", f.name));
            }
        }
        *index = None;
        Self::check_templates(module, &functions, &enums)?;
        Ok(Self {
            module,
            functions,
            enums,
            current_stmt: std::cell::Cell::new(None),
            uses: None,
            task_arrays: std::cell::Cell::new(false),
            generic_calls: Default::default(),
            instances: std::cell::RefCell::new(module.enum_instances.clone()),
            resolved: Default::default(),
            expected: Default::default(),
            retries: Default::default(),
            declarations: Default::default(),
        })
    }

    pub fn check(&self) -> Result<()> {
        for f in &self.module.functions {
            self.check_function(f)?;
        }
        self.check_expanded()?;
        self.check_task_arrays().map_err(|e| CompileError(e.message))
    }

    // The legacy profile permits copying writable slices. Named tasks that
    // share or transfer an array require uniqueness throughout the call graph,
    // including callers from other files. Ownership checks individual
    // functions directly, so this entry check does not recurse.
    fn check_task_arrays(&self) -> std::result::Result<(), ownership::Issue> {
        if self.task_arrays.get() {
            ownership::Policy {strict: true, ..Default::default()}.check(self.module)?;
        }
        Ok(())
    }

    fn check_function(&self, f: &Function) -> Result<()> {
        self.current_stmt.set(None);
        let mut env = vec![HashMap::new()];
        let mut borrows = vec![Vec::new()];
        for p in &f.params {
            if env.last_mut().unwrap().insert(p.name.clone(), (p.typ.clone(), false)).is_some() {
                return err(format!("type error in {}: duplicate parameter {}", f.name, p.name));
            }
        }
        self.expect(Some(&f.return_type));
        let body_type = self.check_block(&f.body, &mut env, &mut borrows, f)?;
        if body_type != Type::Never && !types_compatible(&f.return_type, &body_type) {
            self.current_stmt
                .set(f.body.last().map(diagnostics::stmt_id));
            return err(format!(
                "type error in {}: body returns {}, declared return type is {}",
                f.name,
                body_type.canonical_name(),
                f.return_type.canonical_name()
            ));
        }
        Ok(())
    }

    fn expect(&self, typ: Option<&Type>) {
        // Only an instance of a generic enum needs a hint, and a hint cannot
        // mention one before it exists.
        if typ.is_none() || !self.has_enum_instances() {
            self.expected.take();
            return;
        }
        self.expected.replace(typ.map(|typ| peel_borrow(typ).clone()));
    }

    fn lookup(&self, env: &[HashMap<String, (Type, bool)>], name: &str) -> Option<(Type, bool)> {
        env.iter().rev().find_map(|scope| scope.get(name).cloned())
    }

    fn lookup_with_depth(&self, env: &[HashMap<String, (Type, bool)>], name: &str) -> Option<(Type, bool, usize)> {
        for (depth, scope) in env.iter().enumerate().rev() {
            if let Some((typ, mutable)) = scope.get(name) {
                return Some((typ.clone(), *mutable, depth));
            }
        }
        None
    }

    fn extract_place(&self, expr: &Expr, env: &[HashMap<String, (Type, bool)>]) -> Option<BorrowPlace> {
        self.extract_place_inner(expr, env, false)
    }

    fn extract_backing_place(&self, expr: &Expr, env: &[HashMap<String, (Type, bool)>]) -> Option<BorrowPlace> {
        self.extract_place_inner(expr, env, true)
    }

    fn expr_projects_through_shared_borrow(&self, expr: &Expr, env: &[HashMap<String, (Type, bool)>]) -> bool {
        match expr {
            Expr::Borrow { mutable: false, .. } => true,
            Expr::Borrow { target, mutable: true } => self.expr_projects_through_shared_borrow(target, env),
            Expr::Var(name) => matches!(self.lookup(env, name), Some((Type::Borrow { mutable: false, .. }, _))),
            Expr::Field(base, _) | Expr::TupleIndex(base, _) | Expr::Index(base, _) => {
                self.expr_projects_through_shared_borrow(base, env)
            }
            _ => false,
        }
    }

    fn extract_place_inner(
        &self,
        expr: &Expr,
        env: &[HashMap<String, (Type, bool)>],
        through_borrows: bool,
    ) -> Option<BorrowPlace> {
        match expr {
            Expr::Var(name) => {
                let (_, _, depth) = self.lookup_with_depth(env, name)?;
                Some(BorrowPlace { root: name.clone(), scope_depth: depth, path: Vec::new() })
            }
            Expr::Field(base, field) => {
                let mut place = self.extract_place_inner(base, env, through_borrows)?;
                place.path.push(PathElem::Field(field.clone()));
                Some(place)
            }
            Expr::TupleIndex(base, index) => {
                let mut place = self.extract_place_inner(base, env, through_borrows)?;
                place.path.push(PathElem::Tuple(*index));
                Some(place)
            }
            Expr::Index(base, _) => {
                let mut place = self.extract_place_inner(base, env, through_borrows)?;
                place.path.push(PathElem::Index);
                Some(place)
            }
            Expr::Borrow { target, .. } if through_borrows => {
                self.extract_place_inner(target, env, through_borrows)
            }
            _ => None,
        }
    }

    fn check_can_read(&self, place: &BorrowPlace, borrows: &[Vec<ActiveBorrow>], f: &Function) -> Result<()> {
        for scope in borrows {
            for active in scope {
                if active.mutable && places_overlap(&active.place, place) {
                    return err(format!(
                        "type error in {}: cannot read {} while {} is mutably borrowed",
                        f.name, place.display_name(), active.place.display_name()
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_can_mutate(&self, place: &BorrowPlace, borrows: &[Vec<ActiveBorrow>], f: &Function) -> Result<()> {
        for scope in borrows {
            for active in scope {
                if places_overlap(&active.place, place) {
                    return err(format!(
                        "type error in {}: cannot mutate {} while {} is borrowed",
                        f.name, place.display_name(), active.place.display_name()
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_can_shared_borrow(&self, place: &BorrowPlace, borrows: &[Vec<ActiveBorrow>], f: &Function) -> Result<()> {
        for scope in borrows {
            for active in scope {
                if active.mutable && places_overlap(&active.place, place) {
                    return err(format!(
                        "type error in {}: cannot immutably borrow {} while {} is mutably borrowed",
                        f.name, place.display_name(), active.place.display_name()
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_can_mut_borrow(&self, place: &BorrowPlace, borrows: &[Vec<ActiveBorrow>], f: &Function) -> Result<()> {
        for scope in borrows {
            for active in scope {
                if places_overlap(&active.place, place) {
                    if active.mutable {
                        return err(format!(
                            "type error in {}: cannot mutably borrow {} more than once at a time (conflicts with {})",
                            f.name, place.display_name(), active.place.display_name()
                        ));
                    }
                    return err(format!(
                        "type error in {}: cannot mutably borrow {} while {} is already borrowed",
                        f.name, place.display_name(), active.place.display_name()
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_place_mutability(
        &self,
        expr: &Expr,
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
    ) -> Result<()> {
        match expr {
            Expr::Var(name) => {
                let Some((typ, mutable, _)) = self.lookup_with_depth(env, name) else {
                    return err(format!("type error in {}: unknown variable {name}", f.name));
                };
                match typ {
                    Type::Borrow { mutable: true, .. } => Ok(()),
                    Type::Borrow { mutable: false, .. } => {
                        err(format!("type error in {}: cannot mutably borrow through immutable borrow {name}", f.name))
                    }
                    _ if mutable => Ok(()),
                    _ => err(format!("type error in {}: cannot mutably borrow immutable variable {name}", f.name)),
                }
            }
            Expr::Field(base, _) | Expr::TupleIndex(base, _) => {
                self.check_place_mutability(base, env, borrows, f)
            }
            Expr::Index(base, _) => {
                self.check_place_mutability(base, env, borrows, f)?;
                let base_type = self.check_expr_mode(base, env, borrows, f, false)?;
                if matches!(peel_borrow(&base_type), Type::Slice(_) | Type::Str) {
                    return err(format!(
                        "type error in {}: cannot mutably borrow element of immutable {}",
                        f.name, peel_borrow(&base_type).as_str()
                    ));
                }
                Ok(())
            }
            _ => err(format!("type error in {}: borrow target must be a variable, field, or array element", f.name)),
        }
    }

    fn check_block(
        &self,
        block: &Block,
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
    ) -> Result<Type> {
        let expected = self.expected.take();
        env.push(HashMap::new());
        borrows.push(Vec::new());
        let mut result = Type::Unit;
        let mut tasks = tasks::Scope::default();
        for stmt in block {
            let outer = self.current_stmt.replace(Some(diagnostics::stmt_id(stmt)));
            tasks.check(stmt, f, &self.functions)?;
            match stmt {
                Stmt::Let { name, typ, expr, mutable, .. } => {
                    if let Some(task) = name.strip_prefix(tasks::TASK)
                        && self.lookup(env, task).is_some() {
                        return err(format!("type error in {}: async binding {task} shadows a local", f.name));
                    }
                    if let Some(annotation) = typ {
                        validate_type(annotation, &self.enums, true)?;
                    }
                    borrows.push(Vec::new());
                    self.expect(typ.as_ref());
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    let temp_borrows = borrows.pop().unwrap();
                    let expr_type = expr_type_res?;
                    let resolved = typ.clone().unwrap_or_else(|| expr_type.clone());
                    if (name == FOR_INDEX || name == FOR_LIMIT) && expr_type != Type::I32 {
                        let bound = if name == FOR_INDEX { "start" } else { "end" };
                        return err(format!(
                            "type error in {}: for range {bound} must be i32, got {}",
                            f.name,
                            expr_type.canonical_name()
                        ));
                    }
                    if !types_compatible(&resolved, &expr_type) {
                        return err(format!("type error in {}: let {name} is {}, initializer is {}",
                            f.name, resolved.canonical_name(), expr_type.canonical_name()));
                    }
                    if matches!(resolved, Type::Borrow { .. }) {
                        if *mutable {
                            return err(format!("type error in {}: borrow binding {name} cannot be declared mutable", f.name));
                        }
                        if !temp_borrows.is_empty() {
                            borrows.last_mut().unwrap().extend(temp_borrows);
                        } else if let Some(place) = self.extract_place(expr, env) {
                            let is_mut = matches!(resolved, Type::Borrow { mutable: true, .. });
                            if is_mut {
                                self.check_can_mut_borrow(&place, borrows, f)?;
                            } else {
                                self.check_can_shared_borrow(&place, borrows, f)?;
                            }
                            borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: is_mut });
                        }
                    } else if matches!(resolved, Type::Slice(_))
                        && matches!(expr_type, Type::Array(_, _) | Type::MutSlice(_))
                    {
                        if let Some(place) = self.extract_backing_place(expr, env) {
                            self.check_can_shared_borrow(&place, borrows, f)?;
                            borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: false });
                        }
                    }
                    if env.last().unwrap().contains_key(name) {
                        return err(format!("type error in {}: duplicate local {name}", f.name));
                    }
                    env.last_mut().unwrap().insert(name.clone(), (resolved, *mutable));
                    result = Type::Unit;
                }
                Stmt::Assign { name, expr } => {
                    let Some((typ, mutable, depth)) = self.lookup_with_depth(env, name) else {
                        return err(format!("type error in {}: unknown variable {name}", f.name));
                    };
                    if matches!(typ, Type::Borrow { .. }) {
                        return err(format!("type error in {}: cannot reassign borrow variable {name}", f.name));
                    }
                    if !mutable {
                        return err(format!("type error in {}: cannot assign immutable variable {name}", f.name));
                    }
                    borrows.push(Vec::new());
                    self.expect(Some(&typ));
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    let expr_type = expr_type_res?;
                    let place = BorrowPlace { root: name.clone(), scope_depth: depth, path: Vec::new() };
                    self.check_can_mutate(&place, borrows, f)?;
                    if !types_compatible(&typ, &expr_type) {
                        return err(format!("type error in {}: assignment to {name} expects {}, got {}",
                            f.name, typ.canonical_name(), expr_type.canonical_name()));
                    }
                    result = Type::Unit;
                }
                Stmt::Return(expr) => {
                    borrows.push(Vec::new());
                    self.expect(Some(&f.return_type));
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    let expr_type = expr_type_res?;
                    if expr_type != Type::Never && !types_compatible(&f.return_type, &expr_type) {
                        return err(format!("type error in {}: return expects {}, got {}",
                            f.name, f.return_type.canonical_name(), expr_type.canonical_name()));
                    }
                    result = Type::Never;
                }
                Stmt::ExprStmt(expr) => {
                    borrows.push(Vec::new());
                    let res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    res?;
                    result = Type::Unit;
                }
                Stmt::FinalExpr(expr) => {
                    borrows.push(Vec::new());
                    self.expect(expected.as_ref());
                    let res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    result = res?;
                }
                Stmt::IndexAssign { array, index, expr } => {
                    borrows.push(Vec::new());
                    let assign_res = (|| -> Result<()> {
                        let array_type = self.check_expr_mode(array, env, borrows, f, false)?;
                        if self.expr_projects_through_shared_borrow(array, env) {
                            if let Some(place) = self.extract_place(array, env) {
                                return err(format!("type error in {}: cannot mutate elements through immutable borrow {}", f.name, place.root));
                            }
                            return err(format!("type error in {}: cannot mutate elements through immutable borrow", f.name));
                        }
                        let element_type = match &array_type {
                            Type::Borrow { mutable: false, .. } => {
                                return err(format!("type error in {}: cannot mutate elements through immutable borrow", f.name));
                            }
                            Type::Borrow { elem, mutable: true } => {
                                let Some(elem_type) = array_element_type(elem).filter(|_| matches!(elem.as_ref(), Type::Array(_, _) | Type::MutSlice(_))) else {
                                    let help = if let Type::Slice(item) = elem.as_ref() {
                                        format!(". Declare the parameter as &mut [mut {}] to write elements", item.canonical_name())
                                    } else {
                                        String::new()
                                    };
                                    return err(format!("type error in {}: index assignment target must be mutable array memory, got {}{help}", f.name, array_type.canonical_name()));
                                };
                                elem_type
                            }
                            Type::Array(_, _) | Type::MutSlice(_) => {
                                if let Expr::Var(name) = array {
                                    if let Some((_, false)) = self.lookup(env, name) {
                                        return err(format!("type error in {}: cannot mutate elements of immutable array {name}", f.name));
                                    }
                                }
                                array_element_type(&array_type).unwrap()
                            }
                            _ => {
                                return err(format!("type error in {}: index assignment target must be mutable array memory, got {}", f.name, array_type.as_str()));
                            }
                        };
                        if let Some(mut place) = self.extract_place(array, env) {
                            place.path.push(PathElem::Index);
                            self.check_can_mutate(&place, borrows, f)?;
                        }
                        borrows.push(Vec::new());
                        let index_type_res = self.check_expr(index, env, borrows, f);
                        borrows.pop();
                        let index_type = index_type_res?;
                        if *peel_borrow(&index_type) != Type::I32 {
                            return err(format!("type error in {}: array index must be i32, got {}", f.name, index_type.as_str()));
                        }
                        borrows.push(Vec::new());
                        self.expect(Some(&element_type));
                        let value_type_res = self.check_expr(expr, env, borrows, f);
                        borrows.pop();
                        let value_type = value_type_res?;
                        if !types_compatible(&element_type, &value_type) {
                            return err(format!(
                                "type error in {}: array element assignment expects {}, got {}",
                                f.name,
                                element_type.canonical_name(),
                                value_type.canonical_name()
                            ));
                        }
                        Ok(())
                    })();
                    borrows.pop();
                    assign_res?;
                    result = Type::Unit;
                }
                Stmt::While { cond, body } => {
                    borrows.push(Vec::new());
                    let cond_type_res = self.check_expr(cond, env, borrows, f);
                    borrows.pop();
                    let cond_type = cond_type_res?;
                    if *peel_borrow(&cond_type) != Type::Bool {
                        return err(format!("type error in {}: while condition must be bool, got {}", f.name, cond_type.as_str()));
                    }
                    self.check_block(body, env, borrows, f)?;
                    result = Type::Unit;
                }
                Stmt::Break | Stmt::Continue => {
                    result = Type::Never;
                }
            }
            // On error, retain the innermost failing statement for the caller.
            self.current_stmt.set(outer);
        }
        if let Err(error) = tasks.finish(f) {
            self.current_stmt.set(block.iter().find(|stmt|
                matches!(stmt, Stmt::Let{name,..} if name.starts_with(tasks::TASK))).map(diagnostics::stmt_id));
            return Err(error);
        }
        borrows.pop();
        env.pop();
        Ok(result)
    }

    fn check_expr(
        &self,
        expr: &Expr,
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
    ) -> Result<Type> {
        self.check_expr_mode(expr, env, borrows, f, true)
    }

    fn check_expr_mode(
        &self,
        expr: &Expr,
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
        check_read: bool,
    ) -> Result<Type> {
        let typ = self.infer_expr_mode(expr, env, borrows, f, check_read)?;
        if let Some(uses) = &self.uses {
            // An index can evaluate arbitrary code. Leave that expression
            // to the recursive visitor, which checks the subscript too.
            let place = self.extract_place(expr, env)
                .filter(|p| !p.path.contains(&PathElem::Index))
                .map(|p| {
                    let through_loan = matches!(env[p.scope_depth][&p.root].0, Type::Borrow { .. });
                    let borrowed = through_loan
                        || borrows.iter().flatten().any(|loan| places_overlap(&loan.place, &p));
                    (p, borrowed)
                });
            uses.borrow_mut().record(expr, &typ, place);
        }
        Ok(typ)
    }

    fn infer_expr_mode(
        &self,
        expr: &Expr,
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
        check_read: bool,
    ) -> Result<Type> {
        let expected = self.expected.take();
        if check_read && matches!(expr, Expr::Var(_) | Expr::Field(_, _) | Expr::TupleIndex(_, _) | Expr::Index(_, _)) {
            if let Some(place) = self.extract_place(expr, env) {
                self.check_can_read(&place, borrows, f)?;
            }
        }
        match expr {
            Expr::IntLit(_) => Ok(Type::I32),
            Expr::I64Lit(_) => Ok(Type::I64),
            Expr::F32Lit(_) => Ok(Type::F32),
            Expr::F64Lit(_) => Ok(Type::F64),
            Expr::BoolLit(_) => Ok(Type::Bool),
            Expr::StringLit(_) => Ok(Type::Str),
            Expr::Var(name) => {
                if let Some((typ, _)) = self.lookup(env, name) {
                    Ok(typ)
                } else {
                    let known = env.iter().flat_map(HashMap::keys).map(String::as_str);
                    let help = surface::suggest(name, known);
                    err(format!("type error in {}: unknown variable {name}{help}", f.name))
                }
            }
            Expr::Borrow { target, mutable } => {
                let target_type = self.check_expr_mode(target, env, borrows, f, false)?;
                let Some(place) = self.extract_place(target, env) else {
                    return err(format!("type error in {}: borrow target must be a variable, field, or array element", f.name));
                };
                if *mutable {
                    self.check_place_mutability(target, env, borrows, f)?;
                    self.check_can_mut_borrow(&place, borrows, f)?;
                    borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: true });
                } else {
                    self.check_can_shared_borrow(&place, borrows, f)?;
                    borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: false });
                }
                Ok(Type::Borrow { elem: Box::new(peel_borrow(&target_type).clone()), mutable: *mutable })
            }
            Expr::Unary(op, inner) => {
                let inner_type = self.check_expr(inner, env, borrows, f)?;
                match (op.as_str(), peel_borrow(&inner_type)) {
                    ("-", Type::I32) => Ok(Type::I32),
                    ("-", Type::I64) => Ok(Type::I64),
                    ("-", Type::F32) => Ok(Type::F32),
                    ("-", Type::F64) => Ok(Type::F64),
                    ("!", Type::Bool) => Ok(Type::Bool),
                    _ => err(format!("type error in {}: unary {op} cannot apply to {}", f.name, inner_type.as_str())),
                }
            }
            Expr::Binary(op, left, right) => {
                let lt = self.check_expr(left, env, borrows, f)?;
                let rt = self.check_expr(right, env, borrows, f)?;
                let lp = peel_borrow(&lt);
                let rp = peel_borrow(&rt);
                match op.as_str() {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
                        if lp == rp
                            && (matches!(lp, Type::I32 | Type::I64)
                                || matches!(lp, Type::F32 | Type::F64) && matches!(op.as_str(), "+" | "-" | "*" | "/"))
                        {
                            Ok(lp.clone())
                        } else {
                            err(format!(
                                "type error in {}: operator {op} requires matching numeric operands of a supported type, got {} and {}",
                                f.name,
                                lt.canonical_name(),
                                rt.canonical_name()
                            ))
                        }
                    }
                    "<" | "<=" | ">" | ">=" => {
                        if lp == rp && matches!(lp, Type::I32 | Type::I64 | Type::F32 | Type::F64) {
                            Ok(Type::Bool)
                        } else {
                            err(format!(
                                "type error in {}: comparison requires matching numeric operands, got {} and {}",
                                f.name,
                                lt.canonical_name(),
                                rt.canonical_name()
                            ))
                        }
                    }
                    "==" | "!=" => {
                        if lp != rp {
                            err(format!(
                                "type error in {}: equality operands differ: {} and {}",
                                f.name,
                                lt.canonical_name(),
                                rt.canonical_name()
                            ))
                        } else if matches!(
                            lp,
                            Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool | Type::Str
                        ) {
                            Ok(Type::Bool)
                        } else {
                            err(format!("type error in {}: equality is not implemented for {}", f.name, lt.as_str()))
                        }
                    }
                    "&&" | "||" => {
                        if *lp == Type::Bool && *rp == Type::Bool { Ok(Type::Bool) } else {
                            err(format!("type error in {}: logical operators require bool operands", f.name))
                        }
                    }
                    _ => err(format!("internal error: unknown operator {op}")),
                }
            }
            Expr::Call(name, args) => {
                borrows.push(Vec::new());
                self.expect(expected.as_ref());
                let call_result = self.check_call(name, args, env, borrows, f);
                borrows.pop();
                call_result
            }
            Expr::ArrayLit(items) => {
                if items.is_empty() {
                    return err(format!("type error in {}: empty array literals cannot infer an element type", f.name));
                }
                if let Some(Type::Array(t, _) | Type::Slice(t) | Type::MutSlice(t)) = &expected {
                    self.expect(Some(t));
                }
                let element_type = self.check_expr(&items[0], env, borrows, f)?;
                if matches!(element_type, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot be stored in an array", f.name));
                }
                for item in &items[1..] {
                    self.expect(Some(&element_type));
                    let item_type = self.check_expr(item, env, borrows, f)?;
                    if item_type != element_type {
                        return err(format!(
                            "type error in {}: array elements have types {} and {}",
                            f.name,
                            element_type.canonical_name(),
                            item_type.canonical_name()
                        ));
                    }
                }
                Ok(Type::Array(Box::new(element_type), items.len()))
            }
            Expr::RecordLit(fields) => {
                let mut typed_fields = Vec::new();
                for (name, value) in fields {
                    if typed_fields.iter().any(|(existing, _)| existing == name) {
                        return err(format!("type error in {}: duplicate record field {name}", f.name));
                    }
                    if let Some(Type::Record(fields)) = &expected {
                        self.expect(fields.iter().find(|(field, _)| field == name).map(|(_, t)| t));
                    }
                    let typ = self.check_expr(value, env, borrows, f)?;
                    if matches!(typ, Type::Borrow { .. }) {
                        return err(format!("type error in {}: second-class borrow cannot be stored in record field {name}", f.name));
                    }
                    typed_fields.push((name.clone(), typ));
                }
                typed_fields.sort_by(|a, b| a.0.cmp(&b.0));
                Ok(Type::Record(typed_fields))
            }
            Expr::Field(record, field) => {
                let record_type = self.check_expr_mode(record, env, borrows, f, false)?;
                let peeled = peel_borrow(&record_type);
                let type_name = record_type.canonical_name();
                let Type::Record(fields) = peeled else {
                    return err(format!("type error in {}: field access requires a record, got {}", f.name, type_name));
                };
                let Some((_, typ)) = fields.iter().find(|(name, _)| name == field) else {
                    return err(format!("type error in {}: record {} has no field {field}", f.name, type_name));
                };
                Ok(typ.clone())
            }
            Expr::TupleIndex(tuple, field) => {
                let tuple_type = self.check_expr_mode(tuple, env, borrows, f, false)?;
                let peeled = peel_borrow(&tuple_type);
                let type_name = tuple_type.canonical_name();
                let Type::Tuple(items) = peeled else {
                    return err(format!("type error in {}: field access requires a tuple, got {}", f.name, type_name));
                };
                if *field >= items.len() {
                    return err(format!("type error in {}: tuple field .{field} is out of range for {}", f.name, type_name));
                }
                Ok(items[*field].clone())
            }
            Expr::Index(array, index) => {
                let array_type = self.check_expr_mode(array, env, borrows, f, false)?;
                let element_type = if *peel_borrow(&array_type) == Type::Str {
                    Type::I32
                } else if let Some(element_type) = array_element_type(&array_type) {
                    element_type
                } else {
                    return err(format!("type error in {}: indexing requires an array, slice, or string, got {}", f.name, array_type.as_str()));
                };
                let index_type = self.check_expr(index, env, borrows, f)?;
                if *peel_borrow(&index_type) != Type::I32 {
                    return err(format!("type error in {}: array index must be i32, got {}", f.name, index_type.as_str()));
                }
                Ok(element_type)
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                let (source, spelled) = (enum_name, variant);
                use std::borrow::Cow;
                let (mut enum_name, mut variant, mut payload) = (Cow::Borrowed(enum_name), Cow::Borrowed(variant), payload.as_ref());
                let mut checked = None;
                if source == surface::TRY {
                    // The early return of `?` rebuilds the failure for the
                    // return type of this function.
                    let returned = match &expected {
                        Some(Type::Enum(name)) => self.enum_decl(name).filter(|d| surface::outcome(d).is_some()),
                        _ => None,
                    };
                    let Some(declaration) = returned else {
                        return err(format!(
                            "type error in {}: ? returns early on failure, so the function must return an Option or Result, not {}",
                            f.name, f.return_type.canonical_name()
                        ));
                    };
                    let failure = &declaration.variants[surface::outcome(&declaration).unwrap().1];
                    (enum_name, variant) = (Cow::Owned(declaration.name.clone()), Cow::Owned(failure.name.clone()));
                    // None carries nothing. The arm check rejects mixing the two.
                    if failure.payload.is_none() {
                        payload = None;
                    }
                } else if let Some((instance, actual)) = self.generic_construct(&enum_name, &variant, expected.as_ref(), f, || {
                    payload.map(|payload| self.check_expr(payload, env, borrows, f)).transpose()
                })? {
                    (enum_name, checked) = (Cow::Owned(instance), actual);
                }
                if *source != *enum_name || *spelled != *variant {
                    self.resolve_enum(expr, generics::Resolved::Construct {
                        enum_name: enum_name.to_string(), variant: variant.to_string(), payload: payload.is_some(),
                    });
                }
                let (enum_name, variant): (&String, &String) = (&enum_name, &variant);
                let Some(declaration) = self.enum_decl(enum_name) else {
                    return err(format!("type error in {}: unknown enum type {enum_name}", f.name));
                };
                let Some(declared) = declaration.variants.iter().find(|item| item.name == *variant) else {
                    return err(format!("type error in {}: enum {enum_name} has no variant {variant}", f.name));
                };
                match (&declared.payload, payload) {
                    (Some(expected), Some(actual)) => {
                        let actual_type = match checked {
                            Some(typ) => typ,
                            None => {
                                self.expect(Some(expected));
                                self.check_expr(actual, env, borrows, f)?
                            }
                        };
                        if matches!(actual_type, Type::Borrow { .. }) {
                            return err(format!("type error in {}: second-class borrow cannot be stored in enum variant {enum_name}::{variant}", f.name));
                        }
                        if !types_compatible(expected, &actual_type) {
                            return err(format!(
                                "type error in {}: variant {enum_name}::{variant} expects {}, got {}",
                                f.name,
                                expected.canonical_name(),
                                actual_type.canonical_name()
                            ));
                        }
                    }
                    (Some(expected), None) => {
                        return err(format!("type error in {}: variant {enum_name}::{variant} expects a {} payload", f.name, expected.as_str()));
                    }
                    (None, Some(_)) => {
                        return err(format!("type error in {}: variant {enum_name}::{variant} does not take a payload", f.name));
                    }
                    (None, None) => {}
                }
                Ok(Type::Enum(enum_name.clone()))
            }
            Expr::Match(scrutinee, arms) => {
                borrows.push(Vec::new());
                let res = (|| -> Result<Type> {
                    let scrutinee_type = self.check_expr(scrutinee, env, borrows, f)?;
                    let type_name = || scrutinee_type.canonical_name();
                    let propagates = arms.first().is_some_and(|arm| arm.enum_name == surface::TRY);
                    let Type::Enum(enum_name) = peel_borrow(&scrutinee_type).clone() else {
                        if propagates {
                            return err(format!("type error in {}: ? needs an Option or Result, got {}", f.name, type_name()));
                        }
                        return err(format!("type error in {}: match requires an enum, got {}", f.name, type_name()));
                    };
                    let Some(declaration) = self.enum_decl(&enum_name) else {
                        return err(format!("type error in {}: cannot match opaque {enum_name}", f.name));
                    };
                    let mut seen: Vec<String> = Vec::with_capacity(arms.len());
                    let mut wildcard = false;
                    let mut result: Option<Type> = None;
                    let outcome = surface::outcome(&declaration);
                    if propagates {
                        let Some((_, failure)) = outcome else {
                            return err(format!("type error in {}: ? needs an Option or Result, got {}", f.name, type_name()));
                        };
                        // The two kinds of failure carry different information.
                        if let Type::Enum(returned) = &f.return_type
                            && let Some(target) = self.enum_decl(returned)
                            && let Some((_, other)) = surface::outcome(&target)
                            && target.variants[other].name != declaration.variants[failure].name
                        {
                            return err(format!(
                                "type error in {}: ? on {} cannot return early from a function that returns {}",
                                f.name, type_name(), f.return_type.canonical_name()
                            ));
                        }
                    }
                    let mut found = Vec::new();
                    let template = self.template_name(&enum_name);
                    for written in arms {
                        let mut arm = std::borrow::Cow::Borrowed(written);
                        if arm.enum_name.is_empty() || Some(arm.enum_name.as_str()) == template {
                            arm.to_mut().enum_name = enum_name.clone();
                        } else if arm.enum_name == surface::TRY {
                            let (success, failure) = outcome.expect("checked outcome");
                            let index = if arm.variant == surface::TRY { failure } else { success };
                            let variant = &declaration.variants[index];
                            let arm = arm.to_mut();
                            arm.enum_name = enum_name.clone();
                            arm.variant = variant.name.clone();
                            if variant.payload.is_none() {
                                arm.binding = None;
                            }
                        }
                        if arm.enum_name != enum_name {
                            return err(format!("type error in {}: match arm {}::{} does not match scrutinee enum {}", f.name, arm.enum_name, arm.variant, enum_name));
                        }
                        if seen.contains(&arm.variant) {
                            return err(format!("type error in {}: duplicate match arm {}", f.name, arm.variant));
                        }
                        seen.push(arm.variant.clone());
                        if arm.variant == surface::WILDCARD {
                            wildcard = true;
                            if seen.len() > declaration.variants.len() {
                                // Guarded arms already contain a copy of it.
                                if written.binding.is_some() {
                                    seen.pop();
                                    break;
                                }
                                return err(format!("type error in {}: the _ arm is unreachable, every variant of {enum_name} already has an arm", f.name));
                            }
                        }
                        let Some(variant) = declaration.variants.iter().find(|item| item.name == arm.variant || wildcard) else {
                            return err(format!("type error in {}: enum {} has no variant {}", f.name, enum_name, arm.variant));
                        };
                        match (&variant.payload, &arm.binding) {
                            _ if wildcard => {}
                            (Some(_), None) => {
                                return err(format!("type error in {}: match arm {}::{} must bind its payload", f.name, enum_name, arm.variant));
                            }
                            (None, Some(_)) => {
                                return err(format!("type error in {}: match arm {}::{} has no payload to bind", f.name, enum_name, arm.variant));
                            }
                            _ => {}
                        }
                        found.push((arm.variant.clone(), arm.binding.is_some() && !wildcard));
                        env.push(HashMap::new());
                        if let (false, Some(payload), Some(binding)) = (wildcard, &variant.payload, &arm.binding) {
                            env.last_mut().unwrap().insert(binding.clone(), (payload.clone(), false));
                        }
                        // Check the source statements, whose positions are known.
                        self.expect(expected.as_ref().or(result.as_ref()));
                        let arm_type = self.check_block(&written.body, env, borrows, f);
                        env.pop();
                        let arm_type = arm_type?;
                        if matches!(arm_type, Type::Borrow { .. }) {
                            return err(format!("type error in {}: second-class borrow cannot escape a match arm", f.name));
                        }
                        if arm_type != Type::Never {
                            if let Some(existing) = &result {
                                if *existing != arm_type {
                                    return err(format!(
                                        "type error in {}: match arms return {} and {}",
                                        f.name,
                                        existing.canonical_name(),
                                        arm_type.canonical_name()
                                    ));
                                }
                            } else {
                                result = Some(arm_type);
                            }
                        }
                    }
                    if !wildcard && seen.len() != declaration.variants.len() {
                        let missing = declaration.variants.iter()
                            .filter(|variant| !seen.contains(&variant.name))
                            .map(|variant| variant.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ");
                        return err(format!("type error in {}: non-exhaustive match on {}; missing {}", f.name, enum_name, missing));
                    }
                    let rewritten = found.len() != arms.len() || arms.iter().zip(&found).any(|(arm, (variant, binds))| {
                        arm.enum_name != enum_name || arm.variant != *variant || arm.binding.is_some() != *binds
                    });
                    if rewritten {
                        self.resolve_enum(expr, generics::Resolved::Match { enum_name, arms: found });
                    }
                    Ok(result.unwrap_or(Type::Never))
                })();
                borrows.pop();
                res
            }
            Expr::If(cond, then_block, else_block) => {
                borrows.push(Vec::new());
                let cond_type_res = self.check_expr(cond, env, borrows, f);
                borrows.pop();
                let cond_type = cond_type_res?;
                if *peel_borrow(&cond_type) != Type::Bool {
                    return err(format!("type error in {}: if condition must be bool, got {}", f.name, cond_type.as_str()));
                }
                self.expect(expected.as_ref());
                let tt = self.check_block(then_block, env, borrows, f)?;
                self.expect(expected.as_ref().or(Some(&tt)));
                let et = self.check_block(else_block, env, borrows, f)?;
                if matches!(tt, Type::Borrow { .. }) || matches!(et, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot escape an if expression", f.name));
                }
                if tt == et || surface::is_block(cond, else_block) { Ok(tt) }
                else if tt == Type::Never { Ok(et) }
                else if et == Type::Never { Ok(tt) }
                else {
                    err(format!("type error in {}: if branches return {} and {}", f.name, tt.canonical_name(), et.canonical_name()))
                }
            }
            Expr::ParMap { var, start, end, body } => {
                borrows.push(Vec::new());
                let range_res = (|| -> Result<()> {
                    let start_type = self.check_expr(start, env, borrows, f)?;
                    if *peel_borrow(&start_type) != Type::I32 {
                        return err(format!(
                            "type error in {}: par_map range start must be i32, got {}",
                            f.name, start_type.as_str()
                        ));
                    }
                    let end_type = self.check_expr(end, env, borrows, f)?;
                    if *peel_borrow(&end_type) != Type::I32 {
                        return err(format!(
                            "type error in {}: par_map range end must be i32, got {}",
                            f.name, end_type.as_str()
                        ));
                    }
                    Ok(())
                })();
                borrows.pop();
                range_res?;

                validate_no_return_in_par_block(body, &f.name)?;

                let mut bound = HashSet::new();
                bound.insert(var.clone());
                let mut free_vars = Vec::new();
                collect_free_vars_block(body, &bound, &mut free_vars);

                borrows.push(Vec::new());
                let body_res = (|| -> Result<Type> {
                    let mut captured_scope = HashMap::new();
                    for cap_name in &free_vars {
                        if let Some((orig_type, _orig_mut, depth)) = self.lookup_with_depth(env, cap_name) {
                            if var.starts_with(tasks::TASK) && !tasks::plain(&orig_type) {
                                if !tasks::shared_input(&orig_type) {
                                    return err(format!("type error in {}: named async task cannot capture {cap_name}. Use an await group for nested storage", f.name));
                                }
                                self.task_arrays.set(true);
                            }
                            let place = BorrowPlace {
                                root: cap_name.clone(),
                                scope_depth: depth,
                                path: Vec::new(),
                            };
                            self.check_can_shared_borrow(&place, borrows, f)?;
                            let frozen = freeze_type_for_par(&orig_type, &self.all_enums(), &f.name, cap_name)?;
                            borrows.last_mut().unwrap().push(ActiveBorrow {
                                place,
                                mutable: false,
                            });
                            captured_scope.insert(cap_name.clone(), (frozen, false));
                        }
                    }
                    let mut par_env = vec![captured_scope];
                    let mut index_scope = HashMap::new();
                    index_scope.insert(var.clone(), (Type::I32, false));
                    par_env.push(index_scope);
                    let mut par_borrows = vec![Vec::new()];
                    let pure_f = Function {
                        name: f.name.clone(),
                        params: f.params.clone(),
                        return_type: f.return_type.clone(),
                        effects: Vec::new(),
                        body: Vec::new(),
                        start: f.start,
                        end: f.end,
                    };
                    let elem_type = self.check_block(body, &mut par_env, &mut par_borrows, &pure_f)?;
                    if var.starts_with(tasks::TASK) && !tasks::plain(&elem_type) {
                        if !tasks::owned_output(&elem_type) {
                            return err(format!("type error in {}: named async task must return a scalar, string, plain record or tuple, or an owned array of plain elements", f.name));
                        }
                        self.task_arrays.set(true);
                    }
                    if matches!(elem_type, Type::Borrow { .. }) {
                        return err(format!(
                            "type error in {}: second-class borrow cannot escape par_map",
                            f.name
                        ));
                    }
                    if matches!(elem_type, Type::Unit | Type::Never) {
                        return err(format!(
                            "type error in {}: par_map body must return a value, got {}",
                            f.name, elem_type.as_str()
                        ));
                    }
                    Ok(Type::MutSlice(Box::new(elem_type)))
                })();
                borrows.pop();
                body_res
            }
        }
    }

    fn check_call(
        &self,
        name: &str,
        args: &[Expr],
        env: &mut Vec<HashMap<String, (Type, bool)>>,
        borrows: &mut Vec<Vec<ActiveBorrow>>,
        f: &Function,
    ) -> Result<Type> {
        let expected = self.expected.take();
        if name == "tuple" {
            if args.len() < 2 {
                return err(format!("type error in {}: tuple expects at least two elements", f.name));
            }
            let mut items = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                if let Some(Type::Tuple(items)) = &expected {
                    self.expect(items.get(index));
                }
                let item = self.check_expr(arg, env, borrows, f)?;
                if matches!(item, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot be stored in a tuple", f.name));
                }
                items.push(item);
            }
            return Ok(Type::Tuple(items));
        }
        if numeric_result(name).is_some() && !self.functions.contains_key(name)
        {
            if args.len() != 1 {
                return err(format!(
                    "type error in {}: {name} expects one argument",
                    f.name
                ));
            }
            let actual = self.check_expr(&args[0], env, borrows, f)?;
            return match (name, peel_borrow(&actual)) {
                ("i32", Type::I64 | Type::F32 | Type::F64) | ("f32_bits", Type::F32) => Ok(Type::I32),
                ("i64", Type::I32 | Type::F32 | Type::F64) | ("f64_bits", Type::F64) => Ok(Type::I64),
                ("f32", Type::I32 | Type::I64 | Type::F64)
                | ("f32_from_bits", Type::I32)
                | ("f32_sqrt", Type::F32) => Ok(Type::F32),
                ("f64", Type::I32 | Type::I64 | Type::F32)
                | ("f64_from_bits", Type::I64)
                | ("f64_sqrt", Type::F64) => Ok(Type::F64),
                _ => err(format!(
                    "type error in {}: {name} cannot be applied to {}",
                    f.name,
                    actual.as_str()
                )),
            };
        }
        if name == "substring" {
            if args.len() != 3 {
                return err(format!("type error in {}: substring expects string, start, and length arguments", f.name));
            }
            let string_type = self.check_expr(&args[0], env, borrows, f)?;
            if *peel_borrow(&string_type) != Type::Str {
                return err(format!("type error in {}: substring first argument must be str, got {}", f.name, string_type.as_str()));
            }
            for (index, arg) in args[1..].iter().enumerate() {
                let actual = self.check_expr(arg, env, borrows, f)?;
                if *peel_borrow(&actual) != Type::I32 {
                    return err(format!("type error in {}: substring argument {} must be i32, got {}", f.name, index + 2, actual.as_str()));
                }
            }
            return Ok(Type::Str);
        }
        if name == "byte_string" {
            if args.len() != 1 {
                return err(format!("type error in {}: byte_string expects exactly one i32 byte argument", f.name));
            }
            let actual = self.check_expr(&args[0], env, borrows, f)?;
            if *peel_borrow(&actual) != Type::I32 {
                return err(format!("type error in {}: byte_string argument must be i32, got {}", f.name, actual.as_str()));
            }
            return Ok(Type::Str);
        }
        if name == "str_find_byte" {
            if args.len() != 3 {
                return err(format!("type error in {}: str_find_byte expects string, byte, and start arguments", f.name));
            }
            let string_type = self.check_expr(&args[0], env, borrows, f)?;
            if *peel_borrow(&string_type) != Type::Str {
                return err(format!("type error in {}: str_find_byte first argument must be str, got {}", f.name, string_type.as_str()));
            }
            for (index, arg) in args[1..].iter().enumerate() {
                let actual = self.check_expr(arg, env, borrows, f)?;
                if *peel_borrow(&actual) != Type::I32 {
                    return err(format!("type error in {}: str_find_byte argument {} must be i32, got {}", f.name, index + 2, actual.as_str()));
                }
            }
            return Ok(Type::I32);
        }
        if name == "str_find" {
            if args.len() != 3 {
                return err(format!("type error in {}: str_find expects haystack, needle, and start arguments", f.name));
            }
            for (index, arg) in args[0..2].iter().enumerate() {
                let actual = self.check_expr(arg, env, borrows, f)?;
                if *peel_borrow(&actual) != Type::Str {
                    return err(format!("type error in {}: str_find argument {} must be str, got {}", f.name, index + 1, actual.as_str()));
                }
            }
            let actual = self.check_expr(&args[2], env, borrows, f)?;
            if *peel_borrow(&actual) != Type::I32 {
                return err(format!("type error in {}: str_find start must be i32, got {}", f.name, actual.as_str()));
            }
            return Ok(Type::I32);
        }
        if name == "bytepack" {
            if args.len() != 1 {
                return err(format!("type error in {}: bytepack expects exactly one i32 slice argument", f.name));
            }
            let actual = self.check_expr(&args[0], env, borrows, f)?;
            let Some(element) = array_element_type(&actual) else {
                return err(format!("type error in {}: bytepack expects array or slice memory, got {}", f.name, actual.as_str()));
            };
            if element != Type::I32 {
                return err(format!("type error in {}: bytepack elements must be i32, got {}", f.name, element.as_str()));
            }
            return Ok(Type::Str);
        }
        if name == "concat" {
            if args.len() != 2 {
                return err(format!("type error in {}: concat expects exactly two string arguments", f.name));
            }
            for (index, arg) in args.iter().enumerate() {
                let actual = self.check_expr(arg, env, borrows, f)?;
                if *peel_borrow(&actual) != Type::Str {
                    return err(format!("type error in {}: concat argument {} must be str, got {}", f.name, index + 1, actual.as_str()));
                }
            }
            return Ok(Type::Str);
        }
        if let contracts::REQUIRES | contracts::INVARIANT | contracts::DECREASES = name {
            let actual = self.check_expr(&args[0], env, borrows, f)?;
            let integer = name == contracts::DECREASES;
            if !(if integer { matches!(actual, Type::I32 | Type::I64) } else { actual == Type::Bool }) {
                let wanted = if integer { "an i32 or i64" } else { "bool" };
                return err(format!("type error in {}: {} needs {wanted}, got {}", f.name, &name[1..], actual.canonical_name()));
            }
            return Ok(Type::Unit);
        }
        if name == "array" {
            if args.len() != 2 {
                return err(format!("type error in {}: array expects length and initial element arguments", f.name));
            }
            let len_type = self.check_expr(&args[0], env, borrows, f)?;
            if *peel_borrow(&len_type) != Type::I32 {
                return err(format!("type error in {}: array length must be i32, got {}", f.name, len_type.as_str()));
            }
            let element_type = self.check_expr(&args[1], env, borrows, f)?;
            if matches!(element_type, Type::Borrow { .. }) {
                return err(format!("type error in {}: second-class borrow cannot be stored in an array", f.name));
            }
            return Ok(Type::MutSlice(Box::new(element_type)));
        }
        if name == "len" {
            if args.len() != 1 {
                return err(format!("type error in {}: len expects exactly one array argument", f.name));
            }
            let array_type = self.check_expr(&args[0], env, borrows, f)?;
            if array_element_type(&array_type).is_none() && *peel_borrow(&array_type) != Type::Str {
                return err(format!("type error in {}: len expects an array, slice, or string, got {}", f.name, array_type.as_str()));
            }
            return Ok(Type::I32);
        }
        let stmt = self.current_stmt.get();
        let generic = self.generic_signature(name, args, f, expected.as_ref(), |index, expected| {
            // Infer with separate loans. The checks below evaluate the
            // arguments in order and record the real ones.
            let depth = env.len();
            self.expect(expected);
            let typ = self.check_expr(&args[index], env, &mut borrows.clone(), f);
            if typ.is_err() {
                // A failed attempt may leave scopes behind.
                env.truncate(depth);
            } else {
                self.current_stmt.set(stmt);
            }
            typ
        })?;
        let Some(sig) = generic.as_ref().or_else(|| self.functions.get(name)) else {
            let known = self.functions.keys().chain(self.module.generics.iter().map(|g| &g.function.name));
            let help = surface::suggest(name, known.map(String::as_str));
            return err(format!("type error in {}: unknown function {name}{help}", f.name));
        };
        if args.len() != sig.params.len() {
            return err(format!("type error in {}: {name} expects {} args, got {}", f.name, sig.params.len(), args.len()));
        }
        for effect in &sig.effects {
            if !f.effects.contains(effect) {
                return err(format!(
                    "type error in {}: call to {name} requires effect {effect}, but {} only declares {}",
                    f.name,
                    f.name,
                    if f.effects.is_empty() { "no effects".to_string() } else { f.effects.join(",") }
                ));
            }
        }
        // A named loan cannot be rebound, stored in a value, or returned by
        // a function. Reborrow it when the callee starts, after nested calls
        // in the other arguments finish. Explicit &mut places (which may
        // involve an index expression) still borrow at their evaluation site.
        let mut reborrows = Vec::new();
        for (index, (arg, expected)) in args.iter().zip(sig.params.iter()).enumerate() {
            self.expect(Some(expected));
            let actual = self.check_expr(arg, env, borrows, f)?;
            if !types_compatible(expected, &actual) {
                return err(format!("type error in {}: argument {} to {name} expects {}, got {}",
                    f.name, index + 1, expected.canonical_name(), actual.canonical_name()));
            }
            if !matches!(arg, Expr::Borrow { .. }) {
                match expected {
                    Type::Borrow { mutable, .. } => {
                        if let Some(place) = self.extract_place(arg, env) {
                            if matches!(arg, Expr::Var(_)) && matches!(actual, Type::Borrow { .. }) {
                                reborrows.push(ActiveBorrow { place, mutable: *mutable });
                                continue;
                            }
                            if *mutable {
                                self.check_can_mut_borrow(&place, borrows, f)?;
                            } else {
                                self.check_can_shared_borrow(&place, borrows, f)?;
                            }
                            borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: *mutable });
                        }
                    }
                    Type::Slice(_) => {
                        if matches!(actual, Type::Array(_, _) | Type::MutSlice(_) | Type::Borrow { .. }) {
                            if let Some(place) = self.extract_place(arg, env) {
                                self.check_can_shared_borrow(&place, borrows, f)?;
                                borrows.last_mut().unwrap().push(ActiveBorrow { place, mutable: false });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // All loans passed into the same call must still be disjoint if
        // any of them is exclusive. This also checks explicit projections.
        for loan in reborrows {
            self.check_can_read(&loan.place, borrows, f)?;
            if loan.mutable {
                self.check_can_mut_borrow(&loan.place, borrows, f)?;
            } else {
                self.check_can_shared_borrow(&loan.place, borrows, f)?;
            }
            borrows.last_mut().unwrap().push(loan);
        }
        Ok(sig.result.clone())
    }
}

fn validate_loop_control_block(
    block: &[Stmt],
    loop_depth: usize,
    function_name: &str,
    error_stmt: &mut Option<usize>,
) -> Result<()> {
    fn exprs(
        expr: &Expr,
        loop_depth: usize,
        function_name: &str,
        error_stmt: &mut Option<usize>,
    ) -> Result<()> {
        if let Expr::If(cond, then_block, else_block) = expr {
            exprs(cond, loop_depth, function_name, error_stmt)?;
            validate_loop_control_block(then_block, loop_depth, function_name, error_stmt)?;
            validate_loop_control_block(else_block, loop_depth, function_name, error_stmt)?;
        }
        if let Expr::Match(_, arms) = expr {
            for arm in arms {
                validate_loop_control_block(&arm.body, loop_depth, function_name, error_stmt)?;
            }
        }
        match expr {
            Expr::Unary(_, inner) => exprs(inner, loop_depth, function_name, error_stmt),
            Expr::Borrow { target, .. } => exprs(target, loop_depth, function_name, error_stmt),
            Expr::Binary(_, left, right) | Expr::Index(left, right) => {
                exprs(left, loop_depth, function_name, error_stmt)?;
                exprs(right, loop_depth, function_name, error_stmt)
            }
            Expr::Call(_, args) | Expr::ArrayLit(args) => {
                for arg in args {
                    exprs(arg, loop_depth, function_name, error_stmt)?;
                }
                Ok(())
            }
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => {
                exprs(tuple, loop_depth, function_name, error_stmt)
            }
            Expr::RecordLit(fields) => {
                for (_, value) in fields {
                    exprs(value, loop_depth, function_name, error_stmt)?;
                }
                Ok(())
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(payload) = payload {
                    exprs(payload, loop_depth, function_name, error_stmt)?;
                }
                Ok(())
            }
            Expr::Match(scrutinee, _) => exprs(scrutinee, loop_depth, function_name, error_stmt),
            Expr::ParMap { start, end, body, .. } => {
                exprs(start, loop_depth, function_name, error_stmt)?;
                exprs(end, loop_depth, function_name, error_stmt)?;
                validate_loop_control_block(body, 0, function_name, error_stmt)
            }
            _ => Ok(()),
        }
    }

    for stmt in block {
        match stmt {
            Stmt::Break | Stmt::Continue if loop_depth == 0 => {
                *error_stmt = Some(diagnostics::stmt_id(stmt));
                return err(format!("type error in {function_name}: break/continue outside a loop"));
            }
            Stmt::While { cond, body } => {
                exprs(cond, loop_depth, function_name, error_stmt)?;
                validate_loop_control_block(body, loop_depth + 1, function_name, error_stmt)?;
            }
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => exprs(expr, loop_depth, function_name, error_stmt)?,
            Stmt::IndexAssign { array, index, expr } => {
                exprs(array, loop_depth, function_name, error_stmt)?;
                exprs(index, loop_depth, function_name, error_stmt)?;
                exprs(expr, loop_depth, function_name, error_stmt)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_no_return_in_par_block(block: &[Stmt], function_name: &str) -> Result<()> {
    fn exprs(expr: &Expr, function_name: &str) -> Result<()> {
        match expr {
            Expr::Unary(_, inner) | Expr::Borrow { target: inner, .. } | Expr::TupleIndex(inner, _) | Expr::Field(inner, _) => {
                exprs(inner, function_name)
            }
            Expr::Binary(_, left, right) | Expr::Index(left, right) => {
                exprs(left, function_name)?;
                exprs(right, function_name)
            }
            Expr::Call(_, args) | Expr::ArrayLit(args) => {
                for arg in args { exprs(arg, function_name)?; }
                Ok(())
            }
            Expr::RecordLit(fields) => {
                for (_, value) in fields { exprs(value, function_name)?; }
                Ok(())
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(payload) = payload { exprs(payload, function_name)?; }
                Ok(())
            }
            Expr::If(cond, then_block, else_block) => {
                exprs(cond, function_name)?;
                validate_no_return_in_par_block(then_block, function_name)?;
                validate_no_return_in_par_block(else_block, function_name)
            }
            Expr::Match(scrutinee, arms) => {
                exprs(scrutinee, function_name)?;
                for arm in arms {
                    validate_no_return_in_par_block(&arm.body, function_name)?;
                }
                Ok(())
            }
            Expr::ParMap { start, end, body, .. } => {
                exprs(start, function_name)?;
                exprs(end, function_name)?;
                validate_no_return_in_par_block(body, function_name)
            }
            _ => Ok(()),
        }
    }
    for stmt in block {
        match stmt {
            Stmt::Return(_) => {
                return err(format!("type error in {function_name}: return is not allowed inside par_map"));
            }
            Stmt::While { cond, body } => {
                exprs(cond, function_name)?;
                validate_no_return_in_par_block(body, function_name)?;
            }
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                exprs(expr, function_name)?;
            }
            Stmt::IndexAssign { array, index, expr } => {
                exprs(array, function_name)?;
                exprs(index, function_name)?;
                exprs(expr, function_name)?;
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
    Ok(())
}

fn visit_block_exprs(block: &Block, visit: &mut dyn FnMut(&Expr)) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. }
            | Stmt::Assign { expr, .. }
            | Stmt::Return(expr)
            | Stmt::ExprStmt(expr)
            | Stmt::FinalExpr(expr) => visit_expr(expr, visit),
            Stmt::While { cond, body } => {
                visit_expr(cond, visit);
                visit_block_exprs(body, visit);
            }
            Stmt::IndexAssign { array, index, expr } => {
                visit_expr(array, visit);
                visit_expr(index, visit);
                visit_expr(expr, visit);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn visit_expr(expr: &Expr, visit: &mut dyn FnMut(&Expr)) {
    visit(expr);
    match expr {
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_)
        | Expr::Var(_) => {}
        Expr::Unary(_, inner)
        | Expr::TupleIndex(inner, _)
        | Expr::Field(inner, _)
        | Expr::Borrow { target: inner, .. } => visit_expr(inner, visit),
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            visit_expr(left, visit);
            visit_expr(right, visit);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                visit_expr(arg, visit);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            visit_expr(cond, visit);
            visit_block_exprs(then_block, visit);
            visit_block_exprs(else_block, visit);
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                visit_expr(value, visit);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                visit_expr(payload, visit);
            }
        }
        Expr::Match(target, arms) => {
            visit_expr(target, visit);
            for arm in arms {
                visit_block_exprs(&arm.body, visit);
            }
        }        Expr::ParMap { start, end, body, .. } => {
            visit_expr(start, visit);
            visit_expr(end, visit);
            visit_block_exprs(body, visit);
        }
    }
}

/// True when no heap pointer can be stored into a value of this type after it
/// is built: tuples, records and enums are immutable, and the only mutable
/// containers allowed hold scalars.
fn pointer_store_free(typ: &Type, enums: &HashMap<&str, &EnumDecl>, seen: &mut HashSet<String>) -> bool {
    match typ {
        Type::I32
        | Type::I64
        | Type::F32
        | Type::F64
        | Type::Bool
        | Type::Str
        | Type::Ptr
        | Type::Unit
        | Type::Never => true,
        Type::Apply(..) => false,
        // A read-only slice cannot replace an element, but its elements
        // might still expose writable storage (for example [[mut str]]).
        Type::Slice(elem) => pointer_store_free(elem, enums, seen),
        Type::Array(elem, _) | Type::MutSlice(elem) => {
            matches!(**elem, Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool)
        }
        Type::Borrow { elem, .. } => pointer_store_free(elem, enums, seen),
        Type::Tuple(items) => items.iter().all(|item| pointer_store_free(item, enums, seen)),
        Type::Record(fields) => fields.iter().all(|(_, field)| pointer_store_free(field, enums, seen)),
        Type::Enum(name) => {
            if !seen.insert(name.clone()) {
                return true;
            }
            let Some(decl) = enums.get(name.as_str()) else {
                return false;
            };
            decl.variants.iter().all(|variant| {
                variant
                    .payload
                    .as_ref()
                    .map_or(true, |payload| pointer_store_free(payload, enums, seen))
            })
        }
    }
}

/// Functions whose heap allocations provably die when they return, so the
/// bump pointer can be rolled back to its entry value.
///
/// Heme has no globals and no field assignment, so a heap pointer created
/// during a call can only outlive it through the return value or through an
/// index store into memory reachable from a parameter. Both are ruled out by
/// types: the result must be a scalar or unit, and every parameter type must be
/// `pointer_store_free`. Memoized functions keep their own wrapper and are
/// skipped. A function is only scoped when it may allocate without an inner
/// scoped call already resetting that memory.
pub(crate) fn heap_scoped_functions(module: &ModuleAst, memoized: &HashSet<String>) -> HashSet<String> {
    scoped_functions(module, memoized, false)
}

fn scoped_functions(module: &ModuleAst, memoized: &HashSet<String>, wasm: bool) -> HashSet<String> {
    let enums: HashMap<&str, &EnumDecl> =
        module.enums.iter().map(|decl| (decl.name.as_str(), decl)).collect();
    let user: HashSet<&str> = module.functions.iter().map(|f| f.name.as_str()).collect();
    let foreign: HashSet<&str> = module.foreigns.iter().map(|f| f.name.as_str()).collect();
    let mut safe = HashSet::new();
    let mut allocates = HashSet::new();
    let mut foreign_tainted = HashSet::new();
    let mut callees: HashMap<&str, HashSet<String>> = HashMap::new();
    for function in &module.functions {
        let name = function.name.as_str();
        // A Wasm host can invoke main repeatedly. Reclaim on the pure
        // subset only, where no host import can retain a temporary address.
        if (if wasm { function.effects.is_empty() } else { name != "main" })
            && !memoized.contains(name)
            && matches!(
                function.return_type,
                Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool | Type::Unit
            )
            && function
                .params
                .iter()
                .all(|param| pointer_store_free(&param.typ, &enums, &mut HashSet::new()))
        {
            safe.insert(name);
        }
        let mut direct = false;
        let mut called = HashSet::new();
        visit_block_exprs(&function.body, &mut |expr| match expr {
            Expr::ArrayLit(_) | Expr::RecordLit(_) | Expr::EnumConstruct { .. } | Expr::ParMap { .. } => {
                direct = true
            }
            Expr::Call(callee, _) if foreign.contains(callee.as_str()) => {
                foreign_tainted.insert(name.to_string());
                direct = true;
            }
            Expr::Call(callee, _) if user.contains(callee.as_str()) => {
                called.insert(callee.clone());
            }
            Expr::Call(callee, _) => {
                if numeric_result(callee).is_none() && !matches!(
                    callee.as_str(),
                    // These operations return scalars or access caller-owned
                    // buffers. None advances the Heme heap on either backend.
                    "len"
                        | "arg_count"
                        | "clock_monotonic_ns"
                        | "print"
                        | "str_find"
                        | "str_find_byte"
                        | "str_count_byte"
                        | "sys_is_err"
                        | "sys_errno"
                        | "sys_atomic_add"
                        | "sys_atomic_add_at"
                        | "sys_ptr_read_i64"
                        | "sys_ptr_count_byte"
                        | "sys_ptr_find_byte"
                        | "sys_ptr_read_byte"
                        | "sys_ptr_write_byte"
                        | "sys_ptr_write_i64"
                        | "sys_ptr_write_str"
                        | "sys_ptr_write_str_range"
                        | "sys_write_ptr"
                        | "sys_read_ptr"
                        | "sys_str_ptr"
                        | "sys_memory_str"
                        | "sys_sched_yield"
                        | "sys_parallelism"
                        | "sys_munmap"
                        | "sys_ptr_is_null"
                ) {
                    direct = true;
                }
            }
            _ => {}
        });
        if direct {
            allocates.insert(name);
        }
        callees.insert(name, called);
    }
    loop {
        let mut changed = false;
        for function in &module.functions {
            let name = function.name.as_str();
            if !foreign_tainted.contains(name)
                && callees[name]
                    .iter()
                    .any(|callee| foreign_tainted.contains(callee.as_str()))
            {
                foreign_tainted.insert(name.to_string());
                changed = true;
            }
            if allocates.contains(name) {
                continue;
            }
            if callees[name]
                .iter()
                .any(|callee| allocates.contains(callee.as_str()) && !safe.contains(callee.as_str()))
            {
                allocates.insert(name);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Foreign code is capability-audited but not memory-safe by construction:
    // it can retain or mutate any heap address it is given. Do not reclaim the
    // arena around any direct or indirect foreign call until the FFI gains a
    // stronger no-capture/memory contract.
    safe.retain(|name| !foreign_tainted.contains(*name));
    safe.intersection(&allocates).map(|name| name.to_string()).collect()
}

// A task cannot write to its captures, call the host, or escape through a
// return. With a scalar output, its private allocations die after the store.
// Leave simple numeric workers alone to avoid a mark on hot map loops.
pub(crate) fn worker_needs_scratch(
    body: &Block,
    result: &Type,
    returns_pointer: impl Fn(&str) -> bool,
) -> bool {
    if !matches!(result, Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool) {
        return false;
    }
    let mut allocates = false;
    visit_block_exprs(body, &mut |expr| match expr {
        Expr::ArrayLit(_) | Expr::RecordLit(_) | Expr::EnumConstruct { .. } | Expr::ParMap { .. } => {
            allocates = true;
        }
        Expr::Call(name, _) if returns_pointer(name) || matches!(name.as_str(),
            "array" | "tuple" | "concat" | "bytepack" | "byte_string" | "substring"
        ) => allocates = true,
        _ => {}
    });
    allocates
}

pub fn collect_free_vars_block(block: &Block, outer_bound: &HashSet<String>, out: &mut Vec<String>) {
    let mut bound = outer_bound.clone();
    for stmt in block {
        match stmt {
            Stmt::Let { name, expr, .. } => {
                collect_free_vars_expr(expr, &bound, out);
                bound.insert(name.clone());
            }
            Stmt::Assign { name, expr } => {
                if !bound.contains(name) && !out.contains(name) {
                    out.push(name.clone());
                }
                collect_free_vars_expr(expr, &bound, out);
            }
            Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => {
                collect_free_vars_expr(expr, &bound, out);
            }
            Stmt::While { cond, body } => {
                collect_free_vars_expr(cond, &bound, out);
                collect_free_vars_block(body, &bound, out);
            }
            Stmt::IndexAssign { array, index, expr } => {
                collect_free_vars_expr(array, &bound, out);
                collect_free_vars_expr(index, &bound, out);
                collect_free_vars_expr(expr, &bound, out);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn collect_free_vars_expr(expr: &Expr, bound: &HashSet<String>, out: &mut Vec<String>) {
    match expr {
        Expr::Var(name) => {
            if !bound.contains(name) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        Expr::Unary(_, inner) | Expr::Borrow { target: inner, .. } | Expr::TupleIndex(inner, _) | Expr::Field(inner, _) => {
            collect_free_vars_expr(inner, bound, out);
        }
        Expr::Binary(_, left, right) | Expr::Index(left, right) => {
            collect_free_vars_expr(left, bound, out);
            collect_free_vars_expr(right, bound, out);
        }
        Expr::Call(_, args) | Expr::ArrayLit(args) => {
            for arg in args {
                collect_free_vars_expr(arg, bound, out);
            }
        }
        Expr::RecordLit(fields) => {
            for (_, value) in fields {
                collect_free_vars_expr(value, bound, out);
            }
        }
        Expr::EnumConstruct { payload, .. } => {
            if let Some(payload) = payload {
                collect_free_vars_expr(payload, bound, out);
            }
        }
        Expr::If(cond, then_block, else_block) => {
            collect_free_vars_expr(cond, bound, out);
            collect_free_vars_block(then_block, bound, out);
            collect_free_vars_block(else_block, bound, out);
        }
        Expr::Match(scrutinee, arms) => {
            collect_free_vars_expr(scrutinee, bound, out);
            for arm in arms {
                let mut arm_bound = bound.clone();
                if let Some(binding) = &arm.binding {
                    arm_bound.insert(binding.clone());
                }
                collect_free_vars_block(&arm.body, &arm_bound, out);
            }
        }
        Expr::ParMap { var, start, end, body } => {
            collect_free_vars_expr(start, bound, out);
            collect_free_vars_expr(end, bound, out);
            let mut inner_bound = bound.clone();
            inner_bound.insert(var.clone());
            collect_free_vars_block(body, &inner_bound, out);
        }
        Expr::IntLit(_)
        | Expr::I64Lit(_)
        | Expr::F32Lit(_)
        | Expr::F64Lit(_)
        | Expr::BoolLit(_)
        | Expr::StringLit(_) => {}
    }
}

fn type_contains_mutable_memory(
    typ: &Type,
    enums: &HashMap<String, EnumDecl>,
    visited_enums: &mut HashSet<String>,
) -> bool {
    match typ {
        Type::MutSlice(_) | Type::Array(_, _) | Type::Borrow { mutable: true, .. } | Type::Apply(..) => true,
        Type::Slice(elem) | Type::Borrow { elem, mutable: false } => {
            type_contains_mutable_memory(elem, enums, visited_enums)
        }
        Type::Tuple(items) => items.iter().any(|t| type_contains_mutable_memory(t, enums, visited_enums)),
        Type::Record(fields) => fields.iter().any(|(_, t)| type_contains_mutable_memory(t, enums, visited_enums)),
        Type::Enum(name) => {
            if !visited_enums.insert(name.clone()) {
                return false;
            }
            if let Some(decl) = enums.get(name) {
                for variant in &decl.variants {
                    if let Some(payload) = &variant.payload {
                        if type_contains_mutable_memory(payload, enums, visited_enums) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        Type::I32
        | Type::I64
        | Type::F32
        | Type::F64
        | Type::Bool
        | Type::Str
        | Type::Ptr
        | Type::Unit
        | Type::Never => false,
    }
}

fn freeze_type_for_par(
    typ: &Type,
    enums: &HashMap<String, EnumDecl>,
    fn_name: &str,
    cap_name: &str,
) -> Result<Type> {
    match typ {
        Type::Apply(..) => err(format!("type error in {fn_name}: par_map cannot capture {cap_name}")),
        Type::Borrow { mutable: true, .. } => err(format!(
            "type error in {fn_name}: par_map cannot capture mutable borrow {cap_name}"
        )),
        Type::Borrow { elem, mutable: false } => Ok(Type::Borrow {
            elem: Box::new(freeze_type_for_par(elem, enums, fn_name, cap_name)?),
            mutable: false,
        }),
        Type::MutSlice(elem) | Type::Array(elem, _) | Type::Slice(elem) => Ok(Type::Slice(Box::new(
            freeze_type_for_par(elem, enums, fn_name, cap_name)?,
        ))),
        Type::Tuple(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(freeze_type_for_par(item, enums, fn_name, cap_name)?);
            }
            Ok(Type::Tuple(out))
        }
        Type::Record(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                out.push((k.clone(), freeze_type_for_par(v, enums, fn_name, cap_name)?));
            }
            Ok(Type::Record(out))
        }
        Type::Enum(name) => {
            let mut visited = HashSet::new();
            if type_contains_mutable_memory(typ, enums, &mut visited) {
                return err(format!(
                    "type error in {fn_name}: par_map cannot capture enum {name} ({cap_name}) containing mutable array/slice memory"
                ));
            }
            Ok(Type::Enum(name.clone()))
        }
        Type::I32
        | Type::I64
        | Type::F32
        | Type::F64
        | Type::Bool
        | Type::Str
        | Type::Ptr
        | Type::Unit
        | Type::Never => Ok(typ.clone()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ConstValue {
    I32(i32),
    I64(i64),
    Bool(bool),
    Unit,
}

/// Why evaluation stopped before producing a value.
enum Halt {
    /// An operation that has no compile-time result.
    Unknown,
    /// A return statement, possibly inside nested blocks.
    Return(ConstValue),
}

struct ConstEvaluator {
    functions: HashMap<String, Function>,
    memo: HashMap<(String, Vec<ConstValue>), ConstValue>,
    active: HashSet<(String, Vec<ConstValue>)>,
    fuel: usize,
}

impl ConstEvaluator {
    fn new(module: &ModuleAst) -> Self {
        Self::with(module.functions.iter().map(|f| (f.name.clone(), f.clone())).collect())
    }

    fn with(functions: HashMap<String, Function>) -> Self {
        Self {
            functions,
            memo: HashMap::new(),
            active: HashSet::new(),
            fuel: 1_000_000,
        }
    }

    fn burn(&mut self) -> std::result::Result<(), Halt> {
        if self.fuel == 0 { return Err(Halt::Unknown); }
        self.fuel -= 1;
        Ok(())
    }

    fn eval_block(&mut self, block: &Block, env: &mut HashMap<String, ConstValue>) -> std::result::Result<ConstValue, Halt> {
        let mut result = ConstValue::Unit;
        // Restore the outer bindings that this block shadows.
        let mut shadowed = Vec::new();
        for stmt in block {
            match stmt {
                Stmt::Let { name, expr, .. } => {
                    let value = self.eval_expr(expr, env)?;
                    shadowed.push((name, env.insert(name.clone(), value)));
                    result = ConstValue::Unit;
                }
                Stmt::ExprStmt(expr) => {
                    self.eval_expr(expr, env)?;
                    result = ConstValue::Unit;
                }
                Stmt::FinalExpr(expr) => result = self.eval_expr(expr, env)?,
                Stmt::Return(expr) => return Err(Halt::Return(self.eval_expr(expr, env)?)),
                _ => return Err(Halt::Unknown),
            }
        }
        for (name, before) in shadowed.into_iter().rev() {
            match before {
                Some(value) => env.insert(name.clone(), value),
                None => env.remove(name),
            };
        }
        Ok(result)
    }

    fn eval_expr(&mut self, expr: &Expr, env: &mut HashMap<String, ConstValue>) -> std::result::Result<ConstValue, Halt> {
        self.burn()?;
        match expr {
            Expr::IntLit(value) => Ok(ConstValue::I32(*value)),
            Expr::I64Lit(value) => Ok(ConstValue::I64(*value)),
            Expr::BoolLit(value) => Ok(ConstValue::Bool(*value)),
            Expr::Var(name) => env.get(name).cloned().ok_or(Halt::Unknown),
            Expr::Unary(op, inner) => {
                let value = self.eval_expr(inner, env)?;
                match (op.as_str(), value) {
                    ("-", ConstValue::I32(x)) => Ok(ConstValue::I32(x.wrapping_neg())),
                    ("-", ConstValue::I64(x)) => Ok(ConstValue::I64(x.wrapping_neg())),
                    ("!", ConstValue::Bool(x)) => Ok(ConstValue::Bool(!x)),
                    _ => Err(Halt::Unknown),
                }
            }
            Expr::Binary(op, left, right) => {
                if op == "&&" {
                    let left = self.eval_expr(left, env)?;
                    if left != ConstValue::Bool(true) { return Ok(ConstValue::Bool(false)); }
                    return self.eval_expr(right, env);
                }
                if op == "||" {
                    let left = self.eval_expr(left, env)?;
                    if left == ConstValue::Bool(true) { return Ok(ConstValue::Bool(true)); }
                    return self.eval_expr(right, env);
                }
                let a = self.eval_expr(left, env)?;
                let b = self.eval_expr(right, env)?;
                match (a, b) {
                    (ConstValue::I32(x), ConstValue::I32(y)) => match op.as_str() {
                        "+" => Ok(ConstValue::I32(x.wrapping_add(y))),
                        "-" => Ok(ConstValue::I32(x.wrapping_sub(y))),
                        "*" => Ok(ConstValue::I32(x.wrapping_mul(y))),
                        "/" if y != 0 => Ok(ConstValue::I32(x.wrapping_div(y))),
                        "%" if y != 0 => Ok(ConstValue::I32(x.wrapping_rem(y))),
                        "&" => Ok(ConstValue::I32(x & y)),
                        "|" => Ok(ConstValue::I32(x | y)),
                        "^" => Ok(ConstValue::I32(x ^ y)),
                        "<<" => Ok(ConstValue::I32(x.wrapping_shl((y as u32) & 31))),
                        ">>" => Ok(ConstValue::I32(x.wrapping_shr((y as u32) & 31))),
                        ">>>" => Ok(ConstValue::I32(((x as u32).wrapping_shr((y as u32) & 31)) as i32)),
                        "==" => Ok(ConstValue::Bool(x == y)),
                        "!=" => Ok(ConstValue::Bool(x != y)),
                        "<" => Ok(ConstValue::Bool(x < y)),
                        "<=" => Ok(ConstValue::Bool(x <= y)),
                        ">" => Ok(ConstValue::Bool(x > y)),
                        ">=" => Ok(ConstValue::Bool(x >= y)),
                        _ => Err(Halt::Unknown),
                    },
                    (ConstValue::I64(x), ConstValue::I64(y)) => match op.as_str() {
                        "+" => Ok(ConstValue::I64(x.wrapping_add(y))),
                        "-" => Ok(ConstValue::I64(x.wrapping_sub(y))),
                        "*" => Ok(ConstValue::I64(x.wrapping_mul(y))),
                        "/" if y != 0 => Ok(ConstValue::I64(x.wrapping_div(y))),
                        "%" if y != 0 => Ok(ConstValue::I64(x.wrapping_rem(y))),
                        "&" => Ok(ConstValue::I64(x & y)),
                        "|" => Ok(ConstValue::I64(x | y)),
                        "^" => Ok(ConstValue::I64(x ^ y)),
                        "<<" => Ok(ConstValue::I64(x.wrapping_shl((y as u32) & 63))),
                        ">>" => Ok(ConstValue::I64(x.wrapping_shr((y as u32) & 63))),
                        ">>>" => Ok(ConstValue::I64(((x as u64).wrapping_shr((y as u32) & 63)) as i64)),
                        "==" => Ok(ConstValue::Bool(x == y)),
                        "!=" => Ok(ConstValue::Bool(x != y)),
                        "<" => Ok(ConstValue::Bool(x < y)),
                        "<=" => Ok(ConstValue::Bool(x <= y)),
                        ">" => Ok(ConstValue::Bool(x > y)),
                        ">=" => Ok(ConstValue::Bool(x >= y)),
                        _ => Err(Halt::Unknown),
                    },
                    (ConstValue::Bool(x), ConstValue::Bool(y)) => match op.as_str() {
                        "==" => Ok(ConstValue::Bool(x == y)),
                        "!=" => Ok(ConstValue::Bool(x != y)),
                        _ => Err(Halt::Unknown),
                    },
                    _ => Err(Halt::Unknown),
                }
            }
            Expr::If(cond, then_block, else_block) => {
                match self.eval_expr(cond, env)? {
                    ConstValue::Bool(true) => self.eval_block(then_block, env),
                    ConstValue::Bool(false) => self.eval_block(else_block, env),
                    _ => Err(Halt::Unknown),
                }
            }
            Expr::Call(name, args) => {
                if is_intrinsic_function_name(name) {
                    return Err(Halt::Unknown);
                }
                let mut values = Vec::new();
                for arg in args { values.push(self.eval_expr(arg, env)?); }
                self.eval_function(name, values)
            }
            _ => Err(Halt::Unknown),
        }
    }

    fn eval_function(&mut self, name: &str, args: Vec<ConstValue>) -> std::result::Result<ConstValue, Halt> {
        let key = (name.to_string(), args.clone());
        if let Some(value) = self.memo.get(&key) { return Ok(value.clone()); }
        if !self.active.insert(key.clone()) { return Err(Halt::Unknown); }
        let function = self.functions.get(name).cloned().ok_or(Halt::Unknown)?;
        if !function.effects.is_empty() || function.params.len() != args.len() {
            self.active.remove(&key);
            return Err(Halt::Unknown);
        }
        let mut env = HashMap::new();
        for (param, value) in function.params.iter().zip(args.iter()) {
            let scalar = matches!(param.typ, Type::I32 | Type::I64 | Type::Bool);
            if !scalar { self.active.remove(&key); return Err(Halt::Unknown); }
            env.insert(param.name.clone(), value.clone());
        }
        let result = match self.eval_block(&function.body, &mut env) {
            Err(Halt::Return(value)) => Ok(value),
            result => result,
        };
        self.active.remove(&key);
        if let Ok(value) = &result {
            self.memo.insert(key, value.clone());
        }
        result
    }
}

fn const_to_expr(value: &ConstValue) -> Option<Expr> {
    match value {
        ConstValue::I32(x) => Some(Expr::IntLit(*x)),
        ConstValue::I64(x) => Some(Expr::I64Lit(*x)),
        ConstValue::Bool(x) => Some(Expr::BoolLit(*x)),
        ConstValue::Unit => None,
    }
}

fn literal_const(expr: &Expr) -> Option<ConstValue> {
    match expr {
        Expr::IntLit(x) => Some(ConstValue::I32(*x)),
        Expr::I64Lit(x) => Some(ConstValue::I64(*x)),
        Expr::BoolLit(x) => Some(ConstValue::Bool(*x)),
        _ => None,
    }
}

fn fold_constant_expr(expr: &mut Expr, evaluator: &mut ConstEvaluator) {
    match expr {
        Expr::Unary(_, inner) => fold_constant_expr(inner, evaluator),
        Expr::Binary(_, left, right) => {
            fold_constant_expr(left, evaluator);
            fold_constant_expr(right, evaluator);
        }
        Expr::Call(_, args) => {
            for arg in args { fold_constant_expr(arg, evaluator); }
        }
        Expr::If(cond, then_block, else_block) => {
            fold_constant_expr(cond, evaluator);
            fold_constant_block(then_block, evaluator);
            fold_constant_block(else_block, evaluator);
        }
        Expr::ArrayLit(items) => for item in items { fold_constant_expr(item, evaluator); },
        Expr::Index(target, index) => {
            fold_constant_expr(target, evaluator);
            fold_constant_expr(index, evaluator);
        }
        Expr::TupleIndex(target, _) | Expr::Field(target, _) => fold_constant_expr(target, evaluator),
        Expr::RecordLit(fields) => for (_, value) in fields { fold_constant_expr(value, evaluator); },
        Expr::EnumConstruct { payload, .. } => if let Some(value) = payload { fold_constant_expr(value, evaluator); },
        Expr::Match(scrutinee, arms) => {
            fold_constant_expr(scrutinee, evaluator);
            for arm in arms { fold_constant_block(&mut arm.body, evaluator); }
        }
        _ => {}
    }
    let Expr::Call(name, args) = expr else { return; };
    if args.iter().all(|arg| literal_const(arg).is_some()) {
        let values = args.iter().filter_map(literal_const).collect::<Vec<_>>();
        if let Ok(value) = evaluator.eval_function(name, values) {
            if let Some(folded) = const_to_expr(&value) {
                *expr = folded;
            }
        }
    }
}

fn fold_constant_block(block: &mut Block, evaluator: &mut ConstEvaluator) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => fold_constant_expr(expr, evaluator),
            Stmt::IndexAssign { array, index, expr } => {
                fold_constant_expr(array, evaluator);
                fold_constant_expr(index, evaluator);
                fold_constant_expr(expr, evaluator);
            }
            Stmt::While { cond, body } => {
                fold_constant_expr(cond, evaluator);
                fold_constant_block(body, evaluator);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

fn collect_expr_calls(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Unary(_, inner) => collect_expr_calls(inner, out),
        Expr::Borrow { target, .. } => collect_expr_calls(target, out),
        Expr::Binary(_, left, right) => {
            collect_expr_calls(left, out);
            collect_expr_calls(right, out);
        }
        Expr::Call(name, args) => {
            out.push(name.clone());
            for arg in args { collect_expr_calls(arg, out); }
        }
        Expr::If(cond, then_block, else_block) => {
            collect_expr_calls(cond, out);
            collect_block_calls(then_block, out);
            collect_block_calls(else_block, out);
        }
        Expr::ArrayLit(items) => for item in items { collect_expr_calls(item, out); },
        Expr::Index(target, index) => {
            collect_expr_calls(target, out);
            collect_expr_calls(index, out);
        }
        Expr::TupleIndex(target, _) | Expr::Field(target, _) => collect_expr_calls(target, out),
        Expr::RecordLit(fields) => for (_, value) in fields { collect_expr_calls(value, out); },
        Expr::EnumConstruct { payload, .. } => if let Some(value) = payload { collect_expr_calls(value, out); },
        Expr::Match(scrutinee, arms) => {
            collect_expr_calls(scrutinee, out);
            for arm in arms { collect_block_calls(&arm.body, out); }
        }
        Expr::ParMap { start, end, body, .. } => {
            collect_expr_calls(start, out);
            collect_expr_calls(end, out);
            collect_block_calls(body, out);
        }
        _ => {}
    }
}

fn collect_block_calls(block: &[Stmt], out: &mut Vec<String>) {
    for stmt in block {
        match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) | Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => collect_expr_calls(expr, out),
            Stmt::IndexAssign { array, index, expr } => {
                collect_expr_calls(array, out);
                collect_expr_calls(index, out);
                collect_expr_calls(expr, out);
            }
            Stmt::While { cond, body } => {
                collect_expr_calls(cond, out);
                collect_block_calls(body, out);
            }
            Stmt::Break | Stmt::Continue => {}
        }
    }
}

pub fn remove_unreachable_functions(module: &ModuleAst) -> ModuleAst {
    reachable_from(module, &["main".into()])
}

/// Keep only the transitive closure of selected entry points. The Wasm
/// evaluator uses this to avoid importing capabilities of unrelated code.
pub fn reachable_from(module: &ModuleAst, roots: &[String]) -> ModuleAst {
    let functions: HashMap<String, &Function> = module.functions.iter().map(|f| (f.name.clone(), f)).collect();
    let mut reachable = HashSet::new();
    let mut stack = roots.to_vec();
    while let Some(name) = stack.pop() {
        if !reachable.insert(name.clone()) { continue; }
        if let Some(function) = functions.get(&name) {
            let mut calls = Vec::new();
            collect_block_calls(&function.body, &mut calls);
            stack.extend(calls);
        }
    }
    let mut optimized = module.clone();
    optimized.functions.retain(|f| reachable.contains(&f.name));
    optimized
}

pub fn fold_constant_calls(module: &ModuleAst) -> ModuleAst {
    let mut optimized = module.clone();
    let mut evaluator = ConstEvaluator::new(module);
    for function in &mut optimized.functions {
        fold_constant_block(&mut function.body, &mut evaluator);
    }
    optimized
}

pub fn enum_map(module: &ModuleAst) -> HashMap<String, EnumDecl> {
    module.enums.iter().map(|declaration| (declaration.name.clone(), declaration.clone())).collect()
}

fn typecheck_with_context<E>(
    module: &ModuleAst,
    report: impl Fn(Option<usize>, Option<usize>, CompileError) -> E,
) -> std::result::Result<(), E> {
    let report = |function, stmt, e: CompileError| {
        let mut message = generics::readable(module, e.0);
        for template in &module.enum_templates {
            if message.ends_with(&format!("unknown enum type {}", template.decl.name)) {
                message.push_str(&format!(". It needs type arguments, as in {}<{}>", template.decl.name, vec!["i32"; template.params.len()].join(", ")));
            }
        }
        report(function, stmt, CompileError(message))
    };
    for (i, f) in module.functions.iter().enumerate() {
        let mut stmt = None;
        validate_loop_control_block(&f.body, 0, &f.name, &mut stmt)
            .map_err(|e| report(Some(i), stmt, e))?;
    }
    let mut index = None;
    let checker =
        TypeChecker::new_tracked(module, &mut index).map_err(|e| report(index, None, e))?;
    for (i, f) in module.functions.iter().enumerate() {
        checker
            .check_function(f)
            .map_err(|e| report(Some(i), checker.current_stmt.get(), checker.readable(e)))?;
    }
    checker.check_expanded().map_err(|e| report(None, None, e))?;
    laws::check(module).map_err(|e| report(None, None, e))?;
    checker.check_task_arrays().map_err(|e| {
        report(e.function, e.statement, CompileError(format!("async array ownership: {}", e.message)))
    })?;
    Ok(())
}

pub fn typecheck(module: &ModuleAst) -> Result<()> {
    typecheck_with_context(module, |_, _, e| e)
}

pub fn signatures(module: &ModuleAst) -> HashMap<String, Signature> {
    let mut out: HashMap<String, Signature> = module.functions.iter().map(|f| (
        f.name.clone(),
        Signature { params: f.params.iter().map(|p| p.typ.clone()).collect(), result: f.return_type.clone(), effects: f.effects.clone() },
    )).collect();
    for foreign in &module.foreigns {
        out.insert(foreign.name.clone(), Signature {
            params: foreign.params.iter().map(|p| p.typ.clone()).collect(),
            result: foreign.return_type.clone(),
            effects: vec!["ffi".to_string()],
        });
    }
    insert_host_import_signatures(&mut out);
    out.insert("sys_is_err".to_string(), Signature {
        params: vec![Type::I64],
        result: Type::Bool,
        effects: vec![],
    });
    out.insert("sys_errno".to_string(), Signature {
        params: vec![Type::I64],
        result: Type::I32,
        effects: vec![],
    });
    out
}

pub fn uleb(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 { byte |= 0x80; }
        out.push(byte);
        if value == 0 { return out; }
    }
}

pub fn sleb(mut value: i64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        let done = (value == 0 && !sign) || (value == -1 && sign);
        if !done { byte |= 0x80; }
        out.push(byte);
        if done { return out; }
    }
}

fn vec_bytes(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = uleb(items.len() as u64);
    for item in items { out.extend(item); }
    out
}

fn name_bytes(value: &str) -> Vec<u8> {
    let mut out = uleb(value.len() as u64);
    out.extend(value.as_bytes());
    out
}

fn section(id: u8, payload: Vec<u8>) -> Vec<u8> {
    let mut out = vec![id];
    out.extend(uleb(payload.len() as u64));
    out.extend(payload);
    out
}

struct WasmFunctionCompiler<'a> {
    target: WasmTarget,
    signatures: &'a HashMap<String, Signature>,
    function_indices: &'a HashMap<String, usize>,
    string_offsets: &'a HashMap<String, u32>,
    enums: &'a HashMap<String, EnumDecl>,
    locals: Vec<Type>,
    scopes: Vec<HashMap<String, (usize, Type, bool)>>,
    structured_depth: usize,
    loop_bases: Vec<usize>,
    free_temps: Vec<usize>,
    free_ptr_temps: Vec<usize>,
    heap_mark: Option<usize>,
    division_locals: [Option<(usize, usize)>; 2],
    proven_index_exprs: HashSet<usize>,
}

impl<'a> WasmFunctionCompiler<'a> {
    fn new(target: WasmTarget, f: &Function, signatures: &'a HashMap<String, Signature>, function_indices: &'a HashMap<String, usize>, string_offsets: &'a HashMap<String, u32>, enums: &'a HashMap<String, EnumDecl>) -> Self {
        let locals = f.params.iter().map(|p| p.typ.clone()).collect::<Vec<_>>();
        let mut root = HashMap::new();
        for (index, p) in f.params.iter().enumerate() {
            root.insert(p.name.clone(), (index, p.typ.clone(), false));
        }
        Self {
            target,
            signatures,
            function_indices,
            string_offsets,
            enums,
            locals,
            scopes: vec![root],
            structured_depth: 0,
            loop_bases: Vec::new(),
            free_temps: Vec::new(),
            free_ptr_temps: Vec::new(),
            heap_mark: None,
            division_locals: [None; 2],
            proven_index_exprs: HashSet::new(),
        }
    }

    fn alloc_temp(&mut self) -> usize {
        if let Some(index) = self.free_temps.pop() { return index; }
        let index = self.locals.len();
        self.locals.push(Type::I32);
        index
    }

    fn release_temp(&mut self, index: usize) {
        self.free_temps.push(index);
    }

    fn alloc_ptr_temp(&mut self) -> usize {
        if let Some(index) = self.free_ptr_temps.pop() { return index; }
        let index = self.locals.len();
        self.locals.push(if self.target.is_wasm64() { Type::I64 } else { Type::I32 });
        index
    }

    fn release_ptr_temp(&mut self, index: usize) {
        self.free_ptr_temps.push(index);
    }

    fn ptr_const(&self, value: u64) -> Vec<u8> {
        let mut out = vec![if self.target.is_wasm64() { 0x42 } else { 0x41 }];
        out.extend(sleb(value as i64));
        out
    }

    fn ptr_add_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x7c } else { 0x6a }
    }

    fn ptr_sub_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x7d } else { 0x6b }
    }

    fn ptr_mul_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x7e } else { 0x6c }
    }

    fn ptr_shr_u_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x88 } else { 0x76 }
    }

    fn ptr_eq_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x51 } else { 0x46 }
    }

    fn ptr_lt_u_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x54 } else { 0x49 }
    }

    fn ptr_gt_u_op(&self) -> u8 {
        if self.target.is_wasm64() { 0x56 } else { 0x4b }
    }

    fn ptr_extend_i32_u(&self) -> Vec<u8> {
        if self.target.is_wasm64() { vec![0xad] } else { Vec::new() }
    }

    fn typed_load_for(&self, typ: &Type, offset: u32) -> Vec<u8> {
        if *peel_borrow(typ) == Type::F32 {
            let mut out = Self::i32_load(offset);
            out[0] = 0x2a;
            out
        } else if *peel_borrow(typ) == Type::F64 {
            let mut out = Self::i64_load(offset);
            out[0] = 0x2b;
            out
        } else if wasm_valtype_for(typ, self.target) == 0x7e {
            Self::i64_load(offset)
        } else {
            Self::i32_load(offset)
        }
    }

    fn typed_store_for(&self, typ: &Type, offset: u32) -> Vec<u8> {
        if *peel_borrow(typ) == Type::F32 {
            let mut out = Self::i32_store(offset);
            out[0] = 0x38;
            out
        } else if *peel_borrow(typ) == Type::F64 {
            let mut out = Self::i64_store(offset);
            out[0] = 0x39;
            out
        } else if wasm_valtype_for(typ, self.target) == 0x7e {
            Self::i64_store(offset)
        } else {
            Self::i32_store(offset)
        }
    }

    fn enum_payload_offset(&self) -> u32 {
        if self.target.is_wasm64() { 8 } else { 4 }
    }

    fn alloc_typed_temp(&mut self, typ: &Type) -> usize {
        let index = self.locals.len();
        self.locals.push(typ.clone());
        index
    }

    fn local_get(index: usize) -> Vec<u8> {
        let mut out = vec![0x20];
        out.extend(uleb(index as u64));
        out
    }

    fn local_set(index: usize) -> Vec<u8> {
        let mut out = vec![0x21];
        out.extend(uleb(index as u64));
        out
    }

    fn i32_const(value: i32) -> Vec<u8> {
        let mut out = vec![0x41];
        out.extend(sleb(value as i64));
        out
    }

    fn i64_const(value: i64) -> Vec<u8> {
        let mut out = vec![0x42];
        out.extend(sleb(value));
        out
    }

    fn i32_load(offset: u32) -> Vec<u8> {
        let mut out = vec![0x28];
        out.extend(uleb(0));
        out.extend(uleb(offset as u64));
        out
    }

    fn i32_store(offset: u32) -> Vec<u8> {
        let mut out = vec![0x36];
        out.extend(uleb(0));
        out.extend(uleb(offset as u64));
        out
    }

    fn i64_load(offset: u32) -> Vec<u8> {
        let mut out = vec![0x29];
        out.extend(uleb(0));
        out.extend(uleb(offset as u64));
        out
    }

    fn i64_store(offset: u32) -> Vec<u8> {
        let mut out = vec![0x37];
        out.extend(uleb(0));
        out.extend(uleb(offset as u64));
        out
    }

    fn array_bounds_check(&self, ptr_temp: usize, index_temp: usize) -> Vec<u8> {
        let mut out = Self::local_get(index_temp);
        out.extend(Self::i32_const(0));
        out.push(0x48); // i32.lt_s
        out.extend(Self::local_get(index_temp));
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_load(0));
        out.push(0x4e); // i32.ge_s
        out.push(0x72); // i32.or
        out.extend([0x04, 0x40, 0x00, 0x0b]); // if void { unreachable }
        out
    }

    fn encode_string_eq(&mut self, left: &Expr, right: &Expr) -> Vec<u8> {
        let left_temp = self.alloc_ptr_temp();
        let right_temp = self.alloc_ptr_temp();
        let len_temp = self.alloc_temp();
        let index_temp = self.alloc_temp();
        let result_temp = self.alloc_temp();
        let mut out = self.encode_expr(left);
        out.extend(Self::local_set(left_temp));
        out.extend(self.encode_expr(right));
        out.extend(Self::local_set(right_temp));

        out.extend(Self::i32_const(1));
        out.extend(Self::local_set(result_temp));
        out.extend(Self::local_get(left_temp));
        out.extend(Self::i32_load(0));
        out.extend(Self::local_set(len_temp));

        out.extend(Self::local_get(left_temp));
        out.extend(Self::i32_load(0));
        out.extend(Self::local_get(right_temp));
        out.extend(Self::i32_load(0));
        out.push(0x47); // i32.ne
        out.extend([0x04, 0x40]); // if void
        out.extend(Self::i32_const(0));
        out.extend(Self::local_set(result_temp));
        out.push(0x05); // else
        out.extend(Self::i32_const(0));
        out.extend(Self::local_set(index_temp));
        out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
        out.extend(Self::local_get(index_temp));
        out.extend(Self::local_get(len_temp));
        out.push(0x4e); // i32.ge_s
        out.extend([0x0d, 0x01]); // br_if done

        out.extend(Self::local_get(left_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.push(0x2d); // i32.load8_u
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(right_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.push(0x2d); // i32.load8_u
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.push(0x47); // i32.ne
        out.extend([0x04, 0x40]); // if void
        out.extend(Self::i32_const(0));
        out.extend(Self::local_set(result_temp));
        out.extend([0x0c, 0x02]); // br done
        out.push(0x0b); // end byte-difference if

        out.extend(Self::local_get(index_temp));
        out.extend(Self::i32_const(1));
        out.push(0x6a); // i32.add
        out.extend(Self::local_set(index_temp));
        out.extend([0x0c, 0x00]); // br loop
        out.extend([0x0b, 0x0b]); // end loop; end block
        out.push(0x0b); // end length if
        out.extend(Self::local_get(result_temp));

        self.release_temp(result_temp);
        self.release_temp(index_temp);
        self.release_temp(len_temp);
        self.release_ptr_temp(right_temp);
        self.release_ptr_temp(left_temp);
        out
    }

    fn encode_string_copy_loop(&self, dest_temp: usize, src_temp: usize, len_temp: usize, index_temp: usize, dest_offset_len: Option<usize>) -> Vec<u8> {
        let mut out = Self::i32_const(0);
        out.extend(Self::local_set(index_temp));
        out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
        out.extend(Self::local_get(index_temp));
        out.extend(Self::local_get(len_temp));
        out.push(0x4e); // i32.ge_s
        out.extend([0x0d, 0x01]); // br_if done

        out.extend(Self::local_get(dest_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        if let Some(offset_len) = dest_offset_len {
            out.extend(Self::local_get(offset_len));
            out.extend(self.ptr_extend_i32_u());
            out.push(self.ptr_add_op());
        }
        out.extend(Self::local_get(src_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.push(0x2d); // i32.load8_u
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));

        out.extend(Self::local_get(index_temp));
        out.extend(Self::i32_const(1));
        out.push(0x6a); // i32.add
        out.extend(Self::local_set(index_temp));
        out.extend([0x0c, 0x00]); // br loop
        out.extend([0x0b, 0x0b]); // end loop; end block
        out
    }

    fn encode_bump_alloc(&mut self, size_bytes: Vec<u8>, ptr_temp: usize) -> Vec<u8> {
        self.encode_bump_alloc_sized(size_bytes, ptr_temp, false)
    }

    fn mark_heap(&mut self, out: &mut Vec<u8>) -> usize {
        let mark = self.alloc_ptr_temp();
        out.extend([0x23, 0]); // global.get heap pointer
        out.extend(Self::local_set(mark));
        mark
    }

    // Clear the entire discarded interval before restoring the cursor.
    // Fresh zero arrays rely on this invariant. Using address-width sizes
    // avoids truncating a memory64 interval. A pending return value stays
    // below these operands on the Wasm stack. See proofs/Regions.lean.
    fn reset_heap(&self, out: &mut Vec<u8>, mark: usize) {
        out.extend(Self::local_get(mark));
        out.extend(Self::i32_const(0));
        out.extend([0x23, 0]);
        out.extend(Self::local_get(mark));
        out.push(self.ptr_sub_op());
        out.extend([0xfc, 11, 0]); // memory.fill 0
        out.extend(Self::local_get(mark));
        out.extend([0x24, 0]); // global.set heap pointer
    }

    // When `size_ptr_width` is true, `size_bytes` already produces a pointer-width
    // value (required for >4 GiB allocations on wasm64, where i32 byte-size math
    // would wrap); otherwise it produces i32 and is zero-extended here.
    fn encode_bump_alloc_sized(&mut self, size_bytes: Vec<u8>, ptr_temp: usize, size_ptr_width: bool) -> Vec<u8> {
        let size_temp = self.alloc_ptr_temp();
        let mut out = size_bytes;
        if !size_ptr_width {
            out.extend(self.ptr_extend_i32_u());
        }
        if self.target.is_wasm64() {
            out.extend(self.ptr_const(7));
            out.push(0x7c); // i64.add
            out.extend(self.ptr_const((-8i64) as u64));
            out.push(0x83); // i64.and (8-byte align)
        }
        out.extend(Self::local_set(size_temp));
        out.extend([0x23, 0x00]); // global.get heap pointer
        out.extend(Self::local_set(ptr_temp));
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::local_get(size_temp));
        out.push(self.ptr_add_op()); // new_end
        out.extend(Self::local_set(size_temp));
        out.extend(Self::local_get(size_temp));
        out.extend(Self::local_get(ptr_temp));
        out.extend([self.ptr_lt_u_op(), 0x04, 0x40, 0x00, 0x0b]); // trap on unsigned wraparound

        let mut needed_pages = Self::local_get(size_temp);
        needed_pages.extend(self.ptr_const(1));
        needed_pages.push(self.ptr_sub_op());
        needed_pages.extend(self.ptr_const(16));
        needed_pages.push(self.ptr_shr_u_op());
        needed_pages.extend(self.ptr_const(1));
        needed_pages.push(self.ptr_add_op());

        out.extend(needed_pages.clone());
        out.extend([0x3f, 0x00, self.ptr_gt_u_op(), 0x04, 0x40]);
        out.extend(needed_pages);
        out.extend([0x3f, 0x00, self.ptr_sub_op(), 0x40, 0x00]);
        out.extend(self.ptr_const((-1i64) as u64));
        out.extend([self.ptr_eq_op(), 0x04, 0x40, 0x00, 0x0b, 0x0b]); // trap if memory.grow returns -1
        out.extend(Self::local_get(size_temp));
        out.extend([0x24, 0x00]); // global.set heap pointer
        self.release_ptr_temp(size_temp);
        out
    }

    fn encode_string_concat(&mut self, left: &Expr, right: &Expr) -> Vec<u8> {
        let left_temp = self.alloc_ptr_temp();
        let right_temp = self.alloc_ptr_temp();
        let left_len_temp = self.alloc_temp();
        let right_len_temp = self.alloc_temp();
        let total_len_temp = self.alloc_temp();
        let out_temp = self.alloc_ptr_temp();
        let index_temp = self.alloc_temp();

        let mut out = self.encode_expr(left);
        out.extend(Self::local_set(left_temp));
        out.extend(self.encode_expr(right));
        out.extend(Self::local_set(right_temp));

        out.extend(Self::local_get(left_temp));
        out.extend(Self::i32_load(0));
        out.extend(Self::local_set(left_len_temp));
        out.extend(Self::local_get(right_temp));
        out.extend(Self::i32_load(0));
        out.extend(Self::local_set(right_len_temp));
        out.extend(Self::local_get(left_len_temp));
        out.extend(Self::local_get(right_len_temp));
        out.push(0x6a); // i32.add
        out.extend(Self::local_set(total_len_temp));
        out.extend(Self::local_get(total_len_temp));
        out.extend(Self::local_get(left_len_temp));
        out.extend([0x49, 0x04, 0x40, 0x00, 0x0b]); // trap on total_len unsigned wraparound
        out.extend(Self::local_get(total_len_temp));
        out.extend(Self::i32_const(i32::MAX - 5));
        out.extend([0x4b, 0x04, 0x40, 0x00, 0x0b]); // trap if total_len exceeds signed i32 string max

        let mut size_bytes = Self::local_get(total_len_temp);
        size_bytes.extend(Self::i32_const(5)); // length header + NUL terminator
        size_bytes.push(0x6a); // i32.add
        out.extend(self.encode_bump_alloc(size_bytes, out_temp));

        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(total_len_temp));
        out.extend(Self::i32_store(0));
        out.extend(self.encode_string_copy_loop(out_temp, left_temp, left_len_temp, index_temp, None));
        out.extend(self.encode_string_copy_loop(out_temp, right_temp, right_len_temp, index_temp, Some(left_len_temp)));

        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(total_len_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::i32_const(0));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(out_temp));

        self.release_temp(index_temp);
        self.release_ptr_temp(out_temp);
        self.release_temp(total_len_temp);
        self.release_temp(right_len_temp);
        self.release_temp(left_len_temp);
        self.release_ptr_temp(right_temp);
        self.release_ptr_temp(left_temp);
        out
    }

    fn encode_bytepack(&mut self, arg: &Expr) -> Vec<u8> {
        let src_temp = self.alloc_ptr_temp();
        let len_temp = self.alloc_temp();
        let out_temp = self.alloc_ptr_temp();
        let index_temp = self.alloc_temp();
        let mut out = self.encode_expr(arg);
        out.extend(Self::local_set(src_temp));
        out.extend(Self::local_get(src_temp));
        out.extend(Self::i32_load(0));
        out.extend(Self::local_set(len_temp));

        let mut size_bytes = Self::local_get(len_temp);
        size_bytes.extend(Self::i32_const(5));
        size_bytes.push(0x6a); // i32.add
        out.extend(self.encode_bump_alloc(size_bytes, out_temp));
        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(len_temp));
        out.extend(Self::i32_store(0));

        out.extend(Self::i32_const(0));
        out.extend(Self::local_set(index_temp));
        out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
        out.extend(Self::local_get(index_temp));
        out.extend(Self::local_get(len_temp));
        out.push(0x4e); // i32.ge_s
        out.extend([0x0d, 0x01]); // br_if done

        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::local_get(src_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.extend(self.ptr_const(4));
        out.push(self.ptr_mul_op());
        out.push(self.ptr_add_op());
        out.extend(Self::i32_load(4));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));

        out.extend(Self::local_get(index_temp));
        out.extend(Self::i32_const(1));
        out.push(0x6a); // i32.add
        out.extend(Self::local_set(index_temp));
        out.extend([0x0c, 0x00]); // br loop
        out.extend([0x0b, 0x0b]); // end loop; end block

        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(len_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::i32_const(0));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(out_temp));

        self.release_temp(index_temp);
        self.release_ptr_temp(out_temp);
        self.release_temp(len_temp);
        self.release_ptr_temp(src_temp);
        out
    }

    fn encode_byte_string(&mut self, arg: &Expr) -> Vec<u8> {
        let byte_temp = self.alloc_temp();
        let ptr_temp = self.alloc_ptr_temp();
        let mut out = self.encode_expr(arg);
        out.extend(Self::local_set(byte_temp));
        out.extend(self.encode_bump_alloc(Self::i32_const(6), ptr_temp));
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_const(1));
        out.extend(Self::i32_store(0));
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::local_get(byte_temp));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_const(0));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(5));
        out.extend(Self::local_get(ptr_temp));
        self.release_ptr_temp(ptr_temp);
        self.release_temp(byte_temp);
        out
    }

    fn encode_substring(&mut self, args: &[Expr]) -> Vec<u8> {
        let src_temp = self.alloc_ptr_temp();
        let start_temp = self.alloc_temp();
        let len_temp = self.alloc_temp();
        let out_temp = self.alloc_ptr_temp();
        let index_temp = self.alloc_temp();

        let mut out = self.encode_expr(&args[0]);
        out.extend(Self::local_set(src_temp));
        out.extend(self.encode_expr(&args[1]));
        out.extend(Self::local_set(start_temp));
        out.extend(self.encode_expr(&args[2]));
        out.extend(Self::local_set(len_temp));

        out.extend(Self::local_get(start_temp));
        out.extend(Self::i32_const(0));
        out.push(0x48); // i32.lt_s
        out.extend(Self::local_get(len_temp));
        out.extend(Self::i32_const(0));
        out.push(0x48); // i32.lt_s
        out.push(0x72); // i32.or
        out.extend(Self::local_get(start_temp));
        out.extend(Self::local_get(len_temp));
        out.push(0x6a); // i32.add
        out.extend(Self::local_get(src_temp));
        out.extend(Self::i32_load(0));
        out.push(0x4b); // i32.gt_u, including sums past signed i32::MAX
        out.push(0x72); // i32.or
        out.extend([0x04, 0x40, 0x00, 0x0b]); // if void { unreachable }

        let mut size_bytes = Self::local_get(len_temp);
        size_bytes.extend(Self::i32_const(5)); // header + NUL
        size_bytes.push(0x6a); // i32.add
        out.extend(self.encode_bump_alloc(size_bytes, out_temp));
        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(len_temp));
        out.extend(Self::i32_store(0));

        out.extend(Self::i32_const(0));
        out.extend(Self::local_set(index_temp));
        out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
        out.extend(Self::local_get(index_temp));
        out.extend(Self::local_get(len_temp));
        out.push(0x4e); // i32.ge_s
        out.extend([0x0d, 0x01]); // br_if done
        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::local_get(src_temp));
        out.extend(Self::local_get(start_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.push(0x2d); // i32.load8_u
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(index_temp));
        out.extend(Self::i32_const(1));
        out.push(0x6a); // i32.add
        out.extend(Self::local_set(index_temp));
        out.extend([0x0c, 0x00]); // br loop
        out.extend([0x0b, 0x0b]); // end loop; end block

        out.extend(Self::local_get(out_temp));
        out.extend(Self::local_get(len_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.extend(Self::i32_const(0));
        out.push(0x3a); // i32.store8
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(out_temp));

        self.release_temp(index_temp);
        self.release_ptr_temp(out_temp);
        self.release_temp(len_temp);
        self.release_temp(start_temp);
        self.release_ptr_temp(src_temp);
        out
    }

    fn encode_tuple(&mut self, args: &[Expr]) -> Vec<u8> {
        let types = args.iter().map(|arg| self.infer_expr(arg)).collect::<Vec<_>>();
        let (offsets, total_bytes) = tuple_layout_for(&types, self.target.ptr_bytes());
        let ptr_temp = self.alloc_ptr_temp();

        let mut out = self.encode_bump_alloc(Self::i32_const(total_bytes as i32), ptr_temp);

        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_const(args.len() as i32));
        out.extend(Self::i32_store(0));
        for ((arg, typ), offset) in args.iter().zip(&types).zip(&offsets) {
            out.extend(Self::local_get(ptr_temp));
            out.extend(self.encode_expr(arg));
            out.extend(self.typed_store_for(typ, *offset));
        }
        out.extend(Self::local_get(ptr_temp));
        self.release_ptr_temp(ptr_temp);
        out
    }

    fn encode_record(&mut self, fields: &[(String, Expr)]) -> Vec<u8> {
        let mut typed = fields.iter()
            .map(|(name, value)| (name.clone(), self.infer_expr(value)))
            .collect::<Vec<_>>();
        typed.sort_by(|a, b| a.0.cmp(&b.0));
        let (offsets, total_bytes) = record_layout_for(&typed, self.target.ptr_bytes());
        let ptr_temp = self.alloc_ptr_temp();

        let mut out = self.encode_bump_alloc(Self::i32_const(total_bytes as i32), ptr_temp);

        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_const(fields.len() as i32));
        out.extend(Self::i32_store(0));
        for (name, value) in fields {
            let index = typed.iter().position(|(field_name, _)| field_name == name).unwrap();
            let (_, typ) = &typed[index];
            out.extend(Self::local_get(ptr_temp));
            out.extend(self.encode_expr(value));
            out.extend(self.typed_store_for(typ, offsets[index]));
        }
        out.extend(Self::local_get(ptr_temp));
        self.release_ptr_temp(ptr_temp);
        out
    }

    fn encode_enum_construct(&mut self, enum_name: &str, variant: &str, payload: Option<&Expr>) -> Vec<u8> {
        let declaration = self.enums[enum_name].clone();
        let tag = declaration.variants.iter().position(|item| item.name == variant).unwrap() as i32;
        let payload_type = declaration.variants.iter().find(|item| item.name == variant).and_then(|item| item.payload.clone());
        let payload_offset = self.enum_payload_offset();
        let total_bytes = payload_offset + payload_type.as_ref().map(|typ| type_width_for(typ, self.target.ptr_bytes())).unwrap_or(0);
        let ptr_temp = self.alloc_ptr_temp();

        let mut out = self.encode_bump_alloc(Self::i32_const(total_bytes as i32), ptr_temp);
        out.extend(Self::local_get(ptr_temp));
        out.extend(Self::i32_const(tag));
        out.extend(Self::i32_store(0));
        if let (Some(typ), Some(value)) = (payload_type, payload) {
            out.extend(Self::local_get(ptr_temp));
            out.extend(self.encode_expr(value));
            out.extend(self.typed_store_for(&typ, payload_offset));
        }
        out.extend(Self::local_get(ptr_temp));
        self.release_ptr_temp(ptr_temp);
        out
    }

    fn encode_match(&mut self, scrutinee: &Expr, arms: &[MatchArm]) -> Vec<u8> {
        let scrutinee_temp = self.alloc_ptr_temp();
        let result_type = self.infer_expr(&Expr::Match(Box::new(scrutinee.clone()), arms.to_vec()));
        let enum_name = match self.infer_expr(scrutinee) {
            Type::Enum(name) => name,
            _ => panic!("internal wasm backend error: match scrutinee is not an enum"),
        };
        let declaration = self.enums[&enum_name].clone();
        let mut out = self.encode_expr(scrutinee);
        out.extend(Self::local_set(scrutinee_temp));
        out.extend(self.encode_match_arms(scrutinee_temp, arms, &declaration, &result_type, 0));
        self.release_ptr_temp(scrutinee_temp);
        if result_type == Type::Never { out.push(0x00); }
        out
    }

    fn encode_match_arms(&mut self, scrutinee_temp: usize, arms: &[MatchArm], declaration: &EnumDecl, result_type: &Type, index: usize) -> Vec<u8> {
        if index == arms.len() { return vec![0x00]; } // unreachable; type checking proves exhaustiveness
        let arm = &arms[index];
        if arm.variant == surface::WILDCARD { return self.encode_block(&arm.body); }
        let tag = declaration.variants.iter().position(|item| item.name == arm.variant).unwrap() as i32;
        let variant = declaration.variants.iter().find(|item| item.name == arm.variant).unwrap().clone();
        let payload_offset = self.enum_payload_offset();
        let mut out = Self::local_get(scrutinee_temp);
        out.extend(Self::i32_load(0));
        out.extend(Self::i32_const(tag));
        out.push(0x46); // i32.eq
        out.push(0x04); // if
        out.push(if *result_type == Type::Unit || *result_type == Type::Never { 0x40 } else { wasm_valtype_for(result_type, self.target) });
        self.structured_depth += 1;

        let binding_index = if let (Some(payload_type), Some(binding)) = (&variant.payload, &arm.binding) {
            let local = self.locals.len();
            self.locals.push(payload_type.clone());
            out.extend(Self::local_get(scrutinee_temp));
            out.extend(self.typed_load_for(payload_type, payload_offset));
            out.push(0x21);
            out.extend(uleb(local as u64));
            Some((binding.clone(), local, payload_type.clone()))
        } else {
            None
        };
        self.scopes.push(HashMap::new());
        if let Some((binding, local, payload_type)) = binding_index {
            self.scopes.last_mut().unwrap().insert(binding, (local, payload_type, false));
        }
        out.extend(self.encode_block(&arm.body));
        self.scopes.pop();
        out.push(0x05); // else
        out.extend(self.encode_match_arms(scrutinee_temp, arms, declaration, result_type, index + 1));
        self.structured_depth -= 1;
        out.push(0x0b); // end
        out
    }

    fn lookup(&self, name: &str) -> (usize, Type, bool) {
        for scope in self.scopes.iter().rev() {
            if let Some((index, typ, mutable)) = scope.get(name) {
                return (*index, peel_borrow(typ).clone(), *mutable);
            }
        }
        panic!("internal wasm backend error: unbound variable {name}")
    }

    fn infer_expr(&mut self, expr: &Expr) -> Type {
        match expr {
            Expr::IntLit(_) => Type::I32,
            Expr::I64Lit(_) => Type::I64,
            Expr::F32Lit(_) => Type::F32,
            Expr::F64Lit(_) => Type::F64,
            Expr::BoolLit(_) => Type::Bool,
            Expr::StringLit(_) => Type::Str,
            Expr::Var(name) => self.lookup(name).1,
            Expr::Borrow { target, .. } => self.infer_expr(target),
            Expr::Unary(op, inner) => if op == "!" { Type::Bool } else { self.infer_expr(inner) },
            Expr::ArrayLit(items) => {
                let elem = items.first().map(|item| self.infer_expr(item)).unwrap_or(Type::I32);
                Type::Array(Box::new(elem), items.len())
            }
            Expr::Index(array, _) => {
                let array_type = self.infer_expr(array);
                if array_type == Type::Str { Type::I32 } else { array_element_type(&array_type).unwrap_or(Type::I32) }
            }
            Expr::RecordLit(fields) => {
                let mut typed = fields.iter().map(|(name, value)| (name.clone(), self.infer_expr(value))).collect::<Vec<_>>();
                typed.sort_by(|a, b| a.0.cmp(&b.0));
                Type::Record(typed)
            }
            Expr::Field(record, field) => {
                if let Type::Record(fields) = self.infer_expr(record) {
                    fields.iter().find(|(name, _)| name == field).map(|(_, typ)| typ.clone()).unwrap_or(Type::I32)
                } else {
                    Type::I32
                }
            }
            Expr::TupleIndex(tuple, field) => {
                if let Type::Tuple(items) = self.infer_expr(tuple) {
                    items.get(*field).cloned().unwrap_or(Type::I32)
                } else {
                    Type::I32
                }
            }
            Expr::Binary(op, left, _) => match op.as_str() {
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>" => self.infer_expr(left),
                _ => Type::Bool,
            },
            Expr::Call(name, args) => if name == "tuple" {
                Type::Tuple(args.iter().map(|arg| self.infer_expr(arg)).collect())
            } else if matches!(name.as_str(), "len" | "i32" | "str_find_byte" | "str_count_byte" | "str_find") {
                Type::I32
            } else if name == "array" {
                Type::MutSlice(Box::new(self.infer_expr(&args[1])))
            } else if let Some(typ) = numeric_result(name).filter(|_| !self.signatures.contains_key(name)) {
                typ
            } else if name == "concat" || name == "byte_string" || name == "substring" || name == "bytepack" {
                Type::Str
            } else {
                self.signatures[name].result.clone()
            },
            Expr::EnumConstruct { enum_name, .. } => Type::Enum(enum_name.clone()),
            Expr::ParMap { var, body, .. } => {
                self.scopes.push(HashMap::new());
                self.scopes.last_mut().unwrap().insert(var.clone(), (0, Type::I32, false));
                let elem = self.infer_block(body);
                self.scopes.pop();
                Type::MutSlice(Box::new(elem))
            }
            Expr::Match(scrutinee, arms) => {
                let Type::Enum(enum_name) = self.infer_expr(scrutinee) else { return Type::I32; };
                let Some(declaration) = self.enums.get(&enum_name).cloned() else { return Type::I32; };
                let mut result = Type::Never;
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    if let (Some(variant), Some(binding)) = (declaration.variants.iter().find(|item| item.name == arm.variant), &arm.binding) {
                        if let Some(payload) = &variant.payload {
                            self.scopes.last_mut().unwrap().insert(binding.clone(), (usize::MAX, payload.clone(), false));
                        }
                    }
                    let arm_type = self.infer_block(&arm.body);
                    self.scopes.pop();
                    if result == Type::Never { result = arm_type; }
                }
                result
            }
            Expr::If(cond, then_block, else_block) => {
                let tt = self.infer_block(then_block);
                if surface::is_block(cond, else_block) { return tt; }
                let et = self.infer_block(else_block);
                if tt == et { tt } else if tt == Type::Never { et } else { tt }
            }
        }
    }

    fn infer_block(&mut self, block: &Block) -> Type {
        self.scopes.push(HashMap::new());
        let mut result = Type::Unit;
        for stmt in block {
            result = match stmt {
                Stmt::Let { name, typ, expr, mutable, .. } => {
                    let inferred = self.infer_expr(expr);
                    let resolved = typ.clone().unwrap_or(inferred);
                    self.scopes.last_mut().unwrap().insert(name.clone(), (usize::MAX, resolved, *mutable));
                    Type::Unit
                }
                Stmt::Assign { expr, .. } => {
                    self.infer_expr(expr);
                    Type::Unit
                }
                Stmt::IndexAssign { array, index, expr } => {
                    self.infer_expr(array);
                    self.infer_expr(index);
                    self.infer_expr(expr);
                    Type::Unit
                }
                Stmt::ExprStmt(expr) => {
                    self.infer_expr(expr);
                    Type::Unit
                }
                Stmt::FinalExpr(expr) => self.infer_expr(expr),
                Stmt::Return(expr) => {
                    self.infer_expr(expr);
                    Type::Never
                }
                Stmt::While { cond, body } => {
                    self.infer_expr(cond);
                    self.infer_block(body);
                    Type::Unit
                }
                Stmt::Break | Stmt::Continue => Type::Never,
            };
        }
        self.scopes.pop();
        result
    }

    fn encode_expr(&mut self, expr: &Expr) -> Vec<u8> {
        match expr {
            Expr::IntLit(value) => {
                let mut out = vec![0x41];
                out.extend(sleb(*value as i64));
                out
            }
            Expr::I64Lit(value) => {
                let mut out = vec![0x42];
                out.extend(sleb(*value));
                out
            }
            Expr::F32Lit(bits) => {
                let mut out = vec![0x43];
                out.extend(bits.to_le_bytes());
                out
            }
            Expr::F64Lit(bits) => {
                let mut out = vec![0x44];
                out.extend(bits.to_le_bytes());
                out
            }
            Expr::BoolLit(value) => {
                let mut out = vec![0x41];
                out.extend(sleb(if *value { 1 } else { 0 }));
                out
            }
            Expr::StringLit(value) => self.ptr_const(self.string_offsets[value] as u64),
            Expr::ArrayLit(items) => {
                let element_type = items.first().map(|item| self.infer_expr(item)).unwrap_or(Type::I32);
                let width = type_width_for(&element_type, self.target.ptr_bytes());
                let ptr_temp = self.alloc_ptr_temp();
                let bytes = (4 + items.len() as u32 * width) as i32;
                let mut out = self.encode_bump_alloc(Self::i32_const(bytes), ptr_temp);

                out.extend(Self::local_get(ptr_temp));
                out.extend(Self::i32_const(items.len() as i32));
                out.extend(Self::i32_store(0));
                for (index, item) in items.iter().enumerate() {
                    out.extend(Self::local_get(ptr_temp));
                    out.extend(self.encode_expr(item));
                    out.extend(self.typed_store_for(&element_type, 4 + index as u32 * width));
                }
                out.extend(Self::local_get(ptr_temp));
                self.release_ptr_temp(ptr_temp);
                out
            }
            Expr::Index(array, index) => {
                let target_type = self.infer_expr(array);
                let element_type = if target_type == Type::Str { Type::I32 } else { array_element_type(&target_type).unwrap_or(Type::I32) };
                let width = type_width_for(&element_type, self.target.ptr_bytes());
                let mut out = self.encode_expr(array);
                if self.proven_index_exprs.contains(&(expr as *const Expr as usize)) {
                    out.extend(self.encode_expr(index));
                } else {
                    let ptr_temp = self.alloc_ptr_temp();
                    let index_temp = self.alloc_temp();
                    out.extend(Self::local_set(ptr_temp));
                    out.extend(self.encode_expr(index));
                    out.extend(Self::local_set(index_temp));
                    out.extend(self.array_bounds_check(ptr_temp, index_temp));
                    out.extend(Self::local_get(ptr_temp));
                    out.extend(Self::local_get(index_temp));
                    self.release_temp(index_temp);
                    self.release_ptr_temp(ptr_temp);
                }
                out.extend(self.ptr_extend_i32_u());
                if target_type != Type::Str {
                    out.extend(self.ptr_const(width as u64));
                    out.push(self.ptr_mul_op());
                }
                out.push(self.ptr_add_op());
                if target_type == Type::Str {
                    out.push(0x2d); // i32.load8_u
                    out.extend(uleb(0));
                    out.extend(uleb(4));
                } else {
                    out.extend(self.typed_load_for(&element_type, 4));
                }
                out
            }
            Expr::RecordLit(fields) => self.encode_record(fields),
            Expr::Field(record, field) => {
                let record_type = self.infer_expr(record);
                let Type::Record(fields) = record_type else {
                    panic!("internal wasm backend error: field access on non-record");
                };
                let index = fields.iter().position(|(name, _)| name == field).unwrap();
                let (offsets, _) = record_layout_for(&fields, self.target.ptr_bytes());
                let mut out = self.encode_expr(record);
                out.extend(self.typed_load_for(&fields[index].1, offsets[index]));
                out
            }
            Expr::TupleIndex(tuple, field) => {
                let tuple_type = self.infer_expr(tuple);
                let Type::Tuple(items) = tuple_type else {
                    panic!("internal wasm backend error: field access on non-tuple");
                };
                let (offsets, _) = tuple_layout_for(&items, self.target.ptr_bytes());
                let mut out = self.encode_expr(tuple);
                out.extend(self.typed_load_for(&items[*field], offsets[*field]));
                out
            }
            Expr::Var(name) => {
                let (index, typ, _) = self.lookup(name);
                if typ == Type::Unit {
                    return Vec::new();
                }
                let mut out = vec![0x20];
                out.extend(uleb(index as u64));
                out
            }
            Expr::Borrow { target, .. } => self.encode_expr(target),
            Expr::Unary(op, inner) => {
                let mut out = self.encode_expr(inner);
                match op.as_str() {
                    "!" => out.push(0x45),
                    "-" => {
                        let typ = self.infer_expr(inner);
                        if *peel_borrow(&typ) == Type::F32 { out.push(0x8c); return out; }
                        if *peel_borrow(&typ) == Type::F64 { out.push(0x9a); return out; }
                        let mut prefixed = if typ == Type::I64 { vec![0x42, 0x00] } else { vec![0x41, 0x00] };
                        prefixed.extend(out);
                        prefixed.push(wasm_numeric_opcode("-", typ));
                        return prefixed;
                    }
                    _ => panic!("unknown unary {op}"),
                }
                out
            }
            Expr::Binary(op, left, right) => {
                if matches!(op.as_str(), "==" | "!=")
                    && self.infer_expr(left) == Type::Str
                    && self.infer_expr(right) == Type::Str
                {
                    let mut out = self.encode_string_eq(left, right);
                    if op == "!=" {
                        out.extend(Self::i32_const(1));
                        out.push(0x73); // i32.xor
                    }
                    return out;
                }
                if op == "&&" || op == "||" {
                    let mut out = self.encode_expr(left);
                    out.extend([0x04, 0x7f]);
                    self.structured_depth += 1;
                    if op == "&&" {
                        out.extend(self.encode_expr(right));
                        self.structured_depth -= 1;
                        out.extend([0x05, 0x41, 0x00, 0x0b]);
                    } else {
                        out.extend([0x41, 0x01, 0x05]);
                        out.extend(self.encode_expr(right));
                        self.structured_depth -= 1;
                        out.push(0x0b);
                    }
                    return out;
                }
                let mut out = self.encode_expr(left);
                out.extend(self.encode_expr(right));
                let ty = self.infer_expr(left);
                let opcode = wasm_numeric_opcode(op, ty.clone());
                // Wasm div_s traps on MIN/-1. Both expressions have been
                // evaluated once in order. A -1 divisor only needs negation.
                // rem_s already returns zero in this case.
                if matches!(opcode, 0x6d | 0x7f)
                    && !matches!(right.as_ref(), Expr::IntLit(x) if *x != -1)
                    && !matches!(right.as_ref(), Expr::I64Lit(x) if *x != -1)
                {
                    let wide = opcode == 0x7f;
                    let slot = usize::from(wide);
                    let (a, b) = self.division_locals[slot].unwrap_or_else(|| {
                        let pair = (self.alloc_typed_temp(&ty), self.alloc_typed_temp(&ty));
                        self.division_locals[slot] = Some(pair);
                        pair
                    });
                    let constant = if wide { 0x42 } else { 0x41 };
                    out.extend(Self::local_set(b));
                    out.extend(Self::local_set(a));
                    out.extend(Self::local_get(b));
                    out.extend([constant, 0x7f, if wide { 0x51 } else { 0x46 }]);
                    out.extend([0x04, if wide { 0x7e } else { 0x7f }, constant, 0]);
                    out.extend(Self::local_get(a));
                    out.extend([if wide { 0x7d } else { 0x6b }, 0x05]);
                    out.extend(Self::local_get(a));
                    out.extend(Self::local_get(b));
                    out.push(opcode);
                    out.push(0x0b);
                } else {
                    out.push(opcode);
                }
                out
            }
            Expr::Call(name, args) => {
                if name == "tuple" {
                    return self.encode_tuple(args);
                }
                if numeric_result(name).is_some() && !self.signatures.contains_key(name)
                {
                    let mut out = self.encode_expr(&args[0]);
                    let from = self.infer_expr(&args[0]);
                    match (name.as_str(), peel_borrow(&from)) {
                        ("f32", Type::I32) => out.push(0xb2),
                        ("f32", Type::I64) => out.push(0xb4),
                        ("f32", Type::F64) => out.push(0xb6),
                        ("f64", Type::F32) => out.push(0xbb),
                        ("f32_bits", _) => out.push(0xbc),
                        ("f32_from_bits", _) => out.push(0xbe),
                        ("f32_sqrt", _) => out.push(0x91),
                        ("i32", Type::F32) => out.extend([0xfc, 0]),
                        ("i64", Type::F32) => out.extend([0xfc, 4]),
                        ("f64", Type::I32) => out.push(0xb7),
                        ("f64", Type::I64) => out.push(0xb9),
                        ("f64_bits", _) => out.push(0xbd),
                        ("f64_from_bits", _) => out.push(0xbf),
                        ("f64_sqrt", _) => out.push(0x9f),
                        ("i32", Type::F64) => out.extend([0xfc, 2]), // trunc_sat_f64_s
                        ("i64", Type::F64) => out.extend([0xfc, 6]),
                        ("i64", _) => out.push(0xac),
                        ("i32", _) => out.push(0xa7),
                        _ => unreachable!("checked scalar conversion"),
                    }
                    return out;
                }
                if name == "sys_is_err" {
                    let mut out = self.encode_expr(&args[0]);
                    out.push(0x42); // i64.const -4095
                    out.extend(sleb(-4095));
                    out.push(0x5a); // i64.ge_u
                    return out;
                }
                if name == "sys_errno" {
                    // Evaluating a syscall twice can consume another record or
                    // report an errno from a different result.
                    let rc = self.alloc_typed_temp(&Type::I64);
                    let mut out = self.encode_expr(&args[0]);
                    out.extend(Self::local_set(rc));
                    out.push(0x42); // i64.const 0
                    out.extend(sleb(0));
                    out.extend(Self::local_get(rc));
                    out.push(0x7d); // i64.sub (0 - rc)
                    out.push(0xa7); // i32.wrap_i64
                    out.push(0x41); // i32.const 0
                    out.extend(sleb(0));
                    out.extend(Self::local_get(rc));
                    out.push(0x42); // i64.const -4095
                    out.extend(sleb(-4095));
                    out.push(0x5a); // i64.ge_u
                    out.push(0x1b); // select
                    return out;
                }
                if name == "substring" {
                    return self.encode_substring(args);
                }
                if name == "bytepack" {
                    return self.encode_bytepack(&args[0]);
                }
                if name == "byte_string" {
                    return self.encode_byte_string(&args[0]);
                }
                if name == "concat" {
                    return self.encode_string_concat(&args[0], &args[1]);
                }
                if name == "array" {
                    let element_type = self.infer_expr(&args[1]);
                    let width = type_width_for(&element_type, self.target.ptr_bytes());
                    let len_temp = self.alloc_temp();
                    let init_temp = self.alloc_typed_temp(&element_type);
                    let ptr_temp = self.alloc_ptr_temp();
                    let index_temp = self.alloc_temp();
                    let mut out = self.encode_expr(&args[0]);
                    out.extend(Self::local_set(len_temp));
                    out.extend(self.encode_expr(&args[1]));
                    out.extend(Self::local_set(init_temp));

                    if self.target.is_wasm64() {
                        // len is a signed i32 element count; the byte size is computed in
                        // 64 bits so arrays spanning more than 4 GiB are addressable.
                        out.extend(Self::local_get(len_temp));
                        out.extend(Self::i32_const(0));
                        out.push(0x48); // i32.lt_s
                        out.extend([0x04, 0x40, 0x00, 0x0b]); // trap on negative length
                        let mut size_bytes = Self::local_get(len_temp);
                        size_bytes.extend(self.ptr_extend_i32_u());
                        size_bytes.extend(self.ptr_const(width as u64));
                        size_bytes.push(self.ptr_mul_op());
                        size_bytes.extend(self.ptr_const(4));
                        size_bytes.push(self.ptr_add_op());
                        out.extend(self.encode_bump_alloc_sized(size_bytes, ptr_temp, true));
                    } else {
                        let max_count = ((i32::MAX as u32 - 4) / width) as i32;
                        out.extend(Self::local_get(len_temp));
                        out.extend(Self::i32_const(max_count));
                        out.push(0x4b); // i32.gt_u (rejects negative counts and len * width + 4 overflow)
                        out.extend([0x04, 0x40, 0x00, 0x0b]); // if void { unreachable }

                        let mut size_bytes = Self::local_get(len_temp);
                        size_bytes.extend(Self::i32_const(width as i32));
                        size_bytes.push(0x6c); // i32.mul
                        size_bytes.extend(Self::i32_const(4));
                        size_bytes.push(0x6a); // i32.add
                        out.extend(self.encode_bump_alloc(size_bytes, ptr_temp));
                    }

                    out.extend(Self::local_get(ptr_temp));
                    out.extend(Self::local_get(len_temp));
                    out.extend(Self::i32_store(0));

                    // Zero-initializing element-by-element is redundant: linear memory is
                    // zeroed by instantiation/growth. Scoped returns and the
                    // component hook clear used bytes before reuse. This holds
                    // only for the numeric/bool zero literals (a zero bit pattern is a
                    // valid value for exactly those types).
                    let zero_init = matches!(&args[1], Expr::IntLit(0) | Expr::I64Lit(0) | Expr::BoolLit(false));
                    if !zero_init {
                        out.extend(Self::i32_const(0));
                        out.extend(Self::local_set(index_temp));

                        out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
                        out.extend(Self::local_get(index_temp));
                        out.extend(Self::local_get(len_temp));
                        out.push(0x4e); // i32.ge_s
                        out.extend([0x0d, 0x01]); // br_if block
                        out.extend(Self::local_get(ptr_temp));
                        out.extend(Self::local_get(index_temp));
                        out.extend(self.ptr_extend_i32_u());
                        out.extend(self.ptr_const(width as u64));
                        out.push(self.ptr_mul_op());
                        out.push(self.ptr_add_op());
                        out.extend(Self::local_get(init_temp));
                        out.extend(self.typed_store_for(&element_type, 4));
                        out.extend(Self::local_get(index_temp));
                        out.extend(Self::i32_const(1));
                        out.push(0x6a); // i32.add
                        out.extend(Self::local_set(index_temp));
                        out.extend([0x0c, 0x00, 0x0b, 0x0b]); // br loop; end loop; end block
                    }

                    out.extend(Self::local_get(ptr_temp));
                    self.release_temp(index_temp);
                    self.release_ptr_temp(ptr_temp);
                    self.release_temp(len_temp);
                    return out;
                }
                if name == "len" {
                    let mut out = self.encode_expr(&args[0]);
                    out.extend(Self::i32_load(0));
                    return out;
                }
                let mut out = Vec::new();
                for arg in args {
                    out.extend(self.encode_expr(arg));
                    // A unit parameter occupies an i32 ABI slot. Unit expressions
                    // produce only effects, so supply the placeholder at the call.
                    if self.infer_expr(arg) == Type::Unit {
                        out.extend([0x41, 0]);
                    }
                }
                out.push(0x10);
                out.extend(uleb(self.function_indices[name] as u64));
                out
            }
            Expr::EnumConstruct { enum_name, variant, payload } => {
                self.encode_enum_construct(enum_name, variant, payload.as_ref().map(|value| value.as_ref()))
            }
            Expr::Match(scrutinee, arms) => self.encode_match(scrutinee, arms),
            Expr::If(cond, then_block, else_block) => {
                let result_type = self.infer_expr(expr);
                let mut out = self.encode_expr(cond);
                out.push(0x04);
                out.push(if result_type == Type::Unit || result_type == Type::Never { 0x40 } else { wasm_valtype_for(&result_type, self.target) });
                self.structured_depth += 1;
                out.extend(self.encode_block(then_block));
                out.push(0x05);
                if surface::is_block(cond, else_block) && result_type != Type::Unit {
                    out.push(0x00); // unreachable, a block always runs
                } else {
                    out.extend(self.encode_block(else_block));
                }
                self.structured_depth -= 1;
                out.push(0x0b);
                // Every path left the block, so nothing follows with a value.
                if result_type == Type::Never { out.push(0x00); }
                out
            }
            Expr::ParMap { var, start, end, body } => {
                let Type::MutSlice(element_type_box) = self.infer_expr(expr) else {
                    panic!("internal wasm backend error: par_map must infer MutSlice");
                };
                let element_type = *element_type_box;
                let width = type_width_for(&element_type, self.target.ptr_bytes());
                let start_temp = self.alloc_temp();
                let end_temp = self.alloc_temp();
                let len_temp = self.alloc_temp();
                let ptr_temp = self.alloc_ptr_temp();
                let idx_temp = self.alloc_temp();

                let mut out = self.encode_expr(start);
                out.extend(Self::local_set(start_temp));
                out.extend(self.encode_expr(end));
                out.extend(Self::local_set(end_temp));

                // len = if end > start { end - start } else { 0 }
                out.extend(Self::local_get(end_temp));
                out.extend(Self::local_get(start_temp));
                out.push(0x4a); // i32.gt_s
                out.extend([0x04, 0x7f]); // if (result i32)
                out.extend(Self::local_get(end_temp));
                out.extend(Self::local_get(start_temp));
                out.push(0x6b); // i32.sub
                out.push(0x05); // else
                out.extend(Self::i32_const(0));
                out.push(0x0b); // end
                out.extend(Self::local_set(len_temp));

                if self.target.is_wasm64() {
                    out.extend(Self::local_get(len_temp));
                    out.extend(Self::i32_const(0));
                    out.push(0x48); // i32.lt_s
                    out.extend([0x04, 0x40, 0x00, 0x0b]); // trap on negative length
                    let mut size_bytes = Self::local_get(len_temp);
                    size_bytes.extend(self.ptr_extend_i32_u());
                    size_bytes.extend(self.ptr_const(width as u64));
                    size_bytes.push(self.ptr_mul_op());
                    size_bytes.extend(self.ptr_const(4));
                    size_bytes.push(self.ptr_add_op());
                    out.extend(self.encode_bump_alloc_sized(size_bytes, ptr_temp, true));
                } else {
                    let max_count = ((i32::MAX as u32 - 4) / width) as i32;
                    out.extend(Self::local_get(len_temp));
                    out.extend(Self::i32_const(max_count));
                    out.push(0x4b); // i32.gt_u
                    out.extend([0x04, 0x40, 0x00, 0x0b]); // if void { unreachable }

                    let mut size_bytes = Self::local_get(len_temp);
                    size_bytes.extend(Self::i32_const(width as i32));
                    size_bytes.push(0x6c); // i32.mul
                    size_bytes.extend(Self::i32_const(4));
                    size_bytes.push(0x6a); // i32.add
                    out.extend(self.encode_bump_alloc(size_bytes, ptr_temp));
                }

                out.extend(Self::local_get(ptr_temp));
                out.extend(Self::local_get(len_temp));
                out.extend(Self::i32_store(0));

                out.extend(Self::i32_const(0));
                out.extend(Self::local_set(idx_temp));

                let var_local = self.locals.len();
                self.locals.push(Type::I32);

                out.extend([0x02, 0x40, 0x03, 0x40]); // block void; loop void
                self.structured_depth += 2;
                out.extend(Self::local_get(idx_temp));
                out.extend(Self::local_get(len_temp));
                out.push(0x4e); // i32.ge_s
                out.extend([0x0d, 0x01]); // br_if block

                // var = start + idx
                out.extend(Self::local_get(start_temp));
                out.extend(Self::local_get(idx_temp));
                out.push(0x6a); // i32.add
                out.extend(Self::local_set(var_local));

                // compute address ptr + idx * width, then body value, then store at offset 4
                out.extend(Self::local_get(ptr_temp));
                out.extend(Self::local_get(idx_temp));
                out.extend(self.ptr_extend_i32_u());
                out.extend(self.ptr_const(width as u64));
                out.push(self.ptr_mul_op());
                out.push(self.ptr_add_op());

                self.scopes.push(HashMap::new());
                self.scopes.last_mut().unwrap().insert(var.clone(), (var_local, Type::I32, false));
                let scratch = worker_needs_scratch(body, &element_type, |name| {
                    self.signatures.get(name).is_some_and(|s| type_is_pointer(&s.result))
                }).then(|| self.mark_heap(&mut out));
                out.extend(self.encode_block(body));
                self.scopes.pop();
                out.extend(self.typed_store_for(&element_type, 4));
                if let Some(mark) = scratch {
                    self.reset_heap(&mut out, mark);
                    self.release_ptr_temp(mark);
                }

                out.extend(Self::local_get(idx_temp));
                out.extend(Self::i32_const(1));
                out.push(0x6a); // i32.add
                out.extend(Self::local_set(idx_temp));
                out.extend([0x0c, 0x00, 0x0b, 0x0b]); // br loop; end loop; end block
                self.structured_depth -= 2;

                out.extend(Self::local_get(ptr_temp));
                self.release_temp(idx_temp);
                self.release_ptr_temp(ptr_temp);
                self.release_temp(len_temp);
                self.release_temp(end_temp);
                self.release_temp(start_temp);
                out
            }
        }
    }

    fn encode_block(&mut self, block: &Block) -> Vec<u8> {
        self.scopes.push(HashMap::new());
        let mut out = Vec::new();
        for stmt in block { out.extend(self.encode_stmt(stmt)); }
        self.scopes.pop();
        out
    }

    fn expr_is_pure_scalar_no_trap(&self, expr: &Expr) -> bool {
        match expr {
            Expr::IntLit(_) | Expr::I64Lit(_) | Expr::F32Lit(_) | Expr::F64Lit(_) | Expr::BoolLit(_) => true,
            Expr::Var(name) => {
                let (_, typ, _) = self.lookup(name);
                matches!(typ, Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Bool)
            }
            Expr::Unary(_, inner) => self.expr_is_pure_scalar_no_trap(inner),
            Expr::Binary(op, left, right) => {
                op != "/"
                    && op != "%"
                    && op != "&&"
                    && op != "||"
                    && self.expr_is_pure_scalar_no_trap(left)
                    && self.expr_is_pure_scalar_no_trap(right)
            }
            _ => false,
        }
    }

    // Exact affine-recurrence-aware unrolling for canonical scalar loops.
    // The accepted slice is deliberately small: continue-free straight-line
    // assignments, a final `i = i + 1`, and literal coefficients in
    // `x = x*A + C`. Recurrences are composed modulo 2^32 for eight steps,
    // exposing independent multiplies to the Wasm JIT while leaving all other
    // statements in their original order. Any other shape falls through to
    // the ordinary loop encoder below.
    fn try_encode_unrolled_affine_while(&mut self, cond: &Expr, body: &Block) -> Option<Vec<u8>> {
        const UNROLL: usize = 8;

        let Expr::Binary(op, left, right) = cond else {
            return None;
        };
        if op != "<" {
            return None;
        }
        let Expr::Var(counter) = left.as_ref() else {
            return None;
        };
        let (counter_index, counter_type, _) = self.lookup(counter);
        if counter_type != Type::I32 {
            return None;
        }

        enum Limit {
            Var(String, usize),
            Const(i32),
        }
        let limit = match right.as_ref() {
            Expr::Var(limit_name) => {
                if limit_name == counter {
                    return None;
                }
                let (index, typ, _) = self.lookup(limit_name);
                if typ != Type::I32 {
                    return None;
                }
                Limit::Var(limit_name.clone(), index)
            }
            Expr::IntLit(value) => Limit::Const(*value),
            _ => return None,
        };

        if body.len() < 2 || body.len() > 12 {
            return None;
        }
        let Stmt::Assign { name: last_name, expr: last_expr } = &body[body.len() - 1] else {
            return None;
        };
        if last_name != counter || !affine::match_increment_by_one(last_expr, counter) {
            return None;
        }

        let inner = &body[..body.len() - 1];
        for stmt in inner {
            let Stmt::Assign { name, expr } = stmt else {
                return None;
            };
            if name == counter || !self.expr_is_pure_scalar_no_trap(expr) {
                return None;
            }
            if let Limit::Var(limit_name, _) = &limit {
                if name == limit_name {
                    return None;
                }
            }
        }

        let mut recurrences: Vec<(usize, String, usize, [(i32, i32); UNROLL])> = Vec::new();
        for (idx, stmt) in inner.iter().enumerate() {
            let Stmt::Assign { name, expr } = stmt else {
                continue;
            };
            let (_, typ, _) = self.lookup(name);
            if typ != Type::I32 {
                continue;
            }
            let Some((a, b)) = affine::match_affine_i32_step(expr, name) else {
                continue;
            };
            let used_before = inner[..idx].iter().any(|prev| {
                let Stmt::Assign { name: prev_name, expr: prev_expr } = prev else {
                    return true;
                };
                prev_name == name || wasm_expr_reads_var(prev_expr, name)
            });
            let written_after = inner[idx + 1..].iter().any(|next| {
                matches!(next, Stmt::Assign { name: next_name, .. } if next_name == name)
            });
            if used_before || written_after {
                continue;
            }
            let mut coeffs = [(0i32, 0i32); UNROLL];
            let mut ak = a;
            let mut bk = b;
            for slot in &mut coeffs {
                *slot = (ak, bk);
                ak = ak.wrapping_mul(a);
                bk = bk.wrapping_mul(a).wrapping_add(b);
            }
            let (index, _, _) = self.lookup(name);
            recurrences.push((idx, name.clone(), index, coeffs));
        }
        if recurrences.is_empty() {
            return None;
        }

        let counter_read_in_inner = inner.iter().enumerate().any(|(idx, stmt)| {
            if recurrences.iter().any(|(ridx, _, _, _)| *ridx == idx) {
                return false;
            }
            matches!(stmt, Stmt::Assign { expr, .. } if wasm_expr_reads_var(expr, counter))
        });

        struct RecTemps {
            stmt_index: usize,
            var_index: usize,
            base_temp: usize,
            value_temps: Vec<usize>,
            coeffs: [(i32, i32); UNROLL],
        }
        let mut rec_temps = Vec::new();
        for (stmt_index, _, var_index, coeffs) in &recurrences {
            let base_temp = self.alloc_temp();
            let value_temps = (0..UNROLL).map(|_| self.alloc_temp()).collect::<Vec<_>>();
            rec_temps.push(RecTemps {
                stmt_index: *stmt_index,
                var_index: *var_index,
                base_temp,
                value_temps,
                coeffs: *coeffs,
            });
        }

        let cur64_temp = self.alloc_typed_temp(&Type::I64);
        let limit_m64_temp = self.alloc_typed_temp(&Type::I64);
        let mut out = Vec::new();

        out.extend(Self::local_get(counter_index));
        out.push(0xac); // i64.extend_i32_s
        out.extend(Self::local_set(cur64_temp));
        match &limit {
            Limit::Var(_, index) => out.extend(Self::local_get(*index)),
            Limit::Const(value) => out.extend(Self::i32_const(*value)),
        }
        out.push(0xac); // i64.extend_i32_s
        out.extend(Self::i64_const(UNROLL as i64));
        out.push(0x7d); // i64.sub
        out.extend(Self::local_set(limit_m64_temp));

        out.extend(Self::local_get(cur64_temp));
        out.extend(Self::local_get(limit_m64_temp));
        out.push(0x57); // i64.le_s: at least UNROLL signed iterations remain
        out.extend([0x04, 0x40]); // if void
        out.extend([0x03, 0x40]); // loop void

        for rec in &rec_temps {
            out.extend(Self::local_get(rec.var_index));
            out.extend(Self::local_set(rec.base_temp));
            for (value_temp, (ak, bk)) in rec.value_temps.iter().zip(&rec.coeffs) {
                out.extend(Self::local_get(rec.base_temp));
                out.extend(Self::i32_const(*ak));
                out.push(0x6c); // i32.mul (wrapping)
                if *bk != 0 {
                    out.extend(Self::i32_const(*bk));
                    out.push(0x6a); // i32.add (wrapping)
                }
                out.extend(Self::local_set(*value_temp));
            }
        }

        for step in 0..UNROLL {
            if counter_read_in_inner {
                out.extend(Self::local_get(cur64_temp));
                out.push(0xa7); // i32.wrap_i64
                if step != 0 {
                    out.extend(Self::i32_const(step as i32));
                    out.push(0x6a); // i32.add
                }
                out.extend(Self::local_set(counter_index));
            }
            for (idx, stmt) in inner.iter().enumerate() {
                if let Some(rec) = rec_temps.iter().find(|rec| rec.stmt_index == idx) {
                    out.extend(Self::local_get(rec.value_temps[step]));
                    out.extend(Self::local_set(rec.var_index));
                } else if let Stmt::Assign { name, expr } = stmt {
                    let (index, _, _) = self.lookup(name);
                    out.extend(self.encode_expr(expr));
                    out.extend(Self::local_set(index));
                }
            }
        }

        out.extend(Self::local_get(cur64_temp));
        out.extend(Self::i64_const(UNROLL as i64));
        out.push(0x7c); // i64.add
        out.extend(Self::local_set(cur64_temp));
        out.extend(Self::local_get(cur64_temp));
        out.extend(Self::local_get(limit_m64_temp));
        out.push(0x57); // i64.le_s
        out.extend([0x0d, 0x00]); // br_if loop
        out.push(0x0b); // end loop

        out.extend(Self::local_get(cur64_temp));
        out.push(0xa7); // i32.wrap_i64
        out.extend(Self::local_set(counter_index));
        out.push(0x0b); // end if

        out.extend(self.encode_normal_while_loop(cond, body));
        Some(out)
    }

    fn encode_normal_while_loop(&mut self, cond: &Expr, body: &Block) -> Vec<u8> {
        let mut out = vec![0x02, 0x40, 0x03, 0x40];
        // Both labels already enclose the condition. A break inside it
        // still belongs to the enclosing lexical loop, if any.
        self.structured_depth += 2;
        out.extend(self.encode_expr(cond));
        out.extend([0x45, 0x0d, 0x01]);
        self.loop_bases.push(self.structured_depth);
        out.extend(self.encode_block(body));
        self.loop_bases.pop();
        self.structured_depth -= 2;
        out.extend([0x0c, 0x00, 0x0b, 0x0b]);
        out
    }

    fn encode_stmt(&mut self, stmt: &Stmt) -> Vec<u8> {
        match stmt {
            Stmt::Let { name, expr, mutable, .. } => {
                let mut out = self.encode_expr(expr);
                let typ = self.infer_expr(expr);
                let index = self.locals.len();
                self.locals.push(typ.clone());
                let unit = typ == Type::Unit;
                self.scopes.last_mut().unwrap().insert(name.clone(), (index, typ, *mutable));
                if unit { return out; }
                out.push(0x21);
                out.extend(uleb(index as u64));
                out
            }
            Stmt::Assign { name, expr } => {
                let (index, typ, _) = self.lookup(name);
                let mut out = self.encode_expr(expr);
                if typ == Type::Unit {
                    return out;
                }
                out.push(0x21);
                out.extend(uleb(index as u64));
                out
            }
            Stmt::Return(expr) => {
                let mut out = self.encode_expr(expr);
                if let Some(mark) = self.heap_mark {
                    self.reset_heap(&mut out, mark);
                }
                out.push(0x0f);
                out
            }
            Stmt::ExprStmt(expr) => {
                let mut out = self.encode_expr(expr);
                if self.infer_expr(expr) != Type::Unit && self.infer_expr(expr) != Type::Never { out.push(0x1a); }
                out
            }
            Stmt::FinalExpr(expr) => self.encode_expr(expr),
            Stmt::IndexAssign { array, index, expr } => {
                let array_type = self.infer_expr(array);
                let element_type = array_element_type(&array_type).unwrap_or(Type::I32);
                let width = type_width_for(&element_type, self.target.ptr_bytes());
                let ptr_temp = self.alloc_ptr_temp();
                let index_temp = self.alloc_temp();
                let value_temp = self.alloc_typed_temp(&element_type);
                let mut out = self.encode_expr(array);
                out.extend(Self::local_set(ptr_temp));
                out.extend(self.encode_expr(index));
                out.extend(Self::local_set(index_temp));
                out.extend(self.encode_expr(expr));
                out.extend(Self::local_set(value_temp));
                out.extend(self.array_bounds_check(ptr_temp, index_temp));
                out.extend(Self::local_get(ptr_temp));
                out.extend(Self::local_get(index_temp));
                out.extend(self.ptr_extend_i32_u());
                out.extend(self.ptr_const(width as u64));
                out.push(self.ptr_mul_op());
                out.push(self.ptr_add_op());
                out.extend(Self::local_get(value_temp));
                out.extend(self.typed_store_for(&element_type, 4));
                self.release_temp(index_temp);
                self.release_ptr_temp(ptr_temp);
                out
            }
            Stmt::While { cond, body } => {
                let casts = !self.signatures.contains_key("i32") && !self.signatures.contains_key("i64");
                match affine::lower(cond, body, casts, |name| Some(self.lookup(name).1)) {
                    Some(affine::Plan::Complete(fast)) => return self.encode_block(&fast),
                    Some(affine::Plan::Batches(batch)) => {
                        let (code, proven) = batch.unrolled();
                        let saved = std::mem::replace(&mut self.proven_index_exprs, proven);
                        let mut out = self.encode_block(&code);
                        self.proven_index_exprs = saved;
                        out.extend(self.encode_normal_while_loop(cond, body));
                        return out;
                    }
                    None => {}
                }
                if let Some(fast) = self.try_encode_unrolled_affine_while(cond, body) {
                    return fast;
                }
                self.encode_normal_while_loop(cond, body)
            }
            Stmt::Break | Stmt::Continue => {
                let Some(base) = self.loop_bases.last() else {
                    panic!("internal wasm backend error: break/continue outside loop");
                };
                let continue_label = self.structured_depth - base;
                let label = if matches!(stmt, Stmt::Continue) { continue_label } else { continue_label + 1 };
                let mut out = vec![0x0c];
                out.extend(uleb(label as u64));
                out
            }
        }
    }

    fn finish(mut self, f: &Function, scoped: bool) -> Vec<u8> {
        let mut body = Vec::new();
        if scoped {
            self.heap_mark = Some(self.mark_heap(&mut body));
        }
        body.extend(self.encode_block(&f.body));
        if let Some(mark) = self.heap_mark {
            self.reset_heap(&mut body, mark);
        }
        body.push(0x0b);
        let extra = &self.locals[f.params.len()..];
        let mut groups: Vec<(usize, u8)> = Vec::new();
        for typ in extra {
            let valtype = wasm_valtype_for(typ, self.target);
            if let Some((count, last)) = groups.last_mut() {
                if *last == valtype {
                    *count += 1;
                    continue;
                }
            }
            groups.push((1, valtype));
        }
        let mut locals_payload = Vec::new();
        locals_payload.extend(uleb(groups.len() as u64));
        for (count, valtype) in groups {
            locals_payload.extend(uleb(count as u64));
            locals_payload.push(valtype);
        }
        let mut code = locals_payload;
        code.extend(body);
        let mut out = uleb(code.len() as u64);
        out.extend(code);
        out
    }
}

pub(crate) fn wasm_expr_reads_var(expr: &Expr, target: &str) -> bool {
    match expr {
        Expr::Var(name) => name == target,
        Expr::Unary(_, inner) => wasm_expr_reads_var(inner, target),
        Expr::Binary(_, left, right) => {
            wasm_expr_reads_var(left, target) || wasm_expr_reads_var(right, target)
        }
        _ => false,
    }
}

pub fn collect_string_literals(module: &ModuleAst) -> Vec<String> {
    fn exprs(expr: &Expr, out: &mut Vec<String>) {
        match expr {
            Expr::StringLit(value) => {
                if !out.contains(value) { out.push(value.clone()); }
            }
            Expr::Unary(_, inner) => exprs(inner, out),
            Expr::Borrow { target, .. } => exprs(target, out),
            Expr::Binary(_, left, right) => {
                exprs(left, out);
                exprs(right, out);
            }
            Expr::Call(_, args) => for arg in args { exprs(arg, out); },
            Expr::If(cond, then_block, else_block) => {
                exprs(cond, out);
                block(then_block, out);
                block(else_block, out);
            }
            Expr::ArrayLit(items) => for item in items { exprs(item, out); },
            Expr::Index(array, index) => {
                exprs(array, out);
                exprs(index, out);
            }
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => exprs(tuple, out),
            Expr::RecordLit(fields) => for (_, value) in fields { exprs(value, out); },
            Expr::EnumConstruct { payload, .. } => if let Some(payload) = payload { exprs(payload, out); },
            Expr::Match(scrutinee, arms) => {
                exprs(scrutinee, out);
                for arm in arms { block(&arm.body, out); }
            }
            Expr::ParMap { start, end, body, .. } => {
                exprs(start, out);
                exprs(end, out);
                block(body, out);
            }
            _ => {}
        }
    }
    fn block(stmts: &[Stmt], out: &mut Vec<String>) {
        for stmt in stmts {
            match stmt {
                Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
                Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => exprs(expr, out),
                Stmt::While { cond, body } => {
                    exprs(cond, out);
                    block(body, out);
                }
                Stmt::IndexAssign { array, index, expr } => {
                    exprs(array, out);
                    exprs(index, out);
                    exprs(expr, out);
                }
                Stmt::Break | Stmt::Continue => {}
            }
        }
    }
    let mut out = Vec::new();
    for f in &module.functions { block(&f.body, &mut out); }
    out
}

/// Calls `visit` with the name of every function the module calls, until it
/// returns true. Returns whether it did.
fn any_call<'m>(module: &'m ModuleAst, visit: &mut impl FnMut(&'m str) -> bool) -> bool {
    fn exprs<'m>(expr: &'m Expr, visit: &mut impl FnMut(&'m str) -> bool) -> bool {
        match expr {
            Expr::Call(name, args) => visit(name) || args.iter().any(|arg| exprs(arg, visit)),
            Expr::Unary(_, inner) => exprs(inner, visit),
            Expr::Borrow { target, .. } => exprs(target, visit),
            Expr::Binary(_, left, right) => exprs(left, visit) || exprs(right, visit),
            Expr::If(cond, then_block, else_block) => exprs(cond, visit) || block(then_block, visit) || block(else_block, visit),
            Expr::ArrayLit(items) => items.iter().any(|item| exprs(item, visit)),
            Expr::Index(array, index) => exprs(array, visit) || exprs(index, visit),
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => exprs(tuple, visit),
            Expr::RecordLit(fields) => fields.iter().any(|(_, value)| exprs(value, visit)),
            Expr::EnumConstruct { payload, .. } => payload.as_ref().is_some_and(|payload| exprs(payload, visit)),
            Expr::Match(scrutinee, arms) => exprs(scrutinee, visit) || arms.iter().any(|arm| block(&arm.body, visit)),
            Expr::ParMap { start, end, body, .. } => exprs(start, visit) || exprs(end, visit) || block(body, visit),
            _ => false,
        }
    }
    fn block<'m>(stmts: &'m [Stmt], visit: &mut impl FnMut(&'m str) -> bool) -> bool {
        stmts.iter().any(|stmt| match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => exprs(expr, visit),
            Stmt::While { cond, body } => exprs(cond, visit) || block(body, visit),
            Stmt::IndexAssign { array, index, expr } => exprs(array, visit) || exprs(index, visit) || exprs(expr, visit),
            Stmt::Break | Stmt::Continue => false,
        })
    }
    module.functions.iter().any(|f| block(&f.body, visit))
}

pub fn module_uses_function(module: &ModuleAst, wanted: &str) -> bool {
    any_call(module, &mut |name| name == wanted)
}

fn wasm_numeric_opcode(op: &str, typ: Type) -> u8 {
    if *peel_borrow(&typ) == Type::F32 {
        return match op {
            "+" => 0x92,
            "-" => 0x93,
            "*" => 0x94,
            "/" => 0x95,
            "==" => 0x5b,
            "!=" => 0x5c,
            "<" => 0x5d,
            ">" => 0x5e,
            "<=" => 0x5f,
            ">=" => 0x60,
            _ => panic!("unknown float operator {op}"),
        };
    }
    if *peel_borrow(&typ) == Type::F64 {
        return match op {
            "+" => 0xa0,
            "-" => 0xa1,
            "*" => 0xa2,
            "/" => 0xa3,
            "==" => 0x61,
            "!=" => 0x62,
            "<" => 0x63,
            ">" => 0x64,
            "<=" => 0x65,
            ">=" => 0x66,
            _ => panic!("unknown float operator {op}"),
        };
    }
    let i64 = typ == Type::I64;
    match op {
        "+" => if i64 { 0x7c } else { 0x6a },
        "-" => if i64 { 0x7d } else { 0x6b },
        "*" => if i64 { 0x7e } else { 0x6c },
        "/" => if i64 { 0x7f } else { 0x6d },
        "%" => if i64 { 0x81 } else { 0x6f },
        "&" => if i64 { 0x83 } else { 0x71 },
        "|" => if i64 { 0x84 } else { 0x72 },
        "^" => if i64 { 0x85 } else { 0x73 },
        "<<" => if i64 { 0x86 } else { 0x74 },
        ">>" => if i64 { 0x87 } else { 0x75 },
        ">>>" => if i64 { 0x88 } else { 0x76 },
        "==" => if i64 { 0x51 } else { 0x46 },
        "!=" => if i64 { 0x52 } else { 0x47 },
        "<" => if i64 { 0x53 } else { 0x48 },
        "<=" => if i64 { 0x57 } else { 0x4c },
        ">" => if i64 { 0x55 } else { 0x4a },
        ">=" => if i64 { 0x59 } else { 0x4e },
        _ => panic!("unknown numeric operator {op}"),
    }
}

fn wasm_valtype_for(typ: &Type, target: WasmTarget) -> u8 {
    match peel_borrow(typ) {
        Type::I64 => 0x7e,
        Type::F32 => 0x7d,
        Type::F64 => 0x7c,
        t if type_is_pointer(t) => target.ptr_valtype(),
        _ => 0x7f,
    }
}

fn wasm_type_entry_for(params: &[Type], result: Type, target: WasmTarget) -> Vec<u8> {
    let mut entry = vec![0x60];
    entry.extend(uleb(params.len() as u64));
    for param in params { entry.push(wasm_valtype_for(param, target)); }
    if result == Type::Unit {
        entry.extend(uleb(0));
    } else {
        entry.extend(uleb(1));
        entry.push(wasm_valtype_for(&result, target));
    }
    entry
}

#[derive(Clone, Debug)]
pub struct HostParam {
    pub name: &'static str,
    pub typ: Type,
}

#[derive(Clone, Debug)]
pub struct HostImportSpec {
    pub name: &'static str,
    pub interface: &'static str,
    pub effect: &'static str,
    pub params: Vec<HostParam>,
    pub result: Type,
}

fn hp(name: &'static str, typ: Type) -> HostParam {
    HostParam { name, typ }
}

pub fn all_host_import_specs() -> Vec<HostImportSpec> {
    vec![
        HostImportSpec { name: "print", interface: "console", effect: "console", params: vec![hp("message", Type::Str)], result: Type::Unit },
        HostImportSpec { name: "read_file", interface: "fs", effect: "fs", params: vec![hp("path", Type::Str)], result: Type::Str },
        HostImportSpec { name: "read_file_at", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Str)], result: Type::Str },
        HostImportSpec { name: "write_file", interface: "fs", effect: "fs", params: vec![hp("path", Type::Str), hp("contents", Type::Str)], result: Type::Unit },
        HostImportSpec { name: "arg_count", interface: "args", effect: "args", params: vec![], result: Type::I32 },
        HostImportSpec { name: "arg", interface: "args", effect: "args", params: vec![hp("index", Type::I32)], result: Type::Str },
        HostImportSpec { name: "clock_monotonic_ns", interface: "clock", effect: "clock", params: vec![], result: Type::I64 },
        HostImportSpec { name: "sys_openat", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Str), hp("flags", Type::I32), hp("mode", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_openat_ptr", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Ptr), hp("flags", Type::I32), hp("mode", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_close", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32)], result: Type::I64 },
        HostImportSpec {
            name: "sys_read",
            interface: "fs",
            effect: "fs",
            params: vec![hp("fd", Type::I32), hp("count", Type::I32)],
            result: Type::Record(vec![("data".to_string(), Type::Str), ("errno".to_string(), Type::I32)]),
        },
        HostImportSpec { name: "sys_write", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("data", Type::Str)], result: Type::I64 },
        HostImportSpec { name: "sys_lseek", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("offset", Type::I64), hp("whence", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_fstat_size", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_clock_gettime_ns", interface: "clock", effect: "clock", params: vec![hp("clock_id", Type::I32)], result: Type::I64 },
        HostImportSpec {
            name: "sys_statx",
            interface: "fs",
            effect: "fs",
            params: vec![hp("dirfd", Type::I32), hp("path", Type::Str), hp("flags", Type::I32), hp("mask", Type::I32)],
            result: sys_statx_result_type(),
        },
        HostImportSpec {
            name: "sys_statx_ptr",
            interface: "fs",
            effect: "fs",
            params: vec![hp("dirfd", Type::I32), hp("path", Type::Ptr), hp("flags", Type::I32), hp("mask", Type::I32)],
            result: sys_statx_result_type(),
        },
        HostImportSpec { name: "sys_openat2", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Str), hp("flags", Type::I32), hp("mode", Type::I32), hp("resolve", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_openat2_ptr", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Ptr), hp("flags", Type::I32), hp("mode", Type::I32), hp("resolve", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_mkdirat", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Str), hp("mode", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_unlinkat", interface: "fs", effect: "fs", params: vec![hp("dirfd", Type::I32), hp("path", Type::Str), hp("flags", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_renameat2", interface: "fs", effect: "fs", params: vec![hp("olddirfd", Type::I32), hp("oldpath", Type::Str), hp("newdirfd", Type::I32), hp("newpath", Type::Str), hp("flags", Type::I32)], result: Type::I64 },
        HostImportSpec {
            name: "sys_getdents64",
            interface: "fs",
            effect: "fs",
            params: vec![hp("fd", Type::I32), hp("count", Type::I32)],
            result: sys_bytes_result_type(),
        },
        HostImportSpec {
            name: "sys_read_dir",
            interface: "fs",
            effect: "fs",
            params: vec![
                hp("fd", Type::I32),
                hp("count", Type::I32),
                hp("metadata", Type::Bool),
            ],
            result: sys_bytes_result_type(),
        },
        HostImportSpec { name: "sys_ftruncate", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("length", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_fsync", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32)], result: Type::I64 },
        HostImportSpec {
            name: "sys_pipe2",
            interface: "pipe",
            effect: "pipe",
            params: vec![hp("pipe_flags", Type::I32)],
            result: sys_pipe_result_type(),
        },
        HostImportSpec { name: "sys_dup", interface: "pipe", effect: "pipe", params: vec![hp("oldfd", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_dup3", interface: "pipe", effect: "pipe", params: vec![hp("oldfd", Type::I32), hp("newfd", Type::I32), hp("dup_flags", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_fork", interface: "process", effect: "process", params: vec![], result: Type::I64 },
        HostImportSpec { name: "sys_parallelism", interface: "process", effect: "process", params: vec![], result: Type::I32 },
        HostImportSpec { name: "sys_sched_yield", interface: "process", effect: "process", params: vec![], result: Type::Unit },
        HostImportSpec { name: "sys_exit", interface: "process", effect: "process", params: vec![hp("status", Type::I32)], result: Type::Unit },
        HostImportSpec {
            name: "sys_execve",
            interface: "process",
            effect: "process",
            params: vec![
                hp("path", Type::Str),
                hp("argv", Type::Slice(Box::new(Type::Str))),
                hp("envp", Type::Slice(Box::new(Type::Str))),
            ],
            result: Type::I64,
        },
        HostImportSpec {
            name: "sys_wait4",
            interface: "process",
            effect: "process",
            params: vec![hp("pid", Type::I32), hp("options", Type::I32)],
            result: sys_wait_result_type(),
        },
        HostImportSpec {
            name: "sys_getrandom",
            interface: "entropy",
            effect: "entropy",
            params: vec![hp("count", Type::I32)],
            result: sys_bytes_result_type(),
        },
        HostImportSpec { name: "sys_envp_count", interface: "env", effect: "env", params: vec![], result: Type::I32 },
        HostImportSpec { name: "sys_envp", interface: "env", effect: "env", params: vec![hp("index", Type::I32)], result: Type::Str },
        HostImportSpec { name: "sys_mmap_shared", interface: "memory", effect: "memory", params: vec![hp("bytes", Type::I64)], result: Type::Ptr },
        HostImportSpec { name: "sys_mmap_private", interface: "memory", effect: "memory", params: vec![hp("bytes", Type::I64)], result: Type::Ptr },
        HostImportSpec { name: "sys_ptr_is_null", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr)], result: Type::Bool },
        HostImportSpec { name: "sys_munmap", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("bytes", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_mmap_file", interface: "memory", effect: "memory", params: vec![hp("fd", Type::I32), hp("offset", Type::I64), hp("bytes", Type::I64)], result: Type::Ptr },
        HostImportSpec { name: "sys_memory_str", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::Str },
        HostImportSpec { name: "sys_str_ptr", interface: "memory", effect: "memory", params: vec![hp("text", Type::Str), hp("offset", Type::I32)], result: Type::Ptr },
        HostImportSpec { name: "sys_atomic_add", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("delta", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_atomic_add_at", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("delta", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_write_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("byte", Type::I32)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_read_i64", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_count_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("count", Type::I64), hp("byte", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_find_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("count", Type::I64), hp("byte", Type::I32)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_read_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::I32 },
        HostImportSpec { name: "sys_ptr_write_i64", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("value", Type::I64)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_write_str", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("text", Type::Str)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_write_str_range", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("text", Type::Str), hp("start", Type::I32), hp("count", Type::I32)], result: Type::Unit },
        HostImportSpec { name: "sys_write_ptr", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("address", Type::Ptr), hp("offset", Type::I64), hp("count", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_read_ptr", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("address", Type::Ptr), hp("offset", Type::I64), hp("count", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_auxv", interface: "env", effect: "env", params: vec![hp("key", Type::I64)], result: Type::I64 },
    ]
}

pub fn host_imports_used(module: &ModuleAst) -> Vec<HostImportSpec> {
    linked_host_imports(&buffers::link(module))
}

fn linked_host_imports(module: &ModuleAst) -> Vec<HostImportSpec> {
    let mut called = HashSet::new();
    any_call(module, &mut |name| {
        called.insert(name);
        false
    });
    all_host_import_specs()
        .into_iter()
        .filter(|spec| called.contains(spec.name))
        .collect()
}

pub fn compile_wasm(module: &ModuleAst) -> Result<Vec<u8>> {
    compile_wasm_with_target(module, WasmTarget::Wasm32)
}

pub(crate) struct WasmMemoryLayout {
    pub heap_start: u32,
    pub initial_pages: u64,
}

pub(crate) fn wasm_memory_layout(module: &ModuleAst, target: WasmTarget) -> WasmMemoryLayout {
    let strings = collect_string_literals(&buffers::link(module));
    let mut next_string_offset = 16u32;
    for value in strings {
        next_string_offset = (next_string_offset + 3) & !3;
        next_string_offset += 4 + value.len() as u32 + 1;
    }
    let heap_start = if target.is_wasm64() {
        (next_string_offset + 7) & !7
    } else {
        (next_string_offset + 3) & !3
    };
    WasmMemoryLayout {
        heap_start,
        initial_pages: ((heap_start as u64 + 65535) / 65536).max(1),
    }
}

pub fn compile_wasm_with_target(module: &ModuleAst, target: WasmTarget) -> Result<Vec<u8>> {
    compile_wasm_impl(module, target, false)
}

pub(crate) fn compile_wasm_importing_runtime_with_target(
    module: &ModuleAst,
    target: WasmTarget,
) -> Result<Vec<u8>> {
    compile_wasm_impl(module, target, true)
}

fn compile_wasm_impl(module: &ModuleAst, target: WasmTarget, import_runtime_memory: bool) -> Result<Vec<u8>> {
    if !module.foreigns.is_empty() {
        return err("wasm backend does not yet support foreign function declarations; use the llvm backend");
    }
    let exported_functions = module.functions.len();
    let linked = buffers::link(module);
    let module = linked.as_ref();
    // Search is pure and requires no host capability. Emit a single copy per
    // module using the same pointer width and bounds checks as user code.
    // Keep these functions out of the export section and the public interface.
    let needs_find = module_uses_function(module, "str_find");
    let needs_byte = needs_find || module_uses_function(module, "str_find_byte");
    let needs_count = module_uses_function(module, "str_count_byte");
    let helpers = if needs_byte || needs_count {
        let mut runtime = parse(include_str!("runtime/wasm_search.heme"))?;
        typecheck(&runtime)?;
        runtime.functions.retain_mut(|f| match f.name.as_str() {
            "str_find" => needs_find,
            "str_find_byte" => needs_byte,
            "wasm_count_byte" => {
                // The public intrinsic name is reserved during type checking.
                f.name = "str_count_byte".into();
                needs_count
            }
            _ => unreachable!("unexpected private search helper"),
        });
        runtime.functions
    } else {
        Vec::new()
    };
    let functions = || module.functions.iter().chain(helpers.iter());
    let import_specs = linked_host_imports(module)
        .into_iter()
        .map(|spec| (
            spec.name,
            spec.params.iter().map(|param| param.typ.clone()).collect::<Vec<_>>(),
            spec.result,
        ))
        .collect::<Vec<_>>();
    let imported_functions = import_specs.len();
    let mut function_indices: HashMap<String, usize> = HashMap::new();
    for (index, (name, _, _)) in import_specs.iter().enumerate() {
        function_indices.insert(name.to_string(), index);
    }
    for (index, f) in functions().enumerate() {
        function_indices.insert(f.name.clone(), index + imported_functions);
    }
    let sigs = signatures(module);

    let strings = collect_string_literals(module);
    let mut string_offsets = HashMap::new();
    let mut string_data = Vec::new();
    let mut next_string_offset = 16u32;
    for value in strings {
        next_string_offset = (next_string_offset + 3) & !3;
        string_offsets.insert(value.clone(), next_string_offset);
        let len = value.len() as u32;
        string_data.push((next_string_offset, value.into_bytes()));
        next_string_offset += 4 + len + 1;
    }

    let mut type_entries: Vec<Vec<u8>> = Vec::new();
    let mut type_indices = Vec::new();
    let mut type_map: HashMap<(Vec<Type>, Type), usize> = HashMap::new();
    for (_, params, result) in &import_specs {
        let key = (params.clone(), result.clone());
        if !type_map.contains_key(&key) {
            let index = type_entries.len();
            type_map.insert(key.clone(), index);
            type_entries.push(wasm_type_entry_for(&key.0, key.1.clone(), target));
        }
    }
    for f in functions() {
        let key = (f.params.iter().map(|p| p.typ.clone()).collect::<Vec<_>>(), f.return_type.clone());
        if !type_map.contains_key(&key) {
            let index = type_entries.len();
            type_map.insert(key.clone(), index);
            type_entries.push(wasm_type_entry_for(&key.0, key.1.clone(), target));
        }
        type_indices.push(type_map[&key]);
    }

    let types_section = section(1, vec_bytes(&type_entries));
    let mut imports = import_specs.iter().map(|(name, params, result)| {
        let mut import = name_bytes("env");
        import.extend(name_bytes(name));
        import.push(0);
        import.extend(uleb(type_map[&(params.clone(), result.clone())] as u64));
        import
    }).collect::<Vec<_>>();
    if import_runtime_memory {
        let mut memory_import = name_bytes("runtime");
        memory_import.extend(name_bytes("memory"));
        memory_import.push(0x02);
        memory_import.push(target.memory_limits_flag());
        memory_import.extend(uleb(wasm_memory_layout(module, target).initial_pages));
        imports.push(memory_import);

        let mut heap_import = name_bytes("runtime");
        heap_import.extend(name_bytes("__heme_heap"));
        heap_import.push(0x03);
        heap_import.push(target.ptr_valtype());
        heap_import.push(0x01);
        imports.push(heap_import);
    }
    let import_section = if imports.is_empty() {
        None
    } else {
        Some(section(2, vec_bytes(&imports)))
    };
    let function_section = section(3, vec_bytes(&type_indices.iter().map(|i| uleb(*i as u64)).collect::<Vec<_>>()));
    let heap_start = if target.is_wasm64() {
        (next_string_offset + 7) & !7
    } else {
        (next_string_offset + 3) & !3
    };
    let initial_pages = ((heap_start as u64 + 65535) / 65536).max(1);
    let mut memory_limits = vec![target.memory_limits_flag()];
    memory_limits.extend(uleb(initial_pages));
    let memory_section = section(5, vec_bytes(&[memory_limits]));
    let mut heap_global = vec![target.ptr_valtype(), 0x01, if target.is_wasm64() { 0x42 } else { 0x41 }];
    heap_global.extend(sleb(heap_start as i64));
    heap_global.push(0x0b);
    let global_section = section(6, vec_bytes(&[heap_global]));
    let memory_and_global_sections = if import_runtime_memory {
        None
    } else {
        Some((memory_section, global_section))
    };
    let mut exports = module.functions.iter().take(exported_functions).enumerate().filter(|(_, f)| !generics::is_instance(&f.name)).map(|(index, f)| {
        let mut out = name_bytes(&f.name);
        out.push(0);
        out.extend(uleb((index + imported_functions) as u64));
        out
    }).collect::<Vec<_>>();
    if !import_runtime_memory {
        let mut memory_export = name_bytes("memory");
        memory_export.push(0x02);
        memory_export.extend(uleb(0));
        exports.push(memory_export);
    }
    let export_section = section(7, vec_bytes(&exports));
    let enums = enum_map(module);
    let scoped = scoped_functions(module, &HashSet::new(), true);
    let codes = functions().map(|f| {
        WasmFunctionCompiler::new(target, f, &sigs, &function_indices, &string_offsets, &enums)
            .finish(f, scoped.contains(&f.name))
    }).collect::<Vec<_>>();
    let code_section = section(10, vec_bytes(&codes));
    let data_entries = string_data.iter().map(|(offset, bytes)| {
        let mut out = uleb(0);
        out.push(if target.is_wasm64() { 0x42 } else { 0x41 });
        out.extend(sleb(*offset as i64));
        out.push(0x0b);
        let mut with_nul = (bytes.len() as u32).to_le_bytes().to_vec();
        with_nul.extend(bytes);
        with_nul.push(0);
        out.extend(uleb(with_nul.len() as u64));
        out.extend(with_nul);
        out
    }).collect::<Vec<_>>();
    let data_section = section(11, vec_bytes(&data_entries));

    let mut out = b"\x00asm\x01\x00\x00\x00".to_vec();
    out.extend(types_section);
    if let Some(import_section) = import_section {
        out.extend(import_section);
    }
    out.extend(function_section);
    if let Some((memory_section, global_section)) = memory_and_global_sections {
        out.extend(memory_section);
        out.extend(global_section);
    }
    out.extend(export_section);
    out.extend(code_section);
    out.extend(data_section);
    Ok(out)
}

pub fn compile_source_wasm(source: &str) -> Result<Vec<u8>> {
    compile_source_wasm_with_target(source, WasmTarget::Wasm32)
}

pub fn compile_source_wasm_with_target(source: &str, target: WasmTarget) -> Result<Vec<u8>> {
    let module = parse(source)?;
    typecheck(&module)?;
    compile_wasm_with_target(&module, target)
}

pub(crate) fn json_quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn canonical_expr(expr: &Expr) -> String {
    match expr {
        Expr::IntLit(v) => format!("[\"int\",{v}]"),
        Expr::I64Lit(v) => format!("[\"int64\",{v}]"),
        Expr::F32Lit(bits) => format!("[\"float32\",{}]", *bits as i32),
        Expr::F64Lit(bits) => format!("[\"float64\",{}]", *bits as i64),
        Expr::BoolLit(v) => format!("[\"bool\",{v}]"),
        Expr::StringLit(v) => format!("[\"string\",{}]", json_quote(v)),
        Expr::Var(n) => format!("[\"var\",{}]", json_quote(n)),
        Expr::Unary(op, e) => format!("[\"unary\",{},{}]", json_quote(op), canonical_expr(e)),
        Expr::Binary(op, l, r) => format!("[\"binary\",{},{},{}]", json_quote(op), canonical_expr(l), canonical_expr(r)),
        Expr::Call(n, args) => format!("[\"call\",{},[{}]]", json_quote(n), args.iter().map(canonical_expr).collect::<Vec<_>>().join(",")),
        Expr::If(c, t, e) => format!("[\"if\",{},{} ,{}]", canonical_expr(c), canonical_block(t), canonical_block(e)).replace(" ,", ","),
        Expr::ArrayLit(items) => format!("[\"array\",[{}]]", items.iter().map(canonical_expr).collect::<Vec<_>>().join(",")),
        Expr::Index(array, index) => format!("[\"index\",{},{}]", canonical_expr(array), canonical_expr(index)),
        Expr::TupleIndex(tuple, field) => format!("[\"tuple_index\",{},{}]", canonical_expr(tuple), field),
        Expr::RecordLit(fields) => {
            let mut normalized = fields.clone();
            normalized.sort_by(|a, b| a.0.cmp(&b.0));
            format!("[\"record\",[{}]]", normalized.iter().map(|(name, value)| format!("[{},{}]", json_quote(name), canonical_expr(value))).collect::<Vec<_>>().join(","))
        }
        Expr::Field(record, field) => format!("[\"field\",{},{}]", canonical_expr(record), json_quote(field)),
        Expr::EnumConstruct { enum_name, variant, payload } => format!(
            "[\"enum_construct\",{},{},{}]",
            json_quote(enum_name),
            json_quote(variant),
            payload.as_ref().map(|value| canonical_expr(value)).unwrap_or_else(|| "null".to_string())
        ),
        Expr::Match(scrutinee, arms) => format!(
            "[\"match\",{},[{}]]",
            canonical_expr(scrutinee),
            arms.iter().map(|arm| format!(
                "[{},{},{},{}]",
                json_quote(&arm.enum_name),
                json_quote(&arm.variant),
                arm.binding.as_ref().map(|name| json_quote(name)).unwrap_or_else(|| "null".to_string()),
                canonical_block(&arm.body)
            )).collect::<Vec<_>>().join(",")
        ),
        Expr::Borrow { target, mutable } => format!("[\"borrow\",{mutable},{}]", canonical_expr(target)),
        Expr::ParMap { var, start, end, body } => format!(
            "[\"par_map\",{},{},{},{}]",
            json_quote(var),
            canonical_expr(start),
            canonical_expr(end),
            canonical_block(body)
        ),
    }
}

pub fn canonical_stmt(stmt: &Stmt) -> String {
    match stmt {
        Stmt::Let { name, typ, expr, mutable, .. } => format!(
            "[\"let\",{},{},{},{}]",
            json_quote(name),
            typ.as_ref().map(|t| json_quote(&t.canonical_name())).unwrap_or("null".into()),
            mutable,
            canonical_expr(expr)
        ),
        Stmt::Assign { name, expr } => format!("[\"assign\",{},{}]", json_quote(name), canonical_expr(expr)),
        Stmt::Return(expr) => format!("[\"return\",{}]", canonical_expr(expr)),
        Stmt::ExprStmt(expr) => format!("[\"expr\",{}]", canonical_expr(expr)),
        Stmt::FinalExpr(expr) => format!("[\"final\",{}]", canonical_expr(expr)),
        Stmt::While { cond, body } => format!("[\"while\",{},{}]", canonical_expr(cond), canonical_block(body)),
        Stmt::IndexAssign { array, index, expr } => format!("[\"index_assign\",{},{},{}]", canonical_expr(array), canonical_expr(index), canonical_expr(expr)),
        Stmt::Break => "[\"break\"]".into(),
        Stmt::Continue => "[\"continue\"]".into(),
    }
}

pub fn canonical_block(block: &Block) -> String {
    format!("[{}]", block.iter().map(canonical_stmt).collect::<Vec<_>>().join(","))
}

pub fn canonical_function(f: &Function) -> String {
    let params = f.params.iter().map(|p| format!("[{},{}]", json_quote(&p.name), json_quote(&p.typ.canonical_name()))).collect::<Vec<_>>().join(",");
    let effects = f.effects.iter().map(|e| json_quote(e)).collect::<Vec<_>>().join(",");
    format!(
        "{{\"name\":{},\"params\":[{}],\"return_type\":{},\"effects\":[{}],\"body\":{}}}",
        json_quote(&f.name), params, json_quote(&f.return_type.canonical_name()), effects, canonical_block(&f.body)
    )
}

pub fn canonical_enum(declaration: &EnumDecl) -> String {
    let variants = declaration.variants.iter().map(|variant| {
        format!(
            "[{},{}]",
            json_quote(&variant.name),
            variant.payload.as_ref().map(|typ| json_quote(&typ.canonical_name())).unwrap_or_else(|| "null".to_string())
        )
    }).collect::<Vec<_>>().join(",");
    format!("{{\"name\":{},\"variants\":[{}]}}", json_quote(&declaration.name), variants)
}

pub fn canonical_foreign(foreign: &ForeignFunction) -> String {
    let params = foreign.params.iter().map(|p| format!("[{},{}]", json_quote(&p.name), json_quote(&p.typ.canonical_name()))).collect::<Vec<_>>().join(",");
    format!(
        "{{\"abi\":\"C\",\"name\":{},\"params\":[{}],\"return_type\":{},\"effects\":[\"ffi\"]}}",
        json_quote(&foreign.name),
        params,
        json_quote(&foreign.return_type.canonical_name())
    )
}

pub fn canonical_module(module: &ModuleAst) -> String {
    let mut exported = module
        .aliases
        .iter()
        .filter(|a| a.public)
        .collect::<Vec<_>>();
    exported.sort_by(|a, b| a.name.cmp(&b.name));
    let aliases = if exported.is_empty() {
        String::new()
    } else {
        let items = exported
            .iter()
            .map(|a| {
                format!(
                    "[{},{}]",
                    json_quote(&a.name),
                    json_quote(&a.typ.canonical_name())
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(",\"types\":[{items}]")
    };
    let foreigns = if module.foreigns.is_empty() {
        String::new()
    } else {
        format!(
            ",\"foreigns\":[{}]",
            module.foreigns.iter().map(canonical_foreign).collect::<Vec<_>>().join(",")
        )
    };
    format!(
        "{{\"enums\":[{}],\"functions\":[{}]{foreigns}{aliases}}}",
        module.enums.iter().map(canonical_enum).collect::<Vec<_>>().join(","),
        module.functions.iter().map(canonical_function).collect::<Vec<_>>().join(",")
    )
}
