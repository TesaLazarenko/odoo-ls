# Changelog

## [Unreleased] - fork: memory

### Server

- Much lower memory use, see `server/docs/memory.md`.
- New setting `modules_scope` (`"dependencies"` by default, or `"all"`): only the modules the workspace modules need are loaded; the others are described by a persistent module index in the user cache directory.
  Unloaded modules are loaded on demand without a restart: when the workspace code references something they provide (a model, a field or method of a model, an XML id, a template, a JS module), when a file of theirs is opened, when a folder is added to the workspace, and when they become `auto_install`-triggered by a module loaded at runtime. So the diagnostics of the workspace files are those of `"all"`. Workspace symbols and model name completion also list the models of unloaded modules; Find References loads the modules whose files spell the name searched, so it finds what `"all"` finds. The index also resolves `_name = CONSTANT` and knows the template names of the modules. The log says when `"dependencies"` loads every module of the addons paths.
- New setting `ast_cache_size` (MB, default 64, 0 = unbounded): RAM budget for the ASTs and source texts of files that are not open in the editor (and the texts of XML/CSV/JS files); least recently used ones are rebuilt from disk on demand.
- `OLS_MEMPROF=<file.csv>`: opt-in memory profiling.
- Python interpreter in a Docker/Podman container, see `server/docs/python-env.md`. New settings `python_command` (the interpreter as a command line, e.g. `docker exec -i odoo python3` or `docker compose exec -T odoo python3`; takes precedence over `python_path`) and `path_mappings` (`container_path=host_path` for volumes); CLI `--python-command` and `--path-mapping`.
  The container's `sys.path` directories are copied once per image to the user cache directory (with `tar` in the container: no bytecode, no `odoo` package, empty placeholders for compiled extensions). The environment is cached by image ID: later starts only run `docker inspect`, and the last cached environment is used when Docker or the container is unavailable, also after an image change. Copies are marked complete and made under a lock; a failed copy is retried at the next start.
- The interpreter is run once per start instead of twice (one probe for the version, `EXTENSION_SUFFIXES` and `sys.path`).
- Generic types, see `server/docs/generics.md`: type arguments are kept (`list[Item]`, `dict[str, Item]`) and substituted in methods, indexing (`x[0]`, `d["k"]`, `.get()`), `for` loops (also `for k, v in d.items()`, `enumerate`) and inherited bases (`class C(Box[Item])`); `Optional[X]`, `X | None`, `type[X]`, typing aliases (`List`, `Dict`...); generic functions and constructors bind their type variables from the arguments; PEP 695 (`class C[T]`, `def f[T]`). Hover shows the type arguments.
- No more false OLS01001 `//Unhandled// not found` on `Generic[...]`, `Protocol[...]` and `List[...]` bases; an unresolved base is reported with its expression (`Unknown[int]`, `a.b`).
- Decorators, see `server/docs/decorators.md`: the name of a decorated function means what its decorators made of it (`@d def f` is `f = d(f)`) for calls and attributes. A decorator giving the function back (`def d(f: T) -> T`, `return f`, `Callable[[T], T]`, `functools.wraps`, a `*args, **kwargs` wrapper) keeps its checks; `contextlib.contextmanager` keeps the parameters and gives `with f() as x` its type; `functools.cache` gives `f.cache_clear()`; `decorator.decorator` and other decorators changing the signature no longer give a false OLS01007 (Odoo 18 `api.py`, `rabbitmq`). A precise stub of `decorator` in `additional_stubs`, now searched before typeshed's stubs.
- `Callable[[A, B], R]`, `Callable[..., R]` and `Callable[P, R]` annotations are evaluated: a call of such a value gives `R` (its arguments are not checked); hover shows the signature.
- `self.env.ref("module.xml_id")` is an instance of the model the XML id is declared for (the `model` of a `<record>`, the model of a CSV file, `ir.ui.menu`, `ir.ui.view`, `ir.asset`, `ir.model` for `model_<name>`, and the models of the ids the registry generates), so its fields complete and are checked; also with `raise_if_not_found=False`. Only for the XML ids of the module and its dependencies. New OLS05078: an XML id of a module that is not in the dependencies of the current module (not reported in the `tests` of a module, where such references are guarded at runtime).

## [1.6.2] - 2026/11/04 - Fixes

### Server

- Automatically detect ANSI color support and add a new CLI argument: `--color [mode]`, where `mode` can be `auto`, `always`, or `never`. `auto` is selected by default.
- Add a warning for users of tsserver versions earlier than 6. tsserver 6 is the minimum required version for OdooLS.

### PyCharm

- *We are updating OdooLS's PyCharm dependencies to support recent versions of PyCharm (later than 2026.2). Unfortunately, this means dropping support for older versions. PyCharm 2025.3.1 is now the oldest supported version.*

### Fixes

- Ensure that OdooLS does not stay alive after the client is closed.
- Fix the evaluation of a function annotated with `@api.returns` so that it returns an instance of the specified model.
