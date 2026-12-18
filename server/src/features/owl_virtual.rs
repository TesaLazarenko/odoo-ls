//! OWL-template virtual documents.
//!
//! LSP features (hover, definition, completion, references, semantic tokens) for the
//! JavaScript expressions embedded in XML OWL templates. Each component gets a minimal
//! virtual `.js` — an `import` of the class plus one `/** @this {Class} */` function per
//! expression — opened in tsserver; requests are forwarded at mapped positions and results
//! mapped back onto the XML. Design, rationale and the references machinery are documented
//! in `server/docs/owl-virtual-docs.md`.
//!
//! Positions: tsserver speaks UTF-16 (converted at the boundary); everything internal is
//! bytes. The compiled expression is byte-aligned with the XML attribute value, so mapping
//! between the two is a constant offset per expression — but for the `this.` an Owl 2 template
//! (Odoo 17–19) gets before each bare member name, which the expression records.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionTriggerKind,
    GotoDefinitionResponse, Hover, HoverContents, Location, MarkupContent, MarkupKind, Position,
    Range, SemanticTokens,
};
use ruff_source_file::{LineIndex, PositionEncoding};

use crate::core::file_mgr::{FileInfoKey, FileMgr, offset_to_position_with_line_index, position_to_offset_with_line_index};
use crate::core::js_arch_builder::JsExportKind;
use crate::features::owl_component_utils::{template_reference_resolves};
use crate::core::js_declarations::is_declaration_doc_path;
use crate::core::tsserver_bridge::{ts_to_lsp_location, TsLocation, TsServerBridge};
use crate::features::{owl_callers, owl_props};
use crate::features::owl_tag::{self, AttrValue, Piece, TagAttr, TagSite, TagTarget, TagZone, TAG_FN_PREFIX};
use crate::features::xml_repair::{self, OpenValue};
use crate::features::owl_expr::{OWL2_NOT_IN_CONTEXT, compile_owl2_expr, compile_owl_expr, interp_chunk_ranges_open, this_token_at};
use crate::features::owl_xml_utils::{TEMPLATE_NAME_ATTRS, component_tag_name_range, is_owl_expression_attr, is_owl_interpolation_attr, is_prop_expr_attr, tag_is_component, template_name_of};
use crate::features::semantic_tokens::{SemanticTokensFeature, TokMod, TokType, U16ToByte};
use crate::threads::SessionInfo;

const SYNTHETIC_FN_PREFIX: &str = "__ols_m";

/// What the virtual doc declares besides the synthetic functions (the helpers of `t-foreach`, the
/// placeholder of an empty expression): never offered to the client.
const VDOC_NAME_PREFIX: &str = "__ols_";

/// The sort text TypeScript gives to the words of a JS file it does not check, offered next to the real entries.
const JS_WORD_SORT_TEXT: &str = "18";

/// The name written after the cursor of an empty expression, so that the statement parses.
const EMPTY_EXPR_PLACEHOLDER: &str = "__ols_e";

/// Header of a doc whose templates loop (`t-foreach`): the key and the value of an iteration over an
/// object (its keys as strings, `T[keyof T]`; `any` while it has no known key), a Map (its keys, its values), an
/// array or another iterable (the element) or a string. Anything else is `any`.
const FOREACH_HELPERS: &str = "\
/** @template T @param {T} c @returns {unknown extends T ? any : NonNullable<T> extends infer U ? U extends ReadonlyMap<infer K, any> ? K : U extends readonly any[] ? U[number] : U extends string ? string : U extends Iterable<infer E> ? E : U extends object ? ([keyof U] extends [never] ? any : [Extract<keyof U, string>] extends [never] ? string : Extract<keyof U, string>) : any : never} */ function __ols_k(c) { return /** @type {any} */ (c); }
/** @template T @param {T} c @returns {unknown extends T ? any : NonNullable<T> extends infer U ? U extends ReadonlyMap<any, infer V> ? V : U extends readonly any[] ? U[number] : U extends string ? string : U extends Iterable<infer E> ? E : U extends object ? ([keyof U] extends [never] ? any : U[keyof U]) : any : never} */ function __ols_v(c) { return /** @type {any} */ (c); }
";

/// The keywords that start a statement, no expression: TypeScript lists them at the start of any place, a template has no use for them.
fn is_statement_keyword(item: &CompletionItem) -> bool {
    const STATEMENT_KEYWORDS: [&str; 20] = [
        "class", "const", "let", "var", "import", "export", "if", "else", "for", "while", "do", "switch", "case", "default", "break",
        "continue", "return", "throw", "try", "with",
    ];
    item.kind == Some(CompletionItemKind::KEYWORD) && STATEMENT_KEYWORDS.contains(&item.label.as_str())
}

/// A template-local in scope for an expression (`t-set` or `t-foreach`/`t-as`), emitted
/// into the function preamble as a `let` so tsserver types bare identifiers. `decl_offset`
/// is the XML byte of the declared name, for go-to-definition on a local.
#[derive(Clone)]
pub(crate) enum TemplateLocal {
    /// `t-set="name" t-value="EXPR"` → `let name = (EXPR);`.
    Set { name: String, value: String, decl_offset: usize },
    /// `t-set="name">body</t>` (body form, no `t-value`) → an `any` (the body is markup).
    SetBody { name: String, decl_offset: usize },
    /// `t-foreach="COLL" t-as="name"` → the loop bindings (`name`, `name_value`,
    /// `name_index`, `name_first`, `name_last`).
    Foreach { name: String, collection: String, decl_offset: usize },
}

impl TemplateLocal {
    /// The primary identifier the directive binds (the `t-as` / `t-set` name).
    pub(crate) fn name(&self) -> &str {
        match self {
            TemplateLocal::Set { name, .. }
            | TemplateLocal::SetBody { name, .. }
            | TemplateLocal::Foreach { name, .. } => name,
        }
    }

    /// XML byte offset of the declared name (inside the `t-set` / `t-as` attribute value).
    fn decl_offset(&self) -> usize {
        match self {
            TemplateLocal::Set { decl_offset, .. }
            | TemplateLocal::SetBody { decl_offset, .. }
            | TemplateLocal::Foreach { decl_offset, .. } => *decl_offset,
        }
    }
}

/// A preamble `let <ident>` declaration, relative to the start of a preamble string. Turned
/// into an absolute `LocalDecl` once the block's virtual position is known.
struct PreDecl {
    /// Byte offset of the identifier within the preamble string.
    rel_offset: usize,
    /// Byte length of the identifier (may be a derived name, e.g. `rec_index`).
    v_name_len: usize,
    /// XML byte offset of the source declaration name (the `t-set` / `t-as` value).
    xml_offset: usize,
    /// Byte length of the source declaration name.
    xml_name_len: usize,
}

/// A preamble `let <name>` declaration located in the assembled virtual file, mapping the
/// identifier's virtual byte range back to the XML declaration that produced it.
struct LocalDecl {
    v_byte_start: usize,
    v_byte_end: usize,
    xml_byte_start: usize,
    xml_name_len: usize,
}

/// An OWL directive expression collected from an XML template.
pub(crate) struct CollectedExpr {
    pub(crate) template_name: String,
    /// Raw source text of the expression — a verbatim slice of the XML (entities not
    /// decoded), so its byte offsets line up 1:1 with the XML file.
    pub(crate) text: String,
    /// Byte offset of the expression's first char in the XML source.
    pub(crate) xml_byte_start: usize,
    /// Template-locals in scope for this expression, in declaration order (outermost first).
    pub(crate) locals: Vec<TemplateLocal>,
    /// `true` when `text` is a *static component tag name* (`<ChangeLine/>`), spliced through
    /// a `const Tag = Class.components["Tag"];` local. Carries no preamble (a tag resolves
    /// against the class, never shadowed by a template-local).
    pub(crate) is_component_tag: bool,
    /// `true` for a `t-ref`: in Owl 2 its value is the name of the ref, not an expression, so
    /// its bare name is no member of the component.
    pub(crate) is_ref: bool,
    /// The event of the `t-on-<event>` attribute an arrow function handler is the value of: its first
    /// parameter has the type of that event. `None` for any other expression.
    pub(crate) event: Option<String>,
    /// For a component tag: its props, which are the keys of one object literal in one function (see [`owl_tag`]). The expression
    /// then holds nothing else.
    pub(crate) tag: Option<Box<CollectedTag>>,
}

/// The props of a component tag, as they are in the XML.
pub(crate) struct CollectedTag {
    /// The offset of the `<`
    pub(crate) start: usize,
    /// The static tag name: its range in the XML. `None` for a `t-component`
    pub(crate) name: Option<std::ops::Range<usize>>,
    /// The text of the static tag name
    pub(crate) name_text: Option<String>,
    /// The expression of a `t-component`: offset and text
    pub(crate) dynamic: Option<(usize, String)>,
    /// The expression of `t-props`
    pub(crate) t_props: Option<(usize, String)>,
    pub(crate) attrs: Vec<CollectedAttr>,
    /// Whether the tag has content (the `slots` prop)
    pub(crate) has_content: bool,
}

pub(crate) struct CollectedAttr {
    pub(crate) key: String,
    pub(crate) name_start: usize,
    pub(crate) name_len: usize,
    /// The offset and the text of the value if it is an expression of the literal, `None` for a value that goes elsewhere
    /// (`Any`) or for the plain text of a `.translate` (`text`)
    pub(crate) value: Option<(usize, String)>,
    pub(crate) text: bool,
}

/// A spliced expression placed in the virtual `.js`, carrying the data needed to map a
/// position between the XML source and the virtual file in both directions.
struct SplicedExpr {
    /// Byte offset of the compiled expression's start inside the virtual file.
    v_byte_start: usize,
    /// The compiled expression text. Byte-aligned with the XML raw text (word-op
    /// replacement is length-preserving), but for [`Self::inserts`].
    compiled: String,
    /// Byte offset of the expression's first char in the XML source.
    xml_byte_start: usize,
    /// Byte length of the expression in the XML source.
    xml_len: usize,
    /// The text inserted before a bare member name of an Owl 2 template (`this.`, or
    /// `name: this.` for a shorthand key), as `(offset in the XML expression, inserted length)`,
    /// ascending. Empty for Owl 3.
    inserts: Vec<(usize, usize)>,
    /// `true` for a static component-tag expression. `compiled` is the tag name verbatim (the
    /// `const Tag` the splice declares), byte-aligned with the XML like any other expression;
    /// only go-to-definition differs, asking tsserver for the *type* of that local.
    is_tag: bool,
    /// Byte offset in the virtual file of a second place to complete at, for an empty expression
    /// of an Owl 2 template: the cursor completes the members of the component there, and the
    /// globals here (Owl 2 names both bare).
    global_probe: Option<GlobalProbe>,
    /// `true` for an empty expression (see [`build_virtual`]): nothing to hover on.
    blank: bool,
    /// `true` for the key of a prop on a component tag: `compiled` is the name of the prop, the XML expression is the whole name of the
    /// attribute (`onPick.bind`), the keys answer hover and definition as the name of the prop does.
    is_key: bool,
}

/// The second place to complete at, in an empty expression of Owl 2, and what it may offer.
struct GlobalProbe {
    /// Byte offset in the virtual file.
    v_byte: usize,
    /// The template locals in scope (the loop and `t-set` variables).
    locals: Vec<String>,
}

impl SplicedExpr {
    /// Byte offset just past the compiled expression in the virtual file.
    fn v_byte_end(&self) -> usize {
        self.v_byte_start + self.compiled.len()
    }

    /// Whether an XML byte cursor falls on this expression. End-inclusive so a cursor right
    /// after the last typed character (the common completion case) still counts; distinct
    /// expressions are never byte-adjacent, so two can't both match.
    fn contains_cursor(&self, xml_byte: usize) -> bool {
        self.xml_byte_start <= xml_byte && xml_byte <= self.xml_byte_start + self.xml_len
    }

    /// The offset into `compiled` of an offset into the XML expression. A cursor right before
    /// a bare name lands on the name, past the `this.` inserted before it.
    fn to_compiled(&self, xml_rel: usize) -> usize {
        if self.is_key {
            return xml_rel.min(self.compiled.len());
        }
        xml_rel + self.inserts.iter().filter(|(at, _)| *at <= xml_rel).map(|(_, len)| len).sum::<usize>()
    }

    /// The offset into the XML expression of an offset into `compiled`; `None` inside an
    /// inserted `this.`, which is nowhere in the XML. `is_end`: the exclusive end of a range,
    /// which may stop right before an insert.
    fn to_xml(&self, compiled_rel: usize, is_end: bool) -> Option<usize> {
        let mut shift = 0;
        for (at, len) in &self.inserts {
            let compiled_at = at + shift;
            if compiled_rel < compiled_at || (is_end && compiled_rel == compiled_at) {
                break;
            }
            if compiled_rel < compiled_at + len {
                return None;
            }
            shift += len;
        }
        Some(compiled_rel - shift)
    }

    /// Whether a virtual byte falls inside the compiled expression text (as opposed to the
    /// surrounding synthetic function wrapper).
    fn contains_v_byte(&self, v_byte: usize) -> bool {
        self.v_byte_start <= v_byte && v_byte < self.v_byte_end()
    }
}

/// A shim for a non-exported component's file: the real source **verbatim** plus a trailing
/// `export { … };`, so a doc can `import { Class }` from it. Its prefix is byte-identical
/// to the real file, so a hit in it identity-maps back.
#[derive(Clone)]
pub(crate) struct ShimDoc {
    /// Path of the shim (`<stem>.__ols_shim__.js`), sibling of the real file.
    pub(crate) path: String,
    /// The shim content (`real` + `\nexport { … };`).
    content: String,
}

/// Where an edit of a rename that is in a template document lies in the template
pub(crate) enum RenameSite {
    /// Another document
    NotHere,
    /// In the XML, at `location`; `shorthand`: it is the key of `{ name }`, which the new name must not replace
    Xml { location: Location, shorthand: bool },
    /// In the text that the compile of the template inserts: nowhere in the XML
    Inserted,
    /// In the document, in no expression of the XML (a local, a tag, a wrapper)
    Unmappable,
}

/// A built virtual document for one OWL **component**: import line + one `@this` function
/// per template expression, plus the data to map results back. Owned (independent of
/// `session`), so it can be held across `&mut session` bridge calls.
pub(crate) struct OwlVirtualDoc {
    /// Path of the virtual `.js` (next to the real file, stem `<file>.<Class>`).
    pub(crate) virtual_path: String,
    /// The virtual content sent to tsserver (import line + synthetic functions).
    content: String,
    /// Path of the real component `.js`.
    pub(crate) real_path: String,
    /// The per-file shim when the component is non-exported (the doc then imports the class
    /// from it), else `None`. `Some` also flags that a references query needs Query B — the
    /// doc's `this.member` is then a symbol distinct from the real member.
    pub(crate) shim: Option<ShimDoc>,
    /// Verbatim real component source — used to place real-file targets (the `this`
    /// definition, shim-hit identity mapping); *not* part of `content`.
    real_content: String,
    /// The spliced expressions, in ascending virtual order.
    exprs: Vec<SplicedExpr>,
    /// Preamble `let <name>` declarations, mapping a template-local's virtual identifier
    /// range back to its `t-set` / `t-as` declaration in the XML (for go-to-definition).
    local_decls: Vec<LocalDecl>,
    /// Line index of `content`, for the UTF-16 position conversions at the tsserver boundary.
    index: LineIndex,
    /// Line index of `real_content`, for encoding real-`.js` result positions.
    real_index: LineIndex,
    /// The component name this doc is built for
    class_name: String,
    /// The props doc of the real file, `(path, content)`, if it types its components' props
    /// (Owl 2, see [`owl_props`]).
    props_doc: Option<(String, String)>,
    /// The component tags of the doc, in order
    tags: Vec<TagSite>,
}

impl OwlVirtualDoc {
    /// Convert a tsserver `(line, character)` — always UTF-16 — to a byte offset in the
    /// virtual content.
    fn ts_pos_to_v_byte(&self, line: u32, character: u32) -> usize {
        position_to_offset_with_line_index(&self.index, &self.content, line, character, PositionEncoding::Utf16)
    }

