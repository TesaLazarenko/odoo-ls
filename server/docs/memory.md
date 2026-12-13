# Memory model of the server

This fork targets several editors open at once, each with its own OdooLS process on a
large project (Odoo Community + Enterprise + many custom modules), on a machine with
about 8 GB of free RAM. The rule it follows: **only data that is used often or was used
recently lives in RAM; the bulk lives on disk and is reloaded on demand.**

## Tiers

| Data | Where it lives | Reloaded from | Config |
|---|---|---|---|
| Symbol table (classes, functions, variables, models, XML ids…) of the **loaded** modules | RAM, compacted after each build phase | — | — |
| Parsed Python ASTs and source texts of files **not open** in the editor, and the texts of XML/CSV/JS files (their symbols stay) | RAM, one bounded LRU cache | the source file (re-read, and re-parse for Python, deterministic) | `ast_cache_size` (MB, default 128, 0 = unbounded) |
| ASTs/texts of files **open** in the editor | RAM, never evicted (their content comes from the editor) | — | — |
| Modules that the workspace does **not** need | disk only, described by the persistent module index | loaded on demand (referenced by the workspace code: a model, a member of a model, an XML id, a template, a JS module; import, new dependency, file opened, workspace folder added, `auto_install` triggered) | `modules_scope = "dependencies"` (default) |
| Module index (manifests: `depends`, `auto_install`, `countries`; per model class: its model, also named by a constant (`_name = NAME`, imported from another module too), the parent models it adds (`_inherit`, `_inherits`), the names of its members; the template names of the XML files) | disk: `<cache dir>/<hash of addons paths>.json`, the cache dir being `<user cache dir>/odoo-ls/module-index` (`SyncOdoo::module_index_cache_dir`; the tests use none or a temporary one), revalidated per module from file sizes and mtimes (and of the files of other modules a constant was read from); not written into the user cache when an addons path is in the temp dir; index files unused for 60 days or beyond the 16 most recent are removed | rescanned for changed modules only; a module created or changed on disk while the server runs is rescanned at once | built when `modules_scope = "dependencies"` (default) |

### Why the cold tier of ASTs is the source file, not a serialized AST

The source is the most compact serialization of an AST. On Odoo 20.0 the 62.5 MB of Python
source parse into 582 MB of `IndexedModule` (ruff 0.17: nodes, 9.7 M tokens of 12 bytes,
7.5 M node-index entries of 16 bytes), i.e. ~9.3 bytes of AST per byte of source. A
serialized-AST disk cache would be several times larger on disk than the sources and
would still have to rebuild all the pointers on load; ruff parses the whole of Odoo in
about a second. Re-parsing is also what the server already did with `file_cache = false`.

### An eviction is not a change

An evicted file keeps the hash of the content it was indexed with: `didOpen` or a file watcher event
with the same content is not a change (its symbols are not unloaded and rebuilt), while a change made
on disk during the eviction still is, even if a feature reloaded the file in between. Its text is read
through `FileInfo::text_document`, which reloads it from disk, so no reader finds it missing; a file
open in the editor is never evicted.

### What a module-level disk tier buys

A typical custom project depends on a fraction of the addons paths: the dependency closure
of `sale` is 23 modules out of the 669 of Odoo 20.0 Community. With
`modules_scope = "dependencies"` only that closure (plus the `auto_install` modules it
triggers) is loaded; the rest stays on disk. The module index keeps what the server must
know about the unloaded modules:

- which modules exist and what they depend on, to compute the closure without loading them;
- which module declares a model, and which module adds a member (field, method) to a model,
  directly or through a parent model it adds, so that a reference from the workspace code to
  them loads that module (below);
- where each model is declared (file and line), so that workspace symbols (`"crm.lead"`) and
  model name completion (`env['crm.`, "require crm") also list the models of unloaded modules.

Modules outside the closure are loaded when needed, without a restart:

- a module that the workspace code references: every check whose answer depends on what is
  loaded ("does this model, module, XML id, template or member exist anywhere?") asks
  `SyncOdoo::defer_to_unloaded` before it reports that something is not found. If a module of
  the index that is not loaded provides it, the check reports nothing yet, the module is loaded
  once the build queues are empty (`SyncOdoo::load_on_demand`, called by `process_rebuilds`),
  and the file is built again from the step of the check, with the symbols of that module.
  The index only says which module to load: if it is wrong (a file that is not imported, a
  `_name` that is not a literal), the module is loaded, provides nothing, and the check reports
  what it reports with `"all"`. A read-only request (hover, completion, definition, references,
  workspace symbols) never loads a module;
- a module that becomes a dependency (manifest edit) or that is imported (`odoo.addons.x`) is
  created on the fly, as upstream (`create_module_from_name`);
