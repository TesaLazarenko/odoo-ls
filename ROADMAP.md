# Роадмапа odoo-ls (форк)

Стан на 2026-11-30.
Що вже зроблено у форку, описано в [changelog.md](changelog.md).
Наступна версія — [ROADMAP-1.9.0.md](ROADMAP-1.9.0.md): межі покриття, зібрані з досліджень.

Пріоритети:
- **P1** — може зламати сервер або дає помітно хибний результат.
- **P2** — бракує можливостей, на які очікує користувач LSP.
- **P3** — неточності аналізу в рідкісних випадках.

Пункти з власним заголовком описано за схемою **проблема → як вирішити → критерій готовності**.
У списків критерій готовності спільний і стоїть у кінці розділу.
Позначка «не перевірено» означала пункт, знайдений читанням коду й не відтворений запуском. Її мав один пункт —
P1 №1: модуль xml_id у `env.ref()` не звірявся з залежностями (`TODO check module dependencies`). Його виконано
(OLS05078, тести `test_ols05000_2_3_py_file` — рядки `# OLS05078` у `tests/test_env_ref.py`,
`test_auto_install_is_in_dependencies`), `TODO` прибрано (`git grep` його не знаходить). Кожен рядок `env.ref()` того тесту
звірено з установником Odoo 18: де стоїть `# OLS05078`, модуль xml_id не встановлюється разом із модулем тесту, де немає —
встановлюється чи перевірку пройдено (`server/docs/regression-1.7.0/e2e/odoo_env_ref_fixture.sh`). Решта пунктів відтворено
тестом, названим у кожному.
Регресія діагностик на всьому Odoo 18.0/19.0/20.0 щодо `integration-1.7.0` — у
[server/docs/regression-1.7.0](server/docs/regression-1.7.0/README.md): кожну з 1404 різниць підтверджено фактами
самого Odoo (його установник, класи моделей, база з демо-даними), без жодної непідтвердженої; кожну з 1338
лінтерних діагностик бота — парсером acorn і ESLint 8 (`evidence/lint-*.txt`).
Місця в коді названо файлом і функцією або текстом коментаря `TODO`: їх знаходить `git grep`.

## P1

### 1. ✅ `env.ref()` повертає тип запису

Зроблено в `eval_env_ref` (`server/src/core/python_arch_eval_hooks.rs`), тести
`test_env_ref_resolves_record_model`, `test_ols05000_2_3_py_file` і рядки `env.ref()` у
`test_modules_scope_identity`.

- `self.env.ref('module.xml_id')` — екземпляр моделі, для якої оголошено xml_id: `model=` у
  `<record>`, модель файлу CSV, `ir.ui.menu` для `<menuitem>`, `ir.ui.view` для `<template>`,
  `ir.asset` для `<asset>`, `ir.model` для `model_<name>`. Ідентифікатори, які створює реєстр,
  теж мають тип: `base.module_*` — `ir.module.module`, `field_*__*` — `ir.model.fields`,
  `selection__*` — `ir.model.fields.selection`. Невідомий xml_id, `<delete>` і xml_id, оголошений
  для кількох різних моделей, лишаються без типу, як раніше.
- Тип дається лише для xml_id самого модуля чи його залежностей: модуль поза ними може бути не
  завантажений (`modules_scope = "dependencies"`), і тип залежав би від режиму.
- З `raise_if_not_found=False` тип той самий, а діагностик немає.
- Новий OLS05078: xml_id модуля, якого немає в залежностях поточного (так само, як OLS03001 для
  `env['model']`). Не дається для невідомого чи некоректного xml_id (там OLS05001, OLS05002,
  OLS05051) і в `<модуль>/tests/`: тести звертаються до необов'язкових модулів під перевіркою під
  час виконання (`skipTest`, `try … except ValueError`, `ensure_installed`), і на Odoo 18/19/20
  усі 92 такі місця були захищені.

