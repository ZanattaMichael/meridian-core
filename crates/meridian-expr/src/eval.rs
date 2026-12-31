//! Tree to value.

use std::collections::{BTreeMap, BTreeSet};

use meridian_secret::{Piece, SecretTable, Transform};
use meridian_value::{SecretRef, Value};

use crate::error::{Error, Kind, Span};
use crate::funcs;
use crate::parse::{Binary, Node, Unary};
use crate::{Names, Scope};

/// Why an expression has no value. "Not set" is kept apart from every other
/// failure because it is the one a `defined()`, a `??` or a `default()` may
/// answer; anything else is a mistake and always surfaces.
pub(crate) enum Failure {
    NotSet { path: String, hint: String },
    Other(Error),
}

impl Failure {
    pub(crate) fn into_error(self) -> Error {
        match self {
            Failure::NotSet { path, hint } if hint.is_empty() => Error::new(
                Kind::NotSet,
                format!("{path} is not set (test for it with defined({path}))"),
            ),
            Failure::NotSet { path, hint } => Error::new(
                Kind::NotSet,
                format!("{path} is not set ({})", hint.replace("{path}", &path)),
            ),
            Failure::Other(error) => error,
        }
    }
}

/// A failure with only words: an operator applied to the wrong kinds of
/// value, which is what most of the evaluator has to say.
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Other(Error::new(Kind::Type, message))
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure::Other(error)
    }
}

type Outcome<T> = Result<T, Failure>;

/// The functions that decide for themselves which arguments to evaluate.
const LAZY: [&str; 5] = ["defined", "coalesce", "default", "map", "filter"];

pub(crate) fn check(node: &Node, names: &Names, bound: &mut Vec<String>) -> Result<(), Error> {
    // A chain of a thousand operators is a thousand nodes deep, so the walk
    // keeps its own list of what is left instead of recursing, except into
    // the body of `map` and `filter`, which binds a name: calls nest no
    // deeper than the parser's depth limit. Children are pushed last first,
    // so the first mistake found is the leftmost, as a reader expects.
    let mut todo: Vec<&Node> = vec![node];
    while let Some(node) = todo.pop() {
        match node {
            Node::Literal(_) => {}
            Node::Name(name, at) => check_name(name, *at, names, bound)?,
            Node::Field(base, _) => {
                if !is_root(base, names, bound) {
                    todo.push(base);
                }
            }
            Node::Index(base, index) => {
                todo.push(index);
                if !is_root(base, names, bound) {
                    todo.push(base);
                }
            }
            Node::Unary(_, inner) => todo.push(inner),
            Node::Binary(_, left, right) => {
                todo.push(right);
                todo.push(left);
            }
            Node::Choice(condition, yes, no) => {
                todo.push(no);
                todo.push(yes);
                todo.push(condition);
            }
            Node::List(items) => todo.extend(items.iter().rev()),
            Node::Map(entries) => todo.extend(entries.iter().rev().map(|(_, value)| value)),
            Node::Call(name, args, at) if names.functions.contains_key(name) => {
                let wanted = names.functions[name];
                if args.len() != wanted {
                    return Err(Error::new(
                        Kind::Argument,
                        format!(
                            "{name}(...) takes {wanted} argument{}, and is given {}",
                            if wanted == 1 { "" } else { "s" },
                            args.len()
                        ),
                    )
                    .at(*at));
                }
                todo.extend(args.iter().rev());
            }
            Node::Call(name, args, at) => match check_call_shape(name, args, *at)? {
                Some(item) => {
                    check(&args[0], names, bound)?;
                    bound.push(item);
                    let outcome = check(&args[2], names, bound);
                    bound.pop();
                    outcome?;
                }
                None => todo.extend(args.iter().rev()),
            },
        }
    }
    Ok(())
}

/// `data.key`: the root itself needs no further check.
fn is_root(base: &Node, names: &Names, bound: &[String]) -> bool {
    matches!(base, Node::Name(name, _) if names.roots.contains(name) && !bound.iter().any(|b| b == name))
}

