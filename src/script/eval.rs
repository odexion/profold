//! Running a script's tree. The interpreter knows the language and its
//! maths; everything about the molecule and the camera is the `Host`'s.
//!
//! A script can be anyone's, so it is held in: it can reach nothing but the
//! host, and every step, every byte and the time it takes are counted, so a
//! loop without an end stops with a message instead of taking the app along.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::lang::{Def, Do, Expr, Fault, Kind, Op, Piece, Stmt};

type Result<T> = std::result::Result<T, Fault>;
/// A message still without its line.
type Told<T> = std::result::Result<T, String>;

/// How much a script may do.
#[derive(Clone, Copy)]
pub struct Limits {
    pub steps: u64,
    /// Every byte its lists and text ever took, freed or not.
    pub bytes: usize,
    pub time: Duration,
    /// Calls and brackets inside one another.
    pub depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            steps: 20_000_000,
            bytes: 256 << 20,
            time: Duration::from_secs(20),
            depth: 2_000,
        }
    }
}

/// A list, a tuple or a dictionary by its place among all of them. They live
/// until the script ends, so nothing is counted and loops of them are no
/// trouble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At(u32);

#[derive(Clone, Debug)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(Rc<str>),
    /// A point or a direction, which adds up as one.
    Vec([f64; 3]),
    List(At),
    Tuple(At),
    Dict(At),
    Range(i64, i64, i64),
    Func(u32),
    Builtin(&'static str),
    /// A function of the host's.
    Host(&'static str),
    /// `math`, or `random`.
    Module(&'static str),
    /// What a `with` is given.
    Block(&'static str),
    Method(Box<Value>, Rc<str>),
}

/// What the script's words for the scene do.
pub trait Host {
    /// The host's functions, by name.
    fn functions(&self) -> &'static [&'static str];
    fn call(&mut self, core: &mut Core, name: &'static str, args: Args, line: usize)
        -> Told<Value>;
    /// A `with` block is entered, or a function called, and left.
    fn enter(&mut self, block: &'static str);
    fn leave(&mut self);
}

/// What a function is called with.
pub struct Args {
    pub name: String,
    placed: std::vec::IntoIter<Value>,
    named: Vec<(Rc<str>, Value)>,
    /// What it has been asked for so far, for saying what it takes.
    takes: Vec<&'static str>,
}

impl Args {
    /// The next argument, by its place or its name.
    pub fn take(&mut self, name: &'static str) -> Told<Option<Value>> {
        self.takes.push(name);
        let named = self.named.iter().position(|(n, _)| &**n == name);
        match (self.placed.next(), named) {
            (Some(_), Some(_)) => Err(format!("{}() is given “{name}” twice", self.name)),
            (Some(v), None) => Ok(Some(v)),
            (None, Some(i)) => Ok(Some(self.named.remove(i).1)),
            (None, None) => Ok(None),
        }
    }

    /// An argument given only by name.
    pub fn named(&mut self, name: &'static str) -> Option<Value> {
        self.takes.push(name);
        let i = self.named.iter().position(|(n, _)| &**n == name)?;
        Some(self.named.remove(i).1)
    }

    pub fn need(&mut self, name: &'static str) -> Told<Value> {
        self.take(name)?
            .ok_or_else(|| format!("{}() needs “{name}”", self.name))
    }

    /// Everything else given by place.
    pub fn rest(&mut self) -> Vec<Value> {
        self.placed.by_ref().collect()
    }

    /// Nothing may be left over.
    pub fn end(mut self) -> Told<()> {
        let takes = if self.takes.is_empty() {
            "nothing".to_string()
        } else {
            self.takes.join(", ")
        };
        if let Some((n, _)) = self.named.first() {
            return Err(format!("{}() has no “{n}”; it takes {takes}", self.name));
        }
        if self.placed.next().is_some() {
            return Err(format!(
                "{}() is given too much; it takes {takes}",
                self.name
            ));
        }
        Ok(())
    }
}

/// The part of the interpreter a host may use too: its lists, and what it
/// may still spend.
pub struct Core<'a> {
    items: Vec<Vec<Value>>,
    limits: Limits,
    steps: u64,
    bytes: usize,
    started: Instant,
    cancel: &'a AtomicBool,
    /// What `print` wrote.
    pub printed: Vec<String>,
    /// The state random numbers come from.
    seed: u64,
}

/// The most lines `print` keeps.
const PRINTED: usize = 500;

impl Core<'_> {
    /// Count `n` steps, and stop the script if it has taken too many, too
    /// long, or been told to.
    pub fn spend(&mut self, n: u64) -> Told<()> {
        let before = self.steps;
        self.steps += n;
        if self.steps > self.limits.steps {
            return Err("the script goes on too long; is there a loop that never ends?".into());
        }
        if before >> 10 != self.steps >> 10 || n > 1000 {
            self.check()?;
        }
        Ok(())
    }

    /// Stop if told to, or if the time is up.
    pub fn check(&self) -> Told<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        if self.started.elapsed() > self.limits.time {
            return Err(format!(
                "the script took over {} seconds to work out, and was stopped",
                self.limits.time.as_secs()
            ));
        }
        Ok(())
    }

    fn room(&mut self, bytes: usize) -> Told<()> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > self.limits.bytes {
            return Err("the script uses too much memory".into());
        }
        self.spend(bytes as u64 / 64)
    }

    fn put(&mut self, items: Vec<Value>) -> Told<At> {
        self.room(items.len() * std::mem::size_of::<Value>() + 64)?;
        self.items.push(items);
        Ok(At((self.items.len() - 1) as u32))
    }

    pub fn list(&mut self, items: Vec<Value>) -> Told<Value> {
        Ok(Value::List(self.put(items)?))
    }

    pub fn text(&mut self, s: impl Into<Rc<str>>) -> Told<Value> {
        let s = s.into();
        self.room(s.len() + 16)?;
        Ok(Value::Str(s))
    }

    pub fn items(&self, at: At) -> &[Value] {
        &self.items[at.0 as usize]
    }

    /// The next random number, from 0 up to 1: SplitMix64, so the same on
    /// every machine.
    pub fn random(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Everything in something that can be gone through.
    pub fn each(&mut self, v: &Value) -> Told<Vec<Value>> {
        let out = match v {
            Value::List(a) | Value::Tuple(a) => self.items(*a).to_vec(),
            Value::Dict(a) => self.items(*a).iter().step_by(2).cloned().collect(),
            Value::Vec(v) => v.map(Value::Num).to_vec(),
            Value::Str(s) => {
                let n = s.chars().count();
                self.room(n * 48)?;
                s.chars()
                    .map(|c| Value::Str(c.to_string().into()))
                    .collect()
            }
            Value::Range(from, to, step) => {
                let n = span(*from, *to, *step);
                self.room((n as usize).saturating_mul(std::mem::size_of::<Value>()))?;
                (0..n).map(|i| Value::Int(from + i * step)).collect()
            }
            v => return Err(format!("{} cannot be gone through", kind(v))),
        };
        self.spend(out.len() as u64)?;
        Ok(out)
    }

    pub fn show(&self, v: &Value) -> String {
        match v {
            Value::Str(s) => s.to_string(),
            v => {
                let mut out = String::new();
                self.write(v, 0, &mut out);
                out
            }
        }
    }

    fn write(&self, v: &Value, deep: usize, out: &mut String) {
        if deep > 6 || out.len() > 10_000 {
            out.push('…');
            return;
        }
        let mut all = |open: &str, close: &str, items: &[Value], pairs: bool| {
            out.push_str(open);
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(if pairs && i % 2 == 1 { ": " } else { ", " });
                }
                self.write(v, deep + 1, out);
            }
            out.push_str(close);
        };
        match v {
            Value::None => out.push_str("None"),
            Value::Bool(b) => out.push_str(if *b { "True" } else { "False" }),
            Value::Int(i) => out.push_str(&i.to_string()),
            Value::Num(n) => out.push_str(&float(*n)),
            Value::Str(s) => {
                out.push('\'');
                out.push_str(&s.replace('\\', "\\\\").replace('\'', "\\'"));
                out.push('\'');
            }
            Value::Vec(v) => {
                let [x, y, z] = v.map(|x| float((x * 1e3).round() / 1e3));
                out.push_str(&format!("vec({x}, {y}, {z})"));
            }
            Value::List(a) => all("[", "]", self.items(*a), false),
            Value::Tuple(a) if self.items(*a).len() == 1 => all("(", ",)", self.items(*a), false),
            Value::Tuple(a) => all("(", ")", self.items(*a), false),
            Value::Dict(a) => all("{", "}", self.items(*a), true),
            Value::Range(a, b, 1) => out.push_str(&format!("range({a}, {b})")),
            Value::Range(a, b, c) => out.push_str(&format!("range({a}, {b}, {c})")),
            Value::Func(_) => out.push_str("<function>"),
            Value::Builtin(n) | Value::Host(n) => out.push_str(&format!("<function {n}>")),
            Value::Module(n) => out.push_str(&format!("<module {n}>")),
            Value::Block(n) => out.push_str(&format!("<{n}>")),
            Value::Method(_, n) => out.push_str(&format!("<method {n}>")),
        }
    }

    pub fn truth(&self, v: &Value) -> bool {
        match v {
            Value::None => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Num(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::List(a) | Value::Tuple(a) | Value::Dict(a) => !self.items(*a).is_empty(),
            Value::Range(a, b, c) => span(*a, *b, *c) > 0,
            _ => true,
        }
    }

    fn same(&mut self, a: &Value, b: &Value, deep: usize) -> Told<bool> {
        self.spend(1)?;
        if deep > 50 {
            return Err("these are nested too deep to compare".into());
        }
        Ok(match (a, b) {
            (Value::None, Value::None) => true,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => {
                self.spend(a.len() as u64 / 64)?;
                a == b
            }
            (Value::Vec(a), Value::Vec(b)) => a == b,
            (Value::List(x), Value::List(y)) | (Value::Tuple(x), Value::Tuple(y)) => {
                if x == y {
                    return Ok(true);
                }
                let (x, y) = (self.items(*x).to_vec(), self.items(*y).to_vec());
                self.spend((x.len() + y.len()) as u64 / 4)?;
                if x.len() != y.len() {
                    return Ok(false);
                }
                for (a, b) in x.iter().zip(&y) {
                    if !self.same(a, b, deep + 1)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Dict(x), Value::Dict(y)) => x == y,
            (Value::Range(a, b, c), Value::Range(d, e, f)) => (a, b, c) == (d, e, f),
            (Value::Func(a), Value::Func(b)) => a == b,
            (Value::Builtin(a) | Value::Host(a), Value::Builtin(b) | Value::Host(b)) => a == b,
            _ => match (number(a), number(b)) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        })
    }

    fn order(&mut self, a: &Value, b: &Value, deep: usize) -> Told<std::cmp::Ordering> {
        self.spend(1)?;
        if let (Some(x), Some(y)) = (number(a), number(b)) {
            if let (Value::Int(a), Value::Int(b)) = (a, b) {
                return Ok(a.cmp(b));
            }
            return x
                .partial_cmp(&y)
                .ok_or_else(|| "one of these is not a number".into());
        }
        match (a, b) {
            (Value::Str(a), Value::Str(b)) => {
                self.spend(a.len().min(b.len()) as u64 / 64)?;
                Ok(a.cmp(b))
            }
            (Value::List(x), Value::List(y)) | (Value::Tuple(x), Value::Tuple(y)) if deep < 50 => {
                let (x, y) = (self.items(*x).to_vec(), self.items(*y).to_vec());
                self.spend((x.len() + y.len()) as u64 / 4)?;
                for (a, b) in x.iter().zip(&y) {
                    let o = self.order(a, b, deep + 1)?;
                    if o.is_ne() {
                        return Ok(o);
                    }
                }
                Ok(x.len().cmp(&y.len()))
            }
            _ => Err(format!("{} and {} have no order", kind(a), kind(b))),
        }
    }

    fn has(&mut self, inside: &Value, v: &Value) -> Told<bool> {
        match (inside, v) {
            (Value::Str(s), Value::Str(v)) => {
                self.spend(s.len() as u64 / 16)?;
                Ok(s.contains(&**v))
            }
            (Value::Range(a, b, c), Value::Int(v)) => Ok(span(*a, *b, *c) > 0
                && (v - a) % c == 0
                && (v - a) / c >= 0
                && (v - a) / c < span(*a, *b, *c)),
            _ => {
                for x in self.each(inside)? {
                    if self.same(&x, v, 0)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// Where in a dictionary a key's value is.
    fn key(&mut self, at: At, key: &Value) -> Told<Option<usize>> {
        for i in (0..self.items(at).len()).step_by(2) {
            let k = self.items(at)[i].clone();
            if self.same(&k, key, 0)? {
                return Ok(Some(i + 1));
            }
        }
        Ok(None)
    }

    fn set_key(&mut self, at: At, key: Value, v: Value) -> Told<()> {
        if matches!(key, Value::List(_) | Value::Dict(_)) {
            return Err(format!("{} cannot be a key", kind(&key)));
        }
        match self.key(at, &key)? {
            Some(i) => self.items[at.0 as usize][i] = v,
            None => {
                self.room(2 * std::mem::size_of::<Value>())?;
                self.items[at.0 as usize].extend([key, v]);
            }
        }
        Ok(())
    }

    fn index(&mut self, of: &Value, i: &Value) -> Told<Value> {
        if let Value::Dict(a) = of {
            return match self.key(*a, i)? {
                Some(k) => Ok(self.items(*a)[k].clone()),
                None => Err(format!("there is no key {}", self.quoted(i))),
            };
        }
        let Value::Int(i) = i else {
            return Err(format!("a place in {} is a whole number", kind(of)));
        };
        let out = match of {
            Value::List(a) | Value::Tuple(a) => {
                place(*i, self.items(*a).len()).map(|i| self.items(*a)[i].clone())
            }
            Value::Vec(v) => place(*i, 3).map(|i| Value::Num(v[i])),
            Value::Str(s) => {
                let n = s.chars().count();
                self.spend(n as u64 / 64)?;
                place(*i, n)
                    .and_then(|i| s.chars().nth(i))
                    .map(|c| Value::Str(c.to_string().into()))
            }
            Value::Range(a, b, c) => {
                place(*i, span(*a, *b, *c) as usize).map(|i| Value::Int(a + i as i64 * c))
            }
            v => return Err(format!("{} has no items", kind(v))),
        };
        out.ok_or_else(|| {
            format!(
                "there is no item {i}; it has {}",
                self.count(of).unwrap_or(0)
            )
        })
    }

    fn count(&self, v: &Value) -> Option<usize> {
        Some(match v {
            Value::List(a) | Value::Tuple(a) => self.items(*a).len(),
            Value::Dict(a) => self.items(*a).len() / 2,
            Value::Str(s) => s.chars().count(),
            Value::Vec(_) => 3,
            Value::Range(a, b, c) => span(*a, *b, *c) as usize,
            _ => return None,
        })
    }

    fn quoted(&self, v: &Value) -> String {
        let mut out = String::new();
        self.write(v, 0, &mut out);
        out
    }

    /// A point from a vector, or a list of three numbers.
    pub fn point(&self, v: &Value) -> Option<[f64; 3]> {
        match v {
            Value::Vec(v) => Some(*v),
            Value::List(a) | Value::Tuple(a) => match self.items(*a) {
                [x, y, z] => Some([number(x)?, number(y)?, number(z)?]),
                _ => None,
            },
            _ => None,
        }
    }

    fn binary(&mut self, op: Op, a: &Value, b: &Value) -> Told<Value> {
        use Value::{Int, List, Str, Tuple, Vec as V};
        let bad = || {
            Err(format!(
                "{} {} {} makes no sense",
                kind(a),
                op.sign(),
                kind(b)
            ))
        };
        // Whole numbers stay whole.
        let whole = |v: &Value| match v {
            Int(i) => Some(*i),
            Value::Bool(b) => Some(*b as i64),
            _ => None,
        };
        if let (Some(a), Some(b)) = (whole(a), whole(b)) {
            let out = match op {
                Op::Add => a.checked_add(b),
                Op::Sub => a.checked_sub(b),
                Op::Mul => a.checked_mul(b),
                Op::Floor | Op::Mod if b == 0 => return Err("this divides by zero".into()),
                Op::Floor => a.checked_div_euclid(b).map(|_| {
                    let q = a / b;
                    q - ((a % b != 0) && ((a < 0) != (b < 0))) as i64
                }),
                Op::Mod => a.checked_rem(b).map(|r| {
                    if r != 0 && (r < 0) != (b < 0) {
                        r + b
                    } else {
                        r
                    }
                }),
                Op::Pow if b >= 0 => u32::try_from(b).ok().and_then(|b| a.checked_pow(b)),
                _ => return self.floats(op, a as f64, b as f64),
            };
            return out.map(Int).ok_or_else(|| "the number is too large".into());
        }
        if let (Some(a), Some(b)) = (number(a), number(b)) {
            return self.floats(op, a, b);
        }
        match (op, a, b) {
            (Op::Add, Str(a), Str(b)) => self.text(format!("{a}{b}")),
            (Op::Add, List(x), List(y)) => {
                let all = [self.items(*x), self.items(*y)].concat();
                self.list(all)
            }
            (Op::Add, Tuple(x), Tuple(y)) => {
                let all = [self.items(*x), self.items(*y)].concat();
                Ok(Tuple(self.put(all)?))
            }
            (Op::Mul, Str(s), Int(n)) | (Op::Mul, Int(n), Str(s)) => {
                let n = (*n).max(0) as usize;
                self.room(s.len().saturating_mul(n))?;
                Ok(Str(s.repeat(n).into()))
            }
            (Op::Mul, List(x), Int(n)) | (Op::Mul, Int(n), List(x)) => {
                let n = (*n).max(0) as usize;
                let size = self.items(*x).len().saturating_mul(n);
                self.room(size.saturating_mul(std::mem::size_of::<Value>()))?;
                let one = self.items(*x);
                let all = (0..n).flat_map(|_| one.iter().cloned()).collect();
                self.list(all)
            }
            _ => {
                // With a point on one side, a list of three on the other
                // is a point too.
                let (p, q) = (self.point(a), self.point(b));
                let near = matches!(a, V(_)) || matches!(b, V(_));
                let out = match (op, p, q) {
                    (Op::Add, Some(p), Some(q)) if near => [0, 1, 2].map(|k| p[k] + q[k]),
                    (Op::Sub, Some(p), Some(q)) if near => [0, 1, 2].map(|k| p[k] - q[k]),
                    (Op::Mul, Some(p), None) if near => match number(b) {
                        Some(k) => p.map(|x| x * k),
                        None => return bad(),
                    },
                    (Op::Mul, None, Some(q)) if near => match number(a) {
                        Some(k) => q.map(|x| x * k),
                        None => return bad(),
                    },
                    (Op::Div, Some(p), None) if near => match number(b) {
                        Some(0.0) => return Err("this divides by zero".into()),
                        Some(k) => p.map(|x| x / k),
                        None => return bad(),
                    },
                    _ => return bad(),
                };
                vector(out)
            }
        }
    }

    fn floats(&mut self, op: Op, a: f64, b: f64) -> Told<Value> {
        let out = match op {
            Op::Add => a + b,
            Op::Sub => a - b,
            Op::Mul => a * b,
            Op::Div | Op::Floor | Op::Mod if b == 0.0 => return Err("this divides by zero".into()),
            Op::Div => a / b,
            Op::Floor => (a / b).floor(),
            Op::Mod => a - b * (a / b).floor(),
            _ => a.powf(b),
        };
        finite(out)
    }
}

/// How many steps a range takes.
fn span(from: i64, to: i64, step: i64) -> i64 {
    let (from, to, step) = (from as i128, to as i128, step as i128);
    let n = if step > 0 {
        (to - from + step - 1).div_euclid(step)
    } else {
        (from - to - step - 1).div_euclid(-step)
    };
    n.clamp(0, i64::MAX as i128) as i64
}

fn place(i: i64, len: usize) -> Option<usize> {
    let at = if i < 0 { i.checked_add(len as i64)? } else { i };
    (at >= 0 && at < len as i64).then_some(at as usize)
}

pub fn finite(v: f64) -> Told<Value> {
    if v.is_finite() {
        Ok(Value::Num(v))
    } else if v.is_nan() {
        Err("this has no answer".into())
    } else {
        Err("the number is too large".into())
    }
}

pub fn vector(v: [f64; 3]) -> Told<Value> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(Value::Vec(v))
    } else {
        Err("the number is too large".into())
    }
}

pub fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Num(n) => Some(*n),
        Value::Bool(b) => Some(*b as u8 as f64),
        _ => None,
    }
}

fn float(n: f64) -> String {
    // As Python writes it: 2.0, not 2.
    if n == n.trunc() && n.abs() < 1e16 {
        format!("{n:.1}")
    } else if n != 0.0 && !(1e-4..1e16).contains(&n.abs()) {
        format!("{n:e}")
    } else {
        n.to_string()
    }
}

/// What a value is, for messages.
pub fn kind(v: &Value) -> &'static str {
    match v {
        Value::None => "None",
        Value::Bool(_) => "True or False",
        Value::Int(_) | Value::Num(_) => "a number",
        Value::Str(_) => "text",
        Value::Vec(_) => "a point",
        Value::List(_) => "a list",
        Value::Tuple(_) => "a tuple",
        Value::Dict(_) => "a dictionary",
        Value::Range(..) => "a range",
        Value::Func(_) | Value::Builtin(_) | Value::Host(_) | Value::Method(..) => "a function",
        Value::Module(_) => "a module",
        Value::Block(_) => "a block for “with”",
    }
}

