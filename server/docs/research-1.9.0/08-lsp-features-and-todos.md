# 08. Можливості LSP за типами файлів і TODO в коді

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

Сервер оголошує майже всі запити LSP 3.17, крім `typeDefinition`, `selectionRange`, `executeCommand`,
`willRenameFiles` і `workspace/diagnostic`. Добре покритий Python, а також навігація з XML і CSV до моделей,
полів, методів і XML id записів. Перевірено реальним LSP-клієнтом через stdio на модулі-фікстурі (Odoo 18),
близько 130 проб. Користувач Odoo помітить такі прогалини:
(1) **хибне перейменування й перехід до визначення для полів вкладених o2m-підвиглядів**: `<field name="line_ids"><list><field name="name"/>`
шукається на зовнішній моделі. Rename поля `name` моделі-власника змінює й чуже поле. В Odoo 18 таких полів 1806,
а щонайменше 408 мають однойменне поле в зовнішньому вигляді (**P1**);
(2) **падіння сервера** (`panic`, код 101) на будь-який неоголошений запит, наприклад `textDocument/typeDefinition` (**P1**);
(3) у XML даних і виглядів **немає жодного автодоповнення** (імена полів, `ref`, `model`, `groups`);
(4) перехід до визначення, references і rename не бачать `eval="ref(...)"`, атрибутів `groups` (крім одного значення на
button/menuitem/template), `xpath @name`, доменів і виразів `invisible`, рядків `mapped('...')`, а також посилань на
menuitem і серверні шаблони. Через це rename поля чи XML id залишає зламані вигляди й код. Таких місць тисячі на версію (**P2**).
Розбір 44 TODO: 13 із них — реальні межі (одна з них дає хибну OLS01007, P1), 7 застаріли (вже зроблено або
коментар не на місці), решта — технічний борг без видимого ефекту. Обсяг: два P1 — S і S–M. XML-автодоповнення — M.
Посилання з XML-виразів — M–L. Решту P2 закриває кілька S–M завдань.

## Матриця можливостей

Позначки: **✔** так, **◐** частково (що саме), **✘** ні. Джерело: **[T]** тест `server/tests/…` (назва),
**[F]** проба LSP-клієнтом на фікстурі (`fixtures/08-lsp-features`, `run.sh`; рядок проби в `result-18.0.txt` —
за назвою з `runN.py`), **[C]** лише читання коду. Стовпці: Python; XML — дані й вигляди (`<record>`, `<menuitem>`, arch);
QWeb — серверні `<template>`; CSV; JS (і OWL-шаблони `static/**/*.xml`, які обслуговує tsserver); `__manifest__.py`;
`.po/.pot`; SCSS; `odools.toml`. Для `.po`, SCSS і `odools.toml` усі запити повертають `null`, бо `handle_*` пропускає лише
`.py/.pyi/.xml/.csv/.js/.ts`. Виняток — `odools.toml`: зміна конфігурації обробляється при `didSave` [F run1, C].