/// A name on its own: a root, a bound item name, or a mistake.
fn check_name(name: &str, at: Span, names: &Names, bound: &[String]) -> Result<(), Error> {
    let is_bound = bound.iter().any(|b| b == name);
    if is_bound || names.roots.contains(name) {
        // A root on its own is its whole mapping. `data` alone is almost
        // always a path that was never finished, so it keeps the message it
        // has always had.
        if name == "data" && !is_bound {
            return Err(Error::new(
                Kind::Syntax,
                "data must be followed by a key, as in data.environment",
            )
            .at(at));
        }
        return Ok(());
    }
    if let Some(why) = names.refused.get(name) {
        return Err(Error::new(Kind::RefusedName, why.clone()).at(at));
    }
    let hint = if names.hint.is_empty() {
        "text is quoted".to_owned()
    } else {
        names.hint.clone()
    };
    Err(Error::new(Kind::UnknownName, format!("unknown name {name:?} ({hint})")).at(at))
}

/// What a call must look like before its arguments are walked: the right
/// number of them, a path for `defined`, and for `map` and `filter` the
/// quoted item name, which is returned so the walk can bind it.
fn check_call_shape(name: &str, args: &[Node], at: Span) -> Result<Option<String>, Error> {
    funcs::check_arity(name, args.len()).map_err(|e| e.at(at))?;
    match name {
        "defined" => {
            if !args[0].is_path() {
                return Err(
                    Error::new(Kind::Argument, "defined(...) takes a data.<key> path").at(at),
                );
            }
            Ok(None)
        }
        "map" | "filter" => {
            let Node::Literal(Value::String(item)) = &args[1] else {
                return Err(Error::new(
                    Kind::Argument,
                    format!(
                        "the second argument of {name}(...) is the name each item is given, as \
                         quoted text: {name}(list, 'item', expression)"
                    ),
                )
                .at(at));
            };
            Ok(Some(item.clone()))
        }
        _ => Ok(None),
    }
}

pub(crate) fn roots(node: &Node, bound: &mut Vec<String>, out: &mut BTreeSet<String>) {
    match node {
        Node::Literal(_) => {}
        Node::Name(name, _) => {
            if !bound.contains(name) {
                out.insert(name.clone());
            }
        }
        Node::Field(base, _) => roots(base, bound, out),
        Node::Index(base, index) => {
            roots(base, bound, out);
            roots(index, bound, out);
        }
        Node::Unary(_, inner) => roots(inner, bound, out),
        Node::Binary(_, left, right) => {
            roots(left, bound, out);
            roots(right, bound, out);
        }
        Node::Choice(a, b, c) => {
            roots(a, bound, out);
            roots(b, bound, out);
            roots(c, bound, out);
        }
        Node::List(items) => items.iter().for_each(|item| roots(item, bound, out)),
        Node::Map(entries) => entries.iter().for_each(|(_, v)| roots(v, bound, out)),
        Node::Call(name, args, _) => {
            if matches!(name.as_str(), "map" | "filter") && args.len() == 3 {
                roots(&args[0], bound, out);
                if let Node::Literal(Value::String(item)) = &args[1] {
                    bound.push(item.clone());
                    roots(&args[2], bound, out);
                    bound.pop();
                }
            } else {
                args.iter().for_each(|arg| roots(arg, bound, out));
            }
        }
    }
}

/// Every root an expression reads, with the first key under it when that is
/// written out: `var.name` and `var['name']` are `("var", Some("name"))`, and
/// `var` alone or `var[x]` is `("var", None)`.
pub(crate) fn reads(
    node: &Node,
    bound: &mut Vec<String>,
    out: &mut BTreeSet<(String, Option<String>)>,
) {
    let free = |name: &String, bound: &Vec<String>| !bound.contains(name);
    match node {
        Node::Literal(_) => {}
        Node::Name(name, _) => {
            if free(name, bound) {
                out.insert((name.clone(), None));
            }
        }
        Node::Field(base, key) => match base.as_ref() {
            Node::Name(name, _) => {
                if free(name, bound) {
                    out.insert((name.clone(), Some(key.clone())));
                }
            }
            other => reads(other, bound, out),
        },
        Node::Index(base, index) => {
            match (base.as_ref(), index.as_ref()) {
                (Node::Name(name, _), Node::Literal(Value::String(key))) => {
                    if free(name, bound) {
                        out.insert((name.clone(), Some(key.clone())));
                    }
                }
                (other, _) => reads(other, bound, out),
            }
            reads(index, bound, out);
        }
        Node::Unary(_, inner) => reads(inner, bound, out),
        Node::Binary(_, left, right) => {
            reads(left, bound, out);
            reads(right, bound, out);
        }
        Node::Choice(a, b, c) => {
            reads(a, bound, out);
            reads(b, bound, out);
            reads(c, bound, out);
        }
        Node::List(items) => items.iter().for_each(|item| reads(item, bound, out)),
        Node::Map(entries) => entries.iter().for_each(|(_, v)| reads(v, bound, out)),
        Node::Call(name, args, _) => {
            if matches!(name.as_str(), "map" | "filter") && args.len() == 3 {
                reads(&args[0], bound, out);
                if let Node::Literal(Value::String(item)) = &args[1] {
                    bound.push(item.clone());
                    reads(&args[2], bound, out);
                    bound.pop();
                }
            } else {
                args.iter().for_each(|arg| reads(arg, bound, out));
            }
        }
    }
}

