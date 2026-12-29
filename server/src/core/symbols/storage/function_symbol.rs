use crate::core::symbols::storage::symbol_mgr::SectionSymbols;
use crate::{core::{diagnostics::Diag, symbols::storage::FileContentParent}, utils::HashMap};

use lsp_types::Diagnostic;
use ruff_python_ast::{AtomicNodeIndex, Expr, ExprCall};
use ruff_text_size::{TextRange, TextSize};

use crate::{constants::{BuildStatus, BuildSteps, OYarn}, core::{evaluation::{Evaluation, EvaluationSymbolPtr}, generics, file_mgr::NoqaInfo, symbols::{SymbolTable, symbol_keys::{FunctionKey, SymbolKey, VariableKey, Wk}}}, oyarn, threads::SessionInfo};
use crate::core::evaluation_context::Context;
use crate::core::static_condition::TypingScope;

use super::{symbol_mgr::{SectionRange, SymbolMgr}};

#[derive(Debug, PartialEq, Clone)]
pub enum ArgumentType {
    #[allow(non_camel_case_types)]
    POS_ONLY,
    ARG,
    KWARG,
    VARARG,
    #[allow(non_camel_case_types)]
    KWORD_ONLY,
}

#[derive(Debug, Clone)]
pub struct Argument {
    pub symbol: Wk<VariableKey>,
    //other informations about arg
    pub default_value: Option<Evaluation>,
    /// Where the default expression is written (`default_value` only tells that there is one).
    pub default_range: Option<TextRange>,
    pub arg_type: ArgumentType,
    pub annotation: Option<Box<Expr>>,
}

#[derive(Debug, Clone)]
pub struct FunctionSymbol {
    pub name: OYarn,
    pub is_external: bool,
    pub is_static: bool,
    pub is_property: bool,
    pub doc_string: Option<String>,
    pub node_index: AtomicNodeIndex,
    /// The final typing-alias scope of the function body: the methods of classes nested in it are built later
    /// and still see the closures of the enclosing function.
    pub typing_scope: Option<Box<TypingScope>>,
    pub diagnostics: HashMap<BuildSteps, Vec<Diag>>, //only temporary used for CLASS and FUNCTION to be collected like others are stored on FileInfo
    pub evaluations: Vec<Evaluation>, //Vec, because sometimes a single allocation can be ambiguous, like ''' a = "5" if X else 5 '''
    pub(super) current_build_step: BuildSteps,
    pub(super) build_status: BuildStatus,
    pub range: TextRange,
    pub body_range: TextRange,
    /// What stands in a comprehension but is evaluated in the enclosing scope: its first iterable.
    pub enclosing_range: Option<TextRange>,
    /// A lambda of the target of an assignment (`records.filtered(lambda r: ...).name = x`): called where it stands.
    pub in_target: bool,
    pub args: Vec<Argument>,
    pub is_overloaded: bool, //used for @overload decorator. Only indicates if the decorator is present. Use is_overloaded() to know if this function is overloaded
    pub is_class_method: bool, //used for @classmethod decorator
    /// Decorated with `functools.wraps(...)`: presents the signature of the function it wraps.
    pub is_wrapper: bool,
    /// Passes other arguments on than its `*args` as given (`f(cr, *args, **kwargs)`, `f(*args[1:])`, `args` bound
    /// again, the wrapped function called without them): a wrapper that does not present the signature of what
    /// it calls.
    pub changes_arguments: bool,
    /// `@x.setter` / `@x.deleter def x(...)`: a method of the property `x`, which the name
    /// still means (the getter); looked up by position only.
    pub is_property_accessor: bool,
    /// Declared only under `if TYPE_CHECKING:`: the type checker sees it, Python does not at run time.
    pub type_checking_only: bool,
    /// What its decorators make of the name, when not the function itself (see `core::decorators`).
    pub decorated: Option<Box<crate::core::decorators::Decorated>>,
    /// What its decorators made of it, when not the function itself, also when its own calls
    /// are those of the function (`decorated` is `None`): what calling it as a decorator gives.
    pub decorated_value: Option<Box<[crate::core::evaluation::EvaluationSymbolPtr]>>,
    /// The positional parameters (`POS_ONLY` and `ARG`, by index) its body returns as they are
    /// (`return func`), also when annotated or with a default, whose evaluations then hide
    /// them. Read by `core::decorators`; local aliases (`g = func; return g`) are not recorded.
    pub returned_params: Vec<usize>,
    /// Not annotated, its body returns a value (`return x`): a result of `None` alone may then
    /// stand for what could not be told. Read by signatures.
    pub none_may_be_unknown: bool,
    /// The check of a field it only returns (`return 'x' in self.env['m']._fields`): a condition that calls it is that
    /// check. Read by `core::test_guards`.
    pub returned_check: Option<Box<Expr>>,
    /// Not annotated, one of its exits gives a value that is not known, which `evaluations` do not tell (`return
    /// given.compute()`, a parameter known by its default): see `ContextKey::BesideUnknownValue`.
    pub has_unknown_exit: bool,
    /// A `return` gives the result of a call that is not known (`return super().mapped(func)`), beside those that are.
    pub has_unresolved_exit: bool,
    /// Where its return annotation is written.
    pub returns_range: Option<TextRange>,
    pub noqas: NoqaInfo,

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: FileContentParent,
    //--- Body content
    pub(super) symbols: HashMap<OYarn, SectionSymbols>,
}