pub(super) const BUILTINS: &[&str] = &[
    "abs",
    "acos",
    "all",
    "any",
    "asin",
    "atan",
    "atan2",
    "bool",
    "ceil",
    "choice",
    "clamp",
    "cos",
    "cross",
    "degrees",
    "dict",
    "dot",
    "enumerate",
    "exp",
    "float",
    "floor",
    "hypot",
    "int",
    "len",
    "length",
    "lerp",
    "list",
    "log",
    "log10",
    "log2",
    "max",
    "min",
    "pow",
    "print",
    "radians",
    "randint",
    "range",
    "reversed",
    "round",
    "seed",
    "sin",
    "sorted",
    "sqrt",
    "str",
    "sum",
    "tan",
    "tuple",
    "uniform",
    "unit",
    "vec",
    "zip",
];

pub(super) const BLOCKS: &[&str] = &["together", "sequence"];

fn builtin(name: &str) -> Option<Value> {
    Some(match name {
        "pi" => Value::Num(std::f64::consts::PI),
        "tau" => Value::Num(std::f64::consts::TAU),
        "math" => Value::Module("math"),
        "random" => Value::Module("random"),
        _ => {
            if let Some(n) = BUILTINS.iter().find(|n| **n == name) {
                return Some(Value::Builtin(n));
            }
            Value::Block(BLOCKS.iter().find(|n| **n == name)?)
        }
    })
}

