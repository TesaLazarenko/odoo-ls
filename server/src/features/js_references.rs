//! Find-references for JS/OWL symbols, plus the tsserver "reference roots" expansion that
//! keeps those queries complete. Split out of [`crate::features::owl_virtual`], which owns
//! the virtual-document machinery these functions drive. See
//! `server/docs/owl-virtual-docs.md` §5.


use lsp_types::Location;
use ruff_source_file::PositionEncoding;

use crate::core::file_mgr::FileInfoKey;
use crate::core::js_import_graph;
use crate::core::symbols::storage::XmlDataParent;
use crate::core::symbols::symbol_keys::{XmlTemplateKey};
use crate::core::tsserver_bridge::{TsLocation, ts_to_lsp_location};
use crate::features::owl_virtual::{
    MappedRef, OwlVirtualDoc, build_virtual_docs, commit_staged_roots, is_owl_artifact_path,
    is_owl_doc_path, is_owl_shim_path, locate_doc_at_cursor, map_virtual_ref, shim_to_real,
    stage_doc_and_shim,
};
use crate::threads::SessionInfo;

/// Append `loc` unless an equal `Location` is already present (the two query halves can
/// overlap on same-file uses; reference sets are small, linear de-dup is enough).
fn push_unique(locations: &mut Vec<Location>, loc: Location) {
    if !locations.contains(&loc) {
        locations.push(loc);
    }
}

/// A component's virtual doc paired with the XML file it was built from (needed to remap a
/// references hit back onto that template).
pub(crate) struct InheritedDoc {
    pub(crate) doc: OwlVirtualDoc,
    pub(crate) xml_fi: FileInfoKey,
}

/// Ceiling on the transient roots *retained* between queries (expansion roots + open docs).
/// The budget never truncates an answer — a query always expands fully; once the retained
/// set outgrows this, the *next* query drops it first and re-expands (lazy, so the rebuild
/// never lands inside the request the user is waiting on).
const TRANSIENT_ROOT_BUDGET: usize = 1500;

/// Drop the accumulated transient roots once they outgrow [`TRANSIENT_ROOT_BUDGET`]. Must
/// run **before** anything is staged: eviction closes every open virtual doc, including
/// ones the current query is about to use.
fn evict_transient_roots_if_over_budget(session: &mut SessionInfo) {
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut()
        && bridge.transient_root_count() > TRANSIENT_ROOT_BUDGET
    {
        bridge.evict_transient_roots();
    }
}

/// Stage the files that could reference a symbol declared in any of `anchor_files`, so the
/// following `references` query can see them (tsserver's program only ever grows *forward*
/// from its roots). See [`js_import_graph::reference_roots`].
fn stage_reference_roots(session: &mut SessionInfo, anchor_files: &[String]) {
    if session.sync_odoo.tsserver_bridge.is_none() {
        return; // no tsserver (CLI, tests): building the graph would be wasted work
    }
    let roots = js_import_graph::reference_roots(session, anchor_files);
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.stage_transient_roots(&roots);
    }
}

/// Anchor set for reference-root and subclass-doc expansion: the `origin` (cursor's) file —
/// a floor that is never lost, even when the declaring file is outside the import graph —
/// unioned with the declaring file(s), deduped.
fn anchor_files_for(origin: &str, declaring: &[String]) -> Vec<String> {
    let mut out = vec![origin.to_string()];
    for f in declaring {
        if !out.contains(f) {
            out.push(f.clone());
        }
    }
    out
}

