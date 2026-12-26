use crate::common;

use lsp_types::CompletionResponse;
use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;
use common::get_resolved_symbols_at_position;

fn resolved_names(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Vec<String> {
    get_resolved_symbols_at_position(session, file_symbol, file_info, line, character)
        .iter()
        .map(|&s| session.st().name(s).to_string())
        .collect()
}

/// `self.env.user` / `company` / `companies` / `lang` must resolve to their real types, and an
/// attribute chain through them (`self.env.user.has_group(...)`) to the model's member.
pub fn test_env_attributes_resolve(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path
        .join("module_1")
        .join("models")
        .join("env_attr_probe.py")
        .sanitize();
    assert!(Path::new(&test_file).exists(), "Test file does not exist: {test_file}");
    let file_mgr = session.file_mgr();
    let file_info = file_mgr.get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");

    // self.env.user -> res.users (ResUsers on >=18.1, Users before)
    let user = resolved_names(&mut session, file_symbol, file_info, 9, 18);
    assert!(!user.is_empty(), "self.env.user should resolve to the res.users class, got nothing");

    // self.env.user.has_group -> res.users method `has_group`, through the cached_property
    let has_group = resolved_names(&mut session, file_symbol, file_info, 10, 23);
    assert!(
        has_group.iter().any(|n| n == "has_group"),
        "self.env.user.has_group should resolve to the res.users method has_group, got: {has_group:?}"
    );

    // self.env.company and self.env.companies -> res.company
    let company = resolved_names(&mut session, file_symbol, file_info, 11, 18);
    let companies = resolved_names(&mut session, file_symbol, file_info, 12, 18);
    assert!(!company.is_empty(), "self.env.company should resolve to the res.company class");
    assert_eq!(
        company, companies,
        "self.env.companies should resolve to the same class as self.env.company"
    );
    assert_ne!(
        user, company,
        "self.env.user and self.env.company should resolve to different model classes"
    );

    // self.env.lang -> str
    let lang = resolved_names(&mut session, file_symbol, file_info, 13, 18);
    assert!(
        lang.iter().any(|n| n == "str"),
        "self.env.lang should resolve to str, got: {lang:?}"
    );

    // self.env.cr and self.env.uid: the types the class declares (`cr: BaseCursor`, Odoo 18+), not hidden by the
    // attributes the server adds for `__new__`
    if (session.sync_odoo.version.major, session.sync_odoo.version.minor) >= (18, 0) {
        let cr = resolved_names(&mut session, file_symbol, file_info, 17, 18);
        // Odoo 20: `BaseCursor = Cursor`
        assert!(cr.iter().any(|n| n == "BaseCursor" || n == "Cursor"), "self.env.cr should resolve to the cursor class, got: {cr:?}");
        let uid = resolved_names(&mut session, file_symbol, file_info, 18, 18);
        assert!(uid.iter().any(|n| n == "int"), "self.env.uid should resolve to int, got: {uid:?}");
    }
}

/// A property reached through a variable (`user = self.env.user; user.has_group(...)`) must resolve
/// just like the direct chain, by following the property mid-chain in `follow_ref`.
pub fn test_env_user_through_variable_resolves(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path
        .join("module_1")
        .join("models")
        .join("env_attr_probe.py")
        .sanitize();
    let file_mgr = session.file_mgr();
    let file_info = file_mgr.get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");

    // (a) the `user` variable resolves to the res.users class, and not to the property function
    let user_var = resolved_names(&mut session, file_symbol, file_info, 15, 8);
    assert!(
        !user_var.is_empty() && !user_var.iter().any(|n| n == "user"),
        "the `user` variable should resolve to the res.users class, got: {user_var:?}"
    );

    // (b) its hover type presents the model, and not `Any`
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, 15, 8)
        .unwrap_or_default();
    assert!(
        hover.contains("(variable) user: res.users") && !hover.contains(": Any"),
        "hover on the `user` variable should show its model type, got: {hover:?}"
    );

    // (c) `user.has_group` resolves to the res.users method through the variable
    let has_group = resolved_names(&mut session, file_symbol, file_info, 16, 15);
    assert!(
        has_group.iter().any(|n| n == "has_group"),
        "user.has_group should resolve to the res.users method has_group, got: {has_group:?}"
    );

    // (d) completion on `user.` lists members of the resolved model
    let response = CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 16, 13);
    let labels: Vec<String> = match response {
        Some(CompletionResponse::Array(items)) => items.into_iter().map(|i| i.label).collect(),
        Some(CompletionResponse::List(list)) => list.items.into_iter().map(|i| i.label).collect(),
        None => vec![],
    };
    assert!(
        labels.iter().any(|l| l == "has_group"),
        "completion on `user.` should list res.users members such as has_group, got: {labels:?}"
    );
}