/// Every function the expression calls, by name.
pub(crate) fn calls(node: &Node, out: &mut BTreeSet<String>) {
    match node {
        Node::Literal(_) | Node::Name(..) => {}
        Node::Field(base, _) => calls(base, out),
        Node::Index(base, index) => {
            calls(base, out);
            calls(index, out);
        }
        Node::Unary(_, inner) => calls(inner, out),
        Node::Binary(_, left, right) => {
            calls(left, out);
            calls(right, out);
        }
        Node::Choice(a, b, c) => {
            calls(a, out);
            calls(b, out);
            calls(c, out);
        }
        Node::List(items) => items.iter().for_each(|item| calls(item, out)),
        Node::Map(entries) => entries.iter().for_each(|(_, v)| calls(v, out)),
        Node::Call(name, args, _) => {
            out.insert(name.clone());
            args.iter().for_each(|arg| calls(arg, out));
        }
    }
}

pub(crate) struct Evaluator<'a> {
    scope: &'a Scope,
    /// Names bound by `map` and `filter`, innermost last.
    bound: Vec<(String, Value)>,
    /// How many of the document's own functions deep this is.
    calls: usize,
    /// How many calls of the document's own functions this evaluation has
    /// made, shared with every function it calls.
    made: std::rc::Rc<std::cell::Cell<usize>>,
}

/// How deep the document's own functions may call each other.
const MAX_CALL_DEPTH: usize = 32;

/// How many calls of the document's own functions one evaluation may make:
/// functions that each call the next twice would otherwise double the work
/// at every level.
pub const MAX_FUNCTION_CALLS: usize = 100_000;

/// A number, kept as an integer for as long as it is one.
#[derive(Clone, Copy)]
pub(crate) enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    pub(crate) fn of(value: &Value) -> Option<Number> {
        match value {
            Value::Int(n) => Some(Number::Int(*n)),
            Value::Uint(n) => Some(match i64::try_from(*n) {
                Ok(n) => Number::Int(n),
                Err(_) => Number::Float(*n as f64),
            }),
            Value::Float(n) => Some(Number::Float(*n)),
            _ => None,
        }
    }

    pub(crate) fn float(self) -> f64 {
        match self {
            Number::Int(n) => n as f64,
            Number::Float(n) => n,
        }
    }

    pub(crate) fn value(self) -> Value {
        match self {
            Number::Int(n) => Value::Int(n),
            Number::Float(n) => Value::Float(n),
        }
    }
}

/// Whether two values are the same. Numbers compare by value whatever they
/// were written as, at any depth; everything else compares as itself.
/// The most a value one expression builds may weigh: bytes of text, plus
/// one for every list item, map entry and other value in it. Without a limit,
/// values that each join the one before to itself grow twice as large per
/// step, and a few dozen lines would ask for more memory than any machine
/// has.
pub const MAX_VALUE_WEIGHT: usize = 16 * 1024 * 1024;

/// What `value` weighs, counting no further than `limit`.
pub(crate) fn weight(value: &Value, limit: usize) -> usize {
    let mut total = 0usize;
    let mut stack = vec![value];
    while let Some(value) = stack.pop() {
        total = total.saturating_add(match value {
            Value::String(text) => text.len().max(1),
            Value::List(items) => {
                stack.extend(items.iter());
                1
            }
            Value::Map(entries) => {
                for (key, item) in entries {
                    total = total.saturating_add(key.len());
                    stack.push(item);
                }
                1
            }
            _ => 1,
        });
        if total > limit {
            break;
        }
    }
    total
}