    /// Convert a virtual byte offset to the `(line, character)` — UTF-16 — tsserver expects.
    fn v_byte_to_ts_pos(&self, byte: usize) -> (u32, u32) {
        let pos = offset_to_position_with_line_index(&self.index, &self.content, byte, PositionEncoding::Utf16);
        (pos.line, pos.character)
    }

    /// Convert a byte offset in the real `.js` to an LSP position in `encoding`.
    fn real_byte_to_position(&self, byte: usize, encoding: PositionEncoding) -> Position {
        offset_to_position_with_line_index(&self.real_index, &self.real_content, byte, encoding)
    }

    /// The spliced expression an XML byte cursor sits on, if any.
    fn expr_at_cursor(&self, xml_byte: usize) -> Option<&SplicedExpr> {
        self.exprs.iter().find(|e| e.contains_cursor(xml_byte))
    }

    /// The `(line, character)` — 0-based, UTF-16 — to query tsserver at for an XML byte cursor
    /// sitting on one of our expressions.
    pub(crate) fn cursor_ts_pos(&self, xml_byte: usize) -> Option<(u32, u32)> {
        let expr = self.expr_at_cursor(xml_byte)?;
        Some(self.v_byte_to_ts_pos(expr.v_byte_start + expr.to_compiled(xml_byte - expr.xml_byte_start)))
    }
    
    /// Move the edit of a completion item from the virtual doc onto the XML; `false` when it does not lie in one expression.
    fn edit_to_xml(&self, session: &SessionInfo, file_info: FileInfoKey, item: &mut CompletionItem) -> bool {
        let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit else { return false };
        let start = self.ts_pos_to_v_byte(edit.range.start.line, edit.range.start.character);
        let end = self.ts_pos_to_v_byte(edit.range.end.line, edit.range.end.character);
        let Some(expr) = self.exprs.iter().find(|e| e.v_byte_start <= start && end <= e.v_byte_end()) else { return false };
        let (Some(xml_start), Some(xml_end)) = (expr.to_xml(start - expr.v_byte_start, false), expr.to_xml(end - expr.v_byte_start, true)) else { return false };
        let range = (expr.xml_byte_start + xml_start)..(expr.xml_byte_start + xml_end);
        edit.range = session.file_mgr()[file_info].std_range_to_range(&range, session.sync_odoo.encoding);
        true
    }

    /// What the place of a rename edit of TypeScript in this document is in the XML of the template
    pub(crate) fn rename_site(&self, session: &SessionInfo, xml_fi: FileInfoKey, encoding: PositionEncoding, loc: &TsLocation) -> RenameSite {
        if loc.0 != self.virtual_path {
            return RenameSite::NotHere;
        }
        let v_start = self.ts_pos_to_v_byte(loc.1, loc.2);
        let v_end = self.ts_pos_to_v_byte(loc.3, loc.4);
        // outside every expression: the import line and the lines that the document adds, which follow the real files
        let Some(expr) = self.exprs.iter().find(|e| e.contains_v_byte(v_start)) else { return RenameSite::Inserted };
        if expr.is_key || expr.is_tag {
            return RenameSite::Unmappable;
        }
        let Some(rel_start) = expr.to_xml(v_start - expr.v_byte_start, false) else { return RenameSite::Inserted };
        let v_end = v_end.clamp(v_start, expr.v_byte_end());
        let Some(rel_end) = expr.to_xml(v_end - expr.v_byte_start, true) else { return RenameSite::Unmappable };
        let shorthand = expr.inserts.iter().any(|(at, len)| *at == rel_start && *len > "this.".len());
        let range = (expr.xml_byte_start + rel_start)..(expr.xml_byte_start + rel_end);
        RenameSite::Xml { location: Location { uri: FileMgr::pathname2uri(&session.file_mgr()[xml_fi].uri), range: session.file_mgr()[xml_fi].std_range_to_range(&range, encoding) }, shorthand }
    }

    /// Whether the cursor is on the name of a prop of a component tag
    pub(crate) fn is_key_at(&self, xml_byte: usize) -> bool {
        self.expr_at_cursor(xml_byte).is_some_and(|expr| expr.is_key)
    }

    /// Whether `other` is the very same document (same path and content)
    pub(crate) fn same_doc(&self, other: &OwlVirtualDoc) -> bool {
        self.virtual_path == other.virtual_path && self.content == other.content
    }

    /// Another file of templates of the same component holds the path of this document: a name of its own, so that both
    /// are in the program (`<stem>.<Class>.<n>.__ols_owl__.js`, next to the real file as the first one is)
    pub(crate) fn with_variant(&mut self, n: usize) {
        if let Some(stem) = self.virtual_path.strip_suffix(VIRTUAL_JS_SUFFIX) {
            self.virtual_path = format!("{stem}_v{n}{VIRTUAL_JS_SUFFIX}");
        }
    }

    /// Whether the cursor is on the name of a component tag.
    pub(crate) fn is_tag_at(&self, xml_byte: usize) -> bool {
        self.expr_at_cursor(xml_byte).is_some_and(|expr| expr.is_tag)
    }

    /// The `(line, character)` of the second place to complete at, when the cursor is on an empty expression of
    /// Owl 2 (see [`SplicedExpr::global_probe`]).
    fn global_probe_pos(&self, xml_byte: usize) -> Option<(u32, u32)> {
        let probe = self.expr_at_cursor(xml_byte)?.global_probe.as_ref()?;
        Some(self.v_byte_to_ts_pos(probe.v_byte))
    }

    /// Whether the cursor is on an empty expression.
    fn is_blank_at(&self, xml_byte: usize) -> bool {
        self.expr_at_cursor(xml_byte).is_some_and(|expr| expr.blank)
    }

    /// The names the second place of an empty Owl 2 expression may offer: the template locals in scope and the
    /// names Owl 2 leaves out of the component (`Math`, `console`...; no keyword): the rest of the globals is
    /// `undefined` in a template.
    fn is_global_of_owl2(&self, xml_byte: usize, item: &CompletionItem) -> bool {
        let Some(probe) = self.expr_at_cursor(xml_byte).and_then(|expr| expr.global_probe.as_ref()) else { return false };
        probe.locals.contains(&item.label)
            || (OWL2_NOT_IN_CONTEXT.contains(&item.label.as_str()) && item.kind != Some(CompletionItemKind::KEYWORD))
    }

    /// Drop the edit-bearing entries and the artifacts of the virtual doc from a list of TypeScript's, then the words
    /// of the doc: TypeScript adds them to every list while it does not check JS (its `JavascriptIdentifiers`
    /// sort text), names of other expressions, the `key` of an `ev.key` elsewhere. They go when the list has a real
    /// entry; a list of words only (the value before the dot is `any`) keeps them, as it does in a JS file.
    fn clean_completions(&self, items: &mut Vec<CompletionItem>) {
        items.retain(|item| item.text_edit.is_none() && !self.is_vdoc_artifact(item) && !item.label.starts_with("__Ols") && !is_statement_keyword(item));
        let is_word = |item: &CompletionItem| item.sort_text.as_deref() == Some(JS_WORD_SORT_TEXT);
        if items.iter().any(|item| !is_word(item)) {
            items.retain(|item| !is_word(item));
            return;
        }
        // the words of the header that the doc adds (the types of the tags, `FOREACH_HELPERS`) are not the template's: they go unless an expression uses them
        let Some(at) = self.content.find("\n/** @this {") else { return };
        let (header, rest) = self.content.split_at(at);
        let has_word = |text: &str, word: &str| text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).any(|w| w == word);
        let own = header.split_once('\n').map_or("", |(_, own)| own);
        items.retain(|item| !is_word(item) || !has_word(own, &item.label) || has_word(rest, &item.label));
    }

    /// Whether a completion item points to an artifact of the virtual doc - one that
    /// does not really exist in OWL's evaluation context
    fn is_vdoc_artifact(&self, item: &CompletionItem) -> bool {
        // artificial functions we build: function __ols_m0() {...}
        if item.label.starts_with(VDOC_NAME_PREFIX) {
            return true;
        }
        if matches!(item.kind, Some(CompletionItemKind::VARIABLE)) && (
            // The component name, which is imported to type `this`
            item.label == self.class_name
            // `arguments` shows up because we're evaluating the JS expression inside a function
            || item.label == "arguments"
        ) {
            return true;
        }
        false
    }

}

/// Filename suffix of an OWL virtual **doc** (`<stem>.<Class>.__ols_owl__.js`).
const VIRTUAL_JS_SUFFIX: &str = ".__ols_owl__.js";

/// Filename suffix of an OWL **shim** (`<stem>.__ols_shim__.js`).
const SHIM_JS_SUFFIX: &str = ".__ols_shim__.js";

/// Whether a path is an OWL virtual doc (the minimal splice).
pub(crate) fn is_owl_doc_path(path: &str) -> bool {
    path.ends_with(VIRTUAL_JS_SUFFIX)
}

/// Whether a path is an OWL shim (a real-file copy that re-exports non-exported components).
pub(crate) fn is_owl_shim_path(path: &str) -> bool {
    path.ends_with(SHIM_JS_SUFFIX)
}

/// Whether a path is any of our OWL virtual artefacts (doc, shim, props doc or one of the declaration documents of `js_declarations`). Such paths
/// are internal and must never surface to the client verbatim: remapped or dropped.
pub(crate) fn is_owl_artifact_path(path: &str) -> bool {
    is_owl_doc_path(path) || is_owl_shim_path(path) || owl_props::is_props_doc_path(path) || is_declaration_doc_path(path)
}

/// The real `.js` a shim was copied from (`<stem>.__ols_shim__.js` → `<stem>.js`).
pub(crate) fn shim_to_real(shim_path: &str) -> String {
    let stem = shim_path.strip_suffix(SHIM_JS_SUFFIX).unwrap_or(shim_path);
    format!("{stem}.js")
}

/// Semantic tokens for an XML OWL-template file: template-name tokens (in-house, works
/// without tsserver) merged with JS-expression tokens (delegated to tsserver via the
/// virtual docs). `None` when neither source produced a token.
pub fn semantic_tokens_xml(session: &mut SessionInfo, file_info: FileInfoKey) -> Option<SemanticTokens> {
    let encoding = session.sync_odoo.encoding;
    let mut raw_tokens: Vec<(Range, u32, u32)> = vec![];

    // 1. Template-name tokens. Independent of tsserver: we only need to parse the XML.
    let xml = session.file_mgr()[file_info].text_document().map(|td| td.contents());
    let mut buffer = String::new();
    if let Some(xml) = xml && let Some(tree) = xml_repair::parse(xml, &mut buffer)
    {
        let mut names = vec![];
        collect_template_names(tree.document.root_element(), &mut names);
        for (range, is_declaration) in names {
            // References are highlighted only when they resolve — exactly when Definition
            // would navigate from them; a broken reference stays grammar-coloured.
            let Some(name) = xml.get(range.clone()) else { continue };
            if !is_declaration && !template_reference_resolves(session, name) {
                continue;
            }
            let lsp_range = session.file_mgr()[file_info].std_range_to_range(&range, encoding);
            let modifiers = if is_declaration { TokMod::Declaration.bit() } else { 0 };
            raw_tokens.push((lsp_range, TokType::Type as u32, modifiers));
        }
    }

    // 2. OWL-template JS expression tokens, delegated to tsserver. Without a bridge we keep
    //    only the template-name tokens collected above.
    if session.sync_odoo.tsserver_bridge.is_some() {
        let docs = build_virtual_docs(session, file_info);
        // Stage every doc (an XML file may back several components), one project rebuild.
        for doc in &docs {
            let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { break };
            stage_doc_and_shim(bridge, doc);
        }
        commit_staged_roots(session);
        for doc in &docs {
            let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { break };
            let spans = bridge.get_semantic_tokens(&doc.virtual_path, &doc.content);
            remap_spans_to_xml(session, doc, spans, file_info, encoding, &mut raw_tokens);
        }
    }

    if raw_tokens.is_empty() {
        return None;
    }
    Some(SemanticTokensFeature::encode(raw_tokens))
}

/// Collect every template-name attribute value as `(xml_byte_range, is_declaration)` —
/// `is_declaration` is true for `t-name`, false for the `t-call` / `t-inherit` references.
fn collect_template_names(node: roxmltree::Node, out: &mut Vec<(std::ops::Range<usize>, bool)>) {
    if node.is_element() {
        for attr in node.attributes() {
            if !TEMPLATE_NAME_ATTRS.contains(&attr.name()) {
                continue;
            }
            // `range_value()` excludes the surrounding quotes, so it maps 1:1 onto the name.
            let r = attr.range_value();
            if r.start < r.end {
                out.push((r.start..r.end, attr.name() == "t-name"));
            }
        }
    }
    for child in node.children() {
        collect_template_names(child, out);
    }
}

/// Locate the XML cursor on a spliced expression: the containing virtual doc plus the
/// cursor's XML byte offset. Sends nothing to tsserver. `None` when there is no bridge or
/// the cursor is on no expression — the caller falls back.
pub(crate) fn locate_doc_at_cursor(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<(OwlVirtualDoc, usize)> {
    session.sync_odoo.tsserver_bridge.as_ref()?;
    let xml_byte = cursor_xml_byte(session, file_info, line, character);
    pick_doc(build_virtual_docs(session, file_info), xml_byte)
}

/// The byte of the cursor in the XML; a closing tag answers as the opening one does.
fn cursor_xml_byte(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> usize {
    let xml_byte = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
    session.file_mgr()[file_info].text_document().and_then(|td| closing_tag_to_opening(td.contents(), xml_byte)).unwrap_or(xml_byte)
}

/// The doc that has an expression at `xml_byte`.
fn pick_doc(mut docs: Vec<OwlVirtualDoc>, xml_byte: usize) -> Option<(OwlVirtualDoc, usize)> {
    let idx = docs.iter().position(|doc| doc.expr_at_cursor(xml_byte).is_some())?;
    Some((docs.swap_remove(idx), xml_byte))
}

/// Stage a doc and, if shim-backed, its shim (so the doc's `import` resolves), without
/// committing — callers commit once per batch. Staging is idempotent (deduped in the bridge).
/// The props doc of the component's file (Owl 2) goes with them, ahead of the doc.
pub(crate) fn stage_doc_and_shim(bridge: &mut TsServerBridge, doc: &OwlVirtualDoc) {
    owl_props::stage_props_doc(bridge, &doc.props_doc);
    if let Some(shim) = &doc.shim {
        bridge.stage_virtual_doc(&shim.path, &shim.content);
    }
    bridge.stage_virtual_doc(&doc.virtual_path, &doc.content);
}

/// Commit everything staged since the last commit — one `openExternalProject` rebuild.
pub(crate) fn commit_staged_roots(session: &mut SessionInfo) {
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.commit_staged_roots();
    }
}

/// Open a doc (and its shim, if any) for a single-shot cursor feature, in one project
/// rebuild. Returns `None` when there is no bridge.
fn open_doc_with_shim(session: &mut SessionInfo, doc: &OwlVirtualDoc) -> Option<()> {
    let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
    stage_doc_and_shim(bridge, doc);
    bridge.commit_staged_roots();
    Some(())
}

/// Shared prologue of the cursor-anchored features: locate the cursor and open the
/// containing doc (`skip_blank`: not on an empty expression), ready to query at the returned `(line, character)` (0-based, UTF-16).
fn open_doc_at_cursor(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
    skip_blank: bool,
) -> Option<(OwlVirtualDoc, u32, u32)> {
    let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, line, character)?;
    // An empty expression has nothing to answer for, but a completion
    if skip_blank && doc.is_blank_at(xml_byte) {
        return None;
    }
    let (v_line, v_char) = doc.cursor_ts_pos(xml_byte)?;

    open_doc_with_shim(session, &doc)?;
    Some((doc, v_line, v_char))
}