- opening a file of an unloaded module (`handle_did_open`, also for the files opened while
  indexing) loads that module, so the file gets its module context instead of becoming a
  custom entry point;
- a folder added to the workspace (`didChangeWorkspaceFolders`) loads the closure of its
  modules;
- after any of these, the `auto_install` modules that the loaded set now triggers are loaded
  too, in the same rebuild (`SyncOdoo::load_triggered_auto_install`, from `load_on_demand`):
  adding `crm` to the dependencies of a module that depends on `sale` loads `sale_crm`, as Odoo
  would install it. The modules created while indexing (by an import) are counted too, so a
  fresh start loads what a long session loads.

A module directory that appears under an addons path while the server runs is indexed, and
loaded only if Odoo would install it with the workspace: it lies in a workspace folder, a loaded
module needs it, or the workspace code references it already. Otherwise the files that miss one
of its models look for it again, and load it if they really reference it. A file created,
changed or deleted in a module that is not loaded updates the index at once.

When the closure shrinks (a dependency removed from a manifest, as the editor has it; a workspace
folder removed; a workspace module deleted), the loaded modules outside the new closure are
unloaded, like deleted directories, except those with a file open; the files that use their models
validate again, and load on demand the ones the workspace code still references. What stays loaded
is then what a start with this workspace loads (`SyncOdoo::unload_unneeded_modules`; steps
`removed_dependency_is_unloaded`, `removed_workspace_folder_unloads_its_modules` of
`test_modules_scope_dependencies`).

Rules of the closure, as Odoo installs modules: `depends`, recursively, plus `base`; then the
modules whose `auto_install` trigger (all their `depends`, or the listed modules) is in the
set, repeated until stable. From Odoo 18.0, localizations (a non-empty `countries` key) are not
followed: Odoo auto-installs them only for a company of one of these countries (17.0 does not look
at `countries`). Without that rule the three custom modules below pulled 247 modules instead of 80.
The roots are the modules of the addons paths that lie in a workspace folder. Own modules next to
Odoo in one folder (`project/odoo` and `project/custom`, with `project` as the workspace): the
modules of Odoo itself (under `odoo_path`) are not roots, only dependencies of the others
(`test_modules_scope_own_modules_next_to_odoo`). When the roots need every module of the addons
paths, or there is none (the workspace is Odoo itself, or a single file), everything is loaded,
and the log says so ("N of M modules" otherwise).

What changes for diagnostics: nothing for the files of the workspace. They get the diagnostics
they get with `"all"` (same codes, ranges and messages), by construction: what a check needs from
an unloaded module is loaded before the check reports. `test_modules_scope_identity` checks it on
one fixture in both modes, at startup, after a history of events (a file of an unloaded module
opened, modules created on disk outside the scope) and after a restart, with a table of the
expected diagnostics per case. The checks that ask the index: unknown model (`env[...]`,
`_inherit`, comodel, `@api.returns`, XML record and view model, CSV file and manifest data file
named after a model), unknown module (`env.ref`, `ref=`, CSV XML ids, menu `parent`/`action`/`groups`,
`groups=` of a field, backend `t-call`, `id="module.x"` overrides, JS `@module/...` imports),
templates (frontend `t-call`, OWL `static template`, duplicate template names) and members only
defined through a module outside the dependencies (OLS03028, which names the first of these modules
by name in both modes; every module adding the member, or linking a model that has it, is loaded).
Templates are attributed by the index of the template names, whatever their prefix. The price: the
modules the workspace code
references outside its dependencies are loaded (each such reference is a diagnostic about a missing
dependency, which the user fixes by adding it).

What changes for features: Find References first loads the unloaded modules whose Python, XML or
CSV files spell the name of the target (its name, the model of a class, the XML id, the module):
exactly the files `"all"` would search, as a reference spells its target. This costs the memory of
these modules until the server restarts (a common name loads most of the addons paths). For a
Python symbol of a module, only the modules that can use it are read: those that depend on its
module, or whose Python files import it (`odoo.addons.<module>`, recorded in the index), directly
or through another module; and, unless it is a model, a field or a method of a model, only the
modules inside the workspace folders, as a file out of them is not searched for such a symbol. A
symbol in no module (Odoo itself, a library: `odoo.tools.float_compare`, `UserError`) can be used
by any module, and the same holds: only the modules inside the workspace folders that spell its
name are read, unless it is a model. So
a search on a class or a function of a project usually loads nothing, while a target declared in
`base` still loads the modules that spell its name. For a function or a variable, the name counts
as a whole word only (`vat` is not spelled by `private`), and the `auto_install` modules that the
loaded modules trigger, which do not spell it, are loaded by the rebuild that follows the answer.
A class is also referenced without the name of its model (`env.ref('base.be')`): for it, a name
inside a longer word counts and the `auto_install` modules are loaded before the search, as such
references were found in the modules loaded this way. For a model, a field or a method of a model,
the answer does not wait for the validation of the modules loaded, which the rebuild that follows
does: the search does not need the dependencies that the validation records, it reads the Python
files that spell the method, and for a model those that name it in a string or call `ref(`. Go to
definition and hover resolve within the dependencies of the file's module, which are loaded in both
modes; in a file of no module (a script), the models it names are loaded. In a JS file, the
modules whose frontend files (JS, XML) spell the identifier are loaded before `tsserver` searches,
and so are those spelling a template name before its uses are searched. Workspace symbols and model
name completion also list the models of unloaded modules.