/// `self.env.ref("module.xml_id")` is an instance of the model the xml_id is declared for: the
/// model of a `<record>` or CSV row, `ir.ui.view` for a template, `ir.ui.menu` for a menu item,
/// `ir.model` for `model_<name>`, and the models of the ids the registry generates.
pub fn test_env_ref_resolves_record_model(mut session: SessionInfo) {
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let test_file = test_addons_path
        .join("module_1")
        .join("models")
        .join("env_ref_probe.py")
        .sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_mgr = session.file_mgr();
    let file_info = file_mgr.get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");
    let (return_line, return_text) = content.lines().enumerate().find(|(_, l)| l.contains("return record"))
        .expect("return line in the probe");
    // the models of the classes a variable of the return line resolves to
    let mut models_of = |variable: &str| {
        let character = return_text.find(&format!(" {variable},"))
            .or_else(|| return_text.rfind(&format!(" {variable}")))
            .unwrap() as u32 + 1;
        let symbols = get_resolved_symbols_at_position(&mut session, file_symbol, file_info, return_line as u32, character);
        symbols.iter().filter_map(|s| match s {
            SymbolKey::Class(class) => session.st()[*class]._model.as_ref().map(|model| model.name.to_string()),
            _ => None,
        }).collect::<std::collections::BTreeSet<_>>()
    };
    for (variable, model) in [
        ("record", Some("module_1.inherits_concrete_probe")),
        ("view", Some("ir.ui.view")),
        ("model", Some("ir.model")),
        ("company", Some("res.company")),
        ("menu", Some("ir.ui.menu")),
        ("module", Some("ir.module.module")),
        ("field", Some("ir.model.fields")),
        ("selection", Some("ir.model.fields.selection")),
        ("group", Some("res.groups")),
        ("positional", Some("res.groups")),
        ("csv_row", Some("module_1.env_ref_probe")),
        ("asset", Some("ir.asset")),
        // a deletion is no record, an xml_id declared for two models has no single type
        ("deleted", None),
        ("multi", None),
        ("unknown", None),
    ] {
        let expected = model.into_iter().map(String::from).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(models_of(variable), expected, "{variable}: the models of its type");
    }
    // members of the model are found through the result
    let (line, text) = content.lines().enumerate().find(|(_, l)| l.contains("record.use_target_value")).unwrap();
    let names = resolved_names(&mut session, file_symbol, file_info, line as u32, (text.find("use_target_value").unwrap() + 3) as u32);
    assert!(names.iter().any(|n| n == "use_target_value"), "record.use_target_value: got {names:?}");
    // and completed after the call: `self.env.ref("base.main_company").` lists the res.company fields
    let (line, text) = content.lines().enumerate().find(|(_, l)| l.contains("main_company\").currency_id")).unwrap();
    let character = (text.find("currency_id").unwrap()) as u32;
    let labels: Vec<String> = match CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, line as u32, character) {
        Some(CompletionResponse::Array(items)) => items.into_iter().map(|i| i.label).collect(),
        Some(CompletionResponse::List(list)) => list.items.into_iter().map(|i| i.label).collect(),
        None => vec![],
    };
    assert!(labels.iter().any(|l| l == "currency_id"), "completion after env.ref() should list the res.company fields, got: {labels:?}");
}

