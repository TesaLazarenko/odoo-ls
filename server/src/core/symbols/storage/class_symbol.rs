use crate::core::symbols::storage::symbol_mgr::SectionSymbols;
use ruff_text_size::{TextRange, TextSize};
use crate::core::symbols::storage::FileContentParent;
use crate::utils::{HashMap, HashSet};
use std::cell::RefCell;

use crate::constants::OYarn;
use crate::core::file_mgr::NoqaInfo;
use crate::constants::BuildSteps;
use crate::core::build_scheduler::BuildScheduler;
use crate::core::model::ModelData;
use crate::oyarn;
use crate::core::symbols::storage::{FunctionSymbol, SymbolTable};
use crate::core::symbols::symbol_keys::{ClassKey, FunctionKey, SourceFileKey, SymbolKey, Wk};
use crate::threads::SessionInfo;

use super::symbol_mgr::{SectionRange, SymbolMgr};


#[derive(Debug, Clone)]
pub struct ClassSymbol {
    pub name: OYarn,
    pub is_external: bool,
    pub doc_string: Option<String>,
    pub bases: Vec<Wk<ClassKey>>,
    /// A base was taken among several definitions of different classes (`if TYPE_CHECKING: B = Protocol` /
    /// `else: B = object`): which one runs is not known, so `super()` gives nothing to check calls against.
    pub uncertain_bases: bool,
    /// A base is not known: not found, not a class, or a compiled class whose members are not loaded. The
    /// members of the class are not all known then.
    pub unknown_bases: bool,
    /// How many of `bases` come before the first one that may be another class at run time, or is not known (as in
    /// `uncertain_bases` and `unknown_bases`; also of an import that is not found, `except ImportError: Base = object`).
    pub unsure_base_at: Option<usize>,
    /// The classes the bases may be at run time instead of those taken.
    pub other_bases: Vec<Wk<SymbolKey>>,
    /// A `typing.Protocol` (a base `Protocol` or `Protocol[T]`): an `isinstance` check against it is structural.
    pub is_protocol: bool,
    /// A `typing.TypedDict` class (class or functional form): a key gives the type of its field.
    pub is_typed_dict: bool,
    /// The class has decorators (a decorator may change how it is called), saved to skip unsafe constructor checks.
    pub has_decorators: bool,
    /// What its body and its decorator say about its constructor, when that is more than its `__init__`.
    pub constructor: Option<Box<crate::core::constructors::ClassConstructor>>,
    /// `class X(NamedTuple)`: the tuple fields are its constructor parameters.
    pub is_named_tuple: bool,
    /// The class of `class X(metaclass=M)`: a custom metaclass `__call__` decides how the class is called.
    pub metaclass: Option<Wk<SymbolKey>>,
    /// For a class overriding `create` or `write`: the keys of values it takes out of them itself.
    pub values_keys: Option<Box<crate::core::values_keys::ValuesKeys>>,
    /// What its decorators made of the name when not a class: an instance, a function (`@to_factory`), see
    /// `decorators::apply_class_decorators`.
    pub decorated_value: Option<Box<[crate::core::evaluation::EvaluationSymbolPtr]>>,
    /// A decorator whose result is not known (`def to_instance(cls): return cls()`): the name may be anything, so
    /// the calls of methods through it are not checked.
    pub uncertain_decorators: bool,
    /// Declared only under `if TYPE_CHECKING:`: the type checker sees it, Python does not at run time.
    pub type_checking_only: bool,
    /// Type parameters and type arguments given to the bases, for a generic class only.
    pub generics: Option<Box<crate::core::generics::ClassGenerics>>,
    pub range: TextRange,
    pub body_range: TextRange,
    pub _model: Option<ModelData>,
    pub noqas: NoqaInfo,
    pub(crate) _is_field_class: RefCell<Option<bool>>, //cache, do not call directly, use is_field_class() method instead

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: FileContentParent,
    //--- Body symbols
    pub(super) symbols: HashMap<OYarn, SectionSymbols>,
}

impl ClassSymbol {
    /// The next of the `bases` may be another class at run time, or is not known.
    pub fn next_base_is_unsure(&mut self) {
        self.unsure_base_at.get_or_insert(self.bases.len());
    }

    pub fn new(name: &str, parent: FileContentParent, range: TextRange, body_start: TextSize, is_external: bool) -> Self {
        let mut res = Self {
            name: oyarn!("{}", name),
            is_external,
            parent,
            range,
            body_range: TextRange::new(body_start, range.end()),
            doc_string: None,
            sections: vec![],
            symbols: HashMap::default(),
            bases: vec![],
            uncertain_bases: false,
            unknown_bases: false,
            unsure_base_at: None,
            other_bases: vec![],
            is_protocol: false,
            is_typed_dict: false,
            has_decorators: false,
            constructor: None,
            is_named_tuple: false,
            metaclass: None,
            values_keys: None,
            decorated_value: None,
            uncertain_decorators: false,
            type_checking_only: false,
            generics: None,
            _model: None,
            noqas: NoqaInfo::None,
            _is_field_class: RefCell::new(None),
        };
        res._init_symbol_mgr();
        res
    }