**Зроблено також:**
- [x] У XML `ref` може не мати префікса `module.`: так і в `ref="..."`, і в `eval="ref('...')"` (`ref` контексту
  `convert.py`), які тепер перевіряються однаково: id поточного модуля чи `module.id` встановленого разом із ним
  модуля (OLS05001, OLS05003, OLS05078). Відомим вважається й id, якого немає в даних: побудований реєстром
  (`model_*`, `field_*__*`, `selection__*`, `base.module_*`, `base.module_category_*`), створений
  `ir.model.data._update_xmlids` у даних чи в Python-коді модуля, батьківський запис `_inherits`
  (`<id>_<модель>`), — на Odoo 18/19/20 це прибрало 533 хибні OLS05001. Тести `test_ols05000s_xml_file`.
- [x] Залежності модуля (`ModuleSymbol::is_in_deps`) враховують усе, що Odoo встановлює разом із ними:
  `auto_install`-модулі (`True` — коли встановлені всі `depends`, список — коли встановлені названі; з 18.0
  локалізація з `countries` — ні), ланцюжком, і залежності самих автоматичних модулів (`account` ставить
  `account_payment`, `auto_install: ['account']`, а з ним `payment`); замикання кешується до зміни маніфесту.
  OLS03001, OLS03028 і OLS05078 на такі модулі не даються. Тест `test_auto_install_is_in_dependencies` (обидва
  режими `modules_scope`).
- [x] OLS05078, OLS03001, OLS03028 і OLS03014 (поле в `create`/`write`) на необов'язковий модуль даються, лише коли
  посилання не стоїть за перевіркою, яка **доводить**, що модуль встановлений (`core/test_guards.rs`): рядок у ній
  називає сам модуль, модуль, що його ставить там, де виконується код (замикання модуля коду разом із названим:
  `purchase` у `pos_sale` ставить `purchase_stock`), — як назву, `base.module_<name>` чи префікс XML id, — або модель
  чи член, які оголошують лише такі модулі (`'sale.order' in self.env`, `hasattr(partner, 'check_vat')`), або те,
  що використовується. Модуль, якого сервер не знає (Enterprise), нічого не доводить. Змінні, присвоєні перед тим,
  враховуються. Скрізь: `if` на такій перевірці чи `if … : return/raise/continue` перед кодом. У тестах ще:
  `ensure_installed`, `skipTest`/`raise SkipTest` (безумовно, в `if` на перевірці, в `except` після `try` з
  перевіркою), те саме в `setUp`/`setUpClass`, `skip`/`skipIf`/`skipUnless`, і код усередині `try`. На Odoo 18
  правило знайшло тест `stock_dropshipping`, що перевіряє `project` замість `sale_project` (в Odoo 19 це
  виправлено). Тести — `tests/test_env_ref.py` модуля `module_for_diagnostics`, `ws_guarded` і `ws_t` у
  `test_auto_install_is_in_dependencies`.
  Перевірка має полярність: код має виконуватися лише тоді, коли вона істинна (`not`, `!=`, `not in`, `is None`,
  `== 0`, `elif`/`else` після перевірки, хибної для коду, `skipIf` на хибній перевірці); запис модуля
  (`_get`, `search` без стану в домені, `env.ref('base.module_x')`) доводить установку лише разом зі станом
  `installed`/`to upgrade`, бо Odoo перелічує й невстановлені модулі; `if <не встановлено>:
  <модуль>.button_immediate_install()` — модуль після цього встановлений (Odoo підміняє реєстр середовища); `try`
  захищає лише тоді, коли `except` ловить те, що Odoo кидає без модуля (`env['model']` — `KeyError`,
  `env.ref()` і невідоме поле в `create`/`write` — `ValueError`, член — `AttributeError`). Старий код не
  розрізняв цього: на `ws_guarded`/`ws_t` він мовчав на 4 справжніх помилках і давав 2 хибні діагностики. На
  Odoo 18/19/20 й проєкті бота результат не змінився (0 різниць): кожну з 276 діагностик, прибраних за
  перевіркою, підтвердило незалежне строге читання (`strict_guards.py`) з фактами самого Odoo
  (`server/docs/regression-1.7.0`).