/// Hover for an OWL-template JS expression, delegated to tsserver's `quickinfo`.
/// `None` (caller falls back) when there is no tsserver, the cursor is not on an
/// expression, or tsserver has nothing to say.
pub fn hover_xml_owl(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<Hover> {
    let (doc, v_line, v_char) = open_doc_at_cursor(session, file_info, line, character, true)?;
    // the name of a prop that the class does not have has a hover of the literal that holds it: none
    let xml_byte = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
    if doc.expr_at_cursor(xml_byte).is_some_and(|expr| expr.is_key) {
        let known = session
            .sync_odoo
            .tsserver_bridge
            .as_mut()?
            .get_definition(&doc.virtual_path, v_line, v_char)
            .iter()
            .any(|hit| hit.0 != doc.virtual_path);
        if !known {
            let name = doc.expr_at_cursor(xml_byte).map(|expr| expr.compiled.clone())?;
            let start = doc.expr_at_cursor(xml_byte)?.xml_byte_start;
            let site = tag_of_key(&doc, start)?;
            let listed = index_props_of_tag(session, &doc, site)?.2.iter().any(|(listed, _)| *listed == name);
            return listed.then(|| Hover {
                contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: format!("```typescript\n(property) {name}: any\n```") }),
                range: None,
            });
        }
    }
    let text = session
        .sync_odoo
        .tsserver_bridge
        .as_mut()?
        .get_hover(&doc.virtual_path, v_line, v_char)?;

    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: text,
        }),
        range: None,
    })
}

/// Completion for an OWL-template JS expression, delegated to tsserver's `completions`.
/// The doc is built from the current (possibly mid-edit) XML, so tsserver sees the partial
/// expression. `None` when there is no tsserver, no expression at the cursor, or no items.
pub fn completion_xml_owl(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
    trigger_kind: CompletionTriggerKind,
) -> Option<CompletionList> {
    if let Some(names) = completion_tag_names(session, file_info, line, character, trigger_kind) {
        return names;
    }
    session.sync_odoo.tsserver_bridge.as_ref()?;
    // built once: the tags of the doc place the cursor in a tag, and the expressions in a value
    let docs = build_virtual_docs(session, file_info);
    if let Some(names) = completion_tag_props(session, file_info, &docs, line, character, trigger_kind) {
        return names;
    }
    let (doc, xml_byte) = pick_doc(docs, cursor_xml_byte(session, file_info, line, character))?;
    // The name of a tag being typed (`<Ch|`, which the repair of the file makes an element) completes nothing here: the
    // names of the components are those of the tags (package D)
    if doc.expr_at_cursor(xml_byte).is_some_and(|expr| expr.is_tag) {
        return None;
    }
    let (v_line, v_char) = doc.cursor_ts_pos(xml_byte)?;
    open_doc_with_shim(session, &doc)?;
    // what the template sees of the members that `patch()` adds: those of its module and its dependencies
    let xml_path = session.file_mgr()[file_info].uri.clone();
    let member_scope = crate::core::js_module_scope::importable_module_prefixes(session, &xml_path);
    // after `this.`, a name that only modules outside the scope add is not the component's
    let native = session.file_mgr()[file_info].text_document().and_then(|td| {
        let text = td.contents();
        let before = text.get(..xml_byte)?.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$');
        before.ends_with("this.").then_some(())
    }).and_then(|()| session.sync_odoo.js_patches.native_names(session, &doc.real_path, member_scope.as_deref()));
    let mut list = session
        .sync_odoo
        .tsserver_bridge
        .as_mut()?
        // No auto-imports: a template expression cannot carry an import, and the edit that
        // would write one addresses the virtual doc, so every such entry is unusable here.
        // The scope is for the added members only.
        .completion_list_for_content(&doc.virtual_path, v_line, v_char, trigger_kind, false, member_scope.as_deref(), native.as_ref());
    // Drop edit-bearing entries (their positions address the virtual `.js` the client never
    // saw). Resolve data survives: it points at the still-open virtual doc, and
    // `handle_completion_resolve` keeps only the signature/docs for such paths.
    // The values of a literal union (`mode="'|'"`) come with the edit of the word inside the string: it is in the expression, so it goes on
    let (mut literals, rest): (Vec<CompletionItem>, Vec<CompletionItem>) = std::mem::take(&mut list.items).into_iter().partition(|item| item.kind == Some(CompletionItemKind::CONSTANT) && item.text_edit.is_some());
    list.items = rest;
    literals.retain_mut(|item| doc.edit_to_xml(session, file_info, item));
    doc.clean_completions(&mut list.items);
    list.items.extend(literals);
    // An empty expression of Owl 2 names a member or a global: the second place gives the names of Owl 2's context
    // that are no members, the template locals and what it leaves alone
    if let Some((g_line, g_char)) = doc.global_probe_pos(xml_byte)
        && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut()
    {
        let mut globals = bridge.completion_list_for_content(&doc.virtual_path, g_line, g_char, trigger_kind, false, None, None).items;
        doc.clean_completions(&mut globals);
        for item in globals {
            if doc.is_global_of_owl2(xml_byte, &item) && !list.items.iter().any(|known| known.label == item.label && known.kind == item.kind) {
                list.items.push(item);
            }
        }
    }

    if list.items.is_empty() {
        return None;
    }
    Some(list)
}

/// The place in the opening tag that matches `offset` in the name of a closing tag (`</Chi|ld>`): the same character of the
/// name of the element it closes.
fn closing_tag_to_opening(xml: &str, offset: usize) -> Option<usize> {
    let before = xml.get(..offset)?;
    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '-' | ':');
    let start = before.trim_end_matches(is_name).len();
    if !before[..start].ends_with("</") {
        return None;
    }
    let name_end = start + xml[start..].find(|c: char| !is_name(c)).unwrap_or(xml.len() - start);
    let name = &xml[start..name_end];
    if name.is_empty() {
        return None;
    }
    let mut buffer = String::new();
    let tree = xml_repair::parse(xml, &mut buffer)?;
    let element = tree.document.descendants().find(|n| {
        let range = n.range();
        n.is_element() && range.end > name_end && range.end <= xml.len() && xml[name_end..range.end].trim() == ">" && xml[..name_end].ends_with(name) && n.tag_name().name() == name.rsplit(':').next().unwrap_or(name)
    })?;
    Some(element.range().start + 1 + (offset - start))
}

/// The file of a class, its text, and the name and range in the text of each prop the index knows.
type IndexProps = (String, String, Vec<(String, std::ops::Range<usize>)>);

/// The props of the class of a tag that only the index knows (see `ComponentDescriptor::prop_names`): the file of the class, its
/// text, and the name and range in it of each prop. The class is the one TypeScript gives as the type of the tag; the doc must be
/// open in the bridge.
fn index_props_of_tag(session: &mut SessionInfo, doc: &OwlVirtualDoc, site: &TagSite) -> Option<IndexProps> {
    let name = doc.exprs.iter().find(|expr| expr.is_tag && expr.xml_byte_start == site.name.start)?;
    let (line, character) = doc.v_byte_to_ts_pos(name.v_byte_start);
    let hits = session.sync_odoo.tsserver_bridge.as_mut()?.get_type_definition(&doc.virtual_path, line, character);
    for (file, sl, sc, el, ec) in hits {
        let file = if is_owl_shim_path(&file) { shim_to_real(&file) } else { file };
        if is_owl_artifact_path(&file) {
            continue;
        }
        let text = read_real_js(session, &file)?;
        let index = LineIndex::from_source_text(&text);
        let start = position_to_offset_with_line_index(&index, &text, sl, sc, PositionEncoding::Utf16);
        let end = position_to_offset_with_line_index(&index, &text, el, ec, PositionEncoding::Utf16);
        let names: Vec<(String, std::ops::Range<usize>)> = session
            .sync_odoo
            .component_mgr
            .components_in_file(&file)
            .filter(|descriptor| {
                let at = descriptor.class_name_byte as usize;
                start <= at && at <= end
            })
            .flat_map(|descriptor| descriptor.prop_names.iter().map(|(name, range)| (name.to_string(), usize::from(range.start())..usize::from(range.end()))))
            .collect();
        if !names.is_empty() {
            return Some((file, text, names));
        }
    }
    None
}

/// The tag of `doc` whose attribute name is `key_start`, in the XML.
fn tag_of_key(doc: &OwlVirtualDoc, key_start: usize) -> Option<&TagSite> {
    doc.tags.iter().find(|site| site.keys.iter().any(|(_, range)| range.start == key_start))
}

/// Props that no tag is given: the members of every object, and what TypeScript lists next to the props
const NOT_PROPS: [&str; 10] = ["slots", "*", "constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString", "toString", "valueOf", "__proto__"];

/// The names of the props at the cursor of a component tag, where a name can be typed: the members of the props of the class,
/// asked of TypeScript at the member access of the function of the tag, minus the props written on the tag already. Required
/// props first. The outer `Option`: `None` when the cursor is not at the name of an attribute of a component tag.
fn completion_tag_props(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    docs: &[OwlVirtualDoc],
    line: u32,
    character: u32,
    trigger_kind: CompletionTriggerKind,
) -> Option<Option<CompletionList>> {
    session.sync_odoo.tsserver_bridge.as_ref()?;
    let encoding = session.sync_odoo.encoding;
    let xml = session.file_mgr()[file_info].text_document()?.contents().to_string();
    let offset = session.file_mgr()[file_info].position_to_offset(line, character, encoding);
    // the last tag that starts before the cursor and has the cursor in its opening tag
    let (doc_at, site_at) = docs
        .iter()
        .enumerate()
        .flat_map(|(doc_at, doc)| (0..doc.tags.len()).map(move |site_at| (doc_at, site_at)))
        .filter(|(doc_at, site_at)| docs[*doc_at].tags[*site_at].start < offset)
        .max_by_key(|(doc_at, site_at)| docs[*doc_at].tags[*site_at].start)?;
    let site = &docs[doc_at].tags[site_at];
    let word = match owl_tag::tag_zone(&xml, site.start, offset)? {
        TagZone::Blank => offset..offset,
        TagZone::AttrName(name) => name,
        TagZone::Name(_) | TagZone::Value => return None,
    };
    // at the start of a name the new name goes in before it, and the name of a directive is not ours to replace
    let insert = !word.is_empty() && offset == word.start;
    if !insert && xml[word.clone()].starts_with("t-") {
        return Some(None);
    }
    let scan = owl_tag::scan_tag(&xml, site.start)?;
    let key_of = |name: &std::ops::Range<usize>| xml[name.clone()].split('.').next().unwrap_or_default().to_string();
    // after `name.`: the suffixes, which are no business of TypeScript
    let word_text = &xml[word.clone()];
    if let Some(dot) = word_text.find('.') && word.start + dot < offset {
        let from = word.start + dot + 1;
        let owl2 = uses_owl2(session);
        let mut suffixes = vec!["bind", "alike", "translate"];
        if !owl2 {
            suffixes.push("signal");
        }
        let range = session.file_mgr()[file_info].std_range_to_range(&(from..word.end.max(offset)), encoding);
        let items = suffixes
            .into_iter()
            .map(|suffix| CompletionItem {
                label: suffix.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text: suffix.to_string() })),
                ..Default::default()
            })
            .collect();
        return Some(Some(CompletionList { is_incomplete: false, items }));
    }
    let used: crate::utils::HashSet<String> = scan
        .attrs
        .iter()
        .filter(|attr| (insert || !(attr.name.start <= offset && offset <= attr.name.end)) && !xml[attr.name.clone()].starts_with("t-"))
        .map(|attr| key_of(&attr.name))
        .collect();
    let (v_line, v_char) = docs[doc_at].v_byte_to_ts_pos(site.probe_v_byte);
    open_doc_with_shim(session, &docs[doc_at])?;
    let list = session.sync_odoo.tsserver_bridge.as_mut()?.completion_list_for_content(&docs[doc_at].virtual_path, v_line, v_char, trigger_kind, false, None, None);
    // the edit replaces the part of the name that is typed (up to a suffix, `.bind`), not what follows; a name that sticks to a
    // neighbour gets a space
    let range_end = if insert || word.is_empty() { offset } else { xml[word.clone()].find('.').map_or(word.end, |dot| word.start + dot).min(xml.len()).max(offset) };
    let range = session.file_mgr()[file_info].std_range_to_range(&(word.start..range_end), encoding);
    let lead = !insert && word.is_empty() && xml[..offset].chars().next_back().is_some_and(|c| !c.is_whitespace());
    let trail = (insert || word.is_empty()) && xml[offset..].chars().next().is_some_and(|c| !c.is_whitespace() && c != '/' && c != '>');
    let fitted = |name: &str| format!("{}{name}{}", if lead { " " } else { "" }, if trail { " " } else { "" });
    let index_names = index_props_of_tag(session, &docs[doc_at], &docs[doc_at].tags[site_at]).map(|(_, _, names)| names).unwrap_or_default();
    let mut items: Vec<CompletionItem> = list
        .items
        .into_iter()
        .filter(|item| {
            item.sort_text.as_deref() != Some(JS_WORD_SORT_TEXT)
                && !item.label.starts_with(VDOC_NAME_PREFIX)
                && !NOT_PROPS.contains(&item.label.as_str())
                && !used.contains(&item.label)
        })
        .map(|item| CompletionItem {
            text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text: fitted(&item.label) })),
            // TypeScript hands an optional member an insert text; the required ones come first
            sort_text: Some(if item.insert_text.is_some() { "12" } else { "11" }.to_string() + &item.label),
            insert_text: None,
            filter_text: None,
            additional_text_edits: None,
            command: None,
            ..item
        })
        .collect();
    for (name, _) in index_names {
        if !used.contains(&name) && !items.iter().any(|item| item.label == name) {
            items.push(CompletionItem {
                label: name.clone(),
                kind: Some(CompletionItemKind::PROPERTY),
                sort_text: Some(format!("12{name}")),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text: fitted(&name) })),
                ..Default::default()
            });
        }
    }
    Some((!items.is_empty()).then_some(CompletionList { is_incomplete: false, items }))
}

/// The name being typed after the `<` that is right before `offset` (`<Ch|`, `<|`): where it starts. `</` and a
/// declaration or an instruction are no tag.
fn tag_name_start(xml: &str, offset: usize) -> Option<usize> {
    let before = xml.get(..offset)?;
    let name_len = before.len() - before.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '-' | ':')).len();
    let start = offset - name_len;
    (start > 0 && xml.as_bytes()[start - 1] == b'<').then_some(start)
}

/// Whether `pos` is inside a quoted value of an attribute (comments and CDATA are skipped).
fn in_attribute_value(xml: &str, pos: usize) -> bool {
    let bytes = xml.as_bytes();
    let (mut i, mut in_tag, mut quote) = (0, false, None);
    while i < pos.min(bytes.len()) {
        let rest = &bytes[i..];
        if quote.is_none() && !in_tag && (rest.starts_with(b"<!--") || rest.starts_with(b"<![CDATA[")) {
            let end: &[u8] = if rest.starts_with(b"<!--") { b"-->" } else { b"]]>" };
            i += rest.windows(end.len()).position(|window| window == end).map_or(rest.len(), |at| at + end.len());
            continue;
        }
        match (quote, bytes[i]) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if in_tag => quote = Some(bytes[i]),
            (None, b'>') if in_tag => in_tag = false,
            (None, b'<') if !in_tag => in_tag = true,
            _ => {}
        }
        i += 1;
    }
    quote.is_some()
}

/// The template the position `offset` is in (also in a tag that is not finished), by its element in the tree of the file.
fn template_at(xml: &str, offset: usize) -> Option<String> {
    let mut buffer = String::new();
    let tree = xml_repair::parse(xml, &mut buffer)?;
    let node = tree.document.descendants().rfind(|n| n.is_element() && n.range().start <= offset && offset <= n.range().end.min(xml.len()))?;
    node.ancestors().find_map(template_name_of).map(str::to_string)
}