/// A field reached through the model class (`Model.name`) is the descriptor itself, as
/// `Field.__get__(None, owner)` returns it; through a record (`self.name`) it is the value.
pub fn test_field_through_class_is_descriptor(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file))
        .expect("Failed to get file symbol");
    let (line, text) = content.lines().enumerate().find(|(_, l)| l.contains("return on_class, on_instance")).unwrap();
    let on_class = resolved_names(&mut session, file_symbol, file_info, line as u32, text.find("on_class").unwrap() as u32 + 1);
    assert_eq!(on_class, vec!["Char"], "EnvRefProbe.name is the fields.Char descriptor");
    let on_instance = resolved_names(&mut session, file_symbol, file_info, line as u32, text.find("on_instance").unwrap() as u32 + 1);
    assert_eq!(on_instance, vec!["str"], "self.name is the value of the field");
    let (line, text) = content.lines().enumerate().find(|(_, l)| l.contains("on_class = EnvRefProbe.name")).unwrap();
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, text.rfind("name").unwrap() as u32 + 1)
        .unwrap_or_default();
    assert!(hover.contains("Char"), "hover on EnvRefProbe.name shows the descriptor type, got: {hover}");
}

/// `records.mapped('field')`: the records of the comodel of a relational field (through a
/// path too), a list for another field.
pub fn test_mapped_gives_the_comodel(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)).unwrap();
    let (line, text) = content.lines().enumerate().find(|(_, l)| l.contains("return companies, names, currencies")).unwrap();
    let mut of = |variable: &str| {
        let character = text.find(variable).unwrap() as u32 + 1;
        get_resolved_symbols_at_position(&mut session, file_symbol, file_info, line as u32, character).iter().map(|s| match s {
            SymbolKey::Class(class) => session.st()[*class]._model.as_ref().map(|m| m.name.to_string()).unwrap_or_else(|| session.st()[*class].name.to_string()),
            other => session.st().name(*other).to_string(),
        }).collect::<Vec<_>>()
    };
    assert_eq!(of("companies"), ["res.company"]);
    assert_eq!(of("names"), ["list"]);
    assert_eq!(of("currencies"), ["res.currency"]);
    // a `Char`: a list of strings
    let character = text.find("names").unwrap() as u32 + 1;
    let names = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character).unwrap_or_default();
    assert!(names.contains("names: list[str]"), "mapped('name') is a list[str], hover: {names}");
}

/// The rows of `search_read` and `read` where Odoo does not declare them: `_read_format` adds every asked field to
/// `{'id': record.id}`, so the values of a row are unknown (`list[dict]`). `read` declares `list[ValuesType]` from
/// 18, `search_read` from 19.
pub fn test_read_rows_are_plain_dicts(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)).unwrap();
    let major = session.sync_odoo.version.major;
    let mut cases: Vec<(&str, &str)> = if major >= 19 {
        vec![("rows", "rows: list[ValuesType]")]
    } else {
        vec![("rows", "rows: list[dict]"), ("first_name", "first_name: Any")]
    };
    if major >= 18 {
        cases.push(("read_rows", "read_rows: list[ValuesType]"));
    } else {
        cases.extend([("read_rows", "read_rows: list[dict]"), ("read_name", "read_name: Any")]);
    }
    let (line, text) = content.lines().enumerate()
        .find(|(_, l)| l.contains("return rows, first_name, read_rows, read_name")).unwrap();
    for (variable, expected) in cases {
        let character = text.find(&format!(" {variable}")).unwrap() as u32 + 2;
        let shown = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character).unwrap_or_default();
        assert!(shown.contains(expected), "`{variable}` should show `{expected}`, hover: {shown}");
    }
}

/// The files a manifest names open from it (document links), inside the quotes.
pub fn test_manifest_document_links(mut session: SessionInfo) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("__manifest__.py").sanitize();
    let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&manifest));
    let links = odoo_ls_server::features::document_link::DocumentLinkFeature::get(&mut session, lsp_types::DocumentLinkParams {
        text_document: lsp_types::TextDocumentIdentifier { uri: odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&manifest) },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).expect("links");
    let targets: Vec<String> = links.iter().filter_map(|l| l.target.as_ref().map(|t| t.to_string())).collect();
    assert!(targets.iter().any(|t| t.ends_with("records/env_ref_probe.xml")), "links: {targets:?}");
    let content = std::fs::read_to_string(&manifest).unwrap();
    let link = links.iter().find(|l| l.target.as_ref().is_some_and(|t| t.to_string().ends_with("records/env_ref_probe.xml"))).unwrap();
    let line = content.lines().nth(link.range.start.line as usize).unwrap();
    assert_eq!(&line[link.range.start.character as usize..link.range.end.character as usize], "records/env_ref_probe.xml");
}

