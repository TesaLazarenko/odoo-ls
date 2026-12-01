# 07. JavaScript: правила lint і покриття JS/OWL

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок
Сервер лінтує кожен JS-файл oxc (`oxc_linter` 1.93, тег `crates_v0.159.0`) зі стандартним набором
`ConfigStoreBuilder::default()` (правила категорії correctness плагінів eslint, unicorn, typescript, oxc) і не читає
жодної конфігурації: ні `.eslintrc*`, ні `.oxlintrc.json`, ні `_eslintrc.json` самого Odoo. Якби сервер дотримувався
конфігурації Odoo (`addons/web/tooling/_eslintrc.json`: `eslint:recommended` ESLint 8, `no-unused-vars` з `args: none`),
зникло б 1848 / 1382 / 1396 із 2144 / 1497 / 1532 діагностик (86–92 %), з них невикористані параметри — 1340 / 1042 / 1136.
У файлах, які стандарт Odoo справді перевіряє (за `_eslintignore` Odoo), ESLint із конфігурацією Odoo дає 23 / 92 / 119
діагностик, а сервер — 624 / 903 / 1062. Ще 507 / 328 / 290 діагностик — у вендорних і згенерованих файлах поза `static/lib/`
(`o_spreadsheet.js`, `mocha.js`, `chai.js`, `markerclusterer.js`). Можливості LSP у JS (hover, definition, completion,
references) працюють через tsserver і на Odoo 18 добре типізують `useService`, `registry`, `patch`. Але в шаблонах OWL 2
(Odoo 17–19, де вирази пишуть без `this.`: 8901 таких проти 360 з `this.`) hover дає `any`, а definition — нічого.
`@odoo/owl` у 17–19 не типізований, `static props` не типізує `this.props`. Рекомендовано так: P1 — читати конфігурацію
проєкту, а без неї типово брати профіль Odoo (обсяг M); P2 — не лінтувати вендорні файли (S) і підтримати голі імена
в шаблонах OWL 2 (L).

## Межі

### Невикористані параметри (`no-unused-vars`, `args`) всупереч конфігурації Odoo
- **Що не так** — `function onChange(record, changes) { return record.id; }`. Сервер повідомляє про `changes`
  (`Parameter 'changes' is declared but never used`). Odoo явно вимикає це правило для аргументів:
  `"no-unused-vars": ["error", {"vars": "all", "args": "none", "ignoreRestSiblings": false, "caughtErrors": "all"}]`
  (однаково в 17.0–20.0). Типове значення в oxc — `args: after-used`
  (`oxc_linter/src/rules/eslint/no_unused_vars/options.rs::ArgsOption`, `#[default] AfterUsed`).
- **Відтворення** — `fixtures/07-js/addons/js_lint_cfg/static/src/unused_params.js`. Сервер видає `oxc_eslint(no-unused-vars)`
  у рядку 3 (`changes`) і рядку 7 (`props`, `env`), а також у рядку 12 (`notRead`) і рядку 15 (`error`), усі з severity
  Warning. ESLint 8.57.1 з `_eslintrc.json` Odoo (`tools/odoo_cfg_files.js`) видає лише рядок 12 і рядок 15.
- **Як у Python/Odoo** — помилки тут немає: Odoo викликає методи компонентів і хуків із фіксованим набором аргументів
  (`onWillUpdateProps(nextProps)`, `render(props, env)`, перевизначення з `super`). Невикористаний параметр — нормальна
  ситуація, і стандарт Odoo мовчить. Прийняти мовчки (за `args: none`).
- **Частота** — невикористаних параметрів 1340 / 1042 / 1136 на Odoo 18 / 19 / 20 (з `no-unused-vars` 1412 / 1069 / 1165).
  У JS бота (38 файлів) ESLint з опціями oxc (`args: after-used`) не дає жодної діагностики.
- **Де в коді** — `server/src/core/file_mgr.rs::parse_js_inner`: `ConfigStoreBuilder::default().build(...)`,
  `ConfigStore::new(config, HashMap::default(), ...)`, `Linter::new(LintOptions::default(), ...)`. Конфігурація будується
  заново для кожного файлу й не залежить від проєкту.
- **Рішення** — див. «Конфігурація проєкту не читається» (профіль Odoo типово). Мінімальний окремий крок (S):
  `no-unused-vars` з опціями Odoo через `ConfigStoreBuilder` (oxc підтримує `args`, `caughtErrors`,
  `ignoreRestSiblings`). Ризику хибних діагностик немає: лише зменшує кількість звітів.
- **Критерій готовності** — тест у `tests/js/test_js_lifecycle.rs`: `unused_params.js` дає діагностики лише в рядках 12
  і 15. Регресія: `--parse` Odoo 18 дає `no-unused-vars` ≈ 72 (66 catch, 6 змінних) замість 1412.

