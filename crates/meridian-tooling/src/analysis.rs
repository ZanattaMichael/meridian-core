//! What the language server answers with: completion, hover, definitions,
//! references and the outline.
//!
//! Nothing about the language or any target is written here. Field names,
//! their order and their documentation come from [`meridian_ir::schema`],
//! the tables the parser itself reads; resource types, params, states and
//! actions come from what each loaded plugin declares. A field added to the
//! language, or a plugin added to the plugin directory, shows up in every
//! answer without a change to this module.

use meridian_ir::schema::{self, Field, Role, Shape, Type};
use meridian_ir::Kind;
use meridian_sdk::{ParamKind, ParamSchema, ResourceSchema};

use crate::catalog::{pattern_parts, Catalog, PatternPart, Target};
use crate::check::{Parsed, Workspace};
use crate::syntax::{indent_of, parse_path, Cursor, Node, Place, Pos, Seg, Span};

/// What a completion inserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Field,
    Value,
    Reference,
    Type,
    Snippet,
    Function,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    /// A few words shown beside the label.
    pub detail: String,
    /// Markdown shown when the item is selected.
    pub doc: String,
    /// The text to insert, in place of `span`.
    pub insert: String,
    /// Whether `insert` uses snippet placeholders such as `$1`.
    pub snippet: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    pub span: Span,
    pub markdown: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub span: Span,
}

/// What kind of thing an outline entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Document,
    Resource,
    Output,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    /// The whole of what the symbol covers.
    pub span: Span,
    /// The name itself.
    pub selection: Span,
    pub children: Vec<Symbol>,
}

/// Where a path leads in the language.
#[derive(Debug, Default)]
struct Walk {
    /// The mapping the path ends inside, when it is one the language defines.
    shape: Option<&'static Shape>,
    /// The last field of the language the path went through.
    field: Option<&'static Field>,
    /// What follows after the path leaves the language, as inside `params`.
    beyond: Vec<Seg>,
    /// Whether the path left the language through a field it does not have.
    lost: bool,
}

fn walk(root: &'static Shape, path: &[Seg]) -> Walk {
    let mut out = Walk {
        shape: Some(root),
        ..Walk::default()
    };
    let mut list: Option<&'static Shape> = None;
    let mut free = false;
    for seg in path {
        if free {
            out.beyond.push(seg.clone());
            continue;
        }
        match seg {
            Seg::Key(key) => {
                let Some(field) = out.shape.and_then(|s| s.field(key)) else {
                    out.shape = None;
                    out.lost = true;
                    free = true;
                    continue;
                };
                out.field = Some(field);
                out.shape = None;
                list = None;
                match &field.ty {
                    Type::Object(next) => out.shape = Some(next),
                    Type::List(next) => list = Some(next),
                    Type::Params | Type::Values | Type::StringMap => free = true,
                    Type::String | Type::Enum(_) | Type::Bool | Type::StringList => {}
                }
            }
            Seg::Index(_) => {
                out.shape = list.take();
                if out.shape.is_none() {
                    out.lost = true;
                    free = true;
                }
            }
        }
    }
    out
}

/// One resource as the text declares it, parsed or not.
struct Declared<'a> {
    id: &'a str,
    r#type: &'a str,
    node: &'a Node,
    id_span: Option<Span>,
    line: usize,
}

/// The document the cursor is in.
struct Scope<'a> {
    file: &'a Parsed,
    root: Option<&'a Node>,
    kind: Option<Kind>,
    shape: &'static Shape,
    target_name: &'a str,
    target: Option<&'a Target>,
}

impl<'a> Scope<'a> {
    fn new(file: &'a Parsed, doc: usize, catalog: &'a Catalog) -> Scope<'a> {
        let root = file.file.docs.get(doc).and_then(|d| d.root.as_ref());
        let kind = root
            .and_then(|r| r.text("kind"))
            .and_then(schema::kind_named);
        let target_name = root
            .and_then(|r| r.get(&parse_path("spec.target")))
            .and_then(Node::scalar)
            .map_or("", |s| s.text.as_str());
        Scope {
            file,
            root,
            kind,
            // Until a kind is written the header fields are the same for
            // every kind, so any shape serves.
            shape: schema::document(kind.unwrap_or(Kind::ResourceSet)),
            target_name,
            target: catalog.target(target_name),
        }
    }

    fn resources(&self) -> Vec<Declared<'a>> {
        let Some(list) = self.root.and_then(|r| r.get(&parse_path("spec.resources"))) else {
            return Vec::new();
        };
        list.items()
            .iter()
            .filter_map(|item| {
                let node = item.value.as_ref()?;
                Some(Declared {
                    id: node.text("id").unwrap_or(""),
                    r#type: node.text("type").unwrap_or(""),
                    node,
                    id_span: node.child("id").and_then(Node::scalar).map(|s| s.span),
                    line: item.line,
                })
            })
            .collect()
    }

    fn declared(&self, id: &str) -> Option<Declared<'a>> {
        self.resources().into_iter().find(|r| r.id == id)
    }

    /// The resource a path is inside, when it is inside one.
    fn resource_at(&self, path: &[Seg]) -> Option<&'a Node> {
        match path {
            [Seg::Key(spec), Seg::Key(resources), Seg::Index(_), ..]
                if spec == "spec" && resources == "resources" =>
            {
                self.root?.get(&path[..3])
            }
            _ => None,
        }
    }

    fn schema_of(&self, type_name: &str) -> Option<&'a ResourceSchema> {
        self.target?.resource(type_name)
    }
}

fn code(text: &str) -> String {
    format!("`{text}`")
}

fn type_words(ty: &Type) -> &'static str {
    match ty {
        Type::String => "string",
        Type::Enum(_) => "one of a fixed set",
        Type::Object(_) => "mapping",
        Type::List(_) => "list",
        Type::StringMap => "mapping of names to strings",
        Type::Params => "mapping",
        Type::Values => "mapping, or an expression that gives one",
        Type::Bool => "true or false",
        Type::StringList => "list of strings",
    }
}

fn field_markdown(path: &str, field: &Field) -> String {
    let mut out = format!(
        "**{}** · {} · {}\n\n{}",
        code(path),
        if field.required {
            "required"
        } else {
            "optional"
        },
        type_words(&field.ty),
        field.doc
    );
    if let Type::Enum(choices) = &field.ty {
        out.push('\n');
        for choice in *choices {
            out.push_str(&format!("\n- {}: {}", code(choice.value), choice.doc));
        }
    }
    out
}