/// `<Ch|` and `<|`: the names of the components of the class of the template, which are the keys of `Class.components`, asked
/// of TypeScript at a string in a probe document (own, inherited, spread and assigned entries are all read by it). `None`: not
/// a tag name, or no component to ask.
fn completion_tag_names(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
    trigger_kind: CompletionTriggerKind,
) -> Option<Option<CompletionList>> {
    session.sync_odoo.tsserver_bridge.as_ref()?;
    let encoding = session.sync_odoo.encoding;
    let xml = session.file_mgr()[file_info].text_document()?.contents().to_string();
    let offset = session.file_mgr()[file_info].position_to_offset(line, character, encoding);
    let start = tag_name_start(&xml, offset)?;
    if in_attribute_value(&xml, start - 1) {
        return Some(None);
    }
    let Some(template) = template_at(&xml, offset) else { return Some(None) };
    let Some(ComponentImport { file_path, class_name, real, import_line, shim, .. }) = component_import(session, &template) else { return Some(None) };
    let head = format!("{import_line}\nvoid {class_name}.components[\"");
    let content = format!("{head}\"];\n");
    let index = LineIndex::from_source_text(&content);
    let doc = OwlVirtualDoc {
        virtual_path: virtual_js_path(&file_path, &format!("{class_name}.__tags")),
        real_index: LineIndex::from_source_text(&real),
        real_path: file_path,
        shim,
        real_content: real,
        exprs: vec![],
        local_decls: vec![],
        class_name,
        props_doc: None,
        tags: vec![],
        content,
        index,
    };
    let (v_line, v_char) = doc.v_byte_to_ts_pos(head.len());
    open_doc_with_shim(session, &doc)?;
    let list = session.sync_odoo.tsserver_bridge.as_mut()?.completion_list_for_content(&doc.virtual_path, v_line, v_char, trigger_kind, false, None, None);
    // inside a name, the rest of it goes
    let end = offset + xml[offset..].find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '-' | ':'))).unwrap_or(xml.len() - offset);
    let range = session.file_mgr()[file_info].std_range_to_range(&(start..end), encoding);
    let mut seen = crate::utils::HashSet::default();
    let items: Vec<CompletionItem> = list
        .items
        .into_iter()
        .filter(|item| !item.label.starts_with(VDOC_NAME_PREFIX) && seen.insert(item.label.clone()))
        .map(|item| CompletionItem {
            label: item.label.clone(),
            kind: Some(CompletionItemKind::CLASS),
            sort_text: item.sort_text,
            text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text: item.label })),
            ..Default::default()
        })
        .collect();
    let mut items = items;
    // the names that do not contain what is typed are not offered (the client would hide them as well)
    let typed_lower = xml[start..offset].to_lowercase();
    items.retain(|item| item.label.to_lowercase().contains(&typed_lower));
    // the components of the closure that the class does not list: accepting one adds it to the class (step 10)
    let known: Vec<String> = items.iter().map(|item| item.label.clone()).collect();
    let typed = xml[start..offset].to_string();
    let added = crate::features::js_add_component::items(session, &template, &known, &typed, range);
    let incomplete = added.len() >= crate::features::js_add_component::max_items();
    items.extend(added);
    Some((!items.is_empty()).then_some(CompletionList { is_incomplete: incomplete, items }))
}

/// Go-to-definition for an OWL-template JS expression, delegated to tsserver and triaged by
/// [`map_virtual_ref`]. `None` when there is no tsserver, no expression at the cursor, or no
/// target.
pub fn definition_xml_owl(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<GotoDefinitionResponse> {
    let encoding = session.sync_odoo.encoding;
    let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, line, character)?;

    // Two cursors want the *type* of the expression, which in both cases is the component
    // class: a bare `this` (the `@this` tag types it but declares nothing, so `definition`
    // has no answer at all) and a component tag (whose `definition` is the synthetic
    // `const Tag` local the splice declares, not the class it holds).
    let expr = doc.expr_at_cursor(xml_byte)?;
    let wants_type = expr.is_tag || this_token_at(&expr.compiled, expr.to_compiled(xml_byte - expr.xml_byte_start));

    let (v_line, v_char) = doc.cursor_ts_pos(xml_byte)?;
    open_doc_with_shim(session, &doc)?;
    let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
    let raw = if wants_type {
        bridge.get_type_definition(&doc.virtual_path, v_line, v_char)
    } else {
        bridge.get_definition(&doc.virtual_path, v_line, v_char)
    };

    let is_key = expr.is_key;
    let mut locations: Vec<Location> = raw
        .iter()
        .filter_map(|hit| {
            match map_virtual_ref(session, &doc, file_info, encoding, hit)? {
                // the key of a prop that the class does not have is defined by the literal that holds it
                MappedRef::Xml(_) if is_key => None,
                MappedRef::Xml(loc) | MappedRef::RealJs(loc) => Some(loc),
            }
        })
        .collect();
    // the member of a patch is told by the copy and by the members document: one place
    let mut seen: Vec<Location> = vec![];
    locations.retain(|location| {
        let new = !seen.contains(location);
        seen.push(location.clone());
        new
    });

    if locations.is_empty() && is_key {
        let start = doc.expr_at_cursor(xml_byte)?.xml_byte_start;
        let name = doc.expr_at_cursor(xml_byte)?.compiled.clone();
        let site = tag_of_key(&doc, start)?;
        let (file, text, names) = index_props_of_tag(session, &doc, site)?;
        let locations: Vec<Location> = names
            .into_iter()
            .filter(|(listed, _)| *listed == name)
            .map(|(_, range)| Location { uri: FileMgr::pathname2uri(&file), range: byte_range_to_lsp_range(&text, range, encoding) })
            .collect();
        return (!locations.is_empty()).then_some(GotoDefinitionResponse::Array(locations));
    }
    if locations.is_empty() {
        return None;
    }
    Some(GotoDefinitionResponse::Array(locations))
}

/// A tsserver result mapped to where it really lives: the host XML (spliced expression or
/// template-local declaration) or real component code (cross-module target, shim hit).
pub(crate) enum MappedRef {
    Xml(Location),
    RealJs(Location),
}

/// The one triage shared by definition and references: map a tsserver result from a query
/// against `doc` to its real location, or `None` if it is virtual-only noise. This doc's
/// shim identity-maps to the real file; other real files pass through; other virtual
/// artefacts are dropped (leak guard); a spliced expression maps onto the XML; a preamble
/// `let` maps to its `t-set` / `t-as` declaration; anything else in the doc is dropped.
pub(crate) fn map_virtual_ref(
    session: &SessionInfo,
    doc: &OwlVirtualDoc,
    xml_fi: FileInfoKey,
    encoding: PositionEncoding,
    loc: &TsLocation,
) -> Option<MappedRef> {
    let (file, sl, sc, el, ec) = (loc.0.as_str(), loc.1, loc.2, loc.3, loc.4);
    if file != doc.virtual_path {
        // Shim = real file verbatim + `export` suffix: a byte in the prefix maps to the
        // real file by identity; a hit in the suffix is a re-export, dropped.
        if let Some(shim) = &doc.shim && file == shim.path {
            let start = position_to_offset_with_line_index(&doc.real_index, &doc.real_content, sl, sc, PositionEncoding::Utf16);
            if start >= doc.real_content.len() {
                return None;
            }
            let end = position_to_offset_with_line_index(&doc.real_index, &doc.real_content, el, ec, PositionEncoding::Utf16);
            let range = Range {
                start: doc.real_byte_to_position(start, encoding),
                end: doc.real_byte_to_position(end.min(doc.real_content.len()), encoding),
            };
            return Some(MappedRef::RealJs(Location { uri: FileMgr::pathname2uri(&doc.real_path), range }));
        }
        if let Some(mapped) = crate::core::js_patches::real_location(session, loc) {
            return mapped.map(|real| MappedRef::RealJs(ts_to_lsp_location(&real)));
        }
        if is_owl_artifact_path(file) {
            return None;
        }
        return Some(MappedRef::RealJs(ts_to_lsp_location(loc)));
    }
    let v_start = doc.ts_pos_to_v_byte(sl, sc);
    let v_end = doc.ts_pos_to_v_byte(el, ec);
    if let Some(expr) = doc.exprs.iter().find(|e| e.contains_v_byte(v_start)) {
        // Inside a template expression ⇒ map back onto the XML (byte-aligned with `compiled`, but
        // for the inserted `this.`, which maps nowhere).
        let xml_start = expr.xml_byte_start + expr.to_xml(v_start - expr.v_byte_start, false)?;
        let v_end = v_end.clamp(v_start, expr.v_byte_end());
        let xml_end = expr.xml_byte_start + expr.to_xml(v_end - expr.v_byte_start, true)?;
        let range = session.file_mgr()[xml_fi].std_range_to_range(&(xml_start..xml_end), encoding);
        return Some(MappedRef::Xml(Location {
            uri: FileMgr::pathname2uri(&session.file_mgr()[xml_fi].uri),
            range,
        }));
    }
    if let Some(decl) = doc
        .local_decls
        .iter()
        .find(|d| d.v_byte_start <= v_start && v_start < d.v_byte_end)
    {
        // A preamble `let <name>` ⇒ a template-local; report its `t-set` / `t-as` in the XML.
        let xml_range = decl.xml_byte_start..decl.xml_byte_start + decl.xml_name_len;
        let range = session.file_mgr()[xml_fi].std_range_to_range(&xml_range, encoding);
        return Some(MappedRef::Xml(Location {
            uri: FileMgr::pathname2uri(&session.file_mgr()[xml_fi].uri),
            range,
        }));
    }
    None
}

/// Build one minimal virtual document per **component** whose template lives in this XML
/// file: expressions collected and grouped by declaring class, then import line + one
/// function each. No tsserver interaction — the result is fully owned. A non-exported
/// component's doc imports its class from a per-file shim instead.
pub(crate) fn build_virtual_docs(session: &mut SessionInfo, file_info: FileInfoKey) -> Vec<OwlVirtualDoc> {
    // 1. XML content.
    let xml = {
        match session.file_mgr()[file_info].text_document() {
            Some(td) => td.contents().to_string(),
            None => return vec![],
        }
    };

    // 2. Collect every directive expression, tagged with its enclosing template.
    // A file that does not parse is read after the repair of `xml_repair`; what is typed in an unfinished value too
    let mut buffer = String::new();
    let Some(tree) = xml_repair::parse(&xml, &mut buffer) else {
        return vec![];
    };
    let mut collected = vec![];
    collect_exprs_in(tree.document.root_element(), &xml, &tree.open_values, None, &[], !uses_owl2(session), &mut collected);
    if collected.is_empty() {
        return vec![];
    }

    // 3. Group expressions by template name
    // BTreeMap for stable iteration order - reproducible output
    let mut by_template: BTreeMap<String, Vec<CollectedExpr>> = BTreeMap::default();
    for expr in collected {
        by_template.entry(expr.template_name.clone()).or_default().push(expr);
    }
 
    // 4. Per template: resolve its component (the one that declares it, else the one that calls it), then one doc per component
    // that holds the expressions of all its templates in this file, form the import line, and splice the functions.
    let owl2 = uses_owl2(session);
    let xml_path = session.file_mgr()[file_info].uri.clone();
    let mut groups: BTreeMap<(String, String), ComponentGroup> = BTreeMap::default();
    // read once, when a template needs it
    let mut callers: Option<owl_callers::CallerIndex> = None;
    for (template_name, mut exprs) in by_template {
        let import = match component_import(session, &template_name) {
            Some(import) => import,
            None => {
                // a template that nobody names is typed by the component that calls it
                let index = callers.get_or_insert_with(|| owl_callers::CallerIndex::new(session));
                let owl_callers::CalledBy::Found { component, locals } = owl_callers::called_by_in(session, index, &template_name, &xml_path, owl2) else { continue };
                let Some(descriptor) = session.sync_odoo.component_mgr.descriptor(component) else { continue };
                let (file_path, class_name, export_kind, own) = (descriptor.file_path.clone(), descriptor.class_name.clone(), descriptor.export_kind, descriptor.template.as_ref().map(|template| template.t_name.clone()));
                let Some(import) = import_of(session, file_path, class_name, export_kind, own) else { continue };
                for expr in exprs.iter_mut() {
                    expr.locals.splice(0..0, locals.iter().cloned());
                }
                import
            }
        };
        let group = groups.entry((import.file_path.clone(), import.class_name.clone())).or_insert_with(|| (import, vec![], vec![]));
        group.1.push(template_name);
        group.2.extend(exprs);
    }
    let mut docs = vec![];
    for (_, (import, templates, exprs)) in groups {
        let ComponentImport { file_path, class_name, real, import_line, shim, own_template } = import;
        let (content, exprs, local_decls, tags) = build_virtual_with_tags(&import_line, &class_name, exprs, owl2);
        if exprs.is_empty() {
            continue;
        }
        let index = LineIndex::from_source_text(&content);
        let real_index = LineIndex::from_source_text(&real);
        let props_doc = if owl2 { owl_props::props_doc_for_component(session, &file_path, &real) } else { None };
        // the doc of a component that this file does not declare must not take the place of the doc of the file that does
        let salt = (!own_template.as_ref().is_some_and(|own| templates.contains(own))).then(|| path_hash(&xml_path));
        docs.push(OwlVirtualDoc {
            virtual_path: virtual_js_path_salted(&file_path, &class_name, salt.as_deref()),
            content,
            real_path: file_path,
            shim,
            real_content: real,
            exprs,
            local_decls,
            index,
            real_index,
            class_name,
            props_doc,
            tags,
        });
    }
    docs
}

/// A component, the templates of one XML file it renders, and their expressions.
type ComponentGroup = (ComponentImport, Vec<String>, Vec<CollectedExpr>);

/// What a virtual doc of the component of a template starts with: its file, class, the real text and the `import` line (through
/// the shim when the class is not exported).
struct ComponentImport {
    file_path: String,
    class_name: String,
    real: String,
    import_line: String,
    shim: Option<ShimDoc>,
    /// The name of the template the class declares
    own_template: Option<String>,
}

fn component_import(session: &mut SessionInfo, template_name: &str) -> Option<ComponentImport> {
    let component = session.sync_odoo.component_mgr.component_for_template(session, template_name)?;
    let (file_path, class_name, export_kind, own_template) = (component.file_path.clone(), component.class_name.clone(), component.export_kind, component.template.as_ref().map(|template| template.t_name.clone()));
    import_of(session, file_path, class_name, export_kind, own_template)
}

fn import_of(session: &mut SessionInfo, file_path: String, class_name: String, export_kind: JsExportKind, own_template: Option<String>) -> Option<ComponentImport> {
    let real = read_real_js(session, &file_path)?;
    let (import_line, shim) = match export_kind {
        JsExportKind::Named => (format!("import {{ {class_name} }} from \"{}\";", module_specifier(&file_path)), None),
        JsExportKind::Default => (format!("import {class_name} from \"{}\";", module_specifier(&file_path)), None),
        // Non-exported: import the class through a per-file shim that re-exports it.
        JsExportKind::None => {
            let shim = build_shim_for_file(session, &real, &file_path)?;
            (format!("import {{ {class_name} }} from \"{}\";", shim_module_specifier(&file_path)), Some(shim))
        }
    };
    Some(ComponentImport { file_path, class_name, real, import_line, shim, own_template })
}

/// Whether the session's Odoo runs Owl 2 (Odoo 17–19), whose templates name the component's
/// members bare (`state.count`), as the version `web/static/lib/owl/owl.js` declares. Owl 3
/// (Odoo 20: `this.state.count`), or no `web` module: `false`. The `web` module is the loaded one,
/// else the one of `odoo_path` (a module that does not depend on `web` still runs its Owl).
pub(crate) fn uses_owl2(session: &SessionInfo) -> bool {
    let web = match session.sync_odoo.modules.get("web").and_then(|web| web.upgrade(session.st())) {
        Some(web) => PathBuf::from(&session.st()[web].path),
        None => match session.sync_odoo.config.odoo_path() {
            Some(odoo_path) => PathBuf::from(odoo_path).join("addons").join("web"),
            None => return false,
        },
    };
    crate::core::js_utils::owl_major_version_of_web(&web) == Some(2)
}

/// Build the shim for `file_path` (`real` verbatim + `export { A, B };` naming every
/// non-exported component), or `None` if the file has none. The leading `\n` guards a file
/// ending in a `//` comment. The file may not parse: an unterminated `/*` or template literal swallows the `export`, so
/// the class is not found (an accepted gap, see `docs/owl-virtual-docs.md`, section 8).
fn build_shim_for_file(session: &SessionInfo, real: &str, file_path: &str) -> Option<ShimDoc> {
    let mut names: Vec<String> = session
        .sync_odoo
        .component_mgr
        .components_in_file(file_path)
        .filter(|d| d.export_kind == JsExportKind::None)
        .map(|d| d.class_name.clone())
        .collect();
    if names.is_empty() {
        return None;
    }
    names.sort();
    names.dedup();
    Some(ShimDoc {
        path: shim_js_path(file_path),
        content: format!("{real}\nexport {{ {} }};\n", names.join(", ")),
    })
}

