# 06. Діагностики OLS на самому Odoo: перевірка поштучно

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

`--parse` усього Odoo з HEAD дає OLS-діагностик (без lint): 18.0 — 662, 19.0 — 701, 20.0 — 771. Кожну
згруповано за кодом і шаблоном повідомлення, а кожну групу перевірено за сирцями Odoo (рядок, поведінка в
рантаймі; бібліотеки — у контейнері Odoo 18). Результат: **хибних (код правильний у рантаймі) — 314 / 319 / 377**,
спірних (стиль, мертвий код, середовище, свідомі рішення Odoo) — 231 / 268 / 299, **справжніх — 117 / 114 / 95**.
Хибні складаються з ~20 класів, майже кожен з одною причиною в сервері й малим виправленням (S): класи в функціях
(OLS03024 на звичайних класах, 55/49/72), CSV-рядки, коротші за заголовок (82 у 20.0, і через них губляться XML id),
імена `x_` (39 у кожній версії), моделі, оголошені в циклі (42/42/0), `BaseModel` як модель (18/15/15),
перевизначення зі зміненою сигнатурою (OLS01009, 25/11/13), функція в атрибуті екземпляра (OLS01007, 10/14/11),
runtime-перевірки, яких сервер не читає (`a and b`, змінна, модуль поза addons path — 50/46/54), шаблони-розширення
(OLS05072, усі 30), `One2many` на Integer-інверсі, `@api.depends` в абстрактній моделі тощо. Серед справжніх є
справжні помилки Odoo: `TypeError` у `certificate` 19/20 (`check_valid_signature_algorithm`), `mail=` замість `email=`
(l10n_my_edi 18), `_notify_progress` без `done/remaining` (auth_signup 18), неіснуючі поля/методи (gamification,
l10n_ch_pos, nemhandel, hr_skills). Рекомендовано: P1 — 16 малих виправлень (разом прибирають ~300 хибних на версію,
усі Error/Warning, крім OLS03024), P2 — політика для перевірок модуля поза addons path і severity OLS03019.

## Межі

Нумерація F01…F21 — класи хибних діагностик; «Кількість» — 18.0 / 19.0 / 20.0 з `tools/classify.py`. Фікстура:
`fixtures/06-diagnostics-stock/addons/diag_stock_probe` (модуль з `depends: ['base']`), вивід сервера —
`fixtures/06-diagnostics-stock/result-18.0.txt` (рядки нижче посилаються на нього).

### F11. OLS03024 на будь-якому класі всередині функції (не лише моделі)
- **Що не так** — `def info(self): class PsycoConnectionInfo(psycopg2.extensions.ConnectionInfo): ...`
  (`odoo/sql_db.py:651`), `class MockPool:` у `ir_qweb.py`, `class Helper:` у тестах — повідомлення «Models declared
  in a function are not supported».
- **Відтворення** — `models/more.py:36` (`class Helper:` у методі) → OLS03024.
- **Як у Python/Odoo** — звичайний локальний клас; нічого Odoo-специфічного. Мовчки прийняти.
- **Частота** — 55 / 49 / 72 (з 63 / 56 / 82 OLS03024; решта 8 / 7 / 10 — справжні моделі в функціях тестів, там
  інформація доречна). Інформаційна severity, але це найбільша хибна група.
- **Де в коді** — `server/src/core/python_arch_eval.rs::visit_class_def` (~976): умова лише «є батьком FUNCTION».
- **Рішення** — видавати лише коли клас — модель (після `load_base_classes`: серед баз є `BaseModel`, або є
  `_name`/`_inherit`). S, ризику немає.
- **Критерій готовності** — тест: клас у функції без моделей → немає OLS03024; `class M(models.Model)` у функції → є.

### F07. CSV-рядок коротший за заголовок (OLS05069) і втрачені через нього XML id (OLS05001)
- **Що не так** — `crm_iap_mine/data/crm.iap.lead.industry.csv` (20.0, заголовок з `sequence`, рядки без неї),
  `point_of_sale/security/ir.access.csv:62` (20.0, нова колонка `domain` не заповнена).
- **Відтворення** — `data/res.partner.category.csv:3` (`cat_short,Short` при 3 колонках) → OLS05069, і
  `models/more.py:31` `env.ref('diag_stock_probe.cat_short')` → OLS05001: запис з таким рядком сервер **не реєструє**.
- **Як у Python/Odoo** — `convert_csv_import` (`odoo/tools/convert.py:741-760`, 20.0) читає `csv.reader` і віддає рядки
  в `load`; `_extract_records` (`odoo/orm/models.py:1121`) бере значення через `zip(field_paths, row)` — коротший рядок
  дає порожні значення решти полів. `point_of_sale` з таким `ir.access.csv` — базовий модуль, що встановлюється.
  Довший рядок — навпаки, справжня проблема: зайві значення мовчки відкидаються (див. «Справжні»).
- **Частота** — коротші: 1 / 0 / 80 рядків + 0 / 0 / 2 OLS05001 (`website_crm_iap_reveal/tests/test_lead_reveal.py:17`,
  `crm_iap_mine.crm_iap_mine_industry_28`).
- **Де в коді** — `server/src/core/csv_arch_builder.rs` (~88): `csv::ErrorKind::UnequalLengths` → OLS05069 і `continue`
  без `insert_xml_id`.
- **Рішення** — читати `ReaderBuilder::flexible(true)`; коротший рядок — без діагностики (або hint), довший — OLS05069
  («N values, the last M are ignored»); запис і XML id реєструвати завжди. S.
- **Критерій готовності** — тест на CSV з коротким рядком: id відомий, OLS05069 немає; з довшим — OLS05069 лишається.

### F01. Імена `x_` — ручні моделі й поля, створені в базі (OLS03014, OLS03011, OLS03002)
- **Що не так** — `env['x_bananas'].create(...)`, `create({'x_active': False})`, `x_studio_peppol_*` у тестах:
  модель/поле створюються через `ir.model`/`ir.model.fields` (state `manual`) у самому тесті.
- **Відтворення** — `models/probe.py:17` (`'x_custom'` у `create`) → OLS03014, `probe.py:21` (`env['x_custom_model']`)
  → OLS03002.
- **Як у Python/Odoo** — `x_` — простір імен Odoo для об'єктів з бази: `ir.model._is_manual_name`
  (`odoo/addons/base/models/ir_model.py:495`, 18.0) і `ir.model.fields._is_manual_name` (`:1372`); реєстр додає їх
  `_add_manual_models`/`_add_manual_fields`. Статично невідомі — мовчати (краще «невідомо», ніж хибна помилка).