### Конфігурація проєкту не читається (`.eslintrc*`, `.oxlintrc.json`, `_eslintrc.json` Odoo)
- **Що не так** — сервер ігнорує `.eslintrc.json` і `.oxlintrc.json` поруч із модулем і в корені, а також
  `_eslintrc.json`, який Odoo ставить у корінь репозиторію скриптом `addons/web/tooling/enable.sh` (копіює його як
  `.eslintrc.json`). Правила, яких Odoo не вмикає, сервер усе одно запускає:
  `no-unused-expressions` (`cb && cb();`), `unicorn/no-new-array`, `unicorn/no-useless-spread`,
  `unicorn/no-useless-fallback-in-spread` та інші.
- **Відтворення** — `fixtures/07-js/.eslintrc.json`, `fixtures/07-js/.oxlintrc.json` і
  `addons/js_lint_cfg/.eslintrc.json` вимикають `no-unused-vars`, `no-unused-expressions`, `unicorn/no-new-array`,
  `unicorn/no-useless-fallback-in-spread`. Попри це сервер видає `not_in_odoo_config.js` рядки 4, 7, 10 і всі рядки
  `unused_params.js` (вище). Коментарі `eslint-disable` він при цьому враховує: `directives.js` рядки 2–9 мовчать.
- **Як у Odoo** — Odoo 17–20 лінтує JS ESLint 8 (`_package.json`: `"eslint": "^8.27.0"`) з `_eslintrc.json`
  (`extends: ["eslint:recommended", "plugin:prettier/recommended"]`, 15–16 своїх правил, `globals`, `env`
  `browser`/`es2022`/`qunit`) і `_eslintignore`. Діагностики правил, яких немає в конфігурації, — не порушення стандарту
  проєкту. Для проєкту зі своєю конфігурацією так само: показувати треба те, що вмикає вона.
- **Частота** — таблиця «правило → діагностик сервера / з них дає конфігурація Odoo» на всьому Odoo
  (`whole-*-star.json`; ESLint 8.57.1, `tools/eslint_check.js` з regression-1.7.0):

  | правило | 18.0 | 19.0 | 20.0 |
  |---|---|---|---|
  | `no-unused-vars` | 1412 / 71 | 1069 / 27 | 1165 / 29 |
  | `no-unused-expressions` | 368 / 0 | 216 / 0 | 127 / 0 |
  | `no-useless-escape` | 126 / 126 | 12 / 12 | 34 / 34 |
  | `unicorn/no-new-array` | 69 / 0 | 42 / 0 | 38 / 0 |
  | `unicorn/no-useless-spread` | 31 / 0 | 44 / 0 | 52 / 0 |
  | `no-self-assign` | 37 / 37 | 30 / 30 | 30 / 30 |
  | `unicorn/no-useless-fallback-in-spread` | 13 / 0 | 17 / 0 | 27 / 0 |
  | `no-cond-assign` | 19 / 19 | 13 / 13 | 13 / 13 |
  | `getter-return` | 10 / 5* | 15 / 5* | 17 / 7* |
  | `no-extra-boolean-cast` | 4 / 4 | 6 / 6 | 7 / 7 |
  | `no-constant-binary-expression` | 7 / 0 | 5 / 0 | 1 / 0 |
  | `unicorn/no-single-promise-in-promise-methods` | 4 / 0 | 3 / 0 | 2 / 0 |
  | `unicorn/no-empty-file` | 3 / 0 | 3 / 0 | 3 / 0 |
  | `no-async-promise-executor` | 5 / 5 | 2 / 2 | 1 / 1 |
  | `no-func-assign` | 7 / 7 | 0 / 0 | 0 / 0 |
  | `unicorn/no-useless-length-check` | 1 / 0 | 3 / 0 | 3 / 0 |
  | `unicorn/no-invalid-remove-event-listener` | 4 / 0 | 2 / 0 | 0 / 0 |
  | `no-import-assign` | 3 / 3 | 3 / 3 | 0 / 0 |
  | `no-constant-condition` | 5 / 5 | 0 / 0 | 0 / 0 |
  | `no-unassigned-vars` | 3 / 0 | 1 / 0 | 1 / 0 |
  | `no-sparse-arrays` | 3 / 2* | 1 / 1 | 1 / 1 |
  | `no-duplicate-case` | 3 / 0* | 1 / 0* | 1 / 0* |
  | інші (по 1–2: `unicorn/no-unnecessary-await`, `no-loss-of-precision`, `oxc/const-comparisons`, `no-empty-pattern`, `oxc/only-used-in-recursion`, `no-unsafe-optional-chaining`, `oxc/bad-comparison-sequence`, `no-useless-rename`, `unicorn/no-thenable`, `no-debugger`, `oxc/erasing-op`) | 7 / 2 | 7 / 4 | 7 / 3 |
  | **разом** | **2144 / 286** | **1497 / 104** | **1532 / 125** |

  \* ESLint повідомляє ці місця в іншому рядку (`getter-return` — на `return;`, oxc — на геттер; `no-duplicate-case` — на
  дублікат), тож збіг за рядком їх не враховує. Перевірено вручну на `project_milestone.js:36` і
  `mass_mailing_snippets.js:289`: ESLint повідомляє про них. Якщо рахувати за належністю правила до конфігурації Odoo
  (ESLint 8 recommended + правила `_eslintrc.json`; для `no-unused-vars` — усе, крім параметрів), лишається
  **296 / 115 / 136**, а зникає **1848 / 1382 / 1396**. Із них: параметри — 1340 / 1042 / 1136; `no-unused-expressions` —
  368 / 216 / 127; unicorn і oxc — 129 / 118 / 131; правила ESLint поза recommended 8 (`no-constant-binary-expression`,
  `no-unassigned-vars`, `no-useless-rename`) — 11 / 6 / 2.
  У файлах, які стандарт Odoo справді перевіряє (`_eslintignore` Odoo; 2501 / 4057 / 4927 файлів), сервер дає
  624 / 903 / 1062 діагностики (`no-unused-vars` 497 / 732 / 818), а ESLint із конфігурацією Odoo — 23 / 92 / 119
  (`tools/odoo_cfg_whitelist.js`, `tools/server_in_whitelist.js`).