- [x] `docker compose exec <service>`, `docker container exec`, глобальні опції (`--context`,
  `-H`), `podman exec -l` і префікс `sudo` розпізнаються: контейнер сервісу береться з
  `docker compose ... ps -a -q <service>` (перевірено на `odoo-bot18-odoo`; тести `parses_docker_exec`, `compose_service_and_global_options`).
- [x] Odoo й addons у контейнері: `odoo_path` чи шлях `addons_paths`, якого немає на хості, береться з
  контейнера — з bind-монтування напряму, з образу копією раз на образ (з Odoo лише `odoo` і `addons`, переклади
  й картинки — порожніми файлами: 227 МБ замість 1.1 ГБ для Odoo 18), з іменованого тому — копією на кожному
  старті; також `-c`/`-a` у CLI. Каталоги `sys.path`, які контейнер монтує з хоста, теж читаються на місці
  (тести `odoo_and_addons_are_taken_from_the_container`, `bind_mounts_are_read_in_place`; перевірено на
  `odoo-bot18-odoo`).
- [x] Пакет, встановлений у запущений контейнер (`docker exec … pip install`): `docker diff` (без входу в
  контейнер, але 2.7 с) після старту у фоні; змінені копії позначаються застарілими, сервер просить перезапуск
  і наступний старт копіює їх знову; `--parse` перевіряє до використання (тести
  `packages_installed_in_the_container_are_copied_again`, `copies_are_checked_at_start_for_one_run`). Старт
  сервера, як і раніше, викликає лише `docker inspect`.
- [x] Дорогою: діагностики JS і шаблонів давав кожен завантажений модуль, хоч би де він лежав (1409 діагностик
  файлів самого Odoo для `odoo-bot18` з addons Odoo 18, так само з Odoo в розкладці deb) — тепер діагностики мають
  лише файли робочого простору, окремих entry і відкриті; у модулях бота жодна діагностика не змінилась (тест
  `test_shadowed_modules`: модуль Odoo поза робочим простором має діагностику, але не публікує її; кожну з 1409 —
  `server/docs/regression-1.7.0/evidence/botfull-recheck.txt`).

### 3. ✅ `modules_scope = "dependencies"`: те, що бачить лише `"all"`

Опис режиму в [server/docs/memory.md](server/docs/memory.md). Діагностики файлів робочого простору
такі самі, як з `"all"` (тест `test_modules_scope_identity`): посилання на модель, модуль, XML id чи
член моделі з незавантаженого модуля спершу завантажує цей модуль. Зроблено також:

- [x] **Find References** довантажує незавантажені модулі, файли яких містять назву цілі (тест
  `test_modules_scope_references`); перехід і hover розв'язуються в межах залежностей, які
  завантажені в обох режимах, а у файлі поза модулем (скрипт) названі моделі довантажуються.
  У JS-файлі й для назв шаблонів довантажуються модулі, фронтенд-файли яких містять назву.
- [x] **Вивантаження модулів**: коли замикання зменшується (прибрана залежність — і у відкритому маніфесті,
  прибрана тека робочого простору, видалений модуль), модулі поза новим замиканням вивантажуються, крім тих,
  що мають відкритий файл; файли, які використовують їхні моделі, валідуються знову й довантажують те, на що
  код досі посилається. Завантаженим лишається те саме, що й після старту з цим робочим простором (кроки
  `removed_dependency_is_unloaded`, `removed_workspace_folder_unloads_its_modules` тесту `test_modules_scope_dependencies`).
- [x] **Odoo в теці робочого простору.** Власні модулі поряд з Odoo в одній теці: модулі самого Odoo (під
  `odoo_path`) — не корені, а лише залежності інших; якщо інших модулів немає (робочий простір — сам Odoo),
  завантажується все, як і раніше (тест `test_modules_scope_own_modules_next_to_odoo`).
- [x] **Шаблони** знаходяться через індекс назв шаблонів, а не за префіксом назви (тест `test_modules_scope_template_references`).
- [x] **OLS03028** називає перший за назвою модуль, що додає член, в обох режимах; модулі, що
  зв'язують міксин із моделлю, теж довантажуються (тест `test_modules_scope_identity`).
