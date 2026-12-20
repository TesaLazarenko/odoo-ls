//! Conditions whose value is known before running: the version and the platform of the
//! configured interpreter (`sys.version_info >= (3, 12)`, `sys.platform == "win32"`,
//! `sys.platform.startswith("linux")`, `os.name == "nt"`), also combined with `and`, `or`
//! and `not`. A branch such a condition rules out is skipped by the analysis, as a type
//! checker does: on Linux, `os.startfile` (declared under `if sys.platform == "win32":` in
//! typeshed) does not exist.

use std::cmp::Ordering;

use ruff_python_ast::{BoolOp, CmpOp, Expr, StmtIf, UnaryOp};

use crate::core::odoo::SyncOdoo;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::utils::HashSet;

/// What the conditions are evaluated against. A part that is not known (no interpreter could
/// be run) leaves the conditions on it unknown.
#[derive(Debug, Clone, Copy)]
pub struct StaticTarget<'a> {
    /// `sys.version_info[:3]`
    pub version: Option<&'a [u64]>,
    /// `sys.platform`
    pub platform: Option<&'a str>,
}

impl<'a> StaticTarget<'a> {
    pub fn of(odoo: &'a SyncOdoo) -> Self {
        let version = (odoo.python_version.len() >= 3 && odoo.python_version[0] != 0).then_some(&odoo.python_version[..3]);
        Self { version, platform: odoo.python_platform.as_deref() }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Int(u64),
    Str(String),
    /// A tuple of integers; `longer` when it is `sys.version_info` itself, which goes on with
    /// the release level and serial: it is greater than any tuple it starts with.
    Ints { items: Vec<u64>, longer: bool },
    Strs(Vec<String>),
}

/// The value of `expr` on `target`, or `None` if it is not a condition known before running.
pub fn evaluate(expr: &Expr, target: StaticTarget) -> Option<bool> {
    match expr {
        Expr::BoolOp(bool_op) => {
            let values: Vec<Option<bool>> = bool_op.values.iter().map(|value| evaluate(value, target)).collect();
            // `and`: false if any operand is (even with unknown ones), true only if all are; `or`
            // the other way round
            let decisive = bool_op.op == BoolOp::Or;
            if values.contains(&Some(decisive)) {
                Some(decisive)
            } else if values.iter().all(Option::is_some) {
                Some(!decisive)
            } else {
                None
            }
        },
        Expr::UnaryOp(unary) if unary.op == UnaryOp::Not => evaluate(&unary.operand, target).map(|v| !v),
        Expr::Compare(compare) if compare.ops.len() == 1 => {
            let left = value(compare.first_operand(), target)?;
            let right = value(&compare.comparators()[0], target)?;
            compare_values(&left, compare.ops[0], &right)
        },
        // sys.platform.startswith("linux"), also with a tuple of prefixes
        Expr::Call(call) if call.arguments.keywords.is_empty() && call.arguments.args.len() == 1 => {
            let Expr::Attribute(attribute) = &*call.func else {
                return None;
            };
            if attribute.attr.id != "startswith" && attribute.attr.id != "endswith" {
                return None;
            }
            let Value::Str(subject) = value(&attribute.value, target)? else {
                return None;
            };
            let affixes = match value(&call.arguments.args[0], target)? {
                Value::Str(affix) => vec![affix],
                Value::Strs(affixes) => affixes,
                _ => return None,
            };
            Some(affixes.iter().any(|affix| match attribute.attr.id.as_str() {
                "startswith" => subject.starts_with(affix.as_str()),
                _ => subject.ends_with(affix.as_str()),
            }))
        },
        _ => None,
    }
}

/// For each body of `if_stmt` (its own, then each `elif`/`else` clause), whether it can run on
/// `target`: not if its test is false, nor if an earlier test is true.
pub fn reachable_bodies(if_stmt: &StmtIf, target: StaticTarget) -> Vec<bool> {
    let mut reachable = Vec::with_capacity(1 + if_stmt.elif_else_clauses.len());
    let mut taken = false;
    let tests = std::iter::once(Some(&*if_stmt.test)).chain(if_stmt.elif_else_clauses.iter().map(|clause| clause.test.as_ref()));
    for test in tests {
        let value = test.map_or(Some(true), |test| evaluate(test, target));
        reachable.push(!taken && value != Some(false));
        taken |= value == Some(true);
    }
    reachable
}

/// Which branch of `if <test>:` a type checker takes: `Some(true)` for `TYPE_CHECKING` (a name or an attribute,
/// `typing.TYPE_CHECKING`), `Some(false)` for `not TYPE_CHECKING`, `None` for any other test. Both branches are still
/// built: the code runs the other one.
///
/// This variant assumes any `.TYPE_CHECKING` attribute and any bare `TYPE_CHECKING` is the typing constant. The
/// builder uses [`type_checking_branch_resolved`] with the file's imports instead, so a runtime `TYPE_CHECKING` or
/// another object's attribute is not mistaken for it.
#[cfg(test)]
fn type_checking_branch(test: &Expr) -> Option<bool> {
    match test {
        Expr::Name(name) if name.id.as_str() == "TYPE_CHECKING" => Some(true),
        Expr::Attribute(attribute) if attribute.attr.as_str() == "TYPE_CHECKING" => Some(true),
        Expr::UnaryOp(unary) if unary.op == ruff_python_ast::UnaryOp::Not => type_checking_branch(&unary.operand).map(|branch| !branch),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingAliasKind {
    /// `import typing [as name]` / `import typing_extensions [as name]`
    Module,
    /// `from typing import TYPE_CHECKING as name` (or `typing_extensions`)
    TypeChecking,
}

/// Names of the imports of `typing`/`typing_extensions` and of `TYPE_CHECKING` in a module, and the names that shadow
/// them at run time (`TYPE_CHECKING = True`, `from other import TYPE_CHECKING`, ...).
#[derive(Clone, Debug, Default)]
pub struct TypingAliases {
    pub typing_modules: HashSet<String>,
    pub type_checking_names: HashSet<String>,
    pub shadowed_names: HashSet<String>,
}

impl TypingAliases {
    fn is_intrinsic_name(name: &str) -> bool {
        matches!(name, "typing" | "typing_extensions" | "TYPE_CHECKING")
    }

    /// Whether a binding of `name` can change how a typing alias resolves.
    pub fn is_tracked_name(&self, name: &str) -> bool {
        Self::is_intrinsic_name(name)
            || self.typing_modules.contains(name)
            || self.type_checking_names.contains(name)
            || self.shadowed_names.contains(name)
    }

    pub fn set(&mut self, name: &str, kind: Option<TypingAliasKind>) {
        // Only remember shadows of names that may be typing aliases (or the conventional names):
        // a module has many bindings and star imports, and recording all of them would grow without bound.
        let track_shadow = Self::is_intrinsic_name(name)
            || self.typing_modules.contains(name)
            || self.type_checking_names.contains(name);
        self.typing_modules.remove(name);
        self.type_checking_names.remove(name);
        match kind {
            Some(TypingAliasKind::Module) => {
                self.shadowed_names.remove(name);
                self.typing_modules.insert(name.to_string());
            },
            Some(TypingAliasKind::TypeChecking) => {
                self.shadowed_names.remove(name);
                self.type_checking_names.insert(name.to_string());
            },
            None => {
                if track_shadow || self.shadowed_names.contains(name) {
                    self.shadowed_names.insert(name.to_string());
                }
            },
        }
    }

    /// Record `name` as shadowed, even when it was not an alias in this state yet: used when merging
    /// states, where another branch may have had the alias.
    pub fn shadow(&mut self, name: &str) {
        self.typing_modules.remove(name);
        self.type_checking_names.remove(name);
        self.shadowed_names.insert(name.to_string());
    }

    pub fn shrink_to_fit(&mut self) {
        self.typing_modules.shrink_to_fit();
        self.type_checking_names.shrink_to_fit();
        self.shadowed_names.shrink_to_fit();
    }

    /// Whether the state has no explicit binding or shadow (the intrinsic names still resolve).
    pub fn is_empty(&self) -> bool {
        self.typing_modules.is_empty() && self.type_checking_names.is_empty() && self.shadowed_names.is_empty()
    }

    /// What `name` is in the module: a typing module, `TYPE_CHECKING`, or something else. A bare `TYPE_CHECKING` or
    /// `typing.TYPE_CHECKING` that the file binds nowhere is still taken as the typing constant (as a type checker
    /// does); a name the file binds to something else is not.
    pub fn resolve(&self, name: &str) -> Option<TypingAliasKind> {
        if self.typing_modules.contains(name) {
            Some(TypingAliasKind::Module)
        } else if self.type_checking_names.contains(name) {
            Some(TypingAliasKind::TypeChecking)
        } else if self.shadowed_names.contains(name) {
            None
        } else {
            match name {
                "typing" | "typing_extensions" => Some(TypingAliasKind::Module),
                "TYPE_CHECKING" => Some(TypingAliasKind::TypeChecking),
                _ => None,
            }
        }
    }

    /// The typing alias this module explicitly binds to `name`, for a `from module import name`: unlike
    /// [`Self::resolve`], an unbound `TYPE_CHECKING` is not implicitly the typing constant when another module
    /// imports it (that module would have to bind it to re-export it).
    pub fn imported_kind(&self, name: &str) -> Option<TypingAliasKind> {
        if self.typing_modules.contains(name) {
            Some(TypingAliasKind::Module)
        } else if self.type_checking_names.contains(name) {
            Some(TypingAliasKind::TypeChecking)
        } else {
            None
        }
    }

    /// The explicit typing bindings and non-typing shadows of the module, for a `from module import *`.
    pub fn explicit_bindings(&self) -> Vec<(String, Option<TypingAliasKind>)> {
        let mut bindings = Vec::with_capacity(
            self.typing_modules.len() + self.type_checking_names.len() + self.shadowed_names.len(),
        );
        for name in self.typing_modules.iter() {
            bindings.push((name.clone(), Some(TypingAliasKind::Module)));
        }
        for name in self.type_checking_names.iter() {
            bindings.push((name.clone(), Some(TypingAliasKind::TypeChecking)));
        }
        for name in self.shadowed_names.iter() {
            bindings.push((name.clone(), None));
        }
        bindings
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingScopeKind {
    Module,
    Class,
    Function,
}

/// What a name is in one lexical scope. The module scope of a file lives on its symbol (`TypingAliases`);
/// nested function/class scopes are kept on the builder's stack (and the final scope of a function on its symbol,
/// for the later build of the methods of the classes it contains).
#[derive(Clone, Debug)]
pub struct TypingScope {
    pub kind: TypingScopeKind,
    pub symbol: Option<SymbolKey>,
    pub modules: HashSet<String>,
    pub checks: HashSet<String>,
    pub shadowed: HashSet<String>,
    pub globals: HashSet<String>,
    pub nonlocals: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypingLocalBinding {
    Module,
    TypeChecking,
    Shadowed,
    Unbound,
}

impl TypingScope {
    pub fn new(kind: TypingScopeKind, symbol: Option<SymbolKey>) -> Self {
        Self {
            kind,
            symbol,
            modules: HashSet::default(),
            checks: HashSet::default(),
            shadowed: HashSet::default(),
            globals: HashSet::default(),
            nonlocals: HashSet::default(),
        }
    }

    pub fn local_binding(&self, name: &str) -> TypingLocalBinding {
        if self.modules.contains(name) {
            TypingLocalBinding::Module
        } else if self.checks.contains(name) {
            TypingLocalBinding::TypeChecking
        } else if self.shadowed.contains(name) {
            TypingLocalBinding::Shadowed
        } else {
            TypingLocalBinding::Unbound
        }
    }

    pub fn set_local_binding(&mut self, name: &str, binding: TypingLocalBinding) {
        self.modules.remove(name);
        self.checks.remove(name);
        self.shadowed.remove(name);
        match binding {
            TypingLocalBinding::Module => {
                self.modules.insert(name.to_string());
            },
            TypingLocalBinding::TypeChecking => {
                self.checks.insert(name.to_string());
            },
            TypingLocalBinding::Shadowed => {
                self.shadowed.insert(name.to_string());
            },
            TypingLocalBinding::Unbound => {},
        }
    }

    pub fn bind(&mut self, name: &str, kind: Option<TypingAliasKind>, track_shadow: bool) {
        let had_alias = self.modules.contains(name) || self.checks.contains(name);
        self.modules.remove(name);
        self.checks.remove(name);
        match kind {
            Some(TypingAliasKind::Module) => {
                self.shadowed.remove(name);
                self.modules.insert(name.to_string());
            },
            Some(TypingAliasKind::TypeChecking) => {
                self.shadowed.remove(name);
                self.checks.insert(name.to_string());
            },
            None => {
                if track_shadow || had_alias || self.shadowed.contains(name) {
                    self.shadowed.insert(name.to_string());
                }
            },
        }
    }

    pub fn is_tracked_name(&self, name: &str) -> bool {
        self.modules.contains(name)
            || self.checks.contains(name)
            || self.shadowed.contains(name)
    }

    /// Whether this scope has no binding, shadow or `global`/`nonlocal` declaration to remember.
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
            && self.checks.is_empty()
            && self.shadowed.is_empty()
            && self.globals.is_empty()
            && self.nonlocals.is_empty()
    }

    pub fn shrink_to_fit(&mut self) {
        self.modules.shrink_to_fit();
        self.checks.shrink_to_fit();
        self.shadowed.shrink_to_fit();
        self.globals.shrink_to_fit();
        self.nonlocals.shrink_to_fit();
    }
}

/// `type_checking_branch`, resolving names through `resolve` (which knows aliases and shadowing).
pub fn type_checking_branch_resolved<R: Fn(&str) -> Option<TypingAliasKind>>(test: &Expr, resolve: &R) -> Option<bool> {
    match test {
        Expr::Name(name) => matches!(resolve(name.id.as_str()), Some(TypingAliasKind::TypeChecking)).then_some(true),
        Expr::Attribute(attribute) if attribute.attr.as_str() == "TYPE_CHECKING" => match attribute.value.as_ref() {
            Expr::Name(module) if matches!(resolve(module.id.as_str()), Some(TypingAliasKind::Module)) => Some(true),
            _ => None,
        },
        Expr::UnaryOp(unary) if unary.op == ruff_python_ast::UnaryOp::Not => {
            type_checking_branch_resolved(&unary.operand, resolve).map(|branch| !branch)
        },
        _ => None,
    }
}

pub fn type_checking_branch_with_aliases(test: &Expr, aliases: &TypingAliases) -> Option<bool> {
    type_checking_branch_resolved(test, &|name| aliases.resolve(name))
}

fn is_name(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Name(n) if n.id.as_str() == name)
}

/// `sys.<attr>` or `os.<attr>`
fn module_attr<'e>(expr: &'e Expr, module: &str) -> Option<&'e str> {
    match expr {
        Expr::Attribute(attribute) if is_name(&attribute.value, module) => Some(attribute.attr.id.as_str()),
        _ => None,
    }
}

fn int_literal(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::NumberLiteral(number) => number.value.as_int()?.as_u64(),
        _ => None,
    }
}

fn value(expr: &Expr, target: StaticTarget) -> Option<Value> {
    if let Some(attr) = module_attr(expr, "sys") {
        return match attr {
            "platform" => target.platform.map(|p| Value::Str(p.to_string())),
            "version_info" => target.version.map(|v| Value::Ints { items: v.to_vec(), longer: true }),
            _ => None,
        };
    }
    if module_attr(expr, "os") == Some("name") {
        return target.platform.map(|p| Value::Str(if p == "win32" { "nt" } else { "posix" }.to_string()));
    }
    match expr {
        Expr::StringLiteral(string) => Some(Value::Str(string.value.to_str().to_string())),
        Expr::NumberLiteral(_) => int_literal(expr).map(Value::Int),
        Expr::Tuple(tuple) => {
            if let Some(items) = tuple.elts.iter().map(int_literal).collect::<Option<Vec<_>>>() {
                Some(Value::Ints { items, longer: false })
            } else {
                tuple.elts.iter().map(|elt| match elt {
                    Expr::StringLiteral(string) => Some(string.value.to_str().to_string()),
                    _ => None,
                }).collect::<Option<Vec<_>>>().map(Value::Strs)
            }
        },
        // sys.version_info.major / .minor / .micro
        Expr::Attribute(attribute) if module_attr(&attribute.value, "sys") == Some("version_info") => {
            let index = ["major", "minor", "micro"].iter().position(|a| *a == attribute.attr.id.as_str())?;
            target.version.map(|v| Value::Int(v[index]))
        },
        // sys.version_info[0], sys.version_info[:2]
        Expr::Subscript(subscript) if module_attr(&subscript.value, "sys") == Some("version_info") => {
            let version = target.version?;
            match &*subscript.slice {
                Expr::Slice(slice) if slice.lower.is_none() && slice.step.is_none() => {
                    let upper = int_literal(slice.upper.as_deref()?)? as usize;
                    if upper > version.len() {
                        return None;
                    }
                    Some(Value::Ints { items: version[..upper].to_vec(), longer: false })
                },
                index => {
                    let index = int_literal(index)? as usize;
                    version.get(index).map(|v| Value::Int(*v))
                },
            }
        },
        _ => None,
    }
}

fn compare_values(left: &Value, op: CmpOp, right: &Value) -> Option<bool> {
    let ordering = match (left, right) {
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        (Value::Ints { items: a, longer: a_longer }, Value::Ints { items: b, longer: b_longer }) => {
            // lexicographic, as Python compares tuples
            let common = a.len().min(b.len());
            match a[..common].cmp(&b[..common]) {
                Ordering::Equal => match a.len().cmp(&b.len()) {
                    // `sys.version_info` goes on past its known part, and is greater than what it starts with
                    Ordering::Equal => match (a_longer, b_longer) {
                        (true, true) => return None,
                        (true, false) => Ordering::Greater,
                        (false, true) => Ordering::Less,
                        (false, false) => Ordering::Equal,
                    },
                    // compared past the known part of `sys.version_info`
                    Ordering::Greater if *b_longer => return None,
                    Ordering::Less if *a_longer => return None,
                    other => other,
                },
                other => other,
            }
        },
        (Value::Str(a), Value::Str(b)) => {
            return match op {
                CmpOp::Eq => Some(a == b),
                CmpOp::NotEq => Some(a != b),
                // "linux" in sys.platform
                CmpOp::In => Some(b.contains(a.as_str())),
                CmpOp::NotIn => Some(!b.contains(a.as_str())),
                _ => None,
            };
        },
        // sys.platform in ("linux", "darwin")
        (Value::Str(a), Value::Strs(b)) => {
            return match op {
                CmpOp::In => Some(b.contains(a)),
                CmpOp::NotIn => Some(!b.contains(a)),
                _ => None,
            };
        },
        _ => return None,
    };
    match op {
        CmpOp::Eq => Some(ordering == Ordering::Equal),
        CmpOp::NotEq => Some(ordering != Ordering::Equal),
        CmpOp::Lt => Some(ordering == Ordering::Less),
        CmpOp::LtE => Some(ordering != Ordering::Greater),
        CmpOp::Gt => Some(ordering == Ordering::Greater),
        CmpOp::GtE => Some(ordering != Ordering::Less),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruff_python_parser::parse_expression;

    fn eval(source: &str, version: &[u64], platform: &str) -> Option<bool> {
        let parsed = parse_expression(source).unwrap();
        evaluate(parsed.expr(), StaticTarget { version: Some(version), platform: Some(platform) })
    }

    #[test]
    fn versions_compare_as_python_tuples() {
        let v = &[3, 10, 12];
        assert_eq!(eval("sys.version_info >= (3, 12)", v, "linux"), Some(false));
        assert_eq!(eval("sys.version_info >= (3, 10)", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info < (3, 11)", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info <= (3, 9)", v, "linux"), Some(false));
        assert_eq!(eval("(3, 8) <= sys.version_info", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info > (3, 10)", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info == (3, 10)", v, "linux"), Some(false));
        assert_eq!(eval("sys.version_info[:2] == (3, 10)", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info[0] >= 3", v, "linux"), Some(true));
        assert_eq!(eval("sys.version_info.minor < 10", v, "linux"), Some(false));
        assert_eq!(eval("sys.version_info >= (3, 10, 12, 'final')", v, "linux"), None);
    }

    #[test]
    fn platforms() {
        let v = &[3, 12, 0];
        assert_eq!(eval("sys.platform == 'win32'", v, "linux"), Some(false));
        assert_eq!(eval("sys.platform != 'win32'", v, "linux"), Some(true));
        assert_eq!(eval("sys.platform.startswith('linux')", v, "linux"), Some(true));
        assert_eq!(eval("sys.platform.startswith(('freebsd', 'darwin'))", v, "linux"), Some(false));
        assert_eq!(eval("'linux' in sys.platform", v, "linux"), Some(true));
        assert_eq!(eval("sys.platform in ('darwin', 'win32')", v, "linux"), Some(false));
        assert_eq!(eval("os.name == 'nt'", v, "win32"), Some(true));
        assert_eq!(eval("os.name == 'nt'", v, "linux"), Some(false));
    }

    #[test]
    fn combinations_and_unknowns() {
        let v = &[3, 12, 0];
        assert_eq!(eval("sys.platform != 'win32' and sys.version_info >= (3, 12)", v, "linux"), Some(true));
        assert_eq!(eval("sys.platform == 'win32' and unknown()", v, "linux"), Some(false));
        assert_eq!(eval("sys.platform == 'linux' and unknown()", v, "linux"), None);
        assert_eq!(eval("sys.platform == 'linux' or unknown()", v, "linux"), Some(true));
        assert_eq!(eval("not sys.platform == 'win32'", v, "linux"), Some(true));
        assert_eq!(eval("TYPE_CHECKING", v, "linux"), None);
        let branch = |source: &str| type_checking_branch(&ruff_python_parser::parse_expression(source).unwrap().into_expr());
        assert_eq!(branch("TYPE_CHECKING"), Some(true));
        assert_eq!(branch("typing.TYPE_CHECKING"), Some(true));
        assert_eq!(branch("not TYPE_CHECKING"), Some(false));
        assert_eq!(branch("TYPE_CHECKING and x"), None);
        let unknown = StaticTarget { version: None, platform: None };
        assert_eq!(evaluate(parse_expression("sys.platform == 'win32'").unwrap().expr(), unknown), None);
    }

    #[test]
    fn type_checking_aliases_and_shadowing() {
        let branch = |source: &str, aliases: &TypingAliases| {
            type_checking_branch_with_aliases(&parse_expression(source).unwrap().into_expr(), aliases)
        };
        let mut aliases = TypingAliases::default();
        aliases.set("TC", Some(TypingAliasKind::TypeChecking));
        aliases.set("t", Some(TypingAliasKind::Module));
        assert_eq!(branch("TC", &aliases), Some(true));
        assert_eq!(branch("not TC", &aliases), Some(false));
        assert_eq!(branch("t.TYPE_CHECKING", &aliases), Some(true));
        assert_eq!(branch("other.TYPE_CHECKING", &aliases), None);
        assert_eq!(branch("TC and x", &aliases), None);

        // The file's runtime `TYPE_CHECKING = True` shadows the typing constant.
        aliases.set("TYPE_CHECKING", None);
        assert_eq!(branch("TYPE_CHECKING", &aliases), None);
        // A local alias shadows the imported module.
        aliases.set("t", None);
        assert_eq!(branch("t.TYPE_CHECKING", &aliases), None);
        // Without any binding, the conventional names are the typing ones.
        let default = TypingAliases::default();
        assert_eq!(branch("TYPE_CHECKING", &default), Some(true));
        assert_eq!(branch("typing.TYPE_CHECKING", &default), Some(true));
        assert_eq!(branch("other.TYPE_CHECKING", &default), None);
    }

    #[test]
    fn typing_alias_shadows_only_track_typing_names() {
        let mut aliases = TypingAliases::default();
        aliases.set("cast", None);
        assert!(!aliases.shadowed_names.contains("cast"));
        assert!(!aliases.is_tracked_name("cast"));

        aliases.set("TC", Some(TypingAliasKind::TypeChecking));
        assert_eq!(aliases.resolve("TC"), Some(TypingAliasKind::TypeChecking));
        assert!(aliases.is_tracked_name("TC"));
        aliases.set("TC", None);
        assert_eq!(aliases.resolve("TC"), None);
        assert!(aliases.shadowed_names.contains("TC"));
        aliases.set("TC", Some(TypingAliasKind::Module));
        assert!(!aliases.shadowed_names.contains("TC"));
        assert_eq!(aliases.resolve("TC"), Some(TypingAliasKind::Module));

        // A merge may need to shadow a name that was only an alias in another branch.
        aliases.shadow("TC");
        assert_eq!(aliases.resolve("TC"), None);
        // The conventional names stay tracked even without a binding.
        aliases.set("TYPE_CHECKING", None);
        assert_eq!(aliases.resolve("TYPE_CHECKING"), None);

        let mut scope = TypingScope::new(TypingScopeKind::Function, None);
        scope.bind("TC", Some(TypingAliasKind::TypeChecking), false);
        assert_eq!(scope.local_binding("TC"), TypingLocalBinding::TypeChecking);
        scope.bind("TC", None, true);
        assert_eq!(scope.local_binding("TC"), TypingLocalBinding::Shadowed);
        scope.bind("typing", Some(TypingAliasKind::Module), false);
        assert_eq!(scope.local_binding("typing"), TypingLocalBinding::Module);
        let module_scope = TypingScope::new(TypingScopeKind::Module, None);
        assert_eq!(module_scope.local_binding("TC"), TypingLocalBinding::Unbound);
    }
}