- **Де в коді** — `server/src/core/file_mgr.rs::parse_js_inner`. Фільтри після лінтера
  (`js_utils::copies_live_collection`, `js_utils::constructor_returns_object`) вже прибирають доведено хибні діагностики.
  Обхідний шлях у `odools.toml` — `diagnostic_filters` з `codes = ["oxc_eslint\\(no-unused-vars\\)"]`
  (`file_mgr.rs::lsp_diagnostics`). Але він знімає правило цілком, разом зі справжніми невикористаними змінними.
- **Чи підтримує oxc конфігурацію програмно** — так. `Oxlintrc::from_file`/`from_string`/`from_json_value` +
  `ConfigStoreBuilder::from_oxlintrc(start_empty, ...)`. `ConfigStore::new(config, nested_configs, ...)` приймає вкладені
  конфігурації за каталогами (сервер зараз передає порожній `HashMap`). Підтримуються `rules` з опціями, `env` (зокрема
  `browser`, `es2022`, `qunit`), `globals`, `overrides`, `ignorePatterns`. Обмеження:
  1. `Oxlintrc` має `deny_unknown_fields`, тож ESLint-ключі (`parserOptions`) не приймаються, і `.eslintrc.json` не можна
     подати як є.
  2. Іменовані конфігурації в `extends` (`eslint:recommended`, `plugin:prettier/recommended`) — помилка
     `UnsupportedNamedConfig` («Oxlint does not support ESLint shared configs»).
  3. Коментарі `/* global x */` не підтримуються (у `no_undef.rs` такі тести закоментовано).
  4. `eslint.config.*` (flat config, JS) і `.eslintrc.js` — це код. Без Node його не прочитати (у oxc для цього є
     окремий npm-інструмент `@oxlint/migrate`).
- **Рішення** (M) — у `parse_js_inner` передавати готовий `ConfigStore`, зібраний раз на сесію або на корінь, а не на
  кожен файл. Порядок пошуку:
  1. явний шлях в `odools.toml` (нові ключі, наприклад `js_lint = "project" | "odoo" | "oxc" | "off"` і
     `js_lint_config = "<path>"`);
  2. найближчий `.oxlintrc.json` — нативно, разом із вкладеними;
  3. найближчий `.eslintrc.json` / `.eslintrc` (JSON) — переклад підмножини: `rules` з опціями (невідомі правила
     пропускати із записом у лог), `globals`, `env`, `extends: eslint:recommended` → вбудована таблиця правил ESLint 8
     recommended (59 правил), `plugin:prettier/*` → ігнорувати (форматування);
  4. без конфігурації — **профіль Odoo**: той самий переклад `<odoo_path>/addons/web/tooling/_eslintrc.json` (є в 17–20).
     Якщо файла немає — нинішній типовий набір oxc.

  `.eslintrc.js`, `.eslintrc.yaml`, `eslint.config.*` не виконувати: записати в лог «не підтримується, використайте
  `.oxlintrc.json`». `_eslintignore` Odoo для проєктів користувача не брати (його шляхи — про репозиторій Odoo). Ризики:
  - розбіжність семантики опцій ESLint і oxc (типові `args` різні; перекладати явно);
  - ESLint 8 і 9 мають різні списки recommended (Odoo фіксує ESLint 8);
  - зміна конфігурації має перелінтувати файли (watch);
  - `no-undef` у oxc — категорія nursery, і він не знає `/* global */` (див. «Правила Odoo, яких сервер не запускає»).

  Нових хибних діагностик рішення не додає, якщо правила, яких немає в oxc, просто пропускати.