/// Recursively collect directive expressions, tracking the nearest enclosing `t-name` and
/// the template-locals in scope. Scope rules mirror OWL's: a `t-foreach`/`t-as` var covers
/// the element's other expr attrs and descendants (not the collection expr itself); a
/// `t-set` var covers the *following* siblings and their descendants.
#[cfg(test)]
fn collect_exprs<'a>(
    node: roxmltree::Node<'a, 'a>,
    xml: &str,
    open: &[OpenValue],
    parent_template: Option<&'a str>,
    scope: &[TemplateLocal],
    out: &mut Vec<CollectedExpr>,
) {
    collect_exprs_in(node, xml, open, parent_template, scope, false, out);
}

/// [`collect_exprs`]; `call_attrs`: the attributes of a `<t t-call>` are expressions (Owl 3: they are the variables of the called template).
fn collect_exprs_in<'a>(
    node: roxmltree::Node<'a, 'a>,
    xml: &str,
    open: &[OpenValue],
    parent_template: Option<&'a str>,
    scope: &[TemplateLocal],
    call_attrs: bool,
    out: &mut Vec<CollectedExpr>,
) {
    if !node.is_element() {
        return;
    }
    let current_template = template_name_of(node).or(parent_template);

    // Loop var introduced by this element (in scope for its non-`t-foreach` attrs + children).
    let mut inner_scope = scope.to_vec();
    if let Some(local) = extract_foreach_local(node, xml) {
        inner_scope.push(local);
    }

    if let Some(template_name) = current_template {
        let is_component = tag_is_component(node);

        // A static component tag becomes its own expression (empty locals: it resolves in
        // module scope, never shadowed by a template-local).
        if let Some((offset, len)) = component_tag_name_range(node) {
            out.push(CollectedExpr {
                template_name: template_name.to_string(),
                text: xml[offset..offset + len].to_string(),
                xml_byte_start: offset,
                locals: vec![],
                is_component_tag: true,
                is_ref: false,
                event: None,
                tag: None,
            });
        }

        // The attributes of the element, and the values being typed in it (unfinished, so not in the tree of a file that
        // does not parse): they are expressions like any other.
        let mut attrs: Vec<(&str, usize, std::ops::Range<usize>)> = node.attributes().map(|attr| (attr.name(), attr.range().start, attr.range_value())).collect();
        attrs.extend(open.iter().filter(|value| value.element == node.range().start).map(|value| (value.name.as_str(), value.name_range.start, value.value.clone())));
        attrs.sort_by_key(|(_, _, range)| range.start);
        // The props of a component tag are the keys of one object literal (see `owl_tag`): the values that can stand in it go there
        let mut tag = (is_component && (component_tag_name_range(node).is_some() || node.has_attribute("t-component"))).then(|| CollectedTag {
            start: node.range().start,
            name: component_tag_name_range(node).map(|(offset, len)| offset..offset + len),
            name_text: component_tag_name_range(node).and_then(|(offset, len)| xml.get(offset..offset + len)).map(str::to_string),
            dynamic: None,
            t_props: None,
            attrs: vec![],
            has_content: node.children().any(|child| child.is_element() || child.text().is_some_and(|text| !text.trim().is_empty())),
        });
        for (name, name_start, range) in attrs {
            // the text is the one of the file, never the repaired one
            if xml.get(range.clone()).is_none() {
                continue;
            }

            // An interpolation attribute yields one expression per `{{…}}` / `#{…}` chunk,
            // each seeing this element's scope.
            if is_owl_interpolation_attr(name) {
                if range.end <= range.start {
                    continue;
                }
                let value = &xml[range.start..range.end];
                // an empty `{{ }}` and one that is being typed are expressions too: they complete
                for (inner_start, inner_end) in interp_chunk_ranges_open(value) {
                    let text = xml[range.start + inner_start..range.start + inner_end].to_string();
                    out.push(CollectedExpr {
                        template_name: template_name.to_string(),
                        text,
                        xml_byte_start: range.start + inner_start,
                        locals: inner_scope.clone(),
                        is_component_tag: false,
                        is_ref: false,
                        event: None,
                        tag: None,
                    });
                }
                continue;
            }

            if let Some(tag) = tag.as_mut() {
                let text = &xml[range.start..range.end];
                let fits = owl_tag::fits_in_literal(text);
                if name == "t-props" && fits {
                    tag.t_props = Some((range.start, text.to_string()));
                    continue;
                }
                if name == "t-component" && fits {
                    tag.dynamic = Some((range.start, text.to_string()));
                    continue;
                }
                if !name.starts_with("t-") && xml.get(name_start..name_start + name.len()) == Some(name) {
                    let key = name.split('.').next().unwrap_or(name).to_string();
                    let mut attr = CollectedAttr { key, name_start, name_len: name.len(), value: None, text: false };
                    if name.ends_with(".translate") {
                        attr.text = true;
                    } else if fits && !name.ends_with(".signal") {
                        attr.value = Some((range.start, text.to_string()));
                        tag.attrs.push(attr);
                        continue;
                    }
                    tag.attrs.push(attr);
                }
            }

            if !(is_owl_expression_attr(name) || (is_component && is_prop_expr_attr(name)) || (call_attrs && node.has_attribute("t-call") && is_prop_expr_attr(name))) {
                continue;
            }
            let text = xml[range.start..range.end].to_string();
            // A blank value is an expression still to be typed: it completes (see `build_virtual`). A
            // `t-ref` is a name, not an expression.
            if text.trim().is_empty() && name == "t-ref" {
                continue;
            }
            let event = if is_component { None } else { handler_event(name, &text) };
            // Only the `t-foreach` collection is evaluated in the outer scope.
            let expr_scope = if name == "t-foreach" { scope } else { &inner_scope };
            out.push(CollectedExpr {
                template_name: template_name.to_string(),
                text,
                xml_byte_start: range.start,
                locals: expr_scope.to_vec(),
                is_component_tag: false,
                is_ref: name == "t-ref",
                event,
                tag: None,
            });
        }
        // a `t-component` that is not an expression of its own has no class to type the props with
        if let Some(tag) = tag && (tag.name.is_some() || tag.dynamic.is_some()) {
            out.push(CollectedExpr {
                template_name: template_name.to_string(),
                text: String::new(),
                xml_byte_start: tag.start,
                locals: inner_scope.clone(),
                is_component_tag: false,
                is_ref: false,
                event: None,
                tag: Some(Box::new(tag)),
            });
        }
    }

    // Children see `inner_scope` and the slot's scope variable (`t-slot-scope`), extended by each
    // preceding sibling's `t-set` var.
    let mut sibling_scope = inner_scope;
    if let Some(local) = extract_slot_scope_local(node) {
        sibling_scope.push(local);
    }
    for child in node.children() {
        collect_exprs_in(child, xml, open, current_template, &sibling_scope, call_attrs, out);
        if child.is_element() && let Some(local) = extract_tset_local(child, xml)
        {
            sibling_scope.push(local);
        }
    }
}

/// The expressions and the component tags of an XML text, for the checks of the templates (package G)
pub(crate) fn collect_for_checks(session: &SessionInfo, xml: &str, tree: &xml_repair::XmlTree<'_>) -> Vec<CollectedExpr> {
    let mut collected = vec![];
    collect_exprs_in(tree.document.root_element(), xml, &tree.open_values, None, &[], !uses_owl2(session), &mut collected);
    collected
}

/// The names that an expression reads of the component, with the range of each in the XML: `this.name` of an Owl 3 template,
/// the bare names of an Owl 2 one that are no local of the template (`t-set`, `t-foreach`, `t-slot-scope`)
pub(crate) fn member_uses(text: &str, start: usize, locals: &[TemplateLocal], owl2: bool) -> Vec<(String, std::ops::Range<usize>)> {
    let mut found = vec![];
    if owl2 {
        let names = bound_names(locals);
        let (_, inserts) = compile_owl2_expr(text, |name| names.contains(name));
        for (at, _) in inserts {
            let word: String = text[at..].chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$')).collect();
            if !word.is_empty() {
                found.push((word.clone(), start + at..start + at + word.len()));
            }
        }
    } else {
        for (at, len) in crate::features::owl_expr::this_members(text) {
            found.push((text[at..at + len].to_string(), start + at..start + at + len));
        }
    }
    found
}

/// The event of an inline handler: `click` for `t-on-click.prevent="ev => ..."`. Only an arrow function
/// is a handler with an `ev` to type; the modifiers (`.prevent`, `.stop`...) are no part of the event.
fn handler_event(attr_name: &str, value: &str) -> Option<String> {
    let event = attr_name.strip_prefix("t-on-")?.split('.').next()?;
    if event.is_empty() || !event.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':')) {
        return None;
    }
    is_arrow_function(value).then(|| event.to_string())
}

/// Whether `text` starts as an arrow function: `ev => ...`, `(ev) => ...`, `async (a, { b }) => ...`.
fn is_arrow_function(text: &str) -> bool {
    let text = text.trim_start();
    let text = match text.strip_prefix("async") {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim_start(),
        _ => text,
    };
    let rest = if text.starts_with('(') {
        let mut depth = 0usize;
        let mut end = None;
        for (at, c) in text.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(at + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(end) => &text[end..],
            None => return false,
        }
    } else {
        let name_len = text.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(text.len());
        if name_len == 0 {
            return false;
        }
        &text[name_len..]
    };
    rest.trim_start().starts_with("=>")
}

/// The value of the attribute `name` as it is written in `xml`; the decoded one if the file has no such slice.
fn raw_value<'x>(node: roxmltree::Node<'x, 'x>, name: &str, xml: &'x str) -> Option<&'x str> {
    let attr = node.attributes().find(|a| a.name() == name)?;
    Some(xml.get(attr.range_value()).unwrap_or_else(|| attr.value()))
}

/// Extract the loop binding declared by `t-foreach="COLL" t-as="name"` on an element.
///
/// The collection is the text of the file (entities not decoded: the compilation decodes them), never the one of a
/// repaired tree, where a raw `&` is `_`.
pub(crate) fn extract_foreach_local(node: roxmltree::Node, xml: &str) -> Option<TemplateLocal> {
    let name = node.attribute("t-as")?;
    let collection = raw_value(node, "t-foreach", xml)?;
    if name.trim().is_empty() || collection.trim().is_empty() {
        return None;
    }
    let decl_offset = node.attributes().find(|a| a.name() == "t-as")?.range_value().start;
    Some(TemplateLocal::Foreach { name: name.to_string(), collection: collection.to_string(), decl_offset })
}

/// Extract the scope variable `t-slot-scope="name"` declares for the content of a slot, an `any`.
pub(crate) fn extract_slot_scope_local(node: roxmltree::Node) -> Option<TemplateLocal> {
    let attr = node.attributes().find(|a| a.name() == "t-slot-scope")?;
    let name = attr.value().trim();
    if name.is_empty() || name != attr.value() {
        return None;
    }
    Some(TemplateLocal::SetBody { name: name.to_string(), decl_offset: attr.range_value().start })
}

/// Extract the local declared by `t-set="name"` on an element (value form or body form).
/// The value is the text of the file, as for [`extract_foreach_local`].
pub(crate) fn extract_tset_local(node: roxmltree::Node, xml: &str) -> Option<TemplateLocal> {
    let name = node.attribute("t-set")?;
    if name.trim().is_empty() {
        return None;
    }
    let decl_offset = node.attributes().find(|a| a.name() == "t-set")?.range_value().start;
    match raw_value(node, "t-value", xml) {
        Some(value) => Some(TemplateLocal::Set { name: name.to_string(), value: value.to_string(), decl_offset }),
        None => Some(TemplateLocal::SetBody { name: name.to_string(), decl_offset }),
    }
}

/// Build the `let`-declaration preamble for the locals in scope of a spliced expression, plus
/// the position of each declared identifier (for mapping go-to-definition back to the XML).
/// De-duplicates by name so a shadowing inner declaration replaces the outer one (avoids a
/// `let` redeclaration error); the innermost declaration wins.
/// With `owl2`, the bare names of a `t-value` / `t-foreach` that no template local binds before it are the
/// component's members (see [`compile_owl2_expr`]): `total` in `<t t-set="total" t-value="total + 1"/>`.
fn emit_preamble(locals: &[TemplateLocal], owl2: bool) -> (String, Vec<PreDecl>) {
    let mut out = String::new();
    let mut decls = vec![];
    let mut names = crate::utils::HashSet::default();
    for (index, local) in locals.iter().enumerate() {
        let before = names.clone();
        bind_names(local, &mut names);
        // a later declaration of the name replaces it
        if locals[index + 1..].iter().any(|later| later.name() == local.name()) {
            continue;
        }
        let compile = |expr: &str| if owl2 { compile_owl2_expr(expr, |name| before.contains(name)).0 } else { compile_owl_expr(expr) };
        let xml_offset = local.decl_offset();
        let xml_name_len = local.name().len();
        // Record the `<ident>` that immediately follows the just-pushed `let `.
        let mut push_let = |out: &mut String, ident: &str, rhs: &str| {
            decls.push(PreDecl {
                rel_offset: out.len() + "let ".len(),
                v_name_len: ident.len(),
                xml_offset,
                xml_name_len,
            });
            out.push_str(&format!("let {ident} = {rhs}; "));
        };
        match local {
            TemplateLocal::Set { name, value, .. } => {
                push_let(&mut out, name, &format!("({})", compile(value)));
            }
            TemplateLocal::SetBody { name, .. } => {
                // Body form renders markup; expose it as `any` so member access resolves.
                push_let(&mut out, name, "/** @type {any} */ (undefined)");
            }
            TemplateLocal::Foreach { name, collection, .. } => {
                // The key and the value of the iteration (see [`FOREACH_HELPERS`]).
                // Every derived name maps back to the same `t-as` declaration.
                let c = compile(collection);
                push_let(&mut out, name, &format!("__ols_k(({c}))"));
                push_let(&mut out, &format!("{name}_value"), &format!("__ols_v(({c}))"));
                push_let(&mut out, &format!("{name}_index"), "0");
                push_let(&mut out, &format!("{name}_first"), "false");
                push_let(&mut out, &format!("{name}_last"), "false");
            }
        }
    }
    (out, decls)
}

/// Every name the locals bind, the derived ones of a `t-foreach` included.
fn bound_names(locals: &[TemplateLocal]) -> crate::utils::HashSet<String> {
    let mut names = crate::utils::HashSet::default();
    for local in locals {
        bind_names(local, &mut names);
    }
    names
}

/// The names `local` binds, the derived ones of a `t-foreach` included.
fn bind_names(local: &TemplateLocal, names: &mut crate::utils::HashSet<String>) {
    let name = local.name();
    names.insert(name.to_string());
    if matches!(local, TemplateLocal::Foreach { .. }) {
        for suffix in ["_value", "_index", "_first", "_last"] {
            names.insert(format!("{name}{suffix}"));
        }
    }
}

/// Assemble the virtual `.js` content — `import_line`, then one `@this` function per
/// expression — returning the spliced expressions and the preamble `let` declarations
/// needed to map results back. All expressions belong to one component (`class_name`).
/// `owl2`: the templates name the component's members bare (see [`compile_owl2_expr`]).
#[cfg(test)]
fn build_virtual(import_line: &str, class_name: &str, exprs: Vec<CollectedExpr>, owl2: bool) -> (String, Vec<SplicedExpr>, Vec<LocalDecl>) {
    let (content, spliced, decls, _) = build_virtual_with_tags(import_line, class_name, exprs, owl2);
    (content, spliced, decls)
}

