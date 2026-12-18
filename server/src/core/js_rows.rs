//! Typed rows of the ORM service (docs/work/js-impl/DESIGN-FG.md, F-9): `this.orm.read("res.partner", ids, ["email"])` gives
//! `OdooLsRow<"res.partner", "email">[]` instead of `any`. One document of ours, built from the Python models that the
//! open JS files name with a literal: the fields of each model with the TypeScript type of their field class, and the
//! overloads of `read` and `searchRead` (and the model, field and method names of the other calls) that merge into the
//! `ORM` interface of Odoo. A model that is not a literal, and `orm.call`, keep the signatures of Odoo (`any`).
//!
//! Nothing is declared with `ts_check` or while a `// @ts-check` file is open: the types would add errors to what the user
//! asked to check. Regenerated at each sync of the declarations; the bridge sends a text only when it differs.

use std::collections::BTreeMap;

use crate::core::symbols::symbol_keys::{ModelSymbolKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::features::orm_strings::{sites_in, OrmKind};
use crate::threads::SessionInfo;

pub const ROWS_DOC: &str = "odoo-ls.rows.d.ts";

/// Whether `path` is the document of the rows: internal, no answer may point into it
pub fn is_rows_doc_path(path: &str) -> bool {
    path.rsplit(['/', '\\']).next().is_some_and(|name| name == ROWS_DOC)
}

pub const EMPTY: &str = "// odoo-ls: no typed rows.\nexport {};\n";

/// The TypeScript type of the value that `read` gives for a field of the class `class`
fn ts_type(class: &str) -> Option<&'static str> {
    Some(match class {
        "Char" | "Text" | "Html" | "Date" | "Datetime" | "Binary" | "Image" | "Reference" | "Selection" => "string | false",
        "Id" | "Integer" | "Float" | "Monetary" => "number",
        "Boolean" => "boolean",
        "Many2one" => "[number, string] | false",
        "One2many" | "Many2many" => "number[]",
        "Many2oneReference" => "number | false",
        "Json" | "Properties" | "PropertiesDefinition" => "any",
        _ => return None,
    })
}

/// The name of the field class that evaluates `field`
fn field_class(session: &mut SessionInfo, field: SymbolKey) -> Option<String> {
    let SymbolKey::Variable(variable) = field else { return None };
    let evaluations = session.st()[variable].evaluations.clone();
    for eval in evaluations.iter() {
        let symbol = eval.symbol.get_symbol(session, None, &mut vec![], None);
        for weak in SymbolTable::follow_ref(&symbol, session, None, true, false, None, None) {
            if let Some(class) = weak.upgrade_weak(session.st())
                && SymbolTable::is_field_class(session, class)
            {
                return session.sync_odoo.get_main_entry_tree(class).flatten().last().map(|name| name.to_string());
            }
        }
    }
    None
}

/// `{ name: type; ... }` for the fields of `model`, `None` when no module of the project defines it
fn fields_of(session: &mut SessionInfo, model: &str) -> Option<BTreeMap<String, &'static str>> {
    let key = session.model_mgr().get_model_key(model)?;
    let main: Vec<ModelSymbolKey> = session.model_mgr()[key].get_main_symbols(session, None).collect();
    let class: SymbolKey = (*main.first()?).into();
    let members = SymbolTable::all_members(class, session, true, true, false, None, false);
    let mut fields = BTreeMap::new();
    for (name, symbols) in members {
        let Some(&symbol) = symbols.first() else { continue };
        let ty = field_class(session, symbol).and_then(|class| ts_type(&class)).unwrap_or("any");
        fields.insert(name.to_string(), ty);
    }
    Some(fields)
}

fn quoted(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_string())
}

/// The text of the document for `models` and the module of the ORM service
fn render(module: &str, models: &[(String, BTreeMap<String, &'static str>)]) -> String {
    if models.is_empty() {
        return EMPTY.to_string();
    }
    let mut text = String::from("export {};\n");
    text.push_str("interface OdooLsMagic { id: number; display_name: string; create_date: string | false; write_date: string | false; create_uid: [number, string] | false; write_uid: [number, string] | false }\n");
    text.push_str("interface OdooLsModels {\n");
    for (name, fields) in models {
        let list: String = fields.iter().map(|(field, ty)| format!(" {}: {ty};", quoted(field))).collect();
        text.push_str(&format!("  {}: OdooLsMagic & {{{list} }};\n", quoted(name)));
    }
    text.push_str("}\n");
    text.push_str("type OdooLsRow<M extends keyof OdooLsModels, F extends keyof OdooLsModels[M]> = { [K in F | (\"id\" & keyof OdooLsModels[M])]: OdooLsModels[M][K] };\n");
    let generic = "<M extends keyof OdooLsModels, F extends keyof OdooLsModels[M] = keyof OdooLsModels[M]>";
    text.push_str(&format!(
        "declare module {} {{ interface ORM {{\n  searchRead{generic}(model: M, domain: any[], fields?: F[], kwargs?: object): Promise<OdooLsRow<M, F>[]>;\n  searchRead(model: string, domain: any[], fields?: string[], kwargs?: object): Promise<{{ id: number; [field: string]: any }}[]>;\n  read{generic}(model: M, ids: number[], fields?: F[], kwargs?: object): Promise<OdooLsRow<M, F>[]>;\n  read(model: string, ids: number[], fields?: string[], kwargs?: object): Promise<{{ id: number; [field: string]: any }}[]>;\n}} }}\n",
        quoted(module)
    ));
    text
}

/// Build the document from the open JS files and send it when it differs from the last one
pub fn sync(session: &mut SessionInfo) {
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_ref() else { return };
    let Some((module, checked, open)) = bridge.rows_inputs() else { return };
    if open.is_empty() {
        return;
    }
    let text = if checked {
        EMPTY.to_string()
    } else {
        let major = session.sync_odoo.version.major;
        let mut names: Vec<String> = vec![];
        for path in &open {
            if !path.ends_with(".js") {
                continue;
            }
            let Some(info) = session.file_mgr().get_file_info(path) else { continue };
            let Some(content) = session.file_mgr()[info].text_document().map(|document| document.contents().to_string()) else { continue };
            for site in sites_in(&content, major >= 19) {
                if site.kind == OrmKind::Model && site.closed
                    && let Some(name) = content.get(site.range)
                {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        names.dedup();
        let mut models = vec![];
        for name in names {
            if let Some(fields) = fields_of(session, &name) {
                models.push((name, fields));
            }
        }
        render(&module, &models)
    };
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.set_rows_doc(text);
    }
}
