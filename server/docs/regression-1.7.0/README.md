# Regression of the 1.7.0 work (`roadmap-1.7.0` against `integration-1.7.0` = b48335fb)

Every diagnostic that differs between the two, on the whole of Odoo 18.0, 19.0 and 20.0 (`--parse`, Odoo tracked), is
classified with evidence, and what the classification rests on is checked against Odoo itself.

| | integration (b48335fb) | roadmap-1.7.0 | differences | unexplained |
|---|---|---|---|---|
| 18.0 | 3477 | 2806 | 657 | 0 |
| 19.0 | 2569 | 2198 | 370 | 0 |
| 20.0 | 2683 | 2303 | 377 | 0 |

Reproduce: `tools/regression.sh <integration binary> <new binary> [out]` (`ODOO_SRC_ROOT`: the folder of the 18.0,
19.0, 20.0 checkouts), which writes `details-<version>.txt`, identical to `evidence/details-*.txt`.

## What the differences are
`evidence/details-<version>.txt`, one line each: side (A = integration only, B = new only), code, file:line, reason,
evidence. `tools/verify_all.py` classifies them independently of the server: the manifests, the install closure as
Odoo computes it (`tools/closure.py`), the source text.

Removed (A), all false in the integration build:
- the module is installed with the module of the file (its depends, the `auto_install` modules they trigger, and what
  those depend on): the evidence is the chain, e.g. `payment <-[depends]- account_payment <-[auto_install ['account']]- account`;
- the use is behind a runtime check that proves the module installed: the evidence is the lines of the check;
- the XML id exists: created by `_update_xmlids` (in data or Python), or the parent record of an `_inherits`;
- `self.__class__(env, ids, prefetch_ids)` is the model's constructor (typeshed's property setter of `__class__` hid
  the getter); `import win32*` under `os.name == 'nt'`;
- OLS05073 on `base`'s reports (`web.html_container`, `web.internal_layout`): `web` is installed with `base`, and its
  templates were never found because `base` is built first and the built id was announced without its module;
- OLS05056 on `model1-translated.csv` (19.0/20.0): Odoo loads it into `model1` (`filename.split('-')[0]`);
- OLS06000 on `static template = ""` (abstract components, extended by the components that set the template) and on
  a template a test registers itself (`templates: {...}`);
- lint diagnostics of oxc that were wrong (below): `no-useless-spread` on a copy that is needed, `constructor-super` on a
  constructor returning an object; checked with acorn and with Node.

New (B), 4, each confirmed with Odoo:
- OLS03030 ×3, the same test in 18/19/20: `search([('attributes', '=', '"Test"')])` on a Properties field. Odoo 18
  with test_new_api raises `ValueError: Wrong path ['attributes']` (`e2e/result-odoo18-properties.txt`).
- OLS03028 in html_editor (19.0): `return ["html_editor", *super()._get_translation_frontend_modules_name()]`, the
  method only defined in modules html_editor does not depend on. Odoo 19 as shipped gives ['html_editor', 'web']; with
  only the load order of http_routing changed (a copy depending on html_editor), ['web']: the override is skipped
  (`e2e/result-odoo19-html_editor-*.txt`). It works because html_editor is loaded after http_routing (depth 3
  against 2), which no dependency guarantees. The integration build reported the same pattern elsewhere
  (auth_password_policy_signup 20.0); html_editor is new because it did not evaluate `*expr` in a list.

