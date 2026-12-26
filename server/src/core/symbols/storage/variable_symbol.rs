use ruff_text_size::TextRange;

use crate::{
    constants::OYarn,
    core::{
        evaluation::Evaluation,
        evaluation_context::{Context, ContextKey, ContextValue},
        symbols::{
            storage::{SymbolTable, FileContentParent},
            symbol_keys::{ClassKey, ModelSymbolKey, ModuleKey, SymbolKey, VariableKey, Wk},
        },
    },
    oyarn,
    threads::SessionInfo,
};

/// The exceptions to the order of the text in which a name is bound, then visible.
#[derive(Debug, Clone, Default)]
pub struct Visibility {
    /// Where it is visible though it is bound further in the text: the elements of a comprehension for the target of
    /// its `for`, the body of a ternary for a `:=` of its test.
    pub also_in: Vec<TextRange>,
    /// Where another binding of the name replaces it: the end of the statement whose value has the `:=`
    /// (`v = a if (v := b) else c`).
    pub until: Option<ruff_text_size::TextSize>,
    /// The start of a statement whose own names (`type Pair[T] = tuple[T, T]` type parameters) are visible in full,
    /// though the name is bound further in its text.
    pub from: Option<ruff_text_size::TextSize>,
}

#[derive(Debug, Clone)]
pub struct AttributeNarrowing {
    pub types: Vec<Wk<ClassKey>>,
    /// the attribute is none of `types`
    pub exclude: bool,
    /// `None` is one of the checked types (`self.x is None`)
    pub none: bool,
}

#[derive(Debug, Clone)]
pub struct VariableSymbol {
    pub name: OYarn,
    pub is_external: bool,
    pub doc_string: Option<String>,
    pub is_import_variable: bool,
    pub is_parameter: bool,
    /// A PEP 695 type parameter (`class C[T]`, `def f[T]`): a type variable.
    pub is_type_param: bool,
    /// A type variable: its bound (`TypeVar("T", bound=B)`, `[T: B]`) or its constraints
    /// (`TypeVar("T", A, B)`, `[T: (A, B)]`), as instances. What a value of type `T` is known to be.
    pub type_var_bound: Vec<crate::core::evaluation::EvaluationSymbolPtr>,
    pub evaluations: Vec<Evaluation>, //Vec, because sometimes a single allocation can be ambiguous, like ''' a = "5" if X else 5 '''
    pub range: TextRange,
    /// What this name resolved to before a type-narrowing re-declaration shadowed it, so that
    /// go-to-definition and find-references still reach the real declaration.
    pub narrowed_from: Vec<Wk<SymbolKey>>,
    /// The target expression range if the variable is a type-narrowing one
    pub narrowing_check_range: Option<TextRange>,
    /// Assigned through an instance (`self.f = _plain`, `obj.f = lambda: 0`) with plain functions: Python stores them
    /// in the `__dict__` of the instance, so they are not bound to it when called.
    pub is_instance_attribute: bool,
    /// What `x` is after `x += y`: what it was before, for when that changes nothing (`noop_narrowing`); what declares it
    /// is in `narrowed_from`. Unlike the other narrowings, the scope binds the name.
    pub augmented_from: Option<Box<Vec<Wk<SymbolKey>>>>,
    /// The end of the assignment that binds the name: the name is visible after it only, its value sees the
    /// previous binding (`d = Bar() if d is None else d`).
    pub bound_at: Option<ruff_text_size::TextSize>,
    /// Where else the name is visible, or is not any more.
    pub visibility: Option<Box<Visibility>>,
    /// Bound by a `:=`.
    pub is_named_expr: bool,
    /// A class attribute assigned `name = property(fget, ...)`: accessing it gives what `fget` gives.
    pub property_getter: Option<Wk<SymbolKey>>,
    /// A member of an `Enum`: its name in the body of the class is still the value.
    pub is_enum_member: bool,
    /// A parameter known by its default only (`def f(rec=None)`): what it is given may be of any type.
    pub is_default_only: bool,
    /// Declared only under `if TYPE_CHECKING:`: the type checker sees it, Python does not at run time.
    pub type_checking_only: bool,
    /// An annotation without a value (`x: T`): it does not bind the name at run time (PEP 526).
    pub annotation_only: bool,
    /// A narrowing that changes nothing (`else` of `isinstance(x, Dog)` on an `Animal`): skipped by the name lookup,
    /// which finds the declarations before it.
    pub noop_narrowing: bool,
    /// A narrowing that only takes types away (`x is not None`, a true `x`, `else` of `isinstance`): where what the name was
    /// before is found too, it adds nothing.
    pub is_exclusion: bool,
    /// What may change the attribute `self.x` after a narrowing of it (`self.x = ...`, a call): it ends here.
    pub narrowing_reset: bool,
    /// The types of a narrowing of an attribute (`isinstance(self.x, T)`). Its values (`evaluations`) and what declares
    /// the attribute (`narrowed_from`) are those of the last read of it.
    pub attribute_narrowing: Option<Box<AttributeNarrowing>>,