- **Частота** — 39 / 39 / 39 (усі в тестах; у звичайному коді `x_` трапляється в Studio-кастомізаціях).
- **Де в коді** — `core/python_validator/record_values.rs::validate_record_values_arg`, `core/evaluation.rs` (~2567,
  OLS03011), `core/python_arch_eval_hooks.rs` (~1088, OLS03002), `core/python_validator/order.rs`.
- **Рішення** — невідоме ім'я, що починається з `x_`, не повідомляти (модель і поле). S. Ризик: друкарська помилка в
  `x_`-імені не буде видна — прийнятно, бо Odoo сам не знає їх до встановлення.
- **Критерій готовності** — тест: `x_`-модель/поле → тиша; `y_unknown` → OLS03002/OLS03014 як раніше.

### F02. Моделі, оголошені в циклі з f-рядком `_name`
- **Що не так** — `test_import_export/models/models_export_impex.py:40`: `for name, field in MODELS: class
  NewModel(models.Model): _name = f'export.{name}'` — 17 моделей.
- **Відтворення** — на Odoo (`--parse`): OLS03002 на `env['export.integer']` (тести), OLS05001 на `model_export_*` у
  `security/ir.model.access.csv`, OLS03016 на `Many2one('export.integer')`. Фікстуру не робив — це той самий файл Odoo.
- **Як у Python/Odoo** — кожна ітерація створює клас; `MetaModel` реєструє його в модулі; модель існує.
- **Частота** — 42 / 42 / 0 (у 20.0 модуль переписано).
- **Де в коді** — `core/python_odoo_builder.rs::_evaluate_name` (f-рядок не обчислюється), побудова класів тіла циклу.
- **Рішення** — мінімально: f-рядок `_name` з літеральним префіксом → шаблон (`export.*`); невідома модель, що
  збігається з шаблоном модуля в залежностях, — без діагностики (і `model_export_*` у CSV). Повно — розгорнути цикл
  по літеральному списку кортежів. M.
- **Критерій готовності** — тест-модуль з циклом: `env['export.integer']` без OLS03002, CSV-доступ без OLS05001.

### F03. Модель — сам `BaseModel`/`Model` (поля не перевіряти)
- **Що не так** — (1) `Model.write(move, {'date': ...})` з `from odoo.models import Model` (виклик базового `write`
  повз перевизначення, `account/tests/test_account_inalterable_hash.py:149`); (2) метод з анотацією
  `-> models.BaseModel` (`ir.ui.view._get_template_view`, 19.0/20.0) — сервер бере анотацію замість виведеного
  `ir.ui.view`, далі `write({'arch_db': ...})` (`website/models/website.py:859`); (3) у 18.0 методи `BaseModel` у
  `odoo/models.py` (`search([('id', 'in', ...)])`, `order='id'`): `id` додається `_add_magic_fields` (`models.py:278`).
- **Відтворення** — `models/probe.py:26` (`Model.write(partner, {'name': 'b'})`) → OLS03014; `probe.py:60`
  (`-> models.BaseModel`, потім `.write({'name': 'c'})`) → OLS03014.
- **Як у Python/Odoo** — у рантаймі це запис конкретної моделі; `id` є в кожній моделі.
- **Частота** — 18 / 15 / 15 (OLS03014 + OLS03011 «id is not a member of BaseModel» ×4 у 18.0).
- **Де в коді** — `record_values.rs::validate_record_values_arg`, `evaluation.rs` (~2567), `order.rs`; модель береться
  з класу, на якому викликано, або з анотації.
- **Рішення** — якщо модель — абстрактна база ORM без `_name` (`BaseModel`, `Model`, `AbstractModel`,
  `TransientModel`), поля не перевіряти (модель невідома). Окремо (P2): анотація `BaseModel` не повинна витісняти
  точніший виведений тип запису. S.
- **Критерій готовності** — фікстурні рядки 26 і 60 без діагностик; `env['res.partner'].write({'nope': 1})` — з.

### F09. OLS01009 на перевизначенні з іншою сигнатурою
- **Що не так** — `env['ir.config_parameter'].init(force=True)` (`BaseModel.init(self)` проти
  `IrConfigParameter.init(self, force=False)`), l10n_jo_edi: `_get_currency_decimal_places(self, currency_id=None)`
  перевизначає `(self, currency_id)` і викликається без аргументу (13 у 18.0).
- **Відтворення** — `models/probe.py:13` → OLS01009; у тимчасовому модулі: модель з `def init(self, force=False)` і
  `self.init(force=True)` → OLS01009, як і `_inherit`-перевизначення `m(self, flag=False)` → `a.m(flag=True)`; звичайні
  Python-класи (`class B(A)`) — без діагностики.
- **Як у Python/Odoo** — викликається найпохідніше перевизначення (MRO зібраного класу моделі); виклик коректний.
- **Частота** — 25 / 11 / 13 (ще 3 / 5 / 2 OLS01009 на `.write({...})` не розібрано — схоже на кілька можливих типів
  отримувача, не відтворено в модулі з `mail`).
- **Де в коді** — `core/evaluation.rs::process_argument_diagnostics` (~2395): різна кількість помилок між кандидатами →
  OLS01009; кандидати — усі визначення методу в класах моделі.
- **Рішення** — для методів моделі перевіряти лише «листові» визначення (ті, що не перевизначені іншим визначенням у
  залежностях модуля виклику); якщо хоч одне листове підходить — мовчати. M.
- **Критерій готовності** — тест на `init(force=True)` і `_inherit`-перевизначення; регресія: OLS01009 на Odoo −49.

### F10. OLS01007: функція, збережена в атрибуті екземпляра; зв'язаний метод у кортежі; анотація `callable`
- **Що не так** — `self.unaccent = _unaccent if has_unaccent else lambda x: x` (`odoo/modules/registry.py:204`), потім
  `registry.unaccent(sql)` → «_unaccent takes 1 positional arguments but 2 was given»; так само
  `registry._delayed_account_translator(env)` (`account/models/ir_module.py:95`); `for method in (self.db_url_open, ...):
  method('/jsonrpc')`; `guess_mimetype: callable` (анотація вбудованою функцією, `test_mimetypes`, 19.0).
- **Відтворення** — `models/imports.py:26` (`Holder(True).unaccent(1)`) → OLS01007.
- **Як у Python/Odoo** — функція в атрибуті **екземпляра** не стає методом (дескриптор працює лише на класі); виклик з
  одним аргументом правильний.
- **Частота** — 11 / 26 / 12.
- **Де в коді** — `core/evaluation.rs::validate_call_arguments` (контекст `IsAttrOfInstance`): `self` додається для
  будь-якої функції, знайденої як атрибут.