/// A string of Python and an attribute of XML that are the path of a file of a module are links
/// to it; a path of no file, or of no module, is not.
pub fn test_document_links_of_python_and_xml(mut session: SessionInfo) {
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::core::odoo::Odoo;
    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let mut links_of = |file: &str, language: &str, text: String| -> Vec<(String, String)> {
        let path = addons.join(file).sanitize();
        let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path));
        let uri = FileMgr::pathname2uri(&path);
        let text_document = lsp_types::TextDocumentItem { uri: uri.clone(), language_id: language.to_string(), version: 1, text: text.clone() };
        Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams { text_document });
        odoo_ls_server::core::build_scheduler::BuildScheduler::process_rebuilds(&mut session, false);
        let links = odoo_ls_server::features::document_link::DocumentLinkFeature::get(&mut session, lsp_types::DocumentLinkParams {
            text_document: lsp_types::TextDocumentIdentifier { uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        }).expect("links");
        links.iter().map(|link| {
            let line = text.lines().nth(link.range.start.line as usize).unwrap();
            let target = link.target.as_ref().unwrap().to_string();
            (line[link.range.start.character as usize..link.range.end.character as usize].to_string(), target.rsplit('/').next().unwrap().to_string())
        }).collect()
    };
    let python = std::fs::read_to_string(addons.join("module_1/models/env_ref_probe.py")).unwrap() + r#"
SCRIPT = 'module_1/static/src/scoped/shared.js'
RECORDS = r"""/module_1/records/test_records.xml"""
MISSING = 'module_1/static/src/scoped/missing.js'
NO_MODULE = 'no_such_module/static/src/a.js'
"#;
    assert_eq!(links_of("module_1/models/env_ref_probe.py", "python", python), [
        ("module_1/static/src/scoped/shared.js".to_string(), "shared.js".to_string()),
        ("/module_1/records/test_records.xml".to_string(), "test_records.xml".to_string()),
    ]);
    let xml = std::fs::read_to_string(addons.join("module_1/records/env_ref_probe.xml")).unwrap().replacen("</odoo>", r#"    <record id="link_probe" model="ir.attachment">
        <field name="datas" type="base64" file="module_1/static/src/scoped/shared.js"/>
        <field name="url">/module_1/static/src/scoped/missing.js</field>
    </record>
</odoo>"#, 1);
    assert_eq!(links_of("module_1/records/env_ref_probe.xml", "xml", xml), [
        ("module_1/static/src/scoped/shared.js".to_string(), "shared.js".to_string()),
    ]);
}