    /// The name a type of this class is shown with: the records of a model go by the model name, the class itself
    /// and the instances of any other class by the class name.
    pub fn shown_name(&self, instance: bool) -> &OYarn {
        match &self._model {
            Some(model) if instance => &model.name,
            _ => &self.name,
        }
    }

    /// Before `inherits` of `class_key` in the build of `from_file`: the bases of the class are known once the files of
    /// its classes are evaluated. They are, and those of the workspace are added to `deps` (by build step), to read
    /// them again after an edit.
    pub fn ensure_bases(session: &mut SessionInfo, class_key: ClassKey, from_file: SourceFileKey, deps: &mut [Vec<SourceFileKey>]) {
        let mut seen = HashSet::default();
        let mut queue = vec![class_key];
        while let Some(class) = queue.pop() {
            if !seen.insert(class) {
                continue;
            }
            if let Some(file) = session.st().get_file(class.into()) && file != from_file {
                BuildScheduler::build_now(session, file, BuildSteps::ARCH_EVAL);
                if session.st().in_workspace(file.into()) && let Some(files) = deps.get_mut(BuildSteps::ARCH_EVAL as usize) {
                    files.push(file);
                }
            }
            queue.extend(session.st()[class].bases.iter().filter_map(|base| base.upgrade(session.st())));
        }
    }

    /// The other classes a base may be at run time (`other_bases`), on the way from `class` to its ancestor `owner`.
    fn other_bases_towards(session: &SessionInfo, class: ClassKey, owner: ClassKey) -> Vec<SymbolKey> {
        let mut visited = HashSet::default();
        let mut to_visit: Vec<(ClassKey, Vec<SymbolKey>)> = vec![(class, vec![])];
        while let Some((current, mut others)) = to_visit.pop() {
            if current == owner {
                return others;
            }
            if !visited.insert(current) {
                continue;
            }
            let symbol = &session.st()[current];
            others.extend(symbol.other_bases.iter().filter_map(|base| base.upgrade(session.st())));
            to_visit.extend(symbol.bases.iter().rev().filter_map(|base| base.upgrade(session.st())).map(|base| (base, others.clone())));
        }
        vec![]
    }

    /// Whether `function`, found on `class`, may be another member at run time, with other parameters: a base on the
    /// way to it is one of several classes, and another of them has the name too.
    pub fn may_be_another_member(session: &mut SessionInfo, class: ClassKey, function: FunctionKey) -> bool {
        let Some(SymbolKey::Class(owner)) = session.st().parent(SymbolKey::Function(function)) else { return false };
        let name = session.st()[function].name.to_string();
        for other in ClassSymbol::other_bases_towards(session, class, owner) {
            if !matches!(other, SymbolKey::Class(_)) {
                return true; // compiled
            }
            let (members, _) = SymbolTable::get_member_symbol(session, other, &name, None, true, false, false, false, false);
            let same = |member: &SymbolKey| matches!(member, SymbolKey::Function(member)
                if FunctionSymbol::has_same_parameters(session.st(), *member, function));
            if !members.iter().all(same) {
                return true;
            }
        }
        false
    }

    pub fn inherits(session: &mut SessionInfo, class_key: ClassKey, base: ClassKey, checked: &mut Option<HashSet<ClassKey>>) -> bool {
        if checked.is_none() {
            *checked = Some(HashSet::default());
        }
        let bases: Vec<_> = session.st()[class_key].bases.iter().filter_map(|w| w.upgrade(session.st())).collect();
        for b in bases {
            if b == base {
                return true;
            }
            let checked_mut = checked.as_mut().unwrap();
            if checked_mut.contains(&b) {
                continue;
            }
            checked_mut.insert(b);
            if ClassSymbol::inherits(session, b, base, checked) {
                return true;
            }
        }
        if let (Some(self_model), Some(base_model)) = (
            session.st()[class_key]._model.as_ref().and_then(|model_data|
                session.model_mgr().get_model(&model_data.name)
            ),
            session.st()[base]._model.as_ref().and_then(|model_data|
                session.model_mgr().get_model_key(&model_data.name)
            ))
            && self_model.inherits_from(session, base_model) {
                return true;
            }
        false
    }

    pub fn parent(&self) -> FileContentParent {
        self.parent
    }
}