- **Рішення** — не зв'язувати, якщо оцінка атрибута прийшла з присвоєння `obj.attr = <функція>` (не з `def` у тілі
  класу); зв'язаний метод (`self.m`) у кортежі/списку зберігати як зв'язаний; анотацію-функцію (`callable`) вважати
  невідомим типом. S/M.
- **Критерій готовності** — фікстура `imports.py:26` без OLS01007; `def m(self, x)` у класі й `obj.m()` — OLS01007 є.

### F04. Runtime-перевірки, яких сервер не читає
- **Що не так** — (a) у тому ж виразі: `if 'project.task' in self.env and 'is_fsm' in self.env['project.task']`,
  `'stock.lot' not in self.env or not self.env['stock.lot'].has_access(...)`, `hasattr(self, 'invoice_ids') and
  self.invoice_ids`, `'debit_origin_id' in self._fields and move.debit_origin_id`, `'is_downpayment' in line and ...`;
  (b) через змінну/хелпер: `no_service_policy = 'service_policy' not in env[...]` (repair), `has_subcontracting = ...`,
  `cls.ensure_installed('sale')` усередині `_create_sale_order` (account/tests/common.py:863), усі виклики хелпера
  під перевіркою (l10n_hu_edi); (c) модуль/модель поза addons path (Enterprise): `if 'google.drive.config' in self.env`,
  `ensure_installed('account_intrastat')`, `_get('account_accountant').state == 'installed'` / `skipTest`;
  (d) `if 'email_normalized' not in self._fields: raise UserError(...)` (base_setup), (e) `_install_modules([...])` і
  нове середовище (payment onboarding).
- **Відтворення** — `models/probe.py:30` і `:35` (`and`/`or`) → OLS03001; `:41` (`'sale_order_ids' in
  partner._fields and partner.sale_order_ids`) → OLS03028; `:46` (`'documents.document' in self.env`) → OLS03002;
  `:51` (поле `invoicing_switch_threshold` під перевіркою `account_accountant`) → OLS03014.
- **Як у Python/Odoo** — `and`/`or` обчислюються ліниво: права частина виконується лише коли ліва довела наявність;
  `'f' in record` — `BaseModel.__contains__` (поле в `_fields`). Код під перевіркою модуля поза addons path виконується
  лише там, де цей модуль є.
- **Частота** — (a) 12 / 10 / 12, (b) 11 / 12 / 13, (c) 22 / 23 / 27, (d) 1 / 1 / 1, (e) 2 / 0 / 0, імпорт під
  перевіркою 2 / 0 / 1. Разом 50 / 46 / 54.
- **Де в коді** — `core/test_guards.rs::Guards::guarded_in` (лише тіло `if`/`else`/після `return`, не операнди
  `BoolOp`); `Proof::proves`: «A module the server does not know proves nothing»; OLS03002
  (`python_arch_eval_hooks.rs` ~1083) і OLS05003 (~1513) взагалі не звертаються до `is_guarded`; OLS03003
  (`python_validator.rs::check_import_module_in_deps`) теж.
- **Рішення** — (a) P1: у `BoolOp And` операнд i захищений операндами 0..i-1, в `Or` — їхнім запереченням; тернар
  `x if <check> else y` так само. S/M. (d)/(e) P1: `if not <check>: raise` уже «if that stops» — додати форму
  `'f' not in self._fields`; `_install_modules([...])` як `button_immediate_install`. S. (c) P2 (політика): перевірка,
  що називає модуль/модель поза addons path, захищає **лише** те, чого сервер не знає ніде (невідома модель, поле,
  модуль XML id), — так не ховаються помилки відомих модулів; потребує рішення, бо змінює «proves nothing». (b) P3:
  міжпроцедурно (хелпер з `ensure_installed`/`skipTest` на початку).
- **Критерій готовності** — тести `test_guards` на `and`/`or`/тернар; фікстурні рядки 30, 35, 41 без діагностик; для
  (c) — рядки 46 і 51 без діагностик, а `env['sale.order']` без перевірки — з OLS03001.

### F12. OLS05072 на шаблонах-розширеннях OWL
- **Що не так** — `<t t-name="ReceiptHeader" t-inherit="point_of_sale.ReceiptHeader" t-inherit-mode="extension">` у
  двох модулях (l10n_es_pos, l10n_jo_edi_pos), або primary і extension з одним `t-name`.
- **Відтворення** — `static/src/ext_a.xml:4` і `ext_b.xml:3` (два розширення `web.Dialog` з одним `t-name`) → OLS05072.
- **Як у Python/Odoo** — `assetsbundle.py:420` (18.0) генерує `registerTemplateExtension("{inherit_from}", url, ...)`
  — `t-name` розширення не використовується; «already exists» кидає лише `registerTemplate` для primary
  (`web/static/src/core/templates.js:136`).
- **Частота** — 10 / 12 / 8 — усі OLS05072 на Odoo (жодної справжньої пари primary).
- **Де в коді** — `core/xml_validation.rs` (~300-314): порівнюються всі шаблони з таким `t-name`.
- **Рішення** — у пошуку дублікатів враховувати лише primary (без `t-inherit` або з `t-inherit-mode="primary"`). S.
- **Критерій готовності** — тест: два розширення з одним `t-name` → тиша; два primary → OLS05072.

### F08. XML id, які Odoo створює в рантаймі
- **Що не так** — (1) `constraint_<table>_<name>` для SQL-обмежень (`env.ref('test_new_api.constraint_test_new_api_category_positive_color')`);
  (2) префікс `__import__` (base_import, `product/tests/test_import_files.py`, 19.0/20.0); (3) id з XML-файлів, які
  код завантажує `convert_file(env, 'hr', 'data/scenarios/hr_scenario.xml')` (hr_attendance `_load_demo_data`,
  `test_ir_asset.py` → `base/tests/asset_tag.xml`, `mail/tests/test_mail_template.xml`), `ir.model.data.create`,
  `utm._fetch_or_create_utm_medium`.
- **Відтворення** — `models/more.py:32` (`constraint_diag_probe_line_name_uniq` для `_sql_constraints`) → OLS05001;
  `probe.py:54` (`env.ref('__import__.my_record')`) → OLS05003.
- **Як у Python/Odoo** — `ir_model.py:2001` (18.0): `xml_id = '%s.constraint_%s' % (module, conname)`;
  `models.py:1299`: `self._context.get('module', '__import__')` — префікс імпорту; `convert_file` завантажує файл з
  ids модуля.
- **Частота** — (1) 1 / 1 / 1; (2) 0 / 19 / 21; (3) 29 / 32 / 27. Модулі `foo`/`bar`, імпортовані з zip у
  `base_import_module` (11 / 14 / 14), — спірні (модулі створює сам тест).