/// The outline selects the name of a function, a class or a record, inside the range of the whole
/// of it (`selectionRange` of `textDocument/documentSymbol`).
pub fn test_document_symbols_select_names(mut session: SessionInfo) {
    use lsp_types::{DocumentSymbol, DocumentSymbolResponse};
    use odoo_ls_server::features::document_symbols::DocumentSymbolFeature;
    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    fn flatten(symbols: &[DocumentSymbol], all: &mut Vec<DocumentSymbol>) {
        for symbol in symbols {
            all.push(symbol.clone());
            flatten(symbol.children.as_deref().unwrap_or_default(), all);
        }
    }
    let mut selected = |file: &str| -> Vec<(String, String, bool)> {
        let path = addons.join(file).sanitize();
        let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path));
        let info = session.file_mgr().get_file_info(&path).unwrap();
        let Some(DocumentSymbolResponse::Nested(symbols)) = DocumentSymbolFeature::get_symbols(&mut session, info) else { panic!("no symbols of {file}") };
        let text = std::fs::read_to_string(&path).unwrap();
        let mut all = vec![];
        flatten(&symbols, &mut all);
        all.iter().map(|symbol| {
            let (range, selection) = (symbol.range, symbol.selection_range);
            let line = text.lines().nth(selection.start.line as usize).unwrap();
            let inside = (range.start.line, range.start.character) <= (selection.start.line, selection.start.character)
                && (selection.end.line, selection.end.character) <= (range.end.line, range.end.character);
            let several_lines = range.end.line > range.start.line;
            assert!(inside, "{file}: {} selects outside of its range", symbol.name);
            (symbol.name.clone(), line[selection.start.character as usize..selection.end.character as usize].to_string(), several_lines)
        }).collect()
    };
    let python = selected("module_1/models/env_ref_probe.py");
    let named: Vec<_> = python.iter().filter(|(name, text, _)| name != text).collect();
    assert!(named.is_empty(), "{named:?}");
    assert!(python.iter().any(|(_, _, several_lines)| *several_lines), "no function or class of several lines: {python:?}");
    let xml = selected("module_1/records/env_ref_probe.xml");
    assert_eq!(xml[0].1, "odoo");
    let records: Vec<_> = xml.iter().filter(|(name, _, _)| name.starts_with("[record] ")).collect();
    assert!(!records.is_empty());
    for (name, text, _) in records {
        assert_eq!(name, &format!("[record] {text}"));
    }
    let fields: Vec<_> = xml.iter().filter(|(name, _, _)| name.starts_with("[field] ")).collect();
    for (name, text, _) in fields {
        assert_eq!(name, &format!("[field] {text}"));
    }
}

/// Renaming a field edits its declaration and its uses in Python (attributes, domains) and XML;
/// renaming a model edits the strings that name it.
pub fn test_rename_field_and_model(mut session: SessionInfo) {
    use odoo_ls_server::features::rename::RenameFeature;
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file));
    let uri = odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&test_file);
    let at = |needle: &str, delta: usize| {
        let line = content.lines().position(|l| l.contains(needle)).unwrap();
        lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
            position: lsp_types::Position { line: line as u32, character: (content.lines().nth(line).unwrap().find(needle).unwrap() + delta) as u32 },
        }
    };
    let rename = |session: &mut SessionInfo, position, new_name: &str| {
        let edit = RenameFeature::rename(session, lsp_types::RenameParams { text_document_position: position, new_name: new_name.to_string(), work_done_progress_params: Default::default() })
            .expect("an edit");
        let mut edits: Vec<(String, u32)> = edit.changes.unwrap().into_iter()
            .flat_map(|(uri, edits)| edits.into_iter().map(move |e| (uri.to_string().rsplit('/').next().unwrap().to_string(), e.range.start.line)))
            .collect();
        edits.sort();
        edits
    };
    let field_edits = rename(&mut session, at("probe_amount = fields", 2), "probe_total");
    let files: Vec<&str> = field_edits.iter().map(|(f, _)| f.as_str()).collect();
    assert_eq!(files.iter().filter(|f| **f == "env_ref_probe.py").count(), 6, "declaration, domain, attributes (under isinstance too): {field_edits:?}");
    assert_eq!(rename(&mut session, at("self.probe_amount.bit_length", 6), "probe_total"), field_edits, "from a narrowed read");
    assert!(files.contains(&"env_ref_probe.xml"), "the XML field: {field_edits:?}");
    // records/module_1.env_ref_probe.csv would go on loading into the old name
    let refused = RenameFeature::rename(&mut session, lsp_types::RenameParams { text_document_position: at("_name = \"module_1.env_ref_probe\"", 10), new_name: "module_1.renamed_probe".to_string(), work_done_progress_params: Default::default() });
    assert!(refused.is_none(), "rename of a model a CSV file is named after: {refused:?}");
    let model_file = test_file.replace("env_ref_probe.py", "base_test_models.py");
    let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&model_file));
    let line = std::fs::read_to_string(&model_file).unwrap().lines().position(|l| l.contains("_name = \"pygls.tests.base_test_model\"")).unwrap();
    let position = lsp_types::TextDocumentPositionParams {
        text_document: lsp_types::TextDocumentIdentifier { uri: odoo_ls_server::core::file_mgr::FileMgr::pathname2uri(&model_file) },
        position: lsp_types::Position { line: line as u32, character: 14 },
    };
    let model_edits = rename(&mut session, position, "pygls.tests.renamed_model");
    assert!(model_edits.iter().filter(|(f, _)| f == "base_test_models.py").count() >= 2, "_name and env[...]: {model_edits:?}");
}