fn param_markdown(target: &str, type_name: &str, path: &str, param: &ParamSchema) -> String {
    let mut words = vec![if param.required {
        "required"
    } else if param.computed {
        "set by the tool"
    } else {
        "optional"
    }];
    words.push(param.kind.as_str());
    if param.deprecated {
        words.push("deprecated");
    }
    if param.sensitive {
        words.push("sensitive");
    }
    let mut out = format!(
        "**{}** · {}\n\nParam of {} on target {}.",
        code(path),
        words.join(" · "),
        code(type_name),
        code(target)
    );
    if !param.description.is_empty() {
        out.push_str(&format!("\n\n{}", param.description));
    }
    if !param.values.is_empty() {
        let values: Vec<String> = param.values.iter().map(|v| code(v)).collect();
        out.push_str(&format!("\n\nAccepts: {}", values.join(", ")));
    }
    if !param.params.is_empty() {
        let what = if param.kind == ParamKind::List {
            "Each item holds"
        } else {
            "Holds"
        };
        out.push_str(&format!("\n\n{what}: {}", param_list(&param.params)));
        if param.open {
            out.push_str(", and any other key");
        }
    }
    if param.computed {
        out.push_str(&format!(
            "\n\nThe tool sets it; read it with `${{id.{}}}`.",
            path
        ));
    }
    out
}

/// A type's params as one line: required ones first and bold, at most
/// [`MAX_LISTED`] named.
fn param_list(params: &[ParamSchema]) -> String {
    let mut names: Vec<String> = params
        .iter()
        .filter(|p| p.required)
        .map(|p| format!("**{}**", code(&p.name)))
        .collect();
    names.extend(params.iter().filter(|p| !p.required).map(|p| code(&p.name)));
    if names.len() > MAX_LISTED {
        let more = names.len() - MAX_LISTED;
        names.truncate(MAX_LISTED);
        names.push(format!("and {more} more"));
    }
    names.join(", ")
}

/// How many params a hover names before it stops. A tool's type can take
/// a hundred; the list is a reminder, not the reference.
const MAX_LISTED: usize = 40;