- [x] **Модель, оголошена константою** (`_name = CONST`, також імпортованою з іншого модуля),
  є в індексі (тест `constant_names_are_resolved`).
- [x] **Кеш індексу** прибирається: файли, не використані 60 днів або понад 16 найновіших (тест `old_cache_files_are_pruned`).

## P2 — можливості LSP, яких сервер не оголошує

Сервер (`server/src/server.rs`, `ServerCapabilities`) зараз оголошує hover, declaration,
definition, completion, references, document/workspace symbols і semantic tokens; можливості нижче додано.

- [x] **Rename** (з `prepareRename`) — символ робочого простору (функція, клас, змінна, поле, метод, назва моделі)
  разом із посиланнями в Python, XML і CSV; змінюється лише саме ім'я (і всередині рядків та шляхів
  `'partner_id.name'`); символи Python, бібліотек і самого Odoo не перейменовуються (`features/rename.rs`, тести
  `test_rename`, `test_rename_field_and_model`). Для цього **Find References** тепер знаходить поле чи метод у
  рядках (`related=`, `@api.depends`, домени, `mapped('x')`), розв'язуючи їх так само, як перехід до визначення.
- [x] **Code actions** — швидкі виправлення: модуль поза залежностями (OLS03001, OLS03003, OLS03028, OLS05078,
  OLS06001) — додати його в `depends` маніфесту; неіснуюча назва (OLS03002 модель, OLS03011/OLS03014 поле,
  OLS05001 xml_id) — найближчі наявні назви, які діагностика несе в `data` (`features/code_action.rs`, тести
  `test_code_action_typo`, `test_code_action_add_dependency`).
- [x] **Signature help** — параметри функції, методу (без `self`) чи конструктора класу під курсором, активний — за
  позицією чи ключовим словом (`features/signature_help.rs`, тест `test_signature_help`).
- [x] **Go to implementation** — визначення методу чи поля в усіх класах моделі (перевизначення через `_inherit`) і в
  підкласах Python; для класу — класи, що його розширюють. **Type hierarchy** (бази Python і моделі `_inherit`/
  `_inherits`; нащадки — підкласи й класи, що успадковують модель) і **call hierarchy** (виклики функції — за її
  посиланнями, згруповані за функцією, з якої викликають; виклики в її тілі) — `features/hierarchy.rs`, тести
  `test_implementation_and_type_hierarchy`, `test_call_hierarchy`.
- [x] **Inlay hints** — тип змінної після імені, коли значення його не показує (`env['...']`, результати методів ORM,
  `mapped('field')`, змінна циклу `for`): модель записів або клас (`features/inlay_hints.rs`, тест `test_inlay_hints`).
- [x] **Code lens** — над методом моделі «N other definitions in the model», якщо його визначають інші класи моделі;
  показує їх (`editor.action.showReferences`) — `features/code_lens.rs`, тест `test_code_lens`.
- [x] **Document highlight** (входження символу у файлі, без пошуку в інших), **folding ranges** (блоки Python,
  імпорти, коментарі, багаторядкові вирази, елементи XML), **document links** (файли `data`/`demo`/`assets` у
  `__manifest__.py`); тести `test_document_highlight`, `test_folding_ranges`, `test_manifest_document_links`.
  Дорогою виправлено: виклик `f()` рахувався посиланням на локальну змінну, яку `f` повертає.
- [x] **Semantic tokens range/delta** — токени діапазону (ті, що починаються в ньому, закодовані від початку файлу) і
  дельта від останніх надісланих токенів документа: одне редагування між спільними початком і кінцем, з невідомим
  id — усі токени (`features/semantic_tokens_delta.rs`, тест `test_semantic_tokens_range_and_delta`).
- [x] **Pull diagnostics** (`textDocument/diagnostic`) — для клієнта, що їх підтримує разом із
  `workspace/diagnostic/refresh`: діагностики відкритих файлів клієнт запитує (з `resultId`, незмінні — звітом
  `unchanged`), після перебудови сервер просить запитати знову; закритих — надсилає як раніше, під час відкриття
  прибирає надіслані, після закриття надсилає знову, тож нічого не двоїться й не губиться
  (`features/pull_diagnostics.rs`, тест `test_pull_diagnostics`). Інші клієнти отримують діагностики як раніше.