- **Критерій готовності** — тести, у яких `.oxlintrc.json`, `.eslintrc.json` (з `extends: eslint:recommended`) і профіль
  Odoo дають очікуваний набір на `fixtures/07-js/addons/js_lint_cfg`. Регресія: `--parse` Odoo 18/19/20 дає
  ≈ 296 / 115 / 136 lint-діагностик; кожну з них ESLint 8 з `_eslintrc.json` Odoo повідомляє в тому ж файлі
  (`tools/eslint_check.js`).

### Lint вендорних і згенерованих файлів поза `static/lib/`
- **Що не так** — сервер не лінтує лише шляхи з `/static/lib/` (`parse_js_inner`: `path.contains("/static/lib/")`).
  Вендорні бібліотеки в інших місцях лінтуються:
  - `web_editor/static/src/js/editor/odoo-editor/test/lib/mocha.js` («mocha@9.0.2 transpiled to javascript ES5»),
    `chai.js`;
  - `website_google_map/static/src/lib/markerclusterer.js` (Closure Compiler);
  - `spreadsheet/static/src/o_spreadsheet/o_spreadsheet.js` («Transpiled AOT with ... spreadsheet-tools»).
- **Відтворення** — `whole-18.0-star.json`: mocha.js 150, chai.js 67, o_spreadsheet.js 247, markerclusterer.js 43
  діагностики. Окремої фікстури немає (це файли Odoo).
- **Як у Odoo** — це не код Odoo. `_eslintignore` Odoo окремо виключає `addons/spreadsheet/static/src/o_spreadsheet/o_spreadsheet.js`
  і `**/static/lib/**`. Прийняти мовчки.
- **Частота** — 507 / 328 / 290 діагностик на 18 / 19 / 20 (24 % / 22 % / 19 % усіх).
- **Де в коді** — `server/src/core/file_mgr.rs::parse_js_inner` (`is_lib`).
- **Рішення** (S) — вважати вендорним будь-який сегмент `/lib/` під `static/` (`static/src/lib/`, `.../test/lib/`) з
  тим самим правилом, що й для `/static/lib/` (без заголовка `@odoo-module` — не модуль). `o_spreadsheet.js` закривається
  `ignorePatterns` профілю Odoo (з попередньої межі). Перевірити, що всі файли з `/lib/` у шляху не мають заголовка
  `@odoo-module`. Ризик — лише втрата діагностик у вендорному коді.
- **Критерій готовності** — тест на кшталт `test_js_lib_file_no_oxc_diagnostics` для `static/src/lib/x.js`. Регресія:
  на Odoo 18 зникають 260 діагностик mocha, chai і markerclusterer.

### Правила Odoo, яких сервер не запускає
- **Що не так** — частина конфігурації Odoo не виконується: `curly: all`, `prefer-const`, `no-undef` з `globals` Odoo,
  `no-restricted-globals: event, self`, `no-duplicate-imports`, `no-restricted-syntax: PrivateIdentifier` (у 20 ще два
  селектори на `useEffect` Owl 3), `arrow-body-style` (19+). Є також правила `eslint:recommended`, що в oxc не
  correctness: `no-case-declarations`, `no-empty`, `no-fallthrough`, `no-inner-declarations`, `no-prototype-builtins`,
  `no-redeclare`, `no-regex-spaces`, `no-unexpected-multiline` (його вимикає `eslint-config-prettier`).
- **Відтворення** — `fixtures/07-js/addons/js_lint_cfg/static/src/odoo_rules.js`: сервер мовчить. ESLint із
  конфігурацією Odoo дає `no-duplicate-imports` (рядок 3), `curly` (6), `prefer-const` (7), `no-undef` (11),
  `no-restricted-globals` (14), `no-case-declarations` (19), `no-prototype-builtins` (25), `no-empty` (28).
  `private_and_dupe.js` рядок 4 (`#count`) сервер теж не позначає.
- **Як у Odoo** — це стандарт коду Odoo. `PrivateIdentifier` заборонено, бо `patch()` не може перевизначити приватні поля.
  `event` як глобальна змінна — помилка. Для коду, що прийняв стандарт Odoo, це справжні порушення, але переважно
  стильові.
- **Частота** — на файлах, які стандарт Odoo справді перевіряє, Odoo дотримується свого стандарту: таких діагностик
  23 / 92 / 119 (`prefer-const` 10 / 12 / 14, `arrow-body-style` 0 / 51 / 12, `curly` 2 / 19 / 7, `no-undef` 0 / 0 / 16).
  На всьому Odoo, разом із модулями поза `_eslintignore`: `curly` 4952 / 5222 / 6275, `prefer-const` 280 / 112 / 105,
  `no-case-declarations` 124 / 129 / 157, `no-undef` 29 / 22 / 22. У боті 16: `no-redeclare` 14 (`/* global window */`
  для вбудованих глобальних), `curly` 1, `no-undef` 1. Приватних полів (`#x`) у Odoo 18/20 і в боті — 0 файлів.
  Коментарі `/* global ... */` є в 62 файлах Odoo 18 (48 / 75 / 84 у 17 / 19 / 20) і у 8 файлах бота.