/// A function as it was made, with the names round it at that time.
struct Made {
    def: Rc<Def>,
    defaults: Vec<Option<Value>>,
    around: HashMap<Rc<str>, Value>,
}

/// The names in one call of a function.
struct Frame {
    names: HashMap<Rc<str>, Value>,
    func: u32,
}

enum Flow {
    On,
    Break,
    Continue,
    Return(Value),
}

pub struct Interp<'a, H: Host> {
    pub core: Core<'a>,
    pub host: H,
    globals: HashMap<Rc<str>, Value>,
    frames: Vec<Frame>,
    made: Vec<Made>,
    depth: usize,
}

impl<'a, H: Host> Interp<'a, H> {
    pub fn new(host: H, limits: Limits, cancel: &'a AtomicBool) -> Self {
        Interp {
            core: Core {
                items: Vec::new(),
                limits,
                steps: 0,
                bytes: 0,
                started: Instant::now(),
                cancel,
                printed: Vec::new(),
                seed: 0,
            },
            host,
            globals: HashMap::new(),
            frames: Vec::new(),
            made: Vec::new(),
            depth: 0,
        }
    }

    pub fn run(&mut self, body: &[Stmt]) -> Result<()> {
        self.block(body).map(|_| ())
    }

    fn block(&mut self, body: &[Stmt]) -> Result<Flow> {
        for s in body {
            match self.statement(s)? {
                Flow::On => {}
                f => return Ok(f),
            }
        }
        Ok(Flow::On)
    }