impl FunctionSymbol {

    pub fn new(name: &str, parent: FileContentParent, range: TextRange, body_start: TextSize, is_external: bool) -> Self {
        let mut res = Self {
            name: oyarn!("{}", name),
            is_external,
            parent,
            range,
            body_range: TextRange::new(body_start, range.end()),
            enclosing_range: None,
            in_target: false,
            is_static: false,
            is_property: false,
            diagnostics: HashMap::default(),
            node_index: AtomicNodeIndex::default(),
            typing_scope: None,
            doc_string: None,
            evaluations: vec![],
            current_build_step: BuildSteps::ARCH,
            build_status: BuildStatus::PENDING,
            sections: vec![],
            symbols: HashMap::default(),
            args: vec![],
            is_overloaded: false,
            is_class_method: false,
            is_wrapper: false,
            changes_arguments: false,
            is_property_accessor: false,
            type_checking_only: false,
            decorated: None,
            decorated_value: None,
            returned_params: vec![],
            none_may_be_unknown: false,
            returned_check: None,
            has_unknown_exit: false,
            has_unresolved_exit: false,
            returns_range: None,
            noqas: NoqaInfo::None,
        };
        if name == "__new__" {
            res.is_static = true;
        }
        res._init_symbol_mgr();
        res
    }

    /// Whether two functions take the same parameters: their names, kinds and whether they have a default.
    pub fn has_same_parameters(table: &SymbolTable, a: FunctionKey, b: FunctionKey) -> bool {
        let (a, b) = (&table[a], &table[b]);
        let name = |argument: &Argument| argument.symbol.upgrade(table).map(|symbol| table[symbol].name.clone());
        a.is_static == b.is_static && a.is_class_method == b.is_class_method && a.is_property == b.is_property
            && a.is_overloaded == b.is_overloaded && a.decorated.is_none() && b.decorated.is_none()
            && a.args.len() == b.args.len()
            && a.args.iter().zip(&b.args).all(|(a, b)| a.arg_type == b.arg_type
                && a.default_value.is_some() == b.default_value.is_some() && name(a) == name(b))
    }

    pub fn replace_diagnostics(&mut self, step: BuildSteps, diagnostics: Vec<Diag>) {
        self.diagnostics.insert(step, diagnostics);
    }