- **Де в коді** — ті самі місця. Правил `no-restricted-syntax` (селектори esquery) і `no-dupe-args` в oxc немає.
  Дублікати параметрів у модулі ловить парсер (`dupe_args.js` рядок 2: `oxc_syntax ... already been declared`).
- **Рішення** — вмикаються самі собою, щойно сервер читатиме конфігурацію (профіль Odoo). `no-undef` вмикати лише разом
  із `globals` та `env` Odoo і з розбором `/* global a, b */` у файлі: фільтр після лінтера, як
  `copies_live_collection`. Без цього в 62 файлах Odoo і у 8 файлах бота з'являться хибні `no-undef`. `PrivateIdentifier`
  — окрема дрібна перевірка сервера (S, P3).
- **Критерій готовності** — `odoo_rules.js` під профілем Odoo дає ті самі 8 рядків, що й ESLint. Файл з
  `/* global owl */` і викликом `owl.x` не дає `no-undef`.

### Голі імена в шаблонах OWL 2 (Odoo 17–19): немає hover, definition, completion
- **Що не так** — `<span t-esc="state.count"/>`, `t-on-click="increment"`, `t-esc="props.label"`: в Owl 2 вираз
  виконується в контексті компонента (`ctx['state']` — це `this.state`). Віртуальний документ сервера розрахований на
  Owl 3, де кожне звертання явне (`this.*`): «Targets OWL 3 ... all member access in a template is explicit `this.*`»
  (`docs/owl-virtual-docs.md`). Тому `state` у функції `/** @this {Counter} */` — невідома глобальна змінна.
- **Відтворення** — `fixtures/07-js/addons/js_owl18`, LSP через stdio з tsserver 5.9.3 (`fixtures/07-js/lsp_probe.py`,
  `probes18.json`; Odoo 18):
  - `counter.xml` рядок 5 `t-esc="state.count"`: hover → `any`, definition на `state` → нічого, completion після
    `state.` → 6 слів документа (`count, Counter, increment, label, props, state`), а не члени;
  - рядок 6 `props.label`: hover → `any`;
  - рядок 4 `t-on-click="increment"`: definition → нічого;
  - для порівняння рядок 7 `t-out="this.state.count"`: definition `this.state` → `counter.js:14` (працює).

  На Odoo 20 з тією самою фікстурою — те саме.
- **Як у Owl/Odoo** — у Owl 2 голе ім'я в шаблоні — це член компонента або локальна змінна шаблону. Це правильний і
  основний стиль Odoo 17–19. Можливості LSP мають працювати так само, як для `this.x`.
- **Частота** — вирази шаблонів (`t-esc|out|if|elif|foreach|att-*|props|component|value|on-*|key`), що починаються
  з голого імені, проти `this.`: Odoo 18 — 8901 проти 360; Odoo 20 — 4386 проти 8730 (у 20 голі імена — переважно
  локальні `t-set`/`t-foreach`, вони працюють). Тільки `props`/`state`/`env`: 17 — 1920, 18 — 2374, 19 — 2577,
  20 — 39. Бот (Odoo 18): 78 голих проти 1 `this.`.
- **Де в коді** — `server/src/features/owl_virtual.rs` (збирання документа, `SYNTHETIC_FN_PREFIX`) і
  `server/src/features/owl_expr.rs::compile_owl_expr`: перевірки версії Owl чи Odoo немає. Вираз копіюється з тим самим
  числом байтів (зсув у межах виразу сталий).
- **Рішення** (L) — для Owl 2 (Odoo < 20 або за версією `web/static/lib/owl/owl.js`) компілювати голий ідентифікатор,
  який не є локальною змінною шаблону, у `this.<ім'я>`. Для цього потрібна карта зсувів у межах виразу (зараз сталий
  зсув на вираз). Інший варіант — преамбула `const { state, props, env, ... } = this;` з імен, що зустрілися: дешевше,
  але definition веде на деструктуризацію, а references губить ідентичність символу. Ризик хибних діагностик нульовий:
  віртуальні документи діагностик не публікують.
- **Критерій готовності** — у `tests/js/test_js_owl_features.rs` (з `TSSERVER`) фікстура Owl 2: hover
  `t-esc="state.|count"` → `number`, definition `sta|te` → `counter.js` рядок `this.state = ...`. Регресія: прогін
  `lsp_probe.py` на js_owl18 з Odoo 18.

### `@odoo/owl` без типів у Odoo 17–19 і `static props` не типізує `this.props`
- **Що не так** — у 18/19 `web/static/src/@types/owl.d.ts` — це `export * from "@odoo/owl/dist/types/owl"`, тобто
  npm-пакет, якого без `npm install` інструментів Odoo немає. У 17 `owl.d.ts` немає зовсім, а
  `web/static/lib/owl/odoo_module.js` — це `odoo.define("@odoo/owl", ...)` без заголовка `@odoo-module`. Тому
  `Component`, `useState` та інші в 17–19 — `any`. `this.state.count` — `any`. `static props = { start: Number }` (Owl 2)
  не дає типу `this.props.start` (`any`); у 20 (Owl 3, `useProps`) props типізовані (тест `test_hover_in_js`:
  `name: string`).