- **Де в коді** — `core/odoo.rs::generated_xml_id_model` (`module_category_`, `module_`, `selection__`, `field_`, без
  `constraint_`); OLS05003 — `python_arch_eval_hooks.rs` (~1513).
- **Рішення** — (1) додати `constraint_` (→ `ir.model.constraint`) у `generated_xml_id_model` (S); (2) модулі
  `__import__`/`__export__` не повідомляти (S); (3) P2: файли, які модуль передає в `convert_file`/`_load` з
  літеральними аргументами, індексувати як дані модуля (M).
- **Критерій готовності** — фікстурні рядки 32 і 54 без діагностик.

### F15. OLS03022: `One2many` на Integer-інверсі
- **Що не так** — `fields.One2many('rating.rating', 'parent_res_id')` (rating), `('mailing.trace', 'sms_id_int')`,
  `('test_new_api.attachment', 'res_id')`.
- **Відтворення** — `models/more.py:19` → OLS03022.
- **Як у Python/Odoo** — `odoo/fields.py:4652-4660` (18.0) явно обробляє інверс не-`Many2one`: «integer inverses
  (res_model/res_id pairs)»; поле читається пошуком за `inverse_name`.
- **Частота** — 5 / 5 / 1.
- **Де в коді** — `core/python_validator.rs` (~570): дозволено лише `Many2one`/`Many2oneReference`.
- **Рішення** — дозволити `Integer` (рекомендовано разом із `domain` на `res_model`, але Odoo не вимагає). S.
- **Критерій готовності** — фікстурний рядок 19 без діагностики; інверс на `Char` — OLS03022.

### F05. `@api.depends`/домен в абстрактній моделі
- **Що не так** — `stock.replenish.mixin` (AbstractModel) `@api.depends('product_id', 'product_tmpl_id')`, поля —
  у конкретних нащадках; `hr.employee.base` `@api.depends("user_id.im_status", "attendance_state")`;
  `product.catalog.mixin` домен з `display_type` (19.0).
- **Відтворення** — `models/probe.py:69` (`diag.probe.mixin`, `@api.depends('line_ids')`) → OLS03014.
- **Як у Python/Odoo** — `registry._field_triggers` пропускає абстрактні моделі (`odoo/modules/registry.py:504-506`,
  18.0); залежності розв'язуються лише в конкретних моделях, які мають ці поля.
- **Частота** — 5 / 3 / 2.
- **Де в коді** — `core/python_arch_eval_hooks.rs` (~1453/1478, перевірка `depends`), `evaluation.rs` (~2567).
- **Рішення** — в `AbstractModel` невідоме поле в `depends`/домені не повідомляти (або перевіряти на кожній
  конкретній моделі-нащадку в залежностях — M). S.
- **Критерій готовності** — фікстурний рядок 69 без діагностики; той самий `depends` у `models.Model` — з.

### F16. OLS05053: дія меню — батьківський запис `_inherits`
- **Що не так** — `<menuitem action="ir_cron_scheduler_action_ir_actions_server"/>` (`stock/views/stock_rule_views.xml:148`).
- **Як у Python/Odoo** — `_load_records` створює `'{xml_id}_{parent_model.replace(".", "_")}'` для батьків `_inherits`
  (`odoo/models.py:5552`, 18.0); сервер це знає (`SyncOdoo::xml_id_is_known`), але меню перевіряє інакше.
- **Частота** — 2 / 2 / 2. Фікстури немає (рядок Odoo вище).
- **Де в коді** — `core/xml_arch_builder_rng_validation.rs` (~91): `get_xml_ids(...).is_empty()` замість
  `xml_id_is_known`. Так само `core/csv_validation.rs` (~136) перевіряє лише `xml_ids.contains_key`.
- **Рішення** — використати `xml_id_is_known` в обох місцях. S.

### F13. OLS03003 під `try/except ModuleNotFoundError`
- **Що не так** — `try: import odoo.addons.payment_stripe as stripe except ModuleNotFoundError: stripe = None`
  (`payment/models/res_country.py:4-6`).
- **Відтворення** — `models/imports.py:5` → OLS03003.
- **Як у Python/Odoo** — `ModuleNotFoundError` — підклас `ImportError`; імпорт свідомо необов'язковий.
- **Частота** — 1 / 2 / 2.
- **Де в коді** — `core/python_validator.rs` (~300): «safe import» лише для імені `ImportError`.
- **Рішення** — приймати `ModuleNotFoundError`, кортежі з ними, `Exception`/`BaseException`, голий `except`. S.

### F14. Імпорти, які Python розв'язує, а сервер — ні
- **Що не так** — (1) `from collections.abc import Buffer` (20.0, ×9 з OLS01002 `class BinaryValue(Buffer)`);
  (2) приватні імена встановленого пакета: `from lxml.html import _contains_block_level_tag` (19/20);
  (3) `from werkzeug.urls import url_parse, URL` (18.0, `odoo/http.py:180`) — додає monkeypatch Odoo;
  (4) `from odoo.addons import __path__`.
- **Відтворення** — `models/imports.py:2` → OLS02001 `collections.abc.Buffer not found`; `imports.py:31` → OLS02001
  на `_contains_block_level_tag`/`_looks_like_full_html_bytes` (публічні імена того ж файлу знаходяться). (3) у
  контейнері Odoo 18: без `import odoo` `hasattr(werkzeug.urls, 'url_parse')` — False, після `import odoo.http` — True.
- **Як у Python/Odoo** — (1) typeshed: `_collections_abc.pyi` `if sys.version_info >= (3, 12): __all__ += ["Buffer"]`,
  Python 3.12 — є; (2) `lxml/html/__init__.py:917` визначає `_contains_block_level_tag`, `from X import _name` працює
  завжди; (4) у пакета завжди є `__path__`.
- **Частота** — (1) 0 / 0 / 9, (2) 0 / 3 / 3, (3) 4 / 0 / 0, (4) 2 / 1 / 1.
- **Де в коді** — (1) зірковий імпорт не враховує `__all__ +=` (див. `python_arch_builder.rs` ~246, читається лише
  присвоєння `__all__`); (2) **причину не локалізовано** (приватні імена зовнішніх файлів не знаходяться, публічні —
  так); (3) monkeypatch не моделюється.
- **Рішення** — (1) обчислювати `__all__ +=`/`extend` у гілках `sys.version_info` (S); (2) знайти, де відкидаються
  `_`-імена зовнішніх модулів (M); (3) P3 — список відомих патчів Odoo (`odoo/_monkeypatches`) або мовчати на
  `werkzeug.urls`; (4) `__path__`/`__file__`/`__name__` модуля — завжди відомі (S).