fn type_markdown(target: &Target, schema: &ResourceSchema) -> String {
    let mut out = format!(
        "**{}** · resource type of target {}",
        code(&schema.r#type),
        code(&target.name)
    );
    if !schema.description.is_empty() {
        out.push_str(&format!("\n\n{}", schema.description));
    }
    if !schema.source.is_empty() {
        out.push_str(&format!("\n\nDescribed by {}.", schema.source));
        if schema.open && schema.params.is_empty() {
            out.push_str(
                " Its params are read once a document uses the type and \
                 `meridian schema sync` is run again.",
            );
        }
    }
    if !schema.params.is_empty() {
        out.push_str("\n\n| Param | Value | |\n|---|---|---|");
        // What must be given first, then the rest in the tool's order; a
        // long type's table stops at a count rather than filling the screen.
        let mut params: Vec<&ParamSchema> = schema.params.iter().collect();
        params.sort_by_key(|p| (!p.required, p.computed));
        for p in params.iter().take(MAX_LISTED) {
            let note = if p.required {
                "**required.** "
            } else if p.computed {
                "set by the tool. "
            } else {
                ""
            };
            let description = first_sentence(&p.description).replace('|', "\\|");
            out.push_str(&format!(
                "\n| {} | {} | {note}{description} |",
                code(&p.name),
                p.kind.as_str(),
            ));
        }
        if params.len() > MAX_LISTED {
            out.push_str(&format!(
                "\n| … | | and {} more |",
                params.len() - MAX_LISTED
            ));
        }
    }
    if schema.open {
        out.push_str(
            "\n\nParams are passed through to the tool, so any param the tool takes is accepted.",
        );
    }
    if !schema.states.is_empty() {
        let states: Vec<String> = schema
            .states
            .iter()
            .map(|s| {
                if *s == schema.default_state {
                    format!("{} (default)", code(s))
                } else {
                    code(s)
                }
            })
            .collect();
        out.push_str(&format!("\n\nStates: {}", states.join(", ")));
    } else if !schema.open {
        out.push_str("\n\nTakes no state.");
    }
    if !schema.actions.is_empty() {
        let actions: Vec<String> = schema.actions.iter().map(|a| code(a)).collect();
        out.push_str(&format!("\n\nCan be notified to: {}", actions.join(", ")));
    }
    out
}

/// The first sentence of a description, for a table cell.
fn first_sentence(text: &str) -> String {
    let text = text.lines().next().unwrap_or("").trim();
    match text.find(". ") {
        Some(end) => text[..=end].to_owned(),
        None => text.to_owned(),
    }
}

fn target_markdown(target: &Target) -> String {
    let mut out = format!(
        "**{}** · {} target\n\nCan: {}",
        code(&target.name),
        target.category,
        target.can().join(", ")
    );
    if !target.versions.is_empty() {
        let versions: Vec<String> = target.versions.iter().map(|v| code(v)).collect();
        out.push_str(&format!("\n\nTool versions: {}", versions.join(", ")));
    }
    if target.knows_types() {
        let mut types: Vec<String> = target
            .types
            .iter()
            .filter(|t| t.source.is_empty())
            .map(|t| code(&t.r#type))
            .collect();
        if types.len() > MAX_LISTED {
            let more = types.len() - MAX_LISTED;
            types.truncate(MAX_LISTED);
            types.push(format!("and {more} more"));
        }
        out.push_str(&format!("\n\nResource types: {}", types.join(", ")));
    }
    if let Some(cache) = &target.cache {
        out.push_str(&format!(
            "\n\nTool schemas: {} types described by {}, synced {} ({}).",
            cache.types,
            cache.versions,
            cache.synced_at,
            cache.freshness.describe()
        ));
    }
    out
}

fn resource_markdown(r: &Declared<'_>) -> String {
    let mut out = format!("**{}** · resource of type {}", code(r.id), code(r.r#type));
    if let Some(state) = r.node.text("state") {
        out.push_str(&format!(" · state {}", code(state)));
    }
    let params: Vec<String> = r
        .node
        .child("params")
        .map(|p| {
            p.entries()
                .iter()
                .filter_map(|e| {
                    let value = e.value.as_ref()?.scalar()?;
                    (value.style != crate::syntax::Style::Block)
                        .then(|| format!("- {}: {}", code(&e.key), code(&value.text)))
                })
                .collect()
        })
        .unwrap_or_default();
    if !params.is_empty() {
        out.push_str(&format!("\n\n{}", params.join("\n")));
    }
    out.push_str(&format!("\n\nDeclared on line {}.", r.line + 1));
    out
}

/// A `${...}` reference the cursor is inside: the text between `${` and the
/// cursor, and where it starts.
fn open_reference(line: &str, col: usize) -> Option<(usize, &str)> {
    let before = line.get(..col)?;
    let open = before.rfind("${")?;
    // `$${` is a literal `${`, not a reference.
    if open > 0 && before.as_bytes()[open - 1] == b'$' {
        return None;
    }
    let inside = &before[open + 2..];
    if inside.contains('}') {
        return None;
    }
    Some((open + 2, inside))
}

/// A `${{ ... }}` expression the cursor is inside: where the text after
/// `${{` starts, and that text up to the cursor.
fn open_interpolation(line: &str, col: usize) -> Option<(usize, &str)> {
    let before = line.get(..col)?;
    let open = before.rfind("${{")?;
    // `$${{` is literal text, not an expression.
    if open > 0 && before.as_bytes()[open - 1] == b'$' {
        return None;
    }
    let inside = &before[open + 3..];
    if inside.contains("}}") {
        return None;
    }
    Some((open + 3, inside))
}

/// The identifier being typed at the end of an expression: letters, digits,
/// `_` and `.`, so `data.env` is one word and `upper(da` ends in `da`.
fn expression_word(inside: &str) -> &str {
    let start = inside
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
        .map_or(0, |i| i + 1);
    &inside[start..]
}

/// The `${...}` reference that covers `col`, whole: its text and span.
fn reference_at(line: &str, line_no: usize, col: usize) -> Option<(&str, Span)> {
    let mut from = 0;
    while let Some(found) = line[from..].find("${") {
        let open = from + found;
        let close = open + line[open..].find('}')?;
        let escaped = open > 0 && line.as_bytes()[open - 1] == b'$';
        if !escaped && open <= col && col <= close {
            return Some((
                &line[open + 2..close],
                Span::on_line(line_no, open + 2, close),
            ));
        }
        from = close + 1;
    }
    None
}

/// The leading name of a reference: `web_vm` of `web_vm.public_ip`.
fn head(expr: &str) -> &str {
    let end = expr
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(expr.len());
    &expr[..end]
}

struct Completer<'a> {
    scope: Scope<'a>,
    workspace: &'a Workspace,
    catalog: &'a Catalog,
    cursor: Cursor,
    /// Spaces to add to the lines a multi-line insert continues on, for a
    /// key that sits after a list dash.
    hang: usize,
    out: Vec<Completion>,
}

impl Completer<'_> {
    fn push(&mut self, label: &str, kind: CompletionKind, detail: &str, doc: &str, insert: &str) {
        self.out.push(Completion {
            label: label.to_owned(),
            kind,
            detail: detail.to_owned(),
            doc: doc.to_owned(),
            insert: insert.to_owned(),
            snippet: false,
            span: self.cursor.span,
        });
    }

    fn snippet(
        &mut self,
        label: &str,
        kind: CompletionKind,
        detail: &str,
        doc: &str,
        insert: &str,
    ) {
        // An editor indents continuation lines to the current line's own
        // indentation; a key after a dash sits further in than that.
        let pad = " ".repeat(self.hang);
        let insert = insert.replace('\n', &format!("\n{pad}"));
        self.push(label, kind, detail, doc, &insert);
        if let Some(last) = self.out.last_mut() {
            last.snippet = true;
        }
    }

    fn value(&mut self, label: &str, detail: &str, doc: &str) {
        self.push(label, CompletionKind::Value, detail, doc, label);
    }

    /// The fields of a shape that the mapping does not have yet.
    fn fields(&mut self, shape: &'static Shape, path: &str, present: &[String], bare: bool) {
        for field in shape.fields {
            if present.iter().any(|k| k == field.name) && self.cursor.word != field.name {
                continue;
            }
            let full = if path.is_empty() {
                field.name.to_owned()
            } else {
                format!("{path}.{}", field.name)
            };
            let doc = field_markdown(&full, field);
            let detail = if field.required { "required" } else { "" };
            if bare {
                self.push(field.name, CompletionKind::Field, detail, &doc, field.name);
                continue;
            }
            let insert = match &field.ty {
                Type::String => format!("{}: $0", field.name),
                Type::Enum(choices) if choices.len() == 1 => {
                    format!("{}: {}", field.name, choices[0].value)
                }
                Type::Enum(choices) => {
                    let values: Vec<&str> = choices.iter().map(|c| c.value).collect();
                    format!("{}: ${{1|{}|}}", field.name, values.join(","))
                }
                Type::Object(_) | Type::Params | Type::Values | Type::StringMap => {
                    format!("{}:\n  $0", field.name)
                }
                Type::List(item) => {
                    let first = item.fields.first().map_or("", |f| f.name);
                    format!("{}:\n  - {first}: $0", field.name)
                }
                Type::Bool => format!("{}: ${{1|true,false|}}", field.name),
                Type::StringList => format!("{}:\n  - $0", field.name),
            };
            self.snippet(field.name, CompletionKind::Field, detail, &doc, &insert);
        }
    }

    fn keys(&mut self) {
        let path = self.cursor.path.clone();
        let w = walk(self.scope.shape, &path);
        let node = self.scope.root.and_then(|r| r.get(&path));
        let present: Vec<String> = node
            .map(|n| n.entries().iter().map(|e| e.key.clone()).collect())
            .unwrap_or_default();
        // A key that already has its colon is being renamed, not started.
        let bare = self
            .scope
            .file
            .file
            .lines
            .get(self.cursor.span.start.line)
            .is_some_and(|l| {
                l[self.cursor.span.end.col.min(l.len())..]
                    .trim_start()
                    .starts_with(':')
            });

        if let (Some(shape), true) = (w.shape, w.beyond.is_empty()) {
            let shown = crate::syntax::show_path(&path);
            // Index steps are noise in a field's name.
            let shown = strip_indexes(&shown);
            if path.is_empty() && present.is_empty() {
                self.documents();
            }
            if shape.name == schema::RESOURCE.name && present.is_empty() {
                self.resource_snippets();
            }
            // With no kind written, `spec` could be either kind's; offer
            // what both have rather than guess.
            if self.scope.kind.is_none() && shape.name == schema::RESOURCE_SET_SPEC.name {
                self.fields(shape, &shown, &present, bare);
                let extra: Vec<&Field> = schema::INFRASTRUCTURE_SPEC
                    .fields
                    .iter()
                    .filter(|f| shape.field(f.name).is_none())
                    .collect();
                for field in extra {
                    let doc = field_markdown(&format!("{shown}.{}", field.name), field);
                    self.push(
                        field.name,
                        CompletionKind::Field,
                        "Infrastructure only",
                        &doc,
                        &format!("{}: ", field.name),
                    );
                }
                return;
            }
            self.fields(shape, &shown, &present, bare);
            return;
        }
        if w.field.map(|f| f.role) == Some(Role::ResourceParams) {
            self.params(&path, &w.beyond, &present, bare);
        }
    }

    /// The params the resource's type takes that are not set yet, at the
    /// level of `params` the cursor is in: the type's own, or those of the
    /// mapping (or list item) the keys in `beyond` lead to.
    fn params(&mut self, path: &[Seg], beyond: &[Seg], present: &[String], bare: bool) {
        let Some(resource) = self.scope.resource_at(path) else {
            return;
        };
        let type_name = resource.text("type").unwrap_or("");
        let Some(schema) = self.scope.schema_of(type_name) else {
            return;
        };
        let keys = param_keys(beyond);
        let Some(level) = schema.at_path(&keys) else {
            return;
        };
        let (listed, prefix) = match level {
            None => (&schema.params, String::new()),
            Some(p) => (&p.params, format!("{}.", keys.join("."))),
        };
        let target = self.scope.target_name.to_owned();
        // What must be given is offered first; the rest keep the order the
        // plugin lists them in. What the tool sets is not offered: a
        // document does not write it.
        let mut params: Vec<&ParamSchema> = listed.iter().filter(|p| !p.computed).collect();
        params.sort_by_key(|p| (!p.required, p.deprecated));
        for param in params {
            if present.contains(&param.name) && self.cursor.word != param.name {
                continue;
            }
            let doc = param_markdown(
                &target,
                type_name,
                &format!("{prefix}{}", param.name),
                param,
            );
            let mut detail = if param.required {
                format!("required · {}", param.kind.as_str())
            } else {
                param.kind.as_str().to_owned()
            };
            if param.deprecated {
                detail.push_str(" · deprecated");
            }
            if bare {
                self.push(
                    &param.name,
                    CompletionKind::Field,
                    &detail,
                    &doc,
                    &param.name,
                );
                continue;
            }
            let insert = match param.kind {
                ParamKind::Bool => format!("{}: ${{1|true,false|}}", param.name),
                ParamKind::List if !param.params.is_empty() => {
                    let first = param
                        .params
                        .iter()
                        .find(|p| p.required)
                        .or(param.params.first())
                        .map_or("", |p| p.name.as_str());
                    format!("{}:\n  - {first}: $0", param.name)
                }
                ParamKind::List => format!("{}:\n  - $0", param.name),
                ParamKind::Map => format!("{}:\n  $0", param.name),
                // Quoted, so a mode is never read as a number.
                _ if param.name == "mode" => format!("{}: \"${{1:0644}}\"", param.name),
                _ if !param.values.is_empty() => {
                    format!("{}: ${{1|{}|}}", param.name, param.values.join(","))
                }
                _ => format!("{}: $0", param.name),
            };
            self.snippet(&param.name, CompletionKind::Field, &detail, &doc, &insert);
        }
    }

    /// Whole documents, offered in an empty file.
    fn documents(&mut self) {
        let target = |kind: Kind| {
            self.catalog
                .targets()
                .find(|t| t.refuses_kind(kind).is_none())
                .map_or("target", |t| t.name.as_str())
                .to_owned()
        };
        let api = schema::API_VERSIONS[0].value;
        let set = format!(
            "apiVersion: {api}\nkind: ResourceSet\nmetadata:\n  name: ${{1:name}}\nspec:\n  \
             target: ${{2:{}}}\n  targetHost:\n    from: inline\n    host: ${{3:host.example.com}}\n  \
             resources:\n    - id: ${{4:id}}\n      type: $0",
            target(Kind::ResourceSet)
        );
        let infra = format!(
            "apiVersion: {api}\nkind: Infrastructure\nmetadata:\n  name: ${{1:name}}\nspec:\n  \
             target: ${{2:{}}}\n  resources:\n    - id: ${{3:id}}\n      type: $0",
            target(Kind::Infrastructure)
        );
        self.snippet(
            "ResourceSet document",
            CompletionKind::Snippet,
            "a new document",
            schema::KINDS[1].doc,
            &set,
        );
        self.snippet(
            "Infrastructure document",
            CompletionKind::Snippet,
            "a new document",
            schema::KINDS[0].doc,
            &infra,
        );
    }

    /// A whole resource of each type the target describes, with its
    /// required params laid out.
    fn resource_snippets(&mut self) {
        let Some(target) = self.scope.target else {
            return;
        };
        let described: Vec<&ResourceSchema> = target
            .types
            .iter()
            .filter(|t| !t.is_pattern() && !t.params.is_empty())
            .collect();
        for t in described {
            let mut insert = format!("id: ${{1:{}_id}}\ntype: {}", t.r#type, t.r#type);
            let required: Vec<&str> = t
                .params
                .iter()
                .filter(|p| p.required)
                .map(|p| p.name.as_str())
                .collect();
            if !required.is_empty() {
                insert.push_str("\nparams:");
                for (i, name) in required.iter().enumerate() {
                    insert.push_str(&format!("\n  {name}: ${}", i + 2));
                }
            }
            let doc = type_markdown(target, t);
            self.snippet(
                &format!("{} resource", t.r#type),
                CompletionKind::Snippet,
                &target.name,
                &doc,
                &insert,
            );
        }
    }

    fn resource_ids(&mut self, except: Option<&str>) {
        for r in self.scope.resources() {
            if r.id.is_empty() || Some(r.id) == except {
                continue;
            }
            let doc = resource_markdown(&r);
            self.push(r.id, CompletionKind::Reference, r.r#type, &doc, r.id);
        }
    }

    fn values(&mut self) {
        let path = self.cursor.path.clone();
        let w = walk(self.scope.shape, &path);
        let Some(field) = w.field else { return };
        if w.lost {
            return;
        }
        let resource = self.scope.resource_at(&path);

        if !w.beyond.is_empty() {
            // A value inside params: the param the keys lead to, however
            // deep. An expression being typed in it is completed as one.
            if field.role != Role::ResourceParams {
                return;
            }
            let keys = param_keys(&w.beyond);
            let type_name = resource.and_then(|r| r.text("type")).unwrap_or("");
            let Some(Some(param)) = self
                .scope
                .schema_of(type_name)
                .and_then(|s| s.at_path(&keys))
            else {
                return;
            };
            if param.kind == ParamKind::Bool {
                self.value("true", "", "");
                self.value("false", "", "");
            }
            for v in &param.values {
                self.value(v, "", "");
            }
            return;
        }

        if let Type::Enum(choices) = &field.ty {
            for choice in *choices {
                self.value(choice.value, "", choice.doc);
            }
            return;
        }
        match field.role {
            Role::Target => {
                let targets: Vec<&Target> = self.catalog.targets().collect();
                for t in targets {
                    // A target that cannot take this kind of document is
                    // left out, not offered and then refused.
                    if self.scope.kind.is_some_and(|k| t.refuses_kind(k).is_some()) {
                        continue;
                    }
                    self.value(&t.name, t.category.as_str(), &target_markdown(t));
                }
            }
            Role::TargetVersion => {
                let versions = self
                    .scope
                    .target
                    .map(|t| t.versions.clone())
                    .unwrap_or_default();
                for v in versions {
                    self.value(&v, self.scope.target_name, "");
                }
            }
            Role::ResourceType => {
                let Some(target) = self.scope.target else {
                    return;
                };
                for t in &target.types {
                    let doc = type_markdown(target, t);
                    if !t.is_pattern() {
                        self.push(
                            &t.r#type,
                            CompletionKind::Type,
                            &target.name,
                            &doc,
                            &t.r#type,
                        );
                        continue;
                    }
                    // A pattern becomes a snippet with a stop per placeholder.
                    let mut insert = String::new();
                    let mut stop = 0;
                    for part in pattern_parts(&t.r#type) {
                        match part {
                            PatternPart::Literal(text) => insert.push_str(text),
                            PatternPart::Placeholder(name) => {
                                stop += 1;
                                insert.push_str(&format!("${{{stop}:{name}}}"));
                            }
                        }
                    }
                    self.snippet(&t.r#type, CompletionKind::Type, "pattern", &doc, &insert);
                }
            }
            Role::ResourceState => {
                let type_name = resource.and_then(|r| r.text("type")).unwrap_or("");
                let Some(schema) = self.scope.schema_of(type_name) else {
                    return;
                };
                for state in &schema.states {
                    let detail = if *state == schema.default_state {
                        "default"
                    } else {
                        ""
                    };
                    self.value(state, detail, "");
                }
            }
            Role::ResourceRef => {
                // An entry naming another document offers that document's
                // resources.
                let other = self
                    .scope
                    .root
                    .and_then(|r| r.get(&path[..path.len() - 1]))
                    .and_then(|n| n.text("document"))
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned);
                if let Some(other) = other {
                    let mut found = Vec::new();
                    for file in &self.workspace.files {
                        for d in file.docs.iter().filter(|d| d.doc.name() == other) {
                            for r in d.doc.resources() {
                                found.push((r.id.clone(), r.r#type.clone()));
                            }
                        }
                    }
                    for (id, ty) in found {
                        let doc = format!("Resource of {}.", code(&other));
                        self.push(&id, CompletionKind::Reference, &ty, &doc, &id);
                    }
                    return;
                }
                let own = resource.and_then(|r| r.text("id")).map(str::to_owned);
                self.resource_ids(own.as_deref());
            }
            Role::DocumentRef => {
                let own = self
                    .scope
                    .root
                    .and_then(|r| r.child("metadata"))
                    .and_then(|m| m.text("name"))
                    .map(str::to_owned);
                let mut found = Vec::new();
                for file in &self.workspace.files {
                    for d in &file.docs {
                        if Some(d.doc.name()) != own.as_deref() {
                            found.push((d.doc.name().to_owned(), d.doc.kind(), file.name.clone()));
                        }
                    }
                }
                for (name, kind, file) in found {
                    self.push(
                        &name,
                        CompletionKind::Reference,
                        &kind.to_string(),
                        &format!("{kind} document in `{file}`."),
                        &name,
                    );
                }
            }
            Role::NotifyAction => {
                // The actions of whatever this notify names.
                let notified = self
                    .scope
                    .root
                    .and_then(|r| r.get(&path[..path.len() - 1]))
                    .and_then(|n| n.text("resource"))
                    .and_then(|id| self.scope.declared(id))
                    .map(|r| r.r#type.to_owned());
                let Some(schema) = notified.as_deref().and_then(|t| self.scope.schema_of(t)) else {
                    return;
                };
                for action in &schema.actions {
                    self.value(action, &schema.r#type, "");
                }
            }
            Role::InfrastructureRef => {
                for file in &self.workspace.files {
                    for d in &file.docs {
                        if d.doc.kind() == Kind::Infrastructure {
                            let detail = format!("target {}", d.doc.target());
                            self.push(
                                d.doc.name(),
                                CompletionKind::Reference,
                                &detail,
                                &format!("Infrastructure document in `{}`.", file.name),
                                d.doc.name(),
                            );
                        }
                    }
                }
            }
            Role::OutputRef => {
                let named = self
                    .scope
                    .root
                    .and_then(|r| r.get(&path[..path.len() - 1]))
                    .and_then(|n| n.text("ref"))
                    .unwrap_or("");
                let from = self.scope.file.name.clone();
                let found = self.workspace.infrastructure(&from, named);
                if let Some(infra) = found.and_then(|(_, d)| d.doc.as_infrastructure()) {
                    for o in &infra.spec.outputs {
                        self.push(
                            &o.name,
                            CompletionKind::Reference,
                            named,
                            &format!("Output of {}: {}", code(named), code(&o.value)),
                            &o.name,
                        );
                    }
                }
            }
            Role::Condition => {
                self.snippet(
                    "data.",
                    CompletionKind::Snippet,
                    "a value given with --data or --set",
                    "Reads a value from the data, as in \
                     `data.env == 'prod'`. Give them with `--data` or `--set`.",
                    "data.${1:key} == '${2:value}'",
                );
                self.snippet(
                    "defined()",
                    CompletionKind::Snippet,
                    "whether a value was given",
                    "True when the named value was given with `--data`.",
                    "defined(data.${1:key})",
                );
                // What the document itself declares for a condition to read.
                let spec = self.scope.root.and_then(|r| r.child("spec"));
                let mut declared: Vec<(String, &str)> = Vec::new();
                for (prefix, field, what) in [
                    ("cond", "conditions", "a named condition of this document"),
                    ("var", "variables", "a variable of this document"),
                ] {
                    for entry in spec
                        .and_then(|s| s.child(field))
                        .map_or(&[][..], Node::entries)
                    {
                        declared.push((format!("{prefix}.{}", entry.key), what));
                    }
                }
                for item in spec
                    .and_then(|s| s.child("secrets"))
                    .map_or(&[][..], Node::items)
                {
                    if let Some(name) = item.value.as_ref().and_then(|v| v.text("name")) {
                        declared.push((format!("secret.{name}"), "a secret of this document"));
                    }
                }
                for (label, what) in declared {
                    self.value(&label, what, "");
                }
                self.functions();
            }
            _ => {}
        }
    }

    /// Every function of the expression language, as a snippet that opens
    /// its parentheses, with the reference's words beside it.
    fn functions(&mut self) {
        for f in meridian_expr::functions() {
            let insert = if f.min_args == 0 {
                format!("{}()", f.name)
            } else {
                format!("{}($1)", f.name)
            };
            self.snippet(
                &format!("{}()", f.name),
                CompletionKind::Function,
                &f.signature[f.name.len()..],
                &f.markdown(),
                &insert,
            );
        }
    }

    /// Inside `${{`: the names an expression may read, and the functions.
    fn interpolation(&mut self, start: usize, inside: &str) {
        let line = self.cursor.span.start.line;
        let word = expression_word(inside);
        let col = start + inside.len();
        self.cursor.span = Span::on_line(line, col - word.len(), col);
        self.cursor.word = word.to_owned();
        let spec = self.scope.root.and_then(|r| r.child("spec"));
        self.snippet(
            "data.",
            CompletionKind::Reference,
            "a value given with --data or --set",
            "Reads a value from the data, as in `data.env`. Give them with `--data` or `--set`.",
            "data.${1:key}",
        );
        for (prefix, field, what) in [
            ("var", "variables", "a variable of this document"),
            ("cond", "conditions", "a named condition of this document"),
        ] {
            for entry in spec
                .and_then(|s| s.child(field))
                .map_or(&[][..], Node::entries)
            {
                let value = entry
                    .value
                    .as_ref()
                    .and_then(Node::scalar)
                    .map_or(String::new(), |s| s.text.clone());
                self.push(
                    &format!("{prefix}.{}", entry.key),
                    CompletionKind::Reference,
                    what,
                    &format!("**{prefix}.{}**: {}", entry.key, code(&value)),
                    &format!("{prefix}.{}", entry.key),
                );
            }
        }
        for item in spec
            .and_then(|s| s.child("secrets"))
            .map_or(&[][..], Node::items)
        {
            if let Some(name) = item.value.as_ref().and_then(|v| v.text("name")) {
                self.push(
                    &format!("secret.{name}"),
                    CompletionKind::Reference,
                    "a secret of this document",
                    "A reference to the secret; its value is never shown.",
                    &format!("secret.{name}"),
                );
            }
        }
        self.functions();
    }

    /// Inside `${`: resource ids, then the params of the one named.
    fn reference(&mut self, start: usize, inside: &str) -> bool {
        let line = self.cursor.span.start.line;
        let col = start + inside.len();
        match inside.rfind('.') {
            None => {
                self.cursor.span = Span::on_line(line, start, col);
                self.resource_ids(None);
            }
            Some(dot) => {
                self.cursor.span = Span::on_line(line, start + dot + 1, col);
                let Some(r) = self.scope.declared(head(inside)) else {
                    return true;
                };
                let keys: Vec<(String, String)> = r
                    .node
                    .child("params")
                    .map(|p| {
                        p.entries()
                            .iter()
                            .map(|e| {
                                let value = e
                                    .value
                                    .as_ref()
                                    .and_then(Node::scalar)
                                    .map_or(String::new(), |s| s.text.clone());
                                (e.key.clone(), value)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let written: Vec<String> = keys.iter().map(|(k, _)| k.clone()).collect();
                for (key, value) in keys {
                    self.push(&key, CompletionKind::Reference, &value, "", &key);
                }
                // What the type's schema says can be read from the resource
                // beyond what is written: what the tool sets, and the rest
                // of its params.
                let target = self.scope.target_name.to_owned();
                let type_name = r.r#type.to_owned();
                let mut extra: Vec<ParamSchema> = self
                    .scope
                    .schema_of(&type_name)
                    .map(|s| {
                        s.params
                            .iter()
                            .filter(|p| !written.contains(&p.name))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                extra.sort_by_key(|p| !p.computed);
                for p in extra {
                    let detail = if p.computed {
                        format!("set by the tool · {}", p.kind.as_str())
                    } else {
                        p.kind.as_str().to_owned()
                    };
                    let doc = param_markdown(&target, &type_name, &p.name, &p);
                    self.push(&p.name, CompletionKind::Reference, &detail, &doc, &p.name);
                }
            }
        }
        true
    }
}

/// The keys of a path inside `params`, with list indexes left out: an
/// item of a list is described by the list's own params.
fn param_keys(beyond: &[Seg]) -> Vec<&str> {
    beyond
        .iter()
        .filter_map(|s| match s {
            Seg::Key(k) => Some(k.as_str()),
            Seg::Index(_) => None,
        })
        .collect()
}

fn strip_indexes(path: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for c in path.chars() {
        match c {
            '[' => skip = true,
            ']' => skip = false,
            _ if !skip => out.push(c),
            _ => {}
        }
    }
    out
}

/// What can be typed at `pos` in the file called `name`.
pub fn complete(workspace: &Workspace, catalog: &Catalog, name: &str, pos: Pos) -> Vec<Completion> {
    let Some(file) = workspace.file(name) else {
        return Vec::new();
    };
    let Some(mut cursor) = file.file.cursor(pos) else {
        return Vec::new();
    };
    let line = file.file.lines.get(pos.line).map_or("", String::as_str);
    let scope = Scope::new(file, cursor.doc, catalog);

    // A lone word under a field that holds a mapping is the start of a key
    // inside it, not the field's value.
    if cursor.place == Place::Value {
        let w = walk(scope.shape, &cursor.path);
        let holds_mapping = matches!(
            w.field.map(|f| &f.ty),
            Some(Type::Object(_) | Type::Params | Type::Values | Type::StringMap)
        ) && w.beyond.is_empty();
        let item = matches!(cursor.path.last(), Some(Seg::Index(_))) && w.shape.is_some();
        let own_line = scope
            .root
            .and_then(|r| r.get(&cursor.path))
            .is_some_and(|n| n.scalar().is_some())
            && !line[..cursor.span.start.col.min(line.len())].contains(':');
        if (holds_mapping || item) && (own_line || cursor.word.is_empty()) && !line.contains(": ") {
            cursor.place = Place::Key;
        }
    }

    let hang = cursor.span.start.col.saturating_sub(indent_of(line));
    let mut completer = Completer {
        scope,
        workspace,
        catalog,
        cursor,
        hang,
        out: Vec::new(),
    };
    if let Some((start, inside)) = open_interpolation(line, pos.col) {
        completer.interpolation(start, inside);
        return completer.out;
    }
    if let Some((start, inside)) = open_reference(line, pos.col) {
        completer.reference(start, inside);
        return completer.out;
    }
    match completer.cursor.place {
        Place::Key => completer.keys(),
        Place::Value => completer.values(),
    }
    completer.out
}

/// What the thing at `pos` refers to.
enum Referent<'a> {
    Resource(Declared<'a>),
    Infrastructure(String),
    Output { infra: String, name: String },
}

/// Finds the reference under the cursor: a `dependsOn` or `notifies` target,
/// a `${...}` reference, or a `targetHost` ref or output.
fn referent<'a>(scope: &Scope<'a>, cursor: &Cursor, pos: Pos) -> Option<(Referent<'a>, Span)> {
    let line = scope.file.file.lines.get(pos.line)?;
    if let Some((expr, span)) = reference_at(line, pos.line, pos.col) {
        let name = head(expr);
        let r = scope.declared(name)?;
        let span = Span::on_line(span.start.line, span.start.col, span.start.col + name.len());
        return Some((Referent::Resource(r), span));
    }
    if cursor.place != Place::Value {
        return None;
    }
    let w = walk(scope.shape, &cursor.path);
    let field = w.field.filter(|_| w.beyond.is_empty() && !w.lost)?;
    let parent = scope.root?.get(&cursor.path[..cursor.path.len() - 1]);
    match field.role {
        Role::ResourceRef => {
            let r = scope.declared(&cursor.word)?;
            Some((Referent::Resource(r), cursor.span))
        }
        Role::InfrastructureRef => {
            Some((Referent::Infrastructure(cursor.word.clone()), cursor.span))
        }
        Role::OutputRef => Some((
            Referent::Output {
                infra: parent?.text("ref")?.to_owned(),
                name: cursor.word.clone(),
            },
            cursor.span,
        )),
        _ => None,
    }
}

/// Where an Infrastructure document, or one of its outputs, is declared.
fn infrastructure(
    workspace: &Workspace,
    from: &str,
    name: &str,
    output: Option<&str>,
) -> Option<Location> {
    let (file, d) = workspace.infrastructure(from, name)?;
    let path = match output {
        None => "metadata.name".to_owned(),
        Some(output) => {
            let infra = d.doc.as_infrastructure()?;
            let index = infra.spec.outputs.iter().position(|o| o.name == output)?;
            format!("spec.outputs[{index}].name")
        }
    };
    let located = file.file.locate(d.index, &parse_path(&path))?;
    Some(Location {
        file: file.name.clone(),
        span: located.span(&file.file),
    })
}

/// The function name under `col` inside an expression: `upper` of
/// `upper(data.x)` when the cursor is on it, with its span.
fn function_at(line: &str, line_no: usize, col: usize) -> Option<(&str, Span)> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let col = col.min(line.len());
    let start = line[..col]
        .rfind(|c: char| !is_word(c))
        .map_or(0, |i| i + 1);
    let end = line[col..]
        .find(|c: char| !is_word(c))
        .map_or(line.len(), |i| col + i);
    let word = &line[start..end];
    if word.is_empty() || !line[end..].trim_start().starts_with('(') {
        return None;
    }
    // Only inside an expression: a `when` value, or `${{ }}`.
    Some((word, Span::on_line(line_no, start, end)))
}

/// Documentation for whatever is at `pos`.
pub fn hover(workspace: &Workspace, catalog: &Catalog, name: &str, pos: Pos) -> Option<Hover> {
    let file = workspace.file(name)?;
    let cursor = file.file.cursor(pos)?;
    let scope = Scope::new(file, cursor.doc, catalog);

    // A function of the expression language, where an expression can be.
    if let Some(line) = file.file.lines.get(pos.line) {
        let w = walk(scope.shape, &cursor.path);
        let in_condition = cursor.place == Place::Value
            && w.beyond.is_empty()
            && w.field.map(|f| f.role) == Some(Role::Condition);
        let in_interpolation = open_interpolation(line, pos.col).is_some()
            || line[..pos.col.min(line.len())]
                .rfind("${{")
                .is_some_and(|open| line[open..].contains("}}"));
        if in_condition || in_interpolation {
            if let Some((word, span)) = function_at(line, pos.line, pos.col) {
                if let Some(f) = meridian_expr::function(word) {
                    return Some(Hover {
                        span,
                        markdown: f.markdown(),
                    });
                }
            }
        }
    }

    if let Some((referent, span)) = referent(&scope, &cursor, pos) {
        let markdown = match referent {
            Referent::Resource(r) => resource_markdown(&r),
            Referent::Infrastructure(infra) => {
                let doc = workspace
                    .infrastructure(name, &infra)?
                    .1
                    .doc
                    .as_infrastructure()?;
                let outputs: Vec<String> = doc.spec.outputs.iter().map(|o| code(&o.name)).collect();
                format!(
                    "**{}** · Infrastructure document · target {}\n\nOutputs: {}",
                    code(&infra),
                    code(&doc.spec.target),
                    if outputs.is_empty() {
                        "none".to_owned()
                    } else {
                        outputs.join(", ")
                    }
                )
            }
            Referent::Output {
                infra,
                name: output,
            } => {
                let doc = workspace
                    .infrastructure(name, &infra)?
                    .1
                    .doc
                    .as_infrastructure()?;
                let output = doc.output(&output)?;
                format!(
                    "**{}** · output of {}\n\nValue: {}",
                    code(&output.name),
                    code(&infra),
                    code(&output.value)
                )
            }
        };
        return Some(Hover { span, markdown });
    }

    let w = walk(scope.shape, &cursor.path);
    let shown = strip_indexes(&crate::syntax::show_path(&cursor.path));
    match cursor.place {
        Place::Key => {
            if w.beyond.is_empty() {
                if let Some(field) = w.shape.and_then(|s| s.field(&cursor.word)) {
                    let path = if shown.is_empty() {
                        field.name.to_owned()
                    } else {
                        format!("{shown}.{}", field.name)
                    };
                    return Some(Hover {
                        span: cursor.span,
                        markdown: field_markdown(&path, field),
                    });
                }
            }
            if w.field.map(|f| f.role) == Some(Role::ResourceParams) {
                let type_name = scope.resource_at(&cursor.path)?.text("type")?;
                let mut keys = param_keys(&w.beyond);
                keys.push(cursor.word.as_str());
                let param = scope.schema_of(type_name)?.at_path(&keys)??;
                return Some(Hover {
                    span: cursor.span,
                    markdown: param_markdown(scope.target_name, type_name, &keys.join("."), param),
                });
            }
            None
        }
        Place::Value => {
            let field = w.field.filter(|_| w.beyond.is_empty() && !w.lost)?;
            let markdown = match (&field.ty, field.role) {
                (Type::Enum(choices), _) => {
                    let choice = choices.iter().find(|c| c.value == cursor.word)?;
                    format!("**{}**\n\n{}", code(choice.value), choice.doc)
                }
                (_, Role::Target) => target_markdown(catalog.target(&cursor.word)?),
                (_, Role::ResourceType) => {
                    type_markdown(scope.target?, scope.schema_of(&cursor.word)?)
                }
                (_, Role::ResourceState) => {
                    let type_name = scope.resource_at(&cursor.path)?.text("type")?;
                    let schema = scope.schema_of(type_name)?;
                    if !schema.states.contains(&cursor.word) {
                        return None;
                    }
                    format!(
                        "**{}** · state of {}{}",
                        code(&cursor.word),
                        code(type_name),
                        if cursor.word == schema.default_state {
                            " · the default"
                        } else {
                            ""
                        }
                    )
                }
                _ => return None,
            };
            Some(Hover {
                span: cursor.span,
                markdown,
            })
        }
    }
}

/// Where the thing at `pos` is declared.
pub fn definition(
    workspace: &Workspace,
    catalog: &Catalog,
    name: &str,
    pos: Pos,
) -> Option<Location> {
    let file = workspace.file(name)?;
    let cursor = file.file.cursor(pos)?;
    let scope = Scope::new(file, cursor.doc, catalog);
    let (referent, _) = referent(&scope, &cursor, pos)?;
    match referent {
        Referent::Resource(r) => Some(Location {
            file: name.to_owned(),
            span: r.id_span?,
        }),
        Referent::Infrastructure(infra) => infrastructure(workspace, name, &infra, None),
        Referent::Output {
            infra,
            name: output,
        } => infrastructure(workspace, name, &infra, Some(&output)),
    }
}

/// Every place the resource at `pos` is named: its declaration, the
/// `dependsOn` and `notifies` entries that name it, and `${...}` references.
/// Empty when `pos` is not on a resource's id or a reference to one.
pub fn references(workspace: &Workspace, catalog: &Catalog, name: &str, pos: Pos) -> Vec<Location> {
    let Some(file) = workspace.file(name) else {
        return Vec::new();
    };
    let Some(cursor) = file.file.cursor(pos) else {
        return Vec::new();
    };
    let scope = Scope::new(file, cursor.doc, catalog);
    let id = match referent(&scope, &cursor, pos) {
        Some((Referent::Resource(r), _)) => r.id.to_owned(),
        Some(_) => return Vec::new(),
        None => {
            let w = walk(scope.shape, &cursor.path);
            let on_id = cursor.place == Place::Value
                && w.field.map(|f| f.role) == Some(Role::ResourceId)
                && w.beyond.is_empty();
            if !on_id || cursor.word.is_empty() {
                return Vec::new();
            }
            cursor.word.clone()
        }
    };

    let mut spans = Vec::new();
    for r in scope.resources() {
        if r.id == id {
            spans.extend(r.id_span);
        }
        for list in ["dependsOn", "notifies"] {
            for item in r.node.child(list).map_or(&[][..], Node::items) {
                let named = item
                    .value
                    .as_ref()
                    .and_then(|v| v.child("resource"))
                    .and_then(Node::scalar);
                if let Some(s) = named.filter(|s| s.text == id) {
                    spans.push(s.span);
                }
            }
        }
    }
    // `${id.` and `${id}` anywhere in the document.
    if let Some(doc) = file.file.docs.get(cursor.doc) {
        let lines = file.file.lines.iter().enumerate();
        for (line_no, line) in lines.take(doc.end_line).skip(doc.first_line) {
            let mut from = 0;
            while let Some(found) = line[from..].find("${") {
                let start = from + found + 2;
                let escaped = start >= 3 && line.as_bytes()[start - 3] == b'$';
                if !escaped && head(&line[start..]) == id {
                    spans.push(Span::on_line(line_no, start, start + id.len()));
                }
                from = start;
            }
        }
    }
    spans.sort_by_key(|s| s.start);
    spans.dedup();
    spans
        .into_iter()
        .map(|span| Location {
            file: name.to_owned(),
            span,
        })
        .collect()
}

/// The outline of a file: its documents, and their resources and outputs.
pub fn symbols(file: &Parsed) -> Vec<Symbol> {
    let mut out = Vec::new();
    for doc in &file.file.docs {
        let Some(root) = &doc.root else { continue };
        let Some(kind) = root.text("kind") else {
            continue;
        };
        let whole = |node: &Node| Span {
            start: Pos::new(node.line, node.indent),
            end: Pos::new(
                node.end_line.saturating_sub(1).max(node.line),
                file.file
                    .line_end(node.end_line.saturating_sub(1).max(node.line)),
            ),
        };
        let name_node = root
            .get(&parse_path("metadata.name"))
            .and_then(Node::scalar);
        let mut children = Vec::new();
        let mut listed = |path: &str, key: &str, detail_key: &str, kind: SymbolKind| {
            for item in root.get(&parse_path(path)).map_or(&[][..], Node::items) {
                let Some(node) = &item.value else { continue };
                let Some(name) = node.child(key).and_then(Node::scalar) else {
                    continue;
                };
                children.push(Symbol {
                    name: name.text.clone(),
                    detail: node.text(detail_key).unwrap_or("").to_owned(),
                    kind,
                    span: whole(node),
                    selection: name.span,
                    children: Vec::new(),
                });
            }
        };
        listed("spec.resources", "id", "type", SymbolKind::Resource);
        listed("spec.outputs", "name", "value", SymbolKind::Output);
        let span = whole(root);
        out.push(Symbol {
            name: name_node.map_or("(unnamed)".to_owned(), |s| s.text.clone()),
            detail: kind.to_owned(),
            kind: SymbolKind::Document,
            span,
            selection: name_node.map_or(Span::on_line(root.line, 0, 0), |s| s.span),
            children,
        });
    }
    out
}