- **Відтворення** — `lsp_probe.py` + `probes18.json`, Odoo 18:
  - hover `Comp|onent` → `import Component` без типу (на Odoo 20 — `class Component`);
  - `this.state.c|ount` → `any`;
  - `this.props.s|tart` → `any`.
- **Як у Odoo** — у рантаймі `@odoo/owl` — це бібліотека `owl.js`. Типи потрібні лише для можливостей LSP. Помилки в
  коді немає.
- **Частота** — `static props`: 352 / 1719 / 2083 у 17 / 18 / 19 (у 20 — 1, там `useProps` 1602). Імпорт з `@odoo/owl`
  є в кожному компоненті (`static template`: 680 / 1856 / 2695 / 2711). Бот: `static props` 4, `static template` 5.
- **Де в коді** — `server/src/core/tsserver_paths.rs::add_type_declaration_paths` (`@odoo/owl` →
  `static/src/@types/owl.d.ts`, якщо файл є).
- **Рішення** (M) — для 17–19 постачати із сервером `.d.ts` Owl 2 (з npm-пакета `@odoo/owl` 2.x, `dist/types`) і
  відображати на нього `@odoo/owl/dist/types/owl` (а для 17 — сам `@odoo/owl`), якщо поряд з Odoo немає
  `node_modules/@odoo/owl`. Окремо (M–L): синтезувати тип `this.props` з `static props` у віртуальному документі або як
  JSDoc `@type` для класу. Ризик хибних діагностик лише за `ts_check = true` (типово вимкнено).
- **Критерій готовності** — на Odoo 18 hover `Component` → `class Component`, `this.state.count` → `number`.

### Неіснуючі модулі й імена в JS-імпортах не повідомляються без `ts_check`
- **Що не так** — `import { notThere } from "@web/core/does_not_exist"`, `import { notExported } from "@web/core/registry"`,
  `import { a } from "./not_in_odoo_config"` (не експортовано).
- **Відтворення** — `fixtures/07-js/addons/js_lint_cfg/static/src/bad_imports.js` рядки 2–4:
  - CLI (`--parse`) — мовчить;
  - LSP з tsserver і типовим `ts_check = false` — відкритий файл без діагностик;
  - з `ts_check = true` — `tsserver_2307 Cannot find module '@web/core/does_not_exist'` і двічі
    `tsserver_2305 ... has no exported member` (лише для відкритого файлу, `probes_imports.json`).
- **Як у Odoo** — `js_transpiler.py` перетворює імпорт на `const { x } = require("...")`. Неекспортоване ім'я тихо стає
  `undefined`, а відсутній модуль ламає завантаження: `module_loader.js` пише «The following modules are needed by other
  modules but have not been defined». Це справжні помилки — показувати.
- **Частота** — у Odoo таких помилок немає (код робочий). Ця межа — про захист коду користувача. Частоту в боті не
  міряно.
- **Де в коді** — `server/src/core/js_validator.rs::validate_import_scope` перевіряє лише, що модуль імпорту є в
  залежностях (OLS06001). Сервер уже знає специфікатори й експорти кожного файлу (`file_mgr.rs::collect_js_imports`,
  `ParsedJs.imports`, `tsserver_paths::generate_paths_map`).
- **Рішення** (M) — перевірка сервера без tsserver: специфікатор `@module/...` або відносний шлях, що не розв'язується в
  файл (з урахуванням `alias=` у `static/lib`), — нова діагностика OLS06xxx. Іменований імпорт, якого немає серед
  експортів цільового файлу (без `export *` у ньому), — ще одна. Ризики: `export *` і реекспорти (пропускати, якщо є
  `export *`), файли поза індексом, псевдоніми `@odoo/*` (пропускати невідомі).
- **Критерій готовності** — `bad_imports.js` дає дві-три діагностики в CLI. Регресія: 0 нових діагностик на Odoo
  18/19/20.

### `super` у розширенні `patch()`
- **Що не так** — `patch(FormController.prototype, { setup() { super.setup(...arguments); } })`: definition на
  `super.setup` → нічого (`probes18.json`), бо TypeScript не знає прототипу літерала об'єкта.
- **Як у Odoo** — `patch` ставить прототипом розширення ціль, тож `super` — це `FormController.prototype`. Це правильно.
- **Частота** — `patch(...)`: 467 / 606 / 806 / 1027 у 17–20, у боті 15.
- **Рішення** (M, P3) — у tsserver-документі давати розширенню JSDoc-тип `ThisType` або підміняти `super` для
  definition. Низький пріоритет: hover на `patch` типізований (`patch<FormController, {...}>`).

