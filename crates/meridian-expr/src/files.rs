//! `file()` and `template()`: text read from beside the document, and a
//! template rendered with the expression language plus `for` and `if`
//! blocks (issue 448 part 3).
//!
//! A path is relative to the document's directory and may not leave it: no
//! absolute path, no `..`, and no link that points outside.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use meridian_value::Value;

use crate::{Expr, Scope, Template};

/// The largest file `file()` or `template()` reads.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The most text one template may render.
pub const MAX_TEMPLATE_OUTPUT: usize = 16 * 1024 * 1024;

/// How deep one template may call another.
pub const MAX_TEMPLATE_DEPTH: usize = 8;

/// Reads `path` beneath the scope's directory.
pub(crate) fn read(scope: &Scope, path: &str, function: &str) -> Result<String, String> {
    let Some(root) = &scope.files else {
        return Err(format!(
            "{function}(...) reads a file beside the document, and there is no document \
             directory here"
        ));
    };
    let relative = Path::new(path);
    if path.is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!(
            "{function}({path:?}): the path is relative to the document's directory and may \
             not leave it (no absolute path, no ..)"
        ));
    }
    let full = root.join(relative);
    let inside = |p: &Path| -> Result<PathBuf, String> {
        p.canonicalize()
            .map_err(|e| format!("{function}({path:?}): {}", plain(&e)))
    };
    let (real_root, real) = (inside(root)?, inside(&full)?);
    if !real.starts_with(&real_root) {
        return Err(format!(
            "{function}({path:?}): the file is a link to outside the document's directory"
        ));
    }
    let meta =
        std::fs::metadata(&real).map_err(|e| format!("{function}({path:?}): {}", plain(&e)))?;
    if !meta.is_file() {
        return Err(format!("{function}({path:?}): not a file"));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{function}({path:?}): the file is {} bytes, over the limit of {MAX_FILE_BYTES}",
            meta.len()
        ));
    }
    let bytes = std::fs::read(&real).map_err(|e| format!("{function}({path:?}): {}", plain(&e)))?;
    String::from_utf8(bytes)
        .map_err(|_| format!("{function}({path:?}): the file is not UTF-8 text"))
}

fn plain(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "no such file beside the document".to_owned(),
        _ => e.to_string(),
    }
}

/// One piece of a template file.
#[derive(Debug)]
enum Piece {
    /// A line of text, with its line number, holding any interpolations.
    Line(usize, String),
    For {
        line: usize,
        name: String,
        over: Expr,
        body: Vec<Piece>,
    },
    If {
        line: usize,
        test: Expr,
        then: Vec<Piece>,
        otherwise: Vec<Piece>,
    },
}

/// A block tag: a line that holds only `${{ for x in list }}`, `${{ if c }}`,
/// `${{ else }}` or `${{ end }}`.
enum Tag {
    For(String, String),
    If(String),
    Else,
    End,
}

fn tag(line: &str) -> Option<Tag> {
    let inner = line.trim().strip_prefix("${{")?.strip_suffix("}}")?.trim();
    if inner.contains("}}") {
        return None;
    }
    if inner == "else" {
        return Some(Tag::Else);
    }
    if inner == "end" {
        return Some(Tag::End);
    }
    if let Some(rest) = inner.strip_prefix("if ") {
        return Some(Tag::If(rest.trim().to_owned()));
    }
    let rest = inner.strip_prefix("for ")?;
    let (name, over) = rest.split_once(" in ")?;
    Some(Tag::For(name.trim().to_owned(), over.trim().to_owned()))
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Reads a template into pieces, blocks nested.
fn parse(text: &str, path: &str) -> Result<Vec<Piece>, String> {
    // The open blocks: what has gathered in each, and how it opened.
    enum Open {
        For(usize, String, Expr),
        If(usize, Expr, Option<Vec<Piece>>),
    }
    let mut stack: Vec<(Open, Vec<Piece>)> = Vec::new();
    let mut top: Vec<Piece> = Vec::new();
    let at = |n: usize| format!("{path}:{n}");
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let n = i + 1;
        let into =
            |stack: &mut Vec<(Open, Vec<Piece>)>, top: &mut Vec<Piece>, piece: Piece| match stack
                .last_mut()
            {
                Some((_, body)) => body.push(piece),
                None => top.push(piece),
            };
        match tag(line) {
            Some(Tag::For(name, over)) => {
                if !is_name(&name) {
                    return Err(format!(
                        "{}: {name:?} is not a usable name for the item of a for block",
                        at(n)
                    ));
                }
                let over = Expr::parse(&over).map_err(|e| format!("{}: {e}", at(n)))?;
                stack.push((Open::For(n, name, over), Vec::new()));
            }
            Some(Tag::If(test)) => {
                let test = Expr::parse_condition(&test).map_err(|e| format!("{}: {e}", at(n)))?;
                stack.push((Open::If(n, test, None), Vec::new()));
            }
            Some(Tag::Else) => match stack.last_mut() {
                Some((Open::If(_, _, then @ None), body)) => {
                    *then = Some(std::mem::take(body));
                }
                _ => {
                    return Err(format!(
                        "{}: else outside an if block, or a second else",
                        at(n)
                    ))
                }
            },
            Some(Tag::End) => {
                let Some((open, body)) = stack.pop() else {
                    return Err(format!("{}: end with no block open", at(n)));
                };
                let piece = match open {
                    Open::For(line, name, over) => Piece::For {
                        line,
                        name,
                        over,
                        body,
                    },
                    Open::If(line, test, None) => Piece::If {
                        line,
                        test,
                        then: body,
                        otherwise: Vec::new(),
                    },
                    Open::If(line, test, Some(then)) => Piece::If {
                        line,
                        test,
                        then,
                        otherwise: body,
                    },
                };
                into(&mut stack, &mut top, piece);
            }
            None => into(&mut stack, &mut top, Piece::Line(n, line.to_owned())),
        }
    }
    if let Some((open, _)) = stack.last() {
        let line = match open {
            Open::For(line, ..) | Open::If(line, ..) => *line,
        };
        return Err(format!("{}: this block has no end", at(line)));
    }
    Ok(top)
}