    fn deeper<T>(&mut self, line: usize, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > self.core.limits.depth {
            return Err(Fault::new(
                line,
                "the script calls itself too deep; is there a function that never stops calling itself?",
            ));
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn statement(&mut self, s: &Stmt) -> Result<Flow> {
        let at = |m: String| Fault::new(s.line, m);
        self.core.spend(1).map_err(at)?;
        match &s.kind {
            Do::Expr(e) => {
                self.eval(e)?;
            }
            Do::Assign(targets, value) => {
                let v = self.eval(value)?;
                for t in targets {
                    self.assign(t, v.clone())?;
                }
            }
            Do::Change(target, op, by) => {
                // The list and the place are worked out once.
                if let Kind::Index(of, i) = &target.kind {
                    let (of, i) = (self.eval(of)?, self.eval(i)?);
                    let old = self.core.index(&of, &i).map_err(at)?;
                    let by = self.eval(by)?;
                    let v = self.core.binary(*op, &old, &by).map_err(at)?;
                    self.set(&of, i, v).map_err(at)?;
                } else {
                    let old = self.eval(target)?;
                    let by = self.eval(by)?;
                    // `list += list` adds to the list itself.
                    if let (Op::Add, Value::List(a)) = (op, &old) {
                        let more = self.core.each(&by).map_err(at)?;
                        self.extend(*a, more).map_err(at)?;
                    } else {
                        let v = self.core.binary(*op, &old, &by).map_err(at)?;
                        self.assign(target, v)?;
                    }
                }
            }
            Do::If(arms, last) => {
                for (test, body) in arms {
                    let v = self.eval(test)?;
                    if self.core.truth(&v) {
                        return self.deeper(s.line, |i| i.block(body));
                    }
                }
                return self.deeper(s.line, |i| i.block(last));
            }
            Do::While(test, body) => loop {
                self.core.spend(1).map_err(at)?;
                let v = self.eval(test)?;
                if !self.core.truth(&v) {
                    break;
                }
                match self.deeper(s.line, |i| i.block(body))? {
                    Flow::Break => break,
                    f @ Flow::Return(_) => return Ok(f),
                    _ => {}
                }
            },
            Do::For(target, over, body) => {
                let over = self.eval(over)?;
                // A range is stepped through, not written out, so a long one
                // costs nothing until it is used.
                let (items, range) = match over {
                    Value::Range(a, b, c) => (Vec::new(), Some((a, c, span(a, b, c)))),
                    v => (self.core.each(&v).map_err(at)?, None),
                };
                let n = range.map_or(items.len() as i64, |r| r.2);
                for k in 0..n {
                    self.core.spend(1).map_err(at)?;
                    let v = match range {
                        Some((from, step, _)) => Value::Int(from + k * step),
                        None => items[k as usize].clone(),
                    };
                    self.assign(target, v)?;
                    match self.deeper(s.line, |i| i.block(body))? {
                        Flow::Break => break,
                        f @ Flow::Return(_) => return Ok(f),
                        _ => {}
                    }
                }
            }
            Do::Def(def) => {
                let v = self.make(def)?;
                self.name(&def.name, v);
            }
            Do::With(what, body) => {
                let block = match self.eval(what)? {
                    Value::Block(b) => b,
                    v => {
                        return Err(at(format!(
                            "“with” takes together() or sequence(), not {}",
                            kind(&v)
                        )))
                    }
                };
                self.host.enter(block);
                let flow = self.deeper(s.line, |i| i.block(body));
                self.host.leave();
                return flow;
            }
            Do::Return(v) => {
                return Ok(Flow::Return(match v {
                    Some(e) => self.eval(e)?,
                    None => Value::None,
                }))
            }
            Do::Break => return Ok(Flow::Break),
            Do::Continue => return Ok(Flow::Continue),
            Do::Global(_) | Do::Pass => {}
        }
        Ok(Flow::On)
    }

    fn make(&mut self, def: &Rc<Def>) -> Result<Value> {
        let mut defaults = Vec::with_capacity(def.params.len());
        for (_, d) in &def.params {
            defaults.push(d.as_ref().map(|e| self.eval(e)).transpose()?);
        }
        let index = self.made.len() as u32;
        let mut around = HashMap::new();
        if let Some(f) = self.frames.last() {
            let outer = &self.made[f.func as usize].around;
            let size = (outer.len() + f.names.len() + 4) * 96;
            self.core
                .room(size)
                .map_err(|m| Fault::new(def.body.first().map_or(1, |s| s.line), m))?;
            around.extend(outer.iter().map(|(k, v)| (k.clone(), v.clone())));
            around.extend(f.names.iter().map(|(k, v)| (k.clone(), v.clone())));
            // So that it can call itself.
            around.insert(def.name.clone(), Value::Func(index));
        }
        self.made.push(Made {
            def: def.clone(),
            defaults,
            around,
        });
        Ok(Value::Func(index))
    }

    /// Give a name a value where names go now.
    fn name(&mut self, name: &Rc<str>, v: Value) {
        if let Some(f) = self.frames.last_mut() {
            let def = &self.made[f.func as usize].def;
            let own = def.locals.contains(name) || def.params.iter().any(|(n, _)| n == name);
            if own || f.names.contains_key(name) {
                f.names.insert(name.clone(), v);
                return;
            }
        }
        self.globals.insert(name.clone(), v);
    }

    fn assign(&mut self, target: &Expr, v: Value) -> Result<()> {
        let at = |m: String| Fault::new(target.line, m);
        match &target.kind {
            Kind::Name(n) => self.name(n, v),
            Kind::Index(of, i) => {
                let (of, i) = (self.eval(of)?, self.eval(i)?);
                self.set(&of, i, v).map_err(at)?;
            }
            Kind::Tuple(all) | Kind::List(all) => {
                let items = self.core.each(&v).map_err(at)?;
                if items.len() != all.len() {
                    return Err(at(format!(
                        "{} names are given {} values",
                        all.len(),
                        items.len()
                    )));
                }
                for (t, v) in all.iter().zip(items) {
                    self.assign(t, v)?;
                }
            }
            _ => return Err(at("this cannot be given a value".into())),
        }
        Ok(())
    }

    fn set(&mut self, of: &Value, i: Value, v: Value) -> Told<()> {
        match of {
            Value::List(a) => {
                let Value::Int(i) = i else {
                    return Err("a place in a list is a whole number".into());
                };
                let n = self.core.items(*a).len();
                let i = place(i, n).ok_or(format!("there is no item {i}; it has {n}"))?;
                self.core.items[a.0 as usize][i] = v;
                Ok(())
            }
            Value::Dict(a) => self.core.set_key(*a, i, v),
            v => Err(format!("an item of {} cannot be changed", kind(v))),
        }
    }

    fn extend(&mut self, a: At, more: Vec<Value>) -> Told<()> {
        self.core
            .room(more.len() * std::mem::size_of::<Value>() * 2)?;
        self.core.items[a.0 as usize].extend(more);
        Ok(())
    }

    fn look_up(&mut self, name: &Rc<str>) -> Told<Value> {
        if let Some(f) = self.frames.last() {
            if let Some(v) = f.names.get(name) {
                return Ok(v.clone());
            }
            let made = &self.made[f.func as usize];
            if made.def.locals.contains(name) {
                return Err(format!(
                    "“{name}” has no value yet in this function; to use the one outside, write “global {name}” first"
                ));
            }
            if let Some(v) = made.around.get(name) {
                return Ok(v.clone());
            }
        }
        if let Some(v) = self.globals.get(name) {
            return Ok(v.clone());
        }
        if let Some(n) = self.host.functions().iter().find(|n| **n == &**name) {
            return Ok(Value::Host(n));
        }
        if let Some(v) = builtin(name) {
            return Ok(v);
        }
        // The name most like it, if one is close.
        let known = self
            .globals
            .keys()
            .map(|k| &**k)
            .chain(self.host.functions().iter().copied())
            .chain(BUILTINS.iter().copied())
            .chain(BLOCKS.iter().copied())
            .map(|k| (apart(k, name), k))
            .filter(|(d, k)| *d <= 1 + k.len() / 5)
            .min();
        Err(match known {
            Some((_, k)) => format!("there is no “{name}”; did you mean “{k}”?"),
            None => format!("there is no “{name}”"),
        })
    }

    fn eval(&mut self, e: &Expr) -> Result<Value> {
        self.deeper(e.line, |i| i.eval_inner(e))
    }

    fn eval_inner(&mut self, e: &Expr) -> Result<Value> {
        let at = |m: String| Fault::new(e.line, m);
        self.core.spend(1).map_err(at)?;
        Ok(match &e.kind {
            Kind::None => Value::None,
            Kind::Bool(b) => Value::Bool(*b),
            Kind::Int(i) => Value::Int(*i),
            Kind::Num(n) => Value::Num(*n),
            Kind::Str(s) => Value::Str(s.clone()),
            Kind::Format(parts) => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        Piece::Text(t) => out.push_str(t),
                        Piece::Value(e, spec) => {
                            let v = self.eval(e)?;
                            out.push_str(&self.format(&v, spec).map_err(at)?);
                        }
                    }
                }
                self.core.text(out).map_err(at)?
            }
            Kind::Name(n) => self.look_up(n).map_err(at)?,
            Kind::List(all) => {
                let items = self.all(all)?;
                self.core.list(items).map_err(at)?
            }
            Kind::Tuple(all) => {
                let items = self.all(all)?;
                Value::Tuple(self.core.put(items).map_err(at)?)
            }
            Kind::Dict(all) => {
                let a = self.core.put(Vec::new()).map_err(at)?;
                for (k, v) in all {
                    let (k, v) = (self.eval(k)?, self.eval(v)?);
                    self.core.set_key(a, k, v).map_err(at)?;
                }
                Value::Dict(a)
            }
            Kind::Each {
                item,
                target,
                over,
                when,
            } => {
                let over = self.eval(over)?;
                let over = self.core.each(&over).map_err(at)?;
                // Its name is its own: whatever had it before has it after.
                let mut names = Vec::new();
                names_of(target, &mut names);
                let before: Vec<_> = names.iter().map(|n| self.swap(n, None)).collect();
                let mut out = Vec::new();
                let done = (|| {
                    for v in over {
                        self.assign_here(target, v)?;
                        if let Some(w) = when {
                            let v = self.eval(w)?;
                            if !self.core.truth(&v) {
                                continue;
                            }
                        }
                        out.push(self.eval(item)?);
                    }
                    Ok(())
                })();
                for (n, v) in names.iter().zip(before) {
                    self.swap(n, v);
                }
                done?;
                self.core.list(out).map_err(at)?
            }
            Kind::Not(a) => {
                let v = self.eval(a)?;
                Value::Bool(!self.core.truth(&v))
            }
            Kind::Minus(a) => match self.eval(a)? {
                Value::Int(i) => Value::Int(
                    i.checked_neg()
                        .ok_or(at("the number is too large".into()))?,
                ),
                Value::Num(n) => Value::Num(-n),
                Value::Vec(v) => Value::Vec(v.map(|x| -x)),
                v => return Err(at(format!("{} has no minus", kind(&v)))),
            },
            Kind::Plus(a) => match self.eval(a)? {
                v @ (Value::Int(_) | Value::Num(_) | Value::Vec(_)) => v,
                v => return Err(at(format!("{} has no plus", kind(&v)))),
            },
            Kind::Binary(op, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                self.core.binary(*op, &a, &b).map_err(at)?
            }
            Kind::Compare(a, rest) => {
                let mut a = self.eval(a)?;
                for (op, b) in rest {
                    let b = self.eval(b)?;
                    if !self.compare(*op, &a, &b).map_err(at)? {
                        return Ok(Value::Bool(false));
                    }
                    a = b;
                }
                Value::Bool(true)
            }
            Kind::And(a, b) => {
                let v = self.eval(a)?;
                if self.core.truth(&v) {
                    self.eval(b)?
                } else {
                    v
                }
            }
            Kind::Or(a, b) => {
                let v = self.eval(a)?;
                if self.core.truth(&v) {
                    v
                } else {
                    self.eval(b)?
                }
            }
            Kind::Choose(test, a, b) => {
                let v = self.eval(test)?;
                self.eval(if self.core.truth(&v) { a } else { b })?
            }
            Kind::Index(of, i) => {
                let (of, i) = (self.eval(of)?, self.eval(i)?);
                self.core.index(&of, &i).map_err(at)?
            }
            Kind::Slice(of, parts) => {
                let of = self.eval(of)?;
                let mut ends = [None; 3];
                for (e, p) in ends.iter_mut().zip(parts) {
                    if let Some(p) = p {
                        *e = match self.eval(p)? {
                            Value::Int(i) => Some(i),
                            Value::None => None,
                            _ => return Err(at("a place in a list is a whole number".into())),
                        };
                    }
                }
                self.slice(&of, ends).map_err(at)?
            }
            Kind::Attr(of, name) => match self.eval(of)? {
                Value::Module(m) => {
                    let found = match (&**name, m) {
                        ("e", "math") => Some(Value::Num(std::f64::consts::E)),
                        ("random", "random") => Some(Value::Module("random")),
                        _ => builtin(name),
                    };
                    found.ok_or_else(|| at(format!("there is no “{m}.{name}” here")))?
                }
                Value::Vec(v) if matches!(&**name, "x" | "y" | "z") => {
                    Value::Num(v[(name.as_bytes()[0] - b'x') as usize])
                }
                v @ (Value::Str(_) | Value::List(_) | Value::Dict(_)) => {
                    Value::Method(Box::new(v), name.clone())
                }
                v => return Err(at(format!("{} has no “{name}”", kind(&v)))),
            },
            Kind::Lambda(def) => self.make(def)?,
            Kind::Call(f, args) => {
                let f = self.eval(f)?;
                let mut placed = Vec::new();
                let mut named: Vec<(Rc<str>, Value)> = Vec::new();
                for (n, e) in args {
                    let v = self.eval(e)?;
                    match n {
                        Some(n) if named.iter().any(|(m, _)| m == n) => {
                            return Err(at(format!("“{n}” is given twice")))
                        }
                        Some(n) => named.push((n.clone(), v)),
                        None => placed.push(v),
                    }
                }
                return self.call(&f, placed, named, e.line);
            }
        })
    }

    /// Take a name's value away where it is now, or put one back.
    fn swap(&mut self, name: &Rc<str>, v: Option<Value>) -> Option<Value> {
        let names = match self.frames.last_mut() {
            Some(f) => &mut f.names,
            None => &mut self.globals,
        };
        match v {
            Some(v) => names.insert(name.clone(), v),
            None => names.remove(name),
        }
    }

    /// As `assign`, for the names of a list's own `for`.
    fn assign_here(&mut self, target: &Expr, v: Value) -> Result<()> {
        if let Kind::Name(n) = &target.kind {
            self.swap(n, Some(v));
            return Ok(());
        }
        // Each name is put in place first, so that it is this one's.
        let mut names = Vec::new();
        names_of(target, &mut names);
        for n in &names {
            self.swap(n, Some(Value::None));
        }
        self.assign(target, v)
    }

    fn all(&mut self, all: &[Expr]) -> Result<Vec<Value>> {
        all.iter().map(|e| self.eval(e)).collect()
    }

    fn compare(&mut self, op: Op, a: &Value, b: &Value) -> Told<bool> {
        Ok(match op {
            Op::Eq => self.core.same(a, b, 0)?,
            Op::Ne => !self.core.same(a, b, 0)?,
            Op::Is | Op::IsNot => {
                let same = std::mem::discriminant(a) == std::mem::discriminant(b)
                    && self.core.same(a, b, 0)?;
                same == (op == Op::Is)
            }
            Op::In => self.core.has(b, a)?,
            Op::NotIn => !self.core.has(b, a)?,
            _ => {
                let o = self.core.order(a, b, 0)?;
                match op {
                    Op::Lt => o.is_lt(),
                    Op::Le => o.is_le(),
                    Op::Gt => o.is_gt(),
                    _ => o.is_ge(),
                }
            }
        })
    }

    fn slice(&mut self, of: &Value, [from, to, step]: [Option<i64>; 3]) -> Told<Value> {
        let step = step.unwrap_or(1);
        if step == 0 {
            return Err("a list cannot be gone through in steps of nothing".into());
        }
        let items = match of {
            Value::Vec(_) | Value::Dict(_) => return Err(format!("{} has no parts", kind(of))),
            v => self.core.each(v)?,
        };
        let n = items.len() as i64;
        let (low, high) = if step > 0 { (0, n) } else { (-1, n - 1) };
        let end = |v: Option<i64>, or: i64| match v {
            None => or,
            Some(i) if i < 0 => i.saturating_add(n).clamp(low, high),
            Some(i) => i.clamp(low, high),
        };
        let (from, to) = if step > 0 {
            (end(from, 0), end(to, n))
        } else {
            (end(from, n - 1), end(to, -1))
        };
        let picked: Vec<Value> = (0..span(from, to, step))
            .map(|k| items[(from + k * step) as usize].clone())
            .collect();
        match of {
            Value::Str(_) => {
                let s: String = picked.iter().map(|v| self.core.show(v)).collect();
                self.core.text(s)
            }
            Value::Tuple(_) => Ok(Value::Tuple(self.core.put(picked)?)),
            _ => self.core.list(picked),
        }
    }

    /// A value as an f-string writes it: `.2f`, `d`, a width before either.
    fn format(&mut self, v: &Value, spec: &str) -> Told<String> {
        if spec.is_empty() {
            return Ok(self.core.show(v));
        }
        let bad = || format!("“{spec}” is no way to write {}", kind(v));
        let (digits, last) = match spec.char_indices().next_back() {
            Some((i, c)) if c.is_alphabetic() || c == '%' => (&spec[..i], Some(c)),
            _ => (spec, None),
        };
        let (zero, digits) = match digits.strip_prefix('0') {
            Some(d) if !d.is_empty() && !d.starts_with('.') => (true, d),
            _ => (false, digits),
        };
        let (width, places) = digits
            .split_once('.')
            .map_or((digits, None), |(w, p)| (w, Some(p)));
        let small = |t: &str| {
            t.parse::<usize>()
                .ok()
                .filter(|n| *n <= 200)
                .ok_or_else(bad)
        };
        let width = if width.is_empty() { 0 } else { small(width)? };
        let places = places.map(small).transpose()?;
        let out = match (last, number(v)) {
            (Some('f'), Some(n)) => format!("{n:.*}", places.unwrap_or(6)),
            (Some('%'), Some(n)) => format!("{:.*}%", places.unwrap_or(6), n * 100.0),
            (Some('d'), Some(_)) if matches!(v, Value::Int(_)) => self.core.show(v),
            (None, Some(n)) if places.is_some() => format!("{n:.*}", places.unwrap()),
            (None | Some('s'), _) => self.core.show(v),
            _ => return Err(bad()),
        };
        let fill = width.saturating_sub(out.chars().count());
        Ok(match (zero, number(v)) {
            (true, Some(_)) => match out.strip_prefix('-') {
                Some(o) => format!("-{}{o}", "0".repeat(fill)),
                None => "0".repeat(fill) + &out,
            },
            (_, Some(_)) => " ".repeat(fill) + &out,
            _ => out + &" ".repeat(fill),
        })
    }

    fn call(
        &mut self,
        f: &Value,
        placed: Vec<Value>,
        named: Vec<(Rc<str>, Value)>,
        line: usize,
    ) -> Result<Value> {
        let at = |m: String| Fault::new(line, m);
        let args = |name: &str| Args {
            name: name.to_string(),
            placed: Vec::new().into_iter(),
            named: Vec::new(),
            takes: Vec::new(),
        };
        let fill = |mut a: Args, placed: Vec<Value>, named| {
            a.placed = placed.into_iter();
            a.named = named;
            a
        };
        match f {
            Value::Func(i) => self.call_made(*i, placed, named, line),
            Value::Host(name) => {
                let a = fill(args(name), placed, named);
                self.host.call(&mut self.core, name, a, line).map_err(at)
            }
            Value::Builtin(name) => {
                let a = fill(args(name), placed, named);
                self.builtin(name, a, line)
            }
            // `random()` as well as `random.random()`.
            Value::Module("random") if placed.is_empty() && named.is_empty() => {
                Ok(Value::Num(self.core.random()))
            }
            Value::Block(name) if placed.is_empty() && named.is_empty() => Ok(Value::Block(name)),
            Value::Method(of, name) => {
                let a = fill(args(name), placed, named);
                self.method(of, name, a, line)
            }
            v => Err(at(format!("{} cannot be called", kind(v)))),
        }
    }

    fn call_made(
        &mut self,
        index: u32,
        placed: Vec<Value>,
        named: Vec<(Rc<str>, Value)>,
        line: usize,
    ) -> Result<Value> {
        let at = |m: String| Fault::new(line, m);
        let made = &self.made[index as usize];
        let def = made.def.clone();
        let defaults = made.defaults.clone();
        let mut args = Args {
            name: def.name.to_string(),
            placed: placed.into_iter(),
            named,
            takes: Vec::new(),
        };
        let mut names = HashMap::with_capacity(def.params.len() + def.locals.len());
        for ((name, _), default) in def.params.iter().zip(defaults) {
            let by_name = args.named.iter().position(|(n, _)| n == name);
            let v = match (args.placed.next(), by_name) {
                (Some(_), Some(_)) => {
                    return Err(at(format!("{}() is given “{name}” twice", def.name)))
                }
                (Some(v), None) => v,
                (None, Some(i)) => args.named.remove(i).1,
                (None, None) => {
                    default.ok_or_else(|| at(format!("{}() needs “{name}”", def.name)))?
                }
            };
            names.insert(name.clone(), v);
        }
        let takes = || {
            let all: Vec<&str> = def.params.iter().map(|(n, _)| &**n).collect();
            if all.is_empty() {
                "nothing".to_string()
            } else {
                all.join(", ")
            }
        };
        if let Some((n, _)) = args.named.first() {
            return Err(at(format!(
                "{}() has no “{n}”; it takes {}",
                def.name,
                takes()
            )));
        }
        if args.placed.next().is_some() {
            return Err(at(format!(
                "{}() is given too much; it takes {}",
                def.name,
                takes()
            )));
        }
        self.frames.push(Frame { names, func: index });
        self.host.enter("call");
        let out = self.deeper(line, |i| i.block(&def.body));
        self.host.leave();
        self.frames.pop();
        Ok(match out? {
            Flow::Return(v) => v,
            _ => Value::None,
        })
    }

    fn method(&mut self, of: &Value, name: &str, mut a: Args, line: usize) -> Result<Value> {
        let at = |m: String| Fault::new(line, m);
        let missing = || Err(at(format!("{} has no “{name}”", kind(of))));
        let out = (|| -> Told<Option<Value>> {
            Ok(Some(match of {
                Value::List(l) => {
                    let slot = l.0 as usize;
                    match name {
                        "append" => {
                            let v = a.need("item")?;
                            a.end()?;
                            self.extend(*l, vec![v])?;
                            Value::None
                        }
                        "extend" => {
                            let v = a.need("items")?;
                            a.end()?;
                            let more = self.core.each(&v)?;
                            self.extend(*l, more)?;
                            Value::None
                        }
                        "insert" => {
                            let (i, v) = (a.need("place")?, a.need("item")?);
                            a.end()?;
                            let n = self.core.items[slot].len();
                            let Value::Int(i) = i else {
                                return Err("a place in a list is a whole number".into());
                            };
                            let i = if i < 0 { i.saturating_add(n as i64) } else { i };
                            self.core.room(std::mem::size_of::<Value>() * 2)?;
                            self.core.spend(n as u64 / 16)?;
                            self.core.items[slot].insert(i.clamp(0, n as i64) as usize, v);
                            Value::None
                        }
                        "pop" => {
                            let i = a.take("place")?.unwrap_or(Value::Int(-1));
                            a.end()?;
                            let v = self.core.index(of, &i)?;
                            let n = self.core.items[slot].len();
                            self.core.spend(n as u64 / 16)?;
                            if let Value::Int(i) = i {
                                self.core.items[slot].remove(place(i, n).unwrap());
                            }
                            v
                        }
                        "clear" => {
                            a.end()?;
                            self.core.items[slot].clear();
                            Value::None
                        }
                        "copy" => {
                            a.end()?;
                            let all = self.core.items[slot].clone();
                            self.core.list(all)?
                        }
                        "reverse" => {
                            a.end()?;
                            let n = self.core.items[slot].len();
                            self.core.spend(n as u64 / 16)?;
                            self.core.items[slot].reverse();
                            Value::None
                        }
                        "index" | "count" => {
                            let v = a.need("item")?;
                            a.end()?;
                            let mut found = Vec::new();
                            for (i, x) in self.core.each(of)?.iter().enumerate() {
                                if self.core.same(x, &v, 0)? {
                                    found.push(i as i64);
                                }
                            }
                            if name == "count" {
                                Value::Int(found.len() as i64)
                            } else {
                                Value::Int(*found.first().ok_or("it is not in the list")?)
                            }
                        }
                        // Sorting may call the script, so it is done apart.
                        "sort" => return Ok(None),
                        _ => return Ok(None),
                    }
                }
                Value::Dict(d) => match name {
                    "get" => {
                        let (k, or) = (a.need("key")?, a.take("default")?);
                        a.end()?;
                        match self.core.key(*d, &k)? {
                            Some(i) => self.core.items(*d)[i].clone(),
                            None => or.unwrap_or(Value::None),
                        }
                    }
                    "keys" | "values" => {
                        a.end()?;
                        let skip = (name == "values") as usize;
                        let all = self
                            .core
                            .items(*d)
                            .iter()
                            .skip(skip)
                            .step_by(2)
                            .cloned()
                            .collect();
                        self.core.list(all)?
                    }
                    "items" => {
                        a.end()?;
                        let all = self.core.items(*d).to_vec();
                        let mut out = Vec::new();
                        for pair in all.chunks(2) {
                            out.push(Value::Tuple(self.core.put(pair.to_vec())?));
                        }
                        self.core.list(out)?
                    }
                    _ => return Ok(None),
                },
                Value::Str(s) => {
                    self.core.spend(s.len() as u64 / 16)?;
                    let text = |v: Value| match v {
                        Value::Str(s) => Ok(s),
                        v => Err(format!("{name}() takes text, not {}", kind(&v))),
                    };
                    match name {
                        "upper" | "lower" | "title" | "capitalize" => {
                            a.end()?;
                            let first = |w: &str| {
                                let mut c = w.chars();
                                c.next().map_or(String::new(), |f| {
                                    f.to_uppercase().collect::<String>()
                                        + &c.as_str().to_lowercase()
                                })
                            };
                            let out = match name {
                                "upper" => s.to_uppercase(),
                                "lower" => s.to_lowercase(),
                                "title" => s.split(' ').map(first).collect::<Vec<_>>().join(" "),
                                _ => first(s),
                            };
                            self.core.text(out)?
                        }
                        "strip" => {
                            a.end()?;
                            self.core.text(s.trim())?
                        }
                        "startswith" | "endswith" => {
                            let with = text(a.need("text")?)?;
                            a.end()?;
                            Value::Bool(if name == "startswith" {
                                s.starts_with(&*with)
                            } else {
                                s.ends_with(&*with)
                            })
                        }
                        "replace" => {
                            let (old, new) = (text(a.need("old")?)?, text(a.need("new")?)?);
                            a.end()?;
                            let n = s.matches(&*old).count();
                            self.core.room(n.saturating_mul(new.len()) + s.len())?;
                            self.core.text(s.replace(&*old, &new))?
                        }
                        "split" => {
                            let by = a.take("by")?.map(text).transpose()?;
                            a.end()?;
                            let parts: Vec<Value> = match by {
                                Some(by) if by.is_empty() => {
                                    return Err("split() takes some text to split at".into())
                                }
                                Some(by) => s
                                    .split(&*by)
                                    .map(|p| Value::Str(p.to_string().into()))
                                    .collect(),
                                None => s
                                    .split_whitespace()
                                    .map(|p| Value::Str(p.to_string().into()))
                                    .collect(),
                            };
                            self.core.room(parts.len() * 24 + s.len())?;
                            self.core.list(parts)?
                        }
                        "join" => {
                            let v = a.need("items")?;
                            a.end()?;
                            let mut all = Vec::new();
                            let mut size = 0;
                            for v in self.core.each(&v)? {
                                let t = text(v)?;
                                size += t.len() + s.len();
                                all.push(t);
                            }
                            self.core.room(size)?;
                            let all: Vec<&str> = all.iter().map(|t| &**t).collect();
                            self.core.text(all.join(s))?
                        }
                        "find" | "count" => {
                            let t = text(a.need("text")?)?;
                            a.end()?;
                            Value::Int(if name == "count" {
                                s.matches(&*t).count() as i64
                            } else {
                                s.find(&*t).map_or(-1, |i| s[..i].chars().count() as i64)
                            })
                        }
                        _ => return Ok(None),
                    }
                }
                _ => return Ok(None),
            }))
        })()
        .map_err(at)?;
        match (out, of) {
            (Some(v), _) => Ok(v),
            (None, Value::List(l)) if name == "sort" => {
                // `a` was not touched: the closure returns before it.
                let sorted = self.sorted(of, Vec::new(), line)?;
                self.core.items[l.0 as usize] = sorted;
                Ok(Value::None)
            }
            _ => missing(),
        }
    }

    /// In order, by a `key` and turned round if asked, equals as they were.
    fn sorted(
        &mut self,
        of: &Value,
        named: Vec<(Rc<str>, Value)>,
        line: usize,
    ) -> Result<Vec<Value>> {
        let at = |m: String| Fault::new(line, m);
        let (mut key, mut back) = (None, false);
        for (n, v) in named {
            match &*n {
                "key" => key = Some(v),
                "reverse" => back = self.core.truth(&v),
                _ => {
                    return Err(at(format!(
                        "sorted() has no “{n}”; it takes items, key, reverse"
                    )))
                }
            }
        }
        let items = self.core.each(of).map_err(at)?;
        let mut keyed = Vec::with_capacity(items.len());
        for v in items {
            let k = match &key {
                Some(f) => self.call(f, vec![v.clone()], Vec::new(), line)?,
                None => v.clone(),
            };
            keyed.push((k, v));
        }
        let mut fault = None;
        keyed.sort_by(|a, b| {
            if fault.is_some() {
                return std::cmp::Ordering::Equal;
            }
            let o = self.core.order(&a.0, &b.0, 0).unwrap_or_else(|m| {
                fault = Some(m);
                std::cmp::Ordering::Equal
            });
            if back {
                o.reverse()
            } else {
                o
            }
        });
        match fault {
            Some(m) => Err(at(m)),
            None => Ok(keyed.into_iter().map(|(_, v)| v).collect()),
        }
    }

    fn builtin(&mut self, name: &'static str, mut a: Args, line: usize) -> Result<Value> {
        let at = |m: String| Fault::new(line, m);
        if name == "sorted" {
            let of = a.need("items").map_err(at)?;
            if a.placed.next().is_some() {
                return Err(at("sorted() takes “key” and “reverse” by name".into()));
            }
            let named = std::mem::take(&mut a.named);
            let all = self.sorted(&of, named, line)?;
            return self.core.list(all).map_err(at);
        }
        if (name == "min" || name == "max") && a.named.iter().any(|(n, _)| &**n == "key") {
            let of = match a.rest() {
                mut one if one.len() == 1 => one.pop().unwrap(),
                all => self.core.list(all).map_err(at)?,
            };
            let named = std::mem::take(&mut a.named);
            let mut all = self.sorted(&of, named, line)?;
            let v = if name == "min" {
                (!all.is_empty()).then(|| all.swap_remove(0))
            } else {
                all.pop()
            };
            return v.ok_or_else(|| at(format!("{name}() of nothing")));
        }
        self.maths(name, a).map_err(at)
    }

    fn maths(&mut self, name: &'static str, mut a: Args) -> Told<Value> {
        let core = &mut self.core;
        let num = |v: &Value| {
            number(v).ok_or_else(|| format!("{name}() takes a number, not {}", kind(v)))
        };
        let point = |core: &Core, v: &Value| {
            core.point(v)
                .ok_or_else(|| format!("{name}() takes a point, not {}", kind(v)))
        };
        let one: Option<fn(f64) -> f64> = match name {
            "sin" => Some(f64::sin),
            "cos" => Some(f64::cos),
            "tan" => Some(f64::tan),
            "asin" => Some(f64::asin),
            "acos" => Some(f64::acos),
            "atan" => Some(f64::atan),
            "exp" => Some(f64::exp),
            "log10" => Some(f64::log10),
            "log2" => Some(f64::log2),
            "sqrt" => Some(f64::sqrt),
            "degrees" => Some(f64::to_degrees),
            "radians" => Some(f64::to_radians),
            _ => None,
        };
        if let Some(f) = one {
            let x = num(&a.need("x")?)?;
            a.end()?;
            return finite(f(x));
        }
        match name {
            "print" => {
                let all = a.rest();
                a.end()?;
                let line: Vec<String> = all.iter().map(|v| core.show(v)).collect();
                let mut line = line.join(" ");
                if core.printed.len() == PRINTED {
                    core.printed.push("… and no more is shown".into());
                }
                if core.printed.len() < PRINTED {
                    if line.len() > 2000 {
                        line = line.chars().take(2000).chain(['…']).collect();
                    }
                    core.room(line.len())?;
                    core.printed.push(line);
                }
                Ok(Value::None)
            }
            "vec" => {
                let first = a.need("x")?;
                let v = match (core.point(&first), a.take("y")?, a.take("z")?) {
                    (Some(p), None, None) => p,
                    (_, Some(y), Some(z)) => [num(&first)?, num(&y)?, num(&z)?],
                    _ => return Err("vec() takes three numbers".into()),
                };
                a.end()?;
                vector(v)
            }
            "dot" | "cross" | "length" | "unit" => {
                let p = point(core, &a.need("a")?)?;
                let dot = |p: [f64; 3], q: [f64; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
                if name == "length" || name == "unit" {
                    a.end()?;
                    let l = dot(p, p).sqrt();
                    if name == "length" {
                        return finite(l);
                    }
                    if l < 1e-12 {
                        return Err("unit() of no direction at all".into());
                    }
                    return vector(p.map(|x| x / l));
                }
                let q = point(core, &a.need("b")?)?;
                a.end()?;
                if name == "dot" {
                    return finite(dot(p, q));
                }
                vector([
                    p[1] * q[2] - p[2] * q[1],
                    p[2] * q[0] - p[0] * q[2],
                    p[0] * q[1] - p[1] * q[0],
                ])
            }
            "lerp" => {
                let (x, y, t) = (a.need("a")?, a.need("b")?, num(&a.need("t")?)?);
                a.end()?;
                match (number(&x), number(&y)) {
                    (Some(x), Some(y)) => finite(x + (y - x) * t),
                    _ => {
                        let (x, y) = (point(core, &x)?, point(core, &y)?);
                        vector([0, 1, 2].map(|k| x[k] + (y[k] - x[k]) * t))
                    }
                }
            }
            "clamp" => {
                let (v, lo, hi) = (a.need("x")?, a.need("low")?, a.need("high")?);
                a.end()?;
                let (x, l, h) = (num(&v)?, num(&lo)?, num(&hi)?);
                Ok(if x < l {
                    lo
                } else if x > h {
                    hi
                } else {
                    v
                })
            }
            "log" => {
                let x = num(&a.need("x")?)?;
                let base = a.take("base")?.map(|v| num(&v)).transpose()?;
                a.end()?;
                finite(base.map_or(x.ln(), |b| x.ln() / b.ln()))
            }
            "atan2" | "pow" | "hypot" => {
                let (x, y) = (a.need("x")?, a.need("y")?);
                a.end()?;
                if name == "pow" {
                    return core.binary(Op::Pow, &x, &y);
                }
                let (x, y) = (num(&x)?, num(&y)?);
                finite(if name == "atan2" {
                    x.atan2(y)
                } else {
                    x.hypot(y)
                })
            }
            "abs" => {
                let v = a.need("x")?;
                a.end()?;
                match v {
                    Value::Int(i) => Ok(Value::Int(
                        i.checked_abs().ok_or("the number is too large")?,
                    )),
                    v => Ok(Value::Num(num(&v)?.abs())),
                }
            }
            "floor" | "ceil" | "int" | "round" => {
                let v = a.need("x")?;
                let places = if name == "round" {
                    a.take("places")?
                } else {
                    None
                };
                a.end()?;
                let x = match &v {
                    Value::Int(_) if places.is_none() => return Ok(v),
                    Value::Str(s) if name == "int" => {
                        return s
                            .trim()
                            .parse()
                            .map(Value::Int)
                            .map_err(|_| format!("“{s}” is not a whole number"))
                    }
                    v => num(v)?,
                };
                if let Some(p) = places {
                    let k = 10f64.powf(num(&p)?.clamp(-15.0, 15.0));
                    return finite((x * k).round_ties_even() / k);
                }
                let x = match name {
                    "floor" => x.floor(),
                    "ceil" => x.ceil(),
                    "int" => x.trunc(),
                    _ => x.round_ties_even(),
                };
                if x.abs() > 9e18 {
                    return Err("the number is too large".into());
                }
                Ok(Value::Int(x as i64))
            }
            "float" => {
                let v = a.need("x")?;
                a.end()?;
                match &v {
                    Value::Str(s) => finite(
                        s.trim()
                            .parse()
                            .map_err(|_| format!("“{s}” is not a number"))?,
                    ),
                    v => Ok(Value::Num(num(v)?)),
                }
            }
            "str" => {
                let v = a.need("x")?;
                a.end()?;
                let s = core.show(&v);
                core.text(s)
            }
            "bool" => {
                let v = a.need("x")?;
                a.end()?;
                Ok(Value::Bool(core.truth(&v)))
            }
            "len" => {
                let v = a.need("of")?;
                a.end()?;
                core.count(&v)
                    .map(|n| Value::Int(n as i64))
                    .ok_or_else(|| format!("{} has no length; length() is a vector's", kind(&v)))
            }
            "range" => {
                let whole = |v: Value| match v {
                    Value::Int(i) => Ok(i),
                    v => Err(format!(
                        "range() takes whole numbers, not {}",
                        core.show(&v)
                    )),
                };
                let first = whole(a.need("start")?)?;
                let stop = a.take("stop")?.map(whole).transpose()?;
                let step = a.take("step")?.map(whole).transpose()?.unwrap_or(1);
                a.end()?;
                if step == 0 {
                    return Err("range() cannot go in steps of nothing".into());
                }
                let (from, to) = stop.map_or((0, first), |s| (first, s));
                Ok(Value::Range(from, to, step))
            }
            "list" | "tuple" | "reversed" => {
                let mut all = match a.take("items")? {
                    Some(v) => core.each(&v)?,
                    None if name == "reversed" => return Err("reversed() needs “items”".into()),
                    None => Vec::new(),
                };
                a.end()?;
                if name == "reversed" {
                    all.reverse();
                }
                if name == "tuple" {
                    return Ok(Value::Tuple(core.put(all)?));
                }
                core.list(all)
            }
            "dict" => {
                let named = std::mem::take(&mut a.named);
                a.end()?;
                let mut all = Vec::new();
                for (k, v) in named {
                    all.extend([Value::Str(k), v]);
                }
                Ok(Value::Dict(core.put(all)?))
            }
            "enumerate" => {
                let v = a.need("items")?;
                let from = match a.take("start")? {
                    None => 0,
                    Some(Value::Int(i)) => i,
                    Some(_) => return Err("enumerate() starts at a whole number".into()),
                };
                a.end()?;
                let mut out = Vec::new();
                for (i, v) in core.each(&v)?.into_iter().enumerate() {
                    out.push(Value::Tuple(
                        core.put(vec![Value::Int(from + i as i64), v])?,
                    ));
                }
                core.list(out)
            }
            "zip" => {
                let mut lists = Vec::new();
                for v in a.rest() {
                    lists.push(core.each(&v)?);
                }
                a.end()?;
                let n = lists.iter().map(Vec::len).min().unwrap_or(0);
                let mut out = Vec::new();
                for i in 0..n {
                    let row = lists.iter().map(|l| l[i].clone()).collect();
                    out.push(Value::Tuple(core.put(row)?));
                }
                core.list(out)
            }
            "sum" => {
                let v = a.need("items")?;
                let mut total = a.take("start")?;
                a.end()?;
                for x in core.each(&v)? {
                    total = Some(match total {
                        None => x,
                        Some(t) => core.binary(Op::Add, &t, &x)?,
                    });
                }
                Ok(total.unwrap_or(Value::Int(0)))
            }
            "any" | "all" => {
                let v = a.need("items")?;
                a.end()?;
                let all = core.each(&v)?;
                Ok(Value::Bool(if name == "any" {
                    all.iter().any(|v| core.truth(v))
                } else {
                    all.iter().all(|v| core.truth(v))
                }))
            }
            "min" | "max" => {
                let mut all = a.rest();
                a.end()?;
                if let [one] = &all[..] {
                    all = core.each(&one.clone())?;
                }
                let mut best: Option<Value> = None;
                for v in all {
                    best = Some(match best {
                        None => v,
                        Some(b) => {
                            let o = core.order(&v, &b, 0)?;
                            if (name == "min" && o.is_lt()) || (name == "max" && o.is_gt()) {
                                v
                            } else {
                                b
                            }
                        }
                    });
                }
                best.ok_or_else(|| format!("{name}() of nothing"))
            }
            "seed" => {
                let v = a.need("n")?;
                a.end()?;
                core.seed = num(&v)?.to_bits();
                Ok(Value::None)
            }
            "uniform" => {
                let (x, y) = (num(&a.need("low")?)?, num(&a.need("high")?)?);
                a.end()?;
                let r = core.random();
                finite(x + (y - x) * r)
            }
            "randint" => {
                let (Value::Int(x), Value::Int(y)) = (a.need("low")?, a.need("high")?) else {
                    return Err("randint() takes whole numbers".into());
                };
                a.end()?;
                let n = (y as i128 - x as i128 + 1) as f64;
                if n < 1.0 {
                    return Err("randint() goes from the lower number to the higher".into());
                }
                let r = core.random();
                Ok(Value::Int(((x as f64 + (r * n).floor()) as i64).min(y)))
            }
            _ => {
                // choice
                let v = a.need("items")?;
                a.end()?;
                let all = core.each(&v)?;
                if all.is_empty() {
                    return Err("choice() of nothing".into());
                }
                let r = core.random();
                Ok(all[((r * all.len() as f64) as usize).min(all.len() - 1)].clone())
            }
        }
    }
}

fn names_of(e: &Expr, out: &mut Vec<Rc<str>>) {
    match &e.kind {
        Kind::Name(n) => out.push(n.clone()),
        Kind::Tuple(all) | Kind::List(all) => all.iter().for_each(|e| names_of(e, out)),
        _ => {}
    }
}

/// How many letters two words differ by.
pub fn apart(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().take(40).collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().take(40).enumerate() {
        let mut last = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (last + (x != *y) as usize)
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            last = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}