/// Keep only real `.js` declaration files, deduped: a `.d.ts` or virtual doc is outside the
/// import graph (the origin floor covers it), and a shim path maps to its real file — the
/// import graph is keyed on real files.
fn declaring_js_files(files: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for f in files {
        let f = if is_owl_shim_path(&f) {
            shim_to_real(&f)
        } else {
            f
        };
        if f.ends_with(".js") && !is_owl_doc_path(&f) && !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// Build and stage (not commit) the virtual docs of every component defined in `anchor_files`
/// and of its transitive subclasses, so a references query on the real member also sees the
/// declaring component's own template uses and the inherited ones. Anchoring at the
/// *declaring* file reaches the cousin case (member in ancestor `A`, cursor in `B`, use in
/// sibling subclass `C`'s template).
fn stage_subclass_docs(session: &mut SessionInfo, anchor_files: &[String], taken: &[&OwlVirtualDoc]) -> Vec<InheritedDoc> {
    let subclasses = session.sync_odoo.component_mgr.subclasses_of_files(session, anchor_files);

    // The anchors' own templates plus the distinct `.js` files defining those subclasses (one
    // file may define several).
    let mut sub_paths: Vec<String> = anchor_files.to_vec();
    for desc in subclasses {
        if !sub_paths.contains(&desc.file_path) {
            sub_paths.push(desc.file_path.clone());
        }
    }
    let mut docs: Vec<InheritedDoc> = vec![];
    for sub_path in sub_paths {
        let Some(sub_fi) = session.file_mgr()
            .get_file_info(&sub_path)
        else {
            continue;
        };
        for mut inherited in virtual_docs_for_js(session, sub_fi) {
            // the same component has the templates of several files (an extension in another module): each file has its document
            let mut variant = 1;
            loop {
                let clash = docs.iter().map(|d| &d.doc).chain(taken.iter().copied()).find(|d| d.virtual_path == inherited.doc.virtual_path);
                match clash {
                    Some(other) if other.same_doc(&inherited.doc) => break,
                    Some(_) => {
                        inherited.doc.with_variant(variant);
                        variant += 1;
                    }
                    None => break,
                }
            }
            if docs.iter().map(|d| &d.doc).chain(taken.iter().copied()).any(|d| d.same_doc(&inherited.doc)) {
                continue;
            }
            if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
                stage_doc_and_shim(bridge, &inherited.doc);
            }
            docs.push(inherited);
        }
    }
    docs
}

/// The virtual docs whose real file is `js_fi`, each paired with the XML `FileInfo` needed
/// to remap hits back onto its template.
fn virtual_docs_for_js(
    session: &mut SessionInfo,
    js_fi: FileInfoKey,
) -> Vec<InheritedDoc> {
    let js_path = session.file_mgr()[js_fi].uri.clone();
    let mut out = vec![];
    for xml_path in xml_files_backing_js(session, &js_path) {
        let Some(xml_fi) = session.file_mgr()
            .get_file_info(&xml_path)
        else {
            continue;
        };
        for doc in build_virtual_docs(session, xml_fi) {
            if doc.real_path == js_path {
                out.push(InheritedDoc {
                    doc,
                    xml_fi,
                });
            }
        }
    }
    out
}

/// Map one hit from a real-member references query (Query A): real results pass through;
/// a hit at a staged doc's path is a template use, remapped onto its XML (non-template doc
/// hits are duplicates of files already in the program, dropped); an unknown virtual path
/// is dropped (leak guard).
fn remap_query_a_hit(
    session: &SessionInfo,
    inherited: &[InheritedDoc],
    encoding: PositionEncoding,
    loc: &TsLocation,
) -> Option<Location> {
    let file = loc.0.as_str();
    // a class copy or the members document: the real place
    if let Some(mapped) = crate::core::js_patches::real_location(session, loc) {
        return mapped.map(|real| ts_to_lsp_location(&real));
    }
    if !is_owl_artifact_path(file) {
        return Some(ts_to_lsp_location(loc));
    }
    let id = inherited.iter().find(|id| id.doc.virtual_path == file)?;
    match map_virtual_ref(session, &id.doc, id.xml_fi, encoding, loc)? {
        MappedRef::Xml(loc) => Some(loc),
        MappedRef::RealJs(_) => None,
    }
}

/// What is staged for a query about the symbol under the cursor of a JS file: the places where it is declared, the copy of the
/// patch that the cursor is in, the places of the members document that stand for it, the docs of the templates (the remap set)
pub(crate) struct StagedJs {
    pub js_path: String,
    pub definitions: Vec<TsLocation>,
    pub copy: Option<String>,
    /// Places of the members document where the member that a patch adds is declared
    pub extra_anchors: Vec<TsLocation>,
    /// The places of `this.x =` of the patch
    pub assigned_hits: Vec<TsLocation>,
    pub remap_docs: Vec<InheritedDoc>,
    pub anchor_files: Vec<String>,
    pub is_class: bool,
}

pub(crate) fn stage_for_js_symbol(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<StagedJs> {
    let encoding = session.sync_odoo.encoding;
    let js_path = session.file_mgr()[file_info].uri.clone();
    // Anchor expansion at the *declaring* file (the real file is already open — one cheap
    // round trip); anchoring at the cursor's file would miss an imported symbol's callers.
    let mut definitions = session.sync_odoo.tsserver_bridge.as_mut()?.get_definition(&js_path, line, character);
    // inside a patch: what the copy knows of the place (`super.load`), and what the patch adds to the class
    let copy = crate::core::js_patches::copy_at_cursor(session, file_info, line, character);
    let cursor_offset = session.file_mgr()[file_info].position_to_offset(line, character, encoding);
    let site = crate::core::js_patches::site_at(session, &js_path, cursor_offset);
    if definitions.is_empty()
        && let Some(copy) = &copy
        && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut()
    {
        bridge.flush_copy_of(&js_path);
        let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, &js_path, line, character);
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            definitions = bridge.get_definition(copy, copy_line, copy_character);
        }
    }
    // a prop that an array names is declared in the props doc: its string is the place, and the file of the class an anchor
    for place in &mut definitions {
        if crate::features::owl_props::is_props_doc_path(&place.0) && let Some(real) = crate::features::owl_props::real_place(session, place) {
            *place = real;
        }
    }
    // the members that patches add are declared in the members document: the references are asked there, and the class of
    // the patch is where the callers are looked for
    let mut extra_anchors: Vec<TsLocation> = vec![];
    let mut extra_files: Vec<String> = vec![];
    let mut assigned_hits: Vec<TsLocation> = vec![];
    let mut sites: Vec<crate::core::js_patches::PatchSite> = vec![];
    for (path, dl, ..) in &definitions {
        if crate::core::js_patches::is_members_doc_path(path) && let Some(found) = crate::core::js_patches::site_of_members_line(session, *dl) {
            sites.push(found);
        }
    }
    if let Some(found) = site {
        sites.push(found);
    }
    for found in sites {
        if let Some(place) = crate::core::js_patches::members_doc_position(session, &found.file, &found.name) {
            extra_anchors.push(place);
        }
        extra_files.extend(found.class_file.clone());
        extra_files.push(found.file.clone());
        assigned_hits.extend(crate::core::js_patches::assigned_places(session, &found));
    }
    // TypeScript may not have the file in its program yet (nothing is staged so far): the cursor on the name of a class of the index is enough
    let on_class_name = session.file_mgr()[file_info].text_document().is_some_and(|_| {
        let at = session.file_mgr()[file_info].position_to_offset(line, character, encoding);
        session.sync_odoo.component_mgr.components_in_file(&js_path).any(|descriptor| {
            let start = descriptor.class_name_byte as usize;
            (start..=start + descriptor.class_name.len()).contains(&at)
        })
    });
    let is_class = on_class_name || is_component_class(session, &definitions);
    let definitions_kept = definitions.clone();
    let declaring = declaring_js_files(definitions.into_iter().map(|(f, ..)| f).chain(extra_files));
    let anchor_files = anchor_files_for(&js_path, &declaring);

    // Evict before staging: eviction closes open virtual docs, including ones staged below.
    evict_transient_roots_if_over_budget(session);
    let own_docs = virtual_docs_for_js(session, file_info);
    let inherited = stage_subclass_docs(session, &anchor_files, &own_docs.iter().map(|d| &d.doc).collect::<Vec<_>>());
    for InheritedDoc { doc, .. } in own_docs.iter() {
        stage_doc_and_shim(session.sync_odoo.tsserver_bridge.as_mut()?, doc);
    }
    stage_reference_roots(session, &anchor_files);
    commit_staged_roots(session);

    // Query A's remap set: the component's own doc(s) plus every subclass doc.
    let mut remap_docs = inherited;
    remap_docs.extend(own_docs);
    Some(StagedJs { js_path, definitions: definitions_kept, copy, extra_anchors, assigned_hits, remap_docs, anchor_files, is_class })
}