### F19. OLS01003 «Multiple definition found for base class»
- **Що не так** — `class Home(odoo.addons.auth_totp.controllers.home.Home)`, `class PsycoConnection(psycopg2.extensions.connection)`,
  `class TestCountry(TestL10n, TestBalanceSheetBalanced)` (20.0: запасні класи, потім умовний імпорт).
- **Як у Python/Odoo** — база — останнє присвоєння імені в модулі; коректно.
- **Частота** — 9 / 9 / 10 (Warning). Окремо не відтворено.
- **Де в коді** — `core/python_arch_eval.rs` (~908/916).
- **Рішення** — брати визначення, видиме в точці (останнє до рядка класу), а при кількох у гілках — усі без
  діагностики. M.

### F06, F17, F20, F21 — дрібні хибні
- **F06 ключ, який забирає перевизначений `create`** — `'write_off_line_vals'` (`account.payment.create`:
  `vals.pop('write_off_line_vals', None)`, `account_payment.py:936`), `'counterpart_account_id'`
  (`account.bank.statement.line.create`, 20.0). 1 / 1 / 2. Рішення (P2, M): ключі, які `create`/`write` моделі в
  залежностях читає через `vals.pop/get('<літерал>')`, вважати допустимими.
- **F17 OLS03019 на записі іншої моделі** — `new_sol = env['sale.order.line'].new(...)`; `new_sol.order_id = False` у
  компуті `sale.order.option` (`sale_management/models/sale_order_option.py:92`). Відтворення: `models/more.py:27`.
  `python_arch_eval.rs` (~600) перевіряє лише, що атрибут — поле, не що запис — `self`/змінна циклу по `self`.
  2 / 0 / 0. Рішення: перевіряти лише присвоєння записам моделі компуту. S.
- **F20 OLS03006 на `domain=()`** — `web_search_read(domain=(), ...)`; порожній кортеж — порожній домен
  (`normalize_domain`: `if not domain`). 1 / 1 / 1. S.
- **F21 OLS03010 на `'|', leaf, *internal_domain`** — `stock/models/stock_quant.py:1510` (18.0): розпакований список
  (один лист або `['&', a, b]`) дає другий операнд. 1 / 0 / 0. Рішення: `*x` невідомої довжини — не рахувати операнди. S.

### Дублікати діагностик
- Одна й та сама діагностика (шлях, рядок, колонка, код, текст) двічі: 5 / 7 / 9 (OLS03024 у вкладених класах
  `ir_qweb.py`, OLS03014 у `survey/tests/test_survey_security.py:46`, OLS03028 у `payment/models/res_company.py:47`).
  Причину не шукав; рішення — дедуплікація перед публікацією (S, P3).

### Спірні (сервер формально правий, але не помилка в рантаймі)
- **OLS03019 (Error)** — компут присвоює інше поле запису (`res_currency.py:435` `company_rate = 1.0` у
  `_compute_inverse_company_rate`, `ir_actions.py:674` `update_path = False`): у рантаймі це запис значення, так
  робить сам `base`. 12 / 16 / 14. Рекомендація P2: severity Warning (не Error).
- **OLS05071 / OLS05075 (Info/Warning)** — стиль імен шаблонів і шаблон у корені файлу (`assetsbundle.py:451`
  обгортає вміст у `<templates>`, тож працює). 168 / 198 / 215 — залишити як є (стиль).
- **Моделі в функціях тестів (OLS03024 на моделях)** — 8 / 7 / 10, межа сервера, інформація доречна.
- **Необов'язкові бібліотеки / платформа / середовище (OLS02001, OLS01001, OLS01002)** — `win32com` під Windows,
  `IPython`/`bpython` в `odoo shell`, `h11`, `pypdf`, `schedule`, `sentry_sdk`, `PyKCS11`, `faker`, `aiosmtpd`,
  `google.oauth2` відсутні в Python сервера (`--python` хоста: усі «missing»), `pdf/__init__.py` вибирає реалізацію
  через `importlib.import_module(SUBMOD)` у циклі. 13 / 13 / 31. Це повідомлення про середовище; можливе P3 —
  не повідомляти імпорт у функції/під `try`, якщо пакета немає в середовищі.
- **OLS03020** (тестові моделі навмисно затіняють), **OLS03023** (`hr.employee.public` — SQL-вид з тими ж id, що
  `hr.employee`), **OLS05039** (`ref=""` дає False), **OLS04016** (множина замість списку в `assets`, працює),
  **OLS06000** (`static template` абстрактного базового класу `MoOverviewBaseBlock`, 20.0, напряму не рендериться),
  **OLS03001** на хелперах тестів, які викликають лише модулі з потрібною залежністю (`mrp_subcontracting/tests/common.py`),
  мертвий тест під `@unittest.skip` (`mrp/tests/test_performance.py:96`, `stock.assign.serial`).

### Справжні (сервер правий) — підтверджені групи
- **Падіння Odoo в рантаймі**:
  - `certificate/models/key.py:331/342` (19.0, 20.0): `def check_valid_signature_algorithm():` без параметрів,
    виклик `check_valid_signature_algorithm(signature_algorithm)` → `TypeError` на кожній перевірці EC/RSA-підпису
    (OLS01007).
  - `l10n_my_edi/models/account_edi_xml_ubl_my.py:472` (18.0): `_retrieve_partner(..., mail=mail)`, параметр —
    `email` (`account/models/partner.py:1122`) → `TypeError` (OLS01008).
  - `auth_signup/models/res_users.py:252` (18.0): `_notify_progress(deactivate=True)`, сигнатура
    `(self, *, done, remaining, deactivate=False)` (`ir_cron.py:734`) → `TypeError` (OLS01010).
  - `gamification/wizard/update_goal.py:19`: `goal.write({'goal_id': ...})` — у `gamification.goal` немає `goal_id`,
    `write` кидає `ValueError("Invalid field ...")` (`models.py:4760`) (OLS03014, усі версії).
  - `l10n_ch_pos/tests/test_frontend.py:35`: поля `contact_address_complete` немає ніде в Odoo 18/19/20 (OLS03014).
  - `l10n_dk_nemhandel/wizard/nemhandel_registration.py:40` (18, 19): `inverse='_inverse_phone_number'` — методу
    немає; `hr_skills/models/hr_employee_skill_log.py:15-16` (18): `compute='_compute_skill_id'` — методу немає
    (`resolve_mro` дає порожньо, падіння при обчисленні) (OLS03018).
  - `account_test/report/report_account_test.py:22`: `account.move` не має `reconciled` (є в `account.move.line`) (OLS03011).
  - `l10n_cz/tests/test_moves.py:57` (18): `bank.rec.widget` (Enterprise) без перевірки; `sale_timesheet/tests/test_sale_timesheet_portal.py:31`
    (20): поле `validated` (Enterprise) без перевірки; `stock_dropshipping/tests/test_purchase_order.py:92` (18):
    `sale.order.project_id` з `sale_project`, що не встановлюється (README regression-1.7.0).