/// [`build_virtual`], and the tags of the doc.
fn build_virtual_with_tags(import_line: &str, class_name: &str, exprs: Vec<CollectedExpr>, owl2: bool) -> (String, Vec<SplicedExpr>, Vec<LocalDecl>, Vec<TagSite>) {
    let mut content = String::with_capacity(import_line.len() + 1 + exprs.len() * 96);
    content.push_str(import_line);
    content.push('\n');
    if exprs.iter().any(|expr| expr.tag.is_some()) {
        content.push_str(&owl_tag::tag_helper_types(owl2));
    }
    if exprs.iter().any(|expr| expr.locals.iter().any(|local| matches!(local, TemplateLocal::Foreach { .. }))) {
        content.push_str(FOREACH_HELPERS);
    }
    let mut spliced: Vec<SplicedExpr> = Vec::with_capacity(exprs.len());
    let mut local_decls: Vec<LocalDecl> = vec![];
    let mut tags: Vec<TagSite> = vec![];

    for (idx, expr) in exprs.into_iter().enumerate() {
        let fn_prefix = if expr.tag.is_some() { TAG_FN_PREFIX } else { SYNTHETIC_FN_PREFIX };
        content.push_str(&format!("\n/** @this {{{class_name}}} */ function {fn_prefix}{idx}() {{ "));
        let (preamble, pre_decls) = emit_preamble(&expr.locals, owl2);
        for pd in pre_decls.into_iter().filter(|pd| pd.xml_offset != owl_callers::FOREIGN) {
            let v_byte_start = content.len() + pd.rel_offset;
            local_decls.push(LocalDecl {
                v_byte_start,
                v_byte_end: v_byte_start + pd.v_name_len,
                xml_byte_start: pd.xml_offset,
                xml_name_len: pd.xml_name_len,
            });
        }
        content.push_str(&preamble);
        if let Some(tag) = &expr.tag {
            emit_tag(&mut content, &mut spliced, &mut tags, class_name, tag, &expr.locals, owl2);
            continue;
        }
        let blank = expr.text.trim().is_empty() && !expr.is_component_tag;
        let compiled = if blank {
            // Owl 2 names the members bare: the cursor stands after the `this.` that the member completion needs
            if owl2 { (format!("this.{}", expr.text), vec![(0, "this.".len())]) } else { (expr.text.clone(), vec![]) }
        } else if expr.is_component_tag {
            // `const Tag = Class.components["Tag"];`, then `return (Tag);` — the local holds the
            // component class, so tsserver types and classifies the anchored `Tag` as that class
            // rather than as a key of `components`. `Class.components["Tag"]` is how Owl itself
            // resolves a tag, so an aliased or spread entry resolves too.
            content.push_str(&format!("const {0} = {class_name}.components[\"{0}\"]; ", expr.text));
            (expr.text.clone(), vec![])
        } else if owl2 && !expr.is_ref {
            let names = bound_names(&expr.locals);
            compile_owl2_expr(&expr.text, |name| names.contains(name))
        } else {
            (compile_owl_expr(&expr.text), vec![])
        };
        let (compiled, inserts) = compiled;
        content.push_str("return (");
        // The handler's `ev` has the type of its event; an event that is not a DOM one is an `any`
        let typed_handler = expr.event.as_ref().inspect(|event| {
            content.push_str(&format!(
                "/** @type {{(ev: GlobalEventHandlersEventMap extends {{ \"{event}\": infer E }} ? E : any) => any}} */ ("
            ));
        });
        let v_byte_start = content.len();
        content.push_str(&compiled);
        if typed_handler.is_some() {
            content.push(')');
        }
        // The empty expression parses, with a name after the cursor, which belongs to no expression
        let mut global_probe = None;
        if blank {
            content.push_str(EMPTY_EXPR_PLACEHOLDER);
            if owl2 {
                content.push_str(", ");
                global_probe = Some(GlobalProbe { v_byte: content.len(), locals: bound_names(&expr.locals).into_iter().collect() });
                content.push_str(EMPTY_EXPR_PLACEHOLDER);
            }
        }
        content.push_str("); }");
        spliced.push(SplicedExpr {
            v_byte_start,
            compiled,
            xml_byte_start: expr.xml_byte_start,
            xml_len: expr.text.len(),
            inserts,
            is_tag: expr.is_component_tag,
            global_probe,
            blank,
            is_key: false,
        });
    }

    (content, spliced, local_decls, tags)
}

/// The function of a component tag after its locals (see [`owl_tag::tag_props_text`]), and the spliced expressions in it: the
/// keys, the values, the `t-props` and the `t-component`, in the order of the text.
fn emit_tag(content: &mut String, spliced: &mut Vec<SplicedExpr>, tags: &mut Vec<TagSite>, class_name: &str, tag: &CollectedTag, locals: &[TemplateLocal], owl2: bool) {
    let names = bound_names(locals);
    let compile = |text: &str, xml_start: usize| {
        let (compiled, inserts) = if owl2 { compile_owl2_expr(text, |name| names.contains(name)) } else { (compile_owl_expr(text), vec![]) };
        Piece { xml_start, xml_len: text.len(), compiled, inserts }
    };
    let attrs: Vec<TagAttr> = tag
        .attrs
        .iter()
        .map(|attr| TagAttr {
            key: attr.key.clone(),
            name_start: attr.name_start,
            name_len: attr.name_len,
            value: match &attr.value {
                Some((start, text)) => AttrValue::Expr(compile(text, *start)),
                None if attr.text => AttrValue::Text,
                None => AttrValue::Any,
            },
        })
        .collect();
    let t_props = tag.t_props.as_ref().map(|(start, text)| compile(text, *start));
    let dynamic = tag.dynamic.as_ref().map(|(start, text)| compile(text, *start));
    let target = match (&tag.name_text, &dynamic) {
        (Some(name), _) => TagTarget::Named(name),
        (None, Some(piece)) => TagTarget::Dynamic(piece.clone()),
        (None, None) => return,
    };
    let spread = t_props.clone();
    let text = owl_tag::tag_props_text(class_name, target, t_props, &attrs);
    let base = content.len();
    content.push_str(&text.text);
    let mut local = vec![];
    let mut piece = |rel: usize, xml_start: usize, xml_len: usize, compiled: &str, inserts: &[(usize, usize)]| {
        local.push(SplicedExpr {
            v_byte_start: base + rel,
            compiled: compiled.to_string(),
            xml_byte_start: xml_start,
            xml_len,
            inserts: inserts.to_vec(),
            is_tag: false,
            global_probe: None,
            blank: false,
            is_key: false,
        });
    };
    if let (Some(rel), Some(value)) = (text.dynamic, &dynamic) {
        piece(rel, value.xml_start, value.xml_len, &value.compiled, &value.inserts);
    }
    if let (Some(rel), Some(value)) = (text.spread, &spread) {
        piece(rel, value.xml_start, value.xml_len, &value.compiled, &value.inserts);
    }
    for (index, rel) in &text.values {
        if let AttrValue::Expr(value) = &attrs[*index].value {
            piece(*rel, value.xml_start, value.xml_len, &value.compiled, &value.inserts);
        }
    }
    for (index, rel) in &text.keys {
        let attr = &attrs[*index];
        local.push(SplicedExpr {
            v_byte_start: base + rel,
            compiled: attr.key.clone(),
            xml_byte_start: attr.name_start,
            xml_len: attr.name_len,
            inserts: vec![],
            is_tag: false,
            global_probe: None,
            blank: false,
            is_key: true,
        });
    }
    local.sort_by_key(|expr| expr.v_byte_start);
    spliced.extend(local);
    tags.push(TagSite {
        start: tag.start,
        name: tag.name.clone().unwrap_or(tag.start..tag.start),
        keys: attrs.iter().map(|attr| (attr.key.clone(), attr.name_start..attr.name_start + attr.name_len)).collect(),
        probe_v_byte: base + text.probe,
        has_content: tag.has_content,
        spread: tag.t_props.is_some(),
        dynamic: tag.dynamic.is_some(),
        complete: text.complete,
    });
}

/// Map tsserver's semantic-token spans (flat ascending UTF-16 offsets into the virtual
/// file) back onto the XML; spans outside every spliced expression are dropped.
fn remap_spans_to_xml(
    session: &SessionInfo,
    doc: &OwlVirtualDoc,
    spans: Vec<(u32, u32, u32, u32)>,
    file_info: FileInfoKey,
    encoding: PositionEncoding,
    out: &mut Vec<(Range, u32, u32)>,
) {
    // One monotone forward pass converts the ascending span offsets to bytes.
    let mut conv = U16ToByte::new(&doc.content);
    for (u16_start, u16_len, token_type, modifiers) in spans {
        let b_start = conv.advance_to(u16_start);
        let b_end = conv.advance_to(u16_start + u16_len);
        let Some(expr) = doc
            .exprs
            .iter()
            .find(|e| e.contains_v_byte(b_start) && b_end <= e.v_byte_end())
        else {
            continue;
        };
        // the name of an attribute gets no colour
        if expr.is_key {
            continue;
        }
        let (Some(start), Some(end)) = (expr.to_xml(b_start - expr.v_byte_start, false), expr.to_xml(b_end - expr.v_byte_start, true)) else {
            continue; // the `this` of an inserted `this.`
        };
        let (xml_start, xml_end) = (expr.xml_byte_start + start, expr.xml_byte_start + end);
        let range = session.file_mgr()[file_info].std_range_to_range(&(xml_start..xml_end), encoding);
        out.push((range, token_type, modifiers));
    }
}

/// Path of the virtual `.js` for one component: next to the real file (so module resolution
/// matches) and keyed on the class name (so components sharing a file get distinct docs).
fn virtual_js_path(real_js_path: &str, class_name: &str) -> String {
    virtual_js_path_salted(real_js_path, class_name, None)
}

/// [`virtual_js_path`] for a doc of templates that are in another XML file than the class's own: the salt tells them apart.
fn virtual_js_path_salted(real_js_path: &str, class_name: &str, salt: Option<&str>) -> String {
    let stem = real_js_path.strip_suffix(".js").unwrap_or(real_js_path);
    match salt {
        Some(salt) => format!("{stem}.{class_name}.{salt}{VIRTUAL_JS_SUFFIX}"),
        None => format!("{stem}.{class_name}{VIRTUAL_JS_SUFFIX}"),
    }
}

/// A short, stable name of a path (FNV-1a, 8 hex digits).
fn path_hash(path: &str) -> String {
    let hash = path.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    format!("{hash:08x}")
}

/// The relative specifier a sibling virtual doc uses to import the real component module
/// (`./<basename-without-.js>`).
fn module_specifier(real_js_path: &str) -> String {
    let stem = real_js_path.strip_suffix(".js").unwrap_or(real_js_path);
    let base = stem.rsplit(['/', '\\']).next().unwrap_or(stem);
    format!("./{base}")
}

/// Path of the shim for a real component file (`<stem>.__ols_shim__.js`), a sibling of it.
fn shim_js_path(real_js_path: &str) -> String {
    let stem = real_js_path.strip_suffix(".js").unwrap_or(real_js_path);
    format!("{stem}{SHIM_JS_SUFFIX}")
}

/// The relative specifier a doc uses to import from the shim (`./<basename>.__ols_shim__`).
fn shim_module_specifier(real_js_path: &str) -> String {
    format!("{}.__ols_shim__", module_specifier(real_js_path))
}

/// Read the real component `.js`, preferring the in-memory buffer (the content the
/// descriptors — and thus `class_name_byte` — were computed from) over disk.
pub(crate) fn read_real_js(session: &mut SessionInfo, file_path: &str) -> Option<String> {
    let file_info = session.file_mgr().get_file_info(file_path);
    if let Some(file_info) = file_info
        && let Some(td) = session.file_mgr()[file_info].text_document() {
        return Some(td.contents().to_string());
    }
    std::fs::read_to_string(file_path).ok()
}