/// With a function (`mapped(lambda ...)`) or a variable xml_id (`env.ref(xml_id)`) the hooks do not
/// know the result: it is `Any`, the signature shows Odoo's annotation (19+) or `Any` (17, 18),
/// and calling the result is not checked (no OLS01007).
pub fn test_unknown_hook_results(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    // the build's diagnostics, before anything opens the file again
    let diagnostics = common::get_diagnostics_for_path(&mut session, &test_file);
    let line_of = |needle: &str| content.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in the probe")) as u32;
    let codes_on = |line: u32| common::diag_on_line(&diagnostics, line).into_iter()
        .filter_map(|d| match &d.code { Some(lsp_types::NumberOrString::String(code)) => Some(code.clone()), _ => None })
        .collect::<Vec<_>>();
    // guard: the file's diagnostics were published
    let unknown = line_of("self.env.ref(\"module_1.no_such_record\")");
    assert!(codes_on(unknown).iter().any(|c| c == "OLS05001"), "OLS05001 on the unknown xml_id, file diagnostics: {diagnostics:?}");
    for needle in ["mapped(lambda p: p.name)(1, 2, 3)", "self.env.ref(xml_id)(1, 2, 3)"] {
        let codes = codes_on(line_of(needle));
        assert!(!codes.iter().any(|c| c == "OLS01007"), "{needle}: the call of an unknown result is not checked, got {codes:?}");
    }

    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)).unwrap();
    let major = session.sync_odoo.version.major;
    let mut hover = |needle: &str, word: &str, offset: usize| {
        let line = line_of(needle);
        let text = content.lines().nth(line as usize).unwrap();
        let character = (text.find(word).unwrap() + offset) as u32;
        let markdown = common::get_hover_markdown(&mut session, file_symbol, file_info, line, character).unwrap_or_default();
        markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
    };
    // 19+: the result Odoo's `@overload`s annotate (B-T (b): no element type from the lambda); up to 18: `Any`
    let (mapped_text, ref_text) = if major >= 19 {
        ("(variable) mapped_any: (list[Any] | BaseModel)", "(variable) ref_any: BaseModel")
    } else {
        ("(variable) mapped_any: Any", "(variable) ref_any: Any")
    };
    assert_eq!(hover("return mapped_any, ref_any", "mapped_any", 1), mapped_text);
    assert_eq!(hover("return mapped_any, ref_any", "ref_any", 1), ref_text);
    let mapped = hover("mapped_any = self.env", ".mapped(", 2);
    let reference = hover("ref_any = self.env", ".ref(", 2);
    if major >= 19 {
        assert!(mapped.starts_with("(method) def mapped(self, ") && mapped.ends_with(" -> list | BaseModel"), "mapped: {mapped}");
        assert!(reference.starts_with("(method) def ref(self, ") && reference.ends_with(" -> BaseModel | None"), "ref: {reference}");
    } else {
        assert_eq!(mapped, "(method) def mapped(self, func) -> Any");
        assert_eq!(reference, "(method) def ref(self, xml_id, raise_if_not_found) -> Any");
    }
}


/// `_xmlid_to_res_id` returns the item of a call that gives a record id or `False`. Up to 18.0 the types of the first
/// tuple are unknown (`_xmlid_lookup` is annotated with a bare `tuple`).
pub fn test_xml_id_gives_an_id_or_false(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)).unwrap();
    let position = common::position_after(&content, "        res_id");
    let shown = common::get_hover_markdown(&mut session, file_symbol, file_info, position.line, position.character - 1)
        .unwrap_or_default();
    let expected = if session.sync_odoo.version.major >= 19 { "(int | bool)" } else { "(bool | Any)" };
    assert!(shown.contains(&format!("res_id: {expected}")), "`{expected}` expected, hover: {shown}");
}