/// Find-references with the cursor in a JS file (`references.rs` routes every JS query here). One `references` on the real symbol,
/// over the reference roots expanded at its declaring file, answers the JS side and the template uses (remapped onto their XML).
/// `None` without a tsserver bridge or when nothing references the symbol. See `server/docs/owl-virtual-docs.md` section 5.
pub fn references_js_owl(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<Vec<Location>> {
    // the patches of the files that are not open hold places of the member too
    crate::core::js_patches::need_all_copies(session);
    let encoding = session.sync_odoo.encoding;
    let StagedJs { js_path, copy, extra_anchors, assigned_hits, remap_docs, is_class, .. } = stage_for_js_symbol(session, file_info, line, character)?;
    let mut locations: Vec<Location> = vec![];
    let mut raw_a = {
        session
            .sync_odoo
            .tsserver_bridge
            .as_mut()?
            .get_references(&js_path, line, character)
    };
    // the copy of the patch asks the same place: it sees `super.load` and the overridden method of the class
    if let Some(copy) = &copy
        && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut()
    {
        bridge.flush_copy_of(&js_path);
        let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, &js_path, line, character);
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            raw_a.extend(bridge.get_references(copy, copy_line, copy_character));
        }
    }
    for (path, al, ac, ..) in &extra_anchors {
        if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
            raw_a.extend(bridge.get_references(path, *al, *ac));
        }
    }
    // the places of `this.x =` are uses that the members document does not see: the anchors are their own hits
    for hit in &assigned_hits {
        push_unique(&mut locations, ts_to_lsp_location(hit));
    }
    for hit in &raw_a {
        if let Some(loc) = remap_query_a_hit(session, &remap_docs, encoding, hit) {
            push_unique(&mut locations, loc);
        }
    }

    // Query B — shim-backed own components only: query the shared shim at the cursor (its
    // prefix is byte-identical to the real file, so the position addresses the same
    // declaration) and remap each hit through whichever own doc or shim owns it.
    let own_shim = remap_docs
        .iter()
        .filter(|d| d.doc.real_path == js_path)
        .find_map(|d| d.doc.shim.as_ref().map(|s| s.path.clone()));
    if let Some(shim_path) = own_shim {
        let raw_b = {
            session
                .sync_odoo
                .tsserver_bridge
                .as_mut()?
                .get_references(&shim_path, line, character)
        };
        for hit in &raw_b {
            for d in remap_docs.iter().filter(|d| d.doc.real_path == js_path) {
                if let Some(MappedRef::Xml(loc) | MappedRef::RealJs(loc)) =
                    map_virtual_ref(session, &d.doc, d.xml_fi, encoding, hit)
                {
                    push_unique(&mut locations, loc);
                    break;
                }
            }
        }
    }

    // The class of a component: its tags in the templates, through the maps `components` of the classes that hold it
    if is_class {
        for loc in tag_references(session, &raw_a) {
            push_unique(&mut locations, loc);
        }
    }

    if locations.is_empty() {
        None
    } else {
        Some(locations)
    }
}

