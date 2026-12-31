//! `spec.functions`: named calculations a document defines and its
//! expressions call like a built-in, as in `fqdn(each.key)` (issue 448 part
//! 4, decision 0100).
//!
//! A function is an expression with arguments, not code: it reads only its
//! arguments, `data`, `param` and `meridian`, cannot call itself directly or
//! through another, and so always ends.

use std::collections::{BTreeMap, BTreeSet};

use meridian_expr::{Expr, Names, Scope};
use meridian_value::Value;

/// The fields a function takes.
pub const FIELDS: &[&str] = &["args", "result", "description", "final"];

/// The most arguments a function takes.
const MAX_ARGS: usize = 16;

/// The names a function's own may not take: the roots every expression
/// reads.
const ROOTS: &[&str] = &[
    "data", "param", "var", "cond", "secret", "meridian", "each", "facts", "true", "false", "null",
];

/// One function, read.
#[derive(Clone, Debug)]
pub struct Function {
    pub args: Vec<String>,
    pub result: Expr,
    pub description: String,
}

fn ident(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What a function's result may read besides its arguments.
fn body_names(args: &[String]) -> Names {
    let mut names = Names::new()
        .allow("data")
        .allow("param")
        .allow(crate::RESERVED_DATA_KEY)
        .refuse(
            "var",
            "a function reads its arguments, data, param and meridian; pass a variable in as \
             an argument",
        )
        .refuse(
            "cond",
            "a function reads its arguments, data, param and meridian; pass a condition in as \
             an argument",
        )
        .refuse(
            "secret",
            "a function reads its arguments, data, param and meridian; pass a secret in as an \
             argument",
        )
        .refuse(
            "each",
            "a function reads its arguments, data, param and meridian; pass each.key or \
             each.value in as an argument",
        )
        .hint("a function reads its arguments, data.<key>, param.<name> or meridian.run.id");
    for arg in args {
        names = names.allow(arg);
    }
    names
}

/// Reads one function, or says everything wrong with it, as `(path, why)`.
/// `others` is every function the document declares, with how many
/// arguments each takes, for the calls in its result.
pub fn read(
    name: &str,
    value: &Value,
    others: &BTreeMap<String, usize>,
) -> Result<Function, Vec<(String, String)>> {
    let at = format!("spec.functions.{name}");
    let mut problems = Vec::new();
    if !ident(name) {
        problems.push((
            at.clone(),
            "a function's name is letters, digits and _, starting with a letter".to_owned(),
        ));
    } else if meridian_expr::function(name).is_some() {
        problems.push((
            at.clone(),
            format!("{name}(...) is a built-in function, and a document cannot define it again"),
        ));
    } else if ROOTS.contains(&name) {
        problems.push((
            at.clone(),
            format!("{name:?} is a name every expression reads"),
        ));
    }
    let Value::Map(fields) = value else {
        problems.push((
            at,
            format!(
                "a function is a mapping of args and result, not {}",
                value.describe()
            ),
        ));
        return Err(problems);
    };
    for key in fields.keys() {
        if !FIELDS.contains(&key.as_str()) {
            problems.push((
                format!("{at}.{key}"),
                format!(
                    "unknown field {key:?} (a function takes: {})",
                    FIELDS.join(", ")
                ),
            ));
        }
    }
    let mut args = Vec::new();
    match fields.get("args") {
        None => {}
        Some(Value::List(given)) => {
            for (i, arg) in given.iter().enumerate() {
                match arg {
                    Value::String(a) if !ident(a) || ROOTS.contains(&a.as_str()) => {
                        problems.push((
                            format!("{at}.args[{i}]"),
                            format!(
                                "{a:?} cannot name an argument: letters, digits and _, starting \
                             with a letter, and not a name every expression reads"
                            ),
                        ))
                    }
                    Value::String(a) if args.contains(a) => problems.push((
                        format!("{at}.args[{i}]"),
                        format!("the argument {a:?} is named twice"),
                    )),
                    Value::String(a) => args.push(a.clone()),
                    other => problems.push((
                        format!("{at}.args[{i}]"),
                        format!("an argument is a name, not {}", other.describe()),
                    )),
                }
            }
            if given.len() > MAX_ARGS {
                problems.push((
                    format!("{at}.args"),
                    format!("a function takes at most {MAX_ARGS} arguments"),
                ));
            }
        }
        Some(other) => problems.push((
            format!("{at}.args"),
            format!("must list the arguments' names, not {}", other.describe()),
        )),
    }
    let description = match fields.get("description") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => {
            problems.push((
                format!("{at}.description"),
                format!("must be text, not {}", other.describe()),
            ));
            String::new()
        }
    };
    let result = match fields.get("result") {
        Some(Value::String(text)) => match crate::resolve::condition(text) {
            Ok(expr) => {
                let mut names = body_names(&args);
                for (other, n) in others {
                    names = names.function(other, *n);
                }
                if let Err(e) = expr.check(&names) {
                    problems.push((format!("{at}.result"), e.to_string()));
                }
                Some(expr)
            }
            Err(why) => {
                problems.push((format!("{at}.result"), why));
                None
            }
        },
        Some(other) => {
            problems.push((
                format!("{at}.result"),
                format!(
                    "is one expression, written as text, not {}",
                    other.describe()
                ),
            ));
            None
        }
        None => {
            problems.push((
                format!("{at}.result"),
                "a function needs a result: the expression it gives".to_owned(),
            ));
            None
        }
    };
    match (result, problems.is_empty()) {
        (Some(result), true) => Ok(Function {
            args,
            result,
            description,
        }),
        _ => Err(problems),
    }
}