fn within_limit(value: Value) -> Outcome<Value> {
    if weight(&value, MAX_VALUE_WEIGHT) > MAX_VALUE_WEIGHT {
        return Err(Failure::Other(Error::new(
            Kind::Limit,
            format!(
                "the value would be larger than the most an expression may build \
                 ({} MiB of text and items)",
                MAX_VALUE_WEIGHT >> 20
            ),
        )));
    }
    Ok(value)
}

pub(crate) fn same(a: &Value, b: &Value) -> bool {
    match (Number::of(a), Number::of(b)) {
        (Some(x), Some(y)) => return x.float() == y.float(),
        (Some(_), None) | (None, Some(_)) => return false,
        (None, None) => {}
    }
    match (a, b) {
        (Value::List(x), Value::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Map(x), Value::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, p)| y.get(key).is_some_and(|q| same(p, q)))
        }
        _ => a == b,
    }
}

/// Whether a secret is anywhere in the value.
pub(crate) fn holds_secret(value: &Value) -> bool {
    match value {
        Value::Secret(_) => true,
        Value::List(items) => items.iter().any(holds_secret),
        Value::Map(entries) => entries.values().any(holds_secret),
        _ => false,
    }
}

enum PieceOwned {
    Text(String),
    Secret(SecretRef),
}

impl PieceOwned {
    fn piece(&self) -> Piece<'_> {
        match self {
            PieceOwned::Text(text) => Piece::Text(text),
            PieceOwned::Secret(secret) => Piece::Secret(*secret),
        }
    }
}

/// `value`, or `None` when it is not set or is null: what `??`, `default()`
/// and `coalesce()` fall through on.
fn present_of(value: Outcome<Value>) -> Outcome<Option<Value>> {
    match value {
        Ok(Value::Null) | Err(Failure::NotSet { .. }) => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(other) => Err(other),
    }
}

fn overflow(op: &str) -> Failure {
    Failure::Other(Error::new(
        Kind::Type,
        format!("the result of {op} is too large for a whole number"),
    ))
}

impl<'a> Evaluator<'a> {
    pub(crate) fn new(scope: &'a Scope) -> Self {
        Evaluator {
            scope,
            bound: Vec::new(),
            calls: 0,
            made: Default::default(),
        }
    }

    pub(crate) fn truth(&mut self, node: &Node) -> Outcome<bool> {
        let value = self.value(node);
        self.truth_of(value, node)
    }

    /// Whether `value`, which is what `node` came to, is true.
    fn truth_of(&self, value: Outcome<Value>, node: &Node) -> Outcome<bool> {
        match value? {
            Value::Bool(b) => Ok(b),
            other => Err(Failure::Other(Error::new(
                Kind::Type,
                format!(
                    "{} is {}, not true or false; compare it with == or !=",
                    node.describe(),
                    other.describe()
                ),
            ))),
        }
    }

    fn not_set(&self, node: &Node) -> Failure {
        let hint = node
            .root()
            .and_then(|root| self.scope.unset_hints.get(root))
            .cloned()
            .unwrap_or_default();
        Failure::NotSet {
            path: node.describe(),
            hint,
        }
    }