/// Whether one of the definitions is a component class (a class of the index is declared at its name, or a range that holds it).
fn is_component_class(session: &mut SessionInfo, definitions: &[TsLocation]) -> bool {
    for (file, sl, sc, el, ec) in definitions {
        let file = if is_owl_shim_path(file) { shim_to_real(file) } else { file.clone() };
        if is_owl_artifact_path(&file) {
            continue;
        }
        let Some(text) = crate::features::owl_virtual::read_real_js(session, &file) else { continue };
        let index = ruff_source_file::LineIndex::from_source_text(&text);
        let start = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, *sl, *sc, PositionEncoding::Utf16);
        let end = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, *el, *ec, PositionEncoding::Utf16);
        if session.sync_odoo.component_mgr.components_in_file(&file).any(|descriptor| (start..=end).contains(&(descriptor.class_name_byte as usize))) {
            return true;
        }
    }
    false
}

/// The tags of a component class in the templates, in the files that nobody opened too: the entries of the maps `components` that the
/// references of the class (`hits`, as TypeScript gave them) are in say under which names (the tags) a component has it. The names pass
/// to the subclasses that read the map they inherit, and to the maps that spread another one in. Then the templates of those components
/// (and the ones they call that no component names) are searched for the tags of those names: XML parses only, no doc is staged.
fn tag_references(session: &mut SessionInfo, hits: &[TsLocation]) -> Vec<Location> {
    let encoding = session.sync_odoo.encoding;
    // (the class of the component: file and byte of its name, the key)
    let mut pairs: Vec<(String, u32, String)> = vec![];
    for (file, sl, sc, ..) in hits {
        let file = if is_owl_shim_path(file) { shim_to_real(file) } else { file.clone() };
        if is_owl_artifact_path(&file) {
            continue;
        }
        let Some(text) = crate::features::owl_virtual::read_real_js(session, &file) else { continue };
        let index = ruff_source_file::LineIndex::from_source_text(&text);
        let at = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, *sl, *sc, PositionEncoding::Utf16);
        for descriptor in session.sync_odoo.component_mgr.components_in_file(&file) {
            for (key, range) in &descriptor.component_map.entries {
                if (usize::from(range.start())..=usize::from(range.end())).contains(&at) {
                    let pair = (file.clone(), descriptor.class_name_byte, key.to_string());
                    if !pairs.contains(&pair) {
                        pairs.push(pair);
                    }
                }
            }
        }
    }
    // the maps that a file gives to a class it imports (`patch(Imported, { components })`)
    for (file, sl, sc, ..) in hits {
        let file = if is_owl_shim_path(file) { shim_to_real(file) } else { file.clone() };
        let Some(text) = crate::features::owl_virtual::read_real_js(session, &file) else { continue };
        let index = ruff_source_file::LineIndex::from_source_text(&text);
        let at = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, *sl, *sc, PositionEncoding::Utf16);
        let targets = session.sync_odoo.component_mgr.foreign_entry_at(session, &file, at);
        for (target, key) in targets {
            let Some(descriptor) = session.sync_odoo.component_mgr.descriptor(target) else { continue };
            let pair = (descriptor.file_path.clone(), descriptor.class_name_byte, key);
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    // the names pass on
    let mut index = 0;
    while index < pairs.len() && pairs.len() < MAX_PAIRS {
        let (file, byte, key) = pairs[index].clone();
        index += 1;
        let Some(holder) = session.sync_odoo.component_mgr.components_in_file(&file).find(|descriptor| descriptor.class_name_byte == byte).cloned() else { continue };
        let mut found = vec![];
        for other in session.sync_odoo.component_mgr.iter_components() {
            let inherits = session
                .sync_odoo
                .component_mgr
                .get_super(session, other)
                .is_some_and(|parent| parent.file_path == holder.file_path && parent.class_name_byte == holder.class_name_byte);
            // the class that is spread is the holder: the one of the file of `other`, or the one its import names
            let spreads = other.component_map.spreads.iter().any(|name| {
                name.as_str() == holder.class_name
                    && match other.component_map.spread_imports.iter().find(|(spread, _)| spread == name) {
                        Some((_, source)) => crate::core::js_import_graph::resolve_import_specifier(session, &source.specifier, &other.file_path).is_some_and(|path| path == holder.file_path),
                        None => other.file_path == holder.file_path,
                    }
            });
            let shadows = other.component_map.entries.iter().any(|(own, _)| own.as_str() == key);
            if (inherits && !other.component_map.own || spreads) && !shadows {
                found.push((other.file_path.clone(), other.class_name_byte, key.clone()));
            }
        }
        for pair in found {
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    // the templates of those components
    let mut wanted: Vec<(String, String)> = vec![];
    let mut names: crate::utils::HashSet<String> = crate::utils::HashSet::default();
    for (file, byte, key) in &pairs {
        let templates: Vec<String> = session
            .sync_odoo
            .component_mgr
            .components_in_file(file)
            .filter(|descriptor| descriptor.class_name_byte == *byte)
            .flat_map(|descriptor| descriptor.template.as_ref().map(|template| template.t_name.clone()).into_iter().chain(descriptor.static_templates.iter().cloned()))
            .collect();
        for name in crate::features::owl_callers::closure_names(session, &templates) {
            names.insert(name.clone());
            wanted.push((name, key.clone()));
        }
    }
    if wanted.is_empty() {
        return vec![];
    }
    // the files of those templates
    let mut files: Vec<String> = vec![];
    for (_, template) in session.st().iter_xml_templates() {
        let XmlDataParent::XmlFile(xml_file) = template.parent() else { continue };
        let Some(name) = template.t_name.as_ref().or(template.t_inherit.as_ref()).map(|(name, _)| name.as_str()) else { continue };
        if names.contains(name) {
            let path = session.st()[xml_file].path.clone();
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    let mut locations = vec![];
    for path in files {
        let Some(xml) = crate::features::owl_callers::read_xml(session, &path) else { continue };
        let mut buffer = String::new();
        let Some(tree) = crate::features::xml_repair::parse(&xml, &mut buffer) else { continue };
        for node in tree.document.descendants().filter(|node| node.is_element()) {
            let tag = node.tag_name().name();
            if !wanted.iter().any(|(template, key)| key == tag && node.ancestors().any(|ancestor| crate::features::owl_xml_utils::template_name_of(ancestor) == Some(template.as_str()))) {
                continue;
            }
            let start = node.range().start + 1;
            if xml.get(start..start + tag.len()) != Some(tag) {
                continue;
            }
            let range = crate::features::owl_virtual::byte_range_to_lsp_range(&xml, start..start + tag.len(), encoding);
            push_unique(&mut locations, Location { uri: crate::core::file_mgr::FileMgr::pathname2uri(&path), range });
        }
    }
    locations
}

/// Find-references of the component under the cursor in a tag name of an XML template (the opening tag, or the closing one): those of its class
/// (see [`references_js_owl`]). `None` when the cursor is not on a tag of a component that is a class of the index.
pub fn references_xml_tag(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
    let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, line, character)?;
    if !doc.is_tag_at(xml_byte) {
        return None;
    }
    let (v_line, v_char) = doc.cursor_ts_pos(xml_byte)?;
    {
        let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
        stage_doc_and_shim(bridge, &doc);
        bridge.commit_staged_roots();
    }
    let definitions = session.sync_odoo.tsserver_bridge.as_mut()?.get_type_definition(&doc.virtual_path, v_line, v_char);
    for (file, sl, sc, el, ec) in definitions {
        let file = if is_owl_shim_path(&file) { shim_to_real(&file) } else { file };
        if is_owl_artifact_path(&file) {
            continue;
        }
        let Some(text) = crate::features::owl_virtual::read_real_js(session, &file) else { continue };
        let index = ruff_source_file::LineIndex::from_source_text(&text);
        let start = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, sl, sc, PositionEncoding::Utf16);
        let end = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, el, ec, PositionEncoding::Utf16);
        let Some(byte) = session.sync_odoo.component_mgr.components_in_file(&file).map(|descriptor| descriptor.class_name_byte as usize).find(|byte| (start..=end).contains(byte)) else { continue };
        let at = crate::core::file_mgr::offset_to_position_with_line_index(&index, &text, byte, PositionEncoding::Utf16);
        let Some(js_fi) = session.file_mgr().get_file_info(&file) else { continue };
        return references_js_owl(session, js_fi, at.line, at.character);
    }
    None
}

/// Pairs of the name of a tag and the class that holds it that are followed: more are not
const MAX_PAIRS: usize = 256;

/// What is staged for a query about the member under the cursor of an XML template
pub(crate) struct StagedXml {
    pub doc: OwlVirtualDoc,
    pub v_line: u32,
    pub v_char: u32,
    /// Where the member is declared: `(file, line, character)`; empty for a local of the template
    pub anchors: Vec<(String, u32, u32)>,
    pub assigned_hits: Vec<TsLocation>,
    /// The docs of the subclasses and of other files of templates of the component
    pub inherited: Vec<InheritedDoc>,
    pub anchor_files: Vec<String>,
    /// The definition came back to the document itself: a local of the template (`t-set`, `t-as`)
    pub local: bool,
}

pub(crate) fn stage_for_xml_member(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<StagedXml> {
    // Evict before staging: eviction closes open virtual docs, including the cursor's own.
    evict_transient_roots_if_over_budget(session);
    let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, line, character)?;
    let (v_line, v_char) = doc.cursor_ts_pos(xml_byte)?;
    let origin_real_path = doc.real_path.clone();

    // Commit #1 — the cursor's doc alone, so the `definition` below can resolve the member.
    // The result drives root/subclass anchoring, hence the second commit further down.
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        stage_doc_and_shim(bridge, &doc);
        bridge.commit_staged_roots();
    }

    // Resolve the member's real declaration; the result is both the Query A anchors and —
    // filtered to real `.js` — the declaring files for expansion.
    let raw_def = {
        let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
        bridge.get_definition(&doc.virtual_path, v_line, v_char)
    };
    let mut anchors: Vec<(String, u32, u32)> = vec![];
    let mut local = false;
    for (file, sl, sc, _el, _ec) in raw_def {
        // A result landing back in the doc (a local's `let`, the wrapper) is never a member
        // anchor; a shim result maps to the real file so Query A binds the real member (the
        // shim's byte-identical prefix keeps the position valid).
        if file == doc.virtual_path {
            local = true;
            continue;
        }
        let file = if is_owl_shim_path(&file) {
            shim_to_real(&file)
        } else {
            file
        };
        anchors.push((file, sl, sc));
    }

    // Commit #2 — subclass docs + reference roots, anchored at declaring ∪ origin.
    // a member that a patch adds: declared in the members document; its class is where the callers are, and the patch has the
    // places of `this.x =`
    let mut extra_files: Vec<String> = vec![];
    let mut assigned_hits: Vec<TsLocation> = vec![];
    for (file, line, _) in &anchors {
        if crate::core::js_patches::is_members_doc_path(file) && let Some(found) = crate::core::js_patches::site_of_members_line(session, *line) {
            extra_files.extend(found.class_file.clone());
            extra_files.push(found.file.clone());
            assigned_hits.extend(crate::core::js_patches::assigned_places(session, &found));
        }
    }
    let declaring = declaring_js_files(anchors.iter().map(|(f, _, _)| f.clone()).chain(extra_files));
    let anchor_files = anchor_files_for(&origin_real_path, &declaring);
    let inherited = stage_subclass_docs(session, &anchor_files, &[&doc]);
    stage_reference_roots(session, &anchor_files);
    commit_staged_roots(session);
    Some(StagedXml { doc, v_line, v_char, anchors, assigned_hits, inherited, anchor_files, local })
}