## Every difference checked with Odoo itself
`evidence/odoo-confirmed-<version>.txt`: one line per difference, OK or NO, with what Odoo answered; 657/657, 370/370,
377/377 OK. The verifier's reasons are not taken on trust: the checks are chosen by the code of each removed
diagnostic, not by the verifier's reason, every explanation Odoo's facts give is listed on its line, and a line says
when none of them is the reason the verifier gave (the summary at the end counts both). The facts are those Odoo gives
about the same sources (`evidence/odoo-facts/<version>/`, Odoo 18/19/20 run from the sources with the Python
libraries of the image, throwaway containers):
- installed with the module of the file: Odoo's installer (`button_install` on a database with base, rolled back)
  installs, with that module, a module whose model classes (Odoo's `MetaModel`, every addon imported) declare what
  is used; where it does not (20.0 `account/models/res_config_settings.py:321`: the verifier matched a method of the
  same name in another class), the runtime check before the code is checked instead (`has_group('website...')`);
- behind a runtime check (276): `tools/strict_guards.py` reads the path to the line from the AST (`guard_paths.py`)
  with the polarity of each condition (`not`, `!=`, `not in`, `else`, `skipIf`, an `if` that stops), and only forms
  whose meaning in Odoo is known (`'model' in env`, `_get(m).state == 'installed'`, `search` with the state,
  `_installed()`, `hasattr`, `_fields`, `env.ref(..., raise_if_not_found=False)`, `ensure_installed`, a `try` whose
  `except` catches what Odoo raises, `button_immediate_install`); what the module, the model or the member implies
  comes from Odoo's installer and classes;
- XML ids: each exists in an Odoo database with the module and the demo data (as the tests that use them run); its
  module is installed with the module of the file;
- `__class__(...)`: on Odoo, `records.__class__(env, ids, prefetch_ids)` builds the record set; the call in
  `mail/tools/discuss.py` (20.0) binds to `Store.Relation.__init__` (inspect.signature of Odoo's class);
- `import win32*`: the line runs only when `os.name` is `nt`, the image's Python says `posix` and has no `win32*`;
- OLS05073 on `base`: Odoo's installer installs `web` with `base`, and `web.html_container`/`web.internal_layout`
  exist in the database;
- OLS05056: Odoo installs the module and loads the record of `model1-translated.csv` as a `model1` record;
- OLS06000 on `static template = ""`: on the sources only (OWL runs in a browser): the components of Odoo that extend
  the class, each with a template of its own; the test template: the `templates: {...}` of the same file.

The declarations of Odoo's classes differ from those read from the sources for a few models (the sources list the
modules that extend a model with `_name` and `_inherit` both): Odoo's are the ones used.

Reproduce: `tools/verify_all.py <v> <diff> <details> <items.json>`, `REQUESTS_OUT=requests.json tools/strict_guards.py
<v> <items.json>`, `e2e/odoo_facts.sh <v> requests.json <facts dir>` (Odoo 20 needs h11 0.16, not in the image:
`EXTRA_DEPS`, a folder with it), `e2e/odoo_platform.sh <v> <facts dir> [addons/mail/tools/discuss.py:680]`,
`tools/odoo_confirm.py <v> <items.json> <facts dir> [out]`; from the bundle alone: `tools/odoo_confirm.py <v>
evidence/odoo-facts/<v>/items.json evidence/odoo-facts/<v>` gives `evidence/odoo-confirmed-<v>.txt` again.

## Do the checks tell a true explanation from a false one?
The rules of the checks were written while looking at these differences, so each check is also run on the same
places changed so that what the explanation rests on is false, and must not explain them any more (`tools/oracle_mutations.py`,
`evidence/oracle-mutations-<version>.txt`; `MUTATE=1 tools/js_rules_check.js`, `evidence/lint-acorn-mutations.txt`):
- installed with the module of the file: the subject renamed to one nothing declares: 135/127/138 changed, explained 0;
- behind a runtime check: the strings proving the module renamed to a module that does not exist (`'sale'`,
  `base.module_sale`, `sale.x`), 113/113/103 changed, and the `if` of the check negated, 89/88/71 changed; where the
  code has several checks each proving it alone (`ensure_installed('payment_custom')`, `ensure_installed('sale')`), each
  one found is changed in turn: explained 0;
- an XML id renamed to one the Odoo database does not have: 362/90/90 changed, explained 0;
- lint (acorn): a read of the unused name added in its scope (793), the unused expression given to `void` (227), a
  second argument to `new Array(n)` (50), the useless backslash removed (112): OK 0.

## Held out: Odoo 17.0
The rules were written on 18.0, 19.0 and 20.0; Odoo 17.0 was not looked at before they were done. On it
(`VERSIONS=17.0 tools/regression.sh`, `evidence/heldout-17.0/`), the integration build gives 3331 diagnostics, the new
one 2786: 528 differences, 526 classified by the rules as they were, 2 not: `ref="field_product_category__property_cost_method"`
in stock_account's data, an XML id the registry builds for a field (`field_<model>__<field>`), which the server knew and
the verifier did not; one rule added for it (it changed nothing on 18/19/20). With Odoo 17 run from the sources, the
same checks: 528/528 explained by Odoo's facts (`odoo-confirmed-17.0.txt`; both ids exist in the database), the
verifier's reason among them for all but the new diagnostic, the mutations explained 0 (`oracle-mutations-17.0.txt`);
the new OLS03030 (the same Properties test) raises `ValueError: Wrong path ['attributes']` on Odoo 17 too
(`e2e/real_odoo17.sh`, `e2e/result-odoo17-properties.txt`).

## Held out: other projects
Five other Odoo projects of this machine, never looked at in this work (15 folders of modules, for Odoo 17, 18, 19 and
20), parsed like the bot with both builds: 1 difference in their own files, 0 in 14 of the 15. It is
`if "sale.order" in self.env: self.env["sale.order"].search([])` in a module depending on base only, the OLS03001 the
integration build gave there removed: `strict_guards.py` with its rules unchanged explains it (`('model', 'sale.order')
<- 'sale.order' in self.env`) and does not with the check negated. (The projects are private: their names and the
outputs are not in the bundle.)

## The item of the ROADMAP marked "not verified" before this work
The module of an XML id given to `env.ref()` checked against the dependencies (OLS05078), with Odoo's installer
(`e2e/odoo_env_ref_fixture.sh`, `e2e/result-odoo18-env-ref-fixture.txt`): the test modules of the server in the addons
path of Odoo 18, and for each check of `module_for_diagnostics/tests/test_env_ref.py`, whether installing the module
(with the module the check names) installs module_1, the module of `module_1.xml_test_model`: no where the test expects
OLS05078 (lines 10, 49, 52; line 41 checks a field no module declares), yes where it does not (`module_2` installs it,
line 46; `ensure_installed('module_1')`, line 20).

## The items of the ROADMAP
`evidence/roadmap-tests.txt` (`tools/roadmap_tests.py`): every item marked done (`[x]`, and the sections marked ✅),
the tests it names, and whether each of them ran and passed in every run of the test matrix (Odoo 18/19/20, both AST
cache modes) of the final commit; a test called by a runner counts when the runner passed.

## The runtime checks of the server, made strict
The strict reading above found that the server's own reading (`core/test_guards.rs`) ignored the polarity: it took
`if 'x' not in env:`, `if 'x' in env: return`, `skipIf(<check>)`, a module record without its state (`search`,
`_get`, listed even when not installed) and any `try` in the tests for a proof. It reads them now as above. On the
test modules `ws_guarded`/`ws_t` (`test_auto_install_is_in_dependencies`) the old reading missed 4 real errors and gave
2 false diagnostics; on Odoo 18/19/20 and the bot project the diagnostics did not change (0 differences): no check in
them relied on it.

## Checks against Odoo
- `odoo-installer/run.sh`: what Odoo's installer installs for five module sets equals the closure rule of the server,
  module for module (`odoo-installer/result.txt`: 44/44, 74/74, 72/72, 40/40, 26/26). Among them: account installs
  account_payment and payment; stock_dropshipping with project does not install sale_project (an Odoo 18 test checks
  `project` but writes sale.order.project_id of sale_project; Odoo 19/20 check `sale_project` there).
- `e2e/real_odoo.sh`: the two new diagnostics above with Odoo 18 and Odoo 19.
- `e2e/odoo_load_order.sh`: on Odoo's registry, an override with super() of a method of a module it does not depend
  on does not run when its module is loaded first: aa_over+zz_base gives ['base_def'], zz_over+aa_base and the
  variant with the dependency ['override', 'base_def']. With `SERVER_BIN` the script also runs the server on these
  modules: OLS03028 on aa_over and zz_over, nothing on dd_over_dep (`e2e/result-load-order.txt`).

## The bot project with Odoo's addons
`evidence/botfull-recheck.txt` (`tools/check_botfull.py`, from the raw outputs, each file as last published): 1409
diagnostics of Odoo's own JS and templates, outside the tracked folder, are no longer given (`-t`: "Diagnostics will
only be raised if they are in a file inside one of these directories"); no diagnostic of the bot's modules changed.
One line each:
- 1355 are given with the same code, range and message by the new build when Odoo is the tracked folder: 1338 lint
  diagnostics of oxc (`oxc_eslint`, `oxc_unicorn`), 16 OLS05071 and 1 OLS05075 (their rule checked on the source of
  each: a `t-name` without its module as prefix; a template as the root element of the file);
- 54 are not given with Odoo tracked either: removed in the regression of Odoo 18.0, each with its line of
  `odoo-confirmed-18.0.txt` (web_tour installed with auth_totp; OLS06000 on abstract components and a test template;
  OLS05073 on `base`'s reports; 38 `no-useless-spread` on a copy that is needed and 2 `constructor-super`, below).

The 1338 lint diagnostics, each checked twice, independently of oxc:
- `evidence/lint-acorn-check.txt` (`tools/js_rules_check.js`): with acorn, the parser bundled with Node, the statement
  of the rule is true at that place: the parameter, variable or catch parameter has no read in its scope (a read only to
  update itself, `x = f(x)`, `j += 3`, does not count, as in ESLint), the expression statement has no call,
  assignment, update, `new`, `await` or `yield`, the escaped character needs no escape there, `new Array(n)` has one
  argument, the spread copies what needs no copy...: 1338 of 1338;
- `evidence/lint-eslint-check.txt` (`tools/eslint_check.js`, ESLint 8.57.1 and eslint-plugin-unicorn 49, the linter of
  Odoo's tooling, installed with npm in a temporary folder): the same rule alone reports 1278; of the 56 it does not,
  52 are `no-unused-vars` it reports with the options oxc applies (`args: all`, `caughtErrors: all`; ESLint 8 defaults to
  `after-used`, `none`), on the same name in the same function (ESLint reports a variable assigned again at its last
  assignment); 2 are `j` of mocha.js, only updated by itself in a `for` update, which ESLint 8 counts as a use; 2
  are `no-useless-spread` that unicorn 49 does not check yet (`[...(c ? [] : [x])]`, `new Set([...a.filter()])`); 4
  rules are not in ESLint 8 (`no-unassigned-vars`, `unicorn/no-single-promise-in-promise-methods`). Again with ESLint
  9.39.5 and unicorn 56 (`tools/eslint_latest_check.mjs`, `evidence/lint-eslint9-check.txt`), each rule alone with the
  options of oxc: 1334 of 1338, the 4 rules missing from ESLint 8 included. The 4 left: the two `j` of mocha.js, whose
  only occurrences are `var j`, `j = 0` and `j += 3` in the `for` update (no read: ESLint counts that update as a use);
  `[...(c ? [] : [x])]` and `new Set([...a.map(f).filter(g)])`, which unicorn does not check, not even its last version
  (80, `evidence/lint-unicorn80-spread-check.txt`, run on Node 20 with the Set and iterator methods of ES2025 it needs,
  `tools/es2025_for_node20.mjs`): Node gives the same array and the same set without the spread
  (`e2e/result-node-spreads.txt`). Unicorn 80 does not report 5 more, `[...x.map(f)]`, as it no longer assumes `.map()`
  gives an array (iterators have `.map()` since ES2025); in those 5, `x` is an array (`$(...).toArray()`,
  `action.views`, the `touches` the tests pass), the source lines in `evidence/lint-without-a-linter.md`. The two `j`,
  run in Node with and without the variable on 2000 random inputs: the same bytes (`e2e/node_unused_j.js`,
  `e2e/result-node-unused-j.txt`). TypeScript 5.9.3 (`tools/tsc_unused_check.js`, `checkJs`, `noUnusedLocals`,
  `noUnusedParameters`, `evidence/lint-typescript-check.txt`), a third implementation of unused variables, reports 807
  of the 864 `no-unused-vars`; it does not check catch parameters (43) nor names starting with `_` (10); of the 4 it
  does not report, the two `selector` of convert_inline.js are reported by ESLint 8 and 9 (`selector = selector.replace(...)`
  only reads it to assign it again: TypeScript has no such exception), the two `j` are proved above. Odoo's own
  configuration (`addons/web/tooling/_eslintrc.json`: `eslint:recommended`, `no-unused-vars` with `args: none`)
  reports 196 of them: Odoo's standard leaves the others (unused parameters, unused expressions, the unicorn rules) alone.

## Lint diagnostics of oxc that were wrong, now not given
Found by the acorn check on Odoo's sources, confirmed by running the code:
- `unicorn/no-useless-spread` on the copy of a live DOM collection iterated while the loop moves its items
  (`for (const n of [...el.childNodes]) { other.append(n) }`: `childNodes`, `children`, `classList`, `attributes`,
  `getElementsBy*()`...) or of an array the loop changes (`for (const c of [...columns]) { columns.splice(...) }`): the
  copy is needed, without it the loop skips items; 38 in the bot project, 40/26/27 on Odoo 18/19/20;
- `constructor-super` on a derived constructor returning an object (`Deferred extends Promise`, `return
  Object.assign(prom, {...})`): no `super()` is needed (ECMAScript [[Construct]]); Node runs it
  (`e2e/result-node-derived-constructor.txt`), and fails without the returned object (`ReferenceError`); ESLint 8 does
  not report it either.
Tests `test_copy_of_a_live_collection_is_not_useless`, `test_derived_constructor_returning_an_object_needs_no_super`.

## End to end
- `server/tests/misc/test_lsp_stdio.rs` (in the test suite): the binary over stdio with the capabilities a client
  sends: pull diagnostics, refresh after an edit, push again after closing, semantic tokens full/delta/range,
  formatting.
- `e2e/container_copies.sh`: `--parse` with a running container's interpreter; a package in the image layer (`docker
  diff`) and one in a named volume (listing) are found at the next start.
- `e2e/lsp_container.sh` (client `e2e/lsp_container_client.py`): the server over stdio with a container's
  interpreter: the LSP features above, then three starts from the copies: no restart asked when nothing changed,
  `$Odoo/restartNeeded` after a package was added in the container, at the next start new copies with the package
  and no restart asked (`e2e/result-lsp-container.txt`: 22 OK, 0 FAIL).

## Running the scripts
Docker and the Odoo 18 image `odoo-bot18:18.0` (`IMAGE`), the Odoo sources in `ODOO_SRC_ROOT/<version>`, the
binaries in `SERVER_BIN` (built with `cargo build --release`), the outputs in `OUT` (a temporary folder by default).
Each script removes the containers, volumes and networks it creates.
- `tools/regression.sh <integration binary> <new binary> [out]`; `tools/check_botfull.py` (arguments in its header)
- `decorators/check.sh <out>`: the verification of the decorator plan on its commit (`decorators/README.md`)
- `odoo-installer/run.sh` (`ADDONS`: the addons folder of the image copied on this machine, for the prediction)
- `e2e/real_odoo.sh`, `e2e/odoo_load_order.sh` (`SERVER_BIN` optional), `e2e/container_copies.sh`,
  `e2e/lsp_container.sh`