- [x] **Форматування** (`formatting`, `rangeFormatting`) файлів Python — форматером проєкту: `ruff format`, інакше
  `black` (з `PATH`, потім модулем налаштованого інтерпретатора, якщо він на цій машині, а не в контейнері), з їхньою
  конфігурацією за шляхом файлу; одне редагування на змінених рядках; помилку форматера сервер пише в лог. Клієнт із
  динамічною реєстрацією отримує її лише для Python, тож інші файли лишаються своїм форматерам
  (`features/formatting.rs`, тест `test_formatting`).

**Готово, коли** можливість оголошено в `ServerCapabilities` і покрито тестом у `server/tests`. Наскрізно, як їх
бачить клієнт (бінарник через stdio, можливості клієнта в JSON, як їх надсилає VS Code), — тест `test_lsp_over_stdio`:
pull diagnostics з `resultId`, `unchanged` і refresh після редагування, повторний push після закриття, semantic tokens
full/delta/range (дельта після редагування дає нові токени), форматування. Він знайшов ваду: `lsp_types` читає
`workspace.diagnostic`, а клієнти надсилають `workspace.diagnostics` (LSP 3.17), тож pull з реальним клієнтом не
вмикався; тепер можливість читається з JSON `initialize`.

## P3 — неточності аналізу

Пункти списку взято з коментарів `TODO` у коді; кожен відтворено тестом, названим у ньому.

- [x] **Generic-типи.** Зроблено, опис у [server/docs/generics.md](server/docs/generics.md),
  код у `server/src/core/generics.rs`. Аргументи типу (`list[Item]`, `dict[str, Item]`) несуться
  обчисленням і підставляються в методи, індексацію й цикли; бази `Generic[...]`/`Protocol[...]`/`List[...]`
  більше не дають хибного OLS01001 (15 в Odoo 19.0, один клас приватного проєкту); працюють
  `Optional`, `X | None`, `type[X]`, узагальнені функції й конструктори, PEP 695. Чого сервер не
  знає, лишається невідомим, а не хибним типом: кортеж різних типів за індексом, рядкові
  посилання (`Mapping[str, "BaseModel"]`), кілька різних результатів перевантажень, методи
  стабів без аргументів типу (незалежно від порядку аналізу). Тести `test_generics`: `test_generic_types_resolve`, `test_optional_and_union`, `test_generic_bases_have_no_diagnostics`, `test_analysis_order_does_not_matter`.
  Зроблено також:
  - [x] члени-дані й властивості generic-класу (`value: T`), `-> Self` з аргументами типу,
    `zip`, прив'язка з іменованих аргументів, точний елемент `tuple[A, B][1]`, `dict(pairs)` (тест `test_generic_types_resolve`, проби `member_value`, `property_value`, `self_value`, `zi`, `kw_box`, `from_pairs_value`);
  - [x] об'єднання кількох типів (`A | B`, кілька перевантажень з різними результатами) — кожен з типів,
    позначений як альтернатива: hover показує `A | B`, а виклик на такому значенні дає діагностику, лише коли
    аргументи не підходять жодному типу (без звуження `isinstance`/`match` значення може бути будь-яким з
    них); об'єднання з `Any` (`X | MaybeNone` у typeshed) відкрите — виклики на ньому не перевіряються (тест `test_bounds_literals_and_unions`);
  - [x] `Literal[...]` — типи його значень; межі й обмеження TypeVar (`bound=`, `TypeVar("T", A, B)`,
    `[T: B]`, також `bound="B"`) — значення типу `T` у тілі; TypeVarTuple (`*args: *Ts`, `Unpack[Ts]`,
    `def f[*Ts]`) — типи аргументів по порядку в `tuple[*Ts]`; виклик значення типу `Callable[[A, B], R]`
    перевіряється (OLS01007/OLS01008, параметри лише позиційні); прив'язка через параметри `Callable`
    робиться для всіх викликів (`map(f, xs)` — `map[R]`, `defaultdict(lambda: Item())`). Опис у
    [server/docs/generics.md](server/docs/generics.md), тести `test_bounds_literals_and_unions`,
    `test_bindings_through_callables`, `test_type_var_tuples`, рядки об'єднань у `ols01009.py`, `Callable`
    у `ols01007.py`. Знайдено й виправлено дорогою: звуження `isinstance` не діяло на першу інструкцію тіла;
    сетер властивості затіняв гетер (`obj.__class__(...)`); лямбди в ітерованому виразі `for` не мали
    символів; `records.mapped('field')` тепер дає записи comodel;
  - [x] декоратори, що змінюють сигнатуру: зроблено, опис у [server/docs/decorators.md](server/docs/decorators.md),
    код у `server/src/core/decorators.rs`. Ім'я декорованої функції означає результат декоратора для
    викликів і атрибутів; зник хибний OLS01007 в одному контролері приватного проєкту й `odoo/api.py` Odoo 18.
    Hover показує «decorated: …»; обгортка `functools.wraps` над обгорткою з іншою сигнатурою
    перевіряється за внутрішньою обгорткою; декоратори класів лишають клас (усі в Odoo 18/20
    повертають аргумент). Виклик об'єкта дає результат його `__call__` (на всьому Odoo 18/19/20
    жодна діагностика не змінилась). Тести `test_decorators` (`test_decorated_call_results`, `test_hover_shows_decorated_value`), `test_ols01007_decorators`.