/// Find-references for a `this.member` under the cursor in an XML OWL template: the symmetric counterpart of
/// [`references_js_owl`]. The member's real declaration is first resolved via `definition` against the cursor's doc, then Query A and
/// Query B run as in the JS-origin case. `None` when there is no bridge, no expression at the cursor, or no references.
pub fn references_xml_owl_member(
    session: &mut SessionInfo,
    file_info: FileInfoKey,
    line: u32,
    character: u32,
) -> Option<Vec<Location>> {
    crate::core::js_patches::need_all_copies(session);
    let encoding = session.sync_odoo.encoding;
    let StagedXml { doc, v_line, v_char, anchors, assigned_hits, inherited, .. } = stage_for_xml_member(session, file_info, line, character)?;

    let mut collected: Vec<Location> = vec![];
    for hit in &assigned_hits {
        push_unique(&mut collected, ts_to_lsp_location(hit));
    }

    // Query A's remap set: subclass docs + the cursor's own doc.
    let mut remap_docs = inherited;
    remap_docs.push(InheritedDoc {
        doc,
        xml_fi: file_info,
    });

    // Query A — cross-file JS callers + own/subclass-template references, over each anchor.
    for (path, al, ac) in &anchors {
        let raw_a = {
            let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
            bridge.get_references(path, *al, *ac)
        };
        for hit in &raw_a {
            if let Some(loc) = remap_query_a_hit(session, &remap_docs, encoding, hit) {
                push_unique(&mut collected, loc);
            }
        }
    }

    // Query B — the cursor's own doc, only when shim-backed (its `this.member` is then a
    // symbol distinct from the real member, invisible to Query A).
    let own = remap_docs.last().expect("just pushed the cursor's own doc");
    if own.doc.shim.is_some() {
        let raw_b = {
            let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
            bridge.get_references(&own.doc.virtual_path, v_line, v_char)
        };
        for hit in &raw_b {
            match map_virtual_ref(session, &own.doc, own.xml_fi, encoding, hit) {
                Some(MappedRef::Xml(loc)) | Some(MappedRef::RealJs(loc)) => {
                    push_unique(&mut collected, loc)
                }
                None => {}
            }
        }
    }

    if collected.is_empty() {
        None
    } else {
        Some(collected)
    }
}