- **Мертвий застарілий код** (поле/модель/метод зник): `website_slides` `_generate_signed_token` (18),
  `l10n_ro_efactura_synchronize` компут без поля (18), `hr_holidays/tests/test_allocations.py:167` (не `test_`-метод),
  `l10n_account_withholding_tax` `_compute_comodel_full_amount` без поля, `website_event/tests/common.py`
  `TestEventQuestionCommon` (19/20, ніде не використовується, `event_type_id` → `event_type_ids`),
  `l10n_ro_edi_stock/tests/common.py:48` (`stock.change.product.qty`), `test_event_full` `write({'state': ...})`
  на `payment.provider` без `state` (20). Разом з попереднім пунктом: 18 / 16 / 13.
- **Неточна залежність, яку Odoo мовчки пропускає** — `hr/wizard/hr_bank_account_allocation_wizard_line.py:20`
  (19): `bank_account_id.symbol` — у `res.partner.bank` немає `symbol`; transient-модель обриває шлях
  (`fields.py:809`), тому без помилки.
- **Помилки в тестах, які очікує сам тест** (`assertRaises`): 16 / 19 / 14 — домени з неіснуючим полем/оператором,
  `order='company_id.name'`, Properties. Правильні; окремо `survey/tests/test_survey_security.py:46`
  (`write({'question': ...})` — поля `question` немає, помилку маскує `AccessError`).
- **OLS05076** — дубльоване поле в записі XML (`convert.py`: `res[f_name] = f_val`, перемагає останнє): 29 / 29 / 30.
- **OLS05069 на довших рядках** — `l10n_in/data/l10n_in.port.code.csv:49` `INGNR6,LIPL-ICD/Marripalem, Guntur` без
  лапок: назва обрізається до «LIPL-ICD/Marripalem»: 5 / 5 / 5.
- **OLS03028** — `super()`/члени, визначені лише в модулях поза залежностями (l10n_fr `_deduce_country_code`,
  pos `_order_fields`, `compute_fiscalyear_dates` в analytic): працює лише завдяки порядку завантаження
  (регресія 1.7.0 це перевірила `e2e/odoo_load_order.sh`): 16 / 19 / 13.
- **OLS03003** — імпорт коду модуля поза залежностями (`account` → `base_vat._ref_vat`, тести → `test_mail`,
  `account_edi`, `hw_escpos` → `hw_drivers`): працює лише бо пакет лежить на диску: 31 / 25 / 19.
- **OLS03001** у тесті модуля без залежності (`payment_asiapay` → `account.move`): 2 / 2 / 2; OLS06001
  (`website_address_autocomplete` тур імпортує `@website_sale`, 20.0): 1.

### Лише в одній версії — чому
- **18.0 (160)**: OLS03003 `hw_drivers` (`hw_escpos`/`hw_posbox_homepage`, у 19 замінені на `iot_drivers`);
  `werkzeug.urls` і `IPython/ptpython/bpython` (код змінено); OLS03011 `id` у `odoo/models.py` (з 19.0 `BaseModel`
  оголошує `id = Id()`); OLS01009 l10n_jo_edi (13, сигнатури змінено); справжні OLS01008/OLS01010/OLS03018, виправлені
  в 19; OLS03010 `stock_quant` (переписано).
- **19.0 (55)**: OLS01007 `guess_mimetype: callable` (11, у 20.0 тест переписано), `fields_properties.py` unaccent;
  OLS03011 `product.catalog.mixin`.