- [x] **Кілька можливих значень.** Коли за викликаним виразом стоїть кілька функцій, результат виклику — результати
  тих, яким підходять аргументи (як їх зіставляє OLS01007/08/10/11), якщо такі є (`Evaluation::unfit_function_candidates`);
  OLS01009 лишається. Коли поле веде до моделі з кількома головними символами (два класи з тим самим `_name`, клас і
  запис `ir.model`), береться її перший символ; для перевизначень поля з різними comodel — того модуля, що залежить від
  решти (`DeepFieldEvalWalker::get_model_symbol`). Тести `test_call_results_follow_the_fitting_candidates` і рядки
  `twice_declared_comodel` у `test_xml_fields_diagnostics`.
- [x] **Аргумент `*args` у виклику** більше не зупиняє перевірку: `*` літерала (`*(a, b)`, `*[a]`) дає його
  елементи, інакше — невідому кількість, і тоді перевіряються ключові аргументи (OLS01008), обов'язкові
  ключові параметри (OLS01010) і щонайменша кількість позиційних (OLS01007); вираз `*x` обчислюється, тож
  діагностики й посилання всередині нього знаходяться. Тест `test_ols01007` — рядки `r(...)`/`s(...)` в `ols01007.py`.
- [x] **Поля `Properties` у доменах.** Властивості задаються даними під час виконання, тож перевіряється форма
  шляху, як її вимагає Odoo: після поля — рівно одна назва властивості (`props.my_prop`), лише `[a-z0-9_]`;
  до 18.1 (`osv/expression.py`) ще й оператор. Помилка — новий OLS03030; тест `test_ols03030_properties_domain`.
- [x] **Умови `sys.platform`, `os.name`, `sys.version_info`** обчислюються (`core/static_condition.rs`), також
  через `and`/`or`/`not`, `startswith`, `in`, `sys.version_info[:2]`, `.major`: гілка, яку виключає версія чи
  платформа інтерпретатора, не будується, не обчислюється й не перевіряється — у стабах typeshed і в коді
  (на Linux зникли 3 хибні OLS02001 на `import win32service` під `os.name == 'nt'`). Виправлено порівняння
  версій: `sys.version_info >= (3, 12)` на 3.10 було істинним. Платформу дає зонд інтерпретатора; тести
  `core::static_condition::tests`, `test_platform_and_version_branches`.