    // parent symbol (no children)
    parent: FileContentParent,
}

impl VariableSymbol {
    pub fn visibility_mut(&mut self) -> &mut Visibility {
        self.visibility.get_or_insert_default()
    }


    pub fn new(name: &str, parent: FileContentParent, range: TextRange, is_external: bool) -> Self {
        Self {
            name: oyarn!("{}", name),
            is_external,
            doc_string: None,
            parent,
            range,
            is_import_variable: false,
            is_parameter: false,
            is_type_param: false,
            type_var_bound: vec![],
            evaluations: vec![],
            narrowed_from: vec![],
            narrowing_check_range: None,
            is_instance_attribute: false,
            augmented_from: None,
            bound_at: None,
            visibility: None,
            is_named_expr: false,
            property_getter: None,
            is_enum_member: false,
            noop_narrowing: false,
            is_exclusion: false,
            narrowing_reset: false,
            is_default_only: false,
            type_checking_only: false,
            annotation_only: false,
            attribute_narrowing: None,
        }
    }

    pub fn is_type_alias(&self) -> bool {
        //TODO it does not use get_symbol call, and only evaluate "sym" from EvaluationSymbol
        !self.evaluations.is_empty() && self.evaluations.iter().all(|x| !x.symbol.is_instance().unwrap_or(true)) && !self.is_import_variable
    }

    // pub fn full_size_of(self) -> serde_json::Value {
    //     let name_to_add = if self.name.len() > 15 {
    //         self.name.len()
    //     } else {
    //         0
    //     };
    //     let mut evals = 0;
    //     for eval in self.evaluations.iter() {
    //         evals += eval.full_size_of();
    //     }
    //     size_of::<Self>() +
    //     name_to_add +
    //     self.doc_string.map(|x| x.capacity()).unwrap_or(0) +
    //     self.ast_indexes.capacity() +
    //     evals
    // }

    /// If this variable has been evaluated to a relational field, return the main symbol of the comodel
    pub fn get_relational_model(target: VariableKey, session: &mut SessionInfo, from_module: Option<ModuleKey>) -> Vec<ModelSymbolKey> {
        let variable_symbol = &session.st()[target]; // former method taking self
        let evaluations = variable_symbol.evaluations.clone();
        for eval in evaluations.iter() {
            // a `Reference` has no comodel: its value is a record of several models
            if eval.symbol.get_symbol_ptr().upgrade_weak(session.st())
                .is_some_and(|class| SymbolTable::is_specific_field_class(session, class, &["Reference"])) {
                continue;
            }
            let symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
            let parent: SymbolKey = session.st()[target].parent().into();
            // To be able to follow related fields, we need to have the base_attr set in order to find the __get__ hook in next_refs
            // we update the context here for the case where we are coming from a decorator for example.
            let context = Context::from_iter([(ContextKey::BaseAttr, ContextValue::SYMBOL(parent.into()))]);
            let eval_weaks = SymbolTable::follow_ref(&symbol, session, Some(&context), false, false, None, None);
            for eval_weak in eval_weaks.iter() {
                if let Some(symbol) = eval_weak.upgrade_weak(session.st()) {
                    if ["Many2one", "One2many", "Many2many"].contains(&session.st().name(symbol).as_str()) {
                        let Some(comodel) = eval_weak.get_weak().context.get(ContextKey::ComodelName) else {
                            continue;
                        };
                        let Some(model) = session.model_mgr().get_model(comodel.as_str()) else {
                            continue;
                        };
                        return model.get_main_symbols(session, from_module).collect();
                    } else if let SymbolKey::Class(k) = symbol { // Already evaluated from descriptor in follow_ref
                        return vec![k.into()];
                    } else if let SymbolKey::XmlRecord(k) = symbol {
                        return vec![k.into()];
                    }
                }
            }
        }
        vec![]
    }

    /// Whether the variable is known to hold values only (`X = 5`): not when nothing is known of it.
    pub fn is_value(&self) -> bool {
        !self.evaluations.is_empty() && !self.evaluations.iter().any(|x| x.value.is_none())
    }

    pub fn parent(&self) -> FileContentParent {
        self.parent
    }

    /// The function that injected this ext symbol is removed with the content of its file: the file keeps the symbol
    /// aside until it is injected again (`SymbolTable::hand_over_ext_symbols`).
    pub(in crate::core::symbols) fn set_parent(&mut self, parent: FileContentParent) {
        self.parent = parent;
    }
}
