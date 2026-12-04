//! The XML ids that exist without being declared in the data of a module: those a data file or a Python file creates
//! through `ir.model.data._update_xmlids`, those of the `ir.model.data` records a Python file creates, and those of the
//! data files the code of a module loads itself (`convert_file`). Each is kept for the file that gives it, and goes with it.

use std::path::Path;

use crate::constants::{MissingDataSource, OYarn};
use crate::core::entry_point::EntryPoint;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet, PathSanitizer};

/// What one file gives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicSource {
    /// The ids it creates itself.
    pub own: HashSet<OYarn>,
    /// The data files it loads, each with the module that names their ids.
    pub files: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct DynamicXmlIds {
    sources: HashMap<String, (DynamicSource, HashSet<OYarn>)>,
    /// How many sources give each id.
    count: HashMap<OYarn, u32>,
}

impl DynamicXmlIds {
    /// Whether the qualified XML id is given by a file.
    pub fn contains(&self, xml_id: &str) -> bool {
        self.count.contains_key(xml_id)
    }

    /// The files that give the qualified XML id.
    pub fn sources_of(&self, xml_id: &str) -> Vec<String> {
        self.sources.iter().filter(|(_, (_, ids))| ids.contains(xml_id)).map(|(path, _)| path.clone()).collect()
    }

    /// `path` gives `ids`, and nothing else. The ids no file gave before.
    fn replace(&mut self, path: &str, source: DynamicSource, ids: HashSet<OYarn>) -> Vec<OYarn> {
        let before = match self.sources.remove(path) {
            Some((_, before)) => before,
            None => HashSet::default(),
        };
        let mut added = vec![];
        for id in ids.difference(&before) {
            let count = self.count.entry(id.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                added.push(id.clone());
            }
        }
        for id in before.difference(&ids) {
            if let Some(count) = self.count.get_mut(id) {
                *count -= 1;
                if *count == 0 {
                    self.count.remove(id);
                }
            }
        }
        if source != DynamicSource::default() {
            self.sources.insert(path.to_string(), (source, ids));
        }
        added
    }

    /// The file or directory `path` is gone, or read again.
    pub fn forget(&mut self, path: &str) {
        let gone: Vec<String> = self.sources.keys()
            .filter(|source| source.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
            .cloned().collect();
        for source in gone {
            self.replace(&source, DynamicSource::default(), HashSet::default());
        }
    }

    /// The file `path` gives `source`: the files that wait for one of its ids are validated again.
    pub fn set(session: &mut SessionInfo, path: &str, source: DynamicSource) {
        if source == DynamicSource::default() && !session.st().dynamic_xml_ids.sources.contains_key(path) {
            return;
        }
        let mut ids = source.own.clone();
        for (module, file) in source.files.iter() {
            ids.extend(DynamicXmlIds::ids_of_file(session, module, file));
        }
        let added = session.st_mut().dynamic_xml_ids.replace(path, source, ids);
        let Some(main_entry) = session.ep_mgr().main_entry_point() else { return };
        for id in added {
            EntryPoint::search_rebuild_for_data_id(session, main_entry, MissingDataSource::XML_ID(id));
        }
    }

    /// The XML file `path` creates `ids` itself, besides those it gives already.
    pub fn add(session: &mut SessionInfo, path: &str, ids: impl IntoIterator<Item = OYarn>) {
        let mut source = session.st().dynamic_xml_ids.sources.get(path).map(|(source, _)| source.clone()).unwrap_or_default();
        source.own.extend(ids);
        DynamicXmlIds::set(session, path, source);
    }

    /// The content of `path` changed, or it appeared or went away: the files that load it give its ids as they are now.
    pub fn loaded_file_changed(session: &mut SessionInfo, path: &str) {
        let loaders: Vec<(String, DynamicSource)> = session.st().dynamic_xml_ids.sources.iter()
            .filter(|(_, (source, _))| source.files.iter().any(|(_, file)| file == path))
            .map(|(loader, (source, _))| (loader.clone(), source.clone()))
            .collect();
        for (loader, source) in loaders {
            DynamicXmlIds::set(session, &loader, source);
        }
    }

    /// The data files the code of the modules loads, each with the module that names their ids.
    pub fn loaded_files(&self) -> Vec<(String, String)> {
        let mut files: Vec<(String, String)> = self.sources.values().flat_map(|(source, _)| source.files.iter().cloned()).collect();
        files.sort();
        files.dedup();
        files
    }

    /// The module whose code loads the data file `path`, that is no data of a module.
    pub fn loader(session: &SessionInfo, path: &str) -> Option<SourceFileKey> {
        let (module, _) = session.st().dynamic_xml_ids.loaded_files().into_iter().find(|(_, loaded)| loaded == path)?;
        session.sync_odoo.modules.get(module.as_str())?.upgrade(session.st()).map(SourceFileKey::Module)
    }

    /// The text of `file`, as the client has it, else from disk.
    pub fn text_of_file(session: &SessionInfo, file: &str) -> Option<String> {
        let opened = session.file_mgr().get_file_info(file)
            .filter(|&info| session.file_mgr()[info].opened)
            .and_then(|info| session.file_mgr()[info].text_document().map(|document| document.contents().to_string()));
        opened.or_else(|| crate::utils::read_source(file).ok())
    }

    /// The XML ids of `file`, read as the client has it, else from disk.
    fn ids_of_file(session: &SessionInfo, module: &str, file: &str) -> HashSet<OYarn> {
        let Some(content) = DynamicXmlIds::text_of_file(session, file) else { return HashSet::default() };
        let qualified = |id: &str| if id.contains('.') { oyarn!("{}", id) } else { oyarn!("{}.{}", module, id) };
        if Path::new(file).extension().is_some_and(|extension| extension.eq_ignore_ascii_case("csv")) {
            let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(content.as_bytes());
            let Some(column) = reader.headers().ok().and_then(|headers| headers.iter().position(|header| header == "id")) else { return HashSet::default() };
            return reader.records().filter_map(Result::ok)
                .filter_map(|record| record.get(column).filter(|id| !id.is_empty()).map(qualified))
                .collect();
        }
        let Ok(document) = roxmltree::Document::parse(&content) else { return HashSet::default() };
        document.descendants()
            .filter(|node| matches!(node.tag_name().name(), "record" | "template" | "menuitem" | "report" | "act_window" | "asset"))
            .filter_map(|node| node.attribute("id"))
            .map(qualified)
            .collect()
    }

    /// The path of `filename` in the directory `module_path`, as the sources name the files they load.
    pub fn file_of_module(module_path: &str, filename: &str) -> String {
        Path::new(module_path).join(filename).sanitize()
    }
}