- **20.0 (262)**: OLS05069 80 (`crm.iap.lead.industry.csv` 75 і новий формат `ir.access.csv` з необов'язковою `domain`);
  OLS03024 +30 (нові тести й `orm/cache.py`); OLS02001 +25: `collections.abc.Buffer` (Odoo 20 вимагає Python 3.12+),
  `pypdf` (Odoo 20 перейшов з PyPDF2), `h11` (новий HTTP-сервер), бібліотеки `iot_drivers`/`populate`; OLS06000/OLS06001.
- Зміщення між версіями (той самий код, інший рядок) не рахуються як «лише в одній» — ключ включає текст рядка.

## Пункти для ROADMAP

- [ ] **P1** OLS03024 лише на класах-моделях у функціях — 55/49/72 хибних інформаційних на звичайних класах (розділ «F11»)
- [ ] **P1** CSV: коротший рядок без діагностики, запис і XML id реєструються; OLS05069 лише на довших — 80 хибних у 20.0 і втрачені id (розділ «F07»)
- [ ] **P1** Імена `x_` (ручні моделі й поля бази) не повідомляти як невідомі — 39 Error у кожній версії (розділ «F01»)
- [ ] **P1** Модель без `_name` (`BaseModel`/`Model`, анотація `-> BaseModel`): поля не перевіряти — 18/15/15 (розділ «F03»)
- [ ] **P1** OLS01009: для методів моделі перевіряти лише листові перевизначення — 25/11/13 (розділ «F09»)
- [ ] **P1** OLS01007: функція в атрибуті екземпляра не зв'язується; зв'язаний метод у кортежі; анотація `callable` — 11/26/12 (розділ «F10»)
- [ ] **P1** test_guards: операнди `and`/`or`/тернара захищені попередніми; `'f' not in _fields: raise`; `_install_modules` — 17/11/14 (розділ «F04»)
- [ ] **P1** OLS05072 лише для primary-шаблонів (розширення реєструються без `t-name`) — 10/12/8, усі хибні (розділ «F12»)
- [ ] **P1** XML id `constraint_<table>_<name>` і модулі `__import__`/`__export__` відомі — 1/20/22 (розділ «F08»)
- [ ] **P1** Моделі з f-рядком `_name` у циклі: шаблон імені або розгортання циклу — 42/42/0 (розділ «F02»)
- [ ] **P1** OLS03022: дозволити Integer-інверс `One2many` (`res_id`) — 5/5/1 (розділ «F15»)
- [ ] **P1** `@api.depends`/домен в `AbstractModel` не перевіряти на самій абстрактній моделі — 5/3/2 (розділ «F05»)
- [ ] **P1** OLS05053 і CSV-валидація через `xml_id_is_known` (батьки `_inherits`) — 2/2/2 (розділ «F16»)
- [ ] **P1** «Safe import»: `ModuleNotFoundError`, кортежі, `Exception`, голий `except` — 1/2/2 (розділ «F13»)
- [ ] **P1** `__all__ +=` у гілках `sys.version_info` (`collections.abc.Buffer`); `__path__` пакета; приватні імена зовнішніх модулів — 2/4/13 (розділ «F14»)
- [ ] **P1** Дрібні: OLS03019 лише на записах моделі компуту; `domain=()`; `*list` у домені — 4/1/1 (розділ «F06, F17, F20, F21»)
- [ ] **P2** Перевірка модуля/моделі поза addons path захищає те, чого сервер не знає ніде (Enterprise) — 22/23/27, змінює правило «proves nothing» (розділ «F04»)
- [ ] **P2** XML-файли, завантажені `convert_file`/`_load` з літеральними аргументами, — ids модуля — 29/32/27 (розділ «F08»)
- [ ] **P2** OLS03019 severity Warning: присвоєння іншого поля в компуті працює (так робить `base`) — 12/16/14 (розділ «Спірні»)
- [ ] **P2** OLS01003: база — визначення, видиме в точці класу — 9/9/10 (розділ «F19»)
- [ ] **P2** Ключі, які `create`/`write` моделі забирають з `vals` (`pop/get('<літерал>')`), допустимі — 1/1/2 (розділ «F06, F17, F20, F21»)
- [ ] **P3** Міжпроцедурні перевірки: хелпер з `ensure_installed`/`skipTest`, усі виклики під перевіркою — 11/12/13 (розділ «F04»)
- [ ] **P3** Дедуплікація однакових діагностик перед публікацією — 5/7/9 (розділ «Дублікати діагностик»)
- [ ] **P3** Monkeypatch Odoo (`werkzeug.urls`) — 4/0/0 (розділ «F14»)

## Що не підтвердилось

- «OLS03028 — хибні»: ні. Без runtime-перевірки — справжня крихкість порядку завантаження (регресія 1.7.0,
  `e2e/odoo_load_order.sh`); хибні лише ті, що під перевіркою в тому ж `and` (клас F04a).
- «OLS03003 — хибні, бо імпорт працює»: імпорт справді працює, якщо пакет на диску, але модуль бере код з модуля поза
  своїм графом залежностей — це те, про що діагностика. Хибні лише під `try/except ModuleNotFoundError` і під
  перевіркою (F13, F04).
- «OLS05076 — шум»: ні, кожен — справжній дубль поля в записі; Odoo бере останнє.
- «Короткий CSV-рядок ламає `_extract_records` (`itemgetter_tuple`)»: ні — `get_nono2m_values` викликається лише якщо
  в рядку є o2m-значення (`only_o2m_values` з `and`), а записи будуються через `zip`.
- «OLS01009 на `.write({...})` — те саме перевизначення»: у модулі з `mail` (`mail.alias`, `res.partner`, `res.users`)
  не відтворено; 3 / 5 / 2 лишаються нерозібраними (кілька можливих типів отримувача).
- «Приватні імена lxml відсутні в середовищі»: ні — в lxml 5.2.1 хоста вони є (`hasattr` True); не знаходить сервер.

## Додаток

### A. Групи за кодом (усі OLS-діагностики, E/W/I — severity)

| Код | Sev | 18.0 | 19.0 | 20.0 | Приклад |
|---|---|---|---|---|---|
| OLS01001 | W | 1 | 1 | 1 | `odoo/addons/base/tests/test_ir_mail_server_smtpd.py:76` aiosmtpd.smtp.Session not found |
| OLS01002 | W | 3 | 3 | 5 | `odoo/tools/pdf/__init__.py:89` PdfReaderBase not found |
| OLS01003 | W | 9 | 9 | 10 | `odoo/sql_db.py:651` Multiple definition found for base class |
| OLS01007 | E | 12 | 29 | 15 | `odoo/modules/registry.py:677` _unaccent takes 1 positional arguments but 2 was given |
| OLS01008 | E | 1 | 0 | 0 | `addons/l10n_my_edi/models/account_edi_xml_ubl_my.py:472` _retrieve_partner got an unexpected keyword argument 'mail' |
| OLS01009 | W | 28 | 16 | 15 | `odoo/service/db.py:213` Arguments are not valid for all function or method definitions |
| OLS01010 | E | 1 | 0 | 0 | `addons/auth_signup/models/res_users.py:252` Missing keyword-only argument(s): done, remaining |
| OLS02001 | W | 14 | 12 | 37 | `odoo/tools/appdirs.py:406` win32com.shell.shellcon not found |
| OLS03001 | E | 19 | 18 | 17 | `addons/web/tests/test_click_everywhere.py:78` This model is not in the dependencies of your module. |
| OLS03002 | E | 51 | 52 | 31 | `odoo/addons/base/tests/test_ir_model.py:251` Unknown model. Check your addons path |
| OLS03003 | E | 34 | 27 | 22 | `addons/hw_escpos/controllers/main.py:33` hw_drivers is not in the dependencies of the module |
| OLS03006 | E | 1 | 1 | 1 | `odoo/addons/test_new_api/tests/test_unity_read.py:86` Domains should be a list of tuples |
| OLS03009 | E | 2 | 3 | 0 | `odoo/addons/base/tests/test_expression.py:1002` Invalid comparison operator |
| OLS03010 | E | 1 | 0 | 0 | `addons/stock/models/stock_quant.py:1510` Missing tuple after a search domain operator |
| OLS03011 | E | 11 | 7 | 6 | `odoo/models.py:1615` Invalid search domain field: id is not a member of BaseModel |
| OLS03013 | E | 2 | 2 | 0 | `odoo/addons/base/tests/test_expression.py:993` Invalid dot notation |
| OLS03014 | E | 67 | 65 | 66 | `odoo/models.py:6619` Field does not exist on model or not in dependencies |
| OLS03016 | E | 4 | 3 | 0 | `odoo/addons/test_read_group/models.py:182` Field comodel_name's values does not exist |
| OLS03018 | E | 3 | 1 | 0 | `addons/hr_skills/models/hr_employee_skill_log.py:15` Method does not exist on current model |
| OLS03019 | E | 14 | 16 | 14 | `odoo/addons/base/models/res_currency.py:435` Compute method not set to modify this field |
| OLS03020 | W | 4 | 4 | 2 | `odoo/addons/test_testing_utilities/models.py:133` Model ... is shadowing an existing model |
| OLS03022 | E | 5 | 5 | 1 | `odoo/addons/test_new_api/models/test_new_api.py:341` Inverse field is neither a Many2one nor a Many2oneReference field |
| OLS03023 | E | 3 | 2 | 2 | `addons/hr_gamification/models/hr_employee.py:18` Inverse field employee_id is not pointing to the current model |
| OLS03024 | I | 63 | 56 | 82 | `odoo/sql_db.py:651` Models declared in a function are not supported by OdooLS |
| OLS03028 | W | 26 | 29 | 27 | `addons/l10n_fr/models/res_partner.py:22` '_deduce_country_code' is only defined through indirect inheritance |
| OLS03029 | E | 1 | 1 | 1 | `odoo/addons/base/tests/test_expression.py:1416` Invalid order: only `.id` is allowed |
| OLS03030 | E | 1 | 1 | 1 | `odoo/addons/test_new_api/tests/test_properties.py:2137` the Properties field 'attributes' is followed by ... |
| OLS04016 | E | 1 | 1 | 1 | `addons/crm_livechat/__manifest__.py:22` Bundle content should be expressed with a list of strings |
| OLS05001 | E | 45 | 48 | 26 | `odoo/addons/base/tests/test_ir_asset.py:21` Unknown XML ID |
| OLS05003 | E | 18 | 41 | 44 | `addons/web/tests/test_click_everywhere.py:81` Unknown module |
| OLS05039 | E | 2 | 2 | 2 | `addons/website_crm_partner_assign/data/crm_lead_demo.xml:18` Empty XML ID |
| OLS05053 | E | 2 | 2 | 2 | `addons/stock/views/stock_rule_views.xml:148` Action with id '...ir_actions_server' does not exist |
| OLS05069 | W | 6 | 5 | 85 | `addons/l10n_hu/data/res.bank.csv:21` CSV record has 9 fields but expected 10 |
| OLS05071 | I | 167 | 195 | 211 | `.../js_templates.xml:3` template names with the format module_name.template_name |
| OLS05072 | E | 10 | 12 | 8 | `addons/l10n_es_pos/.../receipt_header.xml:3` Duplicate template ID |
| OLS05075 | W | 1 | 3 | 4 | `addons/mail/static/src/core/web/messaging_menu_quick_search.xml:1` template at the root of the file |
| OLS05076 | W | 29 | 29 | 30 | `addons/calendar/data/mail_template_data.xml:11` Duplicate declaration of field 'lang' |
| OLS06000 | E | 0 | 0 | 1 | `addons/mrp/.../mrp_mo_overview_operations_block.js:25` Template not found |
| OLS06001 | E | 0 | 0 | 1 | `addons/website_address_autocomplete/static/tests/autocomplete_tour.js:3` 'website_sale' is not in the dependencies |

### B. Класи (вивід `tools/classify.py`, 18.0 / 19.0 / 20.0)

```
F01 x_ custom model/field                                        39   39   39
F02 models declared in a loop                                    42   42    0
F03 model is BaseModel/Model                                     18   15   15
F04 runtime check not read (_fields then raise)                   1    1    1
F04 runtime check not read (_install_modules)                     2    0    0
F04 runtime check not read (import)                               2    0    1
F04 runtime check not read (same and/or)                         12   10   12
F04 runtime check not read (variable/helper)                     11   12   13
F04 runtime check on a module not in the addons path             22   23   27
F05 depends/domain in an abstract model                           5    3    2
F06 key popped by create override                                 1    1    2
F07 CSV row shorter than header                                   1    0   82
F08 XML id made at runtime (constraint_)                          1    1    1
F08 XML id made at runtime (convert_file/ir.model.data/...)      29   32   27
F08 XML id made at runtime (import/__import__)                   11   33   35   (з них zip-модулі base_import_module 11/14/14 — спірні)
F09 override with another signature                              25   11   13
F10 annotation `callable` (builtin function)                      0   11    0
F10 bound method through a tuple                                  1    1    1
F10 function stored on an instance                               10   14   11
F11 plain class in a function                                    55   49   72
F12 extension template t-name                                    10   12    8
F13 import in try/except ModuleNotFoundError                      1    2    2
F14 collections.abc.Buffer                                        0    0    9
F14 odoo.addons.__path__                                          2    1    1
F14 private name of an installed package                          0    3    3
F14 werkzeug.urls (Odoo monkeypatch)                              4    0    0
F15 One2many on an Integer inverse                                5    5    1
F16 _inherits parent XML id                                       2    2    2
F17 assignment to a record of another model                       2    0    0
F19 base class with several definitions                           9    9   10
F20 empty tuple domain                                            1    1    1
F21 starred list in a domain                                      1    0    0
S-* (спірні, разом, з zip-модулями F08)                          231  268  299
T-* (справжні, разом)                                           117  114   95
Разом F (без zip-модулів)                                       314  319  377
```

Класифікація правилами (шлях, код, текст рядка, перевірка `assertRaises` вище за відступом); кожне правило
звірене вибіркою з розділів вище (для великих груп ≥10 прикладів, решта — усі). Класи F04 і F08 — найменш точні
(межа між «перевіркою» і «справжнім» визначена вручну для кожного файлу).

### C. Команди

```bash
S=/tmp/claude-1000/-home-whoami-odoo-ls/571a0771-da45-4bc0-a82c-290aba617f38/scratchpad
T=server/docs/research-1.9.0/fixtures/06-diagnostics-stock/tools
# останні події diagnostic з whole-{18,19,20}.0-star.json -> diags.json (у $S/research/w06)
python3 $T/extract.py
python3 $T/classify.py                       # таблиці B; `classify.py '<клас>'` — список місць
python3 $T/ctx.py OLS03014 18.0,19.0 2       # діагностики коду з контекстом сирця
python3 $T/guards.py OLS03002 18.0,19.0,20.0 # рядки перевірок (in env, _get, skipTest, _fields...) до def
# фікстура (cwd /home/whoami/odoo-ls/server, ~4 с):
$T/run.sh $PWD/server/docs/research-1.9.0/fixtures/06-diagnostics-stock/addons 18.0
# закриття встановлення, як в Odoo:
python3 server/docs/regression-1.7.0/tools/closure.py ~/odoo_linter/.odoo-src/18.0 l10n_sg_ubl_pint l10n_sg
# контейнер Odoo 18 (лише читання): monkeypatch werkzeug.urls
docker exec -i odoo-bot18-odoo python3 -c "import odoo, odoo.http; import werkzeug.urls as u; print(hasattr(u, 'url_parse'))"
```

Не перевірялось: діагностики на addons бота (тема — сток Odoo); поведінка Odoo в базі (записи через ORM) — висновки
про рантайм ORM зроблено за сирцями (рядки наведено), не виконанням у базі.