| Метод | Python | XML (дані, вигляди) | QWeb `<template>` | CSV | JS / OWL | `__manifest__.py` |
|---|---|---|---|---|---|---|
| hover | ✔ [T test_hover_on_model_field_and_method, F] | ◐ `field name`, `ref`, `model=`, текст `model`/`res_model`, `button name`, `<record id>` ✔; ✘ `<menuitem id>`, поля підвиглядів (хибна модель), вирази [T test_xml_hover, F run1/run3] | ✘ `id`, `inherit_id`, `t-call`, `t-field` [F run2] | ✘ (`hover_csv` повертає `None`) [F, C] | ✔ tsserver [T test_hover_in_js, test_hover_in_template] | ◐ `depends` ✔ (картка модуля); шляхи ✘ [F] |
| definition / declaration | ◐ ✔ імена, атрибути, рядки `depends`/`related`/`compute`/доменів/`order`/`env.ref`/`groups=`/`has_group` [T test_definition, F]; ✘ рядки `mapped/filtered/sorted/grouped`, `read_group`, ключі `write({...})`, `with_context(default_x=)` [F run3/run4] | ◐ ✔ `field name`, `ref`, `button name`, `groups` (одне значення на button), `inherit_id ref`, `menuitem action`, `%(id)d` [T test_xml_definition, F]; ✘ `eval="ref()"`, `groups` на `<field>` і списки груп, `menuitem parent`, `<function>`, `xpath`, домени, `invisible`, `context`; підвиглядові поля ведуть на чуже поле [F run1] | ✘ `inherit_id`, `t-call` (серверні шаблони), `t-field` [F run1/run2] | ✔ `model_id:id`, `group_id:id`, заголовок → поле [T test_definition_csv, test_xml_fields_def_hover_completion, F] | ✔ tsserver, `static template` → шаблон, `t-name` → компонент [T test_definition_*, F] | ◐ `depends` ✔; шляхи `data` ✘ (є documentLink); назви бандлів `assets` ✘ [F] |
| typeDefinition | ✘ не оголошено; запит **валить сервер** [F run2] | ✘ | ✘ | ✘ | ✘ (лише всередині для OWL) | ✘ |
| implementation | ✔ [T test_implementation_and_type_hierarchy] | ◐ через ті самі цілі, що definition (`button name` → методи) [F run12] | ✘ | ◐ [C] | ✘ [F run12] | ✘ |
| references | ◐ ✔ символи + рядки `depends`/`related`/доменів, XML і CSV-використання [T test_references]; ✘ рядки `mapped(...)`, Python-файли поза залежностями модуля для XML id (`has_group`, `groups=`) [F run4/run8] | ◐ ✔ `<record id>`, `field name`, `button`, `ref`; **null** з `<menuitem id>` і `<template id>`; не шукає `groups`, вирази, `xpath`, `eval` [F run3/run8] | ✘ (null) [F run2] | ◐ ✔ з XML id-значення [F run11] | ✔ tsserver + імена шаблонів [T test_references_*] | ✔ `depends` → маніфести [T test_references] |
| documentHighlight | ✔ [T test_document_highlight] | ✔ [F run1] | ✘ | ✘ (0) [F run11] | ✔ [C] | ✔ (як Python) |
| documentSymbol | ✔, дублює ім'я з гілок `if/else` [T test_document_symbols_walrus_and_patterns, F run8] | ✔ записи, поля, `<function>` [F run8] | ✔ [F run1] | ✘ [F] | ✔ tsserver navtree [F] | ✘ (null) [F] |
| workspace/symbol (+resolve) | ✔ класи, моделі `"m.n"` | ✔ `xmlid.*` [T test_workspace_symbol_no_duplicates…, F] | ✔ `xmlid.*` | ◐ id рядків [C] | ✔ `template.*` | — |
| completion (+resolve) | ◐ ✔ моделі, поля в доменах/`depends`/`related`/`order`/`write`, XML id і групи, методи `compute=` [T test_completion, test_xml_id_completion, F]; ✘ у пунктах `with` (дає імена області), у comprehension, шляхи `mapped`, параметри lambda, `_rec_name` [F run3/run8/run10] | ✘ **нічого** (null): поля, `ref`, `model`, `groups` [F run1] | ✘ | ✘ [F] | ✔ tsserver, resolve для auto-import [T test_completion_resolve] | ✘ `depends` (0), шляхи (0) [F] |
| signatureHelp | ✔ (значення за замовчуванням показано як `…`) [T test_signature_help, F run12] | — | — | — | ✘ (null) [F run12] | — |
| prepareRename / rename | ◐ ✔ функції, класи, змінні, поля, назви моделей, з правками в XML і CSV [T test_rename, F]; ✘ рядки `mapped`, `xpath`/домени в XML, `model_<x>` id при rename моделі; **хибна правка** в полях підвиглядів [F run1/run3] | ◐ старт з `field name` або `<record id>` ✔ [F run3] | ✘ | ◐ старт з id-значення ✔ [F run11] | ✘ (prepare → null) [F run12] | ✘ |
| codeAction | ◐ лише quickfix: додати залежність (OLS03001/03003/03028/05078/06001), виправити опечатку (OLS03002/03011/03014/05001) [T test_code_action_typo, test_code_action_add_dependency] | ◐ ті самі quickfix за `data` діагностики [C] | ◐ [C] | ◐ [C] | ✘ | ◐ [C] |
| codeLens | ✔ перевизначення методу в інших класах моделі [T test_code_lens] | ✘ | ✘ | ✘ | ✘ | ✘ |
| inlayHint | ✔ тип змінної [T test_inlay_hints] | ✘ | ✘ | ✘ | ✘ | ✘ (0) |
| semanticTokens full/range/delta | ✔ [T test_semantic_tokens*, test_semantic_tokens_range_and_delta] | ✘ (null) [F] | ✘ | ✘ | ✔ (JS, OWL-вирази) [F] | ✔ рядки модулів [T check_manifest_module_strings] |
| foldingRange | ✔ [T test_folding_ranges] | ✔ елементи [F] | ✔ | ✘ (0) | ✘ (0) [F] | ✔ |
| selectionRange | ✘ не оголошено; запит валить сервер [C, той самий шлях, що typeDefinition] | ✘ | ✘ | ✘ | ✘ | ✘ |
| documentLink | ✘ | ✘ | ✘ | ✘ | ✘ | ✔ шляхи `data`/`demo`/`assets` (7 у фікстурі) [F] |
| formatting / rangeFormatting | ✔ ruff/black [T test_formatting] | ✘ | ✘ | ✘ | ✘ | ✔ (як Python) |
| callHierarchy | ✔ [T test_call_hierarchy] | ◐ prepare з `button name` ✔ [F run12] | ✘ | ✘ | ✘ | ✘ |
| typeHierarchy | ✔ [T test_implementation_and_type_hierarchy] | ◐ prepare з тексту `res_model` ✔ [F run12] | ✘ | ✘ | ✘ | ✘ |
| push diagnostics | ✔ | ✔ OLS05xxx | ✔ | ✔ | ✔ oxc + tsserver | ✔ OLS04xxx |
| pull `textDocument/diagnostic` | ✔ лише клієнту, що вміє pull [T test_pull_diagnostics, test_lsp_over_stdio] | ✔ | ✔ | ✔ | ✔ | ✔ |
| `workspace/diagnostic` | ✘ (`workspace_diagnostics: false`) [C] | | | | | |
| didChangeWatchedFiles | ✔ динамічна реєстрація `**/*.{py,pyi,xml,csv,js,ts}` [C odoo.rs:2295] | ✔ | ✔ | ✔ | ✔ | ✔ |
| didCreate / didRename / didDelete | ✔ [T test_asset_events, test_file_delete] | ✔ | ✔ | ✔ | ✔ | ✔ |
| willRenameFiles | ✘ не оголошено: перейменування `views/a.xml` не оновлює `data` у маніфесті | | | | | |
| executeCommand | ✘ не оголошено; запит валить сервер [C] | | | | | |

`.po/.pot` (19 772 файли в Odoo 18), SCSS і `odools.toml` у таблиці не показано: там ✘ усюди [F run1]. Для `odools.toml`
сервер реагує лише на `didSave`/watched-подію. Сам glob watched-файлів `odools.toml` не охоплює, тож зміну поза
редактором (наприклад, `git checkout`) не видно.

## Межі

Фікстура: `fixtures/08-lsp-features/ws/w08_lsp` (модуль, `depends: ['base', 'web']`). Для CLI-проб TODO є
`fixtures/08-lsp-features/addons/w08_todo` і `w08_todo_bad`. Виклик: `run.sh`. Він копіює фікстуру в тимчасову теку,
створює `odools.toml` і симлінки, запускає `tools/run*.py` (LSP через stdio) і CLI. Повний вивід — `result-18.0.txt`.
Рядки нижче — це рядки файлів фікстури.

### 1. Поля вкладених підвиглядів шукаються на зовнішній моделі (хибне перейменування, P1)
- **Що не так** — у вигляді `w08.thing`:
  `<field name="line_ids"><list><field name="name"/><field name="qty"/></list></field>`. Поля `name` і `qty` належать
  `w08.thing.line`, а сервер шукає їх на `w08.thing`.
- **Відтворення** — `views/thing_views.xml:17` (`name` у `<list>`): definition веде на `W08Thing.name` (`models/thing.py:8`)
  замість `W08ThingLine.name` (`:27`). Для `:18` (`qty`) немає ні definition, ні hover. References поля `W08Thing.name` містять
  `thing_views.xml:17`, тож rename `W08Thing.name` **перейменує поле `w08.thing.line` у вигляді**. Rename і references
  `W08ThingLine.qty` не містять `:18`, тому після rename вигляд зламано [F run1 «xml nested o2m…», «py field name rename»,
  run3 «rename field qty (line)»].