## Results

Odoo 20.0 Community, `odoo_ls_server --parse` (release build), median of 3 runs, peak RSS from
`/usr/bin/time -v`. "Before" is the integration branch before the memory work (commit
`[FIX] server: run the tests on the sources of Odoo 18.0`). "This fork" was measured on the working
tree of the integration branch, so it also has the generic types and the decorators of the later
commits; rows marked † come from the earlier measurement of the same day and were not repeated.

| Scenario | Version | Peak RSS | Time |
|---|---|---:|---:|
| Whole Odoo as workspace | before † | 1632 MiB | 10.6 s |
| Whole Odoo as workspace | this fork, `modules_scope = "all"`, 64 MB cache | 809 MiB | 13.8 s |
| Whole Odoo as workspace | this fork, defaults (`dependencies`: every module is in the workspace, so all are loaded) | 815 MiB | 13.7 s |
| Whole Odoo as workspace | this fork, `ast_cache_size = 0` † | 1459 MiB | 11.3 s |
| `sale` as workspace over all of Odoo | before † | 1602 MiB | 10.1 s |
| `sale` as workspace over all of Odoo | this fork, `modules_scope = "all"`, 64 MB cache | 796 MiB | 13.1 s |
| `sale` as workspace over all of Odoo | this fork, `modules_scope = "all"`, `ast_cache_size = 0` † | 1428 MiB | 10.8 s |
| `sale` as workspace over all of Odoo | this fork, defaults (`dependencies`, 64 MB cache): 62 of 669 modules | 490 MiB | 4.1 s |
| a module depending on `sale` that references `crm`, `sale_crm` and a module of another addons path | this fork, `modules_scope = "all"` | 796 MiB | 13.2 s |
| same | this fork, defaults: 57 modules in the closure, 3 loaded on reference and 11 `auto_install` modules they trigger (76 of 671) | 495 MiB | 4.4 s |

The rows marked "64 MB cache" were measured when the default `ast_cache_size` was 64; the default is now 128, so
they are not numbers for the current default.

The 64 MB cache costs about a quarter more time when all of Odoo is loaded: the ASTs evicted after
the build of a module are parsed again for its validation.

Diagnostics of the workspace files, `"dependencies"` against `"all"` in the same runs (range, code,
severity and message): identical in the three scenarios (2679 on the whole tree, 7 on the files of
`sale`, 17 on the module of the last scenario, whose references to unloaded modules give OLS03001,
OLS03004, OLS03015, OLS03028, OLS05001, OLS05055, OLS05074 and OLS06001 as with `"all"`).

## Other measures

- `SymbolTable::shrink_to_fit` after build phases: building pushes into vectors that grow by
  doubling and maps that keep their high-water mark (evaluations had 3× their length in
  capacity). ~40 ms on all of Odoo 20.0.
- `SectionSymbols`: the per-name section map of a body is stored inline (a name is nearly
  always declared once, in one section). It replaced a `HashMap<u32, Vec<SymbolKey>>` of
  ~200 bytes per name.
- Bounded pre-parse read-ahead (96 MB estimated): the parsing workers wait for the build thread instead
  of holding the ASTs of many upcoming modules.
- jemalloc returns freed pages to the OS after 1 s instead of 10 s (`dirty_decay_ms:1000`,
  overridable with `_RJEM_MALLOC_CONF`), and all arenas are purged right after the initial
  build (an idle server does not allocate enough to drive the decay of the build threads'
  arenas).

## Measuring

`OLS_MEMPROF=<file.csv> odoo_ls_server [--parse …]` writes jemalloc statistics every 200 ms
and at each build phase (LSP mode too); with `--parse` it then frees the state part by part
at the end of the run to attribute the retained memory (`server/src/memprof.rs`). The test suite can be run with a
given AST budget with `OLS_TEST_AST_CACHE_SIZE=<MB>`.