    pub(crate) fn value(&mut self, node: &Node) -> Outcome<Value> {
        Ok(match node {
            Node::Literal(value) => value.clone(),
            Node::Name(name, _) => {
                if let Some((_, value)) = self.bound.iter().rev().find(|(n, _)| n == name) {
                    return Ok(value.clone());
                }
                match self.scope.roots.get(name) {
                    Some(value) => value.clone(),
                    None => return Err(self.not_set(node)),
                }
            }
            Node::Field(..) | Node::Index(..) => self.path(node)?,
            Node::Unary(Unary::Not, inner) => Value::Bool(!self.truth(inner)?),
            Node::Unary(Unary::Negate, inner) => match Number::of(&self.value(inner)?) {
                Some(Number::Int(n)) => Value::Int(n.checked_neg().ok_or_else(|| overflow("-"))?),
                Some(Number::Float(n)) => Value::Float(-n),
                None => {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                            "{} is not a number, so it has no negative",
                            inner.describe()
                        ),
                    )))
                }
            },
            Node::Choice(condition, yes, no) => {
                if self.truth(condition)? {
                    self.value(yes)?
                } else {
                    self.value(no)?
                }
            }
            Node::List(items) => Value::List(
                items
                    .iter()
                    .map(|item| self.value(item))
                    .collect::<Outcome<Vec<Value>>>()?,
            ),
            Node::Map(entries) => {
                let mut map = BTreeMap::new();
                for (key, value) in entries {
                    map.insert(key.clone(), self.value(value)?);
                }
                Value::Map(map)
            }
            Node::Binary(..) => self.chain(node)?,
            Node::Call(name, args, _) => self.call(name, args)?,
        })
        .and_then(|value| match node {
            // These are where a value can grow past the parts it was made
            // from; a name or a path only reads one already made.
            Node::List(_) | Node::Map(_) | Node::Binary(..) | Node::Call(..) => within_limit(value),
            _ => Ok(value),
        })
    }

    /// Evaluates a path of field reads and indexes, `a.b[0].c`. Each step
    /// holds the one before it, so a long path is a deep tree; it is walked
    /// here with a list instead of a call per step, so its length costs no
    /// stack.
    fn path(&mut self, node: &Node) -> Outcome<Value> {
        let mut steps = Vec::new();
        let mut innermost = node;
        while let Node::Field(base, _) | Node::Index(base, _) = innermost {
            steps.push(innermost);
            innermost = base;
        }
        let mut holder = self.value(innermost)?;
        for step in steps.into_iter().rev() {
            holder = match step {
                Node::Field(base, key) => self.field(holder, step, base, key)?,
                Node::Index(base, index) => self.index(holder, step, base, index)?,
                _ => unreachable!("only fields and indexes are steps of a path"),
            };
        }
        Ok(holder)
    }

    /// `holder.key`, where `holder` is what `base` came to.
    fn field(&mut self, holder: Value, node: &Node, base: &Node, key: &str) -> Outcome<Value> {
        Ok(match holder {
            Value::Map(mut map) => match map.remove(key) {
                Some(value) => value,
                None => return Err(self.not_set(node)),
            },
            // `list.0` is `list[0]`.
            Value::List(mut items) if key.parse::<usize>().is_ok() => match key.parse::<usize>() {
                Ok(at) if at < items.len() => items.swap_remove(at),
                _ => return Err(self.not_set(node)),
            },
            other => {
                return Err(Failure::Other(Error::new(
                    Kind::Type,
                    format!(
                        "{} is {}, so it has no key {key:?}",
                        base.describe(),
                        other.describe()
                    ),
                )))
            }
        })
    }

    /// `holder[index]`, where `holder` is what `base` came to.
    fn index(&mut self, holder: Value, node: &Node, base: &Node, index: &Node) -> Outcome<Value> {
        let index_value = self.value(index)?;
        Ok(match (holder, &index_value) {
            (Value::Map(mut map), Value::String(key)) => match map.remove(key) {
                Some(value) => value,
                None => return Err(self.not_set(node)),
            },
            (Value::List(mut items), index) if Number::of(index).is_some() => {
                let Some(Number::Int(n)) = Number::of(index) else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                            "an index into a list is a whole number, not {}",
                            index.canonical()
                        ),
                    )));
                };
                // A negative index counts from the end.
                let len = items.len() as i64;
                let at = if n < 0 { len + n } else { n };
                if at < 0 || at >= len {
                    return Err(self.not_set(node));
                }
                items.swap_remove(at as usize)
            }
            (Value::Map(_), other) => {
                return Err(Failure::Other(Error::new(
                    Kind::Type,
                    format!(
                        "{} is a mapping, so it is indexed with text, not {}",
                        base.describe(),
                        other.describe()
                    ),
                )))
            }
            (Value::List(_), other) => {
                return Err(Failure::Other(Error::new(
                    Kind::Type,
                    format!(
                        "{} is a list, so it is indexed with a number, not {}",
                        base.describe(),
                        other.describe()
                    ),
                )))
            }
            (other, _) => {
                return Err(Failure::Other(Error::new(
                    Kind::Type,
                    format!(
                        "{} is {}, so it cannot be indexed",
                        base.describe(),
                        other.describe()
                    ),
                )))
            }
        })
    }

    /// The value of `node`, or `None` when it is not set or is null: what
    /// `??`, `default()` and `coalesce()` fall through on.
    fn present(&mut self, node: &Node) -> Outcome<Option<Value>> {
        present_of(self.value(node))
    }

    /// Evaluates a run of binary operators. Operators of one precedence
    /// associate to the left, so `a + b + c` is a tree whose left side goes
    /// as deep as the chain is long; it is walked here with a list instead
    /// of a call per level, so a long chain costs no stack.
    fn chain(&mut self, node: &Node) -> Outcome<Value> {
        let mut spine = Vec::new();
        let mut leftmost = node;
        while let Node::Binary(op, left, right) = leftmost {
            spine.push((*op, &**left, &**right));
            leftmost = left;
        }
        let mut acc = self.value(leftmost);
        for (op, left, right) in spine.into_iter().rev() {
            // The right side is only decided when the left leaves the
            // answer open, so `defined(data.x) && data.x == 1` can guard
            // itself.
            acc = match op {
                Binary::And => {
                    let a = self.truth_of(acc, left)?;
                    Ok(Value::Bool(a && self.truth(right)?))
                }
                Binary::Or => {
                    let a = self.truth_of(acc, left)?;
                    Ok(Value::Bool(a || self.truth(right)?))
                }
                Binary::Coalesce => match present_of(acc)? {
                    Some(value) => Ok(value),
                    None => self.value(right),
                },
                _ => {
                    let a = acc?;
                    let b = self.value(right)?;
                    self.binary(op, a, b, left, right)
                }
            };
        }
        acc
    }

    /// Applies `op` to `a` and `b`, what `left` and `right` came to.
    fn binary(
        &mut self,
        op: Binary,
        a: Value,
        b: Value,
        left: &Node,
        right: &Node,
    ) -> Outcome<Value> {
        let mismatch = |verb: &str| {
            Failure::Other(Error::new(
                Kind::Type,
                format!(
                    "cannot {verb} {} and {} with {}; convert one first, with toString or toNumber",
                    a.describe(),
                    b.describe(),
                    op.symbol()
                ),
            ))
        };
        if matches!(a, Value::Secret(_)) || matches!(b, Value::Secret(_)) {
            return self.binary_with_secret(op, &a, &b);
        }
        Ok(match op {
            Binary::Equal => Value::Bool(same(&a, &b)),
            Binary::NotEqual => Value::Bool(!same(&a, &b)),
            Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual => {
                let ordering = match (Number::of(&a), Number::of(&b), &a, &b) {
                    (Some(x), Some(y), _, _) => x.float().partial_cmp(&y.float()),
                    (_, _, Value::String(x), Value::String(y)) => Some(x.cmp(y)),
                    _ => return Err(mismatch("compare")),
                };
                let Some(ordering) = ordering else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        "a value that is not a number cannot be ordered",
                    )));
                };
                Value::Bool(match op {
                    Binary::Less => ordering.is_lt(),
                    Binary::LessEqual => ordering.is_le(),
                    Binary::Greater => ordering.is_gt(),
                    _ => ordering.is_ge(),
                })
            }
            Binary::In | Binary::NotIn => {
                let found = funcs::holds(&b, &a).map_err(|()| {
                    let msg = if matches!(b, Value::String(_)) {
                        format!(
                            "{} looks for text inside text; {} is {}",
                            op.symbol(),
                            left.describe(),
                            a.describe()
                        )
                    } else {
                        format!(
                            "{} tests for an item of a list, a key of a mapping or text \
                             inside text; {} is {}",
                            op.symbol(),
                            right.describe(),
                            b.describe()
                        )
                    };
                    Failure::Other(Error::new(Kind::Type, msg))
                })?;
                Value::Bool(found == (op == Binary::In))
            }
            Binary::Matches | Binary::NotMatches => {
                let (Value::String(text), Value::String(pattern)) = (&a, &b) else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                            "{} matches text against a pattern; it was given {} and {}",
                            op.symbol(),
                            a.describe(),
                            b.describe()
                        ),
                    )));
                };
                let found = funcs::pattern(pattern)?.is_match(text);
                Value::Bool(found == (op == Binary::Matches))
            }
            Binary::Add => match (Number::of(&a), Number::of(&b), &a, &b) {
                (Some(Number::Int(x)), Some(Number::Int(y)), _, _) => {
                    Value::Int(x.checked_add(y).ok_or_else(|| overflow("+"))?)
                }
                (Some(x), Some(y), _, _) => Value::Float(x.float() + y.float()),
                (_, _, Value::String(x), Value::String(y)) => Value::String(format!("{x}{y}")),
                (_, _, Value::List(x), Value::List(y)) => {
                    Value::List(x.iter().chain(y).cloned().collect())
                }
                _ => return Err(mismatch("add")),
            },
            Binary::Subtract | Binary::Multiply => match (Number::of(&a), Number::of(&b)) {
                (Some(Number::Int(x)), Some(Number::Int(y))) => Value::Int(
                    if op == Binary::Subtract {
                        x.checked_sub(y)
                    } else {
                        x.checked_mul(y)
                    }
                    .ok_or_else(|| overflow(op.symbol()))?,
                ),
                (Some(x), Some(y)) => Value::Float(if op == Binary::Subtract {
                    x.float() - y.float()
                } else {
                    x.float() * y.float()
                }),
                _ => return Err(mismatch("calculate")),
            },
            Binary::Divide | Binary::Remainder => {
                let (Some(x), Some(y)) = (Number::of(&a), Number::of(&b)) else {
                    return Err(mismatch("calculate"));
                };
                if y.float() == 0.0 {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!("{} is divided by zero", left.describe()),
                    )));
                }
                match (x, y, op) {
                    // The one remainder that overflows, the smallest
                    // number by -1, is 0.
                    (Number::Int(x), Number::Int(y), Binary::Remainder) => {
                        Value::Int(x.checked_rem(y).unwrap_or(0))
                    }
                    // Whole numbers that divide exactly stay whole.
                    (Number::Int(x), Number::Int(y), _) if x % y == 0 => {
                        Value::Int(x.checked_div(y).ok_or_else(|| overflow("/"))?)
                    }
                    // A remainder of nothing is 0, never -0.
                    (x, y, Binary::Remainder) => Value::Float(x.float() % y.float() + 0.0),
                    (x, y, _) => Value::Float(x.float() / y.float()),
                }
            }
            Binary::And | Binary::Or | Binary::Coalesce => unreachable_op(),
        })
    }

    fn secrets(&self) -> Outcome<&SecretTable> {
        self.scope.secrets.as_deref().ok_or_else(|| {
            Failure::Other(Error::new(
                Kind::Type,
                "a secret cannot be read here: this place holds no secrets".to_owned(),
            ))
        })
    }

    /// An operator with a secret on either side. A secret can be compared,
    /// which gives a plain yes or no, and joined to text or another secret,
    /// which gives a secret. Nothing else is done to one.
    fn binary_with_secret(&self, op: Binary, a: &Value, b: &Value) -> Outcome<Value> {
        let table = self.secrets()?;
        let failed = |e: meridian_secret::TableError| {
            Failure::Other(Error::new(Kind::Secret, e.to_string()))
        };
        match op {
            Binary::Equal | Binary::NotEqual => {
                let equal = match (a, b) {
                    (Value::Secret(x), Value::Secret(y)) => table.same(*x, *y).map_err(failed)?,
                    (Value::Secret(x), Value::String(text))
                    | (Value::String(text), Value::Secret(x)) => {
                        table.same_as_text(*x, text).map_err(failed)?
                    }
                    // Whether a secret is null is whether it was found, and
                    // only a fetch can say: one that is optional reads as
                    // null on a machine that does not have it.
                    (Value::Secret(x), Value::Null) | (Value::Null, Value::Secret(x)) => {
                        match table.awaited(*x) {
                            Some(what) => {
                                return Err(failed(meridian_secret::TableError::NotFetched(what)))
                            }
                            // Fetched, so it was found: it is not null.
                            None => false,
                        }
                    }
                    // A secret is text; it is never a number, a list or null.
                    _ => false,
                };
                Ok(Value::Bool(equal == (op == Binary::Equal)))
            }
            Binary::Add => {
                let piece = |value: &'_ Value| match value {
                    Value::Secret(secret) => Some(PieceOwned::Secret(*secret)),
                    Value::String(text) => Some(PieceOwned::Text(text.clone())),
                    _ => None,
                };
                let (Some(x), Some(y)) = (piece(a), piece(b)) else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                        "cannot add {} and {} with +; a secret is joined to text or to another \
                         secret",
                        a.describe(),
                        b.describe()
                    ),
                    )));
                };
                let joined = table.join(&[x.piece(), y.piece()]).map_err(failed)?;
                Ok(Value::Secret(joined))
            }
            _ => Err(Failure::Other(Error::new(
                Kind::Type,
                format!(
                "{} cannot be used on a secret; a secret can be compared with == or !=, joined \
                 to text with +, and given to {}",
                op.symbol(),
                Transform::FUNCTIONS.join(", ")
            ),
            ))),
        }
    }

    /// A function given a secret. Only the few that work on protected
    /// memory take one; the rest would have to copy it out.
    fn call_with_secret(&self, name: &str, values: &[Value]) -> Outcome<Value> {
        let table = self.secrets()?;
        match (Transform::of_function(name), values) {
            (Some(transform), [Value::Secret(secret)]) => table
                .transform(*secret, transform)
                .map(Value::Secret)
                .map_err(|e| Failure::Other(Error::new(Kind::Secret, e.to_string()))),
            // The value is handed back as it is, or the run stops.
            _ if name == "required" => Ok(funcs::call(name, values, self.scope)?),
            _ => Err(Failure::Other(Error::new(
                Kind::Type,
                format!(
                    "{name}(...) cannot be given a secret; the functions that can are {}, and a \
                 secret can be joined to text with + or placed inside text",
                    Transform::FUNCTIONS.join(", ")
                ),
            ))),
        }
    }

    fn call(&mut self, name: &str, args: &[Node]) -> Outcome<Value> {
        if let Some((params, result)) = self.scope.functions.get(name) {
            if params.len() != args.len() {
                return Err(Failure::Other(Error::new(
                    Kind::Argument,
                    format!(
                        "{name}(...) takes {} arguments, and is given {}",
                        params.len(),
                        args.len()
                    ),
                )));
            }
            if self.calls >= MAX_CALL_DEPTH {
                return Err(Failure::Other(Error::new(
                    Kind::Argument,
                    format!(
                        "{name}(...): functions call each other more than {MAX_CALL_DEPTH} deep"
                    ),
                )));
            }
            self.made.set(self.made.get() + 1);
            if self.made.get() > MAX_FUNCTION_CALLS {
                return Err(Failure::Other(Error::new(
                    Kind::Argument,
                    format!(
                        "{name}(...): the document's functions were called more than \
                         {MAX_FUNCTION_CALLS} times for one expression"
                    ),
                )));
            }
            let values = args
                .iter()
                .map(|arg| self.value(arg))
                .collect::<Outcome<Vec<Value>>>()?;
            let mut inner = Evaluator::new(self.scope);
            inner.calls = self.calls + 1;
            inner.made = std::rc::Rc::clone(&self.made);
            inner.bound = params.iter().cloned().zip(values).collect();
            return inner.value(&result.node).map_err(|e| match e {
                Failure::Other(e) => Failure::Other(e.prefixed(&format!("in {name}(...): "))),
                other => other,
            });
        }
        funcs::check_arity(name, args.len())?;
        if !LAZY.contains(&name) {
            let values = args
                .iter()
                .map(|arg| self.value(arg))
                .collect::<Outcome<Vec<Value>>>()?;
            if values.iter().any(holds_secret) {
                return self.call_with_secret(name, &values);
            }
            return Ok(funcs::call(name, &values, self.scope)?);
        }
        match name {
            "defined" => match self.value(&args[0]) {
                Ok(_) => Ok(Value::Bool(true)),
                Err(Failure::NotSet { .. }) => Ok(Value::Bool(false)),
                Err(other) => Err(other),
            },
            "coalesce" => {
                for arg in args {
                    if let Some(value) = self.present(arg)? {
                        return Ok(value);
                    }
                }
                Ok(Value::Null)
            }
            "default" => match self.present(&args[0])? {
                Some(value) => Ok(value),
                None => self.value(&args[1]),
            },
            // map and filter
            _ => {
                let Value::List(items) = self.value(&args[0])? else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                            "{name}(...) takes a list as its first argument; {} is not one",
                            args[0].describe()
                        ),
                    )));
                };
                let Node::Literal(Value::String(item_name)) = &args[1] else {
                    return Err(Failure::Other(Error::new(
                        Kind::Type,
                        format!(
                            "the second argument of {name}(...) is the name each item is given, \
                         as quoted text"
                        ),
                    )));
                };
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    self.bound.push((item_name.clone(), item));
                    let outcome = if name == "map" {
                        self.value(&args[2]).map(Some)
                    } else {
                        self.truth(&args[2]).map(|keep| keep.then_some(Value::Null))
                    };
                    let item = self.bound.pop().map_or(Value::Null, |(_, item)| item);
                    match outcome? {
                        Some(value) if name == "map" => out.push(value),
                        Some(_) => out.push(item),
                        None => {}
                    }
                }
                Ok(Value::List(out))
            }
        }
    }
}

/// The three operators handled before their operands are evaluated never
/// reach the table below them.
fn unreachable_op() -> Value {
    Value::Null
}