- **Як у Odoo** — підвигляд o2m/m2m (`list`, `form`, `kanban` … всередині `<field>`) будується на comodel поля:
  обхід arch в Odoo 18 бере для дітей реляційного `<field>` модель `self.env[field.comodel_name]`
  (`odoo/addons/base/models/ir_ui_view.py:1234–1240`). Це правильний код. Сервер має резолвити поля на comodel і
  мовчати, якщо comodel невідомий.
- **Частота** — полів у вкладених підвиглядах: 1670 / 1806 / 1593 / 1700 (17/18/19/20). Із них з іменем, що є серед
  полів зовнішнього вигляду (нижня межа хибного резолву): 414 / 408 / 370 / 383, у 85 / 88 / 84 / 84 виглядах. Бот:
  7 і 2 (`tools/count_subview.py`).
- **Де в коді** — `server/src/features/xml_ast_utils.rs::visit_field` і `references_xml.rs::visit_field`.
  `child_scope.record_model` змінюється лише для `<field name="arch">`.
- **Рішення** — у `visit_field` (обидва візитори), якщо серед дітей `<field>` є елемент вигляду, взяти comodel поля
  `attr("name")` на `scope.record_model` (символ поля → `comodel_name`, як для доменів) і передати дітям. Якщо поле чи
  comodel невідомі, дати `record_model = None`, щоб усередині була тиша. Це ж треба перевірити в `xml_validation` (там arch-поля
  зараз не перевіряються, тож нових діагностик не буде). Обсяг S–M. Ризик хибних діагностик нульовий, бо змінюється лише
  навігація.
- **Критерій готовності** — тест у `tests/odoo/test_references.rs`: references `W08Thing.name` не містять поля
  підвигляду, а references `W08ThingLine.qty` його містять. Definition з підвиглядового `name` веде на `W08ThingLine.name`.
  Регресія — rename на `sale.order.name` не чіпає `order_line/list/name`.

### 2. Неоголошений запит валить сервер (P1)
- **Що не так** — `textDocument/typeDefinition`, `selectionRange`, `workspace/executeCommand`, `onTypeFormatting`,
  `linkedEditingRange` тощо.
- **Відтворення** — `tools/run2.py`, кінець: `textDocument/typeDefinition` → процес завершується з кодом 101 (Rust panic,
  `{"__dead__": 101}` у `result-18.0.txt`).
- **Як у LSP** — сервер має відповісти помилкою `MethodNotFound` (-32601) на невідомий запит. Падіти не можна. Клієнти
  зазвичай не надсилають неоголошене, але це не гарантовано (старі Neovim, Emacs-клієнти, ручні запити, розширення).
- **Частота** — залежить від клієнта. Наслідок — втрата всього стану й переіндексація.
- **Де в коді** — `server/src/server.rs::forward_message`, гілка `_ => {panic!("Not handled Request Id: …")}`.
- **Рішення** — відповідати `Response::new_err(id, MethodNotFound, …)` (для `$/…` — так само або ігнорувати) і прибрати
  id з `running_request_ids`. Обсяг S.
- **Критерій готовності** — у `tests/misc/test_lsp_stdio.rs` запит `textDocument/typeDefinition` дає error -32601,
  а наступний hover працює.

### 3. Самопосилання в присвоєнні втрачає попереднє значення → хибна OLS01007 (P1, рідко)
- **Що не так** — `def cyc3(d: Foo = None): d = Bar() if d is None else d; return d.m(1)`, де `Foo.m(self, x)` і `Bar.m(self)`.
- **Відтворення** — `addons/w08_todo/models/todo.py:121` → `OLS01007 m takes 1 positional arguments but 2 was given`
  (Error). Та сама логіка без самопосилання (`if d is None: d = Bar()`, `:127`) дає лише OLS01009 (Warning). У лозі —
  `Found cyclic evaluation symbol: d`.
- **Як у Python** — праворуч `d` — це параметр (`Foo`), тож у рантаймі `d.m(1)` правильний для `Foo`. Мовчати або
  дати OLS01009, як для об'єднання.
- **Частота** — `x = A if x is None else x` (або `x if … else A`): 76 / 79 / 81 / 79 (17/18/19/20), з них на
  анотованих параметрах 0 / 1 / 3 / 3. Хибних діагностик на рядках, що використовують такі змінні, у
  `whole-{18,19,20}.0-star.json` — 0 (`tools/count_selfassign.py`). У лозі завантаження base+web Odoo 18 — 68
  попереджень `cyclic evaluation` (наприклад, `odoo/api.py:645` `cr = self.cr if cr is None else cr`).
- **Де в коді** — `server/src/core/python_arch_eval.rs` (~539, TODO «investigate deps, and fix cyclic evals»):
  значення обчислюється в позиції, де ім'я вже прив'язане до самої змінної, тож самопосилання викидається, і разом із ним
  зникає параметр.
