//! The language scenes are written in: a small part of Python, read into a
//! tree. Blocks are indented, names, numbers, strings, lists and the
//! operators mean what they do there, and whatever is left out (classes,
//! exceptions, files) is refused with a message that names the line.

use std::fmt;
use std::rc::Rc;

/// What went wrong, and on which line, counted from one.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub line: usize,
    pub message: String,
}

impl Fault {
    pub fn new(line: usize, message: impl Into<String>) -> Self {
        Fault {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for Fault {}

type Result<T> = std::result::Result<T, Fault>;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Name(Rc<str>),
    Int(i64),
    Num(f64),
    Str(Rc<str>),
    /// An f-string: its text and what is worked out in between.
    Format(Vec<Piece>),
    /// A keyword, an operator or a bracket.
    Op(&'static str),
    Newline,
    Indent,
    Dedent,
    End,
}

/// Part of an f-string.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text(Rc<str>),
    /// An expression, and how it is written: `.1f`, or nothing.
    Value(Expr, Rc<str>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub line: usize,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    None,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(Rc<str>),
    Format(Vec<Piece>),
    Name(Rc<str>),
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    /// `[item for target in over if when]`.
    Each {
        item: Box<Expr>,
        target: Box<Expr>,
        over: Box<Expr>,
        when: Option<Box<Expr>>,
    },
    Not(Box<Expr>),
    Minus(Box<Expr>),
    Plus(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    /// `a < b <= c`.
    Compare(Box<Expr>, Vec<(Op, Expr)>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    /// `a if test else b`: the test, then the two.
    Choose(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<(Option<Rc<str>>, Expr)>),
    Index(Box<Expr>, Box<Expr>),
    Slice(Box<Expr>, [Option<Box<Expr>>; 3]),
    Attr(Box<Expr>, Rc<str>),
    Lambda(Rc<Def>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Floor,
    Mod,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    In,
    NotIn,
    Is,
    IsNot,
}

impl Op {
    pub fn sign(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div => "/",
            Op::Floor => "//",
            Op::Mod => "%",
            Op::Pow => "**",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Eq => "==",
            Op::Ne => "!=",
            Op::In => "in",
            Op::NotIn => "not in",
            Op::Is => "is",
            Op::IsNot => "is not",
        }
    }
}

/// A function: what it takes, with defaults, and what it does.
#[derive(Clone, Debug, PartialEq)]
pub struct Def {
    pub name: Rc<str>,
    pub params: Vec<(Rc<str>, Option<Expr>)>,
    pub body: Vec<Stmt>,
    /// Names it gives values to, which are its own, unless said to be global.
    pub locals: Vec<Rc<str>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub line: usize,
    pub kind: Do,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Expr(Expr),
    /// One value given to each target in turn: `a = b = 1`.
    Assign(Vec<Expr>, Expr),
    Change(Expr, Op, Expr),
    /// Each test with its block, then the last `else`.
    If(Vec<(Expr, Vec<Stmt>)>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    For(Expr, Expr, Vec<Stmt>),
    Def(Rc<Def>),
    /// `with together():`
    With(Expr, Vec<Stmt>),
    Return(Option<Expr>),
    Global(Vec<Rc<str>>),
    Break,
    Continue,
    Pass,
}

const WORDS: &[&str] = &[
    "and", "as", "break", "continue", "def", "elif", "else", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "not", "or", "pass", "return", "while", "with", "None", "True",
    "False",
];
/// Python's, which this is not.
const MISSING: &[&str] = &[
    "assert", "async", "await", "class", "del", "except", "finally", "nonlocal", "raise", "try",
    "yield",
];
const SIGNS: &[&str] = &[
    "**=", "//=", "**", "//", "<=", ">=", "==", "!=", "+=", "-=", "*=", "/=", "%=", "->", "(", ")",
    "[", "]", "{", "}", ",", ":", ".", "=", "+", "-", "*", "/", "%", "<", ">", ";",
];

/// The longest script read, in bytes.
pub const LONGEST: usize = 1 << 20;
/// The most signs in a row: `a + b + c` nests the tree as brackets do.
const CHAIN: usize = 200;
/// How deep brackets, blocks and signs may be nested.
const DEEPEST: usize = 60;

/// Read a script into the statements it is made of.
pub fn parse(text: &str) -> Result<Vec<Stmt>> {
    if text.len() > LONGEST {
        return Err(Fault::new(1, "the script is over a megabyte long"));
    }
    let tokens = tokenize(text, 1, true, 0)?;
    let mut p = Parser {
        tokens,
        at: 0,
        depth: 0,
        loops: 0,
        defs: 0,
    };
    let mut out = Vec::new();
    while *p.peek() != Token::End {
        p.statement(&mut out)?;
    }
    Ok(out)
}

/// `blocks` is whether lines and indentation count, as they do not inside
/// an f-string's braces.
fn tokenize(text: &str, first: usize, blocks: bool, depth: usize) -> Result<Vec<(Token, usize)>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<(Token, usize)> = Vec::new();
    let mut line = first;
    let mut i = 0;
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut indents: Vec<String> = vec![String::new()];
    let mut fresh = blocks;
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    while i < chars.len() {
        if fresh && open.is_empty() {
            let start = i;
            while matches!(at(i), ' ' | '\t') {
                i += 1;
            }
            let indent: String = chars[start..i].iter().collect();
            // A line with nothing on it, or only a comment, is no block's.
            if matches!(at(i), '\n' | '\r' | '#') || i >= chars.len() {
                fresh = false;
            } else {
                let last = indents.last().unwrap().clone();
                if indent != last {
                    if indent.starts_with(&last) {
                        indents.push(indent);
                        if indents.len() > DEEPEST {
                            return Err(Fault::new(line, "blocks are nested too deep"));
                        }
                        out.push((Token::Indent, line));
                    } else {
                        while indents.last().is_some_and(|l| *l != indent) {
                            if !indents.last().unwrap().starts_with(&indent) {
                                return Err(Fault::new(
                                    line,
                                    "the indentation mixes tabs and spaces, or matches no block above",
                                ));
                            }
                            indents.pop();
                            out.push((Token::Dedent, line));
                        }
                        if indents.is_empty() {
                            return Err(Fault::new(line, "the indentation matches no block above"));
                        }
                    }
                }
                fresh = false;
            }
            continue;
        }
        let c = at(i);
        match c {
            '\n' => {
                if blocks && open.is_empty() {
                    if !matches!(out.last(), None | Some((Token::Newline, _))) {
                        out.push((Token::Newline, line));
                    }
                    fresh = true;
                }
                line += 1;
                i += 1;
            }
            ' ' | '\t' | '\r' | '\u{feff}' => i += 1,
            '#' => {
                while i < chars.len() && at(i) != '\n' {
                    i += 1;
                }
            }
            '\\' if at(i + 1) == '\n' => {
                line += 1;
                i += 2;
            }
            '\\' if at(i + 1) == '\r' && at(i + 2) == '\n' => {
                line += 1;
                i += 3;
            }
            '"' | '\'' => {
                let (s, next, lines) = string(&chars, i, line, false)?;
                out.push((Token::Str(s.into()), line));
                line += lines;
                i = next;
            }
            'f' | 'F' if matches!(at(i + 1), '"' | '\'') => {
                let (s, next, lines) = string(&chars, i + 1, line, true)?;
                out.push((Token::Format(pieces(&s, line, depth)?), line));
                line += lines;
                i = next;
            }
            c if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) => {
                let start = i;
                let mut whole = true;
                while at(i).is_ascii_digit() || (at(i) == '_' && at(i + 1).is_ascii_digit()) {
                    i += 1;
                }
                if at(i) == '.' {
                    whole = false;
                    i += 1;
                    while at(i).is_ascii_digit() || (at(i) == '_' && at(i + 1).is_ascii_digit()) {
                        i += 1;
                    }
                }
                let exponent = matches!(at(i), 'e' | 'E')
                    && (at(i + 1).is_ascii_digit()
                        || (matches!(at(i + 1), '+' | '-') && at(i + 2).is_ascii_digit()));
                if exponent {
                    whole = false;
                    i += 2;
                    while at(i).is_ascii_digit() {
                        i += 1;
                    }
                }
                let digits: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                if at(i).is_alphanumeric() || at(i) == '_' {
                    return Err(Fault::new(
                        line,
                        format!("“{digits}{}” is neither a number nor a name", at(i)),
                    ));
                }
                let bad = || Fault::new(line, format!("“{digits}” is too large a number"));
                out.push((
                    if whole {
                        Token::Int(digits.parse().map_err(|_| bad())?)
                    } else {
                        let v: f64 = digits.parse().map_err(|_| bad())?;
                        if !v.is_finite() {
                            return Err(bad());
                        }
                        Token::Num(v)
                    },
                    line,
                ));
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while at(i).is_alphanumeric() || at(i) == '_' {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                if let Some(w) = MISSING.iter().find(|w| **w == word) {
                    return Err(Fault::new(line, format!("scenes have no “{w}”")));
                }
                out.push((
                    match WORDS.iter().find(|w| **w == word) {
                        Some(w) => Token::Op(w),
                        None => Token::Name(word.into()),
                    },
                    line,
                ));
            }
            _ => {
                let sign = SIGNS
                    .iter()
                    .find(|s| s.chars().enumerate().all(|(k, c)| at(i + k) == c));
                let Some(sign) = sign else {
                    return Err(Fault::new(line, format!("“{c}” means nothing here")));
                };
                match *sign {
                    "(" | "[" | "{" => open.push((c, line)),
                    ")" | "]" | "}" => {
                        let want = match c {
                            ')' => '(',
                            ']' => '[',
                            _ => '{',
                        };
                        match open.pop() {
                            Some((o, _)) if o == want => {}
                            Some((o, l)) => {
                                return Err(Fault::new(
                                    line,
                                    format!("“{c}” closes the “{o}” opened on line {l}"),
                                ))
                            }
                            None => {
                                return Err(Fault::new(line, format!("“{c}” closes nothing")));
                            }
                        }
                    }
                    _ => {}
                }
                out.push((Token::Op(sign), line));
                i += sign.len();
            }
        }
    }
    if let Some((c, l)) = open.last() {
        return Err(Fault::new(*l, format!("“{c}” is never closed")));
    }
    if blocks {
        if !matches!(out.last(), None | Some((Token::Newline, _))) {
            out.push((Token::Newline, line));
        }
        for _ in 1..indents.len() {
            out.push((Token::Dedent, line));
        }
    }
    out.push((Token::End, line));
    Ok(out)
}

/// The string opening at `i`, where it ends, and the line breaks in it.
/// With `raw_braces`, the text of an f-string, whose escapes inside braces
/// are left for later.
fn string(chars: &[char], i: usize, line: usize, braces: bool) -> Result<(String, usize, usize)> {
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let quote = at(i);
    let triple = at(i + 1) == quote && at(i + 2) == quote;
    let mut i = i + if triple { 3 } else { 1 };
    let (mut out, mut lines, mut inside) = (String::new(), 0, 0usize);
    loop {
        if i >= chars.len() || (!triple && at(i) == '\n') {
            return Err(Fault::new(line, "the text is never closed with a quote"));
        }
        let c = at(i);
        if c == quote && (!triple || (at(i + 1) == quote && at(i + 2) == quote)) {
            return Ok((out, i + if triple { 3 } else { 1 }, lines));
        }
        if braces {
            match c {
                '{' if at(i + 1) == '{' && inside == 0 => {
                    out.push_str("{{");
                    i += 2;
                    continue;
                }
                '{' => inside += 1,
                '}' => inside = inside.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
        if c == '\n' {
            lines += 1;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let e = at(i);
        i += 1;
        let c = match e {
            'n' => '\n',
            't' => '\t',
            '\\' | '"' | '\'' => e,
            '\n' => {
                lines += 1;
                continue;
            }
            _ => {
                out.push('\\');
                e
            }
        };
        out.push(c);
    }
}

/// An f-string's text cut at its braces.
fn pieces(text: &str, line: usize, depth: usize) -> Result<Vec<Piece>> {
    if depth > 3 {
        return Err(Fault::new(line, "f-strings are nested too deep"));
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let twice = chars.get(i + 1) == Some(&c);
        if (c == '{' || c == '}') && twice {
            plain.push(c);
            i += 2;
            continue;
        }
        if c == '}' {
            return Err(Fault::new(line, "a “}” in an f-string closes nothing"));
        }
        if c != '{' {
            plain.push(c);
            i += 1;
            continue;
        }
        // To the brace that closes it, over any brackets and quotes within;
        // a colon outside those starts the format.
        let start = i + 1;
        let (mut j, mut nested, mut quote, mut colon) = (start, 0usize, None, None);
        loop {
            let Some(&c) = chars.get(j) else {
                return Err(Fault::new(line, "a “{” in an f-string is never closed"));
            };
            match (quote, c) {
                (Some(q), _) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '(' | '[' | '{') => nested += 1,
                (None, '}') if nested == 0 => break,
                (None, ')' | ']' | '}') => nested = nested.saturating_sub(1),
                (None, ':') if nested == 0 && colon.is_none() => colon = Some(j),
                _ => {}
            }
            j += 1;
        }
        let inner: String = chars[start..colon.unwrap_or(j)].iter().collect();
        let spec: String = colon.map_or(String::new(), |c| chars[c + 1..j].iter().collect());
        if !plain.is_empty() {
            out.push(Piece::Text(std::mem::take(&mut plain).into()));
        }
        let mut p = Parser {
            tokens: tokenize(&inner, line, false, depth + 1)?,
            at: 0,
            depth: 0,
            loops: 0,
            defs: 0,
        };
        let e = p.expression()?;
        if *p.peek() != Token::End {
            return Err(p.unexpected());
        }
        out.push(Piece::Value(e, spec.into()));
        i = j + 1;
    }
    if !plain.is_empty() {
        out.push(Piece::Text(plain.into()));
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    at: usize,
    depth: usize,
    loops: usize,
    defs: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.at.min(self.tokens.len() - 1)].0
    }

    fn line(&self) -> usize {
        self.tokens[self.at.min(self.tokens.len() - 1)].1
    }

    fn next(&mut self) -> Token {
        let t = self.peek().clone();
        self.at += 1;
        t
    }

    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), Token::Op(o) if *o == op)
    }

    fn take(&mut self, op: &str) -> bool {
        let is = self.is(op);
        if is {
            self.at += 1;
        }
        is
    }

    fn unexpected(&self) -> Fault {
        Fault::new(
            self.line(),
            match self.peek() {
                Token::Name(n) => format!("“{n}” was not expected here"),
                Token::Int(n) => format!("“{n}” was not expected here"),
                Token::Num(n) => format!("“{n}” was not expected here"),
                Token::Str(_) | Token::Format(_) => "text was not expected here".into(),
                Token::Op(o) => format!("“{o}” was not expected here"),
                Token::Newline | Token::End => "the line ends too soon".into(),
                Token::Indent => "this line is indented, but no block was begun above it".into(),
                Token::Dedent => "the block ends too soon".into(),
            },
        )
    }

    fn expect(&mut self, op: &str, why: &str) -> Result<()> {
        if self.take(op) {
            return Ok(());
        }
        // `if x = 1:` is the likeliest slip.
        if self.is("=") && op != "=" {
            return Err(Fault::new(
                self.line(),
                "“=” gives a value to a name; “==” compares",
            ));
        }
        Err(Fault::new(self.line(), format!("“{op}” is missing {why}")))
    }

    fn name(&mut self, what: &str) -> Result<Rc<str>> {
        let line = self.line();
        match self.next() {
            Token::Name(n) => Ok(n),
            Token::Op(w) if WORDS.contains(&w) => Err(Fault::new(
                line,
                format!("“{w}” is a word of the language and cannot be {what}"),
            )),
            _ => Err(Fault::new(line, format!("{what} is missing"))),
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(Fault::new(self.line(), "this is nested too deep"));
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn link(&self, links: &mut usize) -> Result<()> {
        *links += 1;
        if *links > CHAIN {
            return Err(Fault::new(
                self.line(),
                "this is too long; give parts of it names",
            ));
        }
        Ok(())
    }

    fn block(&mut self) -> Result<Vec<Stmt>> {
        self.expect(":", "at the end of the line")?;
        let mut out = Vec::new();
        if *self.peek() != Token::Newline {
            // All on one line.
            self.simple_line(&mut out)?;
            return Ok(out);
        }
        self.next();
        if *self.peek() != Token::Indent {
            return Err(Fault::new(
                self.line(),
                "an indented block was expected here",
            ));
        }
        self.next();
        self.deeper(|p| {
            while !matches!(p.peek(), Token::Dedent | Token::End) {
                p.statement(&mut out)?;
            }
            Ok(())
        })?;
        if *self.peek() == Token::Dedent {
            self.next();
        }
        Ok(out)
    }

    fn statement(&mut self, out: &mut Vec<Stmt>) -> Result<()> {
        let line = self.line();
        let mut push = |kind| out.push(Stmt { line, kind });
        let Token::Op(word) = *self.peek() else {
            return self.simple_line(out);
        };
        match word {
            "if" => {
                self.next();
                let mut arms = vec![(self.expression()?, self.block()?)];
                let mut last = Vec::new();
                loop {
                    if self.take("elif") {
                        arms.push((self.expression()?, self.block()?));
                    } else {
                        if self.take("else") {
                            last = self.block()?;
                        }
                        break;
                    }
                }
                push(Do::If(arms, last));
            }
            "while" => {
                self.next();
                let test = self.expression()?;
                self.loops += 1;
                let body = self.block()?;
                self.loops -= 1;
                push(Do::While(test, body));
            }
            "for" => {
                self.next();
                let target = self.targets()?;
                self.expect("in", "after the name in “for”")?;
                let over = self.tuple()?;
                self.loops += 1;
                let body = self.block()?;
                self.loops -= 1;
                push(Do::For(target, over, body));
            }
            "with" => {
                self.next();
                let what = self.expression()?;
                if self.take("as") {
                    self.name("the name after “as”")?;
                }
                push(Do::With(what, self.block()?));
            }
            "def" => {
                self.next();
                let name = self.name("the function's name")?;
                self.expect("(", "after the function's name")?;
                let params = self.params(")")?;
                self.expect(")", "after what the function takes")?;
                if self.take("->") {
                    self.expression()?;
                }
                let loops = std::mem::take(&mut self.loops);
                self.defs += 1;
                let body = self.block()?;
                self.defs -= 1;
                self.loops = loops;
                let locals = locals(&body);
                push(Do::Def(Rc::new(Def {
                    name,
                    params,
                    body,
                    locals,
                })));
            }
            _ => return self.simple_line(out),
        }
        Ok(())
    }

    fn params(&mut self, end: &str) -> Result<Vec<(Rc<str>, Option<Expr>)>> {
        let mut out: Vec<(Rc<str>, Option<Expr>)> = Vec::new();
        while !self.is(end) {
            let line = self.line();
            if self.is("*") || self.is("**") {
                return Err(Fault::new(
                    line,
                    "a function takes a fixed list of names here",
                ));
            }
            let name = self.name("the name of something the function takes")?;
            // An annotation is allowed and means nothing.
            if end == ")" && self.take(":") {
                self.expression()?;
            }
            let default = self.take("=").then(|| self.expression()).transpose()?;
            if out.iter().any(|(n, _)| *n == name) {
                return Err(Fault::new(line, format!("“{name}” is taken twice")));
            }
            if default.is_none() && out.last().is_some_and(|(_, d)| d.is_some()) {
                return Err(Fault::new(
                    line,
                    format!("“{name}” needs a default, as the one before it has one"),
                ));
            }
            out.push((name, default));
            if !self.take(",") {
                break;
            }
        }
        Ok(out)
    }

    fn simple_line(&mut self, out: &mut Vec<Stmt>) -> Result<()> {
        loop {
            self.simple(out)?;
            if !self.take(";") || *self.peek() == Token::Newline {
                break;
            }
        }
        match self.peek() {
            Token::Newline => {
                self.next();
                Ok(())
            }
            Token::End | Token::Dedent => Ok(()),
            _ => Err(self.unexpected()),
        }
    }

    fn simple(&mut self, out: &mut Vec<Stmt>) -> Result<()> {
        let line = self.line();
        let kind = match self.peek().clone() {
            Token::Op(w @ ("break" | "continue")) => {
                self.next();
                if self.loops == 0 {
                    return Err(Fault::new(line, format!("“{w}” is not in a loop")));
                }
                if w == "break" {
                    Do::Break
                } else {
                    Do::Continue
                }
            }
            Token::Op("pass") => {
                self.next();
                Do::Pass
            }
            Token::Op("return") => {
                self.next();
                if self.defs == 0 {
                    return Err(Fault::new(line, "“return” is not in a function"));
                }
                Do::Return(match self.peek() {
                    Token::Newline | Token::End | Token::Op(";") => None,
                    _ => Some(self.tuple()?),
                })
            }
            Token::Op("global") => {
                self.next();
                let mut names = vec![self.name("the name after “global”")?];
                while self.take(",") {
                    names.push(self.name("the name after “global”")?);
                }
                Do::Global(names)
            }
            Token::Op(w @ ("import" | "from")) => {
                self.next();
                let name = self.name("what to import")?;
                if &*name != "math" && &*name != "random" {
                    return Err(Fault::new(
                        line,
                        format!(
                            "there is no “{name}” to import; what a scene can use is already here"
                        ),
                    ));
                }
                if w == "from" {
                    // The names are here anyway.
                    self.expect("import", "after “from”")?;
                    if !self.take("*") {
                        self.name("the name to import")?;
                        while self.take(",") {
                            self.name("the name to import")?;
                        }
                    }
                }
                Do::Pass
            }
            _ => {
                let first = self.tuple()?;
                let change = match self.peek() {
                    Token::Op("+=") => Some(Op::Add),
                    Token::Op("-=") => Some(Op::Sub),
                    Token::Op("*=") => Some(Op::Mul),
                    Token::Op("/=") => Some(Op::Div),
                    Token::Op("//=") => Some(Op::Floor),
                    Token::Op("%=") => Some(Op::Mod),
                    Token::Op("**=") => Some(Op::Pow),
                    _ => None,
                };
                if let Some(op) = change {
                    self.next();
                    if !matches!(first.kind, Kind::Name(_) | Kind::Index(..)) {
                        return Err(Fault::new(line, "only a name or an item can be changed"));
                    }
                    Do::Change(first, op, self.tuple()?)
                } else if self.is("=") {
                    let mut all = vec![first];
                    while self.take("=") {
                        all.push(self.tuple()?);
                    }
                    let value = all.pop().unwrap();
                    for t in &all {
                        assignable(t)?;
                    }
                    Do::Assign(all, value)
                } else {
                    Do::Expr(first)
                }
            }
        };
        out.push(Stmt { line, kind });
        Ok(())
    }

    /// The names a loop gives values to.
    fn targets(&mut self) -> Result<Expr> {
        let line = self.line();
        let mut all = Vec::new();
        let mut tuple = false;
        loop {
            all.push(if self.take("(") {
                let inner = self.targets()?;
                self.expect(")", "after the names")?;
                inner
            } else {
                Expr {
                    line,
                    kind: Kind::Name(self.name("a name for the loop")?),
                }
            });
            if !self.take(",") {
                break;
            }
            tuple = true;
            if self.is("in") {
                break;
            }
        }
        Ok(if tuple {
            Expr {
                line,
                kind: Kind::Tuple(all),
            }
        } else {
            all.pop().unwrap()
        })
    }

    /// An expression, or several with commas between, which are a tuple.
    fn tuple(&mut self) -> Result<Expr> {
        let line = self.line();
        let first = self.expression()?;
        if !self.is(",") {
            return Ok(first);
        }
        let mut all = vec![first];
        while self.take(",") {
            if matches!(
                self.peek(),
                Token::Newline | Token::End | Token::Op("=" | ")" | ":" | "]" | ";")
            ) {
                break;
            }
            all.push(self.expression()?);
        }
        Ok(Expr {
            line,
            kind: Kind::Tuple(all),
        })
    }

    fn expression(&mut self) -> Result<Expr> {
        self.deeper(|p| {
            let line = p.line();
            if p.take("lambda") {
                let params = p.params(":")?;
                p.expect(":", "after what the lambda takes")?;
                let value = p.expression()?;
                return Ok(Expr {
                    line,
                    kind: Kind::Lambda(Rc::new(Def {
                        name: "lambda".into(),
                        params,
                        body: vec![Stmt {
                            line,
                            kind: Do::Return(Some(value)),
                        }],
                        locals: Vec::new(),
                    })),
                });
            }
            let a = p.or()?;
            if !p.take("if") {
                return Ok(a);
            }
            let test = p.or()?;
            p.expect("else", "after “a if b”")?;
            let b = p.expression()?;
            Ok(Expr {
                line,
                kind: Kind::Choose(Box::new(test), Box::new(a), Box::new(b)),
            })
        })
    }

    fn or(&mut self) -> Result<Expr> {
        let mut a = self.and()?;
        let mut links = 0;
        while self.is("or") {
            let line = self.line();
            self.link(&mut links)?;
            self.next();
            let b = self.and()?;
            a = Expr {
                line,
                kind: Kind::Or(Box::new(a), Box::new(b)),
            };
        }
        Ok(a)
    }

    fn and(&mut self) -> Result<Expr> {
        let mut a = self.not()?;
        let mut links = 0;
        while self.is("and") {
            let line = self.line();
            self.link(&mut links)?;
            self.next();
            let b = self.not()?;
            a = Expr {
                line,
                kind: Kind::And(Box::new(a), Box::new(b)),
            };
        }
        Ok(a)
    }

    fn not(&mut self) -> Result<Expr> {
        let line = self.line();
        if self.take("not") {
            let a = self.deeper(|p| p.not())?;
            return Ok(Expr {
                line,
                kind: Kind::Not(Box::new(a)),
            });
        }
        self.compare()
    }

    fn compare(&mut self) -> Result<Expr> {
        let line = self.line();
        let a = self.sum()?;
        let mut rest = Vec::new();
        loop {
            let op = match self.peek() {
                Token::Op("<") => Op::Lt,
                Token::Op("<=") => Op::Le,
                Token::Op(">") => Op::Gt,
                Token::Op(">=") => Op::Ge,
                Token::Op("==") => Op::Eq,
                Token::Op("!=") => Op::Ne,
                Token::Op("in") => Op::In,
                Token::Op("is") => Op::Is,
                Token::Op("not")
                    if matches!(self.tokens.get(self.at + 1), Some((Token::Op("in"), _))) =>
                {
                    self.next();
                    Op::NotIn
                }
                _ => break,
            };
            self.next();
            let op = if op == Op::Is && self.take("not") {
                Op::IsNot
            } else {
                op
            };
            rest.push((op, self.sum()?));
        }
        Ok(if rest.is_empty() {
            a
        } else {
            Expr {
                line,
                kind: Kind::Compare(Box::new(a), rest),
            }
        })
    }

    fn sum(&mut self) -> Result<Expr> {
        let mut a = self.product()?;
        let mut links = 0;
        loop {
            let op = match self.peek() {
                Token::Op("+") => Op::Add,
                Token::Op("-") => Op::Sub,
                _ => return Ok(a),
            };
            self.link(&mut links)?;
            a = self.binary(a, op, |p| p.product())?;
        }
    }

    fn product(&mut self) -> Result<Expr> {
        let mut a = self.signed()?;
        let mut links = 0;
        loop {
            let op = match self.peek() {
                Token::Op("*") => Op::Mul,
                Token::Op("/") => Op::Div,
                Token::Op("//") => Op::Floor,
                Token::Op("%") => Op::Mod,
                _ => return Ok(a),
            };
            self.link(&mut links)?;
            a = self.binary(a, op, |p| p.signed())?;
        }
    }

    fn binary(
        &mut self,
        a: Expr,
        op: Op,
        next: impl FnOnce(&mut Self) -> Result<Expr>,
    ) -> Result<Expr> {
        let line = self.line();
        self.next();
        let b = next(self)?;
        Ok(Expr {
            line,
            kind: Kind::Binary(op, Box::new(a), Box::new(b)),
        })
    }

    fn signed(&mut self) -> Result<Expr> {
        let line = self.line();
        for (sign, wrap) in [
            ("-", Kind::Minus as fn(Box<Expr>) -> Kind),
            ("+", Kind::Plus),
        ] {
            if self.take(sign) {
                let a = self.deeper(|p| p.signed())?;
                return Ok(Expr {
                    line,
                    kind: wrap(Box::new(a)),
                });
            }
        }
        let a = self.postfix()?;
        if self.is("**") {
            // Binds tighter than a sign before it, and to the right.
            return self.binary(a, Op::Pow, |p| p.deeper(|p| p.signed()));
        }
        Ok(a)
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut a = self.atom()?;
        // A chain of these nests the tree as brackets do.
        let mut links = 0;
        loop {
            let line = self.line();
            links += 1;
            if links > DEEPEST {
                return Err(Fault::new(line, "this is nested too deep"));
            }
            let kind = if self.take("(") {
                let mut args: Vec<(Option<Rc<str>>, Expr)> = Vec::new();
                while !self.is(")") {
                    let line = self.line();
                    if self.is("*") || self.is("**") {
                        return Err(Fault::new(line, "“*” cannot spread a list here"));
                    }
                    let mut value = self.expression()?;
                    let mut name = None;
                    if self.is("=") {
                        let Kind::Name(n) = &value.kind else {
                            return Err(self.unexpected());
                        };
                        name = Some(n.clone());
                        self.next();
                        value = self.expression()?;
                    } else if self.is("for") {
                        value = self.each(value, line)?;
                    }
                    if name.is_none() && args.last().is_some_and(|(n, _)| n.is_some()) {
                        return Err(Fault::new(
                            line,
                            "what is given by place comes before what is given by name",
                        ));
                    }
                    args.push((name, value));
                    if !self.take(",") {
                        break;
                    }
                }
                self.expect(")", "after what is given to the function")?;
                Kind::Call(Box::new(a), args)
            } else if self.take("[") {
                let mut parts: [Option<Box<Expr>>; 3] = [None, None, None];
                let mut n = 0;
                loop {
                    if !self.is(":") && !self.is("]") {
                        parts[n] = Some(Box::new(self.tuple()?));
                    }
                    if n < 2 && self.take(":") {
                        n += 1;
                    } else {
                        break;
                    }
                }
                self.expect("]", "after the place in the list")?;
                match (n, parts) {
                    (0, [Some(i), _, _]) => Kind::Index(Box::new(a), i),
                    (0, _) => return Err(Fault::new(line, "the place in the list is missing")),
                    (_, parts) => Kind::Slice(Box::new(a), parts),
                }
            } else if self.take(".") {
                Kind::Attr(Box::new(a), self.name("the name after “.”")?)
            } else {
                return Ok(a);
            };
            a = Expr { line, kind };
        }
    }

    /// What follows an item in `[item for x in list if test]`.
    fn each(&mut self, item: Expr, line: usize) -> Result<Expr> {
        self.expect("for", "in the list")?;
        let target = self.targets()?;
        self.expect("in", "after the name in “for”")?;
        let over = self.or()?;
        let when = self.take("if").then(|| self.or()).transpose()?;
        if self.is("for") {
            return Err(Fault::new(self.line(), "a list takes one “for” here"));
        }
        Ok(Expr {
            line,
            kind: Kind::Each {
                item: Box::new(item),
                target: Box::new(target),
                over: Box::new(over),
                when: when.map(Box::new),
            },
        })
    }

    fn atom(&mut self) -> Result<Expr> {
        let line = self.line();
        let kind = match self.peek().clone() {
            Token::Int(v) => {
                self.next();
                Kind::Int(v)
            }
            Token::Num(v) => {
                self.next();
                Kind::Num(v)
            }
            Token::Name(n) => {
                self.next();
                Kind::Name(n)
            }
            Token::Op("None") => {
                self.next();
                Kind::None
            }
            Token::Op(w @ ("True" | "False")) => {
                self.next();
                Kind::Bool(w == "True")
            }
            Token::Str(_) | Token::Format(_) => {
                // Pieces of text side by side are one.
                let mut all: Vec<Piece> = Vec::new();
                loop {
                    match self.peek().clone() {
                        Token::Str(s) => all.push(Piece::Text(s)),
                        Token::Format(p) => all.extend(p),
                        _ => break,
                    }
                    self.next();
                }
                if all.iter().all(|p| matches!(p, Piece::Text(_))) {
                    let whole: String = all
                        .iter()
                        .map(|p| match p {
                            Piece::Text(t) => &**t,
                            Piece::Value(..) => "",
                        })
                        .collect();
                    Kind::Str(whole.into())
                } else {
                    Kind::Format(all)
                }
            }
            Token::Op("(") => {
                self.next();
                if self.take(")") {
                    Kind::Tuple(Vec::new())
                } else {
                    let mut inner = self.tuple()?;
                    if self.is("for") {
                        inner = self.each(inner, line)?;
                    }
                    self.expect(")", "after what the bracket opened")?;
                    return Ok(inner);
                }
            }
            Token::Op("[") => {
                self.next();
                let mut all = Vec::new();
                while !self.is("]") {
                    let item = self.expression()?;
                    if all.is_empty() && self.is("for") {
                        let each = self.each(item, line)?;
                        self.expect("]", "at the end of the list")?;
                        return Ok(each);
                    }
                    all.push(item);
                    if !self.take(",") {
                        break;
                    }
                }
                self.expect("]", "at the end of the list")?;
                Kind::List(all)
            }
            Token::Op("{") => {
                self.next();
                let mut all = Vec::new();
                while !self.is("}") {
                    let k = self.expression()?;
                    self.expect(":", "between a key and its value")?;
                    all.push((k, self.expression()?));
                    if !self.take(",") {
                        break;
                    }
                }
                self.expect("}", "at the end of the dictionary")?;
                Kind::Dict(all)
            }
            _ => return Err(self.unexpected()),
        };
        Ok(Expr { line, kind })
    }
}

/// Whether something can be given a value.
fn assignable(e: &Expr) -> Result<()> {
    match &e.kind {
        Kind::Name(_) | Kind::Index(..) => Ok(()),
        Kind::Tuple(all) | Kind::List(all) if !all.is_empty() => {
            all.iter().try_for_each(assignable)
        }
        _ => Err(Fault::new(
            e.line,
            "only a name or an item in a list can be given a value",
        )),
    }
}

/// The names a function's body gives values to and does not call global.
fn locals(body: &[Stmt]) -> Vec<Rc<str>> {
    fn target(e: &Expr, out: &mut Vec<Rc<str>>) {
        match &e.kind {
            Kind::Name(n) => out.push(n.clone()),
            Kind::Tuple(all) | Kind::List(all) => all.iter().for_each(|e| target(e, out)),
            _ => {}
        }
    }
    fn walk(body: &[Stmt], out: &mut Vec<Rc<str>>, global: &mut Vec<Rc<str>>) {
        for s in body {
            match &s.kind {
                Do::Assign(targets, _) => targets.iter().for_each(|t| target(t, out)),
                Do::Change(t, ..) => target(t, out),
                Do::If(arms, last) => {
                    arms.iter().for_each(|(_, b)| walk(b, out, global));
                    walk(last, out, global);
                }
                Do::While(_, b) | Do::With(_, b) => walk(b, out, global),
                Do::For(t, _, b) => {
                    target(t, out);
                    walk(b, out, global);
                }
                Do::Def(d) => out.push(d.name.clone()),
                Do::Global(names) => global.extend(names.iter().cloned()),
                Do::Expr(_) | Do::Return(_) | Do::Break | Do::Continue | Do::Pass => {}
            }
        }
    }
    let (mut out, mut global) = (Vec::new(), Vec::new());
    walk(body, &mut out, &mut global);
    out.retain(|n| !global.contains(n));
    out.sort();
    out.dedup();
    out
}
