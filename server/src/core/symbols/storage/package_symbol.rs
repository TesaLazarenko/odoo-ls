use crate::core::symbols::storage::symbol_mgr::SectionSymbols;

use crate::{constants::{BuildStatus, BuildSteps, OYarn}, core::{file_mgr::NoqaInfo, static_condition::TypingAliases, symbols::{storage::{FileSystemSymbolParent, dependency_mgr::{DependenciesTable, DependentsTable}}, symbol_keys::SymbolKey}}, oyarn, utils::PathSanitizer};
use std::path::Path;
use crate::utils::{HashMap, HashSet};
use ruff_text_size::TextRange;

use super::symbol_mgr::{SectionRange, SymbolMgr};

#[derive(Debug, Clone)]
pub struct PythonPackageSymbol {
    pub name: OYarn,
    pub path: String,
    pub init_path: String,
    pub i_ext: &'static str,
    pub is_external: bool,
    pub(super) current_build_step: BuildSteps,
    pub(super) build_status: BuildStatus,
    pub not_found_paths: Vec<(BuildSteps, Vec<OYarn>)>,
    pub not_found_models: HashMap<OYarn, BuildSteps>,
    pub(super) in_workspace: bool,
    pub self_import: bool,
    pub dependencies: DependenciesTable,
    pub dependents: DependentsTable,
    pub processed_text_hash: u64,
    /// `from __future__ import annotations`: annotations are evaluated lazily (PEP 563).
    pub future_annotations: bool,
    /// Written annotations (`x: T`, `-> T`, parameter annotations), where a name is not used at run time.
    pub annotation_ranges: Vec<TextRange>,
    /// Bodies of the `if TYPE_CHECKING:` branches, where names declared only for type checking may be used.
    pub type_checking_ranges: Vec<TextRange>,
    /// Values of `type X = ...` and PEP 695 bounds, evaluated lazily at run time.
    pub lazy_type_ranges: Vec<TextRange>,
    /// Imports and shadows of `typing`/`typing_extensions` and `TYPE_CHECKING` at module level.
    pub typing_aliases: TypingAliases,
    /// Names assigned at run time through `global`/`nonlocal`, by the scope they write to (the source file for
    /// `global`, the nearest enclosing function for `nonlocal`); suppresses OLS01012 in that scope.
    pub runtime_declared_names: HashMap<SymbolKey, HashSet<OYarn>>,
    pub noqas: NoqaInfo,

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: FileSystemSymbolParent,
    pub(super) symbols: HashMap<OYarn, SectionSymbols>,
    pub(super) fs_symbols: HashMap<OYarn, SymbolKey>,
}

impl PythonPackageSymbol {

    pub fn new(name: &str, path: &str, parent: FileSystemSymbolParent, is_external: bool, i_ext: &'static str) -> Self {
        let mut res = Self {
            name: oyarn!("{}", name),
            path: path.to_string(),
            init_path: Path::new(path).join("__init__.py").sanitize() + i_ext,
            is_external,
            i_ext,
            parent,
            current_build_step: BuildSteps::ARCH,
            build_status: BuildStatus::PENDING,
            not_found_paths: vec![],
            not_found_models: HashMap::default(),
            in_workspace: false,
            self_import: false, //indicates that if unloaded, the symbol should be added in the rebuild automatically as nothing depends on it (used for root packages)
            fs_symbols: HashMap::default(),
            sections: vec![],
            symbols: HashMap::default(),
            dependencies: DependenciesTable::default(),
            dependents: DependentsTable::default(),
            processed_text_hash: 0,
            future_annotations: false,
            annotation_ranges: vec![],
            type_checking_ranges: vec![],
            lazy_type_ranges: vec![],
            typing_aliases: TypingAliases::default(),
            runtime_declared_names: HashMap::default(),
            noqas: NoqaInfo::None,
        };
        res._init_symbol_mgr();
        res
    }

    pub fn module_symbols(&self) -> &HashMap<OYarn, SymbolKey> {
        &self.fs_symbols
    }

    pub fn parent(&self) -> FileSystemSymbolParent {
        self.parent
    }

}