- [x] **Magic-поля моделі, оголошеної лише в XML** (`id`, `display_name`, `create_uid`, `create_date`, `write_uid`,
  `write_date`) знаходить пошук членів (`get_member_symbol_helper`, гілка `XmlRecord`): Odoo створює таку модель
  через `ir.model._instanciate` як `models.Model` з `_log_access`, тож поля беруться з класу `ir.model`. Домени,
  hover і тип (`create_uid` — `res.users`) працюють так само, як у класу моделі; обхід у
  `validate_record_values_arg` прибрано. Тести `test_xml_fields_diagnostics` (рядки `magic_fields`) і
  `test_xml_model_magic_fields`.
- [x] **Модулі з однаковою назвою** в різних шляхах addons: завантажується перший у порядку
  `odoo.addons.__path__`, як в Odoo (`odoo/addons`, шляхи конфігурації в заданому порядку, потім `addons` Odoo,
  якщо його там немає; раніше порядок шляхів з конфігурації губився, а `addons` Odoo стояв перед ними).
  Маніфест незавантаженого модуля отримує OLS04021, також для модуля, створеного під час роботи. Тест
  `test_shadowed_modules` (обидва режими `modules_scope`).
- [x] **Структура файлу (document symbols)** показує змінні з `:=` (в умовах, у генераторах, у будь-якому
  виразі, крім лямбд), змінні шаблонів `match/case` і позиційні параметри (`/`) функції; тест
  `test_document_symbols_walrus_and_patterns`.
- [x] **Поле через клас.** `Model.field` — сам дескриптор (клас поля), як `Field.__get__(None, owner)`
  у Python; через запис — значення поля. `todo!()` у хуку `eval_get` прибрано (тест
  `test_field_through_class_is_descriptor`).
- [x] **XML id, оголошений пізніше за файл, що його використовує.** Файл, що чекає на id, записував його з
  модулем (`web.html_container` у `t-call`, `module.id` у CSV), а збудований id оголошувався без модуля, тож файл
  не перевірявся знову: `base` (його будують першим) лишався з хибним OLS05073 на `web.html_container` і
  `web.internal_layout` (`web` ставиться з `base`, `auto_install`) на Odoo 18/19/20. Тепер обидва боки — з модулем.
  Тести `test_base_reports_find_web_templates` (падав до виправлення), `test_late_xml_ids`.
- [x] **Модель CSV-файлу** — назва до першого `-`, як у `convert_csv_import` Odoo (`filename.split('-')[0]`):
  `model1-translated.csv` завантажує `model1` (хибний OLS05056 на файлі й у маніфесті, Odoo 19/20). Тест
  `test_late_xml_ids` (файл `*.r-translated.csv`, падав до виправлення).
- [x] **OLS06000 на `static template = ""`** (абстрактний компонент, що його не рендерять самого: шаблон задають
  підкласи, як у `FormGroup`, `ChatGPTDialog`, `BaseOptionComponent` Odoo) і на шаблоні, який файл реєструє під
  час виконання (`templates: {...}` тестових помічників, `mountWithCleanup(C, { templates })`) більше не дається:
  13/10/9 хибних на Odoo 18/19/20. Шаблон, якого немає ніде (`mrp.MoOverviewBaseBlock` в Odoo 20), лишається.
  Тест `test_js_templates` (падав до виправлення).
- [x] **Хибні діагностики лінтера oxc** на коді Odoo, знайдені перевіркою кожної з 1378 діагностик бота парсером
  acorn і ESLint 8: `unicorn/no-useless-spread` на копії живої DOM-колекції (`[...el.childNodes]`, `children`,
  `classList`, `getElementsBy*()`) чи масиву, який змінює сам цикл (`splice`, `push`…) — копія потрібна, без неї цикл
  пропускає елементи (38 у боті, 40/26/27 на Odoo 18/19/20); `constructor-super` на похідному конструкторі, що повертає
  об'єкт (`Deferred extends Promise`) — `super()` не потрібен, Node його виконує. Тести
  `test_copy_of_a_live_collection_is_not_useless`, `test_derived_constructor_returning_an_object_needs_no_super`.

**Готово, коли** для кожного пункту є тест, який падав до виправлення.