### Що працює в JS/OWL (для довідки)
Підтверджено прогоном `lsp_probe.py` (Odoo 18, tsserver 5.9.3), якщо не сказано інше:
- hover `useService("orm")` → `useService<"orm">(...): ORM`;
- `this.orm` → `ORM`; `this.orm.searchRead` → сигнатура з `DomainListRepr`; completion після `this.orm.` — 41 член;
- completion у `useService("|")` — 26 імен сервісів;
- `registry` → `Registry<GlobalRegistry>`, `.add` → сигнатура; definition `category` → `registry.js:186`;
- hover `patch` → узагальнена сигнатура;
- definition `useService` → `hooks.js:132`;
- `static template` → `t-name` у XML; `t-call` → `t-name`; `t-name` → клас компонента (працює і з Owl 2).

Тестами `tests/js/test_js_owl_features.rs` (Owl 3, потрібен `TSSERVER`) покрито: hover, definition, completion,
references у JS і шаблонах з `this.*`, підкласи, `t-call`/`t-inherit`, імпорти `@web/*`, `@odoo/owl`, `static/lib`,
автоімпорт у межах залежностей. Без tsserver (`tests/js/main.rs::test_js_without_tsserver`) лишаються lint, OLS06000
(шаблон не знайдено), OLS06001 (імпорт поза залежностями) і навігація за іменами шаблонів. Решта можливостей JS без
tsserver недоступна (лише читанням коду: `tsserver_bridge.rs`).

## Пункти для ROADMAP
- [ ] **P1** Читати конфігурацію lint проєкту: `.oxlintrc.json` нативно, `.eslintrc.json` перекладом підмножини (`rules`, `globals`, `env`, `eslint:recommended` ESLint 8), налаштування в `odools.toml`; `ConfigStore` збирати раз на корінь, а не на файл — сервер ігнорує конфігурацію й показує правила, які проєкт вимкнув (розділ «Конфігурація проєкту не читається»)
- [ ] **P1** Без конфігурації проєкту типово брати профіль Odoo з `<odoo_path>/addons/web/tooling/_eslintrc.json` (`no-unused-vars` з `args: none`, без unicorn, oxc і `no-unused-expressions`) — 1848 / 1382 / 1396 із 2144 / 1497 / 1532 діагностик на Odoo 18 / 19 / 20 суперечать стандарту Odoo, з них 1340 / 1042 / 1136 — невикористані параметри (розділи «Невикористані параметри», «Конфігурація проєкту не читається»)
- [ ] **P2** Не лінтувати вендорні файли з `/lib/` під `static/` (`static/src/lib`, `test/lib`) і `o_spreadsheet.js` (через `ignorePatterns` профілю Odoo) — 507 / 328 / 290 діагностик у чужому коді (розділ «Lint вендорних і згенерованих файлів поза `static/lib/`»)
- [ ] **P2** Голі імена в шаблонах OWL 2 (Odoo 17–19) компілювати у віртуальному документі як `this.<ім'я>` — hover `any` і definition порожній на 8901 виразі Odoo 18 і 78 виразах бота (розділ «Голі імена в шаблонах OWL 2»)
- [ ] **P2** Типи `@odoo/owl` для Odoo 17–19 (вбудований `.d.ts` Owl 2, якщо немає `node_modules/@odoo/owl`) і тип `this.props` з `static props` — `Component`, `useState`, `this.props.*` зараз `any` (розділ «`@odoo/owl` без типів»)
- [ ] **P2** Перевірка JS-імпортів без tsserver: модуль не розв'язується, імені немає серед експортів — у рантаймі Odoo це помилка завантажувача або тихий `undefined`, а сервер мовчить без `ts_check` (розділ «Неіснуючі модулі й імена в JS-імпортах»)
- [ ] **P3** Правила Odoo, яких сервер не запускає (`curly`, `prefer-const`, `no-undef` з `globals` Odoo і розбором `/* global */`, `no-restricted-globals`, `no-duplicate-imports`, `PrivateIdentifier`) — вмикаються з профілем Odoo; `no-undef` лише з фільтром `/* global */` (62 файли Odoo 18, 8 файлів бота) (розділ «Правила Odoo, яких сервер не запускає»)
- [ ] **P3** Definition для `super.x` у розширенні `patch()` (розділ «`super` у розширенні `patch()`»)

## Що не підтвердилось
- Коментарі `eslint-disable` / `eslint-disable-next-line` / `eslint-enable` сервер враховує (`directives.js` мовчить).
- `getter-return` і `no-duplicate-case`, які `eslint_check.js` позначив «ESLint не повідомляє», ESLint повідомляє в
  іншому рядку (`project_milestone.js:36`, `mass_mailing_snippets.js:289`). Це не хибні діагностики oxc. Регресія 1.7.0
  уже показала, що всі 1338 lint-діагностик правдиві за формулюванням правила. Ця межа — про конфігурацію, а не про
  хибність правил.
