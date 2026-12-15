use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::fmt;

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
    pub kind: String,
    pub value: String,
    pub pos: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "return", "if", "else", "while", "true", "false", "with", "break", "continue", "import", "tuple", "enum", "match", "par_map", "foreign",
];
const THREE_CHAR: &[&str] = &[">>>"];
const TWO_CHAR: &[&str] = &["==", "!=", "<=", ">=", "&&", "||", "->", "<<", ">>", "::", "=>", ".."];
const ONE_CHAR: &str = "(){}[],:;+-*/%<>=!&|^.";

pub fn lex(source: &str) -> Result<Vec<Token>> {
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
        let start = i;
        let start_line = line;
        let start_col = col;
        if c.is_ascii_alphabetic() || c == '_' {
            while i < bytes.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
                col += 1;
            }
            let value = source[start..i].to_string();
            let kind = if KEYWORDS.contains(&value.as_str()) { value.clone() } else { "ident".to_string() };
            tokens.push(Token { kind, value, pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        if c == '"' {
            i += 1;
            col += 1;
            let mut value = String::new();
            loop {
                if i >= bytes.len() {
                    return err(format!("lex error at {start_line}:{start_col}: unterminated string literal"));
                }
                let ch = bytes[i] as char;
                if ch == '"' {
                    i += 1;
                    col += 1;
                    break;
                }
                if ch == '\\' {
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
                    col += 1;
                    continue;
                }
                if bytes[i] == b'\n' {
                    return err(format!("lex error at {line}:{col}: newline in string literal"));
                }
                value.push(ch);
                i += 1;
                col += 1;
            }
            tokens.push(Token { kind: "string".to_string(), value, pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        if c.is_ascii_digit() {
            while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                i += 1;
                col += 1;
            }
            let digits_end = i;
            let mut kind = "int";
            if source[i..].starts_with("i64") {
                let after = i + 3;
                if after == bytes.len() || !(bytes[after] as char).is_ascii_alphanumeric() && bytes[after] != b'_' {
                    i = after;
                    col += 3;
                    kind = "int64";
                }
            }
            tokens.push(Token {
                kind: kind.to_string(),
                value: source[start..digits_end].to_string(),
                pos: start,
                end: i,
                line: start_line,
                col: start_col,
            });
            continue;
        }
        if let Some(&triple) = THREE_CHAR.iter().find(|op| bytes[i..].starts_with(op.as_bytes())) {
            i += 3;
            col += 3;
            tokens.push(Token { kind: triple.to_string(), value: triple.to_string(), pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        if i + 2 <= bytes.len() {
            let pair = &source[i..usize::min(i + 2, bytes.len())];
            if TWO_CHAR.contains(&pair) {
                i += 2;
                col += 2;
                tokens.push(Token { kind: pair.to_string(), value: pair.to_string(), pos: start, end: i, line: start_line, col: start_col });
                continue;
            }
        }
        if ONE_CHAR.contains(c) {
            i += 1;
            col += 1;
            tokens.push(Token { kind: c.to_string(), value: c.to_string(), pos: start, end: i, line: start_line, col: start_col });
            continue;
        }
        return err(format!("lex error at {start_line}:{start_col}: unexpected character {c:?}"));
    }
    tokens.push(Token { kind: "eof".to_string(), value: String::new(), pos: source.len(), end: source.len(), line, col });
    Ok(tokens)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    I32,
    I64,
    Bool,
    Str,
    Ptr,
    Array(Box<Type>, usize),
    Slice(Box<Type>),
    MutSlice(Box<Type>),
    Tuple(Vec<Type>),
    Record(Vec<(String, Type)>),
    Enum(String),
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
            Type::Bool => "bool",
            Type::Str => "str",
            Type::Ptr => "ptr",
            Type::Array(_, _) => "array",
            Type::Slice(_) => "slice",
            Type::MutSlice(_) => "mutable slice",
            Type::Tuple(_) => "tuple",
            Type::Record(_) => "record",
            Type::Enum(_) => "enum",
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
        Type::I64 => 8,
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
pub struct ModuleAst {
    pub functions: Vec<Function>,
    pub enums: Vec<EnumDecl>,
    pub foreigns: Vec<ForeignFunction>,
    pub imports: Vec<String>,
}

pub struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    index: usize,
}

impl<'a> Parser<'a> {
    pub fn new(source: &'a str) -> Result<Self> {
        Ok(Self { source, tokens: lex(source)?, index: 0 })
    }

    fn peek(&self, offset: usize) -> &Token {
        &self.tokens[usize::min(self.index + offset, self.tokens.len() - 1)]
    }

    fn at(&self, kind: &str) -> bool {
        self.peek(0).kind == kind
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

    pub fn parse_module(&mut self) -> Result<ModuleAst> {
        let mut imports = Vec::new();
        while self.accept("import") {
            let path = self.take(Some("string"))?.value;
            self.take(Some(";"))?;
            imports.push(path);
        }
        let mut functions = Vec::new();
        let mut enums = Vec::new();
        let mut foreigns = Vec::new();
        while !self.at("eof") {
            if self.at("enum") {
                enums.push(self.parse_enum()?);
            } else if self.at("foreign") {
                foreigns.push(self.parse_foreign_function()?);
            } else {
                functions.push(self.parse_function()?);
            }
        }
        Ok(ModuleAst { functions, enums, foreigns, imports })
    }

    fn parse_enum(&mut self) -> Result<EnumDecl> {
        let start_tok = self.take(Some("enum"))?;
        let name = self.take(Some("ident"))?.value;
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
        Ok(EnumDecl { name, variants, start: start_tok.pos, end })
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
        let mut effects = Vec::new();
        if self.accept("with") {
            loop {
                effects.push(self.take(Some("ident"))?.value);
                if !self.accept(",") { break; }
            }
        }
        effects.sort();
        effects.dedup();
        let body = self.parse_block()?;
        let end = self.tokens[self.index - 1].end;
        let _ = self.source;
        Ok(Function { name, params, return_type, effects, body, start: start_tok.pos, end })
    }

    fn parse_type(&mut self) -> Result<Type> {
        if self.accept("&") {
            let mutable = self.accept("mut");
            let elem = self.parse_type()?;
            return Ok(Type::Borrow { elem: Box::new(elem), mutable });
        }
        if self.accept("{") {
            let mut fields = Vec::new();
            if !self.at("}") {
                loop {
                    let name = self.take(Some("ident"))?.value;
                    self.take(Some(":"))?;
                    let typ = self.parse_type()?;
                    fields.push((name, typ));
                    if !self.accept(",") { break; }
                }
            }
            self.take(Some("}"))?;
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            return Ok(Type::Record(fields));
        }
        if self.accept("(") {
            let mut items = vec![self.parse_type()?];
            while self.accept(",") {
                items.push(self.parse_type()?);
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
            let elem = self.parse_type()?;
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
        Type::parse(&tok.value, tok.line, tok.col)
    }

    fn parse_block(&mut self) -> Result<Block> {
        self.take(Some("{"))?;
        let mut statements = Vec::new();
        while !self.at("}") {
            if self.at("eof") {
                return err("parse error: unterminated block");
            }
            statements.push(self.parse_statement()?);
        }
        self.take(Some("}"))?;
        Ok(statements)
    }

    fn parse_statement(&mut self) -> Result<Stmt> {
        if self.at("let") {
            return self.parse_let();
        }
        if self.at("return") {
            self.take(None)?;
            let expr = self.parse_expr()?;
            self.take(Some(";"))?;
            return Ok(Stmt::Return(expr));
        }
        if self.at("while") {
            self.take(None)?;
            let cond = self.parse_expr()?;
            let body = self.parse_block()?;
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
        if self.at("ident") && self.peek(1).kind == "=" {
            let name = self.take(Some("ident"))?.value;
            self.take(Some("="))?;
            let expr = self.parse_expr()?;
            self.take(Some(";"))?;
            return Ok(Stmt::Assign { name, expr });
        }
        let expr = self.parse_expr()?;
        if self.accept("=") {
            let value = self.parse_expr()?;
            self.take(Some(";"))?;
            if let Expr::Index(array, index) = expr {
                return Ok(Stmt::IndexAssign { array: *array, index: *index, expr: value });
            }
            return err("parse error: assignment target must be a variable or array index");
        }
        if self.accept(";") {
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
        let name = self.take(Some("ident"))?.value;
        let typ = if self.accept(":") { Some(self.parse_type()?) } else { None };
        self.take(Some("="))?;
        let expr = self.parse_expr()?;
        self.take(Some(";"))?;
        Ok(Stmt::Let { name, typ, expr, mutable })
    }

    fn parse_expr(&mut self) -> Result<Expr> { self.parse_or() }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_and()?;
        while self.accept("||") {
            expr = Expr::Binary("||".into(), Box::new(expr), Box::new(self.parse_and()?));
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_bit_or()?;
        while self.accept("&&") {
            expr = Expr::Binary("&&".into(), Box::new(expr), Box::new(self.parse_bit_or()?));
        }
        Ok(expr)
    }

    fn parse_bit_or(&mut self) -> Result<Expr> {
        let mut expr = self.parse_bit_xor()?;
        while self.accept("|") {
            expr = Expr::Binary("|".into(), Box::new(expr), Box::new(self.parse_bit_xor()?));
        }
        Ok(expr)
    }

    fn parse_bit_xor(&mut self) -> Result<Expr> {
        let mut expr = self.parse_bit_and()?;
        while self.accept("^") {
            expr = Expr::Binary("^".into(), Box::new(expr), Box::new(self.parse_bit_and()?));
        }
        Ok(expr)
    }

    fn parse_bit_and(&mut self) -> Result<Expr> {
        let mut expr = self.parse_equality()?;
        while self.accept("&") {
            expr = Expr::Binary("&".into(), Box::new(expr), Box::new(self.parse_equality()?));
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut expr = self.parse_comparison()?;
        while self.at("==") || self.at("!=") {
            let op = self.take(None)?.kind;
            expr = Expr::Binary(op, Box::new(expr), Box::new(self.parse_comparison()?));
        }
        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let mut expr = self.parse_shift()?;
        while self.at("<") || self.at("<=") || self.at(">") || self.at(">=") {
            let op = self.take(None)?.kind;
            expr = Expr::Binary(op, Box::new(expr), Box::new(self.parse_shift()?));
        }
        Ok(expr)
    }

    fn parse_shift(&mut self) -> Result<Expr> {
        let mut expr = self.parse_additive()?;
        while self.at("<<") || self.at(">>") || self.at(">>>") {
            let op = self.take(None)?.kind;
            expr = Expr::Binary(op, Box::new(expr), Box::new(self.parse_additive()?));
        }
        Ok(expr)
    }

    fn parse_additive(&mut self) -> Result<Expr> {
        let mut expr = self.parse_multiplicative()?;
        while self.at("+") || self.at("-") {
            let op = self.take(None)?.kind;
            expr = Expr::Binary(op, Box::new(expr), Box::new(self.parse_multiplicative()?));
        }
        Ok(expr)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        while self.at("*") || self.at("/") || self.at("%") {
            let op = self.take(None)?.kind;
            expr = Expr::Binary(op, Box::new(expr), Box::new(self.parse_unary()?));
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.accept("&") {
            let mutable = self.accept("mut");
            return Ok(Expr::Borrow { target: Box::new(self.parse_unary()?), mutable });
        }
        if self.at("-") || self.at("!") {
            let op = self.take(None)?.kind;
            return Ok(Expr::Unary(op, Box::new(self.parse_unary()?)));
        }
        self.parse_call()
    }

    fn parse_call(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.at("(") {
                let name = match expr {
                    Expr::Var(name) => name,
                    _ => return err("parse error: only direct function calls are supported in the bootstrap compiler"),
                };
                self.take(Some("("))?;
                let mut args = Vec::new();
                if !self.at(")") {
                    loop {
                        args.push(self.parse_expr()?);
                        if !self.accept(",") { break; }
                    }
                }
                self.take(Some(")"))?;
                expr = Expr::Call(name, args);
            } else if self.accept(".") {
                if self.at("int") {
                    let tok = self.take(Some("int"))?;
                    let index = tok.value.parse::<usize>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid tuple field index", tok.line, tok.col)))?;
                    expr = Expr::TupleIndex(Box::new(expr), index);
                } else {
                    let field = self.take(Some("ident"))?.value;
                    expr = Expr::Field(Box::new(expr), field);
                }
            } else if self.accept("[") {
                let index = self.parse_expr()?;
                self.take(Some("]"))?;
                expr = Expr::Index(Box::new(expr), Box::new(index));
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        let tok = self.peek(0).clone();
        if self.accept("int") {
            let value = tok.value.parse::<i32>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid i32 literal", tok.line, tok.col)))?;
            return Ok(Expr::IntLit(value));
        }
        if self.accept("int64") {
            let value = tok.value.parse::<i64>().map_err(|_| CompileError(format!("parse error at {}:{}: invalid i64 literal", tok.line, tok.col)))?;
            return Ok(Expr::I64Lit(value));
        }
        if self.accept("string") { return Ok(Expr::StringLit(tok.value)); }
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
            let var = self.take(Some("ident"))?.value;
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
        if self.accept("match") {
            let scrutinee = self.parse_expr()?;
            self.take(Some("{"))?;
            let mut arms = Vec::new();
            while !self.at("}") {
                let enum_name = self.take(Some("ident"))?.value;
                self.take(Some("::"))?;
                let variant = self.take(Some("ident"))?.value;
                let binding = if self.accept("(") {
                    let name = self.take(Some("ident"))?.value;
                    self.take(Some(")"))?;
                    Some(name)
                } else {
                    None
                };
                self.take(Some("=>"))?;
                let body = self.parse_block()?;
                arms.push(MatchArm { enum_name, variant, binding, body });
                self.accept(",");
            }
            self.take(Some("}"))?;
            return Ok(Expr::Match(Box::new(scrutinee), arms));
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
        if self.accept("ident") { return Ok(Expr::Var(tok.value)); }
        if self.accept("(") {
            let expr = self.parse_expr()?;
            self.take(Some(")"))?;
            return Ok(expr);
        }
        if self.accept("if") {
            let cond = self.parse_expr()?;
            let then_block = self.parse_block()?;
            self.take(Some("else"))?;
            let else_block = self.parse_block()?;
            return Ok(Expr::If(Box::new(cond), then_block, else_block));
        }
        err(format!("parse error at {}:{}: expected expression, got {:?}", tok.line, tok.col, tok.value))
    }
}

pub fn parse(source: &str) -> Result<ModuleAst> {
    Parser::new(source)?.parse_module()
}

pub fn load_module(path: &Path) -> Result<ModuleAst> {
    let mut visiting = HashSet::new();
    let mut loaded = HashSet::new();
    let mut functions = Vec::new();
    let mut enums = Vec::new();
    let mut foreigns = Vec::new();
    load_module_into(path, &mut visiting, &mut loaded, &mut functions, &mut enums, &mut foreigns)?;
    Ok(ModuleAst { functions, enums, foreigns, imports: Vec::new() })
}

fn load_module_into(
    path: &Path,
    visiting: &mut HashSet<PathBuf>,
    loaded: &mut HashSet<PathBuf>,
    functions: &mut Vec<Function>,
    enums: &mut Vec<EnumDecl>,
    foreigns: &mut Vec<ForeignFunction>,
) -> Result<()> {
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if loaded.contains(&key) {
        return Ok(());
    }
    if !visiting.insert(key.clone()) {
        return err(format!("circular import involving {}", key.display()));
    }
    let source = fs::read_to_string(path)
        .map_err(|e| CompileError(format!("failed to read {}: {e}", path.display())))?;
    let module = parse(&source)?;
    let base = key.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    for import in &module.imports {
        let mut import_path = base.join(import);
        if import_path.extension().is_none() {
            import_path.set_extension("heme");
        }
        load_module_into(&import_path, visiting, loaded, functions, enums, foreigns)?;
    }
    visiting.remove(&key);
    loaded.insert(key);
    functions.extend(module.functions);
    enums.extend(module.enums);
    foreigns.extend(module.foreigns);
    Ok(())
}

#[derive(Clone)]
pub struct Signature {
    pub params: Vec<Type>,
    pub result: Type,
    pub effects: Vec<String>,
}

fn types_compatible(expected: &Type, actual: &Type) -> bool {
    if expected == actual { return true; }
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
    if matches!(expected, Type::I32 | Type::I64 | Type::Bool | Type::Unit | Type::Str) {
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
            validate_type(elem, enums, false)?;
        }
        Type::Tuple(items) => {
            for item in items { validate_type(item, enums, false)?; }
        }
        Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => validate_type(elem, enums, false)?,
        Type::Record(fields) => {
            for (_, item) in fields { validate_type(item, enums, false)?; }
        }
        Type::Enum(name) if !enums.contains_key(name) => {
            return err(format!("type error: unknown enum type {name}"));
        }
        _ => {}
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

pub fn is_intrinsic_function_name(name: &str) -> bool {
    matches!(name, "array" | "len" | "concat" | "substring" | "byte_string" | "bytepack" | "str_find_byte" | "str_find" | "tuple" | "i32" | "i64" | "sys_is_err" | "sys_errno")
        || all_host_import_specs().iter().any(|spec| spec.name == name)
}

pub fn insert_host_import_signatures(functions: &mut HashMap<String, Signature>) {
    for spec in all_host_import_specs() {
        functions.insert(spec.name.to_string(), Signature {
            params: spec.params.iter().map(|param| param.typ.clone()).collect(),
            result: spec.result,
            effects: vec![spec.effect.to_string()],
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
}

impl<'a> TypeChecker<'a> {
    pub fn new(module: &'a ModuleAst) -> Result<Self> {
        let mut functions = HashMap::new();
        insert_host_import_signatures(&mut functions);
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
                if !matches!(param.typ, Type::I32 | Type::I64 | Type::Ptr | Type::Str) {
                    return err(format!(
                        "type error in foreign {}: C ABI parameter {} has unsupported type {}; supported parameter types are i32, i64, ptr, and str",
                        foreign.name,
                        param.name,
                        param.typ.canonical_name()
                    ));
                }
            }
            validate_type(&foreign.return_type, &enums, false)?;
            if !matches!(foreign.return_type, Type::I32 | Type::I64 | Type::Ptr | Type::Unit) {
                return err(format!(
                    "type error in foreign {}: unsupported C ABI return type {}; supported return types are i32, i64, ptr, and unit",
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
        for f in &module.functions {
            for effect in &f.effects {
                if !matches!(effect.as_str(), "args" | "clock" | "console" | "env" | "entropy" | "ffi" | "fs" | "memory" | "pipe" | "process") {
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
                return err("type error: duplicate function name");
            }
        }
        Ok(Self { module, functions, enums })
    }

    pub fn check(&self) -> Result<()> {
        for f in &self.module.functions {
            self.check_function(f)?;
        }
        Ok(())
    }

    fn check_function(&self, f: &Function) -> Result<()> {
        let mut env = vec![HashMap::new()];
        let mut borrows = vec![Vec::new()];
        for p in &f.params {
            if env.last_mut().unwrap().insert(p.name.clone(), (p.typ.clone(), false)).is_some() {
                return err(format!("type error in {}: duplicate parameter {}", f.name, p.name));
            }
        }
        let body_type = self.check_block(&f.body, &mut env, &mut borrows, f)?;
        if body_type != Type::Never && !types_compatible(&f.return_type, &body_type) {
            return err(format!(
                "type error in {}: body returns {}, declared return type is {}",
                f.name, body_type.as_str(), f.return_type.as_str()
            ));
        }
        Ok(())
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
        env.push(HashMap::new());
        borrows.push(Vec::new());
        let mut result = Type::Unit;
        for stmt in block {
            match stmt {
                Stmt::Let { name, typ, expr, mutable, .. } => {
                    if let Some(annotation) = typ {
                        validate_type(annotation, &self.enums, true)?;
                    }
                    borrows.push(Vec::new());
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    let temp_borrows = borrows.pop().unwrap();
                    let expr_type = expr_type_res?;
                    let resolved = typ.clone().unwrap_or_else(|| expr_type.clone());
                    if !types_compatible(&resolved, &expr_type) {
                        return err(format!("type error in {}: let {name} is {}, initializer is {}",
                            f.name, resolved.as_str(), expr_type.as_str()));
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
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    let expr_type = expr_type_res?;
                    let place = BorrowPlace { root: name.clone(), scope_depth: depth, path: Vec::new() };
                    self.check_can_mutate(&place, borrows, f)?;
                    if !types_compatible(&typ, &expr_type) {
                        return err(format!("type error in {}: assignment to {name} expects {}, got {}",
                            f.name, typ.as_str(), expr_type.as_str()));
                    }
                    result = Type::Unit;
                }
                Stmt::Return(expr) => {
                    borrows.push(Vec::new());
                    let expr_type_res = self.check_expr(expr, env, borrows, f);
                    borrows.pop();
                    let expr_type = expr_type_res?;
                    if expr_type != Type::Never && !types_compatible(&f.return_type, &expr_type) {
                        return err(format!("type error in {}: return expects {}, got {}",
                            f.name, f.return_type.as_str(), expr_type.as_str()));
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
                                    return err(format!("type error in {}: index assignment target must be mutable array memory, got {}", f.name, array_type.canonical_name()));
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
                        let value_type_res = self.check_expr(expr, env, borrows, f);
                        borrows.pop();
                        let value_type = value_type_res?;
                        if !types_compatible(&element_type, &value_type) {
                            return err(format!("type error in {}: array element assignment expects {}, got {}", f.name, element_type.as_str(), value_type.as_str()));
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
        if check_read && matches!(expr, Expr::Var(_) | Expr::Field(_, _) | Expr::TupleIndex(_, _) | Expr::Index(_, _)) {
            if let Some(place) = self.extract_place(expr, env) {
                self.check_can_read(&place, borrows, f)?;
            }
        }
        match expr {
            Expr::IntLit(_) => Ok(Type::I32),
            Expr::I64Lit(_) => Ok(Type::I64),
            Expr::BoolLit(_) => Ok(Type::Bool),
            Expr::StringLit(_) => Ok(Type::Str),
            Expr::Var(name) => {
                if let Some((typ, _)) = self.lookup(env, name) {
                    Ok(typ)
                } else {
                    err(format!("type error in {}: unknown variable {name}", f.name))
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
                        if lp == rp && matches!(lp, Type::I32 | Type::I64) { Ok(lp.clone()) } else {
                            err(format!("type error in {}: arithmetic requires matching i32 or i64 operands, got {} and {}", f.name, lt.as_str(), rt.as_str()))
                        }
                    }
                    "<" | "<=" | ">" | ">=" => {
                        if lp == rp && matches!(lp, Type::I32 | Type::I64) { Ok(Type::Bool) } else {
                            err(format!("type error in {}: comparison requires matching i32 or i64 operands, got {} and {}", f.name, lt.as_str(), rt.as_str()))
                        }
                    }
                    "==" | "!=" => {
                        if lp != rp {
                            err(format!("type error in {}: equality operands differ: {} and {}", f.name, lt.as_str(), rt.as_str()))
                        } else if matches!(lp, Type::I32 | Type::I64 | Type::Bool | Type::Str) {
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
                let call_result = self.check_call(name, args, env, borrows, f);
                borrows.pop();
                call_result
            }
            Expr::ArrayLit(items) => {
                if items.is_empty() {
                    return err(format!("type error in {}: empty array literals cannot infer an element type", f.name));
                }
                let element_type = self.check_expr(&items[0], env, borrows, f)?;
                if matches!(element_type, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot be stored in an array", f.name));
                }
                for item in &items[1..] {
                    let item_type = self.check_expr(item, env, borrows, f)?;
                    if item_type != element_type {
                        return err(format!("type error in {}: array elements have types {} and {}", f.name, element_type.as_str(), item_type.as_str()));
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
                let Some(declaration) = self.enums.get(enum_name) else {
                    return err(format!("type error in {}: unknown enum type {enum_name}", f.name));
                };
                let Some(declared) = declaration.variants.iter().find(|item| item.name == *variant) else {
                    return err(format!("type error in {}: enum {enum_name} has no variant {variant}", f.name));
                };
                match (&declared.payload, payload) {
                    (Some(expected), Some(actual)) => {
                        let actual_type = self.check_expr(actual, env, borrows, f)?;
                        if matches!(actual_type, Type::Borrow { .. }) {
                            return err(format!("type error in {}: second-class borrow cannot be stored in enum variant {enum_name}::{variant}", f.name));
                        }
                        if !types_compatible(expected, &actual_type) {
                            return err(format!("type error in {}: variant {enum_name}::{variant} expects {}, got {}", f.name, expected.as_str(), actual_type.as_str()));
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
                    let type_name = scrutinee_type.canonical_name();
                    let Type::Enum(enum_name) = peel_borrow(&scrutinee_type).clone() else {
                        return err(format!("type error in {}: match requires an enum, got {}", f.name, type_name));
                    };
                    let declaration = self.enums.get(&enum_name).expect("validated enum type").clone();
                    let mut seen = HashSet::new();
                    let mut result: Option<Type> = None;
                    for arm in arms {
                        if arm.enum_name != enum_name {
                            return err(format!("type error in {}: match arm {}::{} does not match scrutinee enum {}", f.name, arm.enum_name, arm.variant, enum_name));
                        }
                        if !seen.insert(arm.variant.clone()) {
                            return err(format!("type error in {}: duplicate match arm {}", f.name, arm.variant));
                        }
                        let Some(variant) = declaration.variants.iter().find(|item| item.name == arm.variant) else {
                            return err(format!("type error in {}: enum {} has no variant {}", f.name, enum_name, arm.variant));
                        };
                        match (&variant.payload, &arm.binding) {
                            (Some(_), None) => {
                                return err(format!("type error in {}: match arm {}::{} must bind its payload", f.name, enum_name, arm.variant));
                            }
                            (None, Some(_)) => {
                                return err(format!("type error in {}: match arm {}::{} has no payload to bind", f.name, enum_name, arm.variant));
                            }
                            _ => {}
                        }
                        env.push(HashMap::new());
                        if let (Some(payload), Some(binding)) = (&variant.payload, &arm.binding) {
                            env.last_mut().unwrap().insert(binding.clone(), (payload.clone(), false));
                        }
                        let arm_type = self.check_block(&arm.body, env, borrows, f);
                        env.pop();
                        let arm_type = arm_type?;
                        if matches!(arm_type, Type::Borrow { .. }) {
                            return err(format!("type error in {}: second-class borrow cannot escape a match arm", f.name));
                        }
                        if arm_type != Type::Never {
                            if let Some(existing) = &result {
                                if *existing != arm_type {
                                    return err(format!("type error in {}: match arms return {} and {}", f.name, existing.as_str(), arm_type.as_str()));
                                }
                            } else {
                                result = Some(arm_type);
                            }
                        }
                    }
                    if seen.len() != declaration.variants.len() {
                        let missing = declaration.variants.iter()
                            .filter(|variant| !seen.contains(&variant.name))
                            .map(|variant| variant.name.clone())
                            .collect::<Vec<_>>()
                            .join(", ");
                        return err(format!("type error in {}: non-exhaustive match on {}; missing {}", f.name, enum_name, missing));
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
                let tt = self.check_block(then_block, env, borrows, f)?;
                let et = self.check_block(else_block, env, borrows, f)?;
                if matches!(tt, Type::Borrow { .. }) || matches!(et, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot escape an if expression", f.name));
                }
                if tt == et { Ok(tt) }
                else if tt == Type::Never { Ok(et) }
                else if et == Type::Never { Ok(tt) }
                else {
                    err(format!("type error in {}: if branches return {} and {}", f.name, tt.as_str(), et.as_str()))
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
                            let place = BorrowPlace {
                                root: cap_name.clone(),
                                scope_depth: depth,
                                path: Vec::new(),
                            };
                            self.check_can_shared_borrow(&place, borrows, f)?;
                            let frozen = freeze_type_for_par(&orig_type, &self.enums, &f.name, cap_name)?;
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
        if name == "tuple" {
            if args.len() < 2 {
                return err(format!("type error in {}: tuple expects at least two elements", f.name));
            }
            let mut items = Vec::new();
            for arg in args {
                let item = self.check_expr(arg, env, borrows, f)?;
                if matches!(item, Type::Borrow { .. }) {
                    return err(format!("type error in {}: second-class borrow cannot be stored in a tuple", f.name));
                }
                items.push(item);
            }
            return Ok(Type::Tuple(items));
        }
        if name == "i64" || name == "i32" {
            if args.len() != 1 {
                return err(format!("type error in {}: {name} expects exactly one integer argument", f.name));
            }
            let actual = self.check_expr(&args[0], env, borrows, f)?;
            let expected = if name == "i64" { Type::I32 } else { Type::I64 };
            if *peel_borrow(&actual) != expected {
                return err(format!("type error in {}: {name} conversion expects {}, got {}", f.name, expected.as_str(), actual.as_str()));
            }
            return Ok(if name == "i64" { Type::I64 } else { Type::I32 });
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
        let Some(sig) = self.functions.get(name) else {
            return err(format!("type error in {}: unknown function {name}", f.name));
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
        for (index, (arg, expected)) in args.iter().zip(sig.params.iter()).enumerate() {
            let actual = self.check_expr(arg, env, borrows, f)?;
            if !types_compatible(expected, &actual) {
                return err(format!("type error in {}: argument {} to {name} expects {}, got {}",
                    f.name, index + 1, expected.canonical_name(), actual.canonical_name()));
            }
            if !matches!(arg, Expr::Borrow { .. }) {
                match expected {
                    Type::Borrow { mutable, .. } => {
                        if let Some(place) = self.extract_place(arg, env) {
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
        Ok(sig.result.clone())
    }
}

fn validate_loop_control_block(block: &Block, loop_depth: usize, function_name: &str) -> Result<()> {
    fn exprs(expr: &Expr, loop_depth: usize, function_name: &str) -> Result<()> {
        if let Expr::If(_, then_block, else_block) = expr {
            validate_loop_control_block(then_block, loop_depth, function_name)?;
            validate_loop_control_block(else_block, loop_depth, function_name)?;
        }
        if let Expr::Match(_, arms) = expr {
            for arm in arms {
                validate_loop_control_block(&arm.body, loop_depth, function_name)?;
            }
        }
        match expr {
            Expr::Unary(_, inner) => exprs(inner, loop_depth, function_name),
            Expr::Borrow { target, .. } => exprs(target, loop_depth, function_name),
            Expr::Binary(_, left, right) => {
                exprs(left, loop_depth, function_name)?;
                exprs(right, loop_depth, function_name)
            }
            Expr::Call(_, args) => {
                for arg in args { exprs(arg, loop_depth, function_name)?; }
                Ok(())
            }
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => exprs(tuple, loop_depth, function_name),
            Expr::RecordLit(fields) => {
                for (_, value) in fields { exprs(value, loop_depth, function_name)?; }
                Ok(())
            }
            Expr::EnumConstruct { payload, .. } => {
                if let Some(payload) = payload { exprs(payload, loop_depth, function_name)?; }
                Ok(())
            }
            Expr::Match(scrutinee, _) => exprs(scrutinee, loop_depth, function_name),
            Expr::ParMap { start, end, body, .. } => {
                exprs(start, loop_depth, function_name)?;
                exprs(end, loop_depth, function_name)?;
                validate_loop_control_block(body, 0, function_name)
            }
            _ => Ok(()),
        }
    }

    for stmt in block {
        match stmt {
            Stmt::Break | Stmt::Continue if loop_depth == 0 => {
                return err(format!("type error in {function_name}: break/continue outside a loop"));
            }
            Stmt::While { cond, body } => {
                exprs(cond, loop_depth, function_name)?;
                validate_loop_control_block(body, loop_depth + 1, function_name)?;
            }
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => exprs(expr, loop_depth, function_name)?,
            Stmt::IndexAssign { array, index, expr } => {
                exprs(array, loop_depth, function_name)?;
                exprs(index, loop_depth, function_name)?;
                exprs(expr, loop_depth, function_name)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_no_return_in_par_block(block: &Block, function_name: &str) -> Result<()> {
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
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) | Expr::Var(_) => {}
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
        Type::I32 | Type::I64 | Type::Bool | Type::Str | Type::Ptr | Type::Unit | Type::Never => true,
        Type::Array(elem, _) | Type::Slice(elem) | Type::MutSlice(elem) => {
            matches!(**elem, Type::I32 | Type::I64 | Type::Bool)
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
        if name != "main"
            && !memoized.contains(name)
            && matches!(function.return_type, Type::I32 | Type::I64 | Type::Bool | Type::Unit)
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
                if !matches!(
                    callee.as_str(),
                    "i32" | "i64" | "len" | "arg_count" | "clock_monotonic_ns" | "print"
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
        Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) | Expr::StringLit(_) => {}
    }
}

fn type_contains_mutable_memory(
    typ: &Type,
    enums: &HashMap<String, EnumDecl>,
    visited_enums: &mut HashSet<String>,
) -> bool {
    match typ {
        Type::MutSlice(_) | Type::Array(_, _) | Type::Borrow { mutable: true, .. } => true,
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
        Type::I32 | Type::I64 | Type::Bool | Type::Str | Type::Ptr | Type::Unit | Type::Never => false,
    }
}

fn freeze_type_for_par(
    typ: &Type,
    enums: &HashMap<String, EnumDecl>,
    fn_name: &str,
    cap_name: &str,
) -> Result<Type> {
    match typ {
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
        Type::I32 | Type::I64 | Type::Bool | Type::Str | Type::Ptr | Type::Unit | Type::Never => Ok(typ.clone()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ConstValue {
    I32(i32),
    I64(i64),
    Bool(bool),
    Unit,
}

struct ConstEvaluator {
    functions: HashMap<String, Function>,
    memo: HashMap<(String, Vec<ConstValue>), ConstValue>,
    active: HashSet<(String, Vec<ConstValue>)>,
    fuel: usize,
}

impl ConstEvaluator {
    fn new(module: &ModuleAst) -> Self {
        Self {
            functions: module.functions.iter().map(|f| (f.name.clone(), f.clone())).collect(),
            memo: HashMap::new(),
            active: HashSet::new(),
            fuel: 1_000_000,
        }
    }

    fn burn(&mut self) -> std::result::Result<(), ()> {
        if self.fuel == 0 { return Err(()); }
        self.fuel -= 1;
        Ok(())
    }

    fn eval_block(&mut self, block: &Block, env: &mut HashMap<String, ConstValue>) -> std::result::Result<ConstValue, ()> {
        let mut result = ConstValue::Unit;
        for stmt in block {
            match stmt {
                Stmt::Let { name, expr, .. } => {
                    let value = self.eval_expr(expr, env)?;
                    env.insert(name.clone(), value);
                    result = ConstValue::Unit;
                }
                Stmt::ExprStmt(expr) => {
                    self.eval_expr(expr, env)?;
                    result = ConstValue::Unit;
                }
                Stmt::FinalExpr(expr) => result = self.eval_expr(expr, env)?,
                Stmt::Return(expr) => return self.eval_expr(expr, env),
                _ => return Err(()),
            }
        }
        Ok(result)
    }

    fn eval_expr(&mut self, expr: &Expr, env: &mut HashMap<String, ConstValue>) -> std::result::Result<ConstValue, ()> {
        self.burn()?;
        match expr {
            Expr::IntLit(value) => Ok(ConstValue::I32(*value)),
            Expr::I64Lit(value) => Ok(ConstValue::I64(*value)),
            Expr::BoolLit(value) => Ok(ConstValue::Bool(*value)),
            Expr::Var(name) => env.get(name).cloned().ok_or(()),
            Expr::Unary(op, inner) => {
                let value = self.eval_expr(inner, env)?;
                match (op.as_str(), value) {
                    ("-", ConstValue::I32(x)) => Ok(ConstValue::I32(x.wrapping_neg())),
                    ("-", ConstValue::I64(x)) => Ok(ConstValue::I64(x.wrapping_neg())),
                    ("!", ConstValue::Bool(x)) => Ok(ConstValue::Bool(!x)),
                    _ => Err(()),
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
                        _ => Err(()),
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
                        _ => Err(()),
                    },
                    (ConstValue::Bool(x), ConstValue::Bool(y)) => match op.as_str() {
                        "==" => Ok(ConstValue::Bool(x == y)),
                        "!=" => Ok(ConstValue::Bool(x != y)),
                        _ => Err(()),
                    },
                    _ => Err(()),
                }
            }
            Expr::If(cond, then_block, else_block) => {
                match self.eval_expr(cond, env)? {
                    ConstValue::Bool(true) => self.eval_block(then_block, env),
                    ConstValue::Bool(false) => self.eval_block(else_block, env),
                    _ => Err(()),
                }
            }
            Expr::Call(name, args) => {
                if is_intrinsic_function_name(name) {
                    return Err(());
                }
                let mut values = Vec::new();
                for arg in args { values.push(self.eval_expr(arg, env)?); }
                self.eval_function(name, values)
            }
            _ => Err(()),
        }
    }

    fn eval_function(&mut self, name: &str, args: Vec<ConstValue>) -> std::result::Result<ConstValue, ()> {
        let key = (name.to_string(), args.clone());
        if let Some(value) = self.memo.get(&key) { return Ok(value.clone()); }
        if !self.active.insert(key.clone()) { return Err(()); }
        let function = self.functions.get(name).cloned().ok_or(())?;
        if !function.effects.is_empty() || function.params.len() != args.len() {
            self.active.remove(&key);
            return Err(());
        }
        let mut env = HashMap::new();
        for (param, value) in function.params.iter().zip(args.iter()) {
            let scalar = matches!(param.typ, Type::I32 | Type::I64 | Type::Bool);
            if !scalar { self.active.remove(&key); return Err(()); }
            env.insert(param.name.clone(), value.clone());
        }
        let result = self.eval_block(&function.body, &mut env);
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

fn collect_block_calls(block: &Block, out: &mut Vec<String>) {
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
    let functions: HashMap<String, &Function> = module.functions.iter().map(|f| (f.name.clone(), f)).collect();
    let mut reachable = HashSet::new();
    let mut stack = vec!["main".to_string()];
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

pub fn typecheck(module: &ModuleAst) -> Result<()> {
    for f in &module.functions {
        validate_loop_control_block(&f.body, 0, &f.name)?;
    }
    TypeChecker::new(module)?.check()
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
}

impl<'a> WasmFunctionCompiler<'a> {
    fn new(target: WasmTarget, f: &Function, signatures: &'a HashMap<String, Signature>, function_indices: &'a HashMap<String, usize>, string_offsets: &'a HashMap<String, u32>, enums: &'a HashMap<String, EnumDecl>) -> Self {
        let locals = f.params.iter().map(|p| p.typ.clone()).collect::<Vec<_>>();
        let mut root = HashMap::new();
        for (index, p) in f.params.iter().enumerate() {
            root.insert(p.name.clone(), (index, p.typ.clone(), false));
        }
        Self { target, signatures, function_indices, string_offsets, enums, locals, scopes: vec![root], structured_depth: 0, loop_bases: Vec::new(), free_temps: Vec::new(), free_ptr_temps: Vec::new() }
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
        if wasm_valtype_for(typ, self.target) == 0x7e {
            Self::i64_load(offset)
        } else {
            Self::i32_load(offset)
        }
    }

    fn typed_store_for(&self, typ: &Type, offset: u32) -> Vec<u8> {
        if wasm_valtype_for(typ, self.target) == 0x7e {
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
        out.push(0x2c); // i32.load8_u
        out.extend(uleb(0));
        out.extend(uleb(4));
        out.extend(Self::local_get(right_temp));
        out.extend(Self::local_get(index_temp));
        out.extend(self.ptr_extend_i32_u());
        out.push(self.ptr_add_op());
        out.push(0x2c); // i32.load8_u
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
        out.push(0x2c); // i32.load8_u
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
        out.push(0x4a); // i32.gt_s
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
        out.push(0x2c); // i32.load8_u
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
        out
    }

    fn encode_match_arms(&mut self, scrutinee_temp: usize, arms: &[MatchArm], declaration: &EnumDecl, result_type: &Type, index: usize) -> Vec<u8> {
        if index == arms.len() { return vec![0x00]; } // unreachable; type checking proves exhaustiveness
        let arm = &arms[index];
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
            } else if name == "len" || name == "i32" {
                Type::I32
            } else if name == "array" {
                Type::MutSlice(Box::new(self.infer_expr(&args[1])))
            } else if name == "i64" {
                Type::I64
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
            Expr::If(_, then_block, else_block) => {
                let tt = self.infer_block(then_block);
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
                let ptr_temp = self.alloc_ptr_temp();
                let index_temp = self.alloc_temp();
                let mut out = self.encode_expr(array);
                out.extend(Self::local_set(ptr_temp));
                out.extend(self.encode_expr(index));
                out.extend(Self::local_set(index_temp));
                out.extend(self.array_bounds_check(ptr_temp, index_temp));
                out.extend(Self::local_get(ptr_temp));
                out.extend(Self::local_get(index_temp));
                out.extend(self.ptr_extend_i32_u());
                if target_type != Type::Str {
                    out.extend(self.ptr_const(width as u64));
                    out.push(self.ptr_mul_op());
                }
                out.push(self.ptr_add_op());
                if target_type == Type::Str {
                    out.push(0x2c); // i32.load8_u
                    out.extend(uleb(0));
                    out.extend(uleb(4));
                } else {
                    out.extend(self.typed_load_for(&element_type, 4));
                }
                self.release_temp(index_temp);
                self.release_ptr_temp(ptr_temp);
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
                let (index, _, _) = self.lookup(name);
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
                out.push(wasm_numeric_opcode(op, self.infer_expr(left)));
                out
            }
            Expr::Call(name, args) => {
                if name == "tuple" {
                    return self.encode_tuple(args);
                }
                if name == "i64" || name == "i32" {
                    let mut out = self.encode_expr(&args[0]);
                    out.push(if name == "i64" { 0xac } else { 0xa7 }); // extend_i32_s / wrap_i64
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
                    let mut out = Vec::new();
                    out.push(0x42); // i64.const 0
                    out.extend(sleb(0));
                    out.extend(self.encode_expr(&args[0]));
                    out.push(0x7d); // i64.sub (0 - rc)
                    out.push(0xa7); // i32.wrap_i64
                    out.push(0x41); // i32.const 0
                    out.extend(sleb(0));
                    out.extend(self.encode_expr(&args[0]));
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
                    // zeroed by instantiation/growth and the leak-only bump arena never
                    // recycles bytes, so fresh allocations are already zero. This holds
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
                for arg in args { out.extend(self.encode_expr(arg)); }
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
                out.extend(self.encode_block(else_block));
                self.structured_depth -= 1;
                out.push(0x0b);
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
                out.extend(self.encode_block(body));
                self.scopes.pop();
                out.extend(self.typed_store_for(&element_type, 4));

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
            Expr::IntLit(_) | Expr::I64Lit(_) | Expr::BoolLit(_) => true,
            Expr::Var(name) => {
                let (_, typ, _) = self.lookup(name);
                matches!(typ, Type::I32 | Type::I64 | Type::Bool)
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
        if last_name != counter || !wasm_match_increment_by_one(last_expr, counter) {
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
            let Some((a, b)) = wasm_match_affine_i32_step(expr, name) else {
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
        out.extend(self.encode_expr(cond));
        out.extend([0x45, 0x0d, 0x01]);
        let base = self.structured_depth + 2;
        self.structured_depth += 2;
        self.loop_bases.push(base);
        out.extend(self.encode_block(body));
        self.loop_bases.pop();
        self.structured_depth -= 2;
        out.extend([0x0c, 0x00, 0x0b, 0x0b]);
        out
    }

    // Exact wrapping-i32 closed form for the canonical loop
    // `while i < limit { acc = acc + i; i = i + 1; }`.
    // The signed 64-bit recurrence count is exact for every wrapping start/limit
    // pair (at most 2^32 - 1 iterations), and multiplication modulo 2^32 makes the
    // low 32 bits of the closed form identical to the loop's wrapping sum.
    fn try_encode_arithmetic_progression_while(&mut self, cond: &Expr, body: &Block) -> Option<Vec<u8>> {
        if body.len() != 2 {
            return None;
        }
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

        let Stmt::Assign { name: acc_name, expr: acc_expr } = &body[0] else {
            return None;
        };
        let Stmt::Assign { name: inc_name, expr: inc_expr } = &body[1] else {
            return None;
        };
        if inc_name != counter || acc_name == counter {
            return None;
        }
        if let Limit::Var(limit_name, _) = &limit {
            if acc_name == limit_name {
                return None;
            }
        }
        let (acc_index, acc_type, _) = self.lookup(acc_name);
        if acc_type != Type::I32 {
            return None;
        }

        let acc_matches = matches!(
            acc_expr,
            Expr::Binary(op, lhs, rhs)
                if op == "+"
                    && ((matches!(lhs.as_ref(), Expr::Var(a) if a == acc_name)
                        && matches!(rhs.as_ref(), Expr::Var(b) if b == counter))
                        || (matches!(lhs.as_ref(), Expr::Var(b) if b == counter)
                            && matches!(rhs.as_ref(), Expr::Var(a) if a == acc_name)))
        );
        let inc_matches = matches!(
            inc_expr,
            Expr::Binary(op, lhs, rhs)
                if op == "+"
                    && ((matches!(lhs.as_ref(), Expr::Var(a) if a == counter)
                        && matches!(rhs.as_ref(), Expr::IntLit(1)))
                        || (matches!(lhs.as_ref(), Expr::IntLit(1))
                            && matches!(rhs.as_ref(), Expr::Var(a) if a == counter)))
        );
        if !acc_matches || !inc_matches {
            return None;
        }

        let i64_temp = self.alloc_typed_temp(&Type::I64);
        let limit64_temp = self.alloc_typed_temp(&Type::I64);
        let count_temp = self.alloc_typed_temp(&Type::I64);
        let sum_temp = self.alloc_typed_temp(&Type::I64);
        let triangular_temp = self.alloc_typed_temp(&Type::I64);

        let mut out = vec![0x02, 0x40]; // block void
        out.extend(self.encode_expr(cond));
        out.extend([0x45, 0x0d, 0x00]); // i32.eqz; br_if done

        out.extend(Self::local_get(counter_index));
        out.push(0xac); // i64.extend_i32_s
        out.extend(Self::local_set(i64_temp));
        match &limit {
            Limit::Var(_, index) => out.extend(Self::local_get(*index)),
            Limit::Const(value) => out.extend(Self::i32_const(*value)),
        }
        out.push(0xac); // i64.extend_i32_s
        out.extend(Self::local_set(limit64_temp));

        // count = limit - i (exact in signed i64 for every i32 pair)
        out.extend(Self::local_get(limit64_temp));
        out.extend(Self::local_get(i64_temp));
        out.push(0x7d); // i64.sub
        out.extend(Self::local_set(count_temp));

        // sum = count * i (low bits are correct modulo 2^32)
        out.extend(Self::local_get(count_temp));
        out.extend(Self::local_get(i64_temp));
        out.push(0x7e); // i64.mul
        out.extend(Self::local_set(sum_temp));

        // triangular = count * (count - 1) / 2, divided before multiplication so
        // the mathematical quotient is exact; low bits remain correct modulo 2^32.
        out.extend(Self::local_get(count_temp));
        out.extend(Self::i64_const(1));
        out.push(0x83); // i64.and
        out.push(0x50); // i64.eqz (even)
        out.extend([0x04, 0x7e]); // if (result i64)
        out.extend(Self::local_get(count_temp));
        out.extend(Self::i64_const(1));
        out.push(0x88); // i64.shr_u
        out.extend(Self::local_get(count_temp));
        out.extend(Self::i64_const(1));
        out.push(0x7d); // i64.sub
        out.push(0x7e); // i64.mul
        out.push(0x05); // else
        out.extend(Self::local_get(count_temp));
        out.extend(Self::local_get(count_temp));
        out.extend(Self::i64_const(1));
        out.push(0x7d); // i64.sub
        out.extend(Self::i64_const(1));
        out.push(0x88); // i64.shr_u
        out.push(0x7e); // i64.mul
        out.push(0x0b); // end if
        out.extend(Self::local_set(triangular_temp));

        out.extend(Self::local_get(sum_temp));
        out.extend(Self::local_get(triangular_temp));
        out.push(0x7c); // i64.add
        out.push(0xa7); // i32.wrap_i64
        out.extend(Self::local_get(acc_index));
        out.push(0x6a); // i32.add (wrapping)
        out.extend(Self::local_set(acc_index));

        match &limit {
            Limit::Var(_, index) => out.extend(Self::local_get(*index)),
            Limit::Const(value) => out.extend(Self::i32_const(*value)),
        }
        out.extend(Self::local_set(counter_index));
        out.push(0x0b); // end block
        Some(out)
    }

    fn encode_stmt(&mut self, stmt: &Stmt) -> Vec<u8> {
        match stmt {
            Stmt::Let { name, expr, mutable, .. } => {
                let mut out = self.encode_expr(expr);
                let typ = self.infer_expr(expr);
                let index = self.locals.len();
                self.locals.push(typ.clone());
                self.scopes.last_mut().unwrap().insert(name.clone(), (index, typ, *mutable));
                out.push(0x21);
                out.extend(uleb(index as u64));
                out
            }
            Stmt::Assign { name, expr } => {
                let (index, _, _) = self.lookup(name);
                let mut out = self.encode_expr(expr);
                out.push(0x21);
                out.extend(uleb(index as u64));
                out
            }
            Stmt::Return(expr) => {
                let mut out = self.encode_expr(expr);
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
                if let Some(fast) = self.try_encode_arithmetic_progression_while(cond, body) {
                    return fast;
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

    fn finish(mut self, f: &Function) -> Vec<u8> {
        let mut body = self.encode_block(&f.body);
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

fn wasm_match_i32_const(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::IntLit(value) => Some(*value),
        Expr::Unary(op, inner) if op == "-" => {
            wasm_match_i32_const(inner).map(|value| value.wrapping_neg())
        }
        _ => None,
    }
}

fn wasm_match_var_mul_const(expr: &Expr, var: &str) -> Option<i32> {
    let Expr::Binary(op, left, right) = expr else {
        return None;
    };
    if op != "*" {
        return None;
    }
    if matches!(left.as_ref(), Expr::Var(name) if name == var) {
        return wasm_match_i32_const(right);
    }
    if matches!(right.as_ref(), Expr::Var(name) if name == var) {
        return wasm_match_i32_const(left);
    }
    None
}

pub(crate) fn wasm_match_affine_i32_step(expr: &Expr, var: &str) -> Option<(i32, i32)> {
    let (a, b) = if let Some(a) = wasm_match_var_mul_const(expr, var) {
        (a, 0)
    } else if let Expr::Binary(op, left, right) = expr {
        match op.as_str() {
            "+" => {
                if let (Some(a), Some(b)) = (
                    wasm_match_var_mul_const(left, var),
                    wasm_match_i32_const(right),
                ) {
                    (a, b)
                } else if let (Some(b), Some(a)) = (
                    wasm_match_i32_const(left),
                    wasm_match_var_mul_const(right, var),
                ) {
                    (a, b)
                } else {
                    return None;
                }
            }
            "-" => {
                if let (Some(a), Some(b)) = (
                    wasm_match_var_mul_const(left, var),
                    wasm_match_i32_const(right),
                ) {
                    (a, b.wrapping_neg())
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    } else {
        return None;
    };
    if a == 0 || a == 1 {
        return None;
    }
    Some((a, b))
}

pub(crate) fn wasm_match_increment_by_one(expr: &Expr, var: &str) -> bool {
    let Expr::Binary(op, left, right) = expr else {
        return false;
    };
    if op != "+" {
        return false;
    }
    (matches!(left.as_ref(), Expr::Var(name) if name == var)
        && wasm_match_i32_const(right) == Some(1))
        || (wasm_match_i32_const(left) == Some(1)
            && matches!(right.as_ref(), Expr::Var(name) if name == var))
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

pub fn module_uses_function(module: &ModuleAst, wanted: &str) -> bool {
    fn exprs(expr: &Expr, wanted: &str) -> bool {
        match expr {
            Expr::Call(name, args) => name == wanted || args.iter().any(|arg| exprs(arg, wanted)),
            Expr::Unary(_, inner) => exprs(inner, wanted),
            Expr::Borrow { target, .. } => exprs(target, wanted),
            Expr::Binary(_, left, right) => exprs(left, wanted) || exprs(right, wanted),
            Expr::If(cond, then_block, else_block) => exprs(cond, wanted) || block(then_block, wanted) || block(else_block, wanted),
            Expr::ArrayLit(items) => items.iter().any(|item| exprs(item, wanted)),
            Expr::Index(array, index) => exprs(array, wanted) || exprs(index, wanted),
            Expr::TupleIndex(tuple, _) | Expr::Field(tuple, _) => exprs(tuple, wanted),
            Expr::RecordLit(fields) => fields.iter().any(|(_, value)| exprs(value, wanted)),
            Expr::EnumConstruct { payload, .. } => payload.as_ref().is_some_and(|payload| exprs(payload, wanted)),
            Expr::Match(scrutinee, arms) => exprs(scrutinee, wanted) || arms.iter().any(|arm| block(&arm.body, wanted)),
            Expr::ParMap { start, end, body, .. } => exprs(start, wanted) || exprs(end, wanted) || block(body, wanted),
            _ => false,
        }
    }
    fn block(stmts: &[Stmt], wanted: &str) -> bool {
        stmts.iter().any(|stmt| match stmt {
            Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Return(expr) |
            Stmt::ExprStmt(expr) | Stmt::FinalExpr(expr) => exprs(expr, wanted),
            Stmt::While { cond, body } => exprs(cond, wanted) || block(body, wanted),
            Stmt::IndexAssign { array, index, expr } => exprs(array, wanted) || exprs(index, wanted) || exprs(expr, wanted),
            Stmt::Break | Stmt::Continue => false,
        })
    }
    module.functions.iter().any(|f| block(&f.body, wanted))
}

fn wasm_numeric_opcode(op: &str, typ: Type) -> u8 {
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
        HostImportSpec { name: "sys_mmap_file", interface: "memory", effect: "memory", params: vec![hp("fd", Type::I32), hp("offset", Type::I64), hp("bytes", Type::I64)], result: Type::Ptr },
        HostImportSpec { name: "sys_memory_str", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::Str },
        HostImportSpec { name: "sys_str_ptr", interface: "memory", effect: "memory", params: vec![hp("text", Type::Str), hp("offset", Type::I32)], result: Type::Ptr },
        HostImportSpec { name: "sys_atomic_add", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("delta", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_atomic_add_at", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("delta", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_write_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("byte", Type::I32)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_read_i64", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_ptr_read_byte", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64)], result: Type::I32 },
        HostImportSpec { name: "sys_ptr_write_i64", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("value", Type::I64)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_write_str", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("text", Type::Str)], result: Type::Unit },
        HostImportSpec { name: "sys_ptr_write_str_range", interface: "memory", effect: "memory", params: vec![hp("address", Type::Ptr), hp("offset", Type::I64), hp("text", Type::Str), hp("start", Type::I32), hp("count", Type::I32)], result: Type::Unit },
        HostImportSpec { name: "sys_write_ptr", interface: "fs", effect: "fs", params: vec![hp("fd", Type::I32), hp("address", Type::Ptr), hp("offset", Type::I64), hp("count", Type::I64)], result: Type::I64 },
        HostImportSpec { name: "sys_auxv", interface: "env", effect: "env", params: vec![hp("key", Type::I64)], result: Type::I64 },
    ]
}

pub fn host_imports_used(module: &ModuleAst) -> Vec<HostImportSpec> {
    all_host_import_specs()
        .into_iter()
        .filter(|spec| module_uses_function(module, spec.name))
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
    let strings = collect_string_literals(module);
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
    let import_specs = host_imports_used(module)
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
    for (index, f) in module.functions.iter().enumerate() {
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
    for f in &module.functions {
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
    let mut exports = module.functions.iter().enumerate().map(|(index, f)| {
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
    let codes = module.functions.iter().map(|f| {
        WasmFunctionCompiler::new(target, f, &sigs, &function_indices, &string_offsets, &enums).finish(f)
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

fn json_quote(value: &str) -> String {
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
    let foreigns = if module.foreigns.is_empty() {
        String::new()
    } else {
        format!(
            ",\"foreigns\":[{}]",
            module.foreigns.iter().map(canonical_foreign).collect::<Vec<_>>().join(",")
        )
    };
    format!(
        "{{\"enums\":[{}],\"functions\":[{}]{foreigns}}}",
        module.enums.iter().map(canonical_enum).collect::<Vec<_>>().join(","),
        module.functions.iter().map(canonical_function).collect::<Vec<_>>().join(",")
    )
}