/// B: on Odoo 19+ a `mapped(...)` / `env.ref(...)` whose result the hook cannot compute falls back to the result
/// the `@overload`s of Odoo annotate (19.0/20.0 `odoo/orm/models.py` and `environments.py`):
/// `mapped(str) -> list[Any] | BaseModel`, `mapped(Callable[[Self], T]) -> list[T] | BaseModel`,
/// `ref(xml_id, raise_if_not_found=True) -> BaseModel`, `ref(xml_id, False) -> BaseModel | None`.
/// Up to 18 the result stays `Any` by design (D3-a of debates/hover-types/PLAN.md).
pub fn test_overload_fallback_of_unknown_hook_results(mut session: SessionInfo) {
    let test_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
        .join("module_1").join("models").join("env_ref_probe.py").sanitize();
    let content = std::fs::read_to_string(&test_file).unwrap();
    let file_info = session.file_mgr().get_file_info(&test_file).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&test_file)).unwrap();
    // hover on the target of the assignment `name = ...` in `overload_fallback_probe`
    let mut variable = |name: &str| {
        let prefix = format!("{name} = ");
        let line = content.lines().position(|l| l.trim_start().starts_with(&prefix)).unwrap_or_else(|| panic!("`{prefix}` in the probe")) as u32;
        let text = content.lines().nth(line as usize).unwrap();
        let character = (text.find(name).unwrap() + 1) as u32;
        let markdown = common::get_hover_markdown(&mut session, file_symbol, file_info, line, character).unwrap_or_default();
        markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
    };
    let lambda_result = variable("lambda_result");
    let variable_result = variable("variable_result");
    let ref_variable = variable("ref_variable");
    let ref_unknown = variable("ref_unknown");
    let ref_optional = variable("ref_optional");
    let mapped_unknown_field = variable("mapped_unknown_field");
    let mapped_keyword = variable("mapped_keyword");
    let ref_flag = variable("ref_flag");
    let ref_positional = variable("ref_positional");
    let ref_true = variable("ref_true");
    if session.sync_odoo.version.major >= 19 {
        let mut failures = vec![];
        for (shown, expected) in [
            // B-T (b): the element type of `mapped(lambda)` is `Any`, so both overloads give `list[Any]`
            (&lambda_result, "(variable) lambda_result: (list[Any] | BaseModel)"),
            (&variable_result, "(variable) variable_result: (list[Any] | BaseModel)"),
            (&ref_variable, "(variable) ref_variable: BaseModel"),
            (&ref_unknown, "(variable) ref_unknown: BaseModel"),
            (&ref_optional, "(variable) ref_optional: (BaseModel | None)"),
            // a literal the hook cannot read, a keyword `func`
            (&mapped_unknown_field, "(variable) mapped_unknown_field: (list[Any] | BaseModel)"),
            (&mapped_keyword, "(variable) mapped_keyword: (list[Any] | BaseModel)"),
            // a non-literal flag and a positional `False`: both stubs accept the first, the second selects one
            (&ref_flag, "(variable) ref_flag: (BaseModel | None)"),
            (&ref_positional, "(variable) ref_positional: (BaseModel | None)"),
            // overload selection tells `Literal[True]` from `Literal[False]`: `raise_if_not_found=True` selects the
            // first overload alone
            (&ref_true, "(variable) ref_true: BaseModel"),
        ] {
            if shown != expected {
                failures.push(format!("shows `{shown}`, expected `{expected}`"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    } else {
        // guard: unchanged on 17 and 18
        for (shown, name) in [(&lambda_result, "lambda_result"), (&variable_result, "variable_result"), (&ref_variable, "ref_variable"), (&ref_unknown, "ref_unknown"), (&ref_optional, "ref_optional"),
            (&mapped_unknown_field, "mapped_unknown_field"), (&mapped_keyword, "mapped_keyword"), (&ref_flag, "ref_flag"), (&ref_positional, "ref_positional"), (&ref_true, "ref_true")] {
            assert_eq!(shown, &format!("(variable) {name}: Any"));
        }
    }
}