    /*
    Add evaluations to possible return type of this function.
    `evals` are the values of one exit (`return`, the body of a lambda): item types taken from local literals do not
    leave the function (`generics::drop_literal_items`), as the code may have changed the literal. `direct_display`:
    the exit writes the literal itself (`return {'a': 1}`), whose own item types are kept.
     */
    pub fn add_return_evaluations(function: FunctionKey, session: &mut SessionInfo, evals: Vec<Evaluation>, direct_display: bool) {
        let mut returned_values: Vec<Evaluation> = vec![];
        let mut literal_item = false;
        // `def f(records=None): if not records: records = g()[0]; return records`: known by its default only, the value
        // may be of another type than those of the union that `g()[0]` is
        let may_be_any = evals.iter().any(|eval| Evaluation::may_be_any(session, eval.symbol.get_symbol_ptr(), 0));
        let is_unknown = may_be_any
            || evals.is_empty()
            || evals.iter().any(|eval| generics::is_beside_unknown_value(eval.symbol.get_symbol_ptr()));
        let is_unresolved = evals.iter().any(|eval| generics::is_nothing(session, eval.symbol.get_symbol_ptr()));
        for new_eval in evals {
            let returned = new_eval.symbol.get_symbol_ptr().upgrade_weak(session.st());
            // A parameter returned directly or through local aliases (`g = func; return g`), even when the
            // parameter is annotated (`func: Callable[..., Any]`): the argument itself, not its annotation.
            let mut returned_param = None;
            if let Some(SymbolKey::Variable(mut variable)) = returned {
                let mut seen = vec![variable];
                for _ in 0..16 {
                    let index = session.st()[function].args.iter()
                        .filter(|arg| matches!(arg.arg_type, ArgumentType::POS_ONLY | ArgumentType::ARG))
                        .position(|arg| arg.symbol.upgrade(session.st()) == Some(variable));
                    if let Some(index) = index {
                        returned_param = Some((index, variable));
                        break;
                    }
                    let local = &session.st()[variable];
                    if !matches!(local.parent(), crate::core::symbols::storage::FileContentParent::Function(parent)
                        if parent == function)
                        || local.evaluations.len() != 1
                    {
                        break;
                    }
                    let next = local.evaluations[0].symbol.get_symbol_ptr().upgrade_weak(session.st());
                    match next {
                        Some(SymbolKey::Variable(next)) if !seen.contains(&next) => {
                            seen.push(next);
                            variable = next;
                        }
                        _ => break,
                    }
                }
            }
            if let Some((index, parameter)) = returned_param {
                let function_symbol = &mut session.sync_odoo.symbol_table[function];
                if !function_symbol.returned_params.contains(&index) {
                    function_symbol.returned_params.push(index);
                }
                // `self`/`cls` (`return self`, also through a local alias) keeps its receiver: the object the
                // method is called on, not the class that declares the method.
                let receiver = session.st()[parameter]
                    .evaluations
                    .iter()
                    .filter(|eval| matches!(eval.symbol.get_symbol_ptr(), EvaluationSymbolPtr::SELF(_)))
                    .cloned()
                    .collect::<Vec<_>>();
                if !receiver.is_empty() {
                    returned_values.extend(receiver);
                } else {
                    returned_values.push(Evaluation::eval_from_symbol(session.st(), parameter, None));
                }
                continue;
            }
            for mut out_eval in new_eval.get_eval_out_of_function_scope(session, function) {
                literal_item |= generics::drop_literal_items(out_eval.symbol.get_mut_symbol_ptr(), direct_display) && !direct_display;
                if may_be_any && generics::is_union_alternative(out_eval.symbol.get_symbol_ptr()) {
                    generics::mark_open(out_eval.symbol.get_mut_symbol_ptr(), false);
                }
                returned_values.push(out_eval);
            }
        }
        // an item of a local literal (`return vals['id']`, `vals.get('id')`): the whole value is unknown
        if literal_item {
            returned_values = vec![Evaluation::eval_from_ptr(&EvaluationSymbolPtr::ANY)];
        }
        let function_symbol = &mut session.sync_odoo.symbol_table[function];
        function_symbol.has_unknown_exit |= is_unknown;
        function_symbol.has_unresolved_exit |= is_unresolved;
        for new_eval in returned_values {
            let is_known = function_symbol.evaluations.iter_mut().any(|known| {
                known.value == new_eval.value
                    && known.range == new_eval.range
                    && known.symbol.get_symbol_hook == new_eval.symbol.get_symbol_hook
                    && generics::merge_equal(known.symbol.get_mut_symbol_ptr(), new_eval.symbol.get_symbol_ptr())
            });
            if !is_known {
                function_symbol.evaluations.push(new_eval);
            }
        }
    }