/// Convert a byte range in `content` — a file that may not be open in the `FileMgr` (so no
/// `FileInfo` conversions are available) — to an LSP `Range` in `encoding`.
/// TODO: we can maybe use FileMgr::std_range_to_range at this function's the call site and drop this.
pub(crate) fn byte_range_to_lsp_range(
    content: &str,
    range: std::ops::Range<usize>,
    encoding: PositionEncoding,
) -> Range {
    let index = LineIndex::from_source_text(content);
    Range {
        start: offset_to_position_with_line_index(&index, content, range.start, encoding),
        end: offset_to_position_with_line_index(&index, content, range.end, encoding),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u16_to_byte_walks_ascending_offsets_across_supplementary_chars() {
        // "a😀b": 😀 is 4 bytes / 2 UTF-16 units. UTF-16 offsets: a@0, 😀@1, b@3.
        let mut conv = U16ToByte::new("a😀b");
        assert_eq!(conv.advance_to(0), 0);
        assert_eq!(conv.advance_to(1), 1); // start of the emoji
        assert_eq!(conv.advance_to(3), 5); // past the emoji → 'b'
        assert_eq!(conv.advance_to(4), 6); // end of content
        assert_eq!(conv.advance_to(99), 6); // past EOF clamps
    }

    /// A non-tag [`CollectedExpr`] with no locals — the common case for these unit tests.
    fn expr(template: &str, text: &str, xml_byte_start: usize) -> CollectedExpr {
        CollectedExpr {
            template_name: template.to_string(),
            text: text.to_string(),
            xml_byte_start,
            locals: vec![],
            is_component_tag: false,
            is_ref: false,
            event: None,
            tag: None,
        }
    }

    #[test]
    fn build_virtual_is_import_plus_this_typed_functions() {
        let import_line = "import { Foo } from \"./foo\";";
        let exprs = vec![expr("mod.Foo", "this.x", 100)];
        let (virtual_content, spliced, _decls) = build_virtual(import_line, "Foo", exprs, false);

        // The import line is the prefix; no copied real code, just the synthetic function(s).
        assert!(virtual_content.starts_with(import_line));
        assert!(!virtual_content.contains("class"));
        assert!(virtual_content.contains("/** @this {Foo} */ function __ols_m0() { return (this.x); }"));
        assert_eq!(spliced.len(), 1);
        assert_eq!(spliced[0].xml_byte_start, 100);
        // The recorded byte range points exactly at the compiled expression.
        assert!(spliced[0].v_byte_start >= import_line.len());
        assert_eq!(&virtual_content[spliced[0].v_byte_start..spliced[0].v_byte_end()], "this.x");
        assert!(!spliced[0].is_tag);
    }

    #[test]
    fn handler_event_is_the_name_without_modifiers_of_an_arrow_handler() {
        assert_eq!(handler_event("t-on-click", "ev => this.go(ev)").as_deref(), Some("click"));
        assert_eq!(handler_event("t-on-click.prevent.stop", "(ev) => this.go(ev)").as_deref(), Some("click"));
        assert_eq!(handler_event("t-on-my-event", "  async ({ detail }) => 1").as_deref(), Some("my-event"));
        assert_eq!(handler_event("t-on-focus", "ev=>ev.target.select()").as_deref(), Some("focus"));
        // not a handler with a parameter to type
        assert_eq!(handler_event("t-on-click", "this.go"), None);
        assert_eq!(handler_event("t-on-click", "() => this.go()").as_deref(), Some("click"));
        assert_eq!(handler_event("t-on-click", "go(a => 1)"), None);
        assert_eq!(handler_event("t-on-click", "(a, b"), None);
        assert_eq!(handler_event("t-on-click", ""), None);
        assert_eq!(handler_event("t-on-", "ev => 1"), None);
        assert_eq!(handler_event("t-on-.prevent", "ev => 1"), None);
        assert_eq!(handler_event("t-on-a\"b", "ev => 1"), None);
        assert_eq!(handler_event("t-if", "ev => 1"), None);
    }

    #[test]
    fn build_virtual_types_the_event_of_a_handler_without_moving_positions() {
        let mut handler = expr("m.Foo", "ev => this.go(ev.key)", 40);
        handler.event = Some("keydown".into());
        let plain = expr("m.Foo", "this.go", 80);
        let (content, spliced, _decls) = build_virtual("import { Foo } from \"./foo\";", "Foo", vec![handler, plain], false);
        assert!(content.contains("return (/** @type {(ev: GlobalEventHandlersEventMap extends { \"keydown\": infer E } ? E : any) => any} */ (ev => this.go(ev.key))); }"), "{content}");
        for (e, text) in spliced.iter().zip(["ev => this.go(ev.key)", "this.go"]) {
            assert_eq!(&content[e.v_byte_start..e.v_byte_end()], text);
        }
        assert!(content.contains("function __ols_m1() { return (this.go); }"));
    }

    #[test]
    fn build_virtual_keeps_an_empty_expression_parsing_and_outside_its_range() {
        let import_line = "import { Foo } from \"./foo\";";
        // Owl 3: one place to complete at, a name after it that belongs to no expression
        let (content, spliced, _decls) = build_virtual(import_line, "Foo", vec![expr("m.Foo", "", 40)], false);
        assert!(content.contains("function __ols_m0() { return (__ols_e); }"), "{content}");
        assert_eq!(spliced[0].compiled, "");
        assert_eq!(&content[spliced[0].v_byte_start..], "__ols_e); }");
        assert!(spliced[0].global_probe.is_none() && spliced[0].blank);
        // Owl 2: members after `this.`, the globals at a second place
        let (content, spliced, _decls) = build_virtual(import_line, "Foo", vec![expr("m.Foo", "", 40)], true);
        assert!(content.contains("function __ols_m0() { return (this.__ols_e, __ols_e); }"), "{content}");
        let e = &spliced[0];
        assert_eq!(e.compiled, "this.");
        assert_eq!(e.to_compiled(0), 5);
        assert_eq!(e.to_xml(5, true), Some(0));
        assert_eq!(&content[e.global_probe.as_ref().unwrap().v_byte..], "__ols_e); }");
    }

    #[test]
    fn collect_exprs_keeps_empty_values_of_expression_attributes_only() {
        let xml = r#"<templates><t t-name="m.A"><span t-out="" t-ref="" t-attf-class="" t-on-click="" class=""/></t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);
        let texts: Vec<(&str, usize)> = out.iter().map(|e| (e.text.as_str(), e.xml_byte_start)).collect();
        assert_eq!(texts.len(), 2, "t-out and t-on-click only");
        assert!(texts.iter().all(|(text, at)| text.is_empty() && &xml[*at - 1..*at] == "\""));
    }

    #[test]
    fn foreach_helpers_are_in_the_doc_only_when_it_loops() {
        let import_line = "import { Foo } from \"./foo\";";
        let (content, ..) = build_virtual(import_line, "Foo", vec![expr("m.Foo", "this.x", 0)], false);
        assert!(!content.contains("__ols_k"));
        let mut looped = expr("m.Foo", "item", 0);
        looped.locals = vec![TemplateLocal::Foreach { name: "item".into(), collection: "this.items".into(), decl_offset: 0 }];
        let (content, spliced, decls) = build_virtual(import_line, "Foo", vec![looped], false);
        assert!(content.contains("function __ols_k(") && content.contains("function __ols_v("));
        assert_eq!(&content[spliced[0].v_byte_start..spliced[0].v_byte_end()], "item");
        assert_eq!(&content[decls[0].v_byte_start..decls[0].v_byte_end], "item");
        assert_eq!(&content[decls[1].v_byte_start..decls[1].v_byte_end], "item_value");
    }

    #[test]
    fn build_virtual_keeps_offsets_aligned_across_functions() {
        // One component, several expressions: each gets its own `@this`-typed function and its
        // recorded byte range lands on the right compiled text.
        let import_line = "import { A } from \"./a\";";
        let exprs = vec![expr("m.A", "this.a", 10), expr("m.A", "this.b", 20)];
        let (virtual_content, spliced, _decls) = build_virtual(import_line, "A", exprs, false);
        assert!(virtual_content.starts_with(import_line));
        for exp in &spliced {
            assert_eq!(&virtual_content[exp.v_byte_start..exp.v_byte_end()], exp.compiled);
        }
        assert!(virtual_content.contains("/** @this {A} */ function __ols_m0() { return (this.a); }"));
        assert!(virtual_content.contains("/** @this {A} */ function __ols_m1() { return (this.b); }"));
    }

    #[test]
    fn build_virtual_component_tag_splices_components_local_byte_aligned() {
        // A static component tag `<ChangeLine/>` goes through a local holding
        // `Class.components["ChangeLine"]`, and the anchor is the local's *use* — not its
        // declaration (which would carry a `declaration` semantic-token modifier).
        let import_line = "import { Parent } from \"./parent\";";
        let mut tag = expr("m.Parent", "ChangeLine", 40);
        tag.is_component_tag = true;
        let (content, spliced, _decls) = build_virtual(import_line, "Parent", vec![tag], false);

        assert!(content.contains(
            r#"{ const ChangeLine = Parent.components["ChangeLine"]; return (ChangeLine); }"#
        ));
        assert_eq!(spliced.len(), 1);
        assert!(spliced[0].is_tag);
        // `compiled`/`v_byte_start` point at the returned tag name, so the XML byte-alignment
        // (used by cursor/hover/completion/tokens) holds.
        assert_eq!(spliced[0].compiled, "ChangeLine");
        assert_eq!(&content[spliced[0].v_byte_start..spliced[0].v_byte_end()], "ChangeLine");
        assert!(content[..spliced[0].v_byte_start].ends_with("return ("));
        assert_eq!(spliced[0].xml_byte_start, 40);
    }

    #[test]
    fn owl_artifact_predicates_split_doc_and_shim() {
        let doc = virtual_js_path("/a/b/wysiwyg.js", "Wysiwyg");
        let shim = shim_js_path("/a/b/wysiwyg.js");
        assert_eq!(doc, "/a/b/wysiwyg.Wysiwyg.__ols_owl__.js");
        assert_eq!(shim, "/a/b/wysiwyg.__ols_shim__.js");

        assert!(is_owl_doc_path(&doc) && !is_owl_shim_path(&doc));
        assert!(is_owl_shim_path(&shim) && !is_owl_doc_path(&shim));
        assert!(is_owl_artifact_path(&doc) && is_owl_artifact_path(&shim));

        // A real file and unrelated paths are neither.
        for p in ["/a/b/wysiwyg.js", "/a/b/component.xml", "/a/b/__ols_owl__.js.bak"] {
            assert!(!is_owl_artifact_path(p), "{p}");
        }
        // A shim round-trips to its real file; the doc's specifier imports from the shim.
        assert_eq!(shim_to_real(&shim), "/a/b/wysiwyg.js");
        assert_eq!(shim_module_specifier("/a/b/wysiwyg.js"), "./wysiwyg.__ols_shim__");
    }

    #[test]
    fn virtual_js_path_and_specifier_are_siblings_of_the_real_file() {
        // The doc is keyed on the class (two components in one file → two docs, no collision),
        // sits next to the real file, and imports it via a bare relative specifier.
        assert_eq!(
            virtual_js_path("/a/b/account_label_text.js", "AccountLabelTextField"),
            "/a/b/account_label_text.AccountLabelTextField.__ols_owl__.js"
        );
        assert_eq!(module_specifier("/a/b/account_label_text.js"), "./account_label_text");
        // The doc's stem differs from the real file's, so `./account_label_text` never resolves
        // back to the doc itself.
        assert_ne!(
            virtual_js_path("/a/b/account_label_text.js", "Foo"),
            "/a/b/account_label_text.js"
        );
    }

    #[test]
    fn utf16_pos_round_trips_with_byte() {
        let content = "let x = 1;\nlet y = 2;\n  return this.z;";
        let index = LineIndex::from_source_text(content);
        for byte in [0usize, 4, 10, 11, 22, 30, content.len()] {
            let pos = offset_to_position_with_line_index(&index, content, byte, PositionEncoding::Utf16);
            assert_eq!(
                position_to_offset_with_line_index(&index, content, pos.line, pos.character, PositionEncoding::Utf16),
                byte,
                "round-trip at byte {byte}"
            );
        }
        // Line/column of a known token.
        let z = content.find("this.z").unwrap();
        let pos = offset_to_position_with_line_index(&index, content, z, PositionEncoding::Utf16);
        assert_eq!(pos.line, 2);
        assert_eq!(pos.character, 9); // "  return " is 9 UTF-16 units
    }

    #[test]
    fn byte_range_to_lsp_range_respects_encoding() {
        let content = "a😀b\ncd";
        // Line 0, after the emoji (byte 5): UTF-16 col 3 (a=1 😀=2), UTF-8 col 5, UTF-32 col 2.
        let start = |enc| byte_range_to_lsp_range(content, 5..5, enc).start;
        assert_eq!(start(PositionEncoding::Utf16), Position { line: 0, character: 3 });
        assert_eq!(start(PositionEncoding::Utf8), Position { line: 0, character: 5 });
        assert_eq!(start(PositionEncoding::Utf32), Position { line: 0, character: 2 });
        // Second line resets the column.
        let d = content.find('d').unwrap();
        let range = byte_range_to_lsp_range(content, d..d + 1, PositionEncoding::Utf16);
        assert_eq!(range.start, Position { line: 1, character: 1 });
        assert_eq!(range.end, Position { line: 1, character: 2 });
    }

    #[test]
    fn collect_exprs_picks_expression_attrs_with_verbatim_offsets() {
        let xml = r#"<templates><t t-name="mod.A"><div t-if="this.ok" t-att-class="this.cls" t-custom-ref="root"><t t-set="x" t-value="1 + 2"/></div></t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);

        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        // t-if, t-att-class, t-value included; t-name, t-set (name), t-custom-ref excluded.
        assert_eq!(texts, vec!["this.ok", "this.cls", "1 + 2"]);
        for c in &out {
            assert_eq!(c.template_name, "mod.A");
            // Offset slices back to exactly the collected text (verbatim, entities aside).
            assert_eq!(&xml[c.xml_byte_start..c.xml_byte_start + c.text.len()], c.text);
            // No t-foreach/t-set is in scope of these exprs (the t-value runs before `x` binds).
            assert!(c.locals.is_empty());
        }
    }

    #[test]
    fn is_owl_expr_attr_classification() {
        for yes in [
            "t-if", "t-out", "t-att-class", "t-on-click", "t-props", "t-component", "t-foreach",
            // The whole-value `compileExpr` group.
            "t-att", "t-ref", "t-tag", "t-call-context", "t-log",
        ] {
            assert!(is_owl_expression_attr(yes), "{yes} should be an expr attr");
        }
        for no in [
            "t-name", "t-set", "t-as", "t-custom-ref", "class", "id", "t-else",
            // `t-attf-*` is interpolation, not a single expression — handled separately, and
            // must not be caught by the bare `t-att` entry or the `t-att-*` prefix.
            "t-attf-class", "t-attf",
        ] {
            assert!(!is_owl_expression_attr(no), "{no} should NOT be an expr attr");
        }
    }

    #[test]
    fn is_owl_interp_attr_classification() {
        for yes in ["t-attf-class", "t-attf-style", "t-attf-colspan", "t-call"] {
            assert!(is_owl_interpolation_attr(yes), "{yes} should be an interpolation attr");
        }
        // Single-expression directives and the static navigation attrs are not interpolations.
        for no in ["t-att", "t-att-class", "t-if", "t-out", "t-name", "t-inherit", "class"] {
            assert!(!is_owl_interpolation_attr(no), "{no} should NOT be an interpolation attr");
        }
    }

    #[test]
    fn collect_exprs_splits_interpolation_attrs() {
        // Mirrors account/grouped_view_widget.xml: a `t-attf-*` inside a `t-foreach`, plus a
        // dynamic `t-call`. Each `{{…}}` / `#{…}` chunk becomes its own expression.
        let xml = r#"<templates><t t-name="mod.A"><t t-foreach="this.cols" t-as="col" t-key="col_index"><th t-attf-class="pre {{col['x']}} mid #{col.y}"/></t><t t-call="{{this.tpl}}"/></t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);

        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        // The two t-attf chunks and the dynamic t-call chunk are all collected as expressions.
        assert!(texts.contains(&"col['x']"), "got {texts:?}");
        assert!(texts.contains(&"col.y"), "got {texts:?}");
        assert!(texts.contains(&"this.tpl"), "got {texts:?}");
        // The literal parts (`pre`, `mid`) are not collected.
        assert!(!texts.iter().any(|t| t.contains("pre") || t.contains("mid")));
        for c in &out {
            // Every chunk offset slices back to exactly its text (verbatim XML).
            assert_eq!(&xml[c.xml_byte_start..c.xml_byte_start + c.text.len()], c.text);
        }
        // The two t-attf chunks see the enclosing loop var `col`; the static `t-call` still
        // yields nothing (no interpolation), so it is absent from `texts`.
        let chunk = out.iter().find(|c| c.text == "col['x']").unwrap();
        assert!(chunk.locals.iter().any(|l| l.name() == "col"));
    }

    #[test]
    fn tag_is_component_matches_owl_rule() {
        let doc = roxmltree::Document::parse(
            r#"<t><ChangeLine/><Foo.Bar/><div/><tr/><t t-component="this.comp"/><t/></t>"#,
        )
        .unwrap();
        let by_tag = |tag: &str| doc.descendants().find(|n| n.has_tag_name(tag)).unwrap();
        // Capitalized tag or `t-component` ⇒ component.
        assert!(tag_is_component(by_tag("ChangeLine")));
        assert!(tag_is_component(by_tag("Foo.Bar")));
        // The dynamic-component `<t t-component=...>` (lowercase tag, has the directive).
        let dynamic = doc.descendants().find(|n| n.has_attribute("t-component")).unwrap();
        assert!(tag_is_component(dynamic));
        // Plain HTML / bare `<t>` ⇒ not a component.
        assert!(!tag_is_component(by_tag("div")));
        assert!(!tag_is_component(by_tag("tr")));
    }

    #[test]
    fn is_prop_expr_attr_classification() {
        // Non-directive attrs on a component are expression props, incl. class/style and the
        // expression-carrying suffixes.
        for yes in ["changeLine", "ordering", "class", "style", "callback.bind", "count.signal", "onDelete.alike"] {
            assert!(is_prop_expr_attr(yes), "{yes} should be an expr prop");
        }
        // `.translate` is a plain (translatable) string; directives are handled elsewhere.
        for no in ["label.translate", "t-if", "t-props", "t-on-click", "t-foreach"] {
            assert!(!is_prop_expr_attr(no), "{no} should NOT be an expr prop");
        }
    }

    #[test]
    fn collect_exprs_binds_extensions_to_the_inherited_template() {
        // An extension modifies the inherited template in place: its expressions belong to
        // the `t-inherit` target, with or without a (useless) `t-name`.
        let xml = r#"<templates>
            <t t-name="mod.Useless" t-inherit="mod.Base" t-inherit-mode="extension"><div t-if="this.a"/></t>
            <t t-inherit="mod.Base" t-inherit-mode="extension"><div t-if="this.b"/></t>
            <t t-name="mod.Child" t-inherit="mod.Base" t-inherit-mode="primary"><div t-if="this.c"/></t>
        </templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);

        let template_of = |text: &str| out.iter().find(|c| c.text == text).map(|c| c.template_name.as_str());
        assert_eq!(template_of("this.a"), Some("mod.Base"));
        assert_eq!(template_of("this.b"), Some("mod.Base"));
        assert_eq!(template_of("this.c"), Some("mod.Child"));
    }

    /// The expressions of the tags written out one by one, as they were before a tag held its props: the tag function is not what these tests are about.
    fn unfold(out: Vec<CollectedExpr>) -> Vec<CollectedExpr> {
        let mut flat = vec![];
        for expr in out {
            let Some(tag) = expr.tag.as_ref() else {
                flat.push(expr);
                continue;
            };
            let values = tag.dynamic.iter().chain(tag.t_props.iter()).cloned().chain(tag.attrs.iter().filter_map(|attr| attr.value.clone()));
            for (start, text) in values {
                flat.push(CollectedExpr { template_name: expr.template_name.clone(), text, xml_byte_start: start, locals: expr.locals.clone(), is_component_tag: false, is_ref: false, event: None, tag: None });
            }
        }
        flat
    }

    #[test]
    fn collect_exprs_emits_static_component_tag_names() {
        // A static component tag is spliced as its own expression; plain tags and the dynamic
        // `<t t-component>` tag are not (the latter contributes its `t-component` expression).
        let xml = r#"<templates><t t-name="mod.A">
            <div t-foreach="this.items" t-as="item">
                <ChangeLine value="item"/>
                <t t-component="this.dyn" foo="item"/>
            </div>
        </t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);
        let out = unfold(out);

        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert!(texts.contains(&"ChangeLine")); // static component tag
        assert!(texts.contains(&"this.dyn")); // dynamic component's expression
        assert!(!texts.contains(&"div")); // plain HTML tag
        assert!(!texts.contains(&"t")); // the `<t t-component>` tag itself

        // The tag-name expr slices back to the XML tag and carries no template-locals: a
        // component tag resolves in module scope, never shadowed by a loop var like `item`.
        let tag = out.iter().find(|c| c.text == "ChangeLine").unwrap();
        assert_eq!(&xml[tag.xml_byte_start..tag.xml_byte_start + tag.text.len()], "ChangeLine");
        assert!(tag.locals.is_empty());
    }

    #[test]
    fn collect_exprs_picks_component_props_with_scope() {
        // Mirrors account_resequence.xml: a `<ChangeLine>` inside a `t-foreach`, with props
        // referencing both the loop var (`changeLine`) and an outer `t-set` (`value`). The
        // sibling `<div>` (plain HTML) must NOT have its `class` collected.
        let xml = r#"<templates><t t-name="account.ResequenceRenderer">
            <t t-set="value" t-value="this.getValue()"/>
            <div class="table">
                <t t-foreach="value.changeLines" t-as="changeLine" t-key="changeLine.id">
                    <ChangeLine changeLine="changeLine" ordering="value.ordering"/>
                </t>
            </div>
        </t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);
        let out = unfold(out);

        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        // `class="table"` on the plain <div> is absent; the `<ChangeLine>` tag name is emitted
        // (before its own props), and both component props are present.
        assert_eq!(
            texts,
            vec!["this.getValue()", "value.changeLines", "changeLine.id", "ChangeLine", "changeLine", "value.ordering"]
        );
        // Every collected expr slices back to its verbatim XML text.
        for c in &out {
            assert_eq!(&xml[c.xml_byte_start..c.xml_byte_start + c.text.len()], c.text);
        }
        // The two `<ChangeLine>` props see both the outer `t-set` and the loop var, in order.
        let props: Vec<&CollectedExpr> = out.iter().filter(|c| c.text == "changeLine" || c.text == "value.ordering").collect();
        assert_eq!(props.len(), 2);
        for p in props {
            assert_eq!(local_names(p), vec!["value", "changeLine"]);
        }
        // The `t-foreach` collection itself is still evaluated in the outer scope (sees only
        // `value`, not the loop var it introduces).
        let foreach = out.iter().find(|c| c.text == "value.changeLines").unwrap();
        assert_eq!(local_names(foreach), vec!["value"]);
    }

    #[test]
    fn collect_template_names_picks_name_call_inherit() {
        // `t-name` (declaration), `t-call` and `t-inherit` (references) are collected in
        // document order; the declaration flag is set only for `t-name`. Other attributes
        // (`t-call-context`, `class`, an empty `t-name`) are ignored.
        let xml = r#"<templates>
            <t t-name="mod.A"><t t-call="mod.B" t-call-context="{}"/></t>
            <t t-name="mod.C" t-inherit="mod.A"><div class="x"/></t>
            <t t-name=""/>
        </templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_template_names(document.root_element(), &mut out);

        // Each range slices back to exactly the template name (quotes excluded).
        let got: Vec<(&str, bool)> = out.iter().map(|(r, decl)| (&xml[r.clone()], *decl)).collect();
        assert_eq!(
            got,
            vec![("mod.A", true), ("mod.B", false), ("mod.C", true), ("mod.A", false)]
        );
    }

    #[test]
    fn contains_cursor_is_end_inclusive() {
        let expr = SplicedExpr {
            v_byte_start: 0,
            compiled: "this.x".to_string(),
            xml_byte_start: 10,
            xml_len: 6,
            inserts: vec![],
            is_tag: false,
            global_probe: None,
            blank: false,
            is_key: false,
        };
        assert!(!expr.contains_cursor(9)); // before
        assert!(expr.contains_cursor(10)); // start
        assert!(expr.contains_cursor(13)); // middle
        assert!(expr.contains_cursor(16)); // end (10 + len 6) — completion cursor
        assert!(!expr.contains_cursor(17)); // past end
    }

    /// Owl 2: a bare member name gets `this.` in the doc; positions map across it both ways, and
    /// the inserted text maps nowhere in the XML. Locals and `t-ref` names are left alone.
    #[test]
    fn owl2_bare_names_map_across_the_inserted_this() {
        let import_line = "import { Foo } from \"./foo\";";
        let mut tally = expr("m.Foo", "state.count + rec.n", 40);
        tally.locals = vec![TemplateLocal::Foreach { name: "rec".into(), collection: "records".into(), decl_offset: 0 }];
        let mut reference = expr("m.Foo", "input", 80);
        reference.is_ref = true;
        let (content, spliced, _decls) = build_virtual(import_line, "Foo", vec![tally, reference], true);
        assert!(content.contains("let rec = __ols_k((this.records));"), "{content}");
        let e = &spliced[0];
        assert_eq!(&content[e.v_byte_start..e.v_byte_end()], "this.state.count + rec.n");
        assert_eq!(e.inserts, vec![(0, 5)]);
        assert_eq!(&content[spliced[1].v_byte_start..spliced[1].v_byte_end()], "input");
        // XML -> doc: a cursor before `state` lands on `state`, past the `this.`.
        assert_eq!(e.to_compiled(0), 5);
        assert_eq!(e.to_compiled(6), 11); // on `count`
        assert!(e.contains_cursor(40 + 19) && !e.contains_cursor(40 + 20));
        // Doc -> XML: `state` and `count` map back; the inserted `this` maps nowhere.
        assert_eq!(e.to_xml(5, false), Some(0));
        assert_eq!(e.to_xml(11, false), Some(6));
        assert_eq!(e.to_xml(16, true), Some(11));
        assert_eq!(e.to_xml(0, false), None);
        assert_eq!(e.to_xml(4, false), None);
        assert_eq!(e.to_xml(0, true), Some(0));
        // A bare `this` is still asked as a type: the inserted one is never under a cursor.
        assert!(!this_token_at(&e.compiled, e.to_compiled(0)));
    }

    #[test]
    fn owl_major_version_reads_owl_js() {
        use crate::core::js_utils::owl_major_version;
        assert_eq!(owl_major_version("x;\n    const version = \"2.8.4\";\n"), Some(2));
        assert_eq!(owl_major_version("  var version = \"3.0.0-beta.1\";"), Some(3));
        assert_eq!(owl_major_version("no version here"), None);
    }

    #[test]
    fn collect_exprs_scopes_the_slot_scope_variable_to_the_slot() {
        let xml = r#"<templates><t t-name="mod.A">
            <Dropdown t-slot-scope="scope" items="items">
                <span t-esc="scope.close"/>
            </Dropdown>
            <span t-esc="scope"/>
        </t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);
        let out = unfold(out);
        let scoped: Vec<(&str, Vec<&str>)> = out.iter().filter(|c| !c.is_component_tag).map(|c| (c.text.as_str(), local_names(c))).collect();
        assert_eq!(scoped, vec![("items", vec![]), ("scope.close", vec!["scope"]), ("scope", vec![])]);
    }

    /// Names of the locals in scope for a collected expression, in order.
    fn local_names(expr: &CollectedExpr) -> Vec<&str> {
        expr.locals.iter().map(|l| l.name()).collect()
    }

    #[test]
    fn collect_exprs_threads_foreach_and_tset_scope() {
        let xml = r#"<templates><t t-name="mod.A">
            <t t-set="greeting" t-value="'hi'"/>
            <div t-foreach="this.records" t-as="rec" t-key="rec.id">
                <span t-esc="rec.name"/>
                <t t-if="rec.active" t-esc="greeting"/>
            </div>
        </t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);

        let texts: Vec<&str> = out.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, vec!["'hi'", "this.records", "rec.id", "rec.name", "rec.active", "greeting"]);

        // The `t-value` of the t-set runs before `greeting` binds ⇒ no locals in scope.
        assert!(out[0].locals.is_empty());
        // The `t-foreach` collection is evaluated in the outer scope ⇒ sees `greeting`, not `rec`.
        assert_eq!(local_names(&out[1]), vec!["greeting"]);
        // Every other attr/descendant of the loop element sees both `greeting` and `rec`.
        assert_eq!(local_names(&out[2]), vec!["greeting", "rec"]); // t-key on the loop element
        assert_eq!(local_names(&out[3]), vec!["greeting", "rec"]); // t-esc on a child
        assert_eq!(local_names(&out[5]), vec!["greeting", "rec"]); // t-esc="greeting"
    }

    #[test]
    fn emit_preamble_types_locals() {
        // t-foreach binds the element + the four derived vars.
        let foreach = vec![TemplateLocal::Foreach {
            name: "rec".into(), collection: "this.records".into(), decl_offset: 0,
        }];
        let (preamble, decls) = emit_preamble(&foreach, false);
        assert_eq!(
            preamble,
            "let rec = __ols_k((this.records)); let rec_value = __ols_v((this.records)); \
             let rec_index = 0; let rec_first = false; let rec_last = false; "
        );
        // Each declared identifier is recorded at its offset within the preamble, all mapping
        // back to the same `t-as` name (`rec`, length 3).
        assert_eq!(decls.len(), 5);
        for (decl, ident) in decls.iter().zip(["rec", "rec_value", "rec_index", "rec_first", "rec_last"]) {
            assert_eq!(&preamble[decl.rel_offset..decl.rel_offset + decl.v_name_len], ident);
            assert_eq!(decl.xml_offset, 0);
            assert_eq!(decl.xml_name_len, 3);
        }
        // t-set value form declares the compiled expression; word-ops are rewritten.
        let set = vec![TemplateLocal::Set { name: "x".into(), value: "a or b".into(), decl_offset: 7 }];
        let (preamble, decls) = emit_preamble(&set, false);
        assert_eq!(preamble, "let x = (a || b); ");
        assert_eq!(&preamble[decls[0].rel_offset..decls[0].rel_offset + decls[0].v_name_len], "x");
        assert_eq!(decls[0].xml_offset, 7);
        // t-set body form is an `any`.
        let body = vec![TemplateLocal::SetBody { name: "y".into(), decl_offset: 0 }];
        assert_eq!(emit_preamble(&body, false).0, "let y = /** @type {any} */ (undefined); ");
    }

    /// Owl 2: a value reads the component's member of the name it binds, and of a name bound later.
    #[test]
    fn emit_preamble_binds_names_in_order() {
        let set = |name: &str, value: &str| TemplateLocal::Set { name: name.into(), value: value.into(), decl_offset: 0 };
        assert_eq!(emit_preamble(&[set("total", "total + 1")], true).0, "let total = (this.total + 1); ");
        assert_eq!(emit_preamble(&[set("a", "b"), set("b", "a")], true).0, "let a = (this.b); let b = (a); ");
        let foreach = TemplateLocal::Foreach { name: "item".into(), collection: "item".into(), decl_offset: 0 };
        assert!(emit_preamble(&[foreach], true).0.starts_with("let item = __ols_k((this.item)); "));
        assert_eq!(emit_preamble(&[set("total", "total + 1")], false).0, "let total = (total + 1); ");
    }

    #[test]
    fn emit_preamble_dedups_shadowed_names() {
        // A nested t-foreach shadowing an outer one must not emit two `let item` (redeclare).
        let locals = vec![
            TemplateLocal::Foreach { name: "item".into(), collection: "outer".into(), decl_offset: 0 },
            TemplateLocal::Foreach { name: "item".into(), collection: "item.children".into(), decl_offset: 0 },
        ];
        let preamble = emit_preamble(&locals, false).0;
        assert_eq!(preamble.matches("let item = ").count(), 1);
        // The innermost declaration wins.
        assert!(preamble.contains("let item = __ols_k((item.children));"));
        assert!(!preamble.contains("(outer)[0]"));
    }

    #[test]
    fn build_virtual_offsets_survive_preamble() {
        // With a non-empty preamble, the recorded expression offset must still land exactly on
        // the compiled expression (past the `let` declarations).
        let import_line = "import { Foo } from \"./foo\";";
        let exprs = vec![CollectedExpr {
            template_name: "m.Foo".into(),
            text: "rec.name".into(),
            xml_byte_start: 50,
            locals: vec![TemplateLocal::Foreach {
                name: "rec".into(), collection: "this.records".into(), decl_offset: 0,
            }],
            is_component_tag: false,
            is_ref: false,
            event: None,
            tag: None,
        }];
        let (content, spliced, _decls) = build_virtual(import_line, "Foo", exprs, false);

        assert!(content.contains("let rec = __ols_k((this.records));"));
        assert_eq!(&content[spliced[0].v_byte_start..spliced[0].v_byte_end()], "rec.name");
    }

    #[test]
    fn build_virtual_records_local_decls_pointing_at_virtual_names() {
        // The preamble `let <name>` declarations must be located in the assembled virtual file
        // so a go-to-definition on a local can be routed to its XML declaration.
        let import_line = "import { Foo } from \"./foo\";";
        let exprs = vec![CollectedExpr {
            template_name: "m.Foo".into(),
            text: "greeting".into(),
            xml_byte_start: 200,
            // `greeting` declared at XML offset 42 (the `t-set` value).
            locals: vec![TemplateLocal::Set {
                name: "greeting".into(), value: "'hi'".into(), decl_offset: 42,
            }],
            is_component_tag: false,
            is_ref: false,
            event: None,
            tag: None,
        }];
        let (content, _spliced, decls) = build_virtual(import_line, "Foo", exprs, false);

        assert_eq!(decls.len(), 1);
        let decl = &decls[0];
        // The recorded virtual range slices exactly the `greeting` identifier in `let greeting`.
        assert_eq!(&content[decl.v_byte_start..decl.v_byte_end], "greeting");
        // ...and points back at the XML declaration.
        assert_eq!(decl.xml_byte_start, 42);
        assert_eq!(decl.xml_name_len, "greeting".len());
    }

    #[test]
    fn extract_locals_capture_declaration_offsets() {
        // `t-set` / `t-as` declaration offsets must slice back to the declared name in the XML.
        let xml = r#"<templates><t t-name="m.A"><t t-set="greeting" t-value="'hi'"/><div t-foreach="this.recs" t-as="rec"/></t></templates>"#;
        let document = roxmltree::Document::parse(xml).unwrap();
        let mut out = vec![];
        collect_exprs(document.root_element(), xml, &[], None, &[], &mut out);
        // The `t-as="rec"` expr (the div's t-foreach) exposes `rec` to descendants; grab a
        // local from the tree directly to check its recorded offset.
        let div = document.descendants().find(|n| n.has_attribute("t-foreach")).unwrap();
        let foreach = extract_foreach_local(div, xml).unwrap();
        let off = foreach.decl_offset();
        assert_eq!(&xml[off..off + foreach.name().len()], "rec");

        let tset_node = document.descendants().find(|n| n.has_attribute("t-set")).unwrap();
        let tset = extract_tset_local(tset_node, xml).unwrap();
        let off = tset.decl_offset();
        assert_eq!(&xml[off..off + tset.name().len()], "greeting");
    }

    #[test]
    fn is_vdoc_artifact_drops_synthetic_fn_names_of_any_kind() {
        let content = String::new();
        let doc = OwlVirtualDoc {
            virtual_path: String::new(),
            index: LineIndex::from_source_text(&content),
            real_index: LineIndex::from_source_text(&content),
            content,
            real_path: String::new(),
            shim: None,
            real_content: String::new(),
            exprs: vec![],
            local_decls: vec![],
            class_name: "Foo".to_string(),
            props_doc: None,
            tags: vec![],
        };
        let item = |label: &str, kind| CompletionItem {
            label: label.to_string(),
            kind: Some(kind),
            ..Default::default()
        };
        for kind in [CompletionItemKind::VARIABLE, CompletionItemKind::TEXT, CompletionItemKind::FUNCTION] {
            assert!(doc.is_vdoc_artifact(&item("__ols_m0", kind)));
            assert!(doc.is_vdoc_artifact(&item("__ols_m12", kind)));
        }
        assert!(!doc.is_vdoc_artifact(&item("my_method", CompletionItemKind::VARIABLE)));
        assert!(!doc.is_vdoc_artifact(&item("my_method", CompletionItemKind::TEXT)));
    }
}