- **Рішення** — обчислювати імена правої частини в позиції початку інструкції присвоєння (до прив'язки), тоді `d`
  дасть параметр або попереднє визначення. Попередження в лозі зникне. Обсяг S–M. Перевірити, що не з'являються нові
  OLS01009 у регресії.
- **Критерій готовності** — тест у `tests/diagnostics/ols01007.rs`: `todo.py:121` без OLS01007. Hover на `d` після
  присвоєння показує `Foo | Bar`. Регресія `--parse` 18/19/20 без нових OLS01007/01009.

### 4. У XML даних і виглядів немає автодоповнення (P2)
- **Що не так** — `<field name="…">`, `ref="…"`, `<record model="…">`, `groups="…"`, `<button name="…">`, текст
  `<field name="model">`/`res_model`.
- **Відтворення** — `views/thing_views.xml`: completion у `name` поля, у `ref`, у `model=`, у `groups` → `null`
  [F run1 «xml completion …»].
- **Як у Odoo** — усі ці значення — імена полів, моделей і XML id. Сервер уже вміє їх резолвити (hover і definition працюють),
  а в Python — доповнювати (моделі, поля, XML id з фільтром `res.groups`).
- **Частота** — Odoo 18: `<field … ref>` 20 627, `groups=` 2973, полів у arch — десятки тисяч. Це найчастіша дія
  редагування XML.
- **Де в коді** — `server/src/core/odoo.rs::handle_autocomplete`: для `AstKind::XmlAst` є лише
  `owl_virtual::completion_xml_owl` (OWL), інакше `None`.
- **Рішення** — XML-completion поверх `XmlAstUtils`: той самий обхід зі `XmlScope` для курсора. Для імені поля
  доповнювати поля `record_model` (з урахуванням п. 1). Для `ref`/`groups`/`action`/`parent`/`inherit_id` — XML id
  (`SyncOdoo::get_xml_ids_by_prefix`, з фільтром моделі, де вона відома: `groups` → `res.groups`). Для `model`/`res_model`
  — назви моделей. Для `button name` — методи моделі. Обсяг M. Ризику діагностик немає.
- **Критерій готовності** — тест `tests/odoo/test_xml_completion.rs` на `module_1`: поле, ref, model, groups.

### 5. Посилання на menuitem і серверні шаблони не резолвляться в XML (P2)
- **Що не так** — `<menuitem parent="w08_menu_root">`, `<template inherit_id="report_thing">`, `t-call="web.html_container"`.
  Також hover і references з `<menuitem id>` і `<template id>`.
- **Відтворення** — `views/thing_views.xml:44` (`parent`) → 0 визначень. `report/thing_report.xml:4` (`t-call`),
  `:10` (`inherit_id`) → 0. Hover на `id` шаблону й меню → null. References з них → null [F run1, run2, run3].
  Для порівняння з Python це працює: `env.ref('w08_lsp.w08_menu_root')` і `env.ref('w08_lsp.report_thing')` дають
  визначення [F run3].
- **Як у Odoo** — це звичайні XML id (`ir.ui.menu`, `ir.ui.view`). Odoo резолвить їх через `ir.model.data` і падає,
  якщо id немає.
- **Частота** — Odoo 18: `menuitem parent` 662, `<template inherit_id>` 889, `t-call` 1825.
- **Де в коді** — `server/src/features/xml_ast_utils.rs::add_xml_id_result`: з `XmlId` бере лише `XmlRecord` і
  `PythonClass`, а `XmlMenuItem`/`XmlTemplate`/`XmlAsset` відкидає. `visit_menu_item` не обробляє `parent` та `id`,
  `visit_template` не обробляє `id`. `t-call` серверних шаблонів (не OWL) не обробляється взагалі.
- **Рішення** — пускати всі варіанти `XmlId` у результат. Додати `parent`/`id` для menuitem, `id` для template і
  `t-call`/`t-call-assets` поза OWL-шаблонами через `get_xml_ids` (повне чи коротке ім'я). Обсяг S.
- **Критерій готовності** — тест: definition `menuitem parent`, `template inherit_id`, `t-call` веде на оголошення.
  References з `<menuitem id>` містять `parent`.

### 6. `eval="ref('…')"` невидимий для навігації, references і rename (P2)
- **Що не так** — `<field name="implied_ids" eval="[(4, ref('base.group_user'))]"/>`.
- **Відтворення** — `data/thing_data.xml:9` → definition 0 [F run1 «data eval ref() def»]. `%(id)d` при цьому
  підтримано [T test_references].
- **Як у Odoo** — `convert.py::_eval_xml` виконує `eval` з `ref` у контексті, тож відсутній id ламає встановлення модуля.
- **Частота** — Odoo 18: 2831 (17: 2596, 19: 3244, 20: 3304). Бот: 12.
- **Де в коді** — `xml_ast_utils.rs` і `references_xml.rs`: атрибут `eval` не розбирається.
- **Рішення** — розібрати `eval` парсером ruff і знайти виклики `ref('…')` з рядковим аргументом. Діапазон рядка
  перерахувати в координати файлу. Так зроблено для `%(…)d` у `for_each_format_xml_id_ref`. Обсяг S–M.
- **Критерій готовності** — definition, references і rename XML id охоплюють `eval="ref(...)"` (тест у test_references).

### 7. `groups`: визначення лише для одного значення на button/menuitem/template, references — ніде (P2)
- **Що не так** — `<field name="total" groups="w08_lsp.w08_group"/>`, `groups="base.group_user,base.group_system"`,
  `<menuitem groups="w08_group">`. У Python: `fields.Char(groups='…')`, `user.has_group('…')`.
- **Відтворення** — definition з `groups` на `<field>` (`views/thing_views.xml:13`) → 0. З обох значень списку (`:44`)
  → 0 [F run1]. References XML id `w08_group` (`data/thing_data.xml:7`) дають лише оголошення, CSV і `env.ref`. Вони
  не містять `menuitem groups` (`:43`), `<field groups>` (`:14`) і Python `groups=`/`has_group` у
  `models/probe_compl.py:13,20`, хоча definition з цих Python-місць працює [F run8]. Rename id групи залишить їх старими.
- **Як у Odoo** — `groups` — це XML id `res.groups` через кому (можливо з `!`), а невідомий id — помилка при завантаженні вигляду
  чи меню.
- **Частота** — Odoo 18: `groups=` у XML 2973 (з них 2160 не на button/menuitem/template), списків 94. У Python
  `groups=` 1069, `has_group(` 491. Бот: 16 у XML.
- **Де в коді** — `xml_ast_utils.rs::visit_button/visit_menu_item/visit_template` передають у `add_xml_id_result`
  ціле значення атрибута. `visit_field` і загальний вузол `groups` не бачать. `references_xml.rs:228,250` — TODO.
  `references.rs` (~366) для XML id шукає лише в Python-файлах, що залежать від модуля (`dependents` ARCH/ARCH_EVAL).
- **Рішення** — один хелпер розбору `groups`: розділити кому, зняти `!`, кожне значення резолвити окремо, з діапазоном
  значення. Застосувати до будь-якого елемента в definition, hover і references. Для Python-посилань на XML id шукати
  в усіх Python-файлах модулів-залежних, що текстово містять id (як для полів). Обсяг S–M.
- **Критерій готовності** — тест: references групи містять усі п'ять місць фікстури. Definition з другого значення
  списку працює.

### 8. Поля в XML-виразах: `xpath @name`, домени, `context`, `invisible`/`readonly`/`required` (P2)
- **Що не так** — `<xpath expr="//field[@name='total']">`, `domain="[('name', '!=', False)]"`,
  `invisible="not total"`, `<field name="domain">[('total', '>', 0)]</field>` в action, `context="{'default_name': name}"`.
- **Відтворення** — `views/thing_views.xml:12,31,40` → definition 0 [F run1]. References `total` не містять `:31`,
  `:12` (`invisible`), `:40` [F run1 «py field total refs», run11]. Rename `total` залишає зламаний вигляд.
- **Як у Odoo** — Odoo перевіряє ці вирази при завантаженні вигляду (`_check_xml`, `_validate_*`). Невідоме поле в
  `invisible`, у домені чи `xpath`, що не знаходить елемент, дає ParseError під час оновлення модуля.
- **Частота** — Odoo 18: `xpath` з `@name` 1558, вирази `invisible/readonly/required/column_invisible` (не літерали) 6576,
  `domain/context/filter_domain` на `field/filter/button` 3432 (17: 1414/5960/3169; 20: 1718/7554/3885). Бот: 3/45/37.
- **Де в коді** — `xml_ast_utils.rs`, `references_xml.rs` (TODO `context` на :178), `references.rs:59` (TODO
  «Odoo specific»).
- **Рішення** — резолвити (а) `@name='x'` у `xpath expr` на моделі вигляду; (б) імена у виразах `invisible` тощо на
  моделі вузла (Python-вираз ruff, вільні імена — поля); (в) домени: перший елемент кортежу — шлях поля на comodel поля
  (для `domain` на `<field>`) або на моделі вигляду (`<filter>`). Для action — на `res_model`. Ризик — неправильна
  модель, тож при сумніві мовчати. Діагностики окремо не додавати, це тема валідації. Обсяг M–L. Почати з `xpath` і
  `invisible` (S–M).
- **Критерій готовності** — references `total` містять `xpath` і `invisible`. Rename оновлює їх. Definition з домену
  поля `partner_id` веде на `res.partner.name`.

### 9. Рядки `mapped/filtered/sorted/grouped`, `read_group`: ні definition, ні completion, ні references (P2)
- **Що не так** — `rec.line_ids.mapped('qty')`, `things.mapped('line_ids.q')`,
  `read_group([], ['total:sum'], ['partner_id'])`.
- **Відтворення** — `models/thing.py:16` (`mapped('qty')`) → definition 0. References `W08ThingLine.qty` його не
  містять, тож rename поля залишає `mapped('qty')` [F run4]. `models/probe_lsp.py:20` completion `'line_ids.q'` → 0
  [F run3]. `:22` `read_group` → 0. Ключ `write({'tot'})` — completion ✔, definition ✘.
- **Як у Odoo** — рядок — це шлях поля (`BaseModel.mapped` → `_mapped_func`). Невідоме поле дає KeyError у рантаймі.
- **Частота** — Odoo 18: `mapped('…')` 2950, `filtered('…')` 455, `sorted('…')` 350, `grouped('…')` 121,
  `read_group/_read_group` 826. 20.0: 3212/586/539/233/1104. Бот: 20/5/0/1/5 (`tools/count_py.py`).
- **Де в коді** — `features/completion.rs::complete_call` (ExpectedType для аргументів), `goto_utils`/`ast_utils`
  (definition рядків), `references.rs::references_in_strings`. Останній резолвить рядки «як definition», тому успадковує
  ту саму прогалину. Тип результату `mapped` уже обчислюється (`python_arch_eval_hooks.rs::eval_mapped`).
- **Рішення** — дати першому рядковому аргументу `mapped/filtered/sorted/grouped` очікуваний тип «шлях поля моделі
  отримувача». Те саме для `read_group(domain, fields, groupby)` і `_read_group(domain, groupby, aggregates)`:
  `field:agg`, `field:granularity`. Definition, completion і references підтягнуться разом. Обсяг S–M.
- **Критерій готовності** — тест: definition `mapped('qty')` → поле. References `qty` містять `mapped`. Completion
  `'line_ids.q'` → `qty`.

### 10. Completion у пунктах `with` повертає імена області замість атрибутів (P2)
- **Що не так** — `with self.env.cr.savepoint():`, `with self.en|`.
- **Відтворення** — `models/probe_compl.py:18`: completion після `self.en` і `self.env.c` дає `names, DUP, models, …`
  (імена області), а в звичайній інструкції `self.env.u` → `user` [F run10]. Hover там працює [F run9].
- **Як у Python** — пункт `with` — звичайний вираз.
- **Частота** — `with` в Odoo 18: 8776, з атрибутним доступом у пунктах 8091 (17: 6436, 20: 10 555). Бот: 402.
- **Де в коді** — `server/src/features/completion.rs::complete_with_stmt` (TODO «complete with items» на :278).
  Пункти не обробляються, далі спрацьовує загальне доповнення імен.
- **Рішення** — розкоментувати й довести: для пункту, що містить offset, — `complete_expr(item.context_expr)`, а для
  `optional_vars` нічого не доповнювати. Обсяг S.
- **Критерій готовності** — тест у `tests/odoo/test_completion.rs`: `with self.env.` дає `cr`, `user`…

### 11. Comprehension: completion, hover і definition на змінній циклу (P2, залежить від дослідження 03)
- **Відтворення** — `models/probe_compl.py:17` `[t.name for t in things]`: hover на `t` і `t.name` → null,
  definition → 0, completion після `t.` → імена області [F run8/run9].
- **Пояснення** — тип змінної comprehension-а не обчислюється (див. `03-generics-and-type-system.md`, межа 1, і рішення
  там). Окремо від типів: `completion.rs::complete_list_comp` (TODO :547) маршрутизує в елемент лише для
  `RECORD_VALUES_LIST`. Після виправлення 03 треба ще й викликати `complete_expr(elt)` для будь-якого очікуваного типу
  (S). Так само для set-, dict-comprehension і генератора.

### 12. Rename моделі пропускає `model_<x>` XML id, `<function model>` і `.po` (P2)
- **Відтворення** — rename `w08.thing` → `w08.item` [F run3 «rename model str»] змінює `_name`, `Many2one('w08.thing')`,
  `model=`, `res_model`, `env['…']`. Без змін залишаються `security/ir.model.access.csv:2` (`model_w08_thing`, який Odoo генерує з
  назви моделі), `data/thing_data.xml:11` (`<function model="w08.thing">`) і `i18n/uk.po` (`field_w08_thing__name`).
- **Як у Odoo** — `ir.model` має XML id `model_<назва з _>`, поля — `field_<модель>__<поле>`. Після rename старий id
  не існує, і завантаження CSV падає.
- **Частота** — практично кожен модуль із моделями має `ir.model.access.csv` з `model_…:id`.
- **Рішення** — у rename моделі додати правки `model_<old>` → `model_<new>` у CSV/XML (`ref=`, `:id`-колонки), `model=`
  у `<function>`. Для `.po` — лише попередження в результаті (або правки, якщо підтримати `.po`, п. 15). Обсяг S–M.
- **Критерій готовності** — тест rename моделі з CSV-правкою `model_id:id`.

### 13. CSV: немає hover, completion, documentHighlight, documentSymbol (P3)
- **Відтворення** — `security/ir.model.access.csv`: hover на `model_w08_thing` → null, completion → null,
  documentHighlight → 0, documentSymbol → null [F run1, run11]. Definition і references при цьому працюють.
- **Де в коді** — `hover.rs::hover_csv` (заглушка, повертає `None`). `handle_autocomplete` не має гілки CSV.
  `references.rs::get_references_in_file` не має гілки `CsvFile`.
- **Рішення** — hover через `GotoUtils::get_symbols_csv`, як для XML (S). Completion XML id і `model_…` у колонках
  `:id` (S–M). Підсвічування в самому файлі (S).

### 14. `__manifest__.py`: немає completion у `depends`/`data`, немає переходу до бандлів `assets` (P3)
- **Відтворення** — completion у `'web'` (`depends`) → 0 items. У шляху `data` → 0. Definition `'web.assets_backend'` → 0
  [F run1, run12]. Шляхи відкриваються через documentLink (7 посилань) [F].
- **Рішення** — completion імен модулів з `module_index`, шляхів файлів модуля, назв бандлів (S–M).

### 15. `.po/.pot` не обслуговуються (P3)
- **Відтворення** — `i18n/uk.po`: hover і definition на `w08_lsp.field_w08_thing__name` → null [F run1].
- **Як у Odoo** — коментарі `#: model:ir.model.fields,field_description:<module>.field_<model>__<field>`,
  `#: model:<model>,<field>:<xml_id>`, `#: code:addons/<module>/<path>:<line>` вказують на джерело перекладу.
- **Частота** — 19 772 файли `.po/.pot` в Odoo 18.
- **Рішення** — (окремий тип файлу) definition з рядків `#:` до поля, XML id чи коду. Обсяг M, пріоритет низький.

### 16. Інші дрібні межі (P3)
- **Успадкований вигляд без `<field name="model">`** — `views/thing_views.xml:28`: `name` резолвиться на
  `ir.ui.view.name` (`ir_ui_view.py:149`), бо `record_model` залишається `ir.ui.view` [F run1]. В Odoo 17–20 таких
  виглядів 0. Рішення — брати модель вигляду з `inherit_id` (S).
- **`<function model=… name=…>`** — definition 0 [F run1]. 722 в Odoo 18. Рішення — `model` як `<record model>`,
  `name` як метод (S).
- **QWeb-вирази `t-field`/`t-esc`** серверних шаблонів — definition 0 [F run1]. `t-field` — 1389 в Odoo 18. Тип
  змінних QWeb невідомий, тож це M–L і окрема тема.
- **`willRenameFiles`** не оголошено, тож перейменування файлу даних не оновлює `data` маніфесту (S–M).
- **`workspace/diagnostic`** (workspace pull) не підтримано (`workspace_diagnostics: false`). Закриті файли отримують
  push.
- **Watched-glob без `odools.toml`** — `odoo.rs:2295` `**/*.{py,pyi,xml,csv,js,ts}`. Зміну конфігурації поза редактором
  не видно (S: додати `**/odools.toml`).
- **JS**: implementation, rename, signatureHelp → ✘ [F run12]. Див. дослідження 07.

## Частина 2. TODO в `server/src`

`git grep -n "TODO\|FIXME\|XXX\|unimplemented!\|todo!" -- server/src` дає 44 рядки: TODO — 44, FIXME/XXX/`todo!`/
`unimplemented!` — 0. Окрім них є 6 позначок `@todo`, з малої літери. Їх ця вибірка не ловить, і тут вони не
розбиралися. Групи нижче. «Відтворення» — фікстура `addons/w08_todo` (CLI) або `ws/w08_lsp` (LSP).

### А. Реальні межі для користувача (13)

| TODO | Функціональність | Відтворення / ефект | Пріоритет |
|---|---|---|---|
| `python_arch_eval.rs:539` (cyclic evals) | тип змінної при самопосиланні | хибна OLS01007 `todo.py:121` (межа 3) | **P1** (рідко) |
| `completion.rs:278` (with items) | completion | імена замість атрибутів `probe_compl.py:18` (межа 10) | P2 |
| `completion.rs:547` (list comp) | completion | лише `RECORD_VALUES_LIST` (межа 11, разом з 03) | P2 |
| `references.rs:59` (Odoo-specific refs) | references/rename | вирази, `xpath`, `groups`, `eval`, `mapped` (межі 6–9) | P2 |
| `references_xml.rs:228`, `:250` (groups) | references/rename XML id груп | `menuitem/template groups` не знайдено (межа 7) | P2 |
| `references_xml.rs:178` (context) | references полів у `context` | `{'default_name': …}` не знайдено (межа 8) | P3 |
| `references.rs:366` (XML id по всіх модулях) | references XML id | обхід усіх data-файлів дерева залежностей (повільно), але Python-файли без ARCH-залежності пропускаються (межа 7) | P3 (перф.) |
| `python_odoo_builder.rs:255`, `:259` (`_rec_name`) | валідація/навігація | `_rec_name = 'nope'` (`todo.py:65`) → мовчання. Odoo: `AssertionError: Invalid _rec_name` при завантаженні реєстру (`odoo/models.py:3709`, 20.0: `orm/model_classes.py:468`). Completion і definition у рядку → 0 (`probe_more.py:10`, F run5). Поле `rec_name` у `model.rs` ніде не читається. `_rec_name` — 132/136/134/138 на версію | P3 |
| `xml_validation.rs:264` (check type) | валідація значень `<field>` | `<field name="qty">abc</field>` → мовчання, Odoo `int('abc')` → ValueError (`convert.py:420`). Boolean приймає будь-що (`str2bool`), тож мовчати. Перевірку робити як `int()`/`float()` Python (пробіли, `_`, `1e3`) | P3 |
| `import_resolver.rs:625` (symlinks) | completion імпортів | `from . import zz_` не пропонує симлінк-файл і симлінк-пакет (F run6: лише `zz_plain`, `zz_plainpkg`). `DirEntry::file_type` не йде за симлінками. Резолв імпорту через симлінк працює | P3 |
| `symbol_table_impl.rs:1969` (bases of co-models) | completion членів моделі | метод Python-бази іншого класу моделі не пропонується (`probe_more.py:14`, F run5). Definition і OLS01007 працюють (`mixin.py:13`, `todo.py:71`). Таких класів в Odoo 2/1/0/0 | P3 |
| `document_symbols.rs:224`, `:235`, `:246` (split evaluations) | outline | `DUP` двічі для `if/else` (F run8) | P3 |
| `python_arch_builder.rs:735`, `:749` (default) | signature/hover | значення за замовчуванням показано як `…` (`search(domain, offset=…, …)`, F run12). Тип параметра з default при цьому виводиться (`todo.py:41` OLS01007) | P3 |

### Б. Застарілі або виконані (7)

| TODO | Чому застарів (перевірено) |
|---|---|
| `evaluation.rs:1049` («only evaluate if one function») | виклик імені з кількома функціями оцінює всі кандидати: `fn = t1 if flag else t2; fn().move_to_end()` → OLS01007 (`todo.py:36`) |
| `evaluation.rs:1072` (diamond signatures) | коментар стоїть у гілці `base_evals.is_empty()`; перевірку «не для всіх визначень» уже робить OLS01009 (`todo.py:127`) |
| `import_resolver.rs:203` («multiple values») | код уже збирає всі символи (`flat_map` → `Vec`) |
| `symbols/manifest_create.rs:29` (модулі з однаковою назвою) | порожній `if`; затінення модулів зроблено окремо (OLS04021, `tests/odoo/test_shadowed_modules.rs`) |
| `odoo.rs:1444` (invalid modules) | рішення фактично прийнято: модуль без залежності будується останнім і має OLS04010 на маніфесті (`w08_todo_bad`, плюс OLS03002 на `_inherit`). Видимого ефекту немає, достатньо переписати коментар |
| `server.rs:344` («non-0 index disconnect») | будь-який розрив каналу вже веде до `shutdown_threads` |
| `ext_symbol_store.rs:97` (позиція ext-символів) | атрибути `self.x = …` у Python видно незалежно від позиції; ігнорувати позицію — правильно |

### В. Технічний борг без видимого ефекту (19)

- **Тип і оцінка виразів**: `evaluation.rs:1663` (subscript бере лише першу оцінку. `v[0].move_to_end()` при
  `v = ['x']`/`[od()]` → мовчання, `todo.py:25`; хибних не знайдено, `recs[0].flag` на об'єднанні моделей теж мовчить,
  `todo.py:88`; P3), `python_utils.rs:132` (розпакування з `*`: крайні цілі правильні, OLS01007 на `todo.py:12,14`; тип
  зірочки невідомий, `:16`; див. 03), `python_arch_eval.rs:903` (дерево `not_found_path` для бази класу: залежність
  ARCH_EVAL додається через `deps`, ефект не відтворено), `python_arch_eval.rs:1267` (`for/else`: `todo.py:51`
  мовчить, хибних немає), `variable_symbol.rs:61` (`is_type_alias`), `type_info.rs:169` (дескриптори в hover; не
  перевірено), `symbol_table_impl.rs:1882` (порядок у `all_members`), `symbol_table_impl.rs:2102` (рефакторинг
  хука), `python_validator.rs:753` (клас-модель поза модулем не перевіряє `_inherit`; в Odoo такий клас і так падає на
  `assert module.startswith('odoo.addons.')`, `models.py:241`).
- **Completion**: `completion.rs:161` (у базах класу пропонується будь-що, а не лише класи), `:1012` (scope за початком
  виразу), `:1023` (контекст), `:1351` (фільтр за залежностями; є `ac_filter_model_names`), `:1425` (сортування за
  відстанню класу).
- **Продуктивність**: `semantic_tokens.rs:386` (база ланцюга атрибутів резолвиться для кожної ланки, O(n²) на довгих
  ланцюгах).
- **Інфраструктура**: `main.rs:42` (`set_var` до запуску потоків — зараз безпечно), `server.rs:169` (`save` потрібен для
  `odools.toml`, не вимикати), `owl_virtual.rs:945` (дубль конвертера діапазонів), `utils.rs:114` (`is_symlink_cs`
  ніде не викликається і завжди дає `false`, бо `canonicalize` уже розкриває симлінк; видалити).

Підсумок за групами: А — 18 рядків TODO (13 тем), Б — 7, В — 19. Разом 44.

## Пункти для ROADMAP

- [ ] **P1** Поля вкладених o2m/m2m-підвиглядів резолвити на comodel (definition, hover, references, rename) — зараз rename поля моделі змінює чуже поле у вигляді, 408+ місць в Odoo 18 (розділ «Поля вкладених підвиглядів…»)
- [ ] **P1** Відповідати `MethodNotFound` на неоголошений запит замість `panic!` у `server.rs::forward_message` — `typeDefinition` валить сервер (розділ «Неоголошений запит…»)
- [ ] **P1** Обчислювати праву частину присвоєння до прив'язки імені (`x = A if x is None else x`) — хибна OLS01007, TODO `python_arch_eval.rs:539` (розділ «Самопосилання в присвоєнні…»)
- [ ] **P2** Автодоповнення в XML даних і виглядів: імена полів, `ref`/`groups`/`parent`/`inherit_id`, `model`, методи `button` (розділ «У XML даних і виглядів немає автодоповнення»)
- [ ] **P2** XML id меню й серверних шаблонів у XML: `menuitem parent`/`id`, `template id`/`inherit_id`, `t-call`; `add_xml_id_result` без фільтра `XmlRecord|PythonClass` (розділ «Посилання на menuitem…»)
- [ ] **P2** `eval="ref('…')"`: definition, references, rename (розділ «`eval="ref('…')"`…»)
- [ ] **P2** `groups=` будь-де і списком: definition і references; Python `groups=`/`has_group` у references XML id (розділ «`groups`…»)
- [ ] **P2** Поля в `xpath @name`, `invisible`/`readonly`/`required`, доменах і `context` XML — definition і references, щоб rename не ламав вигляди (розділ «Поля в XML-виразах»)
- [ ] **P2** Рядки `mapped/filtered/sorted/grouped` і специфікації `read_group/_read_group` як шляхи полів: definition, completion, references (розділ «Рядки `mapped`…»)
- [ ] **P2** Completion у пунктах `with` (TODO `completion.rs:278`) (розділ «Completion у пунктах `with`…»)
- [ ] **P2** Completion в елементі comprehension для будь-якого очікуваного типу (TODO `completion.rs:547`), після типів comprehension з дослідження 03 (розділ «Comprehension…»)
- [ ] **P2** Rename моделі оновлює `model_<x>` XML id (CSV `:id`, `ref=`) і `<function model>` (розділ «Rename моделі…»)
- [ ] **P3** CSV: hover (`hover_csv`), completion XML id, documentHighlight (розділ «CSV…»)
- [ ] **P3** Маніфест: completion `depends`, шляхів `data`, назв бандлів, definition бандла (розділ «`__manifest__.py`…»)
- [ ] **P3** `_rec_name`: діагностика неіснуючого поля (Odoo `AssertionError`), completion/definition; прибрати невикористане `rec_name` або використати (TODO `python_odoo_builder.rs:255,259`)
- [ ] **P3** Перевірка типу значення `<field>` у даних як `int()`/`float()` Odoo (TODO `xml_validation.rs:264`)
- [ ] **P3** Completion імпортів бачить симлінки (TODO `import_resolver.rs:625`)
- [ ] **P3** Модель успадкованого вигляду без `model` брати з `inherit_id`; `<function model name>` definition (розділ «Інші дрібні межі»)
- [ ] **P3** `willRenameFiles` для файлів даних (оновлення `data` маніфесту), `**/odools.toml` у watched-glob (розділ «Інші дрібні межі»)
- [ ] **P3** `.po/.pot`: definition з коментарів `#: model:`/`#: code:` (розділ «`.po/.pot` не обслуговуються»)
- [ ] **P3** Outline без дублів імен з гілок (TODO `document_symbols.rs:224,235,246`); показ значень за замовчуванням у сигнатурі (TODO `python_arch_builder.rs:735,749`); completion членів Python-баз інших класів моделі (TODO `symbol_table_impl.rs:1969`)
- [ ] **P3** Прибрати застарілі TODO (`evaluation.rs:1049,1072`, `import_resolver.rs:203`, `manifest_create.rs:29`, `odoo.rs:1444`, `server.rs:344`, `ext_symbol_store.rs:97`) і мертвий `utils.rs::is_symlink_cs`

## Що не підтвердилось

- **Симлінковані модулі в addons path** (підозра через `read_dir().file_type()` у `odoo.rs:893`). Модуль-симлінк, від
  якого залежить звичайний модуль, завантажується в обох режимах (`modules_scope` `all` і `dependencies`): hover і
  OLS01007 працюють (LSP-проба `lnonly/w08_user` → `self.env['w08.ln'].ln_m()`). Сценарій відтворюється вручну, у `run.sh`
  не входить. CLI-вивід з `-t` на симлінк порожній через фільтр tracked-папок, а не через завантаження.
- **Виклик імені з кількома функціями** (TODO `evaluation.rs:1049`) — оцінюються всі (OLS01007 на `todo.py:36`).
- **Параметр із default без анотації** (TODO `python_arch_builder.rs:735`) — тип з default виводиться (`todo.py:41`).
- **Subscript об'єднання** (TODO `evaluation.rs:1663`) — хибної діагностики не дає: `recs[0].flag` на
  `w08.todo.noname | w08.todo` мовчить (`todo.py:88`), як і `recs.flag`.
- **Модуль з невідомою залежністю** (TODO `odoo.rs:1444`) — OLS04010 на маніфесті, модуль аналізується.
- **Python-мікс-ін в іншому класі моделі** — definition і перевірка аргументів працюють, бракує лише completion.
- **Completion полів у `write({...})`, `related=`, `@api.depends`, доменах, `_order`, `compute=`, XML id в `env.ref`** —
  працює [F run3]. Порожній `_order 'nam'` — правильна відповідь: у моделі немає поля, що починається з `nam`.
- **XML-валідація arch-полів** не дає хибних діагностик на підвиглядах (поля arch не перевіряються, межа 1 стосується
  лише навігації й rename).

## Додаток

Усі команди — з `cwd /home/whoami/odoo-ls/server`.

- Матриця й межі (LSP-клієнт через stdio, `tools/lsp.py` + `tools/start.py`, ~4 с на запуск):
  ```bash
  F=server/docs/research-1.9.0/fixtures/08-lsp-features
  T=<тимчасова тека> $F/run.sh            # усі runN.py + CLI w08_todo → stdout
  T=<…> $F/run.sh run1                    # лише матриця
  ```
  `run.sh` копіює `ws/` і `addons/` у `$T` і створює `odools.toml` (`odoo_path`, `addons_paths`, `python_path`,
  `tsserver_command`). Також створює симлінки `zz_linked.py`, `zz_linkpkg` для TODO `import_resolver.rs:625`. Середовище:
  `B` (бінарник), `PY` (python модулів), `O` (Odoo 18), `TSSERVER`. Результат цього дослідження — `result-18.0.txt`.
- Частота (лише читання):
  ```bash
  F=server/docs/research-1.9.0/fixtures/08-lsp-features/tools
  for v in 17.0 18.0 19.0 20.0; do python3 $F/count_xml.py ~/odoo_linter/.odoo-src/$v; done      # eval ref, groups, xpath, вирази, t-call…
  for v in 17.0 18.0 19.0 20.0; do python3 $F/count_subview.py ~/odoo_linter/.odoo-src/$v; done  # поля підвиглядів
  for v in 17.0 18.0 19.0 20.0; do python3 $F/count_py.py ~/odoo_linter/.odoo-src/$v; done       # mapped/filtered/... рядки
  for v in 17.0 18.0 19.0 20.0; do python3 $F/count_with.py ~/odoo_linter/.odoo-src/$v; done     # with, _rec_name
  for v in 18.0 19.0 20.0; do python3 $F/count_selfassign.py ~/odoo_linter/.odoo-src/$v <scratch>/whole-$v-star.json; done
  for v in 17.0 18.0 19.0 20.0; do python3 $F/count_mixin.py ~/odoo_linter/.odoo-src/$v; done
  ```
  Ті самі скрипти з `~/odoo_bot_18/addons` дають числа для бота (лише кількості).
  Поле `subview_fields` у `count_xml.py` рахує всі поля arch і не використовується — правильне число дає `count_subview.py`.
- Перелік TODO: `git -C /home/whoami/odoo-ls grep -n "TODO\|FIXME\|XXX\|unimplemented!\|todo!" -- server/src`.
