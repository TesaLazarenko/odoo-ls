//! The data files the code of a Python file loads itself (`convert_file(env, 'hr', 'data/scenarios/hr_scenario.xml')`).
//! The module and the path are read when their value is known from the file alone: literals, `file_path(...)`,
//! `os.path.join(...)`, the targets of a loop over literals, and the parameters of the enclosing function, given by its
//! calls in the same file (`def _load(self, module, filepath)`, `self._load('mail', 'tests/x.xml')`).

use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprCall, Operator, Stmt, StmtFor, StmtFunctionDef};

use std::rc::Rc;

use crate::utils::HashMap;

/// How many times a parameter is followed to the calls that give it.
const MAX_CALL_DEPTH: usize = 3;
/// The values of the names of one place that are tried.
const MAX_BINDINGS: usize = 500;

/// A file loaded by the code: `module` names its XML ids.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvertedFile {
    pub module: String,
    pub path: String,
    /// `path` starts with the name of the module that holds the file (`file_path('hr/data/x.xml')`), else it is in `module`.
    pub rooted: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Text { text: String, rooted: bool },
    List(Rc<[Value]>),
}

type Names<'a> = HashMap<&'a str, Value>;

/// A call, with the function and the loops it is in.
struct Site<'a> {
    call: &'a ExprCall,
    function: Option<&'a StmtFunctionDef>,
    loops: Vec<&'a StmtFor>,
}

#[derive(Default)]
struct Sites<'a> {
    all: Vec<Site<'a>>,
    function: Option<&'a StmtFunctionDef>,
    loops: Vec<&'a StmtFor>,
}

impl<'a> Visitor<'a> for Sites<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(function) => {
                let outer = (self.function.replace(function), std::mem::take(&mut self.loops));
                visitor::walk_stmt(self, stmt);
                (self.function, self.loops) = outer;
            },
            Stmt::For(for_stmt) => {
                self.visit_expr(&for_stmt.iter);
                self.loops.push(for_stmt);
                for_stmt.body.iter().for_each(|stmt| self.visit_stmt(stmt));
                self.loops.pop();
                for_stmt.orelse.iter().for_each(|stmt| self.visit_stmt(stmt));
            },
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if let Expr::Call(call) = expr {
            self.all.push(Site { call, function: self.function, loops: self.loops.clone() });
        }
        visitor::walk_expr(self, expr);
    }
}

/// The files `convert_file` is called on in `stmts`.
pub fn converted_files(stmts: &[Stmt]) -> Vec<ConvertedFile> {
    let mut sites = Sites::default();
    stmts.iter().for_each(|stmt| sites.visit_stmt(stmt));
    let mut found: Vec<ConvertedFile> = vec![];
    for site in sites.all.iter().filter(|site| is_named(&site.call.func, "convert_file")) {
        let arguments = &site.call.arguments;
        let (Some(module), Some(filename)) = (arguments.find_argument_value("module", 1), arguments.find_argument_value("filename", 2)) else { continue };
        // the path that is read; `filename` then tells the kind of file only
        let pathname = arguments.find_argument_value("pathname", 7).filter(|path| !path.is_none_literal_expr());
        for names in bindings(&sites, site, 0) {
            let Some(Value::Text { text: module, rooted: false }) = value(module, &names) else { continue };
            let Some(Value::Text { text: path, rooted }) = value(pathname.unwrap_or(filename), &names) else { continue };
            let rooted = rooted || pathname.is_some();
            let file = ConvertedFile { module, path, rooted };
            if !found.contains(&file) {
                found.push(file);
            }
        }
    }
    found
}

/// `name(...)`, `x.name(...)`
fn is_named(func: &Expr, name: &str) -> bool {
    match func {
        Expr::Name(n) => n.id.as_str() == name,
        Expr::Attribute(a) => a.attr.as_str() == name,
        _ => false,
    }
}