- `no-dupe-args` в oxc немає, але в ES-модулі дублікат параметра — синтаксична помилка, і її дає парсер
  (`dupe_args.js`).
- Побоювання, що `useService`, `registry.category`, `patch` не типізовані, не підтвердилось: на Odoo 18 вони типізовані
  через `.d.ts` Odoo (`services.d.ts`, `registry.d.ts`), які сервер передає tsserver (`js_module_scope::type_files_for`).
- Бот: ESLint з опціями oxc для `no-unused-vars` і `no-unused-expressions` не дає жодної діагностики на 38 JS-файлах.
  Шум lint стосується передусім коду Odoo, відкритого в редакторі, і проєктів у стилі Odoo.

## Додаток
Шляхи: `S=/tmp/claude-1000/-home-whoami-odoo-ls/571a0771-da45-4bc0-a82c-290aba617f38/scratchpad`, `W=$S/research/w07`,
`F=server/docs/research-1.9.0/fixtures/07-js`. ESLint 8.57.1 (+ eslint-config-prettier, eslint-plugin-prettier,
eslint-plugin-unicorn) — у `$S/eslint`. tsserver 5.9.3 — `$S/tsc/node_modules/.bin/tsserver`.

```bash
# правило -> кількість на всьому Odoo (з whole-*-star.json), cwd = $S
python3 $F/tools/count.py                       # таблиця правил 18/19/20
for v in 18.0 19.0 20.0; do python3 $F/tools/items.py $v; done   # research/w07/items-<v>.json
# кожна діагностика сервера проти ESLint 8: правило окремо і конфігурація Odoo
node server/docs/regression-1.7.0/tools/eslint_check.js $S/eslint $W/items-18.0.json \
     ~/odoo_linter/.odoo-src/18.0/addons/web/tooling/_eslintrc.json $W/eslint-18.0.txt
# конфігурація Odoo на всіх JS Odoo (поза static/lib) і лише на файлах _eslintignore Odoo
node $F/tools/odoo_cfg_all.js $S/eslint ~/odoo_linter/.odoo-src/18.0 $W/odoo-cfg-all-18.0.json
node $F/tools/odoo_cfg_whitelist.js $S/eslint ~/odoo_linter/.odoo-src/18.0
node $F/tools/server_in_whitelist.js $S/eslint ~/odoo_linter/.odoo-src/18.0 $W/items-18.0.json
# фікстура lint: сервер (CLI) і ESLint з конфігурацією Odoo
cp -r $F/addons $F/.eslintrc.json $F/.oxlintrc.json $W/ && $F/tools/run.sh 18.0
node $F/tools/odoo_cfg_files.js $S/eslint ~/odoo_linter/.odoo-src/18.0/addons/web/tooling/_eslintrc.json $W/addons/js_lint_cfg/static/src/*.js
# бот: конфігурація Odoo проти no-unused-vars з опціями oxc
node $F/tools/bot_counts.js $S/eslint ~/odoo_linter/.odoo-src/18.0/addons/web/tooling/_eslintrc.json \
     $(find ~/odoo_bot_18/addons -name '*.js' -path '*/static/*' -not -path '*/lib/*')
# LSP (hover/definition/completion) через stdio з tsserver: робоча тека з odools.toml
L=$W/lsp18; mkdir -p $L/addons && cp -r $F/addons/js_owl18 $F/addons/js_lint_cfg $L/addons/
printf '[[config]]\nname = "default"\nodoo_path = "%s"\naddons_paths = ["%s", "%s"]\npython_path = "%s"\ntsserver_command = "%s"\n' \
  ~/odoo_linter/.odoo-src/18.0 ~/odoo_linter/.odoo-src/18.0/addons $L/addons $S/pybin/python $S/tsc/node_modules/.bin/tsserver > $L/odools.toml
cd server && XDG_CACHE_HOME=$W/xdg python3 $F/lsp_probe.py $S/rmap/star $L $F/probes18.json
# (для імпортів: probes_imports.json, і ще раз з рядком ts_check = true в odools.toml)
# частота ідіом і голих імен у шаблонах
grep -rhoE 'static props ?=' --include='*.js' ~/odoo_linter/.odoo-src/18.0/addons | wc -l
grep -rlE '/\*\s*globals?\s' --include='*.js' ~/odoo_linter/.odoo-src/18.0/addons | grep /static/ | grep -v /static/lib/ | wc -l
```
Голі імена в шаблонах: `python3 $F/tools/bare_names.py ~/odoo_linter/.odoo-src/18.0 ~/odoo_bot_18/addons` (атрибути
`t-esc|out|if|elif|foreach|att-*|props|component|value|on-*|key` у `**/static/src/**/*.xml` з `<templates`; вираз, що
починається з `this` — «this.», інакше з літери — «голе ім'я», без `true|false|null|undefined|not`). Лише
`props`/`state`/`env` — той самий регулярний вираз з `(props|state|env)\b`.