/// Distinct paths of XML files declaring (via `<t t-name>`) a template used by a component
/// of this `.js` file: `static template` refs → `js_templates` → each symbol's parent file.
pub(crate) fn xml_files_backing_js(
    session: &mut SessionInfo,
    js_path: &str,
) -> Vec<String> {
    let template_names: Vec<String> = session.sync_odoo.component_mgr.template_refs_by_file(js_path)
        .map(|template_ref| template_ref.t_name.clone())
        .collect();

    let mut paths: Vec<String> = vec![];
    for name in template_names {
        // Collect the valid keys first, releasing the table borrows before indexing again.
        let Some(keys) = session.sync_odoo.js_templates.get(&name).map(|templates| {
            templates
                .iter_valid(&session.sync_odoo.symbol_table)
                .collect::<Vec<XmlTemplateKey>>()
        }) else {
            continue;
        };
        for key in keys {
            let XmlDataParent::XmlFile(xml_file) = session.st()[key].parent() else {
                continue;
            };
            let path = session.st()[xml_file].path.clone();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    // The extensions of those templates (`t-inherit`, in the module of a patch too) are typed by the component as well
    let wanted: Vec<String> = template_names_of(session, js_path);
    for (_, template) in session.st().iter_xml_templates() {
        let XmlDataParent::XmlFile(xml_file) = template.parent() else { continue };
        let Some((inherited, _)) = template.t_inherit.as_ref() else { continue };
        if wanted.iter().any(|name| name.as_str() == inherited.as_str()) {
            let path = session.st()[xml_file].path.clone();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    // The templates they call that no component names are typed by the component (C6), so their files hold uses too
    called_template_files(session, &template_names_of(session, js_path), &mut paths);
    paths
}

/// The names of the templates of the components of `js_path`.
fn template_names_of(session: &SessionInfo, js_path: &str) -> Vec<String> {
    session.sync_odoo.component_mgr.template_refs_by_file(js_path).map(|template_ref| template_ref.t_name.clone()).collect()
}

/// Add to `paths` the files of the templates that `names` call, and those call, that no component names (bounded as C6 is).
fn called_template_files(session: &SessionInfo, names: &[String], paths: &mut Vec<String>) {
    use crate::features::owl_callers::{MAX_DEPTH, MAX_TEMPLATES};
    if names.is_empty() {
        return;
    }
    // one pass over the templates: name -> (file, the names it calls)
    let mut by_name: crate::utils::HashMap<String, Vec<(String, Vec<String>)>> = crate::utils::HashMap::default();
    for (_, template) in session.st().iter_xml_templates() {
        let XmlDataParent::XmlFile(xml_file) = template.parent() else { continue };
        let Some(name) = template.t_name.as_ref().or(template.t_inherit.as_ref()).map(|(name, _)| name.to_string()) else { continue };
        let calls = template.t_calls.iter().map(|(called, _)| called.to_string()).collect();
        by_name.entry(name).or_default().push((session.st()[xml_file].path.clone(), calls));
    }
    let mut seen: crate::utils::HashSet<String> = names.iter().cloned().collect();
    let mut frontier: Vec<String> = names.to_vec();
    for _ in 0..MAX_DEPTH {
        let mut next = vec![];
        for name in &frontier {
            for (_, calls) in by_name.get(name).into_iter().flatten() {
                for called in calls {
                    if seen.len() >= MAX_TEMPLATES || session.sync_odoo.component_mgr.key_for_template(session, called).is_some() || !seen.insert(called.clone()) {
                        continue;
                    }
                    for (path, _) in by_name.get(called).into_iter().flatten() {
                        if !paths.contains(path) {
                            paths.push(path.clone());
                        }
                    }
                    next.push(called.clone());
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::file_mgr::FileMgr;
    use lsp_types::{Position, Range};

    #[test]
    fn declaring_js_files_keeps_only_real_js_declarations() {
        let files = declaring_js_files([
            "/a/base.js".to_string(),                // real .js — kept
            "/a/base.js".to_string(),                // duplicate — dropped
            "/lib/owl/owl.d.ts".to_string(), // .d.ts (e.g. Owl Component) — outside the graph
            "/a/types.ts".to_string(),       // .ts — origin floor covers it
            "/a/foo.Foo.__ols_owl__.js".to_string(), // a virtual doc — never a declaring file
            "/a/child.__ols_shim__.js".to_string(), // a shim → its real file is the declaring one
        ]);
        assert_eq!(
            files,
            vec!["/a/base.js".to_string(), "/a/child.js".to_string()]
        );
    }

    #[test]
    fn anchor_files_for_unions_origin_first_and_dedups() {
        // Origin is always present and listed first (the floor), declaring files follow, deduped.
        assert_eq!(
            anchor_files_for(
                "/a/cursor.js",
                &["/a/base.js".to_string(), "/a/cursor.js".to_string()]
            ),
            vec!["/a/cursor.js".to_string(), "/a/base.js".to_string()],
        );
        // Same-file declaration (the common case) collapses to just the origin — a no-op.
        assert_eq!(
            anchor_files_for("/a/cursor.js", &["/a/cursor.js".to_string()]),
            vec!["/a/cursor.js".to_string()],
        );
        // No declaration resolved falls back to the origin roots (current behaviour).
        assert_eq!(
            anchor_files_for("/a/cursor.js", &[]),
            vec!["/a/cursor.js".to_string()]
        );
    }

    #[test]
    fn push_unique_drops_exact_duplicates_only() {
        let loc = |uri: &str, l: u32| Location {
            uri: FileMgr::pathname2uri(uri),
            range: Range {
                start: Position {
                    line: l,
                    character: 0,
                },
                end: Position {
                    line: l,
                    character: 4,
                },
            },
        };
        let mut v = vec![];
        push_unique(&mut v, loc("/a.js", 1));
        push_unique(&mut v, loc("/a.js", 1)); // exact duplicate — dropped (Query A/B overlap)
        push_unique(&mut v, loc("/a.js", 2)); // different range — kept
        push_unique(&mut v, loc("/b.xml", 1)); // different uri — kept
        assert_eq!(v.len(), 3);
    }
}