/// The values the names may have at `site`: the parameters of its function, the targets of its loops.
fn bindings<'a>(sites: &Sites<'a>, site: &Site<'a>, depth: usize) -> Vec<Names<'a>> {
    let mut all: Vec<Names<'a>> = match site.function {
        Some(function) if depth < MAX_CALL_DEPTH => given_parameters(sites, function, depth),
        _ => vec![],
    };
    if all.is_empty() {
        all.push(Names::default());
    }
    for for_stmt in site.loops.iter() {
        let mut inner = vec![];
        for names in all {
            let items = match value(&for_stmt.iter, &names) {
                Some(Value::List(items)) => items,
                _ => Rc::from([]),
            };
            if items.is_empty() {
                // the target hides a name of before
                let mut names = names;
                hide(&for_stmt.target, &mut names);
                inner.push(names);
                continue;
            }
            for item in items.iter() {
                if inner.len() >= MAX_BINDINGS {
                    break;
                }
                let mut names = names.clone();
                hide(&for_stmt.target, &mut names);
                bind(&for_stmt.target, item.clone(), &mut names);
                inner.push(names);
            }
        }
        inner.truncate(MAX_BINDINGS);
        all = inner;
    }
    all
}

/// The parameters of `function`, once for each of its calls: `self.f(...)` (without `self`), `f(...)`.
fn given_parameters<'a>(sites: &Sites<'a>, function: &'a StmtFunctionDef, depth: usize) -> Vec<Names<'a>> {
    let parameters = &function.parameters;
    let positional: Vec<&'a str> = parameters.posonlyargs.iter().chain(parameters.args.iter()).map(|p| p.parameter.name.id.as_str()).collect();
    let mut given: Vec<Names<'a>> = vec![];
    for caller in sites.all.iter().filter(|caller| is_named(&caller.call.func, function.name.id.as_str())) {
        let shift = usize::from(caller.call.func.is_attribute_expr());
        for outer in bindings(sites, caller, depth + 1) {
            let mut names = Names::default();
            let arguments = &caller.call.arguments;
            for (index, name) in positional.iter().enumerate() {
                if let Some(position) = index.checked_sub(shift)
                    && let Some(value) = arguments.find_argument_value(name, position).and_then(|argument| value(argument, &outer)) {
                        names.insert(*name, value);
                    }
            }
            for parameter in parameters.kwonlyargs.iter() {
                let name = parameter.parameter.name.id.as_str();
                if let Some(value) = arguments.find_keyword(name).and_then(|keyword| value(&keyword.value, &outer)) {
                    names.insert(name, value);
                }
            }
            given.push(names);
        }
        if given.len() > MAX_BINDINGS {
            given.truncate(MAX_BINDINGS);
            break;
        }
    }
    given
}

fn hide(target: &Expr, names: &mut Names) {
    match target {
        Expr::Name(name) => { names.remove(name.id.as_str()); },
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| hide(elt, names)),
        _ => {},
    }
}

fn bind<'a>(target: &'a Expr, value: Value, names: &mut Names<'a>) {
    match (target, value) {
        (Expr::Name(name), value) => { names.insert(name.id.as_str(), value); },
        (Expr::Tuple(tuple), Value::List(items)) if tuple.elts.len() == items.len() =>
            tuple.elts.iter().zip(items.iter()).for_each(|(elt, item)| bind(elt, item.clone(), names)),
        _ => {},
    }
}

fn value(expr: &Expr, names: &Names) -> Option<Value> {
    match expr {
        Expr::StringLiteral(s) => Some(Value::Text { text: s.value.to_str().to_string(), rooted: false }),
        Expr::Name(name) => names.get(name.id.as_str()).cloned(),
        Expr::List(list) => Some(list_of(&list.elts, names)),
        Expr::Tuple(tuple) => Some(list_of(&tuple.elts, names)),
        Expr::BinOp(operator) if operator.op == Operator::Add => {
            let (Value::Text { text: left, rooted }, Value::Text { text: right, rooted: false }) = (value(&operator.left, names)?, value(&operator.right, names)?) else { return None };
            Some(Value::Text { text: left + &right, rooted })
        },
        // `file_path('base/tests/asset_tag.xml')`: from the root of the addons
        Expr::Call(call) if is_named(&call.func, "file_path") => match value(call.arguments.find_argument_value("file_path", 0)?, names)? {
            Value::Text { text, .. } => Some(Value::Text { text, rooted: true }),
            Value::List(_) => None,
        },
        // `os.path.join('data', 'x.xml')`, `opj(...)`
        Expr::Call(call) if is_path_join(&call.func) && call.arguments.keywords.is_empty() => {
            let mut parts = vec![];
            let mut rooted = false;
            for (index, argument) in call.arguments.args.iter().enumerate() {
                let Value::Text { text, rooted: part_rooted } = value(argument, names)? else { return None };
                if part_rooted && index > 0 {
                    return None;
                }
                rooted |= part_rooted;
                parts.push(text);
            }
            (!parts.is_empty()).then(|| Value::Text { text: parts.join("/"), rooted })
        },
        _ => None,
    }
}

