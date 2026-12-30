use crate::core::build_scheduler::BuildScheduler;
use crate::core::constructors::{self, ClassConstructor, ClassParameters, ConstructorField, ConstructorKind};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_context::{Context, ContextKey, ContextValue};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::generics;
use crate::core::decorators::{self, Decorated};
use crate::core::odoo::{SyncOdoo, Unloaded};
use crate::core::python_odoo_builder::ACCESS_OPERATOR_OPTIONS;
use crate::core::python_utils;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::operators;
use crate::core::symbols::ClassSymbol;
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, KeyValidator, ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, VariableKey, Wk};
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::FunctionSymbol;
use crate::core::python_validator::{self, CallSite};
use crate::core::runtime_fields::RuntimeFields;
use crate::features::ast_utils::{AstUtils, DomainCall};
use crate::features::features_utils::SpecialArg;
use crate::features::references::ReferenceTarget;
use crate::threads::SessionInfo;
use crate::{constants::*, Sy};
use itertools::FoldWhile::{Continue, Done};
use itertools::Itertools;
use lsp_types::Location;
use ruff_python_ast::{
    Comprehension, Expr, ExprCall, ExprList, ExprTuple, FStringPartRef, Identifier, Number, Operator, Parameter, UnaryOp,
};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::cmp::{max, min};
use crate::utils::{HashMap, HashSet};

use super::file_mgr::FileMgr;
use super::symbols::function_symbol::{Argument, ArgumentType};
use super::symbols::symbol_mgr::SectionIndex;

thread_local! {
    /// The already mapped expressions of the nested string literals of the annotation string being evaluated, by
    /// the source range of their string literal (`parse_annotation_string` maps escapes and implicit concatenation).
    static FORWARD_REFERENCE_EXPRESSIONS: std::cell::RefCell<Vec<HashMap<TextRange, Expr>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Debug, Clone, PartialEq)]
pub enum EvaluationValue {
    ANY(), //we don't know what it is, so it can be everything !
    CONSTANT(Box<ruff_python_ast::Expr>), //expr is a literal
    DICT(Vec<(ruff_python_ast::Expr, ruff_python_ast::Expr)>), //expr is a literal
    LIST(Vec<ruff_python_ast::Expr>), //expr is a literal
    TUPLE(Vec<ruff_python_ast::Expr>) //expr is a literal
}

impl EvaluationValue {
    pub fn as_any(&self) -> bool {
        matches!(self, EvaluationValue::ANY())
    }

    pub fn as_constant(&self) -> &ruff_python_ast::Expr {
        match self {
            EvaluationValue::CONSTANT(e) => e,
            _ => panic!("Not a constant")
        }
    }

    /// Returns the inner string literal if this is a `CONSTANT(Expr::StringLiteral(_))`.
    pub fn as_string_literal(&self) -> Option<&ruff_python_ast::ExprStringLiteral> {
        match self {
            EvaluationValue::CONSTANT(e) => match e.as_ref() {
                Expr::StringLiteral(s) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }

    /// Returns the boolean value if this is a `CONSTANT(Expr::BooleanLiteral(_))`.
    pub fn as_bool_literal(&self) -> Option<bool> {
        match self {
            EvaluationValue::CONSTANT(e) => match e.as_ref() {
                Expr::BooleanLiteral(b) => Some(b.value),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_dict(&self) -> &[(ruff_python_ast::Expr, ruff_python_ast::Expr)] {
        match self {
            EvaluationValue::DICT(d) => d,
            _ => panic!("Not a dict")
        }
    }

    pub fn as_list(&self) -> &[ruff_python_ast::Expr] {
        match self {
            EvaluationValue::LIST(l) => l,
            _ => panic!("Not a list")
        }
    }

    pub fn as_tuple(&self) -> &[ruff_python_ast::Expr] {
        match self {
            EvaluationValue::TUPLE(t) => t,
            _ => panic!("Not a tuple")
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    //symbol lead to type evaluation, and value/range hold the evaluated value in case of a 'constant' value, like in "variable = 5".
    pub symbol: EvaluationSymbol,
    pub value: Option<EvaluationValue>, //
    pub range: Option<TextRange>, //evaluated part
}

#[derive(Debug)]
pub enum ExprOrIdent<'a> {
    Expr(&'a Expr),
    Ident(&'a Identifier),
    Parameter(&'a Parameter),
}

impl ExprOrIdent<'_> {

    pub fn range(&self) -> TextRange{
        match self {
            ExprOrIdent::Expr(e) => {
                e.range()
            },
            ExprOrIdent::Ident(i) => {
                i.range()
            }
            ExprOrIdent::Parameter(p) => {
                p.range()
            }
        }
    }

    pub fn expr(&self) -> &Expr {
        match self {
            ExprOrIdent::Expr(e) => {
                e
            },
            ExprOrIdent::Ident(_) => {
                panic!("ExprOrIdent is not an expr")
            },
            ExprOrIdent::Parameter(_) => {
                panic!("ExprOrIdent is not an expr")
            }
        }
    }

}

/**
 * A hook will receive:
 * session: current active session
 * eval: the evaluationSymbol the hook is executed on
 * context: if provided, can contains useful information
 * diagnostics: a vec the hook can fill to add diagnostics
 * file_symbol: if provided, can be used to add dependencies
 */
pub type GetSymbolHookCallable = fn (session: &mut SessionInfo, eval: &EvaluationSymbol, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> Option<EvaluationSymbolPtr>;

#[derive(Debug, Clone)]
pub struct GetSymbolHook {
    pub callable: GetSymbolHookCallable,
    pub name: HookName,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HookName {
    EvalEnvGetItem,
    EvalRegistryGetItem,
    EvalInit,
    EvalGet,
    EvalRelational,
    EvalInitRelational,
    EvalInitRelationalOne2many,
    EvalEnvRef,
    EvalEnvUser,
    EvalEnvCompany,
    EvalMapped,
    EvalForXmlId,
    EvalReference,
}


impl PartialEq for GetSymbolHook {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}


#[derive(Debug, Clone)]
pub struct EvaluationSymbolWeak {
    pub weak: Wk<SymbolKey>,
    pub context: Context,
    pub instance: Option<bool>,
    pub is_super: bool,
}

impl PartialEq for EvaluationSymbolWeak {
    fn eq(&self, other: &Self) -> bool {
        self.instance == other.instance
        && self.is_super == other.is_super
        && self.weak == other.weak
        && self.context == other.context
    }
}

impl EvaluationSymbolWeak {
    pub fn new(key: impl Into<Wk<SymbolKey>>, instance: Option<bool>, is_super: bool) -> Self {
        EvaluationSymbolWeak {
            weak: key.into(),
            context: Context::default(),
            instance,
            is_super
        }
    }

    pub fn is_instance(&self) -> Option<bool> {
        self.instance
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub enum EvaluationSymbolPtr {
    WEAK(EvaluationSymbolWeak),
    SELF(EvaluationSymbolWeak),
    // Weak symbol is the current symbol pointed to self. Under subclasses this would get overridden on evaluation
    ARG(u32),
    NONE,
    UNBOUND(OYarn),
    #[default]
    ANY
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecialClassKind {
    NamedTuple,
    FunctionalNamedTuple,
    TypedDict,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct EvaluationSymbol {
    sym: EvaluationSymbolPtr,
    pub get_symbol_hook: Option<GetSymbolHook>,
}

#[derive(Default)]
pub struct AnalyzeAstResult {
    pub evaluations: Vec<Evaluation>,
    pub diagnostics: Vec<Diag>
}

impl AnalyzeAstResult {
    pub fn from_only_diagnostics(diags: Vec<Diag>) -> Self {
        AnalyzeAstResult { evaluations: vec![], diagnostics: diags }
    }
}

/// How names of a lazy annotation are resolved. PEP 563 (`from __future__ import annotations`, `.pyi` stubs)
/// evaluates the string later without the enclosing class namespace or function locals; PEP 649/749 (Python 3.14+)
/// sees them; a PEP 695 annotation scope (type parameter bounds, `type` aliases) always sees closure locals and an
/// enclosing class namespace, except the class body hidden from its own type parameter bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LazyAnnotationMode {
    Pep563,
    Pep649,
    AnnotationScope,
}

impl LazyAnnotationMode {
    fn as_str(self) -> &'static str {
        match self {
            LazyAnnotationMode::Pep563 => "pep563",
            LazyAnnotationMode::Pep649 => "pep649",
            LazyAnnotationMode::AnnotationScope => "annotation-scope",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "pep563" => Some(LazyAnnotationMode::Pep563),
            "pep649" => Some(LazyAnnotationMode::Pep649),
            "annotation-scope" => Some(LazyAnnotationMode::AnnotationScope),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LazyAnnotation {
    scope: SymbolKey,
    skip_start: bool,
    mode: LazyAnnotationMode,
}

/// The first runtime positional argument of a call once literal tuple/list stars are expanded (`cast(*(), Item, x)`):
/// `None` when every star is known empty, `Unknown` when a dynamic star may provide it before the known arguments.
enum PositionalScan<'a> {
    Found(&'a Expr),
    Exhausted,
    Unknown,
}

fn scan_first_runtime_positional<'a>(exprs: &'a [Expr]) -> PositionalScan<'a> {
    for expr in exprs {
        match expr {
            Expr::Starred(starred) => {
                let expanded = match starred.value.as_ref() {
                    Expr::Tuple(tuple) => &tuple.elts,
                    Expr::List(list) => &list.elts,
                    _ => return PositionalScan::Unknown,
                };
                match scan_first_runtime_positional(expanded) {
                    PositionalScan::Found(found) => return PositionalScan::Found(found),
                    PositionalScan::Exhausted => continue,
                    PositionalScan::Unknown => return PositionalScan::Unknown,
                }
            }
            other => return PositionalScan::Found(other),
        }
    }
    PositionalScan::Exhausted
}

/// Push a hit for the active `evaluation_search` at `range` inside `parent`'s
/// file. Duplicates (e.g. a Name pushed by both its own analysis and the
/// enclosing Attribute that contains it) are removed once at end-of-walk
/// in `references_in_file`, which is cheaper than an O(N) scan per push.
/// Returns `true` if the hit was pushed; `false` when the file or its file_info
/// cannot be resolved, so callers can avoid claiming a match in that case.
fn record_evaluation_hit(session: &mut SessionInfo, parent: SymbolKey, range: TextRange) -> bool {
    record_named_hit(session, parent, range, None)
}

/// `expression`: the expression of the attribute whose name is at `range`.
fn record_named_hit(
    session: &mut SessionInfo,
    parent: SymbolKey,
    range: TextRange,
    expression: Option<TextRange>,
) -> bool {
    let Some(file) = session.st().get_file(parent) else { return false };
    let file_path = session.st().file_path(file).to_string();
    let Some(file_info) = session.file_mgr().get_file_info(&file_path) else { return false };
    let transformed_range = session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding);
    let anchor = expression.map(|expression| {
        session.file_mgr()[file_info].offset_to_position(expression.start().to_u32(), session.sync_odoo.encoding)
    });
    let uri = FileMgr::pathname2uri(&file_path);
    session.sync_odoo.evaluation_locations.push((
        Location {
            uri,
            range: transformed_range,
        },
        anchor,
    ));
    true
}

/// As [`record_named_hit`], for the index of a file (`ReferenceTarget::Models`).
fn record_index_hit(
    session: &mut SessionInfo,
    parent: SymbolKey,
    range: TextRange,
    expression: Option<TextRange>,
    key: crate::features::references::ReferenceIndexKey,
    unless: &[SymbolKey],
) {
    let Some(file) = session.st().get_file(parent) else { return };
    let file_path = session.st().file_path(file).to_string();
    let Some(file_info) = session.file_mgr().get_file_info(&file_path) else { return };
    let range = session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding);
    let anchor = expression.map(|expression| {
        session.file_mgr()[file_info].offset_to_position(expression.start().to_u32(), session.sync_odoo.encoding)
    });
    let foreign = (session.sync_odoo.evaluation_index_file != Some(file)).then(|| Box::new(FileMgr::pathname2uri(&file_path)));
    let unless = (!unless.is_empty()).then(|| unless.into());
    session.sync_odoo.evaluation_index.push(crate::features::references::ReferenceIndexHit { key, range, anchor, unless, foreign });
}

/// As [`record_named_hit`], for the index of the members of a name (`ReferenceTarget::Named`).
fn record_member_hit(
    session: &mut SessionInfo,
    parent: SymbolKey,
    range: TextRange,
    expression: Option<TextRange>,
    symbols: Vec<SymbolKey>,
) {
    let Some(file) = session.st().get_file(parent) else { return };
    let file_path = session.st().file_path(file).to_string();
    let Some(file_info) = session.file_mgr().get_file_info(&file_path) else { return };
    let range = session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding);
    let anchor = expression.map(|expression| {
        session.file_mgr()[file_info].offset_to_position(expression.start().to_u32(), session.sync_odoo.encoding)
    });
    let foreign = (session.sync_odoo.evaluation_index_file != Some(file)).then(|| Box::new(FileMgr::pathname2uri(&file_path)));
    session.sync_odoo.evaluation_members.push(crate::features::references::MemberHit { symbols: symbols.into(), range, anchor, foreign });
}

/// Resolve and filter super class args
/// Only returns evaluations that are classes, and returns their instance values
fn resolve_super_class_args(
    class_evals: &[Evaluation],
    session: &mut SessionInfo,
    context: Option<&Context>,
    diagnostics: &mut Vec<Diag>,
) -> Vec<(Wk<SymbolKey>, bool)> {
    let mut hits = Vec::new();
    for class_eval in class_evals {
        let class_sym_weak_eval = class_eval.symbol.get_symbol_as_weak(session, context, diagnostics, None);
        let Some(class_sym) = class_sym_weak_eval.weak.upgrade(session.st()) else { continue };
        let resolved = SymbolTable::follow_ref(
            &EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak::new(class_sym, None, false)),
            session, None, false, false, None, None,
        );
        hits.extend(resolved.iter().filter(|r| r.has_weak()).filter_map(|r| {
            let w = r.get_weak();
            if let Some(symbol) = w.weak.upgrade(session.st()) && matches!(symbol, SymbolKey::Class(_)) {
                Some((w.weak, w.instance.unwrap_or(false)))
            } else {
                None
            }
        }));
    }
    hits
}

/// The most types the items of a container are given: more, and it has no type arguments (`item_types`).
const MAX_ITEM_TYPES: usize = 4;

impl Evaluation {

    /// The evaluation of a list or tuple literal of `items`, with the keys of its pairs (`ContextKey::PairKeys`).
    fn with_pair_keys(mut self, items: &[Expr]) -> Self {
        if let Some(keys) = python_validator::pair_keys(items)
            && let EvaluationSymbolPtr::WEAK(weak) = &mut self.symbol.sym
        {
            weak.context.insert(ContextKey::PairKeys, ContextValue::STRING(keys));
        }
        self
    }

    /// The keys of the pairs of the list or tuple literal that the constant `self` names is, with this constant.
    pub(crate) fn pair_keys(&self, session: &mut SessionInfo) -> Option<(String, SymbolKey)> {
        let keys_of = |ptr: &EvaluationSymbolPtr| match ptr {
            EvaluationSymbolPtr::WEAK(weak) => match weak.context.get(ContextKey::PairKeys) {
                Some(ContextValue::STRING(keys)) => Some(keys.clone()),
                _ => None,
            },
            _ => None,
        };
        let ptr = self.symbol.get_symbol(session, None, &mut vec![], None);
        let targets = SymbolTable::follow_ref(&ptr, session, None, false, true, None, None);
        let [EvaluationSymbolPtr::WEAK(target)] = targets.as_slice() else {
            return None;
        };
        let constant = target.weak.upgrade(session.st())?;
        let evaluations = session.st().evaluations(constant)?;
        let [evaluation] = evaluations.as_slice() else {
            return None;
        };
        Some((keys_of(evaluation.symbol.get_symbol_ptr())?, constant))
    }

    pub fn new_list(odoo: &mut SyncOdoo, values: Option<Vec<Expr>>, range: TextRange) -> Evaluation {
        Evaluation {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                    weak: odoo.get_ts_list(),
                    context: Context::default(),
                    instance: Some(true),
                    is_super: false,
                }),
                get_symbol_hook: None
            },
            value: values.map(EvaluationValue::LIST),
            range: Some(range),
        }
    }

    pub fn new_tuple(odoo: &mut SyncOdoo, values: Option<Vec<Expr>>, range: TextRange) -> Evaluation {
        Evaluation {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                    weak: odoo.get_ts_tuple(),
                    context: Context::default(),
                    instance: Some(true),
                    is_super: false,
                }),
                get_symbol_hook: None
            },
            value: values.map(EvaluationValue::TUPLE),
            range: Some(range)
        }
    }

    pub fn new_dict(odoo: &mut SyncOdoo, values: Option<Vec<(Expr, Expr)>>, range: TextRange) -> Evaluation {
        Evaluation {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                    weak: odoo.get_ts_dict(),
                    context: Context::default(),
                    instance: Some(true),
                    is_super: false,
                }),
                get_symbol_hook: None
            },
            value: values.map(EvaluationValue::DICT),
            range: Some(range)
        }
    }

    pub fn new_set(odoo: &mut SyncOdoo, range: TextRange) -> Evaluation {
        Evaluation {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                    weak: odoo.get_ts_set(),
                    context: Context::default(),
                    instance: Some(true),
                    is_super: false,
                }),
                get_symbol_hook: None
            },
            value: None,
            range: Some(range)
        }
    }

    /// This evaluation of a container (`list`, `dict`, ...) with the type arguments `args`, when they are known.
    pub(crate) fn with_type_args(mut self, args: Option<generics::TypeArgs>) -> Evaluation {
        if let Some(args) = args {
            let sym = std::mem::replace(&mut self.symbol.sym, EvaluationSymbolPtr::NONE);
            self.symbol.sym = generics::with_type_args(sym, args);
        }
        self
    }

    /// The types of the items of a container built from the values `items` (the elements of `[a, b]`, the element of
    /// a comprehension), for its type argument: nothing when the type of one is not known for sure, or when one is not
    /// an object (a class, a function, a module), as the container then says nothing of its items; nothing either
    /// for more than `MAX_ITEM_TYPES` types.
    pub(crate) fn item_types(
        session: &mut SessionInfo,
        items: &[Vec<Evaluation>],
        parent: SymbolKey,
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        let mut types: Vec<EvaluationSymbolPtr> = vec![];
        for evals in items {
            if !Evaluation::add_item_types(session, evals, parent, &mut types) {
                return None;
            }
        }
        Evaluation::merged_item_types(session, types)
    }

    /// One step of `item_types`: the types of the value `evals` are added to `types`. False when the types of the
    /// items are not known any more, whatever the items that follow: a literal out of the validation does not
    /// evaluate them (`item_types_of`).
    fn add_item_types(
        session: &mut SessionInfo,
        evals: &[Evaluation],
        parent: SymbolKey,
        types: &mut Vec<EvaluationSymbolPtr>,
    ) -> bool {
        let mut known = vec![];
        for eval in evals {
            // a constant, a new object: its own type, nothing to follow
            if eval.symbol.get_symbol_hook.is_none()
                && let EvaluationSymbolPtr::WEAK(weak) = &eval.symbol.sym
                && weak.instance == Some(true)
                && let Some(class @ SymbolKey::Class(_)) = weak.weak.upgrade(session.st())
                && !SymbolTable::is_field_class(session, class)
                && !generics::is_any(session, &eval.symbol.sym)
            {
                known.push(eval.symbol.sym.clone());
                continue;
            }
            let Some(found) =
                Evaluation::all_known_types(session, std::slice::from_ref(eval), parent, &Context::default())
            else {
                return false;
            };
            known.extend(found);
        }
        if known.is_empty() {
            return false;
        }
        for ptr in known {
            let is_object = match &ptr {
                EvaluationSymbolPtr::NONE => true,
                EvaluationSymbolPtr::WEAK(weak) => {
                    weak.instance == Some(true) && matches!(weak.weak.upgrade(session.st()), Some(SymbolKey::Class(_)))
                }
                _ => false,
            };
            if !is_object {
                return false;
            }
            generics::add_type(types, ptr);
        }
        // `{'name': ..., 'partner_id': ..., 'date': ...}`, the values of a record: a union of many types says
        // little, and each value would be resolved for it
        // The same type may be there with and without the marks of a union: they are merged later
        types.len() <= MAX_ITEM_TYPES || generics::count_types(session, types) <= MAX_ITEM_TYPES
    }

    /// The last step of `item_types`: the types found, merged; nothing for no type.
    fn merged_item_types(session: &mut SessionInfo, types: Vec<EvaluationSymbolPtr>) -> Option<Vec<EvaluationSymbolPtr>> {
        let types = generics::merge_alternatives(session, types);
        (!types.is_empty()).then_some(types)
    }

    /// The item types of a list, set or dict written as a literal (`{'warnings': OrderedSet()}`): what it holds at
    /// first, while code often puts other values in later (`result['value'] = {...}`). Each type is an alternative
    /// of an open union (`generics::union_of`), so hover and definition show it but a call on an item is not reported.
    /// Each is also marked as `ContextKey::LiteralItem`: the types do not leave the function, where the literal may
    /// have been changed (`generics::drop_literal_items`).
    /// `in_place`: an item is read where the literal is written (`[A(), B()][0]`), nothing can change it.
    fn literal_type_args(args: Option<generics::TypeArgs>, in_place: bool) -> Option<generics::TypeArgs> {
        let mut args = args?;
        for ptr in args.iter_mut().flatten() {
            if ptr.has_weak() {
                if !in_place {
                    let is_known = !generics::is_beside_unknown(ptr);
                    generics::mark_open(ptr, is_known);
                }
                let is_closed = generics::is_union_alternative(ptr) && !generics::is_open_union_alternative(ptr);
                let context = &mut ptr.get_mut_weak().context;
                if is_closed {
                    context.insert(ContextKey::SureAlternative, ContextValue::BOOLEAN(true));
                }
                context.insert(ContextKey::LiteralItem, ContextValue::BOOLEAN(true));
            }
        }
        Some(args)
    }

    /// `[]` or `{}`: the literal of an empty list or dict.
    pub(crate) fn is_empty_container(expr: &Expr) -> bool {
        match expr {
            Expr::List(list) => list.elts.is_empty(),
            Expr::Dict(dict) => dict.is_empty(),
            _ => false,
        }
    }

    /// Whether the known types of `evals` hold the class of the empty container `empty` with type arguments.
    fn has_typed_container(session: &mut SessionInfo, evals: &[Evaluation], empty: &[Evaluation], parent: SymbolKey) -> bool {
        let Some(empty) = Evaluation::all_known_types(session, empty, parent, &Context::default()) else { return false };
        let Some(types) = Evaluation::all_known_types(session, evals, parent, &Context::default()) else { return false };
        empty.iter().all(|bare| bare.has_weak() && types.iter().any(|ptr| {
            ptr.has_weak() && generics::type_args(ptr).is_some()
                && ptr.get_weak().weak == bare.get_weak().weak && ptr.get_weak().instance == bare.get_weak().instance
        }))
    }

    /// The keys and the values of the mapping `**other` unpacks into a dict literal, from its type arguments
    /// (`dict[str, Item]`, `Mapping[str, Item]`): `None` when they are not known.
    fn mapping_items(session: &mut SessionInfo, evals: &[Evaluation], parent: SymbolKey) -> Option<(Vec<Evaluation>, Vec<Evaluation>)> {
        const MAPPINGS: [&str; 6] = ["dict", "defaultdict", "OrderedDict", "Mapping", "MutableMapping", "ChainMap"];
        let mut keys = vec![];
        let mut values = vec![];
        for ptr in Evaluation::operand_types(session, evals, parent, &Context::default())? {
            let class = ptr.upgrade_weak(session.st())?;
            if !matches!(class, SymbolKey::Class(_)) || !MAPPINGS.contains(&session.st().name(class).as_str()) {
                return None;
            }
            let [key_types, value_types] = generics::type_args(&ptr)?.as_slice() else { return None };
            keys.extend(key_types.iter().map(Evaluation::eval_from_ptr));
            values.extend(value_types.iter().map(Evaluation::eval_from_ptr));
        }
        (!keys.is_empty() && !values.is_empty()).then_some((keys, values))
    }

    /// A `typing.Generator` yielding items of the types `items` (a generator expression).
    fn new_generator(session: &mut SessionInfo, items: Option<Vec<EvaluationSymbolPtr>>, range: TextRange) -> Option<Evaluation> {
        let items = items?;
        let &SymbolKey::Class(generator) = session.sync_odoo.get_symbol("", (&["typing"], &["Generator"]), u32::MAX).last()? else {
            return None;
        };
        let args = vec![items, vec![EvaluationSymbolPtr::NONE], vec![EvaluationSymbolPtr::NONE]];
        let mut evaluation = Evaluation::eval_from_ptr(&generics::with_type_args(generics::weak(generator, Some(true)), args));
        evaluation.range = Some(range);
        Some(evaluation)
    }

    pub fn new_constant(odoo: &mut SyncOdoo, values: Expr, range: TextRange) -> Evaluation {
        let symbol = match &values {
            Expr::StringLiteral(_s) => {
                odoo.get_ts_string()
            },
            Expr::BooleanLiteral(_b) => {
                odoo.get_ts_boolean()
            },
            Expr::NumberLiteral(_n) => {
                match _n.value {
                    Number::Float(_) => odoo.get_ts_float(),
                    Number::Int(_) => odoo.get_ts_int(),
                    Number::Complex { .. } => odoo.get_ts_complex(),
                }
            },
            Expr::BytesLiteral(_b) => {
                odoo.get_ts_bytes()
            },
            Expr::EllipsisLiteral(_e) => {
                odoo.get_ts_ellipsis()
            },
            Expr::NoneLiteral(_n) => {
                let mut eval = Evaluation::new_none();
                eval.range = Some(range);
                eval.value = Some(EvaluationValue::CONSTANT(Box::new(values)));
                return eval
            }
            _ => {
                odoo.get_ts_object()
            }
        };
        let mut sym = EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak {
            weak: symbol,
            context: Context::default(),
            instance: Some(true),
            is_super: false,
        });
        if matches!(&values, Expr::BooleanLiteral(literal) if !literal.value) {
            sym = generics::as_false(sym);
        }
        Evaluation {
            symbol: EvaluationSymbol {
                sym,
                get_symbol_hook: None
            },
            value: Some(EvaluationValue::CONSTANT(Box::new(values))),
            range: Some(range)
        }
    }

    pub fn new_none() -> Self {
        Self {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::NONE,
                get_symbol_hook: None,
            },
            value: None,
            range: None
        }
    }

    pub fn new_self(base: impl Into<Wk<SymbolKey>>, instance: Option<bool>) -> Self {
        let base = base.into();
        Self {
            symbol: EvaluationSymbol::new_self(None, base, instance),
            value: None,
            range: None
        }
    }

    pub fn new_any() -> Self {
        Self {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::ANY,
                get_symbol_hook: None,
            },
            value: None,
            range: None
        }
    }
    pub fn new_unbound(name: String) -> Self {
        Self {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::UNBOUND(Sy!(name)),
                get_symbol_hook: None,
            },
            value: None,
            range: None
        }
    }
    ///return the evaluation but valid outside of the given function scope
    pub fn get_eval_out_of_function_scope(&self, session: &mut SessionInfo, function: FunctionKey) -> Vec<Evaluation> {
        let mut res = vec![];
        match self.symbol.sym {
            EvaluationSymbolPtr::WEAK(_) => {
                //take the weak by get_symbol instead of the match
                let symbol_eval = self.symbol.get_symbol(session, None, &mut vec![], Some(function.into()));
                let out_of_scope = SymbolTable::follow_ref(&symbol_eval, session, None, false, false, None, Some(function.into()));
                for sym in out_of_scope {
                    if !sym.is_expired_if_weak(&session.sync_odoo.symbol_table) {
                        res.push(Evaluation {
                            symbol: EvaluationSymbol {
                                sym,
                                get_symbol_hook: None,
                            },
                            value: None,
                            range: None
                        })
                    }
                }
            },
            _ => {
                res.push(self.clone());
            },
        }
        res
    }

    pub fn follow_ref_and_get_value(&self, session: &mut SessionInfo, context: Option<&Context>, diagnostics: &mut Vec<Diag>) -> Option<EvaluationValue> {
        if let Some(value) = &self.value {
            return Some(value.clone());
        }
        let eval_symbol = self.symbol.get_symbol(session, None, diagnostics, None);
        if eval_symbol.is_expired_if_weak(session.st()) {
            return None;
        }
        let evals = SymbolTable::follow_ref(&eval_symbol, session, context, false, true, None, None);
        if evals.len() != 1 { return None; }
        let eval = &evals[0];
        let EvaluationSymbolPtr::WEAK(w) = eval else { return None; };
        let eval_sym = w.weak.upgrade(session.st())?;
        let evals = session.st().evaluations(eval_sym)?;
        if evals.len() == 1 {
            return evals[0].value.clone();
        };
        None
    }

    ///Return a list of evaluations of the symbol that hold these sections.
    ///For example:
    /// if X:
    ///     i=5
    /// else:
    ///     i="test"
    /// It will return two evaluation for i, one with 5 and one for "test"
    pub fn from_sections(
        symbol_table: &SymbolTable,
        parent_key: SymbolKey,
        sections: &crate::core::symbols::storage::symbol_mgr::SectionSymbols,
    ) -> Vec<Evaluation> {
        let parent_sym_mgr = symbol_table.as_symbol_mgr(parent_key);
        let mut res = vec![];
        let section = parent_sym_mgr.get_section_for(u32::MAX);
        let content_symbols =
            symbol_table.get_loc_symbol(parent_sym_mgr, sections, u32::MAX, &SectionIndex::INDEX(section.index));
        for sym_key in content_symbols.symbols {
            let mut is_instance = None;
            let sym_type = sym_key.typ();
            if matches!(sym_type, SymType::VARIABLE | SymType::FUNCTION) {
                for eval in symbol_table.evaluations(sym_key).unwrap().iter() {
                    match eval.symbol.is_instance() {
                        Some(instance) => {
                            if is_instance.is_some() && is_instance.unwrap() != instance {
                                is_instance = None;
                                break;
                            }
                            is_instance = Some(instance);
                        },
                        None => {is_instance = None; continue},
                    }
                }
            } else if matches!(sym_type, SymType::CLASS) {
                is_instance = Some(false);
            }
            res.push(Evaluation::eval_from_symbol(symbol_table, sym_key, is_instance));
        }
        res
    }

    /// Create an evaluation that is evaluating to the given symbol
    pub fn eval_from_symbol(symbol_table: &SymbolTable, symbol: impl Into<Wk<SymbolKey>>, instance: Option<bool>) -> Evaluation {
        let symbol: Wk<SymbolKey> = symbol.into();
        if symbol.is_expired(symbol_table) {
            return Evaluation::new_none();
        }
        Evaluation {
            symbol: EvaluationSymbol {
                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                    weak: symbol,
                    context: Context::default(),
                    instance,
                    is_super: false,
                }),
                get_symbol_hook: None
            },
            value: None,
            range: None
        }
    }

    /// What the variable of an annotated `*args` or `**kwargs` (`keywords`) holds: the annotation
    /// is the type of one argument, so `*args: int` is a `tuple[int, ...]` and `**kwargs: str` a
    /// `dict[str, str]`. Nothing for what is not modeled: `P.args`, `**kwargs: Unpack[Movie]`.
    pub fn of_star_parameter(
        session: &mut SessionInfo,
        annotation: &Expr,
        scope: impl Into<SymbolKey>,
        max_infer: &TextSize,
        keywords: bool,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let scope = scope.into();
        let (evals, diags) = Evaluation::eval_annotation(session, annotation, scope, max_infer, required_dependencies);
        Evaluation::of_star_parameter_from_annotation(session, annotation, scope, keywords, evals, diags)
    }

    /// The same for a parameter of `function` (its signature annotation does not see its body locals).
    #[allow(clippy::too_many_arguments)]
    pub fn of_star_parameter_for_function(
        session: &mut SessionInfo,
        annotation: &Expr,
        function: FunctionKey,
        eval_scope: impl Into<SymbolKey>,
        max_infer: &TextSize,
        keywords: bool,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let scope = eval_scope.into();
        let (evals, diags) = Evaluation::eval_annotation_of_function(session, annotation, function, scope, max_infer, required_dependencies);
        Evaluation::of_star_parameter_from_annotation(session, annotation, scope, keywords, evals, diags)
    }

    fn of_star_parameter_from_annotation(
        session: &mut SessionInfo,
        annotation: &Expr,
        scope: SymbolKey,
        keywords: bool,
        mut evals: Vec<Evaluation>,
        diags: Vec<Diag>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let of_param_spec = match annotation {
            Expr::Attribute(attribute) => matches!(attribute.attr.as_str(), "args" | "kwargs"),
            Expr::StringLiteral(text) => text.value.to_str().ends_with(if keywords { ".kwargs" } else { ".args" }),
            _ => false,
        };
        if of_param_spec {
            return (vec![], diags);
        }
        let mut items: Vec<EvaluationSymbolPtr> = evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
        let unpacked = matches!(items.as_slice(), [only] if generics::is_unpacked(only));
        let type_var_tuple = unpacked && generics::type_var_of(session, &items[0]).is_some();
        if unpacked && !type_var_tuple {
            // `*args: *tuple[int, str]`: that tuple
            let unpacked_tuple = matches!(items[0].upgrade_weak(session.st()), Some(SymbolKey::Class(class)) if generics::is_tuple(session, class.into()));
            if keywords || !unpacked_tuple {
                return (vec![], diags);
            }
            for eval in evals.iter_mut() {
                let ptr = eval.symbol.get_mut_symbol_ptr();
                if ptr.has_weak() {
                    ptr.get_mut_weak().context.remove(ContextKey::Unpacked);
                }
            }
            return (evals, diags);
        }
        // `**kwargs: *Ts` is no type
        if keywords && type_var_tuple {
            return (vec![], diags);
        }
        for (item, eval) in items.iter_mut().zip(evals.iter()) {
            // `*others: Self`: objects of the class around, as in `list[Self]`
            if let Some(class) = session.st().get_in_parents(scope, &[SymType::CLASS], true)
                && Evaluation::names_typing_self(session, eval)
            {
                *item = EvaluationSymbolPtr::SELF(EvaluationSymbolWeak {
                    weak: class.into(),
                    context: Context::default(),
                    instance: Some(true),
                    is_super: false,
                });
            }
            // a type that is not understood: nothing is known of the arguments
            if SymbolTable::follow_ref(item, session, None, false, false, None, None).iter().any(|target| generics::is_typing_internal(session, target)) {
                return (vec![], diags);
            }
        }
        let class_name = if keywords { "dict" } else { "tuple" };
        let Some(&class) = session.sync_odoo.get_symbol("", (&["builtins"], &[class_name]), u32::MAX).last() else {
            return (vec![], diags);
        };
        let other = if keywords {
            let Some(&text) = session.sync_odoo.get_symbol("", (&["builtins"], &["str"]), u32::MAX).last() else {
                return (vec![], diags);
            };
            generics::weak(text, Some(true))
        } else {
            generics::weak(session.sync_odoo.get_ts_ellipsis(), Some(true))
        };
        let args = match (keywords, type_var_tuple) {
            (true, _) => vec![vec![other], items],
            // `*args: *Ts` is a `tuple[*Ts]`
            (false, true) => vec![items],
            (false, false) => vec![items, vec![other]],
        };
        let held = generics::with_type_args(generics::weak(class, Some(true)), args);
        (vec![Evaluation::eval_from_ptr(&held)], diags)
    }

    pub fn eval_from_ptr(ptr: &EvaluationSymbolPtr) -> Evaluation {
        Evaluation {
            symbol: EvaluationSymbol {
                sym: ptr.clone(),
                get_symbol_hook: None
            },
            value: None,
            range: None
        }
    }

    /// The same evaluation, with its symbol replaced (`-> Self` of `__enter__` by its receiver).
    pub fn with_symbol_ptr(mut self, ptr: EvaluationSymbolPtr) -> Evaluation {
        self.symbol.sym = ptr;
        self
    }

    /// The function whose first argument `super()` takes in `scope`: that of a comprehension (Python 3.12) is the one
    /// around it.
    fn method_around(session: &SessionInfo, mut scope: SymbolKey) -> SymbolKey {
        while let SymbolKey::Function(function) = scope
            && matches!(session.st()[function].name.as_str(), COMPREHENSION_NAME | LAMBDA_NAME)
            && let Some(around) = session.st().parent(scope)
        {
            scope = around;
        }
        scope
    }

    /// The types of the elements of the comprehension at `range` (one, two for a dict), for the type arguments of its
    /// value (`list[Item]`), when all are known; and, when diagnostics or references are looked for, a walk of its
    /// clauses too, which are ordinary expressions. The elements are evaluated in its own scope (with its `for`
    /// targets, see `PythonArchBuilder::visit_comprehension`), at its end so that they are all visible; the first
    /// iterable in the enclosing scope, the other clauses in its own.
    #[allow(clippy::too_many_arguments)]
    fn eval_comprehension(
        session: &mut SessionInfo,
        range: TextRange,
        elements: &[&Expr],
        generators: &[Comprehension],
        parent: SymbolKey,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        diagnostics: &mut Vec<Diag>,
        is_in_validation: bool,
        context: &Context,
    ) -> Option<generics::TypeArgs> {
        let comprehension = session.st().get_positioned_symbol(parent, COMPREHENSION_NAME, &range);
        let inner = match comprehension {
            Some(comprehension) => (comprehension, range.end()),
            None => (parent, *max_infer),
        };
        let mut walk = |session: &mut SessionInfo, expr: &Expr, (scope, position): (SymbolKey, TextSize)| {
            let (evals, diags) =
                Evaluation::eval_from_context(session, expr, scope, &position, false, required_dependencies, context);
            if is_in_validation {
                diagnostics.extend(diags);
            }
            evals
        };
        // the element, of the targets its generators assign (without the scope of the comprehension its names would
        // be those of the enclosing one)
        let items: Vec<Vec<Evaluation>> = match comprehension {
            Some(_) => elements.iter().map(|element| walk(session, element, inner)).collect(),
            None => vec![],
        };
        // the types of each element (`{key: value ...}` has two), when all are known
        let item_types = match comprehension {
            Some(scope) => items
                .iter()
                .map(|item| Evaluation::item_types(session, std::slice::from_ref(item), scope))
                .collect::<Option<generics::TypeArgs>>(),
            None => None,
        };
        if !is_in_validation && session.sync_odoo.evaluation_search.is_none() {
            return item_types;
        }
        if comprehension.is_none() {
            for element in elements {
                walk(session, element, inner);
            }
        }
        for (index, generator) in generators.iter().enumerate() {
            walk(session, &generator.iter, if index == 0 { (parent, *max_infer) } else { inner });
            for condition in generator.ifs.iter() {
                walk(session, condition, inner);
            }
        }
        item_types
    }

    /// The value of `a or b`, from those of the operands, with whether it is the result only when true (`a`). Nothing
    /// when one is of an unknown type: the value may be of any.
    fn one_of_operands(
        session: &mut SessionInfo,
        operands: Vec<(Vec<Evaluation>, bool)>,
        parent: SymbolKey,
        context: &Context,
        range: TextRange,
    ) -> Vec<Evaluation> {
        let mut types: Vec<EvaluationSymbolPtr> = vec![];
        // the literals, for a string that names a model (`self.env[name or 'x.y']`): known when it is the only one
        let mut values: Vec<Option<EvaluationValue>> = vec![];
        for (evals, only_when_true) in operands {
            if evals.is_empty() {
                return vec![];
            }
            for eval in evals {
                if only_when_true && generics::is_known_false(eval.symbol.get_symbol_ptr()) {
                    continue;
                }
                let Some(known) = Evaluation::known_types(session, &eval, parent, context) else {
                    return vec![];
                };
                for ptr in known {
                    if only_when_true && matches!(ptr, EvaluationSymbolPtr::NONE) {
                        continue;
                    }
                    generics::add_type(&mut types, ptr);
                }
                if !values.contains(&eval.value) {
                    values.push(eval.value.clone());
                }
            }
        }
        let value = match values.as_mut_slice() {
            [value] => value.take(),
            _ => None,
        };
        let types = generics::merge_alternatives(session, types);
        let single = types.len() == 1;
        types
            .iter()
            .map(|ptr| {
                let mut eval = Evaluation::eval_from_ptr(ptr);
                eval.value = if single { value.clone() } else { None };
                eval.range = Some(range);
                eval
            })
            .collect()
    }

    /// The types of the value of `eval`: objects, classes, functions, `None`. `None` when one is not known.
    fn known_types(
        session: &mut SessionInfo,
        eval: &Evaluation,
        parent: SymbolKey,
        context: &Context,
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        let ptr = eval
            .symbol
            .get_symbol(session, Some(context), &mut vec![], Some(parent));
        if Evaluation::may_be_any(session, &ptr, 0) {
            return None;
        }
        let is_direct = generics::is_known_false(&ptr);
        let mut types = vec![];
        for mut followed in SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None) {
            match &followed {
                EvaluationSymbolPtr::NONE => {}
                EvaluationSymbolPtr::WEAK(_) | EvaluationSymbolPtr::SELF(_) => {
                    match followed.upgrade_weak(session.st()) {
                        // a name or an attribute with no known value, a field of an unknown comodel
                        None | Some(SymbolKey::Variable(_)) => return None,
                        Some(symbol)
                            if generics::is_any(session, &followed)
                                || (followed.get_weak().instance == Some(true)
                                    && SymbolTable::is_field_class(session, symbol)) =>
                        {
                            return None;
                        }
                        _ => {}
                    }
                }
                _ => return None,
            }
            // how an object was reached tells nothing of it: the record of a field is that of `browse`
            if let EvaluationSymbolPtr::WEAK(weak) = &mut followed
                && weak.instance == Some(true)
                && matches!(weak.weak.upgrade(session.st()), Some(SymbolKey::Class(_)))
            {
                for key in [
                    ContextKey::BaseAttr,
                    ContextKey::BaseIsSelf,
                    ContextKey::IsAttrOfInstance,
                    ContextKey::ParentInstance,
                ] {
                    weak.context.remove(key);
                }
                // the value of a name or of an attribute may be another one later: `active = False` in a class
                if !is_direct {
                    weak.context.remove(ContextKey::KnownFalse);
                }
            }
            generics::add_type(&mut types, followed);
        }
        Some(types)
    }

    /// The value of `x` after `x += y`: what `__iadd__` gives, else `__add__`; nothing when it is not known for sure.
    /// `None` when it is of the types it was before, or a list or a tuple whose value is known (`_inherit = NAME`): it
    /// stays what it was. A string or a number of a known value is another one.
    pub fn eval_augmented(
        session: &mut SessionInfo,
        aug_assign: &ruff_python_ast::StmtAugAssign,
        parent: SymbolKey,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> Option<Vec<Evaluation>> {
        let (op, position) = (aug_assign.op, aug_assign.range.start());
        let context = &Context::default();
        let (before, _) = Evaluation::eval_from_ast(
            session,
            &aug_assign.target,
            parent,
            &position,
            false,
            required_dependencies,
        );
        let mut has_constant = false;
        for eval in before.iter() {
            match eval.follow_ref_and_get_value(session, None, &mut vec![]) {
                Some(EvaluationValue::CONSTANT(_)) => has_constant = true,
                // `args = ()`, then `args += (x,)`: a tuple, no longer known to be empty
                Some(EvaluationValue::TUPLE(values)) if values.is_empty() => {
                    let types = Evaluation::all_known_types(session, &before, parent, context)?;
                    return types.iter().any(generics::is_known_empty).then(|| {
                        vec![Evaluation::new_tuple(session.sync_odoo, Some(vec![]), aug_assign.range)]
                    });
                }
                Some(_) => return None,
                None => {}
            }
        }
        let Some(left) = Evaluation::operand_types(session, &before, parent, context) else {
            return Some(vec![]);
        };
        let (right, _) = Evaluation::eval_from_ast(
            session,
            &aug_assign.value,
            parent,
            &position,
            false,
            required_dependencies,
        );
        let right = Evaluation::operand_types(session, &right, parent, context);
        Evaluation::ensure_bases_of(session, left.iter().chain(right.iter().flatten()), parent, required_dependencies);
        let results = operators::augmented_results(session, &left, op, right.as_deref()).unwrap_or_default();
        if !has_constant && results.len() == left.len() && results.iter().all(|result| left.contains(result)) {
            return None;
        }
        Some(
            generics::merge_alternatives(session, results)
                .iter()
                .map(|result| {
                    let mut eval = Evaluation::eval_from_ptr(result);
                    eval.range = Some(aug_assign.range);
                    eval
                })
                .collect(),
        )
    }

    /// The types of all the values of `evals`, when they are all known.
    pub(crate) fn all_known_types(
        session: &mut SessionInfo,
        evals: &[Evaluation],
        parent: SymbolKey,
        context: &Context,
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        let mut types = vec![];
        for eval in evals {
            for ptr in Evaluation::known_types(session, eval, parent, context)? {
                generics::add_type(&mut types, ptr);
            }
        }
        (!types.is_empty()).then_some(types)
    }

    /// `all_known_types` of an operand, which cannot be `None`: see `generics::without_none`.
    fn operand_types(
        session: &mut SessionInfo,
        evals: &[Evaluation],
        parent: SymbolKey,
        context: &Context,
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        Evaluation::all_known_types(session, evals, parent, context).map(generics::without_none)
    }

    /// Whether the value of `ptr` may be of any type, though one is known: a parameter known by its default, through
    /// the variables it is assigned to; a name with no known value.
    pub(crate) fn may_be_any(session: &mut SessionInfo, ptr: &EvaluationSymbolPtr, depth: u32) -> bool {
        Evaluation::may_be_any_through(session, ptr, depth, &mut HashSet::default())
    }

    /// `may_be_any`, with the variables already found to be known: many names may lead to one.
    fn may_be_any_through(
        session: &mut SessionInfo,
        ptr: &EvaluationSymbolPtr,
        depth: u32,
        known: &mut HashSet<VariableKey>,
    ) -> bool {
        let EvaluationSymbolPtr::WEAK(weak) = ptr else {
            return false;
        };
        let Some(SymbolKey::Variable(variable)) = weak.weak.upgrade(session.st()) else {
            return false;
        };
        if known.contains(&variable) {
            return false;
        }
        if depth > 8 || session.st()[variable].is_default_only {
            return true;
        }
        let values: Vec<EvaluationSymbolPtr> = session.st()[variable]
            .evaluations
            .iter()
            .filter(|eval| eval.symbol.get_symbol_hook.is_none())
            .map(|eval| eval.symbol.sym.clone())
            .collect();
        let may = values
            .iter()
            .any(|value| Evaluation::may_be_any_through(session, value, depth + 1, known));
        if !may {
            known.insert(variable);
        }
        may
    }

    /// The name of the model of `class` when `name`, which is no member of it, cannot be one at run time either:
    /// the model is not abstract (the methods of an abstract model run on the records of the models that inherit
    /// it), every class of the model and of the models it inherits is known with all its bases, none takes any
    /// attribute (`__getattr__`), the name is not that of a manual field nor written as a string in the file
    /// (`hasattr(self, 'name')`), and the code at `offset` of `scope` is not behind a check of the member.
    pub(crate) fn model_missing_member(
        session: &mut SessionInfo,
        class: ClassKey,
        name: &str,
        scope: SymbolKey,
        from_module: ModuleKey,
        offset: TextSize,
        // `super().name`: the class whose own definition is not looked at
        of_super: bool,
    ) -> Option<String> {
        let own_class = class;
        let model_name = session.st()[class]._model.as_ref()?.name.to_string();
        // what Odoo sets on the class of the registry when it builds the model
        const REGISTRY_ATTRIBUTES: [&str; 10] = [
            // up to Odoo 17, no class declares these two
            "_fields", "pool",
            "_original_module", "_inherit_module", "_inherit_children", "_inherits_children",
            "_fields__", "_base_classes__", "_local_sql_constraints", "_setup_done",
        ];
        // `_Class__name`: the mangled name of a private attribute
        let mangled = name.starts_with('_') && name[1..].contains("__");
        if crate::core::odoo::is_manual_name(name) || name.starts_with("__") || mangled || REGISTRY_ATTRIBUTES.contains(&name) {
            return None;
        }
        // the name as a string in the file: `hasattr(self, 'name')`, `setattr`, `'name' in self._fields`
        if let Some(file) = session.st().get_file(scope) {
            let path = session.st().file_path(file).to_string();
            if let Some(info) = session.file_mgr().get_file_info(&path)
                && let Some(document) = session.file_mgr()[info].text_document()
            {
                let text = document.contents();
                // `Form` of the tests gives proxies of the fields, not records
                if text.contains("Form(") || text.contains("Form.") || names_member_as_string(text, name) {
                    return None;
                }
            }
        }
        // a field that `setattr` and `__set_name__` add to a class of the model
        if RuntimeFields::may_give(session, class, name) {
            return None;
        }
        // a module that this one depends on is not found: it may declare the member
        let st = session.st();
        // `base` is checked before the other modules are loaded, and those extend its models (`web` adds
        // `search_panel_select_range` to all of them)
        if of_super && st[from_module].dir_name == "base" {
            return None;
        }
        if st[from_module].get_all_depends().iter().any(|depend| !st.module_depends.contains_key(depend)) {
            return None;
        }
        let model_key = session.model_mgr().get_model_key(&model_name)?;
        // extended only, as the module that declares it is not found
        session.model_mgr()[model_key].get_main_symbols(session, None).next()?;
        let mut walker = crate::core::model::ModelClassesWalker::new(model_key);
        let mut pending: Vec<ClassKey> = vec![class];
        while let Some((classes, _)) = walker.next_model(session, None) {
            // an inherited model that no class declares
            if classes.is_empty() {
                return None;
            }
            pending.extend(classes.into_iter().map(|(class, _)| class));
        }
        // every model inherits `base`, whatever the module that extends it
        if let Some(base) = session.model_mgr().get_model("base") {
            pending.extend(base.get_python_symbols(session.st()));
        }
        let mut seen: HashSet<ClassKey> = HashSet::default();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            // declared in a class the lookup does not reach from here (`super()` in the module `base` for a
            // method `web` adds to the model `base`)
            if !(of_super && class == own_class)
                && !session.st().get_symbol(class.into(), (&[] as &[&str], &[name]), u32::MAX).is_empty()
            {
                return None;
            }
            let symbol = &session.st()[class];
            if symbol.unknown_bases || symbol.uncertain_bases || symbol._model.as_ref().is_some_and(|model| model.is_abstract && model.name == model_name) {
                return None;
            }
            for base in symbol.bases.iter() {
                pending.push(base.upgrade(session.st())?);
            }
        }
        let takes_any = !SymbolTable::get_member_symbol(session, class.into(), "__getattr__", None, false, false, false, true, false).0.is_empty();
        if takes_any {
            return None;
        }
        if let Some(file) = session.st().get_file(scope)
            && crate::core::test_guards::is_guarded_by_unknown(
                session, file, from_module, offset, name, crate::core::test_guards::Failure::AttributeError)
        {
            return None;
        }
        Some(model_name)
    }

    /// The attribute `expr` (`self.x`, evaluated to `evals`) narrowed by `isinstance(self.x, T)`: its narrowings, which
    /// keep what declares it (`narrowed_from`). They are those where the attribute stands in the text: what may have
    /// changed it before has ended them there.
    fn narrowed_attribute(
        session: &mut SessionInfo,
        expr: &ruff_python_ast::ExprAttribute,
        parent: SymbolKey,
        evals: &[Evaluation],
        context: &Context,
        required_dependencies: &mut [Vec<SourceFileKey>],
    ) -> Option<Vec<Evaluation>> {
        if evals.is_empty() {
            return None;
        }
        let path = crate::core::type_narrowing::dotted_path(expr)?;
        let narrowings = SymbolTable::attribute_narrowings(session.sync_odoo, parent, &path, expr.range().start())?;
        let mut symbols = vec![];
        for eval in evals {
            let symbol = eval
                .symbol
                .sym
                .has_weak()
                .then(|| eval.symbol.sym.upgrade_weak(session.st()))
                .flatten()?;
            symbols.push(symbol);
        }
        let declared = session.st().declared_symbols(&symbols);
        // a property may return another value each time
        if declared.iter().any(|symbol| !matches!(symbol, SymbolKey::Variable(_))) {
            return None;
        }
        let mut values: Vec<EvaluationSymbolPtr> = vec![];
        for eval in evals {
            let ptr = eval
                .symbol
                .get_symbol(session, Some(context), &mut vec![], Some(parent));
            for value in SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None) {
                Evaluation::ensure_bases_of(session, [&value], parent, required_dependencies);
                if !values.contains(&value) {
                    values.push(value);
                }
            }
        }
        let mut seen = vec![];
        let mut known = HashMap::default();
        let mut narrowed: Vec<(VariableKey, Vec<EvaluationSymbolPtr>)> = vec![];
        for narrowing in narrowings {
            let kept = Evaluation::narrowed_values(session, narrowing, &path, &values, &mut seen, &mut known);
            if narrowed.iter().all(|(_, other)| *other != kept) {
                narrowed.push((narrowing, kept));
            }
        }
        if narrowed.iter().all(|(_, kept)| *kept == values) {
            return None;
        }
        Some(
            narrowed
                .into_iter()
                .map(|(narrowing, kept)| {
                    let variable = &mut session.st_mut()[narrowing];
                    variable.evaluations = kept.iter().map(Evaluation::eval_from_ptr).collect();
                    variable.narrowed_from = declared.iter().map(|&symbol| Wk::from(symbol)).collect();
                    let mut eval = Evaluation::eval_from_symbol(session.st(), SymbolKey::Variable(narrowing), None);
                    eval.range = Some(expr.range());
                    eval
                })
                .collect(),
        )
    }

    /// `values` of the attribute `path` after `narrowing`, and after those it had where it was checked. `known` keeps
    /// what each narrowing gave: those after one another reach each earlier one through two ways.
    fn narrowed_values(
        session: &mut SessionInfo,
        narrowing: VariableKey,
        path: &str,
        values: &[EvaluationSymbolPtr],
        seen: &mut Vec<VariableKey>,
        known: &mut HashMap<VariableKey, Vec<EvaluationSymbolPtr>>,
    ) -> Vec<EvaluationSymbolPtr> {
        if seen.contains(&narrowing) {
            return values.to_vec();
        }
        if let Some(narrowed) = known.get(&narrowing) {
            return narrowed.clone();
        }
        seen.push(narrowing);
        let (scope, check) = (
            session.st()[narrowing].parent(),
            session.st()[narrowing].narrowing_check_range.unwrap_or_default(),
        );
        let mut before: Vec<EvaluationSymbolPtr> = vec![];
        for previous in
            SymbolTable::attribute_narrowings(session.sync_odoo, scope.into(), path, check.start()).unwrap_or_default()
        {
            for value in Evaluation::narrowed_values(session, previous, path, values, seen, known) {
                if !before.contains(&value) {
                    before.push(value);
                }
            }
        }
        seen.pop();
        if before.is_empty() {
            before = values.to_vec();
        }
        let narrowed = match session.st()[narrowing].attribute_narrowing.clone() {
            Some(types) => {
                let checked: Vec<ClassKey> = types
                    .types
                    .iter()
                    .filter_map(|class| class.upgrade(session.st()))
                    .collect();
                let kept = match types.exclude {
                    true => Evaluation::excluded_values(session, &before, &checked, types.none),
                    // `self.x is None`
                    false if checked.is_empty() && types.types.is_empty() && types.none => {
                        Some(vec![EvaluationSymbolPtr::NONE])
                    }
                    false if checked.len() == types.types.len() => {
                        Evaluation::checked_values(session, &before, &checked).map(|mut values| {
                            if types.none && !values.contains(&EvaluationSymbolPtr::NONE) {
                                values.push(EvaluationSymbolPtr::NONE);
                            }
                            values
                        })
                    }
                    false => None,
                };
                kept.unwrap_or(before)
            }
            None => before,
        };
        known.insert(narrowing, narrowed.clone());
        narrowed
    }

    /// The values of an attribute that is an instance of one of `checked`: those of a subclass of one of them, and
    /// these in place of a value they are subclasses of, or of an unknown one. `None` when that is not sure: a type is
    /// related to no value (the value may be of a class inheriting both).
    fn checked_values(
        session: &mut SessionInfo,
        values: &[EvaluationSymbolPtr],
        checked: &[ClassKey],
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        let mut kept: Vec<EvaluationSymbolPtr> = vec![];
        let mut related: Vec<ClassKey> = vec![];
        let mut add = |value: EvaluationSymbolPtr| {
            if !kept.contains(&value) {
                kept.push(value);
            }
        };
        let instance = |session: &SessionInfo, class: ClassKey| {
            Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(class), Some(true))
                .symbol
                .sym
        };
        for value in values {
            let class = match value {
                EvaluationSymbolPtr::NONE => continue,
                EvaluationSymbolPtr::WEAK(_) | EvaluationSymbolPtr::SELF(_) => value.upgrade_weak(session.st()),
                _ => None,
            };
            match class {
                Some(SymbolKey::Class(class)) if value.get_weak().instance == Some(true) => {
                    let bases: Vec<ClassKey> = checked
                        .iter()
                        .copied()
                        .filter(|&c| c == class || ClassSymbol::inherits(session, class, c, &mut None))
                        .collect();
                    let subclasses: Vec<ClassKey> = checked
                        .iter()
                        .copied()
                        .filter(|&c| c != class && ClassSymbol::inherits(session, c, class, &mut None))
                        .collect();
                    if !bases.is_empty() {
                        add(value.clone());
                    } else {
                        subclasses.iter().for_each(|&c| add(instance(session, c)));
                    }
                    related.extend(bases.into_iter().chain(subclasses));
                }
                // an attribute with no known value
                None | Some(SymbolKey::Variable(_)) => {
                    checked.iter().for_each(|&c| add(instance(session, c)));
                    related.extend(checked.iter().copied());
                }
                Some(_) => return None,
            }
        }
        if checked.iter().any(|c| !related.contains(c)) {
            return None;
        }
        (!kept.is_empty()).then_some(kept)
    }

    /// The values of an attribute that is an instance of none of `checked` (and not `None`, when `none`).
    fn excluded_values(
        session: &mut SessionInfo,
        values: &[EvaluationSymbolPtr],
        checked: &[ClassKey],
        none: bool,
    ) -> Option<Vec<EvaluationSymbolPtr>> {
        let kept: Vec<&EvaluationSymbolPtr> = values
            .iter()
            .filter(|value| {
                !(none && matches!(value, EvaluationSymbolPtr::NONE))
                && !(value.has_weak()
                    && value.get_weak().instance == Some(true)
                    && matches!(value.upgrade_weak(session.st()), Some(SymbolKey::Class(class))
                if checked.iter().any(|&c| class == c || ClassSymbol::inherits(session, class, c, &mut None))))
            })
            .collect();
        (!kept.is_empty() && kept.len() < values.len()).then(|| kept.into_iter().cloned().collect())
    }

    /** Build evaluations from an ast node that can be associated to a LocalizedSymbol
    * For example: a = "5"
    *  eval_from_ast should be called on '"5"' to build the evaluation of 'a'
    * The result is a list, because some ast can give various possible results. For example: a = func()
    * required_dependencies will be filled with dependencies required to build the value, step by step.
    * You have to provide a vector with the length matching the available steps. For example, in arch_eval, required_dependencies
    * should be equal to vec![vec![], vec![]] to be able to get arch and arch_eval deps at index 0 and 1. It means that if validation is
    * not build but required during the eval_from_ast, it will NOT be built
    */
    pub fn eval_from_ast(session: &mut SessionInfo, ast: &Expr, parent: impl Into<SymbolKey>, max_infer: &TextSize, for_annotation: bool, required_dependencies: &mut Vec<Vec<SourceFileKey>>) -> (Vec<Evaluation>, Vec<Diag>) {
        Evaluation::eval_from_ast_with_lazy(
            session,
            ast,
            parent,
            max_infer,
            for_annotation,
            required_dependencies,
            None,
            None,
            false,
        )
    }

    /// Evaluate an expression, with a lazy annotation scope when it is part of a lazy annotation.
    #[allow(clippy::too_many_arguments)]
    fn eval_from_ast_with_lazy(
        session: &mut SessionInfo,
        ast: &Expr,
        parent: impl Into<SymbolKey>,
        max_infer: &TextSize,
        for_annotation: bool,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        lazy: Option<LazyAnnotation>,
        enclosing_annotation_class: Option<SymbolKey>,
        runtime_type_args: bool,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let parent = parent.into();
        let from_module;
        if let Some(module) = session.sync_odoo.symbol_table.find_module(parent) {
            from_module = ContextValue::MODULE(module.into());
        } else {
            from_module = ContextValue::BOOLEAN(false);
        }
        let mut context = Context::default();
        context.insert(ContextKey::Module, from_module);
        context.insert(ContextKey::Range, ContextValue::RANGE(ast.range()));
        if let Some(lazy) = lazy {
            context.insert(ContextKey::LazyAnnotationScope, ContextValue::SYMBOL(lazy.scope.into()));
            context.insert(
                ContextKey::LazyAnnotationMode,
                ContextValue::STRING(lazy.mode.as_str().to_string()),
            );
            if lazy.skip_start {
                context.insert(ContextKey::LazyAnnotationSkipStart, ContextValue::BOOLEAN(true));
            }
        }
        if let Some(class) = enclosing_annotation_class {
            context.insert(ContextKey::EnclosingAnnotationClass, ContextValue::SYMBOL(class.into()));
        }
        if runtime_type_args {
            context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
        }
        let analyze_result = Evaluation::analyze_ast(session, &ExprOrIdent::Expr(ast), parent, max_infer, &mut context, for_annotation, required_dependencies);
        (analyze_result.evaluations, analyze_result.diagnostics)
    }

    fn lazy_annotation_from_context(session: &SessionInfo, context: &Context) -> Option<LazyAnnotation> {
        let Some(ContextValue::SYMBOL(scope)) = context.get(ContextKey::LazyAnnotationScope) else {
            return None;
        };
        let scope = scope.upgrade(session.st())?;
        let mode = match context.get(ContextKey::LazyAnnotationMode) {
            Some(ContextValue::STRING(mode)) => LazyAnnotationMode::from_str(mode)?,
            _ => return None,
        };
        Some(LazyAnnotation {
            scope,
            skip_start: Evaluation::lazy_skip_start_from_context(context),
            mode,
        })
    }

    fn enclosing_annotation_class_from_context(session: &SessionInfo, context: &Context) -> Option<SymbolKey> {
        match context.get(ContextKey::EnclosingAnnotationClass) {
            Some(ContextValue::SYMBOL(class)) => class.upgrade(session.st()),
            _ => None,
        }
    }

    fn lazy_skip_start_from_context(context: &Context) -> bool {
        matches!(context.get(ContextKey::LazyAnnotationSkipStart), Some(ContextValue::BOOLEAN(true)))
    }

    fn runtime_type_args_from_context(context: &Context) -> bool {
        matches!(context.get(ContextKey::RuntimeTypeArgs), Some(ContextValue::BOOLEAN(true)))
    }

    fn restore_runtime_type_args(context: &mut Context, previous: Option<ContextValue>) {
        match previous {
            Some(value) => {
                context.insert(ContextKey::RuntimeTypeArgs, value);
            }
            None => {
                context.remove(ContextKey::RuntimeTypeArgs);
            }
        }
    }

    /// Evaluate a subexpression of an annotation, carrying its lazy lookup mode.
    #[allow(clippy::too_many_arguments)]
    fn eval_from_context(
        session: &mut SessionInfo,
        ast: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
        for_annotation: bool,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        context: &Context,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let lazy = Evaluation::lazy_annotation_from_context(session, context);
        let enclosing_annotation_class = Evaluation::enclosing_annotation_class_from_context(session, context);
        let runtime_type_args = Evaluation::runtime_type_args_from_context(context);
        Evaluation::eval_from_ast_with_lazy(
            session,
            ast,
            parent,
            max_infer,
            for_annotation,
            required_dependencies,
            lazy,
            enclosing_annotation_class,
            runtime_type_args,
        )
    }

    /// Evaluate a written annotation. With lazy annotations (`from __future__ import annotations`, or Python 3.14+),
    /// names are resolved late, recursively in compound annotations: `def f(x) -> list[Later]` before `class Later`.
    /// A class body annotation sees the members of its class; a function annotation does not see the body locals of
    /// the function it annotates (use [`Evaluation::eval_annotation_of_function`] with its function).
    pub fn eval_annotation(
        session: &mut SessionInfo,
        ast: &Expr,
        scope: impl Into<SymbolKey>,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let scope = scope.into();
        let lazy = Evaluation::lazy_annotation_mode(session, scope).map(|mode| LazyAnnotation {
            scope,
            skip_start: false,
            mode,
        });
        Evaluation::eval_annotation_inner(session, ast, scope, max_infer, required_dependencies, lazy, None)
    }

    /// A parameter or return annotation of `function`: its type parameters are in scope, its body locals are not.
    pub fn eval_annotation_of_function(
        session: &mut SessionInfo,
        ast: &Expr,
        function: FunctionKey,
        eval_scope: impl Into<SymbolKey>,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let eval_scope = eval_scope.into();
        let lazy = Evaluation::lazy_annotation_mode(session, eval_scope).map(|mode| LazyAnnotation {
            scope: SymbolKey::from(function),
            skip_start: true,
            mode,
        });
        // Eagerly evaluated method annotations (`def f[T](a: ClsAttr)`) are evaluated in the class body: its
        // namespace is visible, as for a method without type parameters.
        let enclosing_annotation_class = if lazy.is_none() && eval_scope == SymbolKey::from(function) {
            session
                .st()
                .parent(function)
                .filter(|parent| matches!(parent, SymbolKey::Class(_)))
        } else {
            None
        };
        Evaluation::eval_annotation_inner(
            session,
            ast,
            eval_scope,
            max_infer,
            required_dependencies,
            lazy,
            enclosing_annotation_class,
        )
    }

    /// A PEP 695 type parameter bound or `type` alias value: evaluated in its annotation scope, lazily even without
    /// `from __future__ import annotations`. `skip_start` hides the ordinary members of the starting scope while
    /// keeping its type parameters (a bound does not see the fields of its class).
    pub fn eval_lazy_annotation_in_scope(
        session: &mut SessionInfo,
        ast: &Expr,
        scope: impl Into<SymbolKey>,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        skip_start: bool,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        let scope = scope.into();
        let lazy = Some(LazyAnnotation {
            scope,
            skip_start,
            mode: LazyAnnotationMode::AnnotationScope,
        });
        Evaluation::eval_annotation_inner(session, ast, scope, max_infer, required_dependencies, lazy, None)
    }

    fn eval_annotation_inner(
        session: &mut SessionInfo,
        ast: &Expr,
        eval_scope: SymbolKey,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        lazy: Option<LazyAnnotation>,
        enclosing_annotation_class: Option<SymbolKey>,
    ) -> (Vec<Evaluation>, Vec<Diag>) {
        Evaluation::eval_from_ast_with_lazy(
            session,
            ast,
            eval_scope,
            max_infer,
            true,
            required_dependencies,
            lazy,
            enclosing_annotation_class,
            false,
        )
    }

    /// Whether annotations are lazy in the file around `scope`: PEP 563 for `from __future__ import annotations` and
    /// `.pyi` stubs (PEP 484), PEP 649/749 for Python 3.14+, `None` for eager evaluation.
    fn lazy_annotation_mode(session: &SessionInfo, scope: SymbolKey) -> Option<LazyAnnotationMode> {
        if let Some(file) = session.st().get_file(scope) {
            if session.st().file_path(file).ends_with(".pyi") {
                return Some(LazyAnnotationMode::Pep563);
            }
            if session.st().future_annotations(file) {
                return Some(LazyAnnotationMode::Pep563);
            }
        }
        let version = &session.sync_odoo.python_version;
        let python_lazy = version.first().copied().unwrap_or(0) > 3
            || (version.first() == Some(&3) && version.get(1).copied().unwrap_or(0) >= 14);
        python_lazy.then_some(LazyAnnotationMode::Pep649)
    }

    fn lazy_type_params_named(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
        position: u32,
    ) -> Vec<SymbolKey> {
        let table = session.st();
        let Some(mgr) = table.try_as_symbol_mgr(scope) else {
            return vec![];
        };
        let Some(sections) = mgr.symbols().get(name) else {
            return vec![];
        };
        let mut statement_scoped: Vec<SymbolKey> = vec![];
        let mut header: Vec<SymbolKey> = vec![];
        for &symbol in sections.values().flatten() {
            let SymbolKey::Variable(variable) = symbol else { continue };
            let var = &table[variable];
            if !var.is_type_param {
                continue;
            }
            let is_statement_scoped = if let Some(visibility) = var.visibility.as_ref() {
                let from = visibility.from.unwrap_or_else(|| var.range.start()).to_u32();
                if from > position {
                    continue;
                }
                if let Some(until) = visibility.until
                    && position > until.to_u32()
                {
                    continue;
                }
                true
            } else {
                // The type parameters of a class/function header are all visible to every bound of the
                // header, including a bound written before a later parameter (`class C[T: U, U]`).
                false
            };
            let found = if is_statement_scoped { &mut statement_scoped } else { &mut header };
            if !found.contains(&symbol) {
                found.push(symbol);
            }
        }
        if !statement_scoped.is_empty() {
            statement_scoped
        } else {
            header
        }
    }

    fn filter_lazy_symbols(
        session: &SessionInfo,
        content: crate::core::symbols::symbol_mgr::ContentSymbols,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        let mut content = content;
        content.symbols.retain(|&symbol| match symbol {
            SymbolKey::Variable(variable) => {
                let var = &session.st()[variable];
                !var.is_type_param
                    && !var.annotation_only
                    && var.narrowing_check_range.is_none()
                    && !var.noop_narrowing
                    && !var.narrowing_reset
            }
            _ => true,
        });
        content.always_defined = !content.symbols.is_empty();
        content
    }

    fn lazy_scope_symbols(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        Evaluation::lazy_scope_symbols_at(session, scope, name, u32::MAX)
    }

    fn lazy_scope_symbols_at(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
        mut position: u32,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        loop {
            let content = session.st().get_content_symbol(scope, name, position);
            if content.symbols.is_empty() {
                return Evaluation::filter_lazy_symbols(session, content);
            }
            let all_annotation_only = content.symbols.iter().all(|&symbol| {
                matches!(symbol, SymbolKey::Variable(variable) if session.st()[variable].annotation_only)
            });
            if all_annotation_only {
                // An annotation without a value (`X: int`) binds nothing at run time: a lazy lookup sees the
                // declaration before it in the same namespace, if any.
                let earliest = content
                    .symbols
                    .iter()
                    .filter_map(|&symbol| match symbol {
                        SymbolKey::Variable(variable) => Some(session.st()[variable].range.start().to_u32()),
                        _ => None,
                    })
                    .min();
                if let Some(start) = earliest
                    && start < position
                {
                    position = start;
                    continue;
                }
            }
            return Evaluation::filter_lazy_symbols(session, content);
        }
    }

    fn lazy_module_symbols(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        use crate::core::symbols::symbol_mgr::ContentSymbols;
        let Some(file) = session.st().get_file(scope) else {
            return ContentSymbols::default();
        };
        let content = Evaluation::lazy_scope_symbols_at(session, SymbolKey::from(file), name, u32::MAX);
        if !content.symbols.is_empty() {
            return content;
        }
        // A module declaration that binds nothing at run time (`X: int`) does not hide the builtins.
        if let Some(&builtins) = session
            .sync_odoo
            .get_symbol("", (&["builtins"], &[]), u32::MAX)
            .first()
        {
            return Evaluation::lazy_scope_symbols_at(session, builtins, name, u32::MAX);
        }
        content
    }

    /// Name lookup in a lazy annotation: the PEP 695 type parameters outer to `scope`, its own namespace (an
    /// ordinary class member shadowing a class type parameter in a starting class body), enclosing class namespaces
    /// and closure locals according to the PEP 563/649/695 mode, then the names of its module at the end of the file
    /// (and builtins).
    fn infer_lazy_annotation_name(
        session: &SessionInfo,
        scope: SymbolKey,
        mode: LazyAnnotationMode,
        skip_start: bool,
        position: u32,
        name: &str,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        use crate::core::symbols::symbol_mgr::ContentSymbols;
        let mut current = Some(scope);
        let mut first = true;
        // An enclosing class namespace is visible only to an annotation scope of a definition written in that class
        // body (a method annotation, a class body annotation or a class's own type parameter bounds). It is not a
        // closure scope: a nested function, a type alias or a class inside a method, or a nested class body, does not
        // see it. The starting scope consumes the allowance when it is an ordinary class body.
        let mut allow_enclosing_class = skip_start;
        while let Some(symbol) = current {
            match symbol {
                SymbolKey::Function(_) | SymbolKey::Class(_) => {
                    let is_starting_class = first && matches!(symbol, SymbolKey::Class(_)) && !skip_start;
                    if is_starting_class {
                        // In a class body, a class member bound by an ordinary statement shadows a type parameter
                        // of the class (`class C[T]: T = str`).
                        let content = Evaluation::lazy_scope_symbols(session, symbol, name);
                        if !content.symbols.is_empty() {
                            return content;
                        }
                        allow_enclosing_class = false;
                    }
                    let type_params = Evaluation::lazy_type_params_named(session, symbol, name, position);
                    if !type_params.is_empty() {
                        return ContentSymbols { symbols: type_params, always_defined: true };
                    }
                    let include_own = if first {
                        !skip_start
                    } else if matches!(symbol, SymbolKey::Class(_)) {
                        allow_enclosing_class && matches!(mode, LazyAnnotationMode::Pep649 | LazyAnnotationMode::AnnotationScope)
                    } else {
                        matches!(mode, LazyAnnotationMode::Pep649 | LazyAnnotationMode::AnnotationScope)
                    };
                    let include_own = include_own && !is_starting_class;
                    if include_own {
                        let content = Evaluation::lazy_scope_symbols(session, symbol, name);
                        if !content.symbols.is_empty() {
                            return content;
                        }
                    }
                    if !first {
                        allow_enclosing_class = false;
                    }
                }
                SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_) => {
                    let type_params = Evaluation::lazy_type_params_named(session, symbol, name, position);
                    if !type_params.is_empty() {
                        return ContentSymbols { symbols: type_params, always_defined: true };
                    }
                    return Evaluation::lazy_module_symbols(session, scope, name);
                }
                _ => {}
            }
            first = false;
            current = session.st().parent(symbol);
        }
        Evaluation::lazy_module_symbols(session, scope, name)
    }

    /// The names bound by a lambda or comprehension nested inside a lazy annotation expression. Its parameters and
    /// local variables take precedence over the outer lazy annotation lookup of the annotation being evaluated.
    fn nested_synthetic_scope_symbols(
        session: &SessionInfo,
        parent: SymbolKey,
        lazy_scope: SymbolKey,
        name: &str,
        position: u32,
    ) -> Option<crate::core::symbols::symbol_mgr::ContentSymbols> {
        let table = session.st();
        let mut current = Some(parent);
        while let Some(symbol) = current {
            if symbol == lazy_scope {
                break;
            }
            if let SymbolKey::Function(function) = symbol {
                if matches!(table[function].name.as_str(), LAMBDA_NAME | COMPREHENSION_NAME) {
                    let content = Evaluation::lazy_scope_symbols_at(session, symbol, name, position);
                    if !content.symbols.is_empty() {
                        return Some(content);
                    }
                }
            } else if matches!(
                symbol,
                SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)
            ) {
                break;
            }
            current = table.parent(symbol);
        }
        None
    }

    /// Eager annotation lookup with the same position all the way up the scope chain. `SymbolTable::infer_name`
    /// resets the position of an outer scope (for a function that may be called later), which would let a class body
    /// or method annotation written before a module class see that later name whereas Python evaluates it now.
    fn infer_eager_annotation_name(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
        position: u32,
        enclosing_annotation_class: Option<SymbolKey>,
    ) -> crate::core::symbols::symbol_mgr::ContentSymbols {
        use crate::core::symbols::symbol_mgr::ContentSymbols;
        let table = session.st();
        let mut current = Some(scope);
        let mut first = true;
        let mut deferred: Vec<SymbolKey> = vec![];
        while let Some(symbol) = current {
            if matches!(symbol, SymbolKey::Class(_)) && !first && Some(symbol) != enclosing_annotation_class {
                // An outer class namespace is not visible to a nested scope; its PEP 695 type parameters are.
                let type_params = Evaluation::lazy_type_params_named(session, symbol, name, position);
                if !type_params.is_empty() {
                    deferred.extend(type_params);
                    return ContentSymbols { symbols: deferred, always_defined: true };
                }
                first = false;
                current = table.parent(symbol);
                continue;
            }
            let content = table.get_content_symbol(symbol, name, position);
            let has_declaration = content.symbols.iter().any(|&sym| {
                !table.is_narrowing_symbol(sym)
                    || matches!(sym, SymbolKey::Variable(v) if table[v].augmented_from.is_some())
            }) || (content.always_defined && !content.symbols.is_empty());
            if has_declaration {
                let always_defined = content.always_defined;
                deferred.extend(content.symbols);
                return ContentSymbols { symbols: deferred, always_defined };
            }
            deferred.extend(content.symbols);
            if matches!(
                symbol,
                SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)
            ) {
                let builtins = session
                    .sync_odoo
                    .get_symbol("", (&["builtins"], &[]), u32::MAX)
                    .first()
                    .copied();
                if let Some(builtins) = builtins {
                    let builtin = table.get_content_symbol(builtins, name, u32::MAX);
                    deferred.extend(builtin.symbols);
                    return ContentSymbols {
                        always_defined: builtin.always_defined,
                        symbols: deferred,
                    };
                }
                return ContentSymbols::default();
            }
            first = false;
            current = table.parent(symbol);
        }
        ContentSymbols::default()
    }

    /// The bindings of `name` local to an enclosing function scope (a later assignment makes the name local to the
    /// whole function). `global`/`nonlocal` redirect the binding: a `global` name is the module's, a `nonlocal` name
    /// is the outer function's. `None` when the name is not a prospective function local.
    fn prospective_function_local_binding_symbols(
        session: &SessionInfo,
        scope: SymbolKey,
        name: &str,
    ) -> Option<Vec<SymbolKey>> {
        let table = session.st();
        let mut current = Some(scope);
        while let Some(symbol) = current {
            match symbol {
                SymbolKey::Function(function) => {
                    let typing_scope = table[function].typing_scope.as_ref();
                    if typing_scope.is_some_and(|typing_scope| typing_scope.globals.contains(name)) {
                        return None;
                    }
                    let is_nonlocal = typing_scope.is_some_and(|typing_scope| typing_scope.nonlocals.contains(name));
                    if !is_nonlocal {
                        let bound: Vec<SymbolKey> = table
                            .iter_symbols(symbol)
                            .find(|(symbol_name, _)| symbol_name.as_str() == name)
                            .map(|(_, sections)| {
                                sections
                                    .values()
                                    .flatten()
                                    .copied()
                                    .filter(|&symbol| match symbol {
                                        SymbolKey::Variable(variable) => {
                                            let variable = &table[variable];
                                            !(variable.narrowing_check_range.is_some()
                                                || variable.narrowing_reset
                                                || variable.noop_narrowing
                                                || variable.is_type_param)
                                        }
                                        _ => true,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !bound.is_empty() {
                            return Some(bound);
                        }
                    }
                }
                SymbolKey::Class(_) => {
                    // A class namespace is not a closure scope, but a method still sees an enclosing function.
                }
                _ => return None,
            }
            current = table.parent(symbol);
        }
        None
    }

    /// Whether the value that `ptr` leads to is what a check leaves of several (`model = None`, then `'x.y'` in a branch, then
    /// `if model:`): the name has it under a condition that is not known.
    fn is_left_by_check(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> bool {
        let mut symbol = ptr.upgrade_weak(session.st());
        for _ in 0..8 {
            let Some(SymbolKey::Variable(variable)) = symbol else { return false };
            let variable = &session.st()[variable];
            if variable.is_exclusion {
                return true;
            }
            let [evaluation] = variable.evaluations.as_slice() else { return false };
            symbol = evaluation.symbol.get_symbol_ptr().upgrade_weak(session.st());
        }
        false
    }

    /// Given an Expr, try to return the represented String. None if it can't be achieved. The last: whether it is that string
    /// only under a condition that is not known (`is_left_by_check`).
    pub fn expr_to_str(session: &mut SessionInfo, ast: &Expr, parent: SymbolKey, max_infer: &TextSize, for_annotation: bool, diagnostics: &mut Vec<Diag>) -> (Option<String>, Vec<Diag>, bool) {
        let from_module;
        if let Some(module) = session.sync_odoo.symbol_table.find_module(parent) {
            from_module = ContextValue::MODULE(module.into());
        } else {
            from_module = ContextValue::BOOLEAN(false);
        }
        let mut context = Context::from_iter([
            (ContextKey::Module, from_module),
            (ContextKey::Range, ContextValue::RANGE(ast.range()))
        ]);
        let value = Evaluation::analyze_ast(session, &ExprOrIdent::Expr(ast), parent, max_infer, &mut context, for_annotation, &mut vec![]);
        if value.evaluations.len() == 1 { //only handle strict evaluations
            let eval = &value.evaluations[0];
            // the default of a parameter: it may be given another one
            if Evaluation::may_be_any(session, eval.symbol.get_symbol_ptr(), 0) {
                return (None, value.diagnostics, false);
            }
            let v = eval.follow_ref_and_get_value(session, None, diagnostics);
            if let Some(v) = v
                && let EvaluationValue::CONSTANT(v) = v
                    && let Expr::StringLiteral(s) = *v {
                        let is_left_by_check = Evaluation::is_left_by_check(session, eval.symbol.get_symbol_ptr());
                        return (Some(s.value.to_string()), value.diagnostics, is_left_by_check);
                    }
        }
        (None, value.diagnostics, false)
    }

    /* Given an Expr, try to return the represented Boolean. None if it can't be achieved */
    pub fn expr_to_bool(session: &mut SessionInfo, ast: &Expr, parent: SymbolKey, max_infer: &TextSize, for_annotation: bool, diagnostics: &mut Vec<Diag>) -> (Option<bool>, Vec<Diag>) {
        let from_module;
        if let Some(module) = session.sync_odoo.symbol_table.find_module(parent) {
            from_module = ContextValue::MODULE(module.into());
        } else {
            from_module = ContextValue::BOOLEAN(false);
        }
        let mut context = Context::from_iter([
            (ContextKey::Module, from_module),
            (ContextKey::Range, ContextValue::RANGE(ast.range()))
        ]);
        let value = Evaluation::analyze_ast(session, &ExprOrIdent::Expr(ast), parent, max_infer, &mut context, for_annotation, &mut vec![]);
        if value.evaluations.len() == 1 { //only handle strict evaluations
            let eval = &value.evaluations[0];
            let v = eval.follow_ref_and_get_value(session, None, diagnostics);
            if let Some(v) = v
                && let EvaluationValue::CONSTANT(v) = v
                    && let Expr::BooleanLiteral(s) = *v {
                        return (Some(s.value), value.diagnostics);
                    }
        }
        (None, value.diagnostics)
    }


    /// `Literal["a", 1, Color.RED, None]`: the types of the values (`str | int | Color | None`).
    fn eval_literal_type(
        session: &mut SessionInfo,
        slice: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        for_annotation: bool,
        diagnostics: &mut Vec<Diag>,
    ) -> Vec<EvaluationSymbolPtr> {
        let elements: Vec<&Expr> = match slice {
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            other => vec![other],
        };
        let builtin = |session: &SessionInfo, name: &str| {
            session
                .sync_odoo
                .get_symbol("", (&["builtins"], &[name]), u32::MAX)
                .last()
                .map(|&class| generics::weak(class, Some(for_annotation)))
        };
        let mut types: Vec<EvaluationSymbolPtr> = vec![];
        for element in elements {
            let found: Vec<EvaluationSymbolPtr> = match element {
                Expr::StringLiteral(_) => builtin(session, "str").into_iter().collect(),
                Expr::BytesLiteral(_) => builtin(session, "bytes").into_iter().collect(),
                Expr::BooleanLiteral(literal) => {
                    let of_literal = |ptr| if literal.value { ptr } else { generics::as_false(ptr) };
                    builtin(session, "bool").map(of_literal).into_iter().collect()
                }
                Expr::NumberLiteral(_) | Expr::UnaryOp(_) => builtin(session, "int").into_iter().collect(),
                Expr::NoneLiteral(_) => vec![EvaluationSymbolPtr::NONE],
                // `Literal[Color.RED]`: the enum class
                Expr::Attribute(attribute) => {
                    let (evals, diags) = Evaluation::eval_from_context(
                        session,
                        &attribute.value,
                        parent,
                        max_infer,
                        for_annotation,
                        required_dependencies,
                        context,
                    );
                    diagnostics.extend(diags);
                    evals
                        .iter()
                        .map(|eval| {
                            let mut ptr = eval.symbol.get_symbol_ptr().clone();
                            if ptr.has_weak() {
                                ptr.get_mut_weak().instance = Some(for_annotation);
                            }
                            ptr
                        })
                        .collect()
                }
                // `Literal[Literal["a"], "b"]`, an alias of a literal type
                other => {
                    let (evals, diags) = Evaluation::eval_from_context(
                        session,
                        other,
                        parent,
                        max_infer,
                        for_annotation,
                        required_dependencies,
                        context,
                    );
                    diagnostics.extend(diags);
                    evals.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect()
                }
            };
            for ptr in found {
                generics::add_type(&mut types, ptr);
            }
        }
        generics::optional_union(session, types)
    }

    /// A string in an annotation is a forward reference (PEP 484, PEP 563): the expression it holds, evaluated late
    /// (`typing.get_type_hints`), so at the end of the scope of the annotation (a class sees its members), else at the
    /// end of its module. A string that does not parse or names nothing is unknown, never the type `str`. Its
    /// diagnostics are dropped.
    pub fn eval_forward_reference(
        session: &mut SessionInfo,
        string: &ruff_python_ast::ExprStringLiteral,
        parent: SymbolKey,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        lazy_scope: Option<SymbolKey>,
        lazy_skip_start: bool,
    ) -> Vec<Evaluation> {
        let lazy = lazy_scope.map(|scope| LazyAnnotation {
            scope,
            skip_start: lazy_skip_start,
            mode: Evaluation::lazy_annotation_mode(session, scope).unwrap_or(LazyAnnotationMode::Pep649),
        });
        Evaluation::eval_forward_reference_with_lazy(session, string, parent, required_dependencies, lazy)
    }

    fn mapped_forward_reference(range: TextRange) -> Option<Expr> {
        FORWARD_REFERENCE_EXPRESSIONS.with(|stack| {
            stack
                .borrow()
                .last()
                .and_then(|expressions| expressions.get(&range))
                .cloned()
        })
    }

    fn eval_forward_reference_with_lazy(
        session: &mut SessionInfo,
        string: &ruff_python_ast::ExprStringLiteral,
        parent: SymbolKey,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        lazy: Option<LazyAnnotation>,
    ) -> Vec<Evaluation> {
        // Prefer the mapped parse (escapes, implicit concatenation and nested string annotations keep their source
        // ranges); the plain parser is only a fallback when the file text is not available.
        let mapped = session.st().get_file(parent).and_then(|file| {
            let path = session.st().file_path(file).to_string();
            let info = session.file_mgr().get_file_info(&path)?;
            let text = session.file_mgr()[info].text_document()?;
            crate::features::ast_utils::parse_annotation_string(string, text.contents())
        });
        let (expr, replacements) = match mapped {
            Some(parsed) => {
                let crate::features::ast_utils::ParsedStringAnnotation { expr, nested, .. } = parsed;
                let mut flat = vec![];
                for child in nested {
                    child.flatten(&mut flat);
                }
                let replacements: HashMap<TextRange, Expr> = flat.into_iter().collect();
                (expr, (!replacements.is_empty()).then_some(replacements))
            }
            None => {
                let Ok(parsed) = ruff_python_parser::parse_expression(string.value.to_str()) else {
                    return vec![];
                };
                let mut expr = parsed.into_expr();
                ruff_python_ast::relocate::relocate_expr(&mut expr, string.range);
                (expr, None)
            }
        };
        if let Some(replacements) = replacements {
            FORWARD_REFERENCE_EXPRESSIONS.with(|stack| stack.borrow_mut().push(replacements));
            let result = Evaluation::eval_parsed_forward_reference(
                session,
                &expr,
                parent,
                required_dependencies,
                lazy,
            );
            FORWARD_REFERENCE_EXPRESSIONS.with(|stack| {
                stack.borrow_mut().pop();
            });
            result
        } else {
            Evaluation::eval_parsed_forward_reference(session, &expr, parent, required_dependencies, lazy)
        }
    }

    fn eval_parsed_forward_reference(
        session: &mut SessionInfo,
        expr: &Expr,
        parent: SymbolKey,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        lazy: Option<LazyAnnotation>,
    ) -> Vec<Evaluation> {
        let is_unbound = |eval: &Evaluation| matches!(eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::UNBOUND(_));
        let mut scopes = vec![parent];
        if let Some(file) = session.st().get_file(parent)
            && SymbolKey::from(file) != parent
        {
            scopes.push(file.into());
        }
        for scope in scopes {
            let (evals, _) = Evaluation::eval_from_ast_with_lazy(
                session,
                expr,
                scope,
                &TextSize::new(u32::MAX),
                true,
                required_dependencies,
                lazy,
                None,
                false,
            );
            if evals.iter().any(|eval| !is_unbound(eval)) {
                return evals.into_iter().filter(|eval| !is_unbound(eval)).collect();
            }
        }
        vec![]
    }

    /// Loads the bases of the classes of `values`, where their members are looked up from `parent`.
    fn ensure_bases_of<'v>(
        session: &mut SessionInfo,
        values: impl IntoIterator<Item = &'v EvaluationSymbolPtr>,
        parent: SymbolKey,
        required_dependencies: &mut [Vec<SourceFileKey>],
    ) {
        let Some(file) = session.st().get_file(parent) else {
            return;
        };
        for value in values {
            if value.has_weak()
                && let Some(SymbolKey::Class(class)) = value.upgrade_weak(session.st())
            {
                ClassSymbol::ensure_bases(session, class, file, required_dependencies);
            }
        }
    }

    /// A subclass of `enum.Enum`: one of its bases, at any depth, is that class. Each base is matched by its tree, so `enum` need not be
    /// built (a class that inherits `Enum` has its file resolved against `enum`, and a class that does not is no enum).
    pub(crate) fn is_enum(session: &SessionInfo, class: ClassKey) -> bool {
        let mut seen: HashSet<ClassKey> = HashSet::default();
        let mut todo: Vec<ClassKey> = vec![class];
        while let Some(current) = todo.pop() {
            for base in session.st()[current].bases.iter().filter_map(|base| base.upgrade(session.st())) {
                if !seen.insert(base) {
                    continue;
                }
                if session.sync_odoo.match_tree_from_any_entry(SymbolKey::Class(base), (&["enum"], &["Enum"])) {
                    return true;
                }
                todo.push(base);
            }
        }
        false
    }

    /// The name of a member of an `Enum` in the body of the class: the value assigned, not a member yet.
    fn is_enum_value(session: &SessionInfo, ptr: &EvaluationSymbolPtr, scope: SymbolKey) -> bool {
        matches!(scope, SymbolKey::Class(_))
            && matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Variable(variable))
                if session.st()[variable].is_enum_member && SymbolKey::from(session.st()[variable].parent()) == scope)
    }

    /// The types of the object subscripted in `sub`, from those of each of its values, and whether a literal is left out
    /// that is one of the values too; if so, whether the types cover what it holds (`generics::covers_literal`).
    fn subscripted_types(
        session: &mut SessionInfo,
        values: Vec<Vec<EvaluationSymbolPtr>>,
        sub: &ruff_python_ast::ExprSubscript,
    ) -> (Vec<EvaluationSymbolPtr>, Option<bool>) {
        if let [types] = values.as_slice() && types.len() < 2 {
            return (values.into_iter().flatten().collect(), None);
        }
        let several = values.len() > 1;
        let is_typed_dict = |session: &SessionInfo, ptr: &EvaluationSymbolPtr| {
            ptr.has_weak()
                && ptr.get_weak().instance == Some(true)
                && ptr.upgrade_weak(session.st()).is_some_and(|symbol| generics::is_typed_dict(session, symbol))
        };
        // An attribute assigned in several places: the type it is declared or given with says more than what a
        // literal holds at first (`self.x: dict[str, X] = {}`, then `self.x = {"a": 1}`).
        let typed: Vec<EvaluationSymbolPtr> = match several && sub.value.is_attribute_expr() {
            true => values
                .iter()
                .flatten()
                .filter(|ptr| generics::type_args(ptr).is_some() && !generics::has_literal_items(ptr))
                .cloned()
                .collect(),
            false => vec![],
        };
        let mut result: Vec<EvaluationSymbolPtr> = vec![];
        let mut left_out = None;
        for types in values {
            // `movie["key"]` where `movie` is annotated with a `TypedDict` and initialized with a dict literal:
            // its declared keys say the type, not the open item types of the initializer.
            let only_typed_dicts = sub.slice.is_string_literal_expr() && types.iter().any(|ptr| is_typed_dict(session, ptr));
            for ptr in types {
                if only_typed_dicts && !is_typed_dict(session, &ptr) {
                    continue;
                }
                if !typed.is_empty() && generics::has_literal_items(&ptr) {
                    let is_covered = typed.iter().any(|declared| generics::covers_literal(session, declared, &ptr));
                    left_out = Some(is_covered && left_out != Some(false));
                    continue;
                }
                // a class among objects has no items of its own (`type[X] | list[int]`)
                if several && ptr.has_weak() && ptr.get_weak().instance == Some(false) {
                    continue;
                }
                match result.iter_mut().find(|known| several && generics::is_same_type(session, known, &ptr)) {
                    Some(known) => generics::open_as(known, &ptr),
                    None => result.push(ptr),
                }
            }
        }
        (result, left_out)
    }

    /// Whether `records[index]` is records again: for a model, an integer or a slice (`records[0]`, `records[1:]`); a
    /// string (`records[field_name]`) reads the value of a field, and an index of unknown type says nothing. For
    /// another class, always (`__getitem__ -> Self`).
    fn is_index_of_records(
        session: &mut SessionInfo,
        base: SymbolKey,
        index: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> bool {
        let SymbolKey::Class(class) = base else { return true };
        if session.st()[class]._model.is_none() {
            return true;
        }
        match index {
            Expr::NumberLiteral(_) | Expr::Slice(_) => true,
            Expr::UnaryOp(unary) => matches!(unary.operand.as_ref(), Expr::NumberLiteral(_)),
            Expr::StringLiteral(_) => false,
            other => {
                let (evals, _) =
                    Evaluation::eval_from_ast(session, other, parent, max_infer, false, required_dependencies);
                let int = session
                    .sync_odoo
                    .get_symbol("", (&["builtins"], &["int"]), u32::MAX)
                    .last()
                    .copied();
                !evals.is_empty()
                    && evals.iter().all(|eval| {
                        let ptr = eval.symbol.get_symbol(session, None, &mut vec![], None);
                        let followed = SymbolTable::follow_ref(&ptr, session, None, false, false, None, None);
                        !followed.is_empty() && followed.iter().all(|value| value.upgrade_weak(session.st()) == int)
                    })
            }
        }
    }

    /// The type arguments of a subscript (`[A, B | C]` -> `[[A], [B, C]]`), as instances.
    fn eval_type_args(
        session: &mut SessionInfo,
        slice: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        diagnostics: &mut Vec<Diag>,
    ) -> generics::TypeArgs {
        let elements: Vec<&Expr> = match slice {
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            other => vec![other],
        };
        elements
            .into_iter()
            .map(|element| {
                let (evals, diags) =
                    Evaluation::eval_from_context(session, element, parent, max_infer, true, required_dependencies, context);
                diagnostics.extend(diags);
                evals
                    .iter()
                    .map(|eval| {
                        let ptr = eval
                            .symbol
                            .get_symbol(session, Some(context), &mut vec![], Some(parent));
                        // `list[Self]` in a class: the class of the object, replaced by the receiver of a call
                        // (PEP 673)
                        if let Some(class) = session.st().get_in_parents(parent, &[SymType::CLASS], true)
                            && Evaluation::names_typing_self(session, eval)
                        {
                            return EvaluationSymbolPtr::SELF(EvaluationSymbolWeak {
                                weak: class.into(),
                                context: Context::default(),
                                instance: Some(true),
                                is_super: false,
                            });
                        }
                        ptr
                    })
                    .collect()
            })
            .collect()
    }

    /// Whether `eval` is `typing.Self` (or `typing_extensions.Self`).
    pub(crate) fn names_typing_self(session: &mut SessionInfo, eval: &Evaluation) -> bool {
        let symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
        // `typing.Self` is the symbol itself, `Self` a name that leads to it
        crate::core::operators::is_self(session, &symbol) || [&["typing"], &["typing_extensions"]].iter().any(|module| {
            !SymbolTable::follow_ref(&symbol, session, None, false, false, Some((*module, &["Self"])), None).is_empty()
        })
    }

    /// `Callable[[A, B], R]`, `Callable[..., R]`, `Callable[P, R]`: an instance of `builtins.function`
    /// with this signature. `Concatenate[...]` as parameters is read as `...`.
    #[allow(clippy::too_many_arguments)]
    fn eval_callable_type(
        session: &mut SessionInfo,
        slice: &Expr,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
        diagnostics: &mut Vec<Diag>,
        for_annotation: bool,
        range: TextRange,
    ) -> Vec<Evaluation> {
        let mut eval_type =
            |session: &mut SessionInfo, expr: &Expr, diagnostics: &mut Vec<Diag>| -> Vec<EvaluationSymbolPtr> {
                let (evals, diags) =
                    Evaluation::eval_from_context(session, expr, parent, max_infer, true, required_dependencies, context);
                diagnostics.extend(diags);
                evals
                    .iter()
                    .map(|eval| {
                        eval.symbol
                            .get_symbol(session, Some(context), &mut vec![], Some(parent))
                    })
                    .collect()
            };
        let (params, returns) = match slice {
            Expr::Tuple(tuple) if tuple.elts.len() == 2 => {
                let params = match &tuple.elts[0] {
                    Expr::List(list) => generics::CallableParams::Positional(
                        list.elts
                            .iter()
                            .map(|elt| eval_type(session, elt, diagnostics))
                            .collect(),
                    ),
                    // `Callable[P, R]`: a ParamSpec.
                    other @ Expr::Name(_) => {
                        let types = eval_type(session, other, diagnostics);
                        match types.iter().find_map(|ptr| {
                            ptr.upgrade_weak(session.st())
                                .filter(|&sym| generics::is_param_spec(session, sym))
                        }) {
                            Some(var) => {
                                generics::CallableParams::ParamSpec(generics::resolve_imports(session, var).into())
                            }
                            None => generics::CallableParams::Any,
                        }
                    }
                    // `Callable[Concatenate[X, P], R]`: fixed leading parameters and a ParamSpec.
                    Expr::Subscript(subscript)
                        if match subscript.value.as_ref() {
                            Expr::Name(name) => name.id.as_str() == "Concatenate",
                            Expr::Attribute(attribute) => attribute.attr.id.as_str() == "Concatenate",
                            _ => false,
                        } =>
                    {
                        let elements: Vec<&Expr> = match subscript.slice.as_ref() {
                            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
                            other => vec![other],
                        };
                        let last = elements.last().copied();
                        let var = last.and_then(|last| {
                            let types = eval_type(session, last, diagnostics);
                            types.iter().find_map(|ptr| {
                                ptr.upgrade_weak(session.st())
                                    .filter(|&sym| generics::is_param_spec(session, sym))
                            })
                        });
                        match var {
                            Some(var) => {
                                let prefix = elements[..elements.len().saturating_sub(1)]
                                    .iter()
                                    .map(|elt| eval_type(session, elt, diagnostics))
                                    .collect();
                                generics::CallableParams::Concatenate(prefix, generics::resolve_imports(session, var).into())
                            }
                            None => generics::CallableParams::Any,
                        }
                    }
                    _ => generics::CallableParams::Any,
                };
                (params, eval_type(session, &tuple.elts[1], diagnostics))
            }
            _ => (generics::CallableParams::Any, vec![]),
        };
        let signature = generics::CallableSignature { params, returns };
        let Some(ptr) = generics::callable_type(session, signature, Some(for_annotation)) else {
            return vec![];
        };
        let mut eval = Evaluation::eval_from_ptr(&ptr);
        eval.range = Some(range);
        vec![eval]
    }

    fn eval_special_form(
        session: &mut SessionInfo,
        form: generics::SpecialForm,
        args: generics::TypeArgs,
        for_annotation: bool,
        range: TextRange,
    ) -> Vec<Evaluation> {
        use generics::SpecialForm;
        let ptrs: Vec<EvaluationSymbolPtr> = match form {
            // `Optional["Item"]`: unknown, not `None`.
            SpecialForm::Optional | SpecialForm::Union if args.iter().any(|alternatives| alternatives.is_empty()) => {
                vec![]
            }
            SpecialForm::Optional => args
                .into_iter()
                .next()
                .unwrap_or_default()
                .into_iter()
                .chain([EvaluationSymbolPtr::NONE])
                .collect(),
            SpecialForm::Union => generics::optional_union(session, args.into_iter().flatten().collect()),
            SpecialForm::Unwrap => args.into_iter().next().unwrap_or_default(),
            SpecialForm::Unpack => args
                .into_iter()
                .next()
                .unwrap_or_default()
                .into_iter()
                .map(generics::unpacked)
                .collect(),
            SpecialForm::Type => args
                .into_iter()
                .next()
                .unwrap_or_default()
                .into_iter()
                .map(|mut ptr| {
                    if ptr.has_weak() {
                        ptr.get_mut_weak().instance = Some(false);
                    }
                    ptr
                })
                .collect(),
            SpecialForm::Alias(module, name) => {
                let Some(&class) = session.sync_odoo.get_symbol("", (&[module], &[name]), u32::MAX).last() else {
                    return vec![];
                };
                let ptr = generics::weak(class, Some(for_annotation));
                // `Tuple[()]`
                vec![if args.is_empty() && name == "tuple" {
                    generics::as_empty(ptr)
                } else {
                    generics::with_type_args(ptr, args)
                }]
            }
            SpecialForm::Generic
            | SpecialForm::Protocol
            | SpecialForm::Opaque
            | SpecialForm::Callable
            | SpecialForm::Literal => vec![],
        };
        ptrs.iter()
            .map(|ptr| {
                let mut eval = match ptr {
                    EvaluationSymbolPtr::NONE => Evaluation::new_none(),
                    _ => Evaluation::eval_from_ptr(ptr),
                };
                eval.range = Some(range);
                eval
            })
            .collect()
    }

    /// The types of the arguments of a call: positional ones, and keyword ones by name.
    fn call_argument_types(
        session: &mut SessionInfo,
        arguments: &ruff_python_ast::Arguments,
        evaluated: &[Vec<Evaluation>],
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> (generics::TypeArgs, Vec<(String, Vec<EvaluationSymbolPtr>)>) {
        let positional = Evaluation::positional_argument_types(
            session,
            arguments,
            evaluated,
            parent,
            max_infer,
            context,
            required_dependencies,
        );
        let keywords = arguments
            .keywords
            .iter()
            .enumerate()
            .filter_map(|(index, keyword)| {
                let name = keyword.arg.as_ref()?.id.to_string();
                let value = &keyword.value;
                let types = Evaluation::argument_types(
                    session,
                    value,
                    evaluated.get(arguments.args.len() + index),
                    parent,
                    max_infer,
                    context,
                    required_dependencies,
                );
                Some((name, types))
            })
            .collect();
        (positional, keywords)
    }

    /// The types of the positional arguments of a call. A starred one keeps its position without types,
    /// or is expanded when it is a tuple of known length (`tuple[A, B]`).
    fn positional_argument_types(
        session: &mut SessionInfo,
        arguments: &ruff_python_ast::Arguments,
        evaluated: &[Vec<Evaluation>],
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> generics::TypeArgs {
        let mut positional = vec![];
        for (index, arg) in arguments.args.iter().enumerate() {
            if let Expr::Starred(starred) = arg {
                let types = Evaluation::argument_types(
                    session,
                    &starred.value,
                    None,
                    parent,
                    max_infer,
                    context,
                    required_dependencies,
                );
                if let Some(expanded) = Evaluation::fixed_tuple_element_types(session, &types) {
                    positional.extend(expanded);
                } else {
                    positional.push(vec![]);
                }
            } else {
                positional.push(Evaluation::argument_types(
                    session,
                    arg,
                    evaluated.get(index),
                    parent,
                    max_infer,
                    context,
                    required_dependencies,
                ));
            }
        }
        positional
    }

    /// The element types of a fixed-length `tuple[A, B]` (`None` for another type or `tuple[A, ...]`).
    fn fixed_tuple_element_types(session: &mut SessionInfo, types: &[EvaluationSymbolPtr]) -> Option<generics::TypeArgs> {
        let [tuple] = types else { return None };
        let class = tuple.upgrade_weak(session.st())?;
        let args = generics::tuple_type_args(session, class, generics::type_args(tuple))?;
        if args.is_empty() || (args.len() == 2 && generics::is_ellipsis(session, &args[1])) {
            return None;
        }
        Some(args)
    }

    /// `evaluated`: the evaluations of the argument when the caller already made them.
    fn argument_types(
        session: &mut SessionInfo,
        argument: &Expr,
        evaluated: Option<&Vec<Evaluation>>,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> Vec<EvaluationSymbolPtr> {
        let own;
        let evals = match evaluated {
            Some(evals) => evals,
            None => {
                own = Evaluation::eval_from_ast(session, argument, parent, max_infer, false, required_dependencies).0;
                &own
            }
        };
        let mut types = vec![];
        for eval in evals.iter() {
            let ptr = eval
                .symbol
                .get_symbol(session, Some(context), &mut vec![], Some(parent));
            types.extend(SymbolTable::follow_ref(&ptr, session, None, false, false, None, None));
        }
        types
    }

    /// The type arguments of an instance of generic class `class` built by `call`, bound from
    /// the parameters of its `__init__` or `__new__`. `None` when the class is not generic or
    /// nothing is bound.
    fn infer_constructor_type_args(
        session: &mut SessionInfo,
        class: SymbolKey,
        call: &ruff_python_ast::ExprCall,
        evaluated: &[Vec<Evaluation>],
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> Option<generics::TypeArgs> {
        let SymbolKey::Class(c) = class else { return None };
        let params = session.st()[c]
            .generics
            .as_ref()
            .map(|g| g.params.clone())
            .filter(|p| !p.is_empty())?;
        if call.arguments.args.is_empty() && call.arguments.keywords.is_empty() {
            return None;
        }
        let (positional, keywords) = Evaluation::call_argument_types(
            session,
            &call.arguments,
            evaluated,
            parent,
            max_infer,
            context,
            required_dependencies,
        );
        let mut bindings: generics::Bindings = vec![];
        for constructor in ["__init__", "__new__"] {
            let (members, _) =
                SymbolTable::get_member_symbol(session, class, constructor, None, true, false, false, false, false);
            let Some(&SymbolKey::Function(member)) = members.first() else {
                continue;
            };
            // Only the type variables of `class` are read below (`object.__init__` binds none of them).
            if generics::owner_class(session, member.into()).is_none() {
                continue;
            }
            for overload in generics::select_call_overloads(session, member, &call.arguments, true) {
                let inferred = generics::infer_call_bindings(session, overload, &positional, &keywords, true);
                // `def __new__(cls, a: Iterable[_T1], b: Iterable[_T2]) -> zip[tuple[_T1, _T2]]`: the
                // type arguments are those of the annotated result, with the type variables of
                // the method bound.
                if constructor == "__new__" {
                    SyncOdoo::ensure_generic_func_evaluations(session, overload);
                    let annotated = session.st()[overload]
                        .evaluations
                        .iter()
                        .map(|eval| eval.symbol.get_symbol_ptr().clone())
                        .find(|ptr| {
                            ptr.upgrade_weak(session.st()) == Some(class) && generics::type_args(ptr).is_some()
                        });
                    if let Some(annotated) = annotated {
                        let args: generics::TypeArgs = generics::type_args(&annotated)
                            .unwrap()
                            .iter()
                            .map(|alternatives| generics::substitute_all(session, alternatives, &inferred))
                            .collect();
                        if args.len() == params.len()
                            && args
                                .iter()
                                .all(|a| !a.is_empty() && a.iter().all(|t| !generics::has_type_vars(session, t)))
                        {
                            return Some(args);
                        }
                    }
                }
                for (var, values) in inferred {
                    match bindings.iter_mut().find(|(v, _)| *v == var) {
                        Some((_, existing)) => {
                            existing.extend(values.into_iter().filter(|v| !existing.contains(v)).collect::<Vec<_>>())
                        }
                        None => bindings.push((var, values)),
                    }
                }
            }
        }
        let args: generics::TypeArgs = params
            .iter()
            .map(|param| {
                bindings
                    .iter()
                    .find(|(v, _)| v == param)
                    .map(|(_, values)| values.clone())
                    .unwrap_or_default()
            })
            .collect();
        if !args.iter().any(|alternatives| !alternatives.is_empty()) {
            return None;
        }
        // `tuple(items)` holds any number of items: `tuple[Item, ...]`, not the one item of `tuple[Item]`
        if let [items] = args.as_slice()
            && session.sync_odoo.match_tree_from_any_entry(class, (&["builtins"], &["tuple"]))
        {
            return Some(vec![items.clone(), vec![generics::weak(session.sync_odoo.get_ts_ellipsis(), Some(true))]]);
        }
        Some(args)
    }

    /// The class named `name` in the first of `modules` that has it (`typing.NamedTuple`, `typing._TypedDict`).
    fn special_class(session: &mut SessionInfo, modules: &[&'static str], name: &str) -> Option<SymbolKey> {
        for &module in modules {
            if let Some(class) = session
                .sync_odoo
                .get_symbol("", (&[module], &[name]), u32::MAX)
                .into_iter()
                .find(|symbol| matches!(symbol, SymbolKey::Class(_)))
            {
                return Some(class);
            }
        }
        None
    }

    /// Whether a call is the functional form of `NamedTuple(...)`, `TypedDict(...)` or `namedtuple(...)`.
    fn special_class_call_kind(session: &mut SessionInfo, base_evals: &[Evaluation]) -> Option<SpecialClassKind> {
        if base_evals.is_empty() {
            return None;
        }
        let mut kind = None;
        for eval in base_evals {
            let ptr = eval.symbol.get_symbol_ptr();
            let current = if generics::imported_symbol_module(
                session,
                ptr,
                "NamedTuple",
                &["typing", "typing_extensions"],
            )
            .is_some()
            {
                SpecialClassKind::NamedTuple
            } else if generics::imported_symbol_module(
                session,
                ptr,
                "TypedDict",
                &["typing", "typing_extensions"],
            )
            .is_some()
            {
                SpecialClassKind::TypedDict
            } else if generics::imported_symbol_module(session, ptr, "namedtuple", &["collections"]).is_some() {
                SpecialClassKind::FunctionalNamedTuple
            } else {
                return None;
            };
            if kind.is_some_and(|previous| previous != current) {
                return None;
            }
            kind = Some(current);
        }
        kind
    }

    /// `call` is `NamedTuple("Name", fields)`, `TypedDict("Name", {...})` or `namedtuple("Name", "x y")`: a class
    /// with those fields (a `NamedTuple` is also a tuple with its fields as type arguments).
    fn synthesize_special_class(
        session: &mut SessionInfo,
        kind: SpecialClassKind,
        call: &ruff_python_ast::ExprCall,
        parent: SymbolKey,
        required_dependencies: &mut [Vec<SourceFileKey>],
        diagnostics: &mut Vec<Diag>,
    ) -> Option<Vec<Evaluation>> {
        let string_value = |expr: &Expr| match expr {
            Expr::StringLiteral(string) => Some(string.value.to_str().to_string()),
            _ => None,
        };
        let typename = string_value(call.arguments.args.first()?)?;
        struct Field<'a> {
            name: String,
            range: TextRange,
            annotation: Option<&'a Expr>,
        }
        let mut fields: Vec<Field> = vec![];
        match kind {
            SpecialClassKind::TypedDict => {
                let Expr::Dict(dict) = call.arguments.args.get(1)? else { return None };
                for item in dict.iter() {
                    let key = item.key.as_ref()?;
                    let name = string_value(key)?;
                    fields.push(Field { name, range: key.range(), annotation: Some(&item.value) });
                }
            }
            SpecialClassKind::NamedTuple => {
                let items: &[Expr] = match call.arguments.args.get(1)? {
                    Expr::List(list) => list.elts.as_ref(),
                    Expr::Tuple(tuple) => tuple.elts.as_ref(),
                    _ => return None,
                };
                for item in items {
                    let pair: &[Expr] = match item {
                        Expr::Tuple(tuple) => tuple.elts.as_ref(),
                        Expr::List(list) => list.elts.as_ref(),
                        _ => return None,
                    };
                    if pair.len() != 2 {
                        return None;
                    }
                    let name = match &pair[0] {
                        Expr::StringLiteral(string) => string.value.to_str().to_string(),
                        Expr::Name(name) => name.id.to_string(),
                        _ => return None,
                    };
                    fields.push(Field { name, range: pair[0].range(), annotation: Some(&pair[1]) });
                }
            }
            SpecialClassKind::FunctionalNamedTuple => {
                let names: Vec<(String, TextRange)> = match call.arguments.args.get(1)? {
                    Expr::StringLiteral(string) => string
                        .value
                        .to_str()
                        .split(|character: char| character == ',' || character.is_whitespace())
                        .filter(|name| !name.is_empty())
                        .map(|name| (name.to_string(), string.range()))
                        .collect(),
                    Expr::List(list) => list
                        .elts
                        .iter()
                        .map(|elt| {
                            let name = string_value(elt)?;
                            Some((name, elt.range()))
                        })
                        .collect::<Option<Vec<_>>>()?,
                    Expr::Tuple(tuple) => tuple
                        .elts
                        .iter()
                        .map(|elt| {
                            let name = string_value(elt)?;
                            Some((name, elt.range()))
                        })
                        .collect::<Option<Vec<_>>>()?,
                    _ => return None,
                };
                fields = names
                    .into_iter()
                    .map(|(name, range)| Field { name, range, annotation: None })
                    .collect();
            }
        }
        if fields.is_empty() {
            return None;
        }
        // how many of the last fields have a default, `None` when that is not known (`defaults=(None,) * 2`)
        let mut namedtuple_defaults = Some(0);
        if kind == SpecialClassKind::FunctionalNamedTuple {
            for keyword in call.arguments.keywords.iter() {
                match keyword.arg.as_ref().map(|name| name.id.as_str()) {
                    Some("defaults") => {
                        let elements = match &keyword.value {
                            Expr::List(list) => &list.elts,
                            Expr::Tuple(tuple) => &tuple.elts,
                            _ => {
                                namedtuple_defaults = None;
                                continue;
                            }
                        };
                        namedtuple_defaults = (!elements.iter().any(Expr::is_starred_expr)).then_some(elements.len());
                    }
                    // `rename=True` renames the fields that are no identifiers
                    Some("module") => {}
                    _ => {
                        namedtuple_defaults = None;
                        break;
                    }
                }
            }
        }
        let class = match session.st().get_positioned_symbol(parent, &SymbolTable::unnamed_class_entry(&typename), &call.range()) {
            Some(SymbolKey::Class(class)) => class,
            Some(_) => return None,
            None => session.st_mut().add_new_unnamed_class(parent, &typename, call.range(), call.range().start()),
        };
        if session
            .st()
            .get_positioned_symbol(SymbolKey::Class(class), &fields[0].name, &fields[0].range)
            .is_none()
        {
            let base = match kind {
                SpecialClassKind::TypedDict => Evaluation::special_class(
                    session,
                    &["typing", "typing_extensions"],
                    "_TypedDict",
                ),
                SpecialClassKind::NamedTuple | SpecialClassKind::FunctionalNamedTuple => Evaluation::special_class(
                    session,
                    &["typing", "typing_extensions"],
                    "NamedTuple",
                ),
            }
            .map(|symbol| symbol.unwrap_class_key());
            if let Some(base) = base {
                if let Some(file) = session.st().get_file(SymbolKey::Class(base)) {
                    if session.st().build_status(file.into(), BuildSteps::ARCH_EVAL) != BuildStatus::DONE {
                        BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
                    }
                    if let Some(index) = required_dependencies.len().checked_sub(1)
                        && !required_dependencies[index].contains(&file)
                    {
                        required_dependencies[index].push(file);
                    }
                }
                session.st_mut()[class].bases.push(base.into());
            }
            session.st_mut()[class].is_typed_dict = kind == SpecialClassKind::TypedDict;
            let mut field_args: generics::TypeArgs = vec![];
            let mut has_unknown_field = false;
            for field in fields.iter() {
                let variable = session.st_mut().add_new_variable(class, &field.name, field.range);
                if let Some(annotation) = field.annotation {
                    let mut deps = vec![vec![]; required_dependencies.len()];
                    let (evaluations, field_diagnostics) = Evaluation::eval_annotation(
                        session,
                        annotation,
                        SymbolKey::Class(class),
                        &field.range.start(),
                        &mut deps,
                    );
                    diagnostics.extend(field_diagnostics);
                    for (index, level) in deps.into_iter().enumerate() {
                        if let Some(target) = required_dependencies.get_mut(index) {
                            target.extend(level);
                        }
                    }
                    if evaluations.is_empty() {
                        has_unknown_field = true;
                    }
                    session.st_mut()[variable].evaluations = evaluations;
                } else {
                    has_unknown_field = true;
                }
                let field_type = session.st()[variable]
                    .evaluations
                    .iter()
                    .map(|eval| eval.symbol.get_symbol_ptr().clone())
                    .collect();
                let field_type = generics::annotated_union(session, field_type);
                field_args.push(field_type);
            }
            if kind != SpecialClassKind::TypedDict && !has_unknown_field {
                let tuple = session.sync_odoo.get_ts_tuple();
                session.st_mut()[class].generics = Some(Box::new(generics::ClassGenerics {
                    params: vec![],
                    base_args: vec![(tuple, field_args)],
                }));
            }
            if kind != SpecialClassKind::TypedDict {
                let first_default = fields.len().saturating_sub(namedtuple_defaults.unwrap_or(0));
                session.st_mut()[class].constructor = Some(Box::new(ClassConstructor {
                    kind: ConstructorKind::NamedTuple,
                    fields: fields
                        .iter()
                        .enumerate()
                        .map(|(index, field)| ConstructorField::positional(&field.name, index >= first_default))
                        .collect(),
                    unsure: namedtuple_defaults.is_none(),
                    ..Default::default()
                }));
            }
        }
        let mut eval = Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(class), Some(false));
        eval.range = Some(call.range());
        Some(vec![eval])
    }

    /// The declared types of the field `key` of a `TypedDict` class.
    fn typed_dict_field_evaluations(
        session: &mut SessionInfo,
        class: ClassKey,
        key: &str,
        parent: SymbolKey,
    ) -> Option<Vec<Evaluation>> {
        let module = session.st().find_module(parent);
        let (members, _) = SymbolTable::get_member_symbol(
            session,
            SymbolKey::Class(class),
            key,
            module,
            false,
            false,
            false,
            false,
            false,
        );
        let variable = members.into_iter().find_map(|member| match member {
            SymbolKey::Variable(variable) => Some(variable),
            _ => None,
        })?;
        Some(session.st()[variable].evaluations.clone())
    }

    /// `typed_dict.get("key")`: the type of the field and `None`, or that of the given default, instead of the value
    /// type of the mapping. Nothing when the type of the default is not known. The item of a dict that is in a literal
    /// (`movies[0].get("title")`) is of an open union, as the other items of it.
    fn typed_dict_get_results(
        session: &mut SessionInfo,
        base_eval_ptrs: &[EvaluationSymbolPtr],
        call: &ruff_python_ast::ExprCall,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> Option<Vec<Evaluation>> {
        let is_get = |ptr: &EvaluationSymbolPtr| {
            matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Function(function)) if session.st()[function].name == "get")
        };
        if !base_eval_ptrs.first().is_some_and(is_get) {
            return None;
        }
        // that of the `TypedDict`: an imported one is found after the dict written for it
        let is_typed = |ptr: &&EvaluationSymbolPtr| {
            let receiver = ptr.has_weak().then(|| ptr.get_weak().context.get(ContextKey::BaseAttr)).flatten();
            matches!(receiver, Some(ContextValue::SYMBOL(receiver))
                if receiver.upgrade(session.st()).is_some_and(|class| generics::is_typed_dict(session, class)))
        };
        let (typed, written): (Vec<&EvaluationSymbolPtr>, Vec<&EvaluationSymbolPtr>) = base_eval_ptrs.iter().partition(is_typed);
        let [typed] = typed.as_slice() else { return None };
        let EvaluationSymbolPtr::WEAK(weak) = typed else { return None };
        let mut is_open = generics::is_open_union_alternative(typed);
        // the same method of the dict written for it (`movie: Movie = {"title": "x"}`)
        for ptr in written.iter() {
            let values = match ptr.has_weak().then(|| ptr.get_weak().context.get(ContextKey::ReceiverTypeArgs)).flatten() {
                Some(ContextValue::TypeArgs(args)) if args.iter().flatten().any(generics::is_literal_item) => args.last()?,
                _ => return None,
            };
            // Values of one type say what the item is without the declared type: open as any item of a literal. Of
            // several only the declared type tells which one it is, as for an index (`movie["title"]`); what it holds is open.
            is_open |= values.iter().filter(|value| !matches!(value, EvaluationSymbolPtr::NONE)).count() < 2;
        }
        let is_known = !generics::is_beside_unknown(typed);
        let Some(ContextValue::SYMBOL(receiver)) = weak.context.get(ContextKey::BaseAttr) else { return None };
        let receiver = receiver.upgrade(session.st())?;
        let SymbolKey::Class(class) = receiver else { return None };
        if weak.context.get(ContextKey::IsAttrOfInstance).map(|value| value.as_bool()) != Some(true)
        {
            return None;
        }
        let argument = |index: usize, name: &str| {
            call.arguments.args.get(index).or_else(|| {
                call.arguments
                    .keywords
                    .iter()
                    .find(|keyword| keyword.arg.as_ref().is_some_and(|arg| arg.id == name))
                    .map(|keyword| &keyword.value)
            })
        };
        let Some(Expr::StringLiteral(key)) = argument(0, "key") else { return None };
        let mut results = Evaluation::typed_dict_field_evaluations(session, class, key.value.to_str(), parent)?;
        for item in results.iter_mut().map(|eval| eval.symbol.get_mut_symbol_ptr()) {
            if is_open {
                generics::open_held(item, is_known);
            } else if !written.is_empty() {
                generics::open_items(item, is_known);
            }
        }
        let Some(default) = argument(1, "default") else {
            results.push(Evaluation::new_none());
            return Some(results);
        };
        let defaults =
            Evaluation::argument_types(session, default, None, parent, max_infer, context, required_dependencies);
        let known = |default: &EvaluationSymbolPtr| {
            !SymbolTable::follow_ref(default, session, None, false, false, None, None)
                .iter()
                .any(|followed| matches!(followed.upgrade_weak(session.st()), Some(SymbolKey::Variable(_))) || matches!(followed, EvaluationSymbolPtr::ANY))
        };
        if defaults.is_empty() || results.is_empty() || !defaults.iter().all(known) {
            return Some(vec![]);
        }
        let mut types: Vec<EvaluationSymbolPtr> =
            results.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
        for default in defaults {
            if !types.contains(&default) {
                types.push(default);
            }
        }
        Some(generics::annotated_union(session, types).iter().map(Evaluation::eval_from_ptr).collect())
    }

    /// Checks the arguments of a class call against its constructor, see `constructors`.
    fn validate_constructor_call(
        session: &mut SessionInfo,
        class: ClassKey,
        expression: &ExprCall,
        module: Option<ModuleKey>,
        parent: SymbolKey,
    ) -> Vec<Diag> {
        match constructors::parameters(session, class) {
            None => vec![],
            Some(ClassParameters::Fields(fields)) => constructors::check_fields(session, &fields, false, expression),
            Some(ClassParameters::Keywords) => constructors::check_fields(session, &[], true, expression),
            Some(ClassParameters::Function(init)) => Evaluation::validate_call_arguments(
                session,
                init,
                init,
                expression,
                Wk::from(SymbolKey::Class(class)),
                module,
                Some(true),
                true,
                Some(parent),
                &mut false,
                true,
            ),
        }
    }

    /// Whether `class` is `odoo.tests.form.Form` (17.0–20.0): its instances expose the fields of the record it edits
    /// through `__getattr__`, for hover and completion only.
    pub(crate) fn is_form_class(session: &SessionInfo, class: ClassKey) -> bool {
        session.sync_odoo.match_tree_from_any_entry(
            SymbolKey::Class(class),
            (&["odoo", "tests", "form"], &["Form"]),
        )
    }

    /// The model class of an `odoo.tests.Form` instance, when it was constructed from a record of a known model.
    pub(crate) fn form_model_of(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> Option<ClassKey> {
        if !ptr.has_weak() {
            return None;
        }
        let ContextValue::SYMBOL(model) = ptr.get_weak().context.get(ContextKey::FormModel)? else {
            return None;
        };
        match model.upgrade(session.st())? {
            SymbolKey::Class(class) => Some(class),
            _ => None,
        }
    }

    /// The model class of the first argument of a `Form(...)` call when it is a record of one known model.
    fn form_model_from_call(
        session: &mut SessionInfo,
        call: &ExprCall,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &Context,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> Option<ClassKey> {
        let arg = call
            .arguments
            .args
            .first()
            .or_else(|| {
                call.arguments
                    .keywords
                    .iter()
                    .find(|keyword| keyword.arg.as_ref().is_some_and(|name| name.id == "record"))
                    .map(|keyword| &keyword.value)
            })?;
        let (arg_evals, _) = Evaluation::eval_from_context(
            session,
            arg,
            parent,
            max_infer,
            false,
            required_dependencies,
            context,
        );
        let mut found: Option<ClassKey> = None;
        for eval in arg_evals.iter() {
            let ptr = eval.symbol.get_symbol(session, Some(context), &mut vec![], Some(parent));
            for followed in SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None) {
                if followed.has_weak()
                    && followed.get_weak().instance == Some(true)
                    && let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st())
                    && session.st()[class]._model.is_some()
                {
                    match found {
                        None => found = Some(class),
                        Some(previous) if previous != class => return None,
                        Some(_) => {}
                    }
                }
            }
        }
        found
    }

    /// The proxy class of an x2many field of an `odoo.tests.Form` (`O2MProxy`/`M2MProxy`), in the module of `Form`.
    fn form_proxy_class(session: &mut SessionInfo, form_class: ClassKey, name: &str) -> Option<ClassKey> {
        let file = session.st().get_file(SymbolKey::Class(form_class))?;
        let symbols = session.st().get_sub_symbol(file.into(), name, u32::MAX).symbols;
        symbols.into_iter().find_map(|symbol| match symbol {
            SymbolKey::Class(class) => Some(class),
            _ => None,
        })
    }

    /// What a field of the model of a `Form` gives on the form: the type a record field has, a record for a
    /// `Many2one`, a proxy for an x2many.
    fn form_field_results(
        session: &mut SessionInfo,
        form_class: ClassKey,
        model: ClassKey,
        name: &str,
        module: Option<ModuleKey>,
    ) -> Vec<EvaluationSymbolPtr> {
        let (fields, _) = SymbolTable::get_member_symbol(
            session,
            SymbolKey::Class(model),
            name,
            module,
            false,
            true,
            false,
            true,
            false,
        );
        let mut results = vec![];
        for field in fields {
            if SymbolTable::is_specific_field(session, field, &["One2many"])
                && let Some(proxy) = Evaluation::form_proxy_class(session, form_class, "O2MProxy")
            {
                results.push(generics::weak(SymbolKey::Class(proxy), Some(true)));
                continue;
            }
            if SymbolTable::is_specific_field(session, field, &["Many2many"])
                && let Some(proxy) = Evaluation::form_proxy_class(session, form_class, "M2MProxy")
            {
                results.push(generics::weak(SymbolKey::Class(proxy), Some(true)));
                continue;
            }
            // A record-style field access: the field descriptor gives its value type (`str`, a `Many2one` record).
            let mut ptr = generics::weak(field, None);
            if let EvaluationSymbolPtr::WEAK(weak) = &mut ptr {
                weak.context.insert(ContextKey::BaseAttr, ContextValue::SYMBOL(Wk::from(SymbolKey::Class(model))));
                weak.context.insert(ContextKey::BaseIsSelf, ContextValue::BOOLEAN(false));
                weak.context.insert(ContextKey::IsAttrOfInstance, ContextValue::BOOLEAN(true));
            }
            results.push(ptr);
        }
        results
    }

    /// The first custom metaclass of `class` (its own or one of its bases).
    fn metaclass_of(session: &SessionInfo, class: ClassKey) -> Option<ClassKey> {
        let mut seen: HashSet<ClassKey> = HashSet::default();
        let mut stack = vec![class];
        while let Some(current) = stack.pop() {
            if !seen.insert(current) {
                continue;
            }
            if let Some(metaclass) = session.st()[current].metaclass
                && let Some(SymbolKey::Class(meta)) = metaclass.upgrade(session.st())
            {
                return Some(meta);
            }
            stack.extend(session.st()[current].bases.iter().filter_map(|base| base.upgrade(session.st())));
        }
        None
    }

    /// The result of calling a class through a custom metaclass `__call__` (`Meta.__call__ -> Probe`).
    fn metaclass_call_results(
        session: &mut SessionInfo,
        class: ClassKey,
        metaclass: ClassKey,
    ) -> Vec<EvaluationSymbolPtr> {
        let (members, _) = SymbolTable::get_member_symbol(
            session,
            SymbolKey::Class(metaclass),
            "__call__",
            None,
            true,
            false,
            true,
            false,
            false,
        );
        let Some(&SymbolKey::Function(call)) = members.first() else { return vec![] };
        let meta_object = generics::weak(SymbolKey::Class(metaclass), Some(false));
        let results = decorators::method_results(session, &meta_object, SymbolKey::Class(metaclass), call, &[]);
        results
            .into_iter()
            .map(|result| match result {
                EvaluationSymbolPtr::SELF(_) => generics::weak(SymbolKey::Class(class), Some(false)),
                other => other,
            })
            .filter(|result| decorators::is_informative(session, result))
            .map(Evaluation::mark_dynamic)
            .collect()
    }

    fn mark_dynamic(mut ptr: EvaluationSymbolPtr) -> EvaluationSymbolPtr {
        if ptr.has_weak() {
            ptr.get_mut_weak().context.insert(ContextKey::Dynamic, ContextValue::BOOLEAN(true));
        }
        ptr
    }

    /// What an unknown attribute of a class with `__getattr__` (or of its metaclass, on the class object) gives,
    /// for hover and completion only — never used while validating a file, so it cannot add diagnostics.
    fn dynamic_getattr_results(
        session: &mut SessionInfo,
        receiver: &EvaluationSymbolPtr,
        class: ClassKey,
    ) -> Vec<EvaluationSymbolPtr> {
        if !receiver.has_weak() {
            return vec![];
        }
        if receiver.get_weak().instance == Some(true) {
            let (members, _) = SymbolTable::get_member_symbol(
                session,
                SymbolKey::Class(class),
                "__getattr__",
                None,
                false,
                false,
                true,
                false,
                false,
            );
            let Some(&SymbolKey::Function(method)) = members.first() else { return vec![] };
            let results = decorators::method_results(session, receiver, SymbolKey::Class(class), method, &[]);
            return results
                .into_iter()
                .map(|result| match result {
                    EvaluationSymbolPtr::SELF(_) => receiver.clone(),
                    other => other,
                })
                .filter(|result| decorators::is_informative(session, result))
                .map(Evaluation::mark_dynamic)
                .collect();
        }
        if receiver.get_weak().instance == Some(false)
            && let Some(metaclass) = Evaluation::metaclass_of(session, class)
        {
            let (members, _) = SymbolTable::get_member_symbol(
                session,
                SymbolKey::Class(metaclass),
                "__getattr__",
                None,
                false,
                false,
                true,
                false,
                false,
            );
            let Some(&SymbolKey::Function(method)) = members.first() else { return vec![] };
            let meta_object = generics::weak(SymbolKey::Class(metaclass), Some(false));
            let results = decorators::method_results(session, &meta_object, SymbolKey::Class(metaclass), method, &[]);
            return results
                .into_iter()
                .map(|result| match result {
                    EvaluationSymbolPtr::SELF(_) => generics::weak(SymbolKey::Class(class), Some(false)),
                    other => other,
                })
                .filter(|result| decorators::is_informative(session, result))
                .map(Evaluation::mark_dynamic)
                .collect();
        }
        vec![]
    }

    /// Whether a returned type is only the receiver (`Self`, `list[Self]`, with no other type variable):
    /// a method of an external generic class still gives the object it is called on, without bindings.
    fn returns_only_receiver(session: &mut SessionInfo, function: FunctionKey) -> bool {
        fn contains_self(ptr: &EvaluationSymbolPtr) -> bool {
            matches!(ptr, EvaluationSymbolPtr::SELF(_))
                || generics::type_args(ptr).is_some_and(|args| args.iter().flatten().any(contains_self))
        }
        SyncOdoo::ensure_generic_func_evaluations(session, function);
        let evaluations = session.st()[function].evaluations.clone();
        !evaluations.is_empty()
            && evaluations.iter().all(|eval| {
                let ptr = eval.symbol.get_symbol_ptr();
                contains_self(ptr) && !generics::has_type_vars(session, ptr)
            })
    }

    /// The type variables of a method bound by its receiver: `def copy(self: M) -> M` on an object of a subclass
    /// (`M` is the object), `def parse_obj(cls: type[M]) -> M` on the class (`M` is an instance of it).
    fn bind_receiver_type_vars(
        session: &mut SessionInfo,
        function: FunctionKey,
        context: &Context,
        bindings: &mut generics::Bindings,
    ) {
        if !generics::binds_first_param(session, function, context) {
            return;
        }
        let Some(ContextValue::SYMBOL(receiver)) = context.get(ContextKey::BaseAttr) else { return };
        let Some(receiver @ SymbolKey::Class(_)) = receiver.upgrade(session.st()) else { return };
        // The annotation itself: the first parameter's value is the class around (`self`/`cls`), not its type.
        let Some(annotation) = session.st()[function]
            .args
            .iter()
            .find(|arg| matches!(arg.arg_type, crate::core::symbols::function_symbol::ArgumentType::POS_ONLY | crate::core::symbols::function_symbol::ArgumentType::ARG))
            .and_then(|arg| arg.annotation.clone())
        else {
            return;
        };
        let position = session.st()[function].body_range.start();
        let mut deps = vec![vec![], vec![]];
        let (types, _) = Evaluation::eval_annotation_of_function(
            session,
            &annotation,
            function,
            function,
            &position,
            &mut deps,
        );
        for param in types.iter().map(|eval| eval.symbol.get_symbol_ptr()) {
            let Some(var) = generics::type_var_of(session, param) else { continue };
            if bindings.iter().any(|(bound, _)| *bound == var) {
                continue;
            }
            let mut receiver_object = generics::weak(receiver, Some(true));
            if let Some(ContextValue::TypeArgs(args)) = context.get(ContextKey::ReceiverTypeArgs) {
                receiver_object = generics::with_type_args(receiver_object, args.clone());
            }
            bindings.push((var, vec![receiver_object]));
        }
    }

    /// Whether `expr` can only be a type: `None` or a subscript like `list[int]`.
    fn is_type_expr(expr: &Expr) -> bool {
        matches!(expr, Expr::NoneLiteral(_) | Expr::Subscript(_))
    }

    /// Whether `expr` may name a type (`int`, `api.NewId`, `int | Box`): it is a union of types when its operands
    /// are all classes (`IdType = int | NewId`), else an operation on objects (`a | b`).
    fn may_name_type(expr: &Expr) -> bool {
        match expr {
            Expr::Name(_) | Expr::Attribute(_) => true,
            Expr::BinOp(operation) => {
                operation.op == ruff_python_ast::Operator::BitOr
                    && Evaluation::may_name_type(&operation.left)
                    && Evaluation::may_name_type(&operation.right)
            }
            _ => Evaluation::is_type_expr(expr),
        }
    }

    /// `__getitem__` overloads matching the key: those taking a `slice` for `x[a:b]`, the others otherwise.
    fn select_getitem_overloads(session: &SessionInfo, candidates: Vec<SymbolKey>, is_slice: bool) -> Vec<SymbolKey> {
        let candidates: Vec<SymbolKey> = candidates
            .into_iter()
            .flat_map(|candidate| match candidate {
                SymbolKey::Function(f) if FunctionSymbol::is_func_overloaded(session.st(), f) => {
                    generics::overload_chain(session, f)
                        .into_iter()
                        .map(SymbolKey::from)
                        .collect()
                }
                other => vec![other],
            })
            .collect();
        if candidates.len() < 2 {
            return candidates;
        }
        let takes_slice = |sym: &SymbolKey| {
            let SymbolKey::Function(f) = sym else { return false };
            session.st()[*f].args.iter().skip(1).take(1).any(|arg| {
                arg.annotation
                    .as_deref()
                    .is_some_and(|annotation| matches!(annotation, Expr::Name(n) if n.id.as_str() == "slice"))
            })
        };
        let (slice, other): (Vec<SymbolKey>, Vec<SymbolKey>) = candidates.iter().copied().partition(takes_slice);
        match (is_slice, slice.is_empty(), other.is_empty()) {
            (true, false, _) => slice,
            (false, _, false) => other,
            _ => candidates,
        }
    }

    /**
    analyze_ast will extract all known information about an ast:
    result.0: the direct evaluation
    result.3: the context after the evaluation. Can't be None
    result.4: the diagnostics that code is generating.
    Example:
        --------
        context
        --------
        A| class Char():
        B|     def __get__(self, instance, owner=None):
        C|         return ""
        D| MyChar = Char
        E| class Test():
        G|     a = MyChar()
        H| test = Test()
        --------
        result of analyze_ast("test.a") (with adapted parameters)
        --------
        symbol/evaluation: a (at G)
        context: {}
        diagnostics: vec![]
     */
    pub fn analyze_ast(session: &mut SessionInfo, ast: &ExprOrIdent, parent: SymbolKey, max_infer: &TextSize, context: &mut Context, for_annotation: bool, required_dependencies: &mut Vec<Vec<SourceFileKey>>) -> AnalyzeAstResult {
        // an expression nested too deep (`"a" + "b" + ...`, thousands of times) is unknown
        thread_local! {
            static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        }
        if DEPTH.get() >= crate::constants::MAX_EVALUATION_DEPTH {
            return AnalyzeAstResult::from_only_diagnostics(vec![]);
        }
        DEPTH.set(DEPTH.get() + 1);
        let result = Evaluation::analyze_nested_ast(
            session,
            ast,
            parent,
            max_infer,
            context,
            for_annotation,
            required_dependencies,
        );
        DEPTH.set(DEPTH.get() - 1);
        result
    }

    /// A runtime binding of `name` through a `global`/`nonlocal` assignment targeting `scope`: the module/file for
    /// `global`, the enclosing function of the `nonlocal` for `nonlocal`.
    fn has_runtime_global_or_nonlocal_declaration(session: &SessionInfo, scope: SymbolKey, name: &str) -> bool {
        let table = session.st();
        table
            .get_file(scope)
            .is_some_and(|file| table.has_runtime_declared_name(file, scope, name))
    }

    /// Whether `name` has a declaration at run time in the scope of `parent`, one of its outer scopes, or builtins.
    fn has_runtime_declaration(session: &SessionInfo, parent: SymbolKey, name: &str) -> bool {
        let table = session.st();
        let is_runtime = |symbol: SymbolKey| match symbol {
            SymbolKey::Variable(v) => {
                let variable = &table[v];
                let synthetic = variable.narrowing_check_range.is_some()
                    || variable.narrowing_reset
                    || variable.noop_narrowing
                    || variable.is_type_param;
                !synthetic && !variable.type_checking_only && !variable.annotation_only
            }
            SymbolKey::Class(c) => !table[c].type_checking_only,
            SymbolKey::Function(f) => !table[f].type_checking_only,
            _ => false,
        };
        let is_declaration = |symbol: SymbolKey| match symbol {
            SymbolKey::Variable(v) => {
                let variable = &table[v];
                let synthetic = variable.narrowing_check_range.is_some()
                    || variable.narrowing_reset
                    || variable.noop_narrowing
                    || variable.is_type_param;
                !synthetic && !variable.annotation_only
            }
            SymbolKey::Class(_) | SymbolKey::Function(_) => true,
            _ => false,
        };
        // Python looks names up in enclosing functions and modules, but not in the body of an enclosing class (a
        // method's bare `Item` is not `C.Item`). The class body itself, where the lookup starts, still sees its own
        // names. Lookup stops at the scope of the file: a package's or another module's `__init__.py` is not an
        // outer scope of a module.
        let mut scope = Some(parent);
        let mut first = true;
        while let Some(current) = scope {
            if !first && matches!(current, SymbolKey::Class(_)) {
                scope = table.parent(current);
                continue;
            }
            let declarations: Vec<SymbolKey> = if table.try_as_symbol_mgr(current).is_some() {
                table
                    .iter_symbols(current)
                    .find(|(symbol_name, _)| symbol_name.as_str() == name)
                    .map(|(_, sections)| {
                        sections
                            .values()
                            .flatten()
                            .copied()
                            .filter(|&symbol| is_declaration(symbol))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                vec![]
            };
            if declarations.iter().any(|&symbol| is_runtime(symbol)) {
                return true;
            }
            // A `global`/`nonlocal` assignment targeting this scope writes a runtime binding (`setup` makes
            // `NonlocalItem`); in an enclosing scope it fulfills the name, while a local TYPE_CHECKING-only
            // declaration in the same function is still a local shadow handled below.
            if Evaluation::has_runtime_global_or_nonlocal_declaration(session, current, name) {
                return true;
            }
            if !declarations.is_empty() && matches!(current, SymbolKey::Function(_)) {
                // A type-checking declaration in a function is a local binding (the compiler reserves the slot):
                // it shadows outer scopes and builtins instead of falling back to them.
                return false;
            }
            // In a class/module/package body a TYPE_CHECKING-only declaration binds nothing at run time: keep
            // walking to the enclosing scopes and builtins.
            if matches!(current, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
                break;
            }
            first = false;
            scope = table.parent(current);
        }
        if let Some(&builtins) = session.sync_odoo.get_symbol("", (&["builtins"], &[]), u32::MAX).first()
            && table
                .get_content_symbol(builtins, name, u32::MAX)
                .symbols
                .iter()
                .copied()
                .any(is_runtime)
        {
            return true;
        }
        false
    }

    /// Whether a scope around `parent` declares `name` only under `if TYPE_CHECKING:` (ignoring annotation-only
    /// declarations, which do not bind at run time and may hide the declaration in the symbol lookup).
    fn has_type_checking_only_declaration(session: &SessionInfo, parent: SymbolKey, name: &str) -> bool {
        let table = session.st();
        let is_type_checking_only = |symbol: SymbolKey| match symbol {
            SymbolKey::Variable(v) => !table[v].annotation_only && table[v].type_checking_only,
            SymbolKey::Class(c) => table[c].type_checking_only,
            SymbolKey::Function(f) => table[f].type_checking_only,
            _ => false,
        };
        let is_declaration = |symbol: SymbolKey| match symbol {
            SymbolKey::Variable(v) => {
                let variable = &table[v];
                let synthetic = variable.narrowing_check_range.is_some()
                    || variable.narrowing_reset
                    || variable.noop_narrowing
                    || variable.is_type_param;
                !synthetic && !variable.annotation_only
            }
            SymbolKey::Class(_) | SymbolKey::Function(_) => true,
            _ => false,
        };
        let mut scope = Some(parent);
        let mut first = true;
        while let Some(current) = scope {
            if !first && matches!(current, SymbolKey::Class(_)) {
                scope = table.parent(current);
                continue;
            }
            let declarations: Vec<SymbolKey> = if table.try_as_symbol_mgr(current).is_some() {
                table
                    .iter_symbols(current)
                    .find(|(symbol_name, _)| symbol_name.as_str() == name)
                    .map(|(_, sections)| {
                        sections
                            .values()
                            .flatten()
                            .copied()
                            .filter(|&symbol| is_declaration(symbol))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                vec![]
            };
            if declarations.iter().any(|&symbol| is_type_checking_only(symbol)) {
                return true;
            }
            if !declarations.is_empty() {
                return false;
            }
            if matches!(current, SymbolKey::File(_) | SymbolKey::Module(_) | SymbolKey::PythonPackage(_)) {
                break;
            }
            first = false;
            scope = table.parent(current);
        }
        false
    }

    /// OLS01012: `name_expr` uses at run time a name declared only under `if TYPE_CHECKING:`.
    fn check_type_checking_only_name(
        session: &mut SessionInfo,
        parent: SymbolKey,
        name_expr: &ruff_python_ast::ExprName,
        name: &str,
        inferred_symbols: &[SymbolKey],
        diagnostics: &mut Vec<Diag>,
    ) {
        let Some(file) = session.st().get_file(parent) else { return };
        // Fast path: almost every name has a declaration that is neither TYPE_CHECKING-only nor an annotation-only
        // variable (nor a narrowing of one), so skip the range scans and the declared-symbols set for them.
        {
            let table = session.st();
            let may_be_type_checking_only = inferred_symbols.iter().all(|&symbol| match symbol {
                SymbolKey::Variable(v) => {
                    let variable = &table[v];
                    variable.type_checking_only || variable.annotation_only || variable.narrowing_check_range.is_some()
                }
                SymbolKey::Class(c) => table[c].type_checking_only,
                SymbolKey::Function(f) => table[f].type_checking_only,
                _ => false,
            });
            if !may_be_type_checking_only {
                return;
            }
        }
        let range = name_expr.range;
        if session.st().contains_annotation_range(file, range)
            || session.st().contains_type_checking_range(file, range)
            || session.st().contains_lazy_type_range(file, range)
        {
            return;
        }
        let declared: Vec<SymbolKey> = {
            let table = session.st();
            table
                .declared_symbols(inferred_symbols)
                .into_iter()
                .filter(|&symbol| !matches!(symbol, SymbolKey::Variable(v) if table[v].annotation_only))
                .collect()
        };
        let declared_only_type_checking = declared.iter().all(|&symbol| session.st().is_type_checking_only(symbol));
        if !declared_only_type_checking && !declared.is_empty() {
            return;
        }
        if Evaluation::has_runtime_declaration(session, parent, name) {
            return;
        }
        if declared.is_empty() && !Evaluation::has_type_checking_only_declaration(session, parent, name) {
            return;
        }
        if let Some(diag) = create_diag(session, DiagnosticCode::OLS01012, &[name], range) {
            diagnostics.push(diag);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn analyze_nested_ast(
        session: &mut SessionInfo,
        ast: &ExprOrIdent,
        parent: SymbolKey,
        max_infer: &TextSize,
        context: &mut Context,
        for_annotation: bool,
        required_dependencies: &mut Vec<Vec<SourceFileKey>>,
    ) -> AnalyzeAstResult {
        let mut evals = vec![];
        let mut diagnostics = vec![];
        let module = session.st().find_module(parent);
        let mut found_one_reference = false;

        let mut parent_file_or_func = session.st().parent_file_or_function(parent).unwrap();
        // a comprehension is validated with the scope it is in
        while let SymbolKey::Function(f) = parent_file_or_func
            && session.st()[f].name == COMPREHENSION_NAME
            && let Some(outer) = session
                .st()
                .parent(parent_file_or_func)
                .and_then(|outer| session.st().parent_file_or_function(outer))
        {
            parent_file_or_func = outer;
        }
        // in validation, or in the ARCH/ARCH_EVAL of a function, for what is evaluated in its file (its decorators).
        // Not its body: it is evaluated again by the function validation, that would report the same diagnostics.
        let is_in_validation = !session.sync_odoo.evaluates_unchecked && match parent_file_or_func.typ() {
            SymType::FILE | SymType::PACKAGE(_) | SymType::FUNCTION => {
                session.st().build_status(parent_file_or_func.unwrap_buildable_key(), BuildSteps::VALIDATION) == BuildStatus::IN_PROGRESS
                || session.sync_odoo.functions_in_build.last().is_some_and(|&function| {
                    session.st().get_file(function.into()).is_some_and(|file| parent_file_or_func == SymbolKey::from(file))
                })
            },
            _ => {false}
        };
        // OLS01012 is reported only by the validation walker, never by the incidental evaluation of decorators and
        // defaults while a function is built (that would duplicate the validation diagnostic).
        let is_ols01012_validation = is_in_validation
            && matches!(parent_file_or_func.typ(), SymType::FILE | SymType::PACKAGE(_) | SymType::FUNCTION)
            && session.st().build_status(parent_file_or_func.unwrap_buildable_key(), BuildSteps::VALIDATION) == BuildStatus::IN_PROGRESS
            && !session.sync_odoo.functions_in_build.last().is_some_and(|&function| {
                session.st().get_file(function.into()).is_some_and(|file| {
                    parent_file_or_func == SymbolKey::from(file) || parent_file_or_func == SymbolKey::Function(function)
                })
            });

        let lazy_annotation = Evaluation::lazy_annotation_from_context(session, context);
        let odoo = &mut session.sync_odoo;

        match ast {
            ExprOrIdent::Expr(Expr::StringLiteral(expr)) if for_annotation => {
                // `x: "Item"`: a forward reference, not the type `str`. A nested string of a mapped annotation
                // expression is replaced by its own mapped expression (its string parts may be escaped or split).
                if let Some(mapped) = Evaluation::mapped_forward_reference(expr.range) {
                    let (mapped_evals, mapped_diags) = Evaluation::eval_from_context(
                        session,
                        &mapped,
                        parent,
                        max_infer,
                        true,
                        required_dependencies,
                        context,
                    );
                    diagnostics.extend(mapped_diags);
                    evals.extend(mapped_evals);
                } else {
                    evals.extend(Evaluation::eval_forward_reference_with_lazy(
                        session,
                        expr,
                        parent,
                        required_dependencies,
                        lazy_annotation,
                    ));
                }
            }
            ExprOrIdent::Expr(Expr::StringLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            },
            ExprOrIdent::Expr(Expr::BytesLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            },
            ExprOrIdent::Expr(Expr::NumberLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            },
            ExprOrIdent::Expr(Expr::BooleanLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            },
            ExprOrIdent::Expr(Expr::NoneLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            },
            ExprOrIdent::Expr(Expr::EllipsisLiteral(expr)) => {
                evals.push(Evaluation::new_constant(odoo, ast.expr().clone(), expr.range));
            }
            ExprOrIdent::Expr(Expr::List(expr)) => {
                let in_place = context.contains_key(&ContextKey::LiteralInPlace);
                let mut all_values = true;
                let mut values: Vec<ruff_python_ast::Expr> = Vec::new();
                // the elements, for the type of the items (`list[int]`). Out of the validation, those that follow
                // the one that leaves the type unknown are not evaluated
                let every_item = is_in_validation || session.sync_odoo.evaluation_search.is_some();
                let mut types = Some(vec![]);
                for e in expr.elts.iter() {
                    if every_item || types.is_some() {
                        let (item, diags) = Evaluation::eval_from_context(session, e, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                        if types.as_mut().is_some_and(|types| !Evaluation::add_item_types(session, &item, parent, types)) {
                            types = None;
                        }
                    }
                    if all_values && e.is_literal_expr() {
                        values.push(e.clone());
                    } else {
                        values = Vec::new();
                        all_values = false;
                    }
                }
                let types = types.and_then(|types| Evaluation::merged_item_types(session, types));
                let args = Evaluation::literal_type_args(types.map(|types| vec![types]), in_place);
                evals.push(Evaluation::new_list(session.sync_odoo, Some(values), expr.range).with_type_args(args).with_pair_keys(&expr.elts));
            },
            ExprOrIdent::Expr(Expr::Tuple(expr)) => {
                let mut all_values = true;
                let mut values: Vec<ruff_python_ast::Expr> = Vec::new();
                // the elements, for the type of each (`tuple[str, int]`); as for a list, out of the validation
                // those that follow one of unknown type are not evaluated. `(*a, b)`: the number of elements is
                // not known
                let every_item = is_in_validation || session.sync_odoo.evaluation_search.is_some();
                let starred = expr.elts.iter().any(Expr::is_starred_expr);
                let mut args: Option<generics::TypeArgs> = (!starred && !expr.elts.is_empty()).then(Vec::new);
                for e in expr.elts.iter() {
                    if every_item || args.is_some() {
                        let (item, diags) = Evaluation::eval_from_context(session, e, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                        if args.is_some() {
                            match Evaluation::item_types(session, std::slice::from_ref(&item), parent) {
                                Some(types) => args.as_mut().unwrap().push(types),
                                None => args = None,
                            }
                        }
                    }
                    if all_values && e.is_literal_expr() {
                        values.push(e.clone());
                    } else {
                        values = Vec::new();
                        all_values = false;
                    }
                }
                let mut tuple = Evaluation::new_tuple(session.sync_odoo, Some(values), expr.range).with_type_args(args).with_pair_keys(&expr.elts);
                if expr.elts.is_empty() {
                    tuple.symbol.sym = generics::as_empty(tuple.symbol.sym);
                }
                evals.push(tuple);
            },
            ExprOrIdent::Expr(Expr::Set(expr)) => {
                let every_item = is_in_validation || session.sync_odoo.evaluation_search.is_some();
                let mut types = Some(vec![]);
                for set_item in expr.elts.iter() {
                    if !every_item && types.is_none() {
                        break;
                    }
                    let (item, diags) = Evaluation::eval_from_context(session, set_item, parent, max_infer, false, required_dependencies, context);
                    if is_in_validation {
                        diagnostics.extend(diags);
                    }
                    if types.as_mut().is_some_and(|types| !Evaluation::add_item_types(session, &item, parent, types)) {
                        types = None;
                    }
                }
                let types = types.and_then(|types| Evaluation::merged_item_types(session, types));
                let args = Evaluation::literal_type_args(types.map(|types| vec![types]), false);
                evals.push(Evaluation::new_set(session.sync_odoo, expr.range).with_type_args(args));
            },
            ExprOrIdent::Expr(Expr::Dict(expr)) => {
                let in_place = context.contains_key(&ContextKey::LiteralInPlace);
                let mut all_values = true;
                let mut values: Vec<(ruff_python_ast::Expr, ruff_python_ast::Expr)> = Vec::new();
                // the keys and the values, for their types (`dict[str, int]`); those of a `**other` mapping too, nothing
                // when they are not known. As for a list, out of the validation the items that follow one that
                // leaves the types unknown are not evaluated
                let every_item = is_in_validation || session.sync_odoo.evaluation_search.is_some();
                let mut types = Some((vec![], vec![]));
                for dict_item in expr.iter() {
                    let dict_value = &dict_item.value;
                    if let Some(key) = dict_item.key.as_ref() {
                        if all_values && key.is_literal_expr() && dict_value.is_literal_expr() {
                            values.push((key.clone(), dict_value.clone()));
                        } else {
                            all_values = false;
                        }
                    } else {
                        all_values = false;
                    }
                    if !every_item && types.is_none() {
                        continue;
                    }
                    let (value_evals, diags) = Evaluation::eval_from_context(session, dict_value, parent, max_infer, false, required_dependencies, context);
                    if is_in_validation {
                        diagnostics.extend(diags);
                    }
                    // `value_added`: out of the validation, the key of a value of unknown type is not evaluated
                    let (key_evals, value_evals, value_added) = match dict_item.key.as_ref() {
                        Some(key) => {
                            let value_added = !every_item;
                            if value_added
                                && let Some((_, value_types)) = types.as_mut()
                                && !Evaluation::add_item_types(session, &value_evals, parent, value_types)
                            {
                                types = None;
                                continue;
                            }
                            let (key_evals, diags) = Evaluation::eval_from_context(session, key, parent, max_infer, false, required_dependencies, context);
                            if is_in_validation {
                                diagnostics.extend(diags);
                            }
                            (key_evals, value_evals, value_added)
                        },
                        None => match Evaluation::mapping_items(session, &value_evals, parent) {
                            Some((keys, values)) => (keys, values, false),
                            None => {
                                types = None;
                                continue;
                            }
                        },
                    };
                    if let Some((key_types, value_types)) = types.as_mut()
                        && !((value_added || Evaluation::add_item_types(session, &value_evals, parent, value_types))
                            && Evaluation::add_item_types(session, &key_evals, parent, key_types))
                    {
                        types = None;
                    }
                }
                let args = types.and_then(|(key_types, value_types)| {
                    let keys = Evaluation::merged_item_types(session, key_types)?;
                    let values = Evaluation::merged_item_types(session, value_types)?;
                    Some(vec![keys, values])
                });
                let args = Evaluation::literal_type_args(args, in_place);
                evals.push(Evaluation::new_dict(session.sync_odoo, Some(values), expr.range).with_type_args(args));
            },
            ExprOrIdent::Expr(Expr::Call(expr)) => {
                // Check argument expressions for references and diagnostics
                // The evaluations are kept for `argument_types`: evaluating an argument again would double the
                // work per level of nested calls.
                let mut argument_evals: Vec<Vec<Evaluation>> = vec![];
                if is_in_validation || odoo.evaluation_search.is_some() {
                    for param in expr.arguments.args.iter().chain(expr.arguments.keywords.iter().map(|k| &k.value)) {
                        let (param_evals, diags) = Evaluation::eval_from_context(session, param, parent, max_infer, false, required_dependencies, context);
                        diagnostics.extend(diags);
                        argument_evals.push(param_evals);
                    }
                }
                let (base_evals, diags) = Evaluation::eval_from_context(session, &expr.func, parent, max_infer, false, required_dependencies, context);
                if is_in_validation {
                    diagnostics.extend(diags);
                    diagnostics.extend(python_validator::check_use(
                        session, &base_evals, &expr.func, "__call__", "a call", expr.range(), parent, context));
                    diagnostics.extend(python_validator::check_callee(session, expr, &base_evals, parent, context));
                }
                // `typing.cast(T, v)` / `typing_extensions.cast(T, v)`: the value `v` has the type written for `T`,
                // a name or a string annotation. The generic stub call would give `Any`.
                // Only take the cast shortcut when every possible callee is a typing.cast alias: a mixed alias
                // (`fn = cast if flag else other`) keeps the normal call results and diagnostics.
                let mut cast_function = None;
                let mut all_cast = !base_evals.is_empty();
                let classify_cast_symbols = |session: &mut SessionInfo, symbols: &[SymbolKey]| -> Option<Option<FunctionKey>> {
                    let mut function = None;
                    for &symbol in symbols {
                        let target = generics::cast_target(session, symbol)?;
                        if let SymbolKey::Function(f) = target {
                            function.get_or_insert(f);
                        }
                    }
                    Some(function)
                };
                if all_cast {
                    let mut base_symbols: Vec<SymbolKey> = Vec::with_capacity(base_evals.len());
                    for base_eval in base_evals.iter() {
                        let Some(base_sym) = base_eval.symbol.get_symbol_ptr().upgrade_weak(session.st()) else {
                            all_cast = false;
                            break;
                        };
                        base_symbols.push(base_sym);
                    }
                    if all_cast {
                        match classify_cast_symbols(session, &base_symbols) {
                            Some(function) => cast_function = function,
                            None => all_cast = false,
                        }
                    }
                    if all_cast
                        && let Expr::Name(func_name) = expr.func.as_ref()
                        && let Some(local_symbols) = Evaluation::prospective_function_local_binding_symbols(
                            session,
                            parent,
                            func_name.id.as_str(),
                        )
                    {
                        // A later assignment makes a name local to the whole function: even a call written before it
                        // must not resolve the module's `typing.cast`.
                        cast_function = None;
                        all_cast = !local_symbols.is_empty();
                        if all_cast {
                            match classify_cast_symbols(session, &local_symbols) {
                                Some(function) => cast_function = function,
                                None => all_cast = false,
                            }
                        }
                    }
                }
                if all_cast {
                    if is_in_validation
                        && let Some(cast_function) = cast_function
                    {
                        let mut mismatched = false;
                        diagnostics.extend(Evaluation::validate_call_arguments(
                            session,
                            cast_function,
                            cast_function,
                            expr,
                            Wk::null(),
                            module,
                            None,
                            false,
                            Some(parent),
                            &mut mismatched,
                            true,
                        ));
                    }
                    let positional = match scan_first_runtime_positional(&expr.arguments.args[..]) {
                        PositionalScan::Found(annotation) => Some(annotation),
                        PositionalScan::Exhausted | PositionalScan::Unknown => None,
                    };
                    let annotation = positional.or_else(|| {
                        expr.arguments
                            .keywords
                            .iter()
                            .find(|keyword| keyword.arg.as_ref().is_some_and(|name| name.id == "typ"))
                            .map(|keyword| &keyword.value)
                    });
                    if let Some(annotation) = annotation {
                        // The type argument of a runtime `cast(...)` is evaluated at run time.
                        let runtime_use = !for_annotation;
                        let previous_runtime = context.get(ContextKey::RuntimeTypeArgs).cloned();
                        if runtime_use {
                            context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
                        }
                        let (cast_evals, _) = Evaluation::eval_from_context(
                            session,
                            annotation,
                            parent,
                            max_infer,
                            true,
                            required_dependencies,
                            context,
                        );
                        if runtime_use {
                            Evaluation::restore_runtime_type_args(context, previous_runtime);
                        }
                        let enclosing_class = session.st().get_in_parents(parent, &[SymType::CLASS], true);
                        for mut eval in cast_evals {
                            if let Some(class) = enclosing_class
                                && Evaluation::names_typing_self(session, &eval)
                            {
                                eval = Evaluation::new_self(class, Some(true));
                            }
                            eval.range = Some(expr.range());
                            evals.push(eval);
                        }
                        return AnalyzeAstResult {
                            evaluations: evals,
                            diagnostics,
                        };
                    }
                    // No statically known type argument (`cast()`, `cast(*args)`, `cast(**kwargs)`): the normal
                    // stub call gives what it can (`Any`).
                }
                if base_evals.is_empty() {
                    return AnalyzeAstResult::from_only_diagnostics(diagnostics);
                }
                if let Some(kind) = Evaluation::special_class_call_kind(session, &base_evals)
                    && let Some(results) = Evaluation::synthesize_special_class(
                        session,
                        kind,
                        expr,
                        parent,
                        required_dependencies,
                        &mut diagnostics,
                    )
                {
                    evals.extend(results);
                    return AnalyzeAstResult { evaluations: evals, diagnostics };
                }
                let base_eval_ptrs: Vec<EvaluationSymbolPtr> = base_evals.iter().flat_map(|base_eval| {
                    let base_sym_weak_eval_base = base_eval.symbol.get_symbol(session, Some(context), &mut diagnostics, None);
                    SymbolTable::follow_ref(&base_sym_weak_eval_base, session, Some(context), true, false, None, None)
                }).map(|ptr| match ptr {
                    EvaluationSymbolPtr::SELF(weak) => EvaluationSymbolPtr::WEAK(weak),
                    other => other,
                }).collect();
                if let Some(results) = Evaluation::typed_dict_get_results(session, &base_eval_ptrs, expr, parent, max_infer, context, required_dependencies) {
                    for mut eval in results {
                        eval.range = Some(expr.range());
                        evals.push(eval);
                    }
                    return AnalyzeAstResult { evaluations: evals, diagnostics };
                }
                // `ItemId = NewType("ItemId", Item)`: the type is the base type, a subtype of it.
                if !base_eval_ptrs.is_empty()
                    && base_eval_ptrs
                        .iter()
                        .all(|ptr| ptr.upgrade_weak(session.st()).is_some_and(|symbol| generics::is_new_type_class(session, symbol)))
                {
                    let type_arg = expr.arguments.args.get(1).or_else(|| {
                        expr.arguments
                            .keywords
                            .iter()
                            .find(|keyword| keyword.arg.as_ref().is_some_and(|name| name.id == "tp"))
                            .map(|keyword| &keyword.value)
                    });
                    if let Some(type_arg) = type_arg {
                        let (type_evals, _) = Evaluation::eval_from_context(
                            session,
                            type_arg,
                            parent,
                            max_infer,
                            true,
                            required_dependencies,
                            context,
                        );
                        if !type_evals.is_empty() {
                            for mut eval in type_evals {
                                eval.range = Some(expr.range());
                                evals.push(eval);
                            }
                            return AnalyzeAstResult { evaluations: evals, diagnostics };
                        }
                    }
                }
                // `type(x)`: the class of the value `x`, as a class object (`type(self)()` constructs an instance).
                if !base_eval_ptrs.is_empty()
                    && base_eval_ptrs.iter().all(|ptr| ptr.upgrade_weak(session.st()).is_some_and(|symbol| session.sync_odoo.match_tree_from_any_entry(symbol, (&["builtins"], &["type"]))))
                    && expr.arguments.keywords.is_empty()
                    && expr.arguments.args.len() == 1
                {
                    let (arg_evals, arg_diags) = Evaluation::eval_from_context(session, &expr.arguments.args[0], parent, max_infer, false, required_dependencies, context);
                    if is_in_validation {
                        diagnostics.extend(arg_diags);
                    }
                    let mut classes = vec![];
                    for arg_eval in arg_evals.iter() {
                        let ptr = arg_eval.symbol.get_symbol(session, Some(context), &mut diagnostics, None);
                        for followed in SymbolTable::follow_ref(&ptr, session, Some(context), true, false, None, None) {
                            // the type of a class is its metaclass
                            if let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st())
                                && followed.get_weak().instance == Some(true)
                            {
                                classes.push(class);
                            }
                        }
                    }
                    classes.sort();
                    classes.dedup();
                    if !classes.is_empty() {
                        for class in classes {
                            let mut eval = Evaluation::eval_from_symbol(session.st(), class, Some(false));
                            eval.range = Some(expr.range());
                            evals.push(eval);
                        }
                        return AnalyzeAstResult { evaluations: evals, diagnostics };
                    }
                }
                // `functools.update_wrapper(w, f)` and `functools.wraps(f)(w)` give back the wrapper `w` itself
                if let Some(wrapper) = expr.arguments.args.first()
                    && !base_eval_ptrs.is_empty()
                    && base_eval_ptrs
                        .iter()
                        .all(|ptr| crate::core::decorators::returns_wrapper(session, ptr))
                {
                    let (wrapper_evals, diags) =
                        Evaluation::eval_from_context(session, wrapper, parent, max_infer, false, required_dependencies, context);
                    if is_in_validation {
                        diagnostics.extend(diags);
                    }
                    evals.extend(wrapper_evals);
                    return AnalyzeAstResult {
                        evaluations: evals,
                        diagnostics,
                    };
                }

                let shadowed_candidates = Evaluation::shadowed_base_methods(session, &base_eval_ptrs);
                let unfit_candidates = Evaluation::unfit_function_candidates(session, &base_eval_ptrs, expr, &shadowed_candidates);
                let overridden_candidates = Evaluation::overridden_model_methods(session, &base_eval_ptrs);
                let mut call_argument_diagnostics = Vec::new();
                let mut constructor_diagnostics: Vec<Vec<Diag>> = Vec::new();
                // the classes a method is called on, when they are several types of a union, and what each says of the
                // values of the arguments (a field that is missing on one model may be on the one of the value)
                let union_receivers = Evaluation::union_receivers(&base_eval_ptrs);
                let mut value_diagnostics: Vec<(Wk<SymbolKey>, Vec<Diag>)> = Vec::new();
                let is_of_several = Evaluation::is_of_several_types(session, &base_eval_ptrs);
                let is_open_union = base_eval_ptrs.iter().any(generics::is_open_union_alternative);
                let is_sure_union = !is_open_union && generics::are_sure(&base_eval_ptrs);
                // the value may be of a type that is not known: nothing is said of the arguments
                let is_beside_unknown = base_eval_ptrs.iter().any(generics::is_beside_unknown);
                for (candidate_index, base_eval_ptr) in base_eval_ptrs.iter().enumerate() {
                    call_argument_diagnostics.push(Vec::new()); //one list per evaluation
                    let EvaluationSymbolPtr::WEAK(base_sym_weak_eval) = base_eval_ptr else {continue};
                    let Some(base_sym) = base_sym_weak_eval.weak.upgrade(session.st()) else {continue};
                    if let SymbolKey::Class(_) = base_sym {
                        if base_sym_weak_eval.instance.unwrap_or(false) && generics::signature(base_eval_ptr).is_some()
                        {
                            // A value of callable type (`cb: Callable[[int], str]`): its result, and its
                            // parameters (positional only) checked against the arguments.
                            if is_in_validation {
                                call_argument_diagnostics
                                    .last_mut()
                                    .unwrap()
                                    .extend(Evaluation::validate_callable_arguments(session, base_eval_ptr, expr));
                            }
                            let positional = Evaluation::positional_argument_types(
                                session,
                                &expr.arguments,
                                &argument_evals,
                                parent,
                                max_infer,
                                context,
                                required_dependencies,
                            );
                            let results = decorators::call_callable(session, base_eval_ptr, &positional);
                            for mut result in decorators::followed_results(session, results) {
                                if decorators::is_informative(session, &result) {
                                    if is_of_several || generics::is_beside_unknown(base_eval_ptr) {
                                        generics::copy_alternative_to_value(&base_sym_weak_eval.context, &mut result);
                                    }
                                    let mut eval = Evaluation::eval_from_ptr(&result);
                                    eval.range = Some(expr.range());
                                    evals.push(eval);
                                }
                            }
                        } else if base_sym_weak_eval.instance.unwrap_or(false) {
                            // An object with `__call__` (`self.env(su=True)`, `Registry()(f)`):
                            // the result of `__call__`, with the type variables of the class of the object
                            // and those of the method bound from the arguments. The arguments are not checked.
                            let (positional, _) = Evaluation::call_argument_types(
                                session,
                                &expr.arguments,
                                &argument_evals,
                                parent,
                                max_infer,
                                context,
                                required_dependencies,
                            );
                            let results = decorators::call_instance(session, base_eval_ptr, &positional);
                            for mut result in decorators::followed_results(session, results) {
                                if decorators::is_informative(session, &result) {
                                    if is_of_several || generics::is_beside_unknown(base_eval_ptr) {
                                        generics::copy_alternative_to_value(&base_sym_weak_eval.context, &mut result);
                                    }
                                    let mut eval = Evaluation::eval_from_ptr(&result);
                                    eval.range = Some(expr.range());
                                    evals.push(eval);
                                }
                            }
                        } else {
                            if session.sync_odoo.match_tree_from_any_entry(base_sym, (&["builtins"], &["super"])) {
                                //  - If 1st argument exists, we add that class with symbol_type Super
                                let super_classes = if !expr.arguments.is_empty() {
                                    let (class_eval, diags) = Evaluation::eval_from_context(session, &expr.arguments.args[0], parent, max_infer, false, required_dependencies, context);
                                    diagnostics.extend(diags);
                                    let class_hits = resolve_super_class_args(&class_eval, session, Some(context), &mut diagnostics);
                                    // Split into classes (instance=false) and instances
                                    let (classes, instances): (Vec<_>, Vec<_>) = class_hits.into_iter().partition(|(_, instance)| !instance);
                                    if classes.is_empty() {
                                        // Only warn if every candidate was an instance; if some candidate resolved to a
                                        // usable class, prefer it silently instead of flagging the ambiguous ones.
                                        if !instances.is_empty() {
                                            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01005, &[], expr.arguments.args[0].range()));
                                        }
                                        vec![]
                                    } else {
                                        let mut default_instance = true; //used if we can't evaluate the instance parameter
                                        if let SymbolKey::Function(f) = Evaluation::method_around(session, parent)
                                            && session.st()[f].is_class_method
                                        {
                                            default_instance = false;
                                        }
                                        let is_instance = if expr.arguments.args.len() >= 2 {
                                            let (object_or_type_eval, diags) = Evaluation::eval_from_context(session, &expr.arguments.args[1], parent, max_infer, false, required_dependencies, context);
                                            diagnostics.extend(diags);
                                            if object_or_type_eval.len() != 1 {
                                                Some(default_instance)
                                            } else {
                                                let object_or_type_weak_eval = SymbolTable::follow_ref(
                                                    &object_or_type_eval[0].symbol.get_symbol(
                                                        session, Some(context), &mut diagnostics, Some(parent)),
                                                        session, None, false, false, None, None);
                                                Some(
                                                    object_or_type_weak_eval.first()
                                                        .filter(|r| r.has_weak())
                                                        .map(|r| r.get_weak().instance.unwrap_or(default_instance))
                                                        .unwrap_or(default_instance)
                                                )
                                            }
                                        } else {
                                            None
                                        };
                                        classes.into_iter().map(|(class_weak, _)| (class_weak, is_instance)).collect()
                                    }
                                //  - Otherwise we get the encapsulating class
                                } else {
                                    match session.st().get_in_parents(parent, &[SymType::CLASS], true) {
                                        None => {
                                            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01006, &[], expr.range()));
                                            vec![]
                                        },
                                        // a base taken among several classes: `super()` may be another one at run time
                                        Some(SymbolKey::Class(parent_class))
                                            if session.st()[parent_class].uncertain_bases =>
                                        {
                                            vec![]
                                        }
                                        Some(parent_class) => {
                                            let mut instance = Some(true);
                                            if let SymbolKey::Function(f) = Evaluation::method_around(session, parent) {
                                                let func = &session.st()[f];
                                                if func.is_class_method {
                                                    instance = Some(false);
                                                }
                                                if func.is_static {
                                                    instance = None;
                                                }
                                            }
                                            vec![(parent_class.into(), instance)]
                                        }
                                    }
                                };
                                for (super_class, instance) in super_classes {
                                    evals.push(Evaluation{
                                        symbol: EvaluationSymbol {
                                            sym: EvaluationSymbolPtr::SELF(EvaluationSymbolWeak{
                                                weak: super_class,
                                                context: Context::default(),
                                                instance,
                                                is_super: true,
                                            }),
                                            get_symbol_hook: None,
                                        },
                                        value: None,
                                        range: Some(expr.range())
                                    });
                                }
                            } else {
                                // `class X(metaclass=Meta)`: a custom metaclass `__call__` gives the result.
                                if !is_in_validation
                                    && let SymbolKey::Class(class_key) = base_sym
                                    && let Some(metaclass) = Evaluation::metaclass_of(session, class_key)
                                {
                                    let results = Evaluation::metaclass_call_results(session, class_key, metaclass);
                                    if !results.is_empty() {
                                        for result in results {
                                            let mut eval = Evaluation::eval_from_ptr(&result);
                                            eval.range = Some(expr.range());
                                            evals.push(eval);
                                        }
                                        continue;
                                    }
                                }
                                //let be sure that the class file has been loaded, and add dependency to it
                                if required_dependencies.len() >= 2 {
                                    let class_file = session.st().get_file(base_sym).unwrap();
                                    BuildScheduler::build_now(session, class_file, BuildSteps::ARCH_EVAL);
                                    if !session.st().is_external(class_file.into()) {
                                        required_dependencies[1].push(class_file);
                                    }
                                }
                                //1: find __init__ method
                                let init = SymbolTable::get_member_symbol(session, base_sym, "__init__", module, true, false, false, false, false);
                                let mut found_hook = false;
                                if let Some(&SymbolKey::Function(init)) = init.0.first() {
                                    SyncOdoo::ensure_func_evaluations(session, init);
                                    let init_eval = &session.st()[init].evaluations;
                                    //init will always return an instance of the class, so we are not searching the method to check its return type, but rather to check if there is
                                    //an hook on it. Hooks, can be used to use parameters for context (see relational fields for example).
                                    if init_eval.len() == 1 && init_eval[0].symbol.get_symbol_hook.is_some() {
                                        context.insert(ContextKey::ConstructingClass, ContextValue::SYMBOL(base_sym.into()));
                                        context.insert(ContextKey::Parameters, ContextValue::ARGUMENTS(expr.arguments.clone()));
                                        found_hook = true;
                                        let init_eval_sym = init_eval[0].symbol.clone();
                                        // We disable evaluation search during the get_symbol call to avoid duplicating references.
                                        // The references visitor and analyze_ast should visit the whole AST.
                                        // So any call in the hooks that calls analyze_ast will not contaminate the evaluation search.
                                        let cache_eval_search = session.sync_odoo.evaluation_search.clone();
                                        session.sync_odoo.evaluation_search = None;
                                        let init_result = init_eval_sym.get_symbol_as_weak(session, Some(context), &mut diagnostics, Some(session.st().get_file(parent).unwrap().into()));
                                        session.sync_odoo.evaluation_search = cache_eval_search;
                                        context.remove(ContextKey::ConstructingClass);
                                        context.remove(ContextKey::Parameters);
                                        evals.push(Evaluation {
                                            symbol: EvaluationSymbol {
                                                sym: EvaluationSymbolPtr::WEAK(init_result),
                                                get_symbol_hook: None,
                                            },
                                            value: None,
                                            range: Some(expr.range())
                                        });
                                    }
                                    //It allows us to check parameters validity too if we are in validation step
                                    /*let parent_file_or_func = parent.borrow().parent_file_or_function().as_ref().unwrap().upgrade().unwrap();
                                    if is_in_validation {
                                        let from_module = parent.borrow().find_module();
                                        diagnostics.extend(Evaluation::validate_call_arguments(session,
                                            &init.borrow().as_func(),
                                            expr,
                                            context.as_ref().unwrap().get_key_value(&S!("parent")).unwrap_or((&S!(""), &ContextValue::SYMBOL(Weak::new()))).1.as_symbol(),
                                            from_module,
                                            false));
                                    }*/
                                }
                                if !found_hook {
                                    if is_in_validation
                                        && let SymbolKey::Class(class_key) = base_sym
                                    {
                                        constructor_diagnostics.push(Evaluation::validate_constructor_call(
                                            session,
                                            class_key,
                                            expr,
                                            module,
                                            parent,
                                        ));
                                    }
                                    // `Box[Item]()`: an instance with the type arguments of the class.
                                    let mut instance_context = Context::default();
                                    if let Some(args) = generics::type_args(base_eval_ptr) {
                                        instance_context
                                            .insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args.clone()));
                                    } else if let Some(args) = Evaluation::infer_constructor_type_args(
                                        session,
                                        base_sym,
                                        expr,
                                        &argument_evals,
                                        parent,
                                        max_infer,
                                        context,
                                        required_dependencies,
                                    ) {
                                        // `enumerate(items())`, `Box(Item())`: the type arguments from the
                                        // constructor's arguments.
                                        instance_context.insert(ContextKey::TypeArgs, ContextValue::TypeArgs(args));
                                    }
                                    // `Form(env['res.partner'])`: the form exposes the fields of the record's model.
                                    if !is_in_validation
                                        && let SymbolKey::Class(class_key) = base_sym
                                        && Evaluation::is_form_class(session, class_key)
                                        && let Some(model) = Evaluation::form_model_from_call(
                                            session,
                                            expr,
                                            parent,
                                            max_infer,
                                            context,
                                            required_dependencies,
                                        )
                                    {
                                        instance_context.insert(
                                            ContextKey::FormModel,
                                            ContextValue::SYMBOL(Wk::from(SymbolKey::Class(model))),
                                        );
                                    }
                                    let mut instance = EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak {
                                        weak: base_sym_weak_eval.weak,
                                        context: instance_context,
                                        instance: Some(true),
                                        is_super: false,
                                    });
                                    // an object of one of several classes (`type[A] | type[B]`)
                                    generics::copy_alternative_to_value(&base_sym_weak_eval.context, &mut instance);
                                    evals.push(Evaluation{
                                        symbol: EvaluationSymbol {
                                            sym: instance,
                                            get_symbol_hook: None,
                                        },
                                        value: None,
                                        range: Some(expr.range())
                                    });
                                }
                            }
                        }
                    } else if let SymbolKey::Function(f) = base_sym {
                        let base_sym_file = session.st().get_file(base_sym).unwrap();
                        let in_class = session.st().get_in_parents(base_sym, &[SymType::CLASS], true).is_some();
                        if required_dependencies.len() >= 2 && !in_class {
                            required_dependencies[1].push(base_sym_file);
                        }
                        // Ensure return-type evaluations are available: resolves type annotations
                        // (ARCH_EVAL) and, if still empty, infers from body (VALIDATION).
                        SyncOdoo::ensure_func_evaluations(session, f);
                        if generics::bindings(&base_sym_weak_eval.context).is_some() {
                            SyncOdoo::ensure_generic_func_evaluations(session, f);
                        }


                        if required_dependencies.len() >= 3 && in_class {
                            required_dependencies[2].push(base_sym_file);
                        }
                        let (call_parent, base_is_self) = match (
                            base_sym_weak_eval.context.get(ContextKey::BaseAttr),
                            base_sym_weak_eval.context.get(ContextKey::BaseIsSelf),
                        )
                        {
                            (
                                Some(ContextValue::SYMBOL(s)),
                                Some(ContextValue::BOOLEAN(base_is_self)),
                            ) => (*s, *base_is_self),
                            _ => (Wk::null(), false)
                        };
                        // What the decorators of `f` made of it (see `decorators`).
                        let decorated = session.st()[f].decorated.as_deref().cloned();
                        let wrapper = match &decorated {
                            Some(Decorated::Wrapper(g)) => match g.upgrade(session.st()) {
                                Some(SymbolKey::Function(g)) => Some(g),
                                _ => None,
                            },
                            _ => None,
                        };
                        // a method called through a class whose decorators give something unknown
                        let in_uncertain_class = matches!(call_parent.upgrade(session.st()),
                            Some(SymbolKey::Class(class)) if session.st()[class].uncertain_decorators);
                        let through_uncertain_class = in_uncertain_class
                            && base_sym_weak_eval
                                .context
                                .get(ContextKey::IsAttrOfInstance)
                                .map(|v| v.as_bool())
                                == Some(false);
                        if matches!(decorated, Some(Decorated::Loose(_))) || through_uncertain_class {
                            // Not checked against the wrapped function: it takes no part in the comparison of the
                            // candidates (OLS01009). A callable type that is what the name means still has its
                            // parameters checked.
                            call_argument_diagnostics.pop();
                            if is_in_validation
                                && let Some(Decorated::Loose(values)) = &decorated
                            {
                                for value in values.iter() {
                                    if generics::signature(value).is_some() {
                                        diagnostics.extend(Evaluation::validate_callable_arguments(session, value, expr));
                                    } else if value.has_weak()
                                        && value.get_weak().instance == Some(true)
                                        && let Some(SymbolKey::Class(class)) = value.upgrade_weak(session.st())
                                    {
                                        // An object with `__call__`: its parameters without `self`.
                                        let (members, _) = SymbolTable::get_member_symbol(
                                            session,
                                            class.into(),
                                            "__call__",
                                            None,
                                            true,
                                            false,
                                            true,
                                            false,
                                            false,
                                        );
                                        // `obj.method(x)` of an object with `__get__` calls what that gives
                                        let is_bound = matches!(expr.func.as_ref(), Expr::Attribute(_))
                                            && !SymbolTable::get_member_symbol(
                                                session,
                                                class.into(),
                                                "__get__",
                                                None,
                                                true,
                                                false,
                                                true,
                                                false,
                                                false,
                                            )
                                            .0
                                            .is_empty();
                                        if !is_bound && let Some(&SymbolKey::Function(call)) = members.first() {
                                            let mut mismatched = false;
                                            diagnostics.extend(Evaluation::validate_call_arguments(
                                                session,
                                                call,
                                                f,
                                                expr,
                                                class.into(),
                                                None,
                                                Some(true),
                                                false,
                                                Some(parent),
                                                &mut mismatched,
                                                false,
                                            ));
                                        }
                                    }
                                }
                            }
                        } else if shadowed_candidates.contains(&candidate_index) {
                            // Hidden by the MRO of the receiver: Python never calls it.
                            call_argument_diagnostics.pop();
                        } else if overridden_candidates.contains(&candidate_index) {
                            // Overridden: its arguments are not those of the method called, it takes no part in the
                            // comparison (OLS01009); its other checks (values, domains of `BaseModel.write`) stay.
                            call_argument_diagnostics.pop();
                            if is_in_validation {
                                let on_instance = base_sym_weak_eval
                                    .context
                                    .get(ContextKey::IsAttrOfInstance)
                                    .map(|v| v.as_bool());
                                let checks = Evaluation::validate_call_arguments(
                                    session,
                                    wrapper.unwrap_or(f),
                                    f,
                                    expr,
                                    call_parent,
                                    module,
                                    on_instance,
                                    true,
                                    Some(parent),
                                    &mut false,
                                    false,
                                );
                                let checks = checks.into_iter().filter(|diag| !Evaluation::is_arity_diag(diag));
                                if !union_receivers.is_empty() {
                                    value_diagnostics.push((call_parent, checks.collect()));
                                } else if !is_beside_unknown {
                                    diagnostics.extend(checks);
                                }
                            }
                        } else if is_in_validation && !base_sym_weak_eval.context.contains_key(&ContextKey::Dynamic) {
                            let on_instance = base_sym_weak_eval.context.get(ContextKey::IsAttrOfInstance).map(|v| v.as_bool());
                            let mut checks = Evaluation::validate_call_arguments(session,
                                wrapper.unwrap_or(f),
                                f,
                                expr,
                                call_parent,
                                module,
                                on_instance,
                                true,
                                Some(parent),
                                &mut false,
                                false,
                            );
                            if !union_receivers.is_empty() {
                                let (arity, values) = checks.into_iter().partition(Evaluation::is_arity_diag);
                                checks = arity;
                                if is_sure_union {
                                    value_diagnostics.push((call_parent, values));
                                }
                            }
                            call_argument_diagnostics.last_mut().unwrap().extend(checks);
                        }
                        // the arguments do not fit it, but fit another candidate: its result is not one
                        if unfit_candidates.contains(&candidate_index) || shadowed_candidates.contains(&candidate_index) {
                            continue;
                        }
                        context.insert(ContextKey::BaseCall, ContextValue::SYMBOL(call_parent));
                        context.insert(ContextKey::BaseIsSelf, ContextValue::BOOLEAN(base_is_self));
                        context.insert(ContextKey::Parameters, ContextValue::ARGUMENTS(expr.arguments.clone()));
                        context.insert(ContextKey::IsInValidation, ContextValue::BOOLEAN(is_in_validation));
                        // A `Typed` or `Loose` value: the result of calling it, when it says something.
                        let loose_results = match &decorated {
                            Some(Decorated::Typed(values) | Decorated::Loose(values)) => {
                                let reads_arguments = values.iter().any(|value| {
                                    generics::has_type_vars(session, value) || generics::signature(value).is_none()
                                });
                                let positional = if reads_arguments {
                                    Evaluation::positional_argument_types(
                                        session,
                                        &expr.arguments,
                                        &argument_evals,
                                        parent,
                                        max_infer,
                                        context,
                                        required_dependencies,
                                    )
                                } else {
                                    vec![]
                                };
                                let mut results = vec![];
                                for value in values.iter() {
                                    let value_results = if generics::signature(value).is_some() {
                                        decorators::call_callable(session, value, &positional)
                                    } else {
                                        decorators::call_instance(session, value, &positional)
                                    };
                                    for result in decorators::followed_results(session, value_results) {
                                        if decorators::is_informative(session, &result) {
                                            generics::add_type(&mut results, result);
                                        }
                                    }
                                }
                                // several values giving different types: see `merge_alternatives`
                                generics::merge_alternatives(session, results)
                            }
                            _ => vec![],
                        };
                        let first_result = evals.len();
                        for loose_result in loose_results.iter() {
                            evals.push(Evaluation::eval_from_ptr(loose_result));
                            evals.last_mut().unwrap().range = Some(expr.range());
                        }
                        // A wrapper gives its result when it says something, else that of `f`.
                        let candidates = match wrapper {
                            Some(g) => {
                                SyncOdoo::ensure_func_evaluations(session, g);
                                vec![g, f]
                            }
                            None if !loose_results.is_empty() => vec![],
                            None => vec![Evaluation::overridden_mapped(session, f, expr).unwrap_or(f)],
                        };
                        for f in candidates {
                            if evals.len() > first_result {
                                break;
                            }
                            let is_wrapper_candidate = wrapper == Some(f);
                            let call_bindings = generics::bindings(&base_sym_weak_eval.context)
                                .cloned()
                                .unwrap_or_default();
                            // A method of a stub or a library says something only on a receiver with type arguments
                            // (see `SyncOdoo::ensure_evaluations_for_use`), or of a class without type parameters
                            // (`str.strip`, `datetime.now`): its result does not depend on bindings, it is evaluated on
                            // demand as a generic call.
                            let readable = SyncOdoo::readable_without_bindings(session, f);
                            let plain_class_method = call_bindings.is_empty()
                                && !readable
                                && generics::owner_class(session, f.into())
                                    .is_some_and(|owner| !generics::has_type_params(session, owner));
                            let receiver_only = call_bindings.is_empty()
                                && !readable
                                && !plain_class_method
                                && Evaluation::returns_only_receiver(session, f);
                            if call_bindings.is_empty() && !readable && !plain_class_method && !receiver_only {
                                continue;
                            }
                            if plain_class_method {
                                SyncOdoo::ensure_generic_func_evaluations(session, f);
                            }
                            let is_generic_call = !call_bindings.is_empty()
                                || plain_class_method
                                || session.st()[f]
                                    .evaluations
                                    .iter()
                                    .any(|eval| generics::has_type_vars(session, eval.symbol.get_symbol_ptr()));
                            let on_object = generics::binds_first_param(session, f, &base_sym_weak_eval.context);
                            // The overloads matching the call, of a generic function or not. A hook on the implementation
                            // (`Environment.ref` on Odoo 19+) still runs for its diagnostics and its precise result; when it
                            // tells nothing, it falls back to the overloads below.
                            let overloaded = FunctionSymbol::is_func_overloaded(session.st(), f);
                            let has_hook = session.st()[f]
                                .evaluations
                                .iter()
                                .any(|eval| eval.symbol.get_symbol_hook.is_some());
                            let overloads = if overloaded && !has_hook {
                                let selected = generics::select_call_overloads(session, f, &expr.arguments, on_object);
                                for &overload in selected.iter() {
                                    SyncOdoo::ensure_generic_func_evaluations(session, overload);
                                }
                                selected
                            } else {
                                // Its results may not be built yet in an external file (a module function
                                // called while a file is evaluated, before its dependencies are).
                                SyncOdoo::ensure_generic_func_evaluations(session, f);
                                vec![f]
                            };
                            let mut call_results = vec![];
                            // Of several overloads, whether the arguments give all the type variables of one, and the
                            // results of others that have some left in their type arguments.
                            let mut is_overload_bound = false;
                            let mut unbound_results: Vec<usize> = vec![];
                            for &overload in overloads.iter() {
                                let mut results: Vec<EvaluationSymbolPtr> = vec![];
                                // `return self.account_ids` and `return super().mapped(func)`: the second is not known
                                let mut has_unknown_result = false;
                                for eval in session.st()[overload].evaluations.clone() {
                                    let mut eval_ptr = eval.symbol.get_symbol_weak_transformed(
                                        session,
                                        Some(context),
                                        &mut diagnostics,
                                        Some(session.st().get_file(parent).unwrap().into()),
                                    );
                                    // A hook that tells nothing (`mapped(lambda ...)`, `env.ref(xml_id)` of an unknown record) on
                                    // an overloaded function: the result its `@overload` stubs annotate.
                                    if eval.symbol.get_symbol_hook.is_some()
                                        && matches!(&eval_ptr, EvaluationSymbolPtr::WEAK(weak) if weak.weak.upgrade(session.st()).is_none())
                                        && FunctionSymbol::is_func_overloaded(session.st(), overload)
                                    {
                                        let receiver = call_parent.upgrade(session.st());
                                        results.extend(Evaluation::overload_fallback_results(session, overload, expr, on_object, receiver));
                                        continue;
                                    }
                                    has_unknown_result |= generics::is_nothing(session, &eval_ptr);
                                    // `-> Self` on a parameterized object: the object's type arguments.
                                    if matches!(eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::SELF(_))
                                        && generics::type_args(&eval_ptr).is_none()
                                        && eval_ptr.has_weak()
                                        && eval_ptr.upgrade_weak(session.st()) == call_parent.upgrade(session.st())
                                        && let Some(ContextValue::TypeArgs(args)) =
                                            base_sym_weak_eval.context.get(ContextKey::ReceiverTypeArgs)
                                    {
                                        eval_ptr = generics::with_type_args(eval_ptr, args.clone());
                                    }
                                    // `-> list[Self]`, `-> dict[Any, Self]`: the class of the receiver in the type
                                    // arguments
                                    if let Some(receiver) = call_parent.upgrade(session.st()) {
                                        eval_ptr = generics::replace_self_args(
                                            eval_ptr,
                                            &generics::weak(receiver, Some(true)),
                                        );
                                    }
                                    results.extend(generics::substitute(session, &eval_ptr, &call_bindings));
                                }
                                // A generic function (`def first(xs: Iterable[T]) -> T`): its type variables from the
                                // arguments.
                                if results.iter().any(|result| generics::has_type_vars(session, result)) {
                                    let (positional, keywords) = Evaluation::call_argument_types(
                                        session,
                                        &expr.arguments,
                                        &argument_evals,
                                        parent,
                                        max_infer,
                                        context,
                                        required_dependencies,
                                    );
                                    let mut inferred = generics::infer_call_bindings(
                                        session,
                                        overload,
                                        &positional,
                                        &keywords,
                                        on_object,
                                    );
                                    Evaluation::bind_receiver_type_vars(
                                        session,
                                        overload,
                                        &base_sym_weak_eval.context,
                                        &mut inferred,
                                    );
                                    if !inferred.is_empty() {
                                        results = generics::substitute_all(session, &results, &inferred);
                                    }
                                    // not a parameter without annotation, `Any`, the item of a literal
                                    let is_known = |types: &Vec<EvaluationSymbolPtr>| {
                                        !types.is_empty()
                                            && types.iter().all(|ptr| {
                                                matches!(ptr, EvaluationSymbolPtr::NONE)
                                                    || (matches!(
                                                        ptr.upgrade_weak(session.st()),
                                                        Some(SymbolKey::Class(_) | SymbolKey::Function(_))
                                                    ) && !generics::is_any(session, ptr)
                                                        && !generics::is_open_union_alternative(ptr))
                                            })
                                    };
                                    if overloads.len() > 1
                                        && expr.arguments.keywords.iter().all(|keyword| keyword.arg.is_some())
                                        && positional.iter().chain(keywords.iter().map(|(_, types)| types)).all(is_known)
                                    {
                                        is_overload_bound |=
                                            !results.iter().any(|result| generics::has_type_vars(session, result));
                                        unbound_results.extend(
                                            results
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, result)| {
                                                    generics::type_args(result).is_some()
                                                        && generics::has_type_vars(session, result)
                                                })
                                                .map(|(index, _)| call_results.len() + index),
                                        );
                                    }
                                }
                                if has_unknown_result {
                                    results.iter_mut().for_each(generics::mark_with_unknown_exit);
                                }
                                call_results.extend(results);
                            }
                            // `os.path.splitext(p: PathLike[AnyStr]) -> tuple[AnyStr, AnyStr]` for a `str`: the overload
                            // does not take the arguments, another one does
                            if is_overload_bound {
                                for index in unbound_results.into_iter().rev() {
                                    call_results.remove(index);
                                }
                            }
                            // Several overloads, or a union after substitution (`-> _VT | _T`): see
                            // `merge_alternatives`.
                            if is_generic_call || overloaded {
                                call_results = generics::merge_alternatives(session, call_results);
                            }
                            let receiver_form_model = if !is_in_validation {
                                match base_sym_weak_eval.context.get(ContextKey::FormModel) {
                                    Some(ContextValue::SYMBOL(model)) => model.upgrade(session.st()).and_then(|symbol| match symbol {
                                        SymbolKey::Class(class) => Some(class),
                                        _ => None,
                                    }),
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            if let Some(model) = receiver_form_model
                                && session.st()[f].name.as_str() == "save"
                                && generics::owner_class(session, f.into())
                                    .is_some_and(|owner| matches!(owner, SymbolKey::Class(class) if Evaluation::is_form_class(session, class)))
                            {
                                // `Form.save()` returns the record being edited.
                                call_results = vec![generics::weak(SymbolKey::Class(model), Some(true))];
                            }
                            for mut eval_ptr in call_results {
                                // A type variable left unbound says nothing about the result.
                                if generics::type_var_of(session, &eval_ptr).is_some() {
                                    continue;
                                }
                                if let Some(model) = receiver_form_model
                                    && eval_ptr.has_weak()
                                    && let Some(SymbolKey::Class(result_class)) = eval_ptr.upgrade_weak(session.st())
                                    && Evaluation::is_form_class(session, result_class)
                                {
                                    let form_model = ContextValue::SYMBOL(Wk::from(SymbolKey::Class(model)));
                                    if let EvaluationSymbolPtr::WEAK(weak) = &mut eval_ptr {
                                        weak.context.insert(ContextKey::FormModel, form_model);
                                        weak.instance = Some(true);
                                    } else if let EvaluationSymbolPtr::SELF(weak) = &eval_ptr {
                                        let mut weak = weak.clone();
                                        weak.context.insert(ContextKey::FormModel, form_model);
                                        weak.instance = Some(true);
                                        eval_ptr = EvaluationSymbolPtr::WEAK(weak);
                                    }
                                }
                                // A result of the wrapper that says nothing (`return func(*args)`): that of `f`.
                                if is_wrapper_candidate
                                    && !decorators::is_informative(session, &eval_ptr)
                                    && !matches!(eval_ptr, EvaluationSymbolPtr::SELF(_))
                                {
                                    continue;
                                }
                                // what a method of the types of a union gives (`f()[0].sudo()`) is of a union too, and
                                // of a type that is not known when the receiver may be of one
                                if is_of_several || generics::is_beside_unknown(base_eval_ptr) {
                                    generics::copy_alternative_to_value(&base_sym_weak_eval.context, &mut eval_ptr);
                                }
                                evals.push(Evaluation {
                                    symbol: EvaluationSymbol {
                                        sym: eval_ptr,
                                        get_symbol_hook: None,
                                    },
                                    value: None,
                                    range: Some(expr.range()),
                                });
                            }
                        }
                        // removing in reverse order is more efficient
                        context.remove(ContextKey::IsInValidation);
                        context.remove(ContextKey::Parameters);
                        context.remove(ContextKey::BaseIsSelf);
                        context.remove(ContextKey::BaseCall);
                    }
                }
                // A method of the types of a union: at run time the value is of one of them, so the
                // call is wrong only if the arguments fit none
                if base_eval_ptrs.iter().any(generics::is_union_alternative) {
                    if is_open_union || call_argument_diagnostics.iter().any(|diags| !diags.iter().any(Evaluation::is_arity_diag)) {
                        for diags in call_argument_diagnostics.iter_mut() {
                            diags.retain(|diag| is_sure_union && !Evaluation::is_arity_diag(diag));
                        }
                    }
                    if !is_beside_unknown {
                        diagnostics.extend(Evaluation::reported_by_all(&union_receivers, value_diagnostics));
                    }
                }
                diagnostics.extend(Evaluation::process_argument_diagnostics(session, expr, call_argument_diagnostics, base_eval_ptrs.len()));
                // one of several classes (`klass = A`, `if x: klass = B`): wrong only when the arguments fit none
                if constructor_diagnostics.len() == base_eval_ptrs.len()
                    && constructor_diagnostics.iter().all(|diags| !diags.is_empty())
                {
                    diagnostics.extend(constructor_diagnostics.into_iter().next().unwrap_or_default());
                }
            },
            ExprOrIdent::Expr(Expr::Attribute(expr)) => {
                let (base_evals, diags) = Evaluation::eval_from_context(session, &expr.value, parent, max_infer, false, required_dependencies, context);
                diagnostics.extend(diags);
                if base_evals.is_empty() {
                    return AnalyzeAstResult::from_only_diagnostics(diagnostics);
                }
                // the types of the base, and the models among them that cannot have the attribute
                let mut base_count = 0usize;
                let mut models_without: Vec<String> = vec![];
                let mut orm_bases = 0usize;
                // whether a type of a union may have the attribute, though none is found on it
                let mut may_be_of_another = false;
                for base_eval in base_evals.iter() {
                    let base_ref = base_eval.symbol.get_symbol(session, Some(context), &mut diagnostics, Some(parent));
                    if base_ref.is_expired_if_weak(session.st())
                        || Evaluation::is_enum_value(session, &base_ref, parent)
                    {
                        return AnalyzeAstResult::from_only_diagnostics(diagnostics);
                    }
                    // the fields of several types of a union (`f()[0].partner_id`): their values are of one too
                    let of_union = match &base_ref {
                        EvaluationSymbolPtr::WEAK(weak) if base_evals.len() > 1 => Some(&weak.context),
                        _ => None,
                    };
                    let bases = SymbolTable::follow_ref(&base_ref, session, Some(context), false, false, None, None);
                    // `f.cache_clear()` on `@functools.cache def f`: the attributes of what the decorators made of `f`.
                    let bases: Vec<EvaluationSymbolPtr> = bases
                        .into_iter()
                        .flat_map(|ibase| {
                            if let Some(SymbolKey::Function(f)) = ibase.upgrade_weak(session.st()) {
                                SyncOdoo::ensure_func_evaluations(session, f);
                                match session.st()[f].decorated.as_deref() {
                                    Some(Decorated::Loose(values)) => return values.clone(),
                                    // `functools.cache`: the object, not the callable types (`contextmanager`).
                                    Some(Decorated::Typed(values))
                                        if values.iter().any(|v| generics::signature(v).is_none()) =>
                                    {
                                        return values
                                            .iter()
                                            .filter(|v| generics::signature(v).is_none())
                                            .cloned()
                                            .collect();
                                    }
                                    _ => {}
                                }
                            }
                            vec![ibase]
                        })
                        .collect();
                    for ibase in bases.iter() {
                        base_count += 1;
                        let base_is_self = matches!(ibase, EvaluationSymbolPtr::SELF(_));
                        let base_loc = ibase.upgrade_weak(session.st());
                        if let Some(base_loc) = base_loc {
                            let file = session.st().get_file(base_loc);
                            if let Some(base_loc_file) = file {
                                BuildScheduler::build_now(session, base_loc_file, BuildSteps::ARCH_EVAL);
                                if session.st().in_workspace(base_loc_file.into()) {
                                    if required_dependencies.len() == 2 {
                                        required_dependencies[1].push(base_loc_file);
                                    } else if required_dependencies.len() == 3 {
                                        required_dependencies[2].push(base_loc_file);
                                    }
                                }
                            }
                            let is_super = ibase.has_weak() && ibase.get_weak().is_super;
                            // `x.__class__`: the class of the instance, as a class object
                            if expr.attr.as_str() == "__class__"
                                && let SymbolKey::Class(class) = base_loc
                            {
                                // of a class, its metaclass
                                let class_object = if ibase.get_weak().instance == Some(true) {
                                    Some(base_loc)
                                } else {
                                    Evaluation::metaclass_of(session, class).map(SymbolKey::Class).or_else(|| {
                                        session.sync_odoo.get_symbol("", (&["builtins"], &["type"]), u32::MAX).last().copied()
                                    })
                                };
                                if let Some(class_object) = class_object {
                                    let mut eval = Evaluation::eval_from_symbol(session.st(), class_object, Some(false));
                                    eval.range = Some(expr.range());
                                    evals.push(eval);
                                }
                                continue;
                            }
                            let form_model = if ibase.has_weak()
                                && ibase.get_weak().instance == Some(true)
                                && let SymbolKey::Class(class) = base_loc
                                && Evaluation::is_form_class(session, class)
                            {
                                Evaluation::form_model_of(session, ibase)
                            } else {
                                None
                            };
                            // `Form(record).record` gives the record being edited
                            if !is_in_validation
                                && let Some(model) = form_model
                                && expr.attr.as_str() == "record"
                            {
                                let mut eval = Evaluation::eval_from_symbol(session.st(), SymbolKey::Class(model), Some(true));
                                eval.range = Some(expr.range());
                                evals.push(eval);
                                continue;
                            }
                            let (mut attributes, mut attributes_diagnostics) = SymbolTable::get_member_symbol(
                                session, base_loc, &expr.attr, module, false, false, false, true, is_super);
                            // assigned by a method that is evaluated after the one being evaluated
                            if attributes.is_empty()
                                && let SymbolKey::Class(class) = base_loc
                                && BuildScheduler::build_methods_assigning(session, class, &expr.attr)
                            {
                                (attributes, attributes_diagnostics) = SymbolTable::get_member_symbol(
                                    session, base_loc, &expr.attr, module, false, false, false, true, is_super);
                            }
                            for diagnostic in attributes_diagnostics.iter_mut() {
                                diagnostic.set_range(expr.range());
                            }
                            may_be_of_another |= attributes.is_empty()
                                && generics::is_union_alternative(ibase)
                                && (generics::may_have_any_member(session, ibase)
                                    || !SymbolTable::get_member_symbol(
                                        session, base_loc, "__getattr__", None, false, false, true, false, false).0.is_empty());
                            diagnostics.extend(attributes_diagnostics);
                            if attributes.is_empty()
                                && !is_in_validation
                                && session.sync_odoo.evaluation_search.is_none()
                            {
                                let mut results: Vec<EvaluationSymbolPtr> = vec![];
                                if let (Some(model), SymbolKey::Class(form_class)) = (form_model, base_loc) {
                                    results = Evaluation::form_field_results(
                                        session,
                                        form_class,
                                        model,
                                        expr.attr.as_str(),
                                        module,
                                    );
                                }
                                if results.is_empty()
                                    && let SymbolKey::Class(class) = base_loc
                                    && !Evaluation::is_form_class(session, class)
                                {
                                    results = Evaluation::dynamic_getattr_results(session, ibase, class);
                                }
                                for result in results {
                                    let mut eval = Evaluation::eval_from_ptr(&result);
                                    eval.range = Some(expr.range());
                                    evals.push(eval);
                                }
                            }
                            if !attributes.is_empty() {
                                let base_is_instance = ibase.get_weak().instance.unwrap_or(false);
                                let receiver_args = generics::type_args(ibase).cloned();
                                attributes.iter().for_each(|&attribute|{
                                    // a plain function stored on an instance is not bound to it
                                    let is_instance = base_is_instance
                                        && !matches!(attribute,
                                            SymbolKey::Variable(v) if session.st()[v].is_instance_attribute);
                                    let instance = match attribute {
                                        SymbolKey::Class(_) => match for_annotation {
                                            true => Some(true),
                                            false => Some(false)
                                        },
                                        SymbolKey::Variable(_) => match for_annotation {
                                            // this is a variable, but a follow_ref would probably lead to a class,
                                            // and here, because of annotation, we know we want an instance
                                            true => Some(true),
                                            false => None
                                        }
                                        _ => None
                                    };
                                    let mut eval = Evaluation::eval_from_symbol(session.st(), attribute, instance);
                                    if let EvaluationSymbolPtr::WEAK(ref mut weak) = eval.symbol.sym {
                                        weak.context.insert(ContextKey::BaseAttr, ContextValue::SYMBOL(base_loc.into()));
                                        weak.context.insert(ContextKey::BaseIsSelf, ContextValue::BOOLEAN(base_is_self));
                                        weak.context.insert(ContextKey::IsAttrOfInstance, ContextValue::BOOLEAN(is_instance));
                                        // the model of a `Form` instance follows its methods (`save`, `__enter__`)
                                        if let Some(ContextValue::SYMBOL(model)) = ibase.get_weak().context.get(ContextKey::FormModel) {
                                            weak.context.insert(ContextKey::FormModel, ContextValue::SYMBOL(*model));
                                        }
                                        if let Some(dynamic) = ibase.get_weak().context.get(ContextKey::Dynamic) {
                                            weak.context.insert(ContextKey::Dynamic, dynamic.clone());
                                        }
                                        // reached through the class itself (`Model.field`): a descriptor is not
                                        // resolved
                                        if ibase.get_weak().instance == Some(false) {
                                            let not_instance = ContextValue::BOOLEAN(false);
                                            weak.context.insert(ContextKey::ParentInstance, not_instance);
                                        }
                                        // The values of the type variables of the class the member is defined in.
                                        if let Some(owner) = generics::owner_class(session, attribute)
                                            && generics::may_bind(session, base_loc, owner, receiver_args.is_some())
                                        {
                                            let bindings =
                                                generics::bindings_for(
                                                    session, base_loc, receiver_args.as_ref(), owner);
                                            if !bindings.is_empty() {
                                                let bindings = ContextValue::TypeBindings(bindings);
                                                weak.context.insert(ContextKey::TypeBindings, bindings);
                                            }
                                        }
                                        if let Some(args) = &receiver_args {
                                            let args = ContextValue::TypeArgs(args.clone());
                                            weak.context.insert(ContextKey::ReceiverTypeArgs, args);
                                        }
                                    }
                                    // a member of one type of a union is one alternative too
                                    generics::copy_alternative(&ibase.get_weak().context, &mut eval.symbol.sym);
                                    if let Some(of_union) = of_union {
                                        generics::copy_alternative_to_value(of_union, &mut eval.symbol.sym);
                                    }
                                    evals.push(eval);
                                });
                            } else if is_in_validation && module.is_some() {
                                    // Retry unfiltered: if it resolves at all, it's only reachable through
                                    // a module outside our dependencies ("indirect inheritance").
                                    let (indirect_syms, _) = SymbolTable::get_member_symbol(
                                        session, base_loc, &expr.attr, None, false, false, false, true, is_super);
                                    // a module that is not loaded may add it to the model too: that module is
                                    // loaded and this file validated again, so that the module named is that of "all"
                                    let model_name = match base_loc {
                                        SymbolKey::Class(class) => {
                                            session.st()[class]._model.as_ref().map(|m| m.name.clone())
                                        }
                                        _ => None,
                                    };
                                    let deferred = match (model_name, session.st().get_file(parent)) {
                                        (Some(model_name), Some(file)) => {
                                            let member = Unloaded::Member { model: &model_name, name: &expr.attr };
                                            SyncOdoo::defer_to_unloaded(session, member, file, BuildSteps::ARCH_EVAL)
                                        }
                                        _ => false,
                                    };
                                    // the first module by name: the same whatever the load order
                                    let indirect_module = indirect_syms.iter()
                                        .filter_map(|&sym| session.st().find_module(sym))
                                        .map(|module| session.st()[module].dir_name.clone())
                                        .min();
                                    // in the tests of the module, behind a check that the module is installed
                                    let guarded = match (&indirect_module, session.st().get_file(parent), module) {
                                        (Some(dir_name), Some(file), Some(from_module)) => {
                                            let failure = crate::core::test_guards::Failure::AttributeError;
                                            crate::core::test_guards::is_guarded(
                                                session, file, from_module, expr.range().start(), dir_name,
                                                &expr.attr, failure)
                                        }
                                        _ => false,
                                    };
                                    if !deferred && !guarded && let Some(dir_name) = indirect_module {
                                        crate::core::model::ModelReader::note_out_of_dependencies(session, base_loc, expr.attr.as_str());
                                        let names = [expr.attr.as_str(), dir_name.as_str()];
                                        let diag = create_diag(session, DiagnosticCode::OLS03028, &names, expr.range());
                                        diagnostics.extend(diag);
                                    } else if !deferred
                                        && indirect_syms.is_empty()
                                        && expr.ctx.is_load()
                                        && ibase.get_weak().instance == Some(true)
                                        // the value may be of another type too (`vals = {'lines': records}`, `vals['key']`)
                                        && !generics::may_be_of_unknown_type(ibase)
                                        && let (SymbolKey::Class(class), Some(from_module)) = (base_loc, module)
                                    {
                                        // beside the comodel of a relational field, its other types: the class of
                                        // the field (read on the class of the model) and `BaseModel`, whose members
                                        // every model has. A class of the ORM that is no model adds no member
                                        let orm_class = session.st()[class]._model.is_none()
                                            && session.st().get_file(class.into()).is_some_and(|file| {
                                                let path = session.st().file_path(file).replace('\\', "/");
                                                path.ends_with("/odoo/fields.py") || path.ends_with("/odoo/models.py") || path.contains("/odoo/orm/")
                                            });
                                        if orm_class {
                                            orm_bases += 1;
                                        } else if let Some(model_name) = Evaluation::model_missing_member(
                                            session, class, &expr.attr, parent, from_module, expr.range().start(), is_super)
                                        {
                                            crate::core::model::ModelReader::note_out_of_dependencies(session, base_loc, expr.attr.as_str());
                                            models_without.push(model_name);
                                        }
                                    }
                                }
                        }
                    }
                }
                if may_be_of_another {
                    evals.iter_mut().for_each(|eval| generics::mark_unsure(eval.symbol.get_mut_symbol_ptr()));
                }
                // no type of the base has the attribute, and all are records of models known entirely
                if evals.is_empty() && !models_without.is_empty() && models_without.len() + orm_bases == base_count {
                    let names = [expr.attr.as_str(), models_without[0].as_str()];
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03034, &names, expr.attr.range()));
                }
                if evals.is_empty() && diagnostics.is_empty() && is_in_validation && !for_annotation {
                    diagnostics.extend(python_validator::check_attribute(session, expr, &base_evals, parent, context));
                } else if is_in_validation && !for_annotation {
                    diagnostics.extend(python_validator::check_optional(session, expr, &base_evals, parent, context));
                }
                if !for_annotation
                    && let Some(narrowed) =
                        Evaluation::narrowed_attribute(session, expr, parent, &evals, context, required_dependencies)
                {
                    evals = narrowed;
                }
            },
            ExprOrIdent::Expr(Expr::Name(_)) | ExprOrIdent::Expr(Expr::Named(_)) | ExprOrIdent::Ident(_) | ExprOrIdent::Parameter(_) => {
                let (inferred_syms, name) = match ast {
                    ExprOrIdent::Expr(Expr::Name(expr))  =>  {
                        let name = expr.id.to_string();
                        if let Some(lazy) = lazy_annotation {
                            let position = expr.range.start().to_u32();
                            if let Some(content) = Evaluation::nested_synthetic_scope_symbols(
                                session,
                                parent,
                                lazy.scope,
                                &name,
                                position,
                            ) {
                                (content, name)
                            } else {
                                (
                                    Evaluation::infer_lazy_annotation_name(
                                        session,
                                        lazy.scope,
                                        lazy.mode,
                                        lazy.skip_start,
                                        position,
                                        &name,
                                    ),
                                    name,
                                )
                            }
                        } else {
                            // in a comprehension, what is evaluated at its end is where it stands for a `:=` of another
                            // element
                            let position = match parent {
                                SymbolKey::Function(f)
                                    if odoo.symbol_table[f].name == COMPREHENSION_NAME
                                        && odoo.symbol_table[f].range.end() == *max_infer
                                        && odoo.symbol_table[f].range.contains_range(expr.range) =>
                                {
                                    expr.range.start()
                                }
                                // what a `:=` of the same statement binds before the name
                                _ if *max_infer < expr.range.start()
                                    && odoo.symbol_table.is_bound_by_named_expr(
                                        parent,
                                        &name,
                                        max_infer.to_u32(),
                                        expr.range.start().to_u32(),
                                    ) =>
                                {
                                    expr.range.start()
                                }
                                _ => *max_infer,
                            };
                            if for_annotation {
                                (
                                    Evaluation::infer_eager_annotation_name(
                                        session,
                                        parent,
                                        &name,
                                        position.to_u32(),
                                        Evaluation::enclosing_annotation_class_from_context(session, context),
                                    ),
                                    name,
                                )
                            } else {
                                (SymbolTable::infer_name(odoo, parent, &name, Some(position.to_u32())), name)
                            }
                        }
                    },
                    ExprOrIdent::Expr(Expr::Named(expr))  => {
                        match *expr.target {
                            Expr::Name(ref expr) => {
                                let name = expr.id.to_string();
                                (SymbolTable::infer_name(odoo, parent, &name, Some(expr.range.end().to_u32())), name)
                            },
                            _ => return AnalyzeAstResult::from_only_diagnostics(diagnostics)
                        }
                    },
                    ExprOrIdent::Ident(expr) => {
                        let name = expr.id.to_string();
                        (SymbolTable::infer_name(odoo, parent, &name, Some( max_infer.to_u32())), name)
                    },
                    ExprOrIdent::Parameter(expr) => {
                        let name = expr.name.id.to_string();
                        (SymbolTable::infer_name(odoo, parent, &name, Some( max_infer.to_u32())), name)
                    }
                    _ => {
                        unreachable!();
                    }
                };
                if let ExprOrIdent::Expr(Expr::Named(expr)) = ast {
                    let (_, diags) = Evaluation::eval_from_context(session, &expr.value, parent, max_infer, false, required_dependencies, context);
                    diagnostics.extend(diags.clone());
                }

                if inferred_syms.symbols.is_empty() {
                    return AnalyzeAstResult::from_only_diagnostics(diagnostics);
                }
                let runtime_type_args = Evaluation::runtime_type_args_from_context(context);
                if is_ols01012_validation
                    && (!for_annotation || runtime_type_args)
                    && let ExprOrIdent::Expr(Expr::Name(name_expr)) = ast
                {
                    Evaluation::check_type_checking_only_name(
                        session,
                        parent,
                        name_expr,
                        &name,
                        &inferred_syms.symbols,
                        &mut diagnostics,
                    );
                }
                for &inferred_sym in inferred_syms.symbols.iter() {
                    let instance = match inferred_sym {
                        SymbolKey::Class(_) => match for_annotation{
                            true => Some(true),
                            false => Some(false)
                        },
                        SymbolKey::Variable(_) => match for_annotation {
                            // this is a variable, but a follow_ref would probably lead to a class,
                            // and here, because of annotation, we know we want an instance
                            true => Some(true),
                            false => None
                        }
                        _ => None
                    };
                    // `-> LiteralString`: `str`
                    if for_annotation
                        && matches!(inferred_sym, SymbolKey::Variable(_))
                        && generics::is_literal_string(session, inferred_sym)
                        && let Some(&str_class) = session
                            .sync_odoo
                            .get_symbol("", (&["builtins"], &["str"]), u32::MAX)
                            .last()
                    {
                        evals.push(Evaluation::eval_from_ptr(&generics::weak(str_class, Some(true))));
                        continue;
                    }
                    // `X | MaybeNone` is `X | None`, not the open `Any`
                    if for_annotation
                        && matches!(inferred_sym, SymbolKey::Variable(_))
                        && generics::is_maybe_none_symbol(session, inferred_sym)
                    {
                        evals.push(Evaluation::new_none());
                        continue;
                    }
                    // `@to_factory class C`: the name is what the decorators made of the class
                    if let SymbolKey::Class(class) = inferred_sym
                        && !for_annotation
                        && let Some(values) = session.st()[class].decorated_value.clone()
                    {
                        evals.extend(values.iter().map(Evaluation::eval_from_ptr));
                        continue;
                    }
                    evals.push(Evaluation::eval_from_symbol(session.st(), inferred_sym, instance));
                }
                if !inferred_syms.always_defined{
                    evals.push(Evaluation::new_unbound(name));
                }
            },
            ExprOrIdent::Expr(Expr::Subscript(sub)) => 'subscript: {
                // the item of a literal written here; a slice is another list, which may be changed later
                let is_item_in_place =
                    matches!(sub.value.as_ref(), Expr::List(_) | Expr::Dict(_)) && !sub.slice.is_slice_expr();
                let (eval_left, diags) = if is_item_in_place {
                    let mut context = context.clone();
                    context.insert(ContextKey::Range, ContextValue::RANGE(sub.value.range()));
                    context.insert(ContextKey::LiteralInPlace, ContextValue::BOOLEAN(true));
                    let value = ExprOrIdent::Expr(&sub.value);
                    let result =
                        Evaluation::analyze_ast(session, &value, parent, max_infer, &mut context, false, required_dependencies);
                    (result.evaluations, result.diagnostics)
                } else {
                    Evaluation::eval_from_context(session, &sub.value, parent, max_infer, false, required_dependencies, context)
                };
                diagnostics.extend(diags);
                if is_in_validation && !for_annotation {
                    diagnostics.extend(python_validator::check_item(session, sub, &eval_left, parent, context));
                }
                // the types of each of several values (the alternatives a call returns, an attribute assigned in several
                // places); empty for a value that has no items
                let values: Vec<Vec<EvaluationSymbolPtr>> = match eval_left.len() > 1 {
                    true => eval_left
                        .iter()
                        .map(|left| {
                            let symbol = left
                                .symbol
                                .get_symbol(session, Some(context), &mut vec![], Some(parent));
                            if symbol.is_expired_if_weak(session.st()) || Evaluation::is_enum_value(session, &symbol, parent) {
                                return vec![];
                            }
                            SymbolTable::follow_ref(&symbol, session, None, false, false, None, None)
                        })
                        .collect(),
                    false => vec![],
                };
                // the one that decides whether this is a type (`List[X]`) or an item: the one whose type says what its
                // items are (`dict[str, X]` before `{}`), whatever the order they were found in
                let left = values
                    .iter()
                    .position(|types| types.iter().any(|followed| generics::type_args(followed).is_some()))
                    .and_then(|index| eval_left.get(index))
                    .or(eval_left.first());
                let base = left
                    .map(|left| {
                        left.symbol
                            .get_symbol(session, Some(context), &mut diagnostics, Some(parent))
                    })
                    .filter(|base| {
                        !base.is_expired_if_weak(session.st()) && !Evaluation::is_enum_value(session, base, parent)
                    });
                let Some(base) = base.as_ref() else {
                    // the items of what is not known: the index is an expression as another
                    if is_in_validation || session.sync_odoo.evaluation_search.is_some() {
                        let (_, diags) = Evaluation::eval_from_context(
                            session,
                            &sub.slice,
                            parent,
                            max_infer,
                            false,
                            required_dependencies, context
                        );
                        diagnostics.extend(diags);
                    }
                    return AnalyzeAstResult::from_only_diagnostics(diagnostics);
                };
                // `Optional[X]`, `List[X]`, `type[X]`...
                if let Some(left) = base.upgrade_weak(session.st())
                    && let Some(form) = {
                        let resolved = generics::resolve_imports_building(session, left);
                        generics::special_form(session, resolved)
                    } {
                        if form == generics::SpecialForm::Callable {
                            let runtime_type_args = !for_annotation;
                            let previous_runtime = context.get(ContextKey::RuntimeTypeArgs).cloned();
                            if runtime_type_args {
                                context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
                            }
                            let result = Evaluation::eval_callable_type(
                                session, &sub.slice, parent, max_infer, context, required_dependencies,
                                &mut diagnostics, for_annotation, sub.range());
                            if runtime_type_args {
                                Evaluation::restore_runtime_type_args(context, previous_runtime);
                            }
                            evals.extend(result);
                            break 'subscript;
                        }
                        if form == generics::SpecialForm::Literal {
                            // `Literal[Color.RED]` at run time evaluates `Color` as a runtime name.
                            let runtime_type_args = !for_annotation;
                            let previous_runtime = context.get(ContextKey::RuntimeTypeArgs).cloned();
                            if runtime_type_args {
                                context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
                            }
                            let ptrs = Evaluation::eval_literal_type(
                                session,
                                &sub.slice,
                                parent,
                                max_infer,
                                context,
                                required_dependencies,
                                for_annotation,
                                &mut diagnostics,
                            );
                            if runtime_type_args {
                                Evaluation::restore_runtime_type_args(context, previous_runtime);
                            }
                            evals.extend(ptrs.iter().map(|ptr| {
                                let mut eval = match ptr {
                                    EvaluationSymbolPtr::NONE => Evaluation::new_none(),
                                    _ => Evaluation::eval_from_ptr(ptr),
                                };
                                eval.range = Some(sub.range());
                                eval
                            }));
                            break 'subscript;
                        }
                        // `Annotated[X, Field(gt=0), "meta"]`: what follows the type is metadata, expressions whose
                        // strings are values
                        let slice = match (form, sub.slice.as_ref()) {
                            (generics::SpecialForm::Unwrap, Expr::Tuple(tuple)) if !tuple.elts.is_empty() => {
                                if is_in_validation || session.sync_odoo.evaluation_search.is_some() {
                                    for metadata in tuple.elts[1..].iter() {
                                        let (_, diags) = Evaluation::eval_from_context(
                                            session, metadata, parent, max_infer, false, required_dependencies, context);
                                        diagnostics.extend(diags);
                                    }
                                }
                                &tuple.elts[0]
                            },
                            _ => sub.slice.as_ref(),
                        };
                        let runtime_type_args = !for_annotation;
                        let previous_runtime = context.get(ContextKey::RuntimeTypeArgs).cloned();
                        if runtime_type_args {
                            context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
                        }
                        let args = Evaluation::eval_type_args(
                            session, slice, parent, max_infer, context, required_dependencies, &mut diagnostics);
                        if runtime_type_args {
                            Evaluation::restore_runtime_type_args(context, previous_runtime);
                        }
                        evals.extend(Evaluation::eval_special_form(session, form, args, for_annotation, sub.range()));
                        break 'subscript;
                    }
                let is_narrowed = matches!(base.upgrade_weak(session.st()), Some(SymbolKey::Variable(variable))
                    if session.st()[variable].narrowing_check_range.is_some());
                let bases = SymbolTable::follow_ref(base, session, None, false, false, None, None);
                let is_class_object = |base: &EvaluationSymbolPtr| base.has_weak() && base.get_weak().instance == Some(false);
                // an item of an object: any of the values may be the one that is subscripted
                let values = match values.len() > 1 && !for_annotation && !bases.iter().any(is_class_object) {
                    true => values,
                    false => vec![bases],
                };
                let (bases, left_out) = Evaluation::subscripted_types(session, values, sub);
                let of_objects = !bases.iter().any(is_class_object);
                let is_union = bases.len() > 1 && of_objects;
                let mut is_open = left_out.is_some() || (is_union && bases.iter().any(generics::is_open_union_alternative));
                let mut is_sure = left_out != Some(false) && generics::are_sure(&bases);
                // whether one of the types has an item of unknown type (`tuple` among `tuple[str, int]`)
                let mut has_unknown = false;
                // whether one of the types does not say whether it has items, or of which type (`object`, `list`)
                let mut has_unknown_base = false;
                // whether a tuple has `None` there
                let mut has_none = false;
                let mut type_args: Option<generics::TypeArgs> = None;
                let first_item = evals.len();
                let all_parameterized_classes = !bases.is_empty()
                    && bases.iter().all(|base| match base {
                        EvaluationSymbolPtr::WEAK(base_sym_weak_eval)
                            if base_sym_weak_eval.instance == Some(false) =>
                        {
                            matches!(base.upgrade_weak(session.st()), Some(SymbolKey::Class(_)))
                        }
                        _ => false,
                    });
                // Parameterized classes only evaluate the slice through `eval_type_args` below; the string value is
                // only read by the `__getitem__` hook branch.
                let (value, is_left_by_check): (Option<Option<String>>, bool) = if all_parameterized_classes {
                    (None, false)
                } else {
                    let (value, diags, is_left_by_check) =
                        Evaluation::expr_to_str(session, &sub.slice, parent, max_infer, false, &mut diagnostics);
                    diagnostics.extend(diags);
                    (Some(value), is_left_by_check)
                };
                for base in bases.iter() {
                    match base {
                        EvaluationSymbolPtr::WEAK(base_sym_weak_eval) if base_sym_weak_eval.instance == Some(false) => {
                            if let Some(SymbolKey::Class(class)) = base.upgrade_weak(session.st()) {
                                // `Color["RED"]`: a member
                                if !for_annotation && Evaluation::is_enum(session, class) {
                                    evals.push(Evaluation::eval_from_ptr(&generics::weak(
                                        SymbolKey::Class(class),
                                        Some(true),
                                    )));
                                    continue;
                                }
                                // A parameterized class (`list[Item]`, `Field[int]`): the class with its type
                                // arguments.
                                let args = type_args
                                    .get_or_insert_with(|| {
                                        let runtime_type_args = !for_annotation;
                                        let previous_runtime = context.get(ContextKey::RuntimeTypeArgs).cloned();
                                        if runtime_type_args {
                                            context.insert(ContextKey::RuntimeTypeArgs, ContextValue::BOOLEAN(true));
                                        }
                                        let args = Evaluation::eval_type_args(
                                            session,
                                            &sub.slice,
                                            parent,
                                            max_infer,
                                            context,
                                            required_dependencies,
                                            &mut diagnostics,
                                        );
                                        if runtime_type_args {
                                            Evaluation::restore_runtime_type_args(context, previous_runtime);
                                        }
                                        args
                                    })
                                    .clone();
                                let mut new_base = base.clone();
                                if for_annotation {
                                    new_base.get_mut_weak().instance = Some(true);
                                }
                                // A generic alias already carries the type arguments of its value
                                // (`_CoroutineLike = Coroutine[Any, Any, T]`): substitute its type variables
                                // (`_CoroutineLike[X]` is `Coroutine[Any, Any, X]`), not replace them.
                                let new_base = match generics::type_args(&new_base).cloned() {
                                    Some(existing) => {
                                        let vars = generics::type_vars_in_args(session, &existing);
                                        if !vars.is_empty() && vars.len() == args.len() {
                                            let bindings: generics::Bindings =
                                                vars.into_iter().zip(args.iter().cloned()).collect();
                                            let substituted: generics::TypeArgs = existing
                                                .iter()
                                                .map(|alternatives| generics::substitute_all(session, alternatives, &bindings))
                                                .collect();
                                            generics::with_type_args(new_base, substituted)
                                        } else {
                                            generics::with_type_args(new_base, args)
                                        }
                                    }
                                    // `tuple[()]`
                                    None if args.is_empty() && generics::is_tuple(session, SymbolKey::Class(class)) => {
                                        generics::as_empty(new_base)
                                    }
                                    None => generics::with_type_args(new_base, args),
                                };
                                evals.push(Evaluation {
                                    symbol: EvaluationSymbol {
                                        sym: new_base,
                                        get_symbol_hook: None,
                                    },
                                    value: None,
                                    range: Some(sub.range())
                                });
                                continue;
                            }
                        }
                        _ => {}
                    }
                    if matches!(base, EvaluationSymbolPtr::ANY) || (is_union && generics::is_any(session, base)) {
                        has_unknown = true;
                        continue;
                    }
                    if is_union && generics::lacks_item(session, base, &sub.slice) {
                        continue;
                    }
                    if !base.has_weak() {
                        continue;
                    }
                    let first_of_base = evals.len();
                    let base_is_instance = base.has_weak() && base.get_weak().instance == Some(true);
                    let base_args = generics::type_args(base).cloned();
                    let base_ptr = base;
                    let base = base.upgrade_weak(session.st()).unwrap();
                    // `movie["key"]`: the type of a `TypedDict` field.
                    if let SymbolKey::Class(class) = base
                        && base_is_instance
                        && generics::is_typed_dict(session, class.into())
                        && let Expr::StringLiteral(key) = sub.slice.as_ref()
                        && let Some(evaluations) = Evaluation::typed_dict_field_evaluations(
                            session,
                            class,
                            key.value.to_str(),
                            parent,
                        )
                    {
                        for mut eval in evaluations {
                            // of a dict in a literal (`movies[0]["title"]`): open as its other items
                            if generics::is_open_union_alternative(base_ptr) {
                                let is_known = !generics::is_beside_unknown(base_ptr);
                                generics::open_held(eval.symbol.get_mut_symbol_ptr(), is_known);
                            }
                            eval.range = Some(sub.range());
                            evals.push(eval);
                        }
                        continue;
                    }
                    let tuple_args = generics::tuple_type_args(session, base, base_args.as_ref());
                    // `tuple[A, B][1]`: the item at an integer literal index.
                    if let Some(items) = generics::tuple_item(session, tuple_args.as_ref(), &sub.slice) {
                        for item in items {
                            if matches!(item, EvaluationSymbolPtr::ANY) {
                                has_unknown = true;
                                continue;
                            }
                            has_none |= matches!(item, EvaluationSymbolPtr::NONE);
                            let mut item_eval = Evaluation::eval_from_ptr(&item);
                            item_eval.range = Some(sub.range());
                            evals.push(item_eval);
                        }
                        continue;
                    }
                    let get_item_symbols = SymbolTable::get_member_symbol(
                        session,
                        base,
                        "__getitem__",
                        session.st().find_module(parent),
                        false,
                        false,
                        true,
                        true,
                        false,
                    ).0;
                    let is_slice = matches!(*sub.slice, Expr::Slice(_));
                    let get_item_symbols = Evaluation::select_getitem_overloads(session, get_item_symbols, is_slice);
                    let has_get_item = !get_item_symbols.is_empty();
                    let mut typed_items: Vec<EvaluationSymbolPtr> = vec![];
                    for get_item in get_item_symbols {
                        let item_bindings = generics::owner_class(session, get_item)
                            .filter(|&owner| generics::may_bind(session, base, owner, base_args.is_some()))
                            .map(|owner| generics::bindings_for(session, base, base_args.as_ref(), owner))
                            .unwrap_or_default();
                        // A method of a stub without type arguments gives no item (see `ensure_evaluations_for_use`).
                        // In a union, or in what a check leaves of one, that of a class without type parameters does
                        // (`str` in `str | list[str]`): the item would else be of a type that is not known. Not in a
                        // `bytes` alone, as a `Binary` field may hold a list.
                        let is_plain = (is_union || is_narrowed)
                            && generics::owner_class(session, get_item)
                                .is_some_and(|owner| !generics::has_type_params(session, owner));
                        let typed = match get_item {
                            SymbolKey::Function(f) => {
                                SyncOdoo::ensure_evaluations_for_use(session, f, !item_bindings.is_empty() || is_plain)
                            }
                            _ => true,
                        };
                        let Some(evaluations) = session.st().evaluations(get_item) else {
                            continue;
                        };
                        for get_item_eval in evaluations.clone() {
                            if let Some(hook) = get_item_eval.symbol.get_symbol_hook.as_ref() {
                                if let Some(Some(value)) = &value {
                                    context.insert(ContextKey::Args, ContextValue::STRING(value.clone()));
                                }
                                let old_range = context.remove(ContextKey::Range);
                                context.insert(ContextKey::Range, ContextValue::RANGE(sub.slice.range()));
                                // the condition may be the check that there is such a model
                                let is_reported = is_in_validation && !is_left_by_check;
                                context.insert(ContextKey::IsInValidation, ContextValue::BOOLEAN(is_reported));
                                let hook_result = (hook.callable)(session, &get_item_eval.symbol, Some(context), &mut diagnostics, Some(parent));
                                if let Some(hook_result) = hook_result {
                                    match hook_result {
                                        EvaluationSymbolPtr::WEAK(ref weak) => {
                                            if !weak.weak.is_expired(session.st()) {
                                                evals.push(Evaluation::eval_from_ptr(&hook_result));
                                            }
                                        },
                                        _ => {
                                            evals.push(Evaluation::eval_from_ptr(&hook_result));
                                        }
                                    }
                                }
                                context.remove(ContextKey::Args);
                                context.remove(ContextKey::IsInValidation);
                                context.insert(ContextKey::Range, old_range.unwrap());
                            }
                            if typed
                                && get_item_eval.symbol.get_symbol_hook.is_none()
                                && get_item_eval.symbol.get_symbol_ptr().has_weak()
                                && !matches!(get_item_eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::SELF(_))
                            {
                                // The item type of a typed container (`list[Item]`, `dict[str, Item]`,
                                // `Sequence[Item]`...), merged over the overloads below.
                                typed_items.extend(generics::substitute(
                                    session,
                                    get_item_eval.symbol.get_symbol_ptr(),
                                    &item_bindings,
                                ));
                            }
                            if let EvaluationSymbolPtr::SELF(_) = get_item_eval.symbol.get_symbol_ptr()
                                && Evaluation::is_index_of_records(
                                    session,
                                    base,
                                    &sub.slice,
                                    parent,
                                    max_infer,
                                    required_dependencies,
                                )
                            {
                                // Evaluate to the base itself
                                // For example for models, since you get the same type of recordset when subscripted
                                evals.push(Evaluation{
                                    symbol: EvaluationSymbol {
                                        sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: base.into(), context: Context::default(), instance: Some(true), is_super: false}),
                                        get_symbol_hook: None,
                                    },
                                    value: None,
                                    range: Some(sub.range())
                                });
                            }
                        }
                    }
                    // Several `__getitem__` overloads, a union, or an unbound type variable: see `merge_alternatives`.
                    for item in generics::merge_alternatives(session, typed_items) {
                        let mut item_eval = Evaluation::eval_from_ptr(&item);
                        item_eval.range = Some(sub.range());
                        evals.push(item_eval);
                    }
                    // `tuple` without type arguments, a slice of `tuple[A, B]`, a `__getitem__` that does not say what it
                    // gives. Not a `list` or a `dict` without them: often the `[]` that is filled later.
                    has_unknown |= evals.len() == first_of_base
                        && (tuple_args.is_some()
                            || generics::is_tuple(session, base)
                            || (has_get_item && !generics::has_type_params(session, base)));
                    has_unknown_base |= evals.len() == first_of_base
                        && (has_get_item || (is_union && generics::may_have_any_member(session, base_ptr)));
                }
                // Overloads (`__getitem__(int)`, implementation) may give the same item twice.
                let mut unique: Vec<Evaluation> = vec![];
                for eval in evals.drain(first_item..) {
                    if !unique.iter().any(|u| u.symbol == eval.symbol) {
                        unique.push(eval);
                    }
                }
                // the type of a parameter without annotation (`def f(x: T) -> tuple[A, int] | tuple[T, int]`, `f(param)[0]`)
                if is_union {
                    unique.retain(|eval| {
                        let item = eval.symbol.get_symbol_ptr();
                        let is_known = !matches!(item.upgrade_weak(session.st()), Some(SymbolKey::Variable(_)))
                            || !SymbolTable::follow_ref(item, session, None, false, false, None, None)
                                .iter()
                                .any(|ptr| matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Variable(_))));
                        has_unknown |= !is_known;
                        is_known
                    });
                }
                // `None` alone says little: often the value at first (`self.pair = (None, None)`), or that of an early
                // `return None, None`, beside others that the server does not find
                if has_none && !has_unknown && unique.iter().all(|eval| matches!(eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::NONE)) {
                    unique.clear();
                }
                // the items of several types are judged as all there are: not when the value itself may be of one more, that
                // is not known (`return given`, `return given.compute()` beside `return record, 1`)
                if is_union && !has_unknown && unique.len() > 1 {
                    has_unknown = has_unknown_base
                        || bases.iter().any(generics::is_beside_unknown_value)
                        || eval_left.iter().any(|left| {
                            let ptr = left.symbol.get_symbol_ptr();
                            generics::is_beside_unknown_value(ptr) || Evaluation::may_be_any(session, ptr, 0)
                        });
                }
                if is_union && !unique.is_empty() && has_unknown {
                    unique.push(Evaluation::eval_from_ptr(&EvaluationSymbolPtr::ANY));
                    is_open = true;
                    is_sure = false;
                }
                if is_open || (unique.len() > 1 && (is_union || has_none)) {
                    let items = unique.iter().map(|eval| eval.symbol.get_symbol_ptr().clone()).collect();
                    unique = generics::union_of_items(session, items, is_open, is_sure)
                        .into_iter()
                        .map(|mut item| {
                            // what the items of a literal hold may change as they do (`self.x["k"][0]`)
                            if left_out.is_some() {
                                generics::open_held(&mut item, is_sure);
                            }
                            let mut eval = Evaluation::eval_from_ptr(&item);
                            eval.range = Some(sub.range());
                            eval
                        })
                        .collect();
                }
                evals.extend(unique);
            },
            ExprOrIdent::Expr(Expr::BinOp(operator)) => {
                // `A | B` in a type: either of them. A subscript may also be an object (`self.env["x"] | other`).
                let mut operands = None;
                if operator.op == ruff_python_ast::Operator::BitOr
                    && (for_annotation
                        || Evaluation::is_type_expr(&operator.left)
                        || Evaluation::is_type_expr(&operator.right)
                        || (Evaluation::may_name_type(&operator.left) && Evaluation::may_name_type(&operator.right)))
                {
                    // `a | b` of names may be an operation on objects: its diagnostics as for one (in validation)
                    let report = is_in_validation
                        || for_annotation
                        || Evaluation::is_type_expr(&operator.left)
                        || Evaluation::is_type_expr(&operator.right);
                    let (left, diags) = Evaluation::eval_from_context(
                        session,
                        &operator.left,
                        parent,
                        max_infer,
                        for_annotation,
                        required_dependencies, context
                    );
                    if report {
                        diagnostics.extend(diags);
                    }
                    let (right, diags) = Evaluation::eval_from_context(
                        session,
                        &operator.right,
                        parent,
                        max_infer,
                        for_annotation,
                        required_dependencies, context
                    );
                    if report {
                        diagnostics.extend(diags);
                    }
                    // a side naming nothing (`"Lator" | None`) leaves the whole unknown, not `None`
                    let mut alternatives: Vec<EvaluationSymbolPtr> = left
                        .iter()
                        .chain(right.iter())
                        .map(|eval| eval.symbol.get_symbol_ptr().clone())
                        .collect();
                    // an object on a side (`records | other`): an operation, not a type
                    let object = !for_annotation
                        && alternatives.iter().any(|ptr| {
                            ptr.has_weak()
                                && ptr.get_weak().instance == Some(true)
                                && matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Class(_)))
                        });
                    // out of an annotation, the classes the names lead to (`int | NewId` with `NewId` imported)
                    if !for_annotation && !object {
                        let mut followed = vec![];
                        for ptr in alternatives.iter() {
                            match ptr {
                                EvaluationSymbolPtr::NONE => followed.push(EvaluationSymbolPtr::NONE),
                                // a type alias is a name of a module or a class, a local variable holds an object
                                ptr if ptr.has_weak()
                                    && matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Variable(variable))
                                        if !matches!(session.st()[variable].parent(), crate::core::symbols::storage::parents::FileContentParent::Function(_))) =>
                                {
                                    followed.extend(SymbolTable::follow_ref(ptr, session, None, false, false, None, None));
                                }
                                // a local variable: no type
                                ptr if ptr.has_weak() && matches!(ptr.upgrade_weak(session.st()), Some(SymbolKey::Variable(_))) => {
                                    followed.push(EvaluationSymbolPtr::ANY);
                                }
                                ptr => followed.push(ptr.clone()),
                            }
                        }
                        alternatives = followed;
                    }
                    let all_types = !object
                        && !left.is_empty()
                        && !right.is_empty()
                        && alternatives.iter().all(|ptr| match ptr {
                            EvaluationSymbolPtr::NONE => true,
                            ptr => ptr.has_weak() && (for_annotation || ptr.get_weak().instance == Some(false)),
                        });
                    if all_types {
                        for ptr in generics::optional_union(session, alternatives) {
                            let mut eval = Evaluation::eval_from_ptr(&ptr);
                            eval.range = Some(operator.range());
                            evals.push(eval);
                        }
                    }
                    operands = Some((left, right, all_types || for_annotation));
                }
                if !matches!(operands, Some((_, _, true))) {
                    let odoo_search = session.sync_odoo.evaluation_search.is_some();
                    // `a + b`, `rec1 | rec2`, `"%s" % x`: the result of `a.__add__(b)`. Each operand is evaluated once
                    // (a chain `a + b + c + ...` would be evaluated again at each level otherwise).
                    let (left, known_right) = match operands {
                        Some((left, right, _)) => (left, Some(right)),
                        None => {
                            let (left, diags) = Evaluation::eval_from_context(
                                session,
                                &operator.left,
                                parent,
                                max_infer,
                                false,
                                required_dependencies, context
                            );
                            if is_in_validation {
                                diagnostics.extend(diags);
                            }
                            (left, None)
                        }
                    };
                    let left_types = Evaluation::operand_types(session, &left, parent, context);
                    // the operators of a recordset and `"%s" % x` give their type whatever the right operand; with an
                    // unknown left one, it tells nothing: evaluated for the checks and the searches only
                    let alone: Option<Vec<EvaluationSymbolPtr>> = left_types.as_ref().and_then(|types| {
                        types
                            .iter()
                            .map(|object| operators::result_without_operand(session, object, operator.op))
                            .collect()
                    });
                    let right = if let Some(right) = known_right {
                        right
                    } else if is_in_validation || odoo_search || (left_types.is_some() && alone.is_none()) {
                        let (right, diags) = Evaluation::eval_from_context(
                            session,
                            &operator.right,
                            parent,
                            max_infer,
                            false,
                            required_dependencies, context
                        );
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                        right
                    } else {
                        vec![]
                    };
                    if is_in_validation {
                        diagnostics.extend(python_validator::check_operation(session, operator, &left, &right, parent, context));
                    }
                    let results = match (left_types, alone) {
                        (_, Some(results)) => results,
                        (Some(left_types), None) => match Evaluation::operand_types(session, &right, parent, context)
                        {
                            Some(right_types) => {
                                let objects = left_types.iter().chain(right_types.iter());
                                Evaluation::ensure_bases_of(session, objects, parent, required_dependencies);
                                operators::results(session, &left_types, operator.op, &right_types).unwrap_or_default()
                            }
                            None => vec![],
                        },
                        (None, None) => vec![],
                    };
                    for result in generics::merge_alternatives(session, results) {
                        let mut eval = Evaluation::eval_from_ptr(&result);
                        eval.range = Some(operator.range());
                        evals.push(eval);
                    }
                }
            },
            ExprOrIdent::Expr(Expr::If(if_expr)) => {
                let (_, diags) = Evaluation::eval_from_context(session, &if_expr.test, parent, max_infer, false, required_dependencies, context);
                diagnostics.extend(diags);
                // Each branch is evaluated where it stands, not where the whole ternary does, so
                // that it sees what its own scope holds there
                let (mut body_evals, diags) = Evaluation::eval_from_context(session, &if_expr.body, parent, &if_expr.body.range().end(), false, required_dependencies, context);
                diagnostics.extend(diags);
                let (mut orelse_evals, diags) = Evaluation::eval_from_context(session, &if_expr.orelse, parent, &if_expr.orelse.range().end(), false, required_dependencies, context);
                diagnostics.extend(diags);
                // `known() if flag else missing()`: what is not known leaves no other trace
                if body_evals.is_empty() || orelse_evals.is_empty() {
                    for eval in body_evals.iter_mut().chain(orelse_evals.iter_mut()) {
                        generics::mark_beside_unknown_value(eval.symbol.get_mut_symbol_ptr());
                    }
                }
                // `items if flag else []`: the empty container says nothing more than the `list[Item]` of the other
                // branch (as `items or []`, see `merge_alternatives`)
                if Evaluation::is_empty_container(&if_expr.orelse)
                    && Evaluation::has_typed_container(session, &body_evals, &orelse_evals, parent)
                {
                    evals.extend(body_evals);
                } else if Evaluation::is_empty_container(&if_expr.body)
                    && Evaluation::has_typed_container(session, &orelse_evals, &body_evals, parent)
                {
                    evals.extend(orelse_evals);
                } else {
                    evals.extend(body_evals.into_iter().chain(orelse_evals));
                }
            },
            ExprOrIdent::Expr(Expr::UnaryOp(unary_operator)) => 'u_op_block: {
                let method = match unary_operator.op {
                    UnaryOp::USub =>  "__neg__",
                    UnaryOp::UAdd =>  "__pos__",
                    UnaryOp::Invert =>  "__invert__",
                    UnaryOp::Not => {
                        // `Not` just uses internal __bool__ or __len__ and always returns bool
                        evals.push(Evaluation {
                            symbol: EvaluationSymbol {
                                sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                                    weak: odoo.get_ts_boolean(),
                                    context: Context::default(),
                                    instance: Some(true),
                                    is_super: false,
                                }),
                                get_symbol_hook: None
                            },
                            value: None,
                            range: Some(unary_operator.range()),
                        });
                        if is_in_validation || odoo.evaluation_search.is_some() { //Still evaluate if we are searching for something
                            let (_, diags) = Evaluation::eval_from_context(session, &unary_operator.operand, parent, max_infer, for_annotation, required_dependencies, context);
                            if is_in_validation {
                                diagnostics.extend(diags);
                            }
                        }
                        break 'u_op_block
                    },
                };
                let (bases, diags) = Evaluation::eval_from_context(session, &unary_operator.operand, parent, max_infer, false, required_dependencies, context);
                diagnostics.extend(diags);
                if is_in_validation {
                    diagnostics.extend(python_validator::check_unary(
                        session, unary_operator, &bases, parent, context));
                }
                for base in bases.into_iter(){
                    let base_sym_weak_eval= base.symbol.get_symbol_weak_transformed(session, Some(context), &mut diagnostics, None);
                    let base_eval_ptrs = SymbolTable::follow_ref(&base_sym_weak_eval, session, Some(context), true, false, None, None);
                    for base_eval_ptr in base_eval_ptrs.iter() {
                        let EvaluationSymbolPtr::WEAK(base_sym_weak_eval) = base_eval_ptr else {continue};
                        let Some(base_sym) = base_sym_weak_eval.weak.upgrade(session.st()) else {continue};
                        let (operator_functions, diags) = SymbolTable::get_member_symbol(session, base_sym, method, module, true, false, true, false, false);
                        diagnostics.extend(diags);
                        for operator_function in operator_functions.into_iter() {
                            for eval in session.st().evaluations(operator_function).unwrap_or(&vec![]).clone() {
                                let eval_ptr = eval.symbol.get_symbol_weak_transformed(session, Some(context), &mut diagnostics, Some(session.st().get_file(parent).unwrap().into()));
                                evals.push(Evaluation {
                                    symbol: EvaluationSymbol {
                                        sym: eval_ptr,
                                        get_symbol_hook: None,
                                    },
                                    value: None,
                                    range: Some(unary_operator.range())
                                });
                            }
                        }
                    }
                }
            },
            ExprOrIdent::Expr(Expr::FString(f_string_expr)) => {
                evals.push(
                    Evaluation {
                        symbol: EvaluationSymbol {
                            sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{
                                weak: odoo.get_ts_string(),
                                context: Context::default(),
                                instance: Some(true),
                                is_super: false,
                            }),
                            get_symbol_hook: None
                        },
                        value: None,
                        range: None,
                    }
                );
                if is_in_validation || odoo.evaluation_search.is_some() {
                    let exprs = f_string_expr
                    .value
                    .iter()
                    .filter_map(|part|if let FStringPartRef::FString(expr) = part {Some(expr)} else {None})
                    .flat_map(|expr| python_utils::interpolated(&expr.elements));
                    for expr in exprs {
                        let (_, diags) = Evaluation::eval_from_context(session, expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                }
            },
            ExprOrIdent::Expr(Expr::TString(t_string_expr)) => {
                if is_in_validation || odoo.evaluation_search.is_some() {
                    let exprs = t_string_expr
                    .value
                    .iter()
                    .flat_map(|expr| python_utils::interpolated(&expr.elements));
                    for expr in exprs {
                        let (_, diags) = Evaluation::eval_from_context(session, expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                }
            },
            ExprOrIdent::Expr(Expr::BoolOp(bool_op_expr)) => {
                // `a or b`: one of the operands (`self.partner_id or self.env.user.partner_id`); `a and b`: the last
                // one, the others are only its value when false, as an empty recordset nothing is done on. Each is
                // evaluated where it stands, as the branches of a ternary, so that it sees the narrowing of the
                // operands before it (`isinstance(x, A) and x`).
                let last = bool_op_expr.values.len() - 1;
                let mut operands = vec![];
                for (index, value) in bool_op_expr.values.iter().enumerate() {
                    let (value_evals, diags) = Evaluation::eval_from_context(
                        session,
                        value,
                        parent,
                        &value.range().end(),
                        false,
                        required_dependencies, context
                    );
                    if is_in_validation {
                        diagnostics.extend(diags);
                    }
                    if index == last || bool_op_expr.op == ruff_python_ast::BoolOp::Or {
                        operands.push((value_evals, index != last));
                    }
                }
                evals = Evaluation::one_of_operands(session, operands, parent, context, bool_op_expr.range());
            },
            ExprOrIdent::Expr(Expr::Compare(compare_expr)) => {
                if is_in_validation || odoo.evaluation_search.is_some() {
                    let (_, diags) = Evaluation::eval_from_context(session, compare_expr.first_operand(), parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    for value in compare_expr.comparators().iter() {
                        let (_, diags) = Evaluation::eval_from_context(session, value, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                    if is_in_validation {
                        diagnostics.extend(python_validator::check_comparison(session, compare_expr, parent, *max_infer));
                        diagnostics.extend(python_validator::check_compared_types(session, compare_expr, parent, context));
                    }
                }
            },
            ExprOrIdent::Expr(Expr::Lambda(lambda_expr)) => {
                let lambda_sym = session.st().get_positioned_symbol(parent, LAMBDA_NAME, &lambda_expr.range);
                if let Some(lambda_sym) = lambda_sym {
                    if is_in_validation || session.sync_odoo.evaluation_search.is_some() {
                        let mut is_validating_steps = false;
                        if is_in_validation && session.st().ready_for_step(lambda_sym.unwrap_buildable_key(), BuildSteps::VALIDATION) {
                            is_validating_steps = true;
                            session.st_mut().set_build_status(lambda_sym.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::IN_PROGRESS);
                        }
                        let (_, diags) = Evaluation::eval_from_context(session, &lambda_expr.body, lambda_sym, &lambda_expr.body.range().start(), false, required_dependencies, context);
                        // evaluated where the lambda stands
                        for default in lambda_expr
                            .parameters
                            .iter()
                            .flat_map(|parameters| parameters.iter())
                            .filter_map(|parameter| parameter.default())
                        {
                            let (_, default_diags) = Evaluation::eval_from_context(
                                session,
                                default,
                                parent,
                                max_infer,
                                false,
                                required_dependencies, context
                            );
                            if is_validating_steps {
                                diagnostics.extend(default_diags);
                            }
                        }
                        if is_validating_steps {
                            session.st_mut().set_build_status(lambda_sym.unwrap_buildable_key(), BuildSteps::VALIDATION, BuildStatus::DONE);
                            diagnostics.extend(diags);
                        }
                    }
                    evals.push(Evaluation::eval_from_symbol(session.st(), lambda_sym, None));
                };
            },
            ExprOrIdent::Expr(Expr::Yield(yield_expr)) => {
                if let Some(ref expr) = yield_expr.value && (is_in_validation || odoo.evaluation_search.is_some()) {
                    let (_, diags) = Evaluation::eval_from_context(session, expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                }
            },
            ExprOrIdent::Expr(Expr::YieldFrom(yield_from_expr)) =>{
                if is_in_validation || odoo.evaluation_search.is_some() {
                    let (_, diags) = Evaluation::eval_from_context(session, &yield_from_expr.value, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                }},
            ExprOrIdent::Expr(Expr::Await(await_expr)) =>{
                let (evaluations, diags) = Evaluation::eval_from_context(session, &await_expr.value, parent, max_infer, false, required_dependencies, context);
                diagnostics.extend(diags);
                for evaluation in evaluations {
                    let ptr = evaluation.symbol.get_symbol(session, Some(context), &mut diagnostics, Some(parent));
                    let mut followed = SymbolTable::follow_ref(&ptr, session, Some(context), false, false, None, None);
                    if followed.is_empty() {
                        followed.push(ptr);
                    }
                    for inner in followed {
                        for awaited in crate::core::python_arch_eval::PythonArchEval::awaited(session, inner) {
                            let mut eval = Evaluation::eval_from_ptr(&awaited);
                            eval.range = Some(await_expr.range());
                            evals.push(eval);
                        }
                    }
                }
            },
            ExprOrIdent::Expr(Expr::Slice(slice_expr)) => {
                if is_in_validation || odoo.evaluation_search.is_some() {
                    if let Some(ref lower_expr) = slice_expr.lower {
                        let (_, diags) = Evaluation::eval_from_context(session, lower_expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                    if let Some(ref upper_expr) = slice_expr.upper {
                        let (_, diags) = Evaluation::eval_from_context(session, upper_expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                    if let Some(ref step_expr) = slice_expr.step {
                        let (_, diags) = Evaluation::eval_from_context(session, step_expr, parent, max_infer, false, required_dependencies, context);
                        if is_in_validation {
                            diagnostics.extend(diags);
                        }
                    }
                }
            },
            ExprOrIdent::Expr(Expr::ListComp(list_comp_expr)) => {
                let args = Evaluation::eval_comprehension(
                    session,
                    list_comp_expr.range,
                    &[&list_comp_expr.elt],
                    &list_comp_expr.generators,
                    parent,
                    max_infer,
                    required_dependencies,
                    &mut diagnostics,
                    is_in_validation,
                    context,
                );
                evals.push(Evaluation::new_list(session.sync_odoo, None, list_comp_expr.range).with_type_args(args));
            },
            ExprOrIdent::Expr(Expr::SetComp(set_comp_expr)) => {
                let args = Evaluation::eval_comprehension(
                    session,
                    set_comp_expr.range,
                    &[&set_comp_expr.elt],
                    &set_comp_expr.generators,
                    parent,
                    max_infer,
                    required_dependencies,
                    &mut diagnostics,
                    is_in_validation,
                    context,
                );
                evals.push(Evaluation::new_set(session.sync_odoo, set_comp_expr.range).with_type_args(args));
            },
            ExprOrIdent::Expr(Expr::Generator(generator_expr)) => {
                let args = Evaluation::eval_comprehension(
                    session,
                    generator_expr.range,
                    &[&generator_expr.elt],
                    &generator_expr.generators,
                    parent,
                    max_infer,
                    required_dependencies,
                    &mut diagnostics,
                    is_in_validation,
                    context,
                );
                // `Generator[Item, None, None]`; nothing when the items are not known, as before
                let items = args.and_then(|args| args.into_iter().next());
                evals.extend(Evaluation::new_generator(session, items, generator_expr.range));
            },
            ExprOrIdent::Expr(Expr::DictComp(dict_comp_expr)) => {
                let key = dict_comp_expr.key.as_deref();
                let elements: Vec<&Expr> = key.into_iter().chain([dict_comp_expr.value.as_ref()]).collect();
                let args = Evaluation::eval_comprehension(
                    session,
                    dict_comp_expr.range,
                    &elements,
                    &dict_comp_expr.generators,
                    parent,
                    max_infer,
                    required_dependencies,
                    &mut diagnostics,
                    is_in_validation,
                    context,
                );
                // `{**a for ...}` is no dict comprehension: a key and a value
                let args = args.filter(|args| args.len() == 2);
                evals.push(Evaluation::new_dict(session.sync_odoo, None, dict_comp_expr.range).with_type_args(args));
            },
            // `*Ts` in a type (`tuple[*Ts]`, `*args: *Ts`): the TypeVarTuple, unpacked
            ExprOrIdent::Expr(Expr::Starred(starred_expr)) if for_annotation => {
                let (unpacked, diags) = Evaluation::eval_from_context(
                    session,
                    &starred_expr.value,
                    parent,
                    max_infer,
                    true,
                    required_dependencies, context
                );
                diagnostics.extend(diags);
                evals.extend(unpacked.iter().map(|eval| {
                    let mut eval = Evaluation::eval_from_ptr(&generics::unpacked(eval.symbol.get_symbol_ptr().clone()));
                    eval.range = Some(starred_expr.range());
                    eval
                }));
            }
            // `*x` is no value of its own: what is checked and searched is `x`
            ExprOrIdent::Expr(Expr::Starred(starred_expr)) => {
                if is_in_validation || session.sync_odoo.evaluation_search.is_some() {
                    let (_, diags) = Evaluation::eval_from_context(
                        session,
                        &starred_expr.value,
                        parent,
                        max_infer,
                        false,
                        required_dependencies, context
                    );
                    if is_in_validation {
                        diagnostics.extend(diags);
                    }
                }
            },
            ExprOrIdent::Expr(Expr::IpyEscapeCommand(_ipy_escape_command_expr)) =>{},
        }
        // the index of a file: every class of a model the expression gives and every name of a model
        if matches!(session.sync_odoo.evaluation_search, Some(ReferenceTarget::Models))
            && !matches!(ast, ExprOrIdent::Expr(Expr::If(_) | Expr::BoolOp(_) | Expr::Named(_)))
        {
            use crate::features::references::ReferenceIndexKey;
            let is_model = |session: &SessionInfo, symbol: SymbolKey| matches!(symbol, SymbolKey::Class(class) if session.st()[class]._model.is_some());
            // in the order of the search without index: of each value, its classes then its string
            let mut classes: Vec<SymbolKey> = vec![];
            for eval in evals.iter() {
                let before = classes.clone();
                if eval.symbol.sym.has_weak() && let Some(weak) = eval.symbol.sym.get_weak().weak.upgrade(session.st()) {
                    let mut found = vec![];
                    if is_model(session, weak) {
                        found.push(weak);
                    }
                    if matches!(ast, ExprOrIdent::Expr(Expr::Name(_) | Expr::Attribute(_))) {
                        for end in SymbolTable::follow_imported_ref(&eval.symbol.sym, session, None) {
                            if let Some(symbol) = end.upgrade_weak(session.st()) && is_model(session, symbol) {
                                found.push(symbol);
                            }
                        }
                    }
                    for class in found {
                        if classes.contains(&class) {
                            continue;
                        }
                        classes.push(class);
                        match ast {
                            ExprOrIdent::Expr(Expr::Attribute(attribute)) => {
                                record_index_hit(session, parent, attribute.attr.range(), Some(attribute.range()), ReferenceIndexKey::Class(class), &[])
                            }
                            _ => record_index_hit(session, parent, ast.range(), None, ReferenceIndexKey::Class(class), &[]),
                        }
                    }
                }
                if let Some(EvaluationValue::CONSTANT(c)) = eval.value.as_ref()
                    && let Expr::StringLiteral(constant) = c.as_ref()
                {
                    let name = crate::oyarn!("{}", constant.value.to_str());
                    if session.model_mgr().get_model_key(&name).is_some() {
                        record_index_hit(session, parent, constant.range, None, ReferenceIndexKey::Model(name), &before);
                    }
                }
            }
        }
        // the index of the members of a name: every symbol of this name the expression gives, where a search for
        // some of them has its reference (see below)
        if let Some(ReferenceTarget::Named(name)) = session.sync_odoo.evaluation_search.as_ref()
            && !matches!(ast, ExprOrIdent::Expr(Expr::If(_) | Expr::BoolOp(_) | Expr::Named(_)))
        {
            let name = name.clone();
            let mut symbols: Vec<SymbolKey> = vec![];
            for eval in evals.iter() {
                if eval.symbol.sym.has_weak() && let Some(weak) = eval.symbol.sym.get_weak().weak.upgrade(session.st())
                    && !(matches!(ast, ExprOrIdent::Expr(Expr::Call(_))) && matches!(weak, SymbolKey::Variable(_)))
                {
                    if session.st().try_name(weak) == Some(&name) && !symbols.contains(&weak) {
                        symbols.push(weak);
                    }
                    if matches!(ast, ExprOrIdent::Expr(Expr::Name(_) | Expr::Attribute(_))) {
                        for end in SymbolTable::follow_imported_ref(&eval.symbol.sym, session, None) {
                            if let Some(symbol) = end.upgrade_weak(session.st())
                                && session.st().try_name(symbol) == Some(&name)
                                && !symbols.contains(&symbol)
                            {
                                symbols.push(symbol);
                            }
                        }
                    }
                }
            }
            if !symbols.is_empty() {
                match ast {
                    ExprOrIdent::Expr(Expr::Attribute(attribute)) => {
                        record_member_hit(session, parent, attribute.attr.range(), Some(attribute.range()), symbols)
                    }
                    _ => record_member_hit(session, parent, ast.range(), None, symbols),
                }
            }
        }
        let evaluation_search = session.sync_odoo.evaluation_search.clone();
        // what one of its parts gives (`a if c else z`, `a or z`, `(x := z)`): the part is the reference
        let of_a_part = matches!(ast, ExprOrIdent::Expr(Expr::If(_) | Expr::BoolOp(_) | Expr::Named(_)));
        if let Some(evaluation_search) = evaluation_search.as_ref().filter(|_| !of_a_part) {
            for eval in evals.iter() {
                if found_one_reference {
                    //if we have multiple matches, it means that that ast can reference it multiple times, but we only want to know if that ast matches or not
                    break;
                }
                // Names and attributes spell the alias, while a call can return one without naming it:
                // `f()` is no reference to the variable `f` returns (a record it returns stands for its model)
                if eval.symbol.sym.has_weak() && let Some(weak) = eval.symbol.sym.get_weak().weak.upgrade(session.st())
                    && !(matches!(ast, ExprOrIdent::Expr(Expr::Call(_))) && matches!(weak, SymbolKey::Variable(_)))
                    && let ReferenceTarget::Symbols(evaluation_search_syms) = evaluation_search
                    && (evaluation_search_syms.contains(&weak)
                        || (matches!(ast, ExprOrIdent::Expr(Expr::Name(_) | Expr::Attribute(_)))
                        && SymbolTable::follow_imported_ref(&eval.symbol.sym, session, None).iter().any(|end_sym|
                            end_sym.upgrade_weak(session.st()).is_some_and(|symbol| evaluation_search_syms.contains(&symbol))))) {
                        // of an attribute, the name itself: `a.x.x` holds two references of `x`, on any number of lines
                        found_one_reference |= match ast {
                            ExprOrIdent::Expr(Expr::Attribute(attribute)) => {
                                record_named_hit(session, parent, attribute.attr.range(), Some(attribute.range()))
                            }
                            _ => record_evaluation_hit(session, parent, ast.range()),
                        };
                    }
                if let Some(value) = eval.value.as_ref()
                    && let EvaluationValue::CONSTANT(c) = value
                        && let Expr::StringLiteral(constant) = c.as_ref() {
                            match evaluation_search {
                                ReferenceTarget::String(evaluation_search_string) => {
                                    if constant.value.to_str() == evaluation_search_string {
                                        found_one_reference |= record_evaluation_hit(session, parent, ast.range());
                                    } else {
                                        // `groups='base.group_user,!module.group'`
                                        use crate::features::ast_utils::AstUtils;
                                        for (group, start) in AstUtils::groups_of(constant.value.to_str()) {
                                            if group == evaluation_search_string
                                                && let Some(range) =
                                                    AstUtils::range_in_file(constant, start, start + group.len())
                                            {
                                                found_one_reference |= record_evaluation_hit(session, parent, range);
                                            }
                                        }
                                    }
                                },
                                ReferenceTarget::Symbols(evaluation_search_syms) => {
                                    if evaluation_search_syms.iter().any(|&sym| matches!(sym, SymbolKey::Class(class_key)
                                        if session.st()[class_key]._model.as_ref().is_some_and(|model_data| model_data.name == constant.value.to_str()))) {
                                            record_evaluation_hit(session, parent, constant.range);
                                        }
                                }
                                ReferenceTarget::Models | ReferenceTarget::Named(_) => {}
                            }
                        }
            }
        }
        AnalyzeAstResult { evaluations: evals, diagnostics }
    }

    /**
     * parameters:
     * object_instance: None if called on nothing, true on an instance, false on a class
     */
    /// `flags_from`: the function whose `staticmethod`/`classmethod` flags apply, the decorated one for a wrapper.
    /// `special_args`: also check the arguments Odoo gives a meaning (domains, values of records);
    /// without it, only how the arguments match the parameters.
    /// `scope`: where the call is, for the types of the values it gives and the runtime checks of optional
    /// modules (`test_guards`).
    /// `mismatched`: set when the arguments do not match the parameters, whether or not that is reported.
    #[allow(clippy::too_many_arguments)]
    fn validate_call_arguments(
        session: &mut SessionInfo,
        function_key: FunctionKey,
        flags_from: FunctionKey,
        expr_call: &ExprCall,
        on_object: Wk<SymbolKey>,
        from_module: Option<ModuleKey>,
        object_instance: Option<bool>,
        special_args: bool,
        scope: Option<SymbolKey>,
        mismatched: &mut bool,
        check_overloaded: bool,
    ) -> Vec<Diag> {
        // found through a base that is one of several classes: another one may be the base at run time
        if let Some(SymbolKey::Class(receiver)) = on_object.upgrade(session.st())
            && ClassSymbol::may_be_another_member(session, receiver, flags_from)
        {
            return vec![];
        }
        let (is_static, is_class_method) = (
            session.st()[flags_from].is_static,
            session.st()[flags_from].is_class_method,
        );
        let function = &session.st()[function_key];
        if function.is_property || FunctionSymbol::is_added_to_class(session.st(), function_key) {
            return vec![];
        }
        // `super().__new__(cls, a, b)` of a named tuple: its fields, not what `tuple` or `object` take
        if session.st()[function_key].name.as_str() == "__new__"
            && let Some(SymbolKey::Class(receiver)) = on_object.upgrade(session.st())
            && constructors::is_named_tuple(session, receiver)
        {
            return vec![];
        }
        if object_instance == Some(true)
            && let Some(receiver) = on_object.upgrade(session.st())
        {
            // `klass.__new__(klass)` with `klass: type` is the `__new__` of the class it holds, not `type.__new__`
            if matches!(function.name.as_str(), "__new__" | "__init__")
                && session.sync_odoo.match_tree_from_any_entry(receiver, (&["builtins"], &["type"]))
            {
                return vec![];
            }
            // `typed_dict.update(key=value)`: the stub only has the form with a mapping
            if function.name.as_str() == "update" && generics::is_typed_dict(session, receiver) {
                return vec![];
            }
        }
        if !check_overloaded && FunctionSymbol::is_func_overloaded(session.st(), function_key) {
            // A `@overload` stub: the call is wrong only when no overload accepts it. In a Python source file
            // the implementation (not decorated) is the signature at run time.
            if session.st()[function_key].is_overloaded {
                let skip_first = !is_static
                    && (object_instance.is_some_and(|x| x)
                        || (object_instance.is_some_and(|x| !x) && is_class_method));
                if generics::overload_accepts_call(session, function_key, &expr_call.arguments, skip_first).unwrap_or(true)
                    || !generics::overloads_surely_reject(session, function_key, &expr_call.arguments, skip_first)
                {
                    return vec![];
                }
            }
        }
        let mut diagnostics = vec![];
        // A wrapper is reported under the name of the function it decorates.
        let function_name = session.st()[flags_from].name.clone();
        // The ORM bases themselves (`BaseModel`, `Model`, `AbstractModel`...) have no `_name`: called on
        // them (`Model.write(record, ...)`, `-> BaseModel`), the model is a record's, unknown here.
        let model = on_object
            .upgrade(session.st())
            .and_then(|on_object| on_object.as_model_symbol_key())
            .filter(|model| {
                model
                    .as_class_key()
                    .is_none_or(|class| session.st()[class]._model.is_some())
            });
        let call = CallSite {
            file: scope.and_then(|scope| session.st().get_file(scope)),
            scope,
            receiver: match expr_call.func.as_ref() {
                Expr::Attribute(method) => Some(&method.value),
                _ => None,
            },
            searches: function_name != "filtered_domain",
        };
        //validate pos args first
        let mut arg_index = 0;
        let mut number_pos_arg = 0;
        let mut pos_only_args = HashSet::default();
        let mut kword_only_args = Vec::new();
        let mut vararg_index = i32::MAX;
        let mut kwarg_index = i32::MAX;
        for (index, arg) in function.args.iter().enumerate() {
            match arg.arg_type {
                ArgumentType::POS_ONLY => {
                    if arg.default_value.is_none() {
                        number_pos_arg += 1;
                        if let Some(arg_symbol) = arg.symbol.upgrade(session.st()) {
                            let func_arg_name = session.st()[arg_symbol].name.to_string();
                            pos_only_args.insert(func_arg_name);
                        }
                    }
                },
                ArgumentType::ARG => {
                    if arg.default_value.is_none() {
                        number_pos_arg += 1;
                    }
                }
                ArgumentType::VARARG => {
                    vararg_index = index as i32;
                },
                ArgumentType::KWORD_ONLY => {
                    kword_only_args.push(arg.clone());
                },
                ArgumentType::KWARG => {
                    kwarg_index = index as i32;
                }
            }
        }
        if !is_static
            && (object_instance.is_some_and(|x| x) || //on instance
             object_instance.is_some_and(|x| !x) && is_class_method) { //on classmethod
                //check that there is at least one positional argument
                let mut pos_arg = false;
                for arg in function.args.iter() {
                    match arg.arg_type {
                        ArgumentType::ARG | ArgumentType::VARARG | ArgumentType::POS_ONLY => {
                            pos_arg = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !pos_arg {
                    *mismatched = true;
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS01007, &[&function_name, &0.to_string(), &1.to_string()], expr_call.range()));
                    return diagnostics;
                }
                arg_index += 1;
            }
        // `*x` of a literal (`*(a, b)`, `*[a]`) gives its elements; of anything else, an unknown
        // number of them. From there on, `arg_index` counts the positional arguments there are
        // at least, and those after it are not matched with a parameter.
        let mut positional_args: Vec<&Expr> = vec![];
        let mut unknown_count = false;
        let mut unknown_from = usize::MAX;
        fn flatten<'e>(arg: &'e Expr, out: &mut Vec<&'e Expr>, unknown_from: &mut usize) {
            match arg {
                Expr::Starred(starred) => match &*starred.value {
                    Expr::Tuple(tuple) => tuple.elts.iter().for_each(|elt| flatten(elt, out, unknown_from)),
                    Expr::List(list) => list.elts.iter().for_each(|elt| flatten(elt, out, unknown_from)),
                    _ => *unknown_from = (*unknown_from).min(out.len()),
                },
                _ => out.push(arg),
            }
        }
        for arg in expr_call.arguments.args.iter() {
            flatten(arg, &mut positional_args, &mut unknown_from);
        }
        for (position, arg) in positional_args.into_iter().enumerate() {
            if position >= unknown_from {
                unknown_count = true;
            }
            //match arg with argument from function
            let function = &session.st()[function_key];
            let function_arg = function.args.get(min(arg_index, vararg_index) as usize);
            if function_arg.is_none() || function_arg.unwrap().arg_type == ArgumentType::KWORD_ONLY || function_arg.unwrap().arg_type == ArgumentType::KWARG {
                *mismatched = true;
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS01007, &[&function_name, &number_pos_arg.to_string(), &(arg_index + 1).to_string()], expr_call.range()));
                return diagnostics;
            }
            if function_arg.unwrap().arg_type != ArgumentType::VARARG && !unknown_count && special_args {
                //positional or arg
                diagnostics.extend(Evaluation::validate_func_arg(
                    session,
                    function_key,
                    &function_arg.unwrap().clone(),
                    arg,
                    model,
                    from_module,
                    call,
                ));
            }
            arg_index += 1;
        }
        unknown_count |= unknown_from != usize::MAX;
        let min_arg_for_kword = arg_index;
        let mut found_pos_arg_with_kw = arg_index;
        let to_skip = min(min_arg_for_kword, vararg_index);
        for arg in expr_call.arguments.keywords.iter() {
            if let Some(arg_identifier) = &arg.arg { //if None, arg is a dictionary of keywords, like in self.func(a, b, **any_kwargs)
                // First, check if the keyword matches a positional-only parameter
                if pos_only_args.contains(&arg_identifier.id.to_string()) {
                    found_pos_arg_with_kw += 1; // We do not want to double report 1011 with 1007
                    *mismatched = true;
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS01011, &[&function_name, &arg_identifier.id], expr_call.range()));
                    continue;
                }
                let mut found_one = false;
                let function = &session.st()[function_key];
                for func_arg in function.args.iter().skip(to_skip as usize).cloned() {
                    let func_arg_name  = session.st().name(func_arg.symbol.upgrade(session.st()).unwrap()).to_string();
                    if func_arg_name == arg_identifier.id {
                        if special_args {
                            diagnostics.extend(Evaluation::validate_func_arg(
                                session,
                                function_key,
                                &func_arg,
                                &arg.value,
                                model,
                                from_module,
                                call,
                            ));
                        }
                        if func_arg.arg_type == ArgumentType::ARG {
                            found_pos_arg_with_kw += 1;
                        } else if func_arg.arg_type == ArgumentType::KWORD_ONLY {
                            kword_only_args.retain(|x| x.symbol != func_arg.symbol);
                        }
                        found_one = true;
                        break;
                    }
                }
                if !found_one
                    && kwarg_index == i32::MAX
                    && (!session.st()[function_key].is_overloaded
                        || !generics::overloads_have_keyword(session, function_key, arg_identifier.id.as_str())
                        // given by position already
                        || session.st()[function_key].args.iter().take(to_skip as usize).any(|arg| {
                            arg.symbol.upgrade(session.st()).is_some_and(|v| session.st().name(v) == arg_identifier.id.as_str())
                        }))
                {
                    *mismatched = true;
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS01008, &[&function_name, &arg_identifier.id], expr_call.range()));
                }
            } else {
                // if arg is None, it means that it is a **arg, which could replace all args (except pos-only args, of which some could have been set already)
                found_pos_arg_with_kw = number_pos_arg - (pos_only_args.len() as i32 - arg_index).max(0);
                kword_only_args.clear();
            }
        }
        // `*x` of unknown length may give the missing ones
        if found_pos_arg_with_kw < number_pos_arg && !unknown_count {
            *mismatched = true;
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01007, &[&function_name, &number_pos_arg.to_string(), &arg_index.to_string()], expr_call.range()));
            return diagnostics;
        }
        let mut kword_only_arg_missing = vec![]; // missing kword_only args without default value
        for kword_only_arg in kword_only_args.iter() {
            if kword_only_arg.default_value.is_none() {
                let name = session.st().name(kword_only_arg.symbol.upgrade(session.st()).unwrap()).clone();
                kword_only_arg_missing.push(name);
            }
        }
        if !kword_only_arg_missing.is_empty() {
            *mismatched = true;
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS01010, &[&kword_only_arg_missing.join(", ")], expr_call.range()));
        }
        diagnostics
    }

    /// The arguments of a call of a value of callable type `Callable[[A, B], R]`: its parameters
    /// are positional only, so as many positional arguments and no keyword. `Callable[..., R]`
    /// and `Callable[P, R]` take anything. Only for a name (a parameter, a variable): an attribute
    /// declared `Callable[...]` in a class is often given a function with defaults by its
    /// subclasses (`guess_mimetype = staticmethod(...)` in the tests of Odoo 20), which the
    /// declaration does not show.
    fn validate_callable_arguments(
        session: &mut SessionInfo,
        callee: &EvaluationSymbolPtr,
        expr_call: &ExprCall,
    ) -> Vec<Diag> {
        let Expr::Name(name) = &*expr_call.func else {
            return vec![];
        };
        let Some(generics::CallableSignature {
            params: generics::CallableParams::Positional(params),
            ..
        }) = generics::signature(callee)
        else {
            return vec![];
        };
        // The parameters of a function behind `P` (`Callable[Concatenate[A, P], R]`) are known by their number only, not
        // by the names a keyword may use.
        if !expr_call.arguments.keywords.is_empty() && params.iter().any(Vec::is_empty) {
            return vec![];
        }
        let expected = params.len();
        let name = name.id.to_string();
        let mut diagnostics = vec![];
        // `*x` of unknown length may give any number of them
        let unknown_count = expr_call.arguments.args.iter().any(
            |arg| matches!(arg, Expr::Starred(starred) if !matches!(&*starred.value, Expr::Tuple(_) | Expr::List(_))),
        );
        let given: usize = expr_call
            .arguments
            .args
            .iter()
            .map(|arg| match arg {
                Expr::Starred(starred) => match &*starred.value {
                    Expr::Tuple(tuple) => tuple.elts.len(),
                    Expr::List(list) => list.elts.len(),
                    _ => 0,
                },
                _ => 1,
            })
            .sum();
        if given > expected
            || (given < expected && !unknown_count && !expr_call.arguments.keywords.iter().any(|k| k.arg.is_none()))
        {
            diagnostics.extend(create_diag(
                session,
                DiagnosticCode::OLS01007,
                &[&name, &expected.to_string(), &given.to_string()],
                expr_call.range(),
            ));
        }
        for keyword in expr_call.arguments.keywords.iter() {
            if let Some(arg) = &keyword.arg {
                diagnostics.extend(create_diag(
                    session,
                    DiagnosticCode::OLS01008,
                    &[&name, arg.id.as_str()],
                    expr_call.range(),
                ));
            }
        }
        diagnostics
    }

    /// Several functions behind the called value (`a = f if c else g; a(x)`): those the arguments
    /// do not fit, when they fit another one. Their results are not results of the call.
    /// The candidates of a call of a model method that the method called at run time overrides, by their index: a
    /// definition on another model (`base`, a mixin, `BaseModel`) when the model of the receiver defines it, and of
    /// two definitions on the model of the receiver, the one of a module the module of the other depends on (of each
    /// receiver apart: `env['a'] if c else env['b']` overrides nothing; by the `depends` of the manifests only: a
    /// module installed with another one, `auto_install`, does not come before it). They take no part in the
    /// comparison of the candidates (OLS01009): `IrConfigParameter.init(self, force=False)` overrides
    /// `BaseModel.init(self)`.
    fn overridden_model_methods(session: &mut SessionInfo, candidates: &[EvaluationSymbolPtr]) -> HashSet<usize> {
        struct Definition {
            index: usize,
            /// The model of the receiver it is called on; none for a record of an unknown one (`BaseModel`), which the
            /// others tell.
            receiver: Option<OYarn>,
            model: Option<OYarn>,
            module: Option<ModuleKey>,
        }
        let mut definitions = vec![];
        for (index, candidate) in candidates.iter().enumerate() {
            let EvaluationSymbolPtr::WEAK(weak) = candidate else {
                return HashSet::default();
            };
            let Some(SymbolKey::Function(f)) = weak.weak.upgrade(session.st()) else {
                return HashSet::default();
            };
            let Some(SymbolKey::Class(class)) = session.st().get_in_parents(f.into(), &[SymType::CLASS], true) else {
                return HashSet::default();
            };
            let receiver = match weak.context.get(ContextKey::BaseAttr) {
                Some(ContextValue::SYMBOL(receiver)) => match receiver.upgrade(session.st()) {
                    Some(SymbolKey::Class(receiver)) => {
                        session.st()[receiver]._model.as_ref().map(|model| model.name.clone())
                    }
                    _ => None,
                },
                _ => None,
            };
            definitions.push(Definition {
                index,
                receiver,
                model: session.st()[class]._model.as_ref().map(|model| model.name.clone()),
                module: session.st().find_module(f),
            });
        }
        let own = |definition: &Definition| definition.receiver.is_some() && definition.model == definition.receiver;
        let mut overridden = HashSet::default();
        for definition in definitions.iter() {
            let is_overridden = definitions.iter().any(|other| other.index != definition.index && own(other)
                && (definition.receiver.is_none() || other.receiver == definition.receiver) && (
                !own(definition)
                || matches!((definition.module, other.module),
                    (Some(module), Some(other_module)) if module != other_module
                        && crate::core::symbols::ModuleSymbol::depends_on(
                            session.st(), other_module, &session.st()[module].dir_name))
            ));
            if is_overridden {
                overridden.insert(definition.index);
            }
        }
        overridden
    }

    /// The candidates of a call that Python never reaches because the MRO of the receiver hides them: a method of a
    /// class that another candidate's class inherits, when both are found through the same receiver
    /// (`FakeDatetime(datetime, FakeDate)`: `date.replace` is behind `datetime.replace`, as `datetime` inherits `date`).
    /// The lookup merges the bases, so both are candidates; the hidden one takes no part in the comparison of the
    /// candidates (OLS01009) and gives no result. Classes of a model are left to `overridden_model_methods`.
    fn shadowed_base_methods(session: &mut SessionInfo, candidates: &[EvaluationSymbolPtr]) -> HashSet<usize> {
        // (index, owner class, receiver class)
        let mut definitions: Vec<(usize, ClassKey, ClassKey)> = vec![];
        for (index, candidate) in candidates.iter().enumerate() {
            let EvaluationSymbolPtr::WEAK(weak) = candidate else {
                continue;
            };
            let Some(SymbolKey::Function(f)) = weak.weak.upgrade(session.st()) else {
                continue;
            };
            let Some(SymbolKey::Class(owner)) = session.st().get_in_parents(f.into(), &[SymType::CLASS], true) else {
                continue;
            };
            if session.st()[owner]._model.is_some() {
                continue;
            }
            let Some(ContextValue::SYMBOL(receiver)) = weak.context.get(ContextKey::BaseAttr) else {
                continue;
            };
            let Some(SymbolKey::Class(receiver)) = receiver.upgrade(session.st()) else {
                continue;
            };
            definitions.push((index, owner, receiver));
        }
        let mut shadowed = HashSet::default();
        if definitions.len() < 2 {
            return shadowed;
        }
        for &(index, owner, receiver) in definitions.iter() {
            for &(other_index, other_owner, other_receiver) in definitions.iter() {
                if other_index != index
                    && other_owner != owner
                    && other_receiver == receiver
                    && ClassSymbol::inherits(session, other_owner, owner, &mut None)
                {
                    shadowed.insert(index);
                    break;
                }
            }
        }
        shadowed
    }

    /// `BaseModel.mapped` for a call with a path (`mapped("partner_id")`) of a model's own `mapped`: the override ends with
    /// `super().mapped(func)`, which tells nothing, and what it returns before that is for a special case.
    fn overridden_mapped(session: &mut SessionInfo, function: FunctionKey, call: &ExprCall) -> Option<FunctionKey> {
        if session.st()[function].name != "mapped" || !matches!(call.arguments.args.first(), Some(Expr::StringLiteral(_))) {
            return None;
        }
        let Some(SymbolKey::Class(owner)) = generics::owner_class(session, function.into()) else { return None };
        session.st()[owner]._model.as_ref()?;
        let base = crate::core::python_arch_eval_hooks::get_base_model_symbol(session.sync_odoo)?;
        let (members, _) = SymbolTable::get_member_symbol(session, base, "mapped", None, true, false, true, false, false);
        members.into_iter().find_map(|member| match member {
            SymbolKey::Function(function) => Some(function),
            _ => None,
        })
    }

    /// The result of a call of an overloaded `function` whose hook gave nothing (`BaseModel.mapped(lambda ...)`,
    /// `Environment.ref(xml_id)` of an unknown record): what the `@overload` stubs of the call annotate
    /// (`list[Any] | BaseModel`, `BaseModel`, `BaseModel | None`). The overloads that fit the call are taken, minus
    /// the implementation (it has the hook); a type variable of a result is bound to `typing.Any`, as `list[Any]` of
    /// the stub for a field name gives, so that the overloads give the same type and `merge_alternatives` keeps one.
    /// Empty when no stub is left (the result stays `Any`).
    fn overload_fallback_results(
        session: &mut SessionInfo,
        function: FunctionKey,
        call: &ExprCall,
        on_object: bool,
        receiver: Option<SymbolKey>,
    ) -> Vec<EvaluationSymbolPtr> {
        fn type_vars(session: &SessionInfo, ptr: &EvaluationSymbolPtr, out: &mut Vec<Wk<SymbolKey>>) {
            if let Some(var) = generics::type_var_of(session, ptr) {
                if !out.contains(&var) {
                    out.push(var);
                }
            } else if let Some(args) = generics::type_args(ptr) {
                args.iter().flatten().for_each(|arg| type_vars(session, arg, out));
            }
        }
        fn find_any(session: &SessionInfo, ptr: &EvaluationSymbolPtr) -> Option<EvaluationSymbolPtr> {
            if generics::is_any(session, ptr) {
                return Some(ptr.clone());
            }
            generics::type_args(ptr)?.iter().flatten().find_map(|arg| find_any(session, arg))
        }
        let stubs: Vec<FunctionKey> = generics::select_call_overloads(session, function, &call.arguments, on_object)
            .into_iter()
            .filter(|&stub| !session.st()[stub].evaluations.iter().any(|eval| eval.symbol.get_symbol_hook.is_some()))
            .collect();
        let mut all: Vec<EvaluationSymbolPtr> = vec![];
        for stub in stubs {
            SyncOdoo::ensure_func_evaluations(session, stub);
            for eval in session.st()[stub].evaluations.clone() {
                let mut ptr = eval.symbol.get_symbol_ptr().clone();
                if let Some(receiver) = receiver {
                    ptr = generics::replace_self_args(ptr, &generics::weak(receiver, Some(true)));
                }
                // an import of the stub (`BaseModel`) is followed here: `follow_ref` would else queue it behind `None`,
                // which is final, and show `None | BaseModel`, not the order of the annotation
                all.extend(SymbolTable::follow_ref(&ptr, session, None, false, false, None, None));
            }
        }
        let mut vars = vec![];
        all.iter().for_each(|ptr| type_vars(session, ptr, &mut vars));
        if !vars.is_empty() {
            match all.iter().find_map(|ptr| find_any(session, ptr)) {
                Some(any) => {
                    let bindings: generics::Bindings = vars.into_iter().map(|var| (var, vec![any.clone()])).collect();
                    all = generics::substitute_all(session, &all, &bindings);
                }
                // no `Any` to bind to: a result with a type variable says nothing
                None => all.retain(|ptr| {
                    let mut left = vec![];
                    type_vars(session, ptr, &mut left);
                    left.is_empty()
                }),
            }
        }
        generics::merge_alternatives(session, all)
    }

    fn unfit_function_candidates(
        session: &mut SessionInfo,
        candidates: &[EvaluationSymbolPtr],
        expr_call: &ExprCall,
        shadowed: &HashSet<usize>,
    ) -> HashSet<usize> {
        let functions: Vec<(usize, FunctionKey, FunctionKey, Option<bool>)> = candidates
            .iter()
            .enumerate()
            .filter_map(|(index, ptr)| {
                if shadowed.contains(&index) {
                    return None;
                }
                let EvaluationSymbolPtr::WEAK(weak) = ptr else {
                    return None;
                };
                let Some(SymbolKey::Function(f)) = weak.weak.upgrade(session.st()) else {
                    return None;
                };
                let checked = match session.st()[f].decorated.as_deref() {
                    // not checked at all (see `decorators`)
                    Some(Decorated::Loose(_)) => return None,
                    Some(Decorated::Wrapper(g)) => match g.upgrade(session.st()) {
                        Some(SymbolKey::Function(g)) => g,
                        _ => f,
                    },
                    _ => f,
                };
                Some((
                    index,
                    checked,
                    f,
                    weak.context.get(ContextKey::IsAttrOfInstance).map(|v| v.as_bool()),
                ))
            })
            .collect();
        if functions.len() < 2 {
            return HashSet::default();
        }
        let fits: Vec<(usize, bool)> = functions
            .into_iter()
            .map(|(index, checked, f, on_instance)| {
                // not by the diagnostics: they may be disabled
                let mut mismatched = false;
                Evaluation::validate_call_arguments(
                    session,
                    checked,
                    f,
                    expr_call,
                    Wk::null(),
                    None,
                    on_instance,
                    false,
                    None,
                    &mut mismatched,
                    false,
                );
                (index, !mismatched)
            })
            .collect();
        if !fits.iter().any(|(_, fit)| *fit) {
            return HashSet::default();
        }
        fits.into_iter()
            .filter(|(_, fit)| !fit)
            .map(|(index, _)| index)
            .collect()
    }

    /// The classes that the methods `candidates` are called on, when they are several types of a union; else empty.
    fn union_receivers(candidates: &[EvaluationSymbolPtr]) -> Vec<Wk<SymbolKey>> {
        let mut receivers = vec![];
        if candidates.iter().any(generics::is_union_alternative) {
            for candidate in candidates.iter().filter(|candidate| candidate.has_weak()) {
                if let Some(ContextValue::SYMBOL(receiver)) = candidate.get_weak().context.get(ContextKey::BaseAttr)
                    && !receivers.contains(receiver)
                {
                    receivers.push(*receiver);
                }
            }
        }
        if receivers.len() > 1 { receivers } else { vec![] }
    }

    /// Whether `candidates`, what is called, are of several types of a union: other classes, or one with other type arguments
    /// (`list[A] | list[B]`). Several methods of one type (a model that is extended) are not.
    fn is_of_several_types(session: &SessionInfo, candidates: &[EvaluationSymbolPtr]) -> bool {
        if !candidates.iter().any(generics::is_union_alternative) {
            return false;
        }
        let of_receiver = |candidate: &EvaluationSymbolPtr, key: ContextKey| candidate.get_weak().context.get(key).cloned();
        let is_method = |candidate: &EvaluationSymbolPtr| of_receiver(candidate, ContextKey::BaseAttr).is_some();
        let mut candidates = candidates.iter().filter(|candidate| candidate.has_weak());
        let Some(first) = candidates.next() else { return false };
        candidates.any(|other| match is_method(first) && is_method(other) {
            true => [ContextKey::BaseAttr, ContextKey::ReceiverTypeArgs]
                .into_iter()
                .any(|key| of_receiver(first, key) != of_receiver(other, key)),
            // a class, an object with `__call__`
            false => !generics::is_same_type(session, first, other),
        })
    }

    /// Of the diagnostics of the arguments of a call on each of `receivers`, those that all of them give at the same place:
    /// the value is of one of them. Told as for the first one.
    fn reported_by_all(receivers: &[Wk<SymbolKey>], diagnostics: Vec<(Wk<SymbolKey>, Vec<Diag>)>) -> Vec<Diag> {
        let Some(first) = receivers.first() else { return vec![] };
        let is_reported = |receiver: &Wk<SymbolKey>, diag: &Diag| {
            diagnostics
                .iter()
                .filter(|(other, _)| other == receiver)
                .flat_map(|(_, diags)| diags)
                .any(|other| other.code() == diag.code() && other.range() == diag.range())
        };
        diagnostics
            .iter()
            .filter(|(receiver, _)| receiver == first)
            .flat_map(|(_, diags)| diags)
            .filter(|diag| receivers.iter().all(|receiver| is_reported(receiver, diag)))
            .cloned()
            .collect()
    }

    /// Whether `diag` says that the arguments of a call do not match the parameters.
    fn is_arity_diag(diag: &Diag) -> bool {
        matches!(diag.code(), "OLS01007" | "OLS01008" | "OLS01010" | "OLS01011")
    }

    fn process_argument_diagnostics(session: &SessionInfo, expr_call: &ExprCall, diagnostics: Vec<Vec<Diag>>, eval_count: usize) -> Vec<Diag> {
        let mut filtered_diagnostics = vec![];
        //iter through diagnostics and check that each evaluation has the same amount of diagnostics with code OLS01007 or OLS01008 or OLS01010
        let all_same_issues = diagnostics.iter().fold_while(None, |acc, diags| {
            let new_count = diags.iter().filter(|d| Self::is_arity_diag(d)).count() as i32;
            match acc {
                None => Continue(Some(new_count)),
                Some(count) => {
                    if count == new_count {
                        Continue(Some(count))
                    } else {
                        Done(Some(-1))
                    }
                }
            }
        }).into_inner();
        match all_same_issues {
            Some(-1) => {
                filtered_diagnostics.extend(create_diag(session, DiagnosticCode::OLS01009, &[], expr_call.range()));
            },
            Some(_count) => {
                filtered_diagnostics.extend(diagnostics[0].iter().filter(|d| Self::is_arity_diag(d)).cloned().collect::<Vec<Diag>>());
            },
            None => {}
        }
        // the type of an argument is told only when it is matched with its parameter, and by every candidate alike
        let is_arity_wrong = diagnostics.iter().flatten().any(Self::is_arity_diag);
        let type_errors: Vec<Diag> = match diagnostics.split_first() {
            Some((first, others)) if !is_arity_wrong => {
                let is_type_error = |diag: &&Diag| diag.code() == DiagnosticCode::OLS01017.to_string();
                first
                    .iter()
                    .filter(is_type_error)
                    .filter(|diag| others.iter().all(|other| other.iter().filter(is_type_error).any(|same| same.range() == diag.range())))
                    .cloned()
                    .collect()
            }
            _ => vec![],
        };
        filtered_diagnostics.extend(type_errors);
        let diagnostics = diagnostics
            .into_iter()
            .map(|diags| diags.into_iter().filter(|diag| diag.code() != DiagnosticCode::OLS01017.to_string()).collect::<Vec<_>>());
        // // we add the rest of the diagnostics as is; a field missing on one model of a union of models is a
        // warning (another model may accept it), not an error
        let union_of_models = eval_count > 1;
        let diagnostics: Vec<Vec<Diag>> = diagnostics.collect();
        // the values in a variable may be those of one of the models only: `if a: Model = ...; vals = {...}`
        let is_of_all = |diag: &Diag| {
            expr_call.range().contains_range(diag.range())
                || diagnostics.iter().all(|other| other.iter().any(|same| same.range() == diag.range()))
        };
        for eval_diag in diagnostics.clone() {
            filtered_diagnostics.extend(eval_diag.into_iter().filter(|d| !Self::is_arity_diag(d) && is_of_all(d)).map(|diag| {
                if union_of_models && matches!(diag.code(), "OLS03011" | "OLS03014") {
                    diag.with_severity(lsp_types::DiagnosticSeverity::WARNING)
                } else {
                    diag
                }
            }));
        }
        filtered_diagnostics
    }

    /// `part`: whether `value` is all that the method gets, or a piece of it, whose operators may join what is elsewhere.
    /// `call`: where the domain is, for the runtime checks of optional modules and of models (`test_guards`,
    /// `model_names`).
    pub(crate) fn validate_domain(
        session: &mut SessionInfo,
        model: Option<ModelSymbolKey>,
        from_module: Option<ModuleKey>,
        value: &Expr,
        call: CallSite,
        part: DomainPart,
    ) -> Vec<Diag> {
        let mut diagnostics = vec![];
        let is_whole = matches!(part, DomainPart::Whole);
        let follow = match part {
            DomainPart::Whole => 3,
            DomainPart::Part(follow) => follow,
        };
        // the domains `value` is made of
        let mut parts: Vec<&Expr> = vec![];
        match value {
            Expr::BinOp(operation) if matches!(operation.op, Operator::Add | Operator::BitAnd | Operator::BitOr) => {
                parts.extend([&*operation.left, &*operation.right]);
            }
            Expr::BoolOp(operation) => parts.extend(&operation.values),
            Expr::If(ternary) => parts.extend([&*ternary.body, &*ternary.orelse]),
            Expr::Named(named) => parts.push(&named.value),
            Expr::Starred(starred) => parts.push(&starred.value),
            Expr::UnaryOp(operation) if operation.op == UnaryOp::Invert => parts.push(&operation.operand),
            Expr::Call(domain_call) => match AstUtils::domain_call(domain_call) {
                Some(DomainCall::Domain) => match &domain_call.arguments.args[..] {
                    [domain] => parts.push(domain),
                    [field, operator, compared] => Evaluation::validate_tuple_search_domain(
                        session, model, from_module, call, field, operator, compared, &mut diagnostics),
                    _ => {}
                },
                Some(DomainCall::Operator) => match domain_call.arguments.args.first() {
                    Some(Expr::List(list)) => parts.extend(&list.elts),
                    Some(Expr::Tuple(tuple)) => parts.extend(&tuple.elts),
                    _ => {}
                },
                None => {}
            },
            Expr::Name(name) => {
                if follow > 0
                    && let Some(variable) = call.file.and_then(|file| python_validator::literal_variable(session, file, name))
                {
                    let part = DomainPart::Part(follow - 1);
                    for value in &variable.values {
                        diagnostics.extend(Evaluation::validate_domain(session, model, from_module, value, call, part));
                    }
                    for item in &variable.items {
                        if let Expr::Tuple(ExprTuple { elts, .. }) | Expr::List(ExprList { elts, .. }) = item
                            && let [field, operator, compared] = &elts[..]
                        {
                            Evaluation::validate_tuple_search_domain(
                                session, model, from_module, call, field, operator, compared, &mut diagnostics);
                        }
                    }
                }
                return diagnostics;
            }
            _ => {}
        }
        if !parts.is_empty() {
            for value in parts {
                let part = DomainPart::Part(follow);
                diagnostics.extend(Evaluation::validate_domain(session, model, from_module, value, call, part));
            }
            return diagnostics;
        }
        if value.is_literal_expr() {
            if !is_whole {
                return diagnostics;
            }
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03006, &[], value.range()));
            return diagnostics;
        }
        // a list or a tuple of domain components (`normalize_domain`, `Domain()`): `()` is the empty domain
        let elts = match value {
            Expr::List(list) => &list.elts,
            // a leaf not wrapped in a list (`('name', '=', 1)`) is not a domain
            Expr::Tuple(tuple)
                if tuple.elts.iter().any(|elt| {
                    elt.is_literal_expr()
                        && !elt
                            .as_string_literal_expr()
                            .is_some_and(|s| matches!(s.value.to_str(), "&" | "|" | "!"))
                }) =>
            {
                if is_whole {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03006, &[], value.range()));
                }
                return diagnostics;
            }
            Expr::Tuple(tuple) => &tuple.elts,
            _ => return diagnostics,
        };
        /*let from_module = None;
        let model = None;
        let domain = None;*/
        let mut need_tuple = 0;
        // an item that is not a literal (`*other_domain`, a variable) may give any number of operands
        let mut operands_known = true;
        for item in elts.iter() {
            match item {
                Expr::Tuple(t) => {
                    need_tuple = max(need_tuple - 1, 0);
                    if t.elts.len() != 3 {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03007, &[], t.range()));
                    } else {
                        Evaluation::validate_tuple_search_domain(
                            session,
                            model,
                            from_module,
                            call,
                            &t.elts[0],
                            &t.elts[1],
                            &t.elts[2],
                            &mut diagnostics,
                        );
                    }
                },
                Expr::List(l) => {
                    need_tuple = max(need_tuple - 1, 0);
                    if l.elts.len() != 3 {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03007, &[], l.range()));
                    } else {
                        Evaluation::validate_tuple_search_domain(
                            session,
                            model,
                            from_module,
                            call,
                            &l.elts[0],
                            &l.elts[1],
                            &l.elts[2],
                            &mut diagnostics,
                        );
                    }
                },
                Expr::StringLiteral(s) => {
                    match s.value.to_str() {
                        "&" | "|" => {
                            if need_tuple == 0 {
                                need_tuple = 1;
                            }
                            need_tuple += 1;
                        },
                        "!"  => {
                            if need_tuple == 0 {
                                need_tuple = 1;
                            }
                        }
                        _ => {
                            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03008, &[], s.range()));
                        }
                    }
                },
                _ => {
                    operands_known = false;
                }
            }
        }
        if need_tuple > 0 && operands_known && is_whole {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03010, &[], value.range()));
        }
        diagnostics
    }

    /// The rest of a domain path from the `Properties` field at `index`: one property name, as
    /// Odoo requires (`expression.py` up to 18.0, `parse_field_expr` and
    /// `check_property_field_value_name` after), and before 18.1 an operator it supports.
    fn validate_property_path(
        session: &mut SessionInfo,
        path: &[&str],
        index: usize,
        operator: &Expr,
        range: TextRange,
        diagnostics: &mut Vec<Diag>,
    ) {
        let field = path[..=index].join(".");
        let rest = &path[index + 1..];
        let message = if rest.len() != 1 {
            Some(format!(
                "the Properties field '{field}' is followed by the name of one property, as in '{field}.my_property'"
            ))
        } else if rest[0].is_empty()
            || rest[0].len() > 512
            || !rest[0]
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            Some(format!(
                "'{}' is not a property name: only lowercase letters, digits and '_'",
                rest[0]
            ))
        } else if session.sync_odoo.version < (18, 1)
            && let Expr::StringLiteral(operator) = operator
            && ![
                "=",
                "!=",
                ">",
                ">=",
                "<",
                "<=",
                "in",
                "not in",
                "like",
                "ilike",
                "not like",
                "not ilike",
            ]
            .contains(&operator.value.to_str())
        {
            Some(format!(
                "operator '{}' is not supported on a property",
                operator.value.to_str()
            ))
        } else {
            None
        };
        if let Some(message) = message {
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS03030, &[&message], range));
        }
    }

    fn validate_tuple_search_domain(
        session: &mut SessionInfo,
        model: Option<ModelSymbolKey>,
        from_module: Option<ModuleKey>,
        call: CallSite,
        elt1: &Expr,
        elt2: &Expr,
        elt3: &Expr,
        diagnostics: &mut Vec<Diag>,
    ) {
        //parameter 2
        let mut access_op = false;
        if let Expr::StringLiteral(s) = elt2 {
            match s.value.to_str() {
                "=" | "!=" | ">" | ">=" | "<" | "<=" | "=?" | "=like" | "like" | "not like" | "ilike" |
                "not ilike" | "=ilike" | "in" | "not in" | "child_of" | "parent_of" | "any" | "not any" => {},
                // the same without the access rights of the comodel
                "any!" | "not any!" if session.sync_odoo.version >= (19, 0) => {},
                "not =like" | "not =ilike" if session.sync_odoo.version >= (18, 2) => {},
                "access" => {
                    if session.sync_odoo.version < (19, 3) {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03025, &[], s.range()));
                    } else {
                        access_op = true;
                    }
                }
                _ => {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03009, &[], s.range()));
                }
            }
        }
        //parameter 1
        if let Some(model) = model // without the model, only the structure is validated
            && let Expr::StringLiteral(s) = elt1 {
            let value = s.value.to_str();
            let mut date_mode = false;
            let mut deep_field_walker = DeepFieldEvalWalker::new(model.into(), from_module);
            let split_expr = value.split(".").collect::<Vec<_>>();
            'split_name: for (index, field_name) in split_expr.iter().enumerate() {
                if date_mode {
                    if !["year_number", "quarter_number", "month_number", "iso_week_number", "day_of_week", "day_of_month", "day_of_year", "hour_number", "minute_number", "second_number"].contains(field_name) {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03012, &[], s.range()));
                    }
                    date_mode = false;
                    continue;
                }
                let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03013, &[], s.range()));
                    break;
                };
                let field_symbols =
                    deep_field_walker.get_model_fields(session, base_symbol, field_name);
                if field_symbols.is_empty() {
                    if crate::core::odoo::may_be_added_field(session, base_symbol, field_name)
                        || crate::core::odoo::is_field_of_some_model(session, base_symbol, field_name)
                        // a field of an optional module, used behind a runtime check of that module
                        // or the records are of another model, from which the path goes elsewhere
                        || base_symbol.as_model_symbol_key().is_some_and(|base_model| {
                            let position = s.range().start();
                            if index > 0 && python_validator::is_checked_other_model(session, model, call, position) {
                                return true;
                            }
                            let call = CallSite { receiver: call.receiver.filter(|_| index == 0), ..call };
                            python_validator::guarded_field(
                                session, base_model, from_module, call, None, field_name, position)
                        })
                    {
                        break;
                    }
                    let fields = SymbolTable::all_fields(base_symbol, session, from_module);
                    let fields: Vec<String> = fields.into_keys().map(|f| f.to_string()).collect();
                    diagnostics.extend(create_diag(
                        session,
                        DiagnosticCode::OLS03011,
                        &[field_name, &session.st().repr(base_symbol)],
                        s.range()
                    ).map(|d| d.with_suggestions(field_name, fields)));
                    break;
                }
                if index == split_expr.len() - 1
                    && let Some(base_model) = base_symbol.as_model_symbol_key()
                {
                    let selected = python_validator::check_searched(session, base_model, field_name, elt2, elt3);
                    if selected.is_empty() && let Some(scope) = call.scope {
                        diagnostics.extend(python_validator::check_compared_value(
                            session, base_model, from_module, field_name, elt2, elt3, scope, call.searches));
                    }
                    diagnostics.extend(selected);
                    // `("line_ids", "any", [("qty", ">", 1)])`: a domain on the comodel
                    if matches!(elt2, Expr::StringLiteral(operator) if matches!(operator.value.to_str(), "any" | "not any" | "any!" | "not any!"))
                        && let Some(comodel) = deep_field_walker.get_model_symbol(session).and_then(|comodel| comodel.as_model_symbol_key())
                    {
                        let call = CallSite { receiver: None, ..call };
                        diagnostics.extend(Evaluation::validate_domain(
                            session, Some(comodel), from_module, elt3, call, DomainPart::Part(3)));
                    }
                }
                let mut access_field_valid = *field_name == "id";
                for symbol in field_symbols {
                    match symbol {
                        SymbolKey::Variable(_) => {
                            if SymbolTable::is_specific_field(session, symbol, &["Properties"]) {
                                // the properties are defined at runtime: only the form of the path is checked
                                let range = s.range();
                                Evaluation::validate_property_path(
                                    session, &split_expr, index, elt2, range, diagnostics);
                                break 'split_name
                            }
                            if SymbolTable::is_specific_field(session, symbol, &["Date", "Datetime"]) {
                                date_mode = true;
                            } else if !access_field_valid
                                && index == split_expr.len() - 1
                                && access_op
                                && SymbolTable::is_specific_field(session, symbol, &["Many2one"])
                            {
                                access_field_valid = true;
                            }
                        }
                        SymbolKey::XmlRecord(key) => {
                            let Some(ttype) =
                                session.st()[key].get_field_text(XmlFieldName::Type, session.st())
                            else {
                                continue;
                            };
                            if ttype.as_str() == "properties" {
                                Evaluation::validate_property_path(
                                    session,
                                    &split_expr,
                                    index,
                                    elt2,
                                    s.range(),
                                    diagnostics,
                                );
                                break 'split_name;
                            }
                            if ["date", "datetime"].contains(&ttype.as_str()) {
                                date_mode = true;
                            } else if !access_field_valid
                                && index == split_expr.len() - 1
                                && access_op
                                && matches!(ttype.as_str(), "many2one")
                            {
                                access_field_valid = true;
                            }
                        }
                        _ => {}
                    }
                }
                if index == split_expr.len() - 1 && access_op && !date_mode && !access_field_valid {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03027, &[], s.range()));
                }
            }
        }
        if access_op
          && let Expr::StringLiteral(str_expr) = elt3
          && !ACCESS_OPERATOR_OPTIONS.contains(&str_expr.value.to_str()) {
              diagnostics.extend(create_diag(session, DiagnosticCode::OLS03026, &[], str_expr.range()))
          }
    }

    /// Diagnostics of the argument `arg` given to `function_arg` of `function_key`, when called on `model`.
    fn validate_func_arg(
        session: &mut SessionInfo<'_>,
        function_key: FunctionKey,
        function_arg: &Argument,
        arg: &Expr,
        model: Option<ModelSymbolKey>,
        from_module: Option<ModuleKey>,
        call: CallSite,
    ) -> Vec<Diag> {
        let param = function_arg.symbol.upgrade(session.st());
        match SpecialArg::classify_call_argument(session, function_key.into(), param, None) {
            Some(SpecialArg::Domain) => Evaluation::validate_domain(session, model, from_module, arg, call, DomainPart::Whole),
            Some(SpecialArg::Order) => {
                python_validator::validate_order_arg(session, model, from_module, arg)
            }
            Some(special_arg @ (SpecialArg::RecordValuesList | SpecialArg::RecordValues)) => {
                let method = session.st()[function_key].name.clone();
                python_validator::validate_record_values_arg(
                    session,
                    special_arg,
                    model,
                    from_module,
                    &method,
                    arg,
                    call,
                )
            }
            // Field class parameters are not validated here
            Some(SpecialArg::Field(_)) => vec![],
            None => match crate::features::features_utils::RecordsetArg::classify(session, function_key.into(), param, 0, None) {
                Some(crate::features::features_utils::RecordsetArg::Order) => python_validator::validate_sorted_key(session, model, from_module, call, arg),
                Some(kind) => {
                    let (Some(model), Some(param)) = (model, param) else { return vec![] };
                    let method = session.st()[function_key].name.to_string();
                    let parameter = session.st()[param].name.to_string();
                    let names = python_validator::FieldNames { model, from_module, call };
                    python_validator::validate_recordset_arg(session, kind, &method, &parameter, names, arg)
                }
                None => call.scope.and_then(|scope| {
                    python_validator::check_argument(session, function_key, function_arg, arg, scope)
                }).into_iter().collect(),
            },
        }
    }

}

/// What a domain that is checked is of the one a method gets.
#[derive(Clone, Copy)]
pub(crate) enum DomainPart {
    Whole,
    /// With the number of variables that may still be followed.
    Part(usize),
}

impl EvaluationSymbol {

    pub fn new_with_symbol(symbol: Wk<SymbolKey>, instance: Option<bool>, context: Context, get_symbol_hook: Option<GetSymbolHook>) -> Self {
        Self { sym: EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: symbol, context, instance, is_super: false}), get_symbol_hook }
    }

    pub fn new_self(get_symbol_hook: Option<GetSymbolHook>, base: Wk<SymbolKey>, instance: Option<bool>) -> EvaluationSymbol {
        Self {
            sym: EvaluationSymbolPtr::SELF(EvaluationSymbolWeak{weak: base, context: Context::default(), instance, is_super: false}),
            get_symbol_hook,
        }
    }

    pub fn is_instance(&self) -> Option<bool> {
        match &self.sym {
            EvaluationSymbolPtr::ANY => None,
            EvaluationSymbolPtr::ARG(_) => None,
            EvaluationSymbolPtr::NONE => None,
            EvaluationSymbolPtr::UNBOUND(_) => None,
            EvaluationSymbolPtr::SELF(w) | EvaluationSymbolPtr::WEAK(w) => w.instance,
        }
    }

    pub fn get_weak(&self) -> &EvaluationSymbolWeak {
        match &self.sym {
            EvaluationSymbolPtr::WEAK(w) => w,
            _ => panic!("Not an EvaluationSymbolWeak")
        }
    }

    pub fn get_weak_mut(&mut self) -> &mut EvaluationSymbolWeak {
        match &mut self.sym {
            EvaluationSymbolPtr::WEAK(w) => w,
            _ => panic!("Not an EvaluationSymbolWeak")
        }
    }

    /* Execute the hook, then use context to return an EvaluationSymbolWeak if possible, else return an empty one */
    pub fn get_symbol_as_weak(&self, session: &mut SessionInfo, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> EvaluationSymbolWeak {
        let eval = self.get_symbol(session, context, diagnostics, scope);
        match eval {
            EvaluationSymbolPtr::WEAK(w) => {
                w
            },
            EvaluationSymbolPtr::ANY
            | EvaluationSymbolPtr::ARG(_)
            | EvaluationSymbolPtr::NONE
            | EvaluationSymbolPtr::UNBOUND(_) => EvaluationSymbolWeak{ weak: Wk::null(), context: Context::default(), instance: Some(false), is_super: false },
            EvaluationSymbolPtr::SELF(_) => {
                let class = context.
                and_then(|context| context.get(ContextKey::ParentFor).or(context.get(ContextKey::BaseAttr)))
                .unwrap_or(&ContextValue::BOOLEAN(false));
                match class {
                    ContextValue::SYMBOL(s) => EvaluationSymbolWeak{weak: *s, context: Context::default(), instance: Some(true), is_super: false},
                    _ => EvaluationSymbolWeak{weak: Wk::null(), context: Context::default(), instance: Some(false), is_super: false}
                }
            }
        }
    }

    /* Execute Hook, then return the effective EvaluationSymbolPtr, but transformed as EvaluationSmbolWeak if possible */
    pub fn get_symbol_weak_transformed(&self, session: &mut SessionInfo, context: Option<&Context>, diagnostics: &mut Vec<Diag>, scope: Option<SymbolKey>) -> EvaluationSymbolPtr {
        let eval = self.get_symbol(session, context, diagnostics, scope);
        match eval {
            EvaluationSymbolPtr::WEAK(_) => {
                eval
            },
            EvaluationSymbolPtr::ANY => eval,
            EvaluationSymbolPtr::ARG(_) => eval,
            EvaluationSymbolPtr::NONE => eval,
            EvaluationSymbolPtr::UNBOUND(_) => eval,
            EvaluationSymbolPtr::SELF(_) => {
                let default = EvaluationSymbolPtr::WEAK(EvaluationSymbolWeak{weak: Wk::null(), context: Context::default(), instance: Some(false), is_super: false});
                let class = context.as_ref().and_then(|context| context.get(ContextKey::BaseCall)).unwrap_or(&ContextValue::BOOLEAN(false));
                let class_sym = match class {
                    ContextValue::SYMBOL(s) => match s.upgrade(&session.sync_odoo.symbol_table) {
                        Some(sym) => sym,
                        None => {return default;}
                    },
                    _ => {return default;}
                };
                let eval_symbol_weak = EvaluationSymbolWeak{weak: class_sym.into(), context: Context::default(), instance: Some(true), is_super: false};
                let base_is_self = context
                    .as_ref()
                    .and_then(|context| context.get(ContextKey::BaseIsSelf))
                    .unwrap_or(&ContextValue::BOOLEAN(false))
                    .as_bool();
                if base_is_self {
                    EvaluationSymbolPtr::SELF(eval_symbol_weak)
                } else {
                    EvaluationSymbolPtr::WEAK(eval_symbol_weak)
                }
            }
        }
    }

    /* Execute Hook, then return the effective EvaluationSymbolPtr */
    pub fn get_symbol(&self, session: &mut SessionInfo, context: Option<&Context>, diagnostics: &mut Vec<Diag>, file_symbol: Option<SymbolKey>) -> EvaluationSymbolPtr {
        let mut custom_eval = None;
        if let Some(hook) = self.get_symbol_hook.as_ref() {
            custom_eval = (hook.callable)(session, self, context, diagnostics, file_symbol);
        }
        custom_eval.as_ref().unwrap_or(&self.sym).clone()
    }

    //Return the symbol ptr, if you need to know its type (domain, None, ...). If you need the symbol behind the pointer, use get_symbol however
    pub fn get_symbol_ptr(&self) -> &EvaluationSymbolPtr {
        &self.sym
    }
    //Return the symbol ptr, if you need to know its type (domain, None, ...). If you need the symbol behind the pointer, use get_symbol however
    pub fn get_mut_symbol_ptr(&mut self) -> &mut EvaluationSymbolPtr {
        &mut self.sym
    }
}

impl EvaluationSymbolPtr {

    pub fn is_expired_if_weak(&self, table: &impl KeyValidator<SymbolKey>) -> bool {
        match self {
            EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) => w.weak.is_expired(table),
            _ => false
        }
    }

    pub fn upgrade_weak(&self, table: &impl KeyValidator<SymbolKey>) -> Option<SymbolKey> {
        match self {
            EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) => w.weak.upgrade(table),
            _ => None
        }
    }

    pub(crate) fn has_weak(&self) -> bool {
        matches!(self, EvaluationSymbolPtr::WEAK(_) | EvaluationSymbolPtr::SELF(_))
    }

    pub(crate) fn get_weak(&self) -> &EvaluationSymbolWeak {
        match self {
            EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) => w,
            _ => panic!("Not an EvaluationSymbolWeak")
        }
    }

    pub(crate) fn get_mut_weak(&mut self) -> &mut EvaluationSymbolWeak {
        match self {
            EvaluationSymbolPtr::WEAK(w) | EvaluationSymbolPtr::SELF(w) => w,
            _ => panic!("Not an EvaluationSymbolWeak")
        }
    }
}

/// Whether `text` has `name` as a string that may stand for a member set or asked for at run time (`hasattr(self, 'name')`,
/// `'name' in self._fields`, a list of names given to a function). Only a string that is surely data tells nothing of it:
/// a key of values, a field in a domain or in a path, a subscript.
fn names_member_as_string(text: &str, name: &str) -> bool {
    const DYNAMIC: [&str; 9] =
        ["setattr(", "getattr(", "attrgetter(", "__dict__", "vars(", "patch", "_add_field", "fields_get", "ir.model.fields"];
    const TAKING_FIELDS: [&str; 7] = ["mapped", "filtered", "sorted", "grouped", "read", "search_read", "_read_group"];
    let is_dynamic = DYNAMIC.iter().any(|word| text.contains(word));
    [format!("'{name}'"), format!("\"{name}\"")].iter().any(|quoted| {
        text.match_indices(quoted.as_str()).any(|(at, _)| {
            let (before, after) = (text[..at].trim_end(), text[at + quoted.len()..].trim_start());
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            // the function whose first argument starts here: `mapped(`
            let function_of = |before: &str| before.strip_suffix('(').map(|rest| rest[rest.trim_end_matches(is_word).len()..].to_string());
            let takes_fields = |before: &str| function_of(before).is_some_and(|function| TAKING_FIELDS.contains(&function.as_str()));
            let is_key = after.starts_with(':') && before.ends_with(['{', ',']);
            // `("name", "=", value)`
            let is_in_domain = before.ends_with('(')
                && function_of(before).is_some_and(|function| function.is_empty())
                && after.strip_prefix(',').is_some_and(|rest| {
                    let operator = rest.trim_start().trim_start_matches(['"', '\'']);
                    ["=", "!", "<", ">", "in\"", "in'", "not in", "like", "ilike", "not like", "not ilike", "child_of", "parent_of", "any"]
                        .iter()
                        .any(|word| operator.starts_with(word))
                });
            let is_subscript = after.starts_with(']') && before.strip_suffix('[').is_some_and(|rest| rest.ends_with(|c: char| is_word(c) || c == ')' || c == ']'));
            // `read(["name"])`, `search_read(domain, ["name"])`
            let line = &text[text[..at].rfind('\n').map_or(0, |end| end + 1)..at];
            let is_read = before.ends_with('[') && ["read(", "_read_group("].iter().any(|function| line.contains(function));
            is_dynamic || !(is_key || is_in_domain || is_subscript || is_read || takes_fields(before))
        })
    })
}