/// How many arguments each declared function takes, for the names an
/// expression may call. A function that cannot be read counts its listed
/// arguments, so a call of it is not reported a second time.
pub fn arities(functions: &BTreeMap<String, Value>) -> BTreeMap<String, usize> {
    functions
        .iter()
        .map(|(name, value)| {
            let n = match value {
                Value::Map(f) => match f.get("args") {
                    Some(Value::List(a)) => a.len(),
                    _ => 0,
                },
                _ => 0,
            };
            (name.clone(), n)
        })
        .collect()
}

/// Every function, read, or every problem with them, including a function
/// that calls itself, directly or through others.
pub fn all(
    functions: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Function>, Vec<(String, String)>> {
    let arities = arities(functions);
    let mut problems = Vec::new();
    let mut read_ok = BTreeMap::new();
    for (name, value) in functions {
        match read(name, value, &arities) {
            Ok(f) => {
                read_ok.insert(name.clone(), f);
            }
            Err(found) => problems.extend(found),
        }
    }
    // A call graph among the document's own; a circle is refused.
    let calls: BTreeMap<&String, BTreeSet<String>> = read_ok
        .iter()
        .map(|(name, f)| {
            let own: BTreeSet<String> = f
                .result
                .calls()
                .into_iter()
                .filter(|c| functions.contains_key(c))
                .collect();
            (name, own)
        })
        .collect();
    for start in calls.keys() {
        // Depth-first from each function, looking for a way back to it.
        let mut path: Vec<String> = vec![(*start).clone()];
        let mut stack: Vec<(String, Vec<String>)> = vec![((*start).clone(), path.clone())];
        let mut seen = BTreeSet::new();
        while let Some((at, route)) = stack.pop() {
            for next in calls.get(&at).into_iter().flatten() {
                let mut route = route.clone();
                route.push(next.clone());
                if next == *start {
                    path = route;
                    stack.clear();
                    break;
                }
                if seen.insert(next.clone()) {
                    stack.push((next.clone(), route));
                }
            }
        }
        if path.len() > 1 && path.last() == Some(start) {
            problems.push((
                format!("spec.functions.{start}"),
                format!(
                    "calls itself, directly or through another, so it might never end: {}",
                    path.join(" -> ")
                ),
            ));
        }
    }
    if problems.is_empty() {
        Ok(read_ok)
    } else {
        Err(problems)
    }
}

/// `scope` with every function in it.
pub fn into_scope(mut scope: Scope, functions: &BTreeMap<String, Function>) -> Scope {
    for (name, f) in functions {
        scope = scope.with_function(name, f.args.clone(), f.result.clone());
    }
    scope
}

/// `names` with every function a document declares callable.
pub fn into_names(mut names: Names, functions: &BTreeMap<String, Value>) -> Names {
    for (name, n) in arities(functions) {
        names = names.function(&name, n);
    }
    names
}