/// What is not known is left out: it is not loaded.
fn list_of(elts: &[Expr], names: &Names) -> Value {
    // the elements of a pair keep their place
    let unknown = || Value::List(Rc::from([]));
    Value::List(elts.iter().take(MAX_BINDINGS).map(|elt| value(elt, names).unwrap_or_else(unknown)).collect())
}

fn is_path_join(func: &Expr) -> bool {
    match func {
        Expr::Name(name) => name.id.as_str() == "opj",
        Expr::Attribute(attribute) => attribute.attr.as_str() == "join" && match attribute.value.as_ref() {
            Expr::Name(name) => name.id.as_str() == "path",
            Expr::Attribute(inner) => inner.attr.as_str() == "path",
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(code: &str) -> Vec<(String, String, bool)> {
        let parsed = ruff_python_parser::parse_module(code).unwrap();
        converted_files(&parsed.syntax().body).into_iter().map(|file| (file.module, file.path, file.rooted)).collect()
    }

    fn file(module: &str, path: &str, rooted: bool) -> (String, String, bool) {
        (module.to_string(), path.to_string(), rooted)
    }

    #[test]
    fn literal_paths() {
        assert_eq!(files("convert.convert_file(env, 'hr', 'data/x.xml', None)"), [file("hr", "data/x.xml", false)]);
        assert_eq!(files("convert_file(env, module='hr', filename='x.csv', idref={})"), [file("hr", "x.csv", false)]);
        assert_eq!(files("convert_file(env, 'hr', tools.file_path('base/x.xml'), {})"), [file("hr", "base/x.xml", true)]);
        assert_eq!(files("convert_file(env, 'hr', 'x.xml', {}, pathname='hr/data/y.xml')"), [file("hr", "hr/data/y.xml", true)]);
        assert_eq!(files("convert_file(env, 'hr', 'x.xml', {}, pathname=None)"), [file("hr", "x.xml", false)]);
        assert_eq!(files("convert_file(env, 'hr', os.path.join('data', 'x.xml'), {})"), [file("hr", "data/x.xml", false)]);
        assert_eq!(files("convert_file(env, 'hr', opj('data', name), {})"), []);
        assert_eq!(files("convert_file(env, module, 'x.xml', {})"), []);
    }

    #[test]
    fn loops() {
        assert_eq!(files("for f in ('a.xml', 'b.xml'):\n    convert_file(env, 'hr', 'data/' + f, {})"),
            [file("hr", "data/a.xml", false), file("hr", "data/b.xml", false)]);
        assert_eq!(files("for m, f in [('hr', 'a.xml'), (other, 'b.xml')]:\n    convert_file(env, m, f, {})"), [file("hr", "a.xml", false)]);
        // the target is not the parameter of the same name
        assert_eq!(files("def load(f):\n    for f in found():\n        convert_file(env, 'hr', f, {})\nload('a.xml')"), []);
    }

    /// Nested loops over long lists: bounded.
    #[test]
    fn nested_loops() {
        let names = (0..300).map(|n| format!("'{n}.xml'")).collect::<Vec<_>>().join(", ");
        let code = format!("def load(a, b, c):\n    for x in a:\n        for y in b:\n            for z in c:\n                convert_file(env, 'hr', x + y + z, {{}})\nload([{names}], [{names}], [{names}])");
        assert!(files(&code).len() <= MAX_BINDINGS);
    }

    #[test]
    fn parameters() {
        let helper = "def _load(self, module, path):\n    tools.convert_file(self.env, module, path, {}, 'init', False, 'test')\n";
        assert_eq!(files(&format!("{helper}self._load('hr', 'a.xml')\nself._load(path='b.xml', module='hr')\nself._load(x, 'c.xml')\n")),
            [file("hr", "a.xml", false), file("hr", "b.xml", false)]);
        assert_eq!(files(&format!("{helper}def all(self, files):\n    for f, _check in files:\n        self._load('hr', f)\nself.all([('a.xml', 'x'), ('b.xml', 'y')])\n")),
            [file("hr", "a.xml", false), file("hr", "b.xml", false)]);
        // a function that calls itself
        assert_eq!(files("def load(f):\n    load(f)\n    convert_file(env, 'hr', f, {})\nload('a.xml')"), [file("hr", "a.xml", false)]);
    }
}