    /// A method that the server adds to a class of Odoo (`PythonArchBuilderHooks::on_class_def`): it is written nowhere,
    /// has the range of the class and no parameters.
    pub fn is_added_to_class(symbol_table: &SymbolTable, key: FunctionKey) -> bool {
        let func = &symbol_table[key];
        matches!(func.parent(), FileContentParent::Class(class) if symbol_table[class].range == func.range)
    }

    /// Return true if a previous implementation has the @overload decorator or has it itself
    pub fn is_func_overloaded(symbol_table: &SymbolTable, key: FunctionKey) -> bool {
        let func = &symbol_table[key];
        if func.is_overloaded {
            return true;
        }
        let previous_defs = symbol_table.get_content_symbol(func.parent().into(), &func.name, func.range.start().to_u32()).symbols;
        if let Some(&SymbolKey::Function(k)) = previous_defs.last() {
            return symbol_table[k].is_overloaded;
        }
        false
    }


    pub fn can_be_in_class(&self) -> bool {
        for arg in self.args.iter() {
            if arg.arg_type != ArgumentType::KWARG && arg.arg_type != ArgumentType::KWORD_ONLY {
                return true;
            }
        }
        false
    }

    /**
     * Given a specific context (with args, parent), adapt the evaluations of the function to get a more precise answer
     */
    pub fn get_return_type(&self, _session: &mut SessionInfo, _func_context: Option<Context>, _diagnostics: &mut Vec<Diagnostic>) -> Vec<Evaluation> {
        let res = vec![];
        /*for eval in self.evaluations.iter() {
            let mut new_eval = eval.clone();
            let symbol = new_eval.symbol.get_symbol(session, func_context.clone(), diagnostics);
            new_eval.symbol.symbol = symbol.0.clone();
            new_eval.symbol.instance = symbol.1;
            new_eval.symbol.get_symbol_hook = None;
            res.push(new_eval);
        }*/
        res
    }

    /* Given a call of this function and an index, return the corresponding parameter definition */
    pub fn get_indexed_arg_in_call<'a>(symbol_table: &'a SymbolTable, key: FunctionKey, call: &ExprCall, index: u32, is_on_instance: Option<bool>) -> Option<&'a Argument> {
        if Self::is_func_overloaded(symbol_table, key) {
            return None;
        }
        let func = &symbol_table[key];
        let mut call_arg_keyword = None;
        if index >= call.arguments.args.len() as u32 {
            call_arg_keyword = call.arguments.keywords.get((index - call.arguments.args.len() as u32) as usize);
        }
        let arg_index = if is_on_instance.unwrap_or(false) {
            index + 1
        } else {
            index
        };

        if let Some(keyword) = call_arg_keyword {
            for arg in func.args.iter() {
                if *symbol_table.name(arg.symbol.upgrade(symbol_table).unwrap()) == keyword.arg.as_ref().unwrap().id {
                    return Some(arg);
                }
            }
        } else {
            return func.args.get(arg_index as usize);
        }
        None
    }

    pub fn parent(&self) -> FileContentParent {
        self.parent
    }
}