fn render(pieces: &[Piece], scope: &Scope, path: &str, out: &mut String) -> Result<(), String> {
    for piece in pieces {
        match piece {
            Piece::Line(n, line) => {
                if out.len() > MAX_TEMPLATE_OUTPUT {
                    return Err(format!(
                        "{path}:{n}: the template renders more than {MAX_TEMPLATE_OUTPUT} bytes"
                    ));
                }
                let template = Template::parse(line).map_err(|e| format!("{path}:{n}: {e}"))?;
                match template
                    .eval(scope)
                    .map_err(|e| format!("{path}:{n}: {e}"))?
                {
                    Value::String(text) => out.push_str(&text),
                    v @ (Value::Bool(_) | Value::Int(_) | Value::Uint(_) | Value::Float(_)) => {
                        out.push_str(&v.canonical());
                        if line.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    Value::Secret(_) => {
                        return Err(format!(
                            "{path}:{n}: a template is text placed in the open, so it cannot \
                             hold a secret"
                        ))
                    }
                    other => {
                        return Err(format!(
                            "{path}:{n}: the line gives {}, and a template line is text (use \
                             join or toJson)",
                            other.describe()
                        ))
                    }
                }
            }
            Piece::For {
                line,
                name,
                over,
                body,
            } => {
                let items = match over
                    .eval(scope)
                    .map_err(|e| format!("{path}:{line}: {e}"))?
                {
                    Value::List(items) => items,
                    Value::Map(map) => map
                        .into_iter()
                        .map(|(key, value)| {
                            Value::Map(BTreeMap::from([
                                ("key".to_owned(), Value::String(key)),
                                ("value".to_owned(), value),
                            ]))
                        })
                        .collect(),
                    other => {
                        return Err(format!(
                            "{path}:{line}: a for block goes over a list or a mapping, not {}",
                            other.describe()
                        ))
                    }
                };
                for item in items {
                    let inner = scope.clone().with(name, item);
                    render(body, &inner, path, out)?;
                }
            }
            Piece::If {
                line,
                test,
                then,
                otherwise,
            } => {
                let yes = test
                    .truth(scope)
                    .map_err(|e| format!("{path}:{line}: {e}"))?;
                render(if yes { then } else { otherwise }, scope, path, out)?;
            }
        }
    }
    Ok(())
}

/// `template(path, vars)`: the file rendered with `vars` as names beside
/// the document's own.
pub(crate) fn template(scope: &Scope, path: &str, vars: Option<&Value>) -> Result<String, String> {
    if scope.depth >= MAX_TEMPLATE_DEPTH {
        return Err(format!(
            "template({path:?}): templates call each other more than {MAX_TEMPLATE_DEPTH} deep"
        ));
    }
    let text = read(scope, path, "template")?;
    let pieces = parse(&text, path)?;
    let mut inner = scope.clone();
    inner.depth += 1;
    match vars {
        None | Some(Value::Null) => {}
        Some(Value::Map(vars)) => {
            for (name, value) in vars {
                if !is_name(name) {
                    return Err(format!(
                        "template({path:?}): {name:?} is not a usable name; a template reads \
                         a var as its name, so it is letters, digits and underscores"
                    ));
                }
                inner = inner.with(name, value.clone());
            }
        }
        Some(other) => {
            return Err(format!(
                "template({path:?}, vars): vars is a mapping of names to values, not {}",
                other.describe()
            ))
        }
    }
    let mut out = String::new();
    render(&pieces, &inner, path, &mut out)?;
    if out.len() > MAX_TEMPLATE_OUTPUT {
        return Err(format!(
            "template({path:?}): the template renders more than {MAX_TEMPLATE_OUTPUT} bytes"
        ));
    }
    Ok(out)
}
