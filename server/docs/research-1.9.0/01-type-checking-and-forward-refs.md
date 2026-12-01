# 01. Імена з `if TYPE_CHECKING:` і рядкові анотації

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

Імена, імпортовані чи визначені під `if TYPE_CHECKING:`, сервер уже знає в неквотованих анотаціях,
також через циклічні імпорти (`odoo/orm/*` 19/20). Але він вважає їх «можливо не визначеними»:
hover показує `Registry | Any`, `Item | None` з таким іменем втрачається повністю, а пара
`if TYPE_CHECKING: X = A / else: X = B` дає **хибну OLS01003** на базовому класі в ядрі Odoo 19/20
(`odoo/sql_db.py`, `odoo/tests/test_cursor.py`). Рядкова анотація цілком (`x: "Item"`) має **хибний
тип `str`** (видно в hover, а `self.env[x]` навіть дає OLS03002); рядок усередині (`list["Item"]`,
`Optional["Item"]`, `"Item" | None`) — невідомий тип; анотація з `from __future__ import annotations`,
що називає клас, визначений нижче у файлі, — теж невідома. Частота: неквотованих анотацій з
TYPE_CHECKING-іменами 95/701/963 в Odoo 18/19/20; рядкових анотацій мало (13–18 на версію, 7 у
ботові), бо Odoo пише `from __future__ import annotations`. Рекомендовано: (1) розділи після
`if TYPE_CHECKING` будувати за гілкою перевірки типів (S, прибирає P1 і `| Any`), (2) розбирати рядкові
анотації як вирази (M), (3) ліниві анотації з future-імпортом шукати ще й у кінці модуля (S–M),
(4) `typing.cast` (S), (5) нова діагностика рантайм-використання TYPE_CHECKING-імен (M, у самому Odoo
0 випадків). Загалом M–L.

## Межі

### 1. `if TYPE_CHECKING: … else: …` — хибна OLS01003 і змішаний тип

- **Що не так.** Odoo 19/20 вибирає базовий клас для перевірки типів:
  ```python
  if typing.TYPE_CHECKING:
      _CursorProtocol = psycopg2.extensions.cursor
  else:
      _CursorProtocol = object
  class Cursor(_CursorProtocol): ...      # OLS01003 Multiple definition found for base class
  ```
  Сервер будує обидві гілки й зливає їх після `if` (`Item | object`), тож базовий клас має два
  означення.
- **Відтворення.** `fixtures/01-type-checking/tc_probe/tc_else_base.py:13` — OLS01003 (Odoo 18/19/20);
  hover `_Protocol: (Item | object)`. Наявні результати `--parse` усього Odoo:
  `odoo/sql_db.py:156` (19.0), `odoo/sql_db.py:190` і `odoo/tests/test_cursor.py:110` (20.0) — OLS01003.
  Для звичайних імен з `else` (`tc_names.py:54`, `Item3 = dict`) hover `x: (Item | dict)`.
- **Як у Python/Odoo.** У рантаймі `TYPE_CHECKING` — `False`, працює `else`; засоби перевірки типів
  (PEP 484, розділ «Runtime or type checking?»; mypy, pyright) вважають його `True`, а `else` —
  недосяжним. Odoo пише так саме для них: `_CursorProtocol` «declares the available methods and type
  information» (коментар у `sql_db.py`). Ситуація правильна — **прийняти мовчки**, тип брати з гілки
  `TYPE_CHECKING`.
- **Частота.** Блоків `TYPE_CHECKING` з `else`: 0/1/1/4 (17/18/19/20); з них базові класи — 1 (19), 2 (20);
  інші: `request: Request` / `request = LocalProxy(...)` (`odoo/http/__init__.py`, 20.0), `pypdf`
  (`odoo/tools/pdf/__init__.py`, 20.0). Бот, typeshed: 0.
- **Де в коді.** `server/src/core/python_arch_builder.rs::visit_if`: гілки будуються обидві
  (`static_condition::reachable_bodies` для `TYPE_CHECKING` дає `None` — це перевірено тестом
  `static_condition.rs::combinations_and_unknowns`), а розділ після `if` — `SectionIndex::OR` усіх гілок.
  OLS01003 видає `python_arch_eval.rs` (рядки ~904–916), коли база має кілька означень.
- **Рішення.** Див. межу 2: один механізм. Ризик: `Cursor` у 19/20 отримає базу
  `psycopg2.extensions.cursor` зі стабу typeshed (`stubs/psycopg2`) — нові перевірки аргументів методів
  `cr.*`; перевірити регресією й оракулом. Обсяг S.
- **Критерій готовності.** Тест: фікстура з `tc_else_base.py` — немає OLS01003, `Derived().need()` дає
  OLS01007 (база — `Item`). Регресія `--parse` 18/19/20: зникають рівно OLS01003 у `sql_db.py:156` (19),
  `sql_db.py:190`, `tests/test_cursor.py:110` (20), нових діагностик немає (або кожна нова перевірена
  оракулом проти справжнього psycopg2).

### 2. Імена лише під `TYPE_CHECKING` «можливо не визначені»: `| Any`, втрачений `X | None`

- **Що не так.** Ім'я, визначене тільки в тілі `if TYPE_CHECKING:` (без `else`), після `if` має
  додаткове значення `UNBOUND` (шлях «умова хибна»).
- **Відтворення.**
  - hover `tc_names.py:34/38/42/46/50` — `x: (Item | Any)`, `(list[Item] | Any)`, `(Proto | Any)`; в Odoo
    `odoo_types.py:19` `self.pool` — `pool: (Registry | Any)` (18/19/20). Виклики при цьому
    перевіряються (`tc_names.py:67,70–72,74,76` — OLS01007).
  - `def u_tc(x) -> Item | None` з `Item` під `TYPE_CHECKING` (`union_iso.py:8`) — hover `-> Any`,
    `u_tc(i).need()` (`:13`) — мовчання; те саме з future-імпортом (`future_mod.py:21`, `:38`). Контроль з
    рантайм-імпортом (`control.py:11`, `union_future.py:6`) — `Item`, OLS01007 є.
- **Як у Python/Odoo.** Для перевірки типів ці імена визначені завжди (PEP 484). Правильна ситуація —
  прийняти мовчки, тип точний, без `Any`.
- **Частота.** Неквотованих анотацій з TYPE_CHECKING-іменами: 5/95/701/963 (17/18/19/20), з них з
  `X | …` на верхньому рівні — 6/27/67 (18/19/20; тип зараз губиться повністю: `Environment | None`
  у `odoo/tools/misc.py`, `Field | None` у `tools/sql.py`, `BaseCursor | None` у `orm/registry.py`,
  `DomainType | None` у `web/models/models.py`...). Найчастіші імена (20.0): `Iterable` 24, `Callable` 21,
  `Collection` 20, `Environment` 17, `BaseModel` 16, `Iterator` 14, `ValuesType` 10, `Field` 7,
  `Registry` 6. Бот: 0 блоків. typeshed: 3 блоки, 6 анотацій.
- **Де в коді.** `server/src/core/evaluation.rs::analyze_ast`, гілка `Expr::Name` (~рядок 1656):
  `if !inferred_syms.always_defined { evals.push(Evaluation::new_unbound(name)) }` (у плані
  декораторів це було «evaluation.rs ~1377»). `always_defined` рахує
  `SymbolTable::infer_name` → `get_content_symbol` за розділами, які будує
  `python_arch_builder.rs::visit_if`: для `if` без `else` додається неявна гілка
  (`if !else_clause_exists { stmt_sections.push(...) }`). У `|`-об'єднанні
  (`analyze_ast`, `Expr::BinOp`, ~1828) `all_types` вимагає `has_weak()` у кожного значення, а `UNBOUND`
  його не має — результат порожній.
- **Рішення (спільне з межею 1).**
  1. `static_condition.rs`: нова `pub fn type_checking_branch(test: &Expr) -> Option<bool>`:
     `TYPE_CHECKING`, `<будь-що>.TYPE_CHECKING` (`typing.`, `typing_extensions.`) → `Some(true)`;
     `not <те саме>` → `Some(false)`; інше → `None`. `evaluate` не змінювати (рантайм-значення невідоме,
     обидві гілки й далі будуються, валідуються і мають hover).
  2. `python_arch_builder.rs::visit_if`: якщо `type_checking_branch(test) == Some(b)` і немає `elif`,
     розділ після `if` — `OR` лише гілки, яку бачить перевірка типів: для `true` — останній розділ тіла;
     для `false` — розділ `else` або, без `else`, `prefix_section` (неявна гілка). Решта (побудова тіла,
     звуження) без змін.
  Наслідки: TYPE_CHECKING-імена `always_defined` → немає `UNBOUND`, `| Any` зникає, `X | None`
  працює; з `else` тип — з гілки перевірки (як у pyright). Ризик: ім'я, визначене **лише** в `else`
  (`errors` у `tools/pdf/__init__.py` 20.0), після `if` невідоме — діагностик на невідомі імена сервер
  не дає, тож нового шуму немає. Обсяг S.
- **Критерій готовності.** `tests/python/test_type_checking.rs` (нова фікстура
  `tests/data/python/type_checking/`, за зразком `fixtures/01-type-checking/tc_probe/tc_names.py`,
  `union_iso.py`): hover параметра з TYPE_CHECKING-анотацією не містить `Any`; `resolved_names` для
  `-> Item | None` — `["Item"]` + `None`; з `typing.TYPE_CHECKING`, псевдонімом, класом під блоком.
  Unit-тест `type_checking_branch`. Регресія — як у межі 1.

### 3. Рядкова анотація цілком (`x: "Item"`) — хибний тип `str`

- **Що не так.** `def f(x: "Item") -> "Item"`, `attr: "Item"`, `v: "Item" = None`.
- **Відтворення.** hover (Odoo 19): `tc_names.py:30` `x: str`; `:66` `j: str`, `n: str` (`"Item | None"`),
  `o: str` (`"list[Item]"`); `:89` `v_mod: (str | None)`; `:97` `attr: str`; `:100` `local: str`;
  `forward_refs.py:6` `def fwd(x: str) -> str`, `:30` `-> str` (`"models.Model"`), `:34` `-> str`
  (помилка в імені `"Lator"`), `:42` `def me(self) -> str` (клас сам себе). Виклики на них мовчать
  (`tc_names.py:68,77–79,82–83,89,97,100`; `forward_refs.py:47,51,53–55`). Найгірше: значення рядка
  потрапляє в перевірки Odoo — `str_probe.py:15` `self.env[j]` при `j: "no.such.model2"` дає **OLS03002
  Unknown model** (так само, як літерал у `:17`).
- **Як у Python/Odoo.** Рядкова анотація — forward reference (PEP 484 «Forward references», PEP 563):
  вираз, записаний рядком, обчислюється пізніше (`typing.get_type_hints`) у глобалях модуля. Тип —
  клас `Item`, ніколи не `str`. Правильна ситуація — прийняти мовчки з типом `Item`; рядок, що не
  розбирається чи не знаходиться, — невідомий тип (не `str`), без діагностики.
- **Частота.** Цілком рядкових анотацій: 13/13/13/15 (17/18/19/20), бот 5 (1 параметр, 4 повернення; 2
  з них `"X | None"`), typeshed 67 (56 змінних, 58 — з підскриптом). В Odoo: `'Store'` у
  `mail/tools/discuss.py` (параметр `store` методів `_add_to_store` → hover `str` на кожному
  `store.add(...)`), `'RecordSnapshot'` (`web/models/models.py`), `'MicrosoftEvent'`, `'GoogleEvent'`,
  `'GoogleApiResource'`, `'configmanager'` (`tools/config.py`), `'Stat'`, `'OdooTestResult'`.
- **Де в коді.** `server/src/core/evaluation.rs::analyze_ast`, гілка `Expr::StringLiteral` (~925):
  завжди `Evaluation::new_constant` (тип `str` зі значенням), незалежно від `for_annotation`.
  Анотації параметрів — `python_arch_eval.rs::visit_func_def` (~1016), повернення —
  `handle_function_returns` (~1394), змінних — `python_arch_eval.rs` ~498, ~654 (усі з
  `for_annotation = true`).
- **Рішення.** Нова `Evaluation::eval_forward_reference(session, string: &ExprStringLiteral, parent,
  max_infer, required_dependencies) -> Vec<Evaluation>`:
  1. `ruff_python_parser::parse_expression(string.value.to_str())`; помилка розбору → `vec![]`;
  2. `ruff_python_ast::relocate::relocate_expr(&mut expr, string.range)` (діапазони всіх вузлів — рядок
     цілком; точні діапазони — межа 8);
  3. `eval_from_ast(..., for_annotation = true)` у `parent` на `max_infer`; якщо порожньо або лише
     `UNBOUND` — повтор у файлі (модульна область) на `u32::MAX` (рядок обчислюється ліниво в глобалях
     модуля; спершу звичайний пошук, щоб не змінити наявних результатів, коли ім'я вже знаходиться);
  4. діагностики з розібраного виразу **відкинути** (як `eval_type_var_bound`), щоб не було нових.
  В `analyze_ast` гілка `Expr::StringLiteral`: `if for_annotation { evals.extend(eval_forward_reference(...)) }`,
  інакше як зараз. Рядки в `Literal[...]` не зачіпаються — їх обробляє `eval_literal_type` окремо.
  `python_arch_eval.rs::eval_type_var_bound` (~812, вже розбирає `bound="X"`) перевести на ту саму
  функцію. Ризик: виклик `eval_from_ast(..., true)` для рядка-значення, а не типу — перевірити всі 9
  викликів з `true` (`grep 'eval_from_ast(.*, true, '`): усі — анотації, аргументи типу, межі
  TypeVar. Обсяг M (разом з межею 4).
- **Критерій готовності.** У тесті межі 2: `x: "Item"`, `-> "Item"`, `attr: "Item"`, `v: "Item" = None`
  → `Item`; `"models.Model"` → `Model`; `"Lator"` → `Any`, без діагностик; `"Item | None"` →
  `Item | None`; `"list[Item]"` → `list[Item]`; `self.env[j]` при `j: "no.such.model"` — без OLS03002.
  Регресія 18/19/20: без нових діагностик; hover `store` у `mail/tools/discuss.py` — `Store`.

### 4. Рядки всередині анотації: `list["Item"]`, `Optional["Item"]`, `"Item" | None`, `Callable[..., "Item"]`

- **Що не так.** Свідоме обмеження 1.8.0 (`docs/generics.md` Limits, `docs/decorators.md`): такий
  аргумент типу — невідомий, а не `str`.
- **Відтворення.** hover `tc_names.py:66` `k: Any` (`Optional["Item"]`), `m: list[Any]`
  (`list["Item"]`); `forward_refs.py:10` `-> Any` (`"Later" | None`), `:14` `-> Any` (`Optional["Later"]`);
  виклики `tc_names.py:80–81,94/98`, `forward_refs.py:48–50,52`, `cyc_a.py:21` — мовчання. Тести:
  `tests/python/test_generics.rs::test_negative_probes` (`fw_item`, `fw_got`, `fw_opt`, `fw_union` →
  `Any`), `test_decorators.rs::test_callable_forward_reference_is_unknown`.
- **Як у Python/Odoo.** Те саме, що межа 3. `"Item" | None` без future-імпорту — `TypeError` під час
  `def` (перевірено, Python 3.12: `unsupported operand type(s) for |: 'str' and 'NoneType'`), з
  future-імпортом — нормально; це не задача типізатора (pyright теж приймає тип), діагностику не додавати.
- **Частота.** Анотацій з рядком усередині: 4/3/3/3 (17/18/19/20), бот 2, typeshed 13.
- **Де в коді.** `evaluation.rs`: `eval_type_args` (~721) і `eval_callable_type` (~736) — `return vec![]`
  для `Expr::StringLiteral`; `Expr::BinOp` (~1834) — `has_forward_reference`; `eval_special_form` (~775)
  — `Optional`/`Union` з порожнім аргументом → невідомо.
- **Рішення.** У `eval_type_args` і `eval_callable_type` — `eval_forward_reference` замість `vec![]`.
  У `Expr::BinOp` прибрати `has_forward_reference`, а натомість: **якщо ліва чи права частина дала
  порожній результат — нічого** (інакше `"Lator" | None` дав би хибне `None`: умова `all(...)` на
  порожньому списку істинна). Захист `Optional`/`Union` з порожнім аргументом лишити. Для
  `Annotated[T, "метадані"]` рядки метаданих розбиратимуться, але `SpecialForm::Unwrap` бере лише перший
  аргумент, а діагностики відкидаються — безпечно. Обсяг входить у межу 3.
- **Критерій готовності.** Оновити `test_negative_probes` (`fw_*` → `Item`/`Item | None`),
  `test_callable_forward_reference_is_unknown` → «розв'язується», `docs/generics.md` (Limits, останній
  пункт), `docs/decorators.md` (Callable types). Додати `"Lator" | None` → `Any` (не `None`).

### 5. Неквотована анотація з future-імпортом, що називає клас нижче у файлі

- **Що не так.** З `from __future__ import annotations` анотації не обчислюються під час `def`, тож
  можна писати `def f(x) -> Later` до `class Later`. Сервер обчислює анотацію параметрів і повернення
  на початку функції (`annotation_position = func_stmt.range.start()`), де `Later` ще немає.
- **Відтворення.** `future_mod.py:25` hover `def f_later(x) -> Any`, `:39` мовчання. Працюють і не є
  межею: посилання класу на себе (`future_mod.py:46/51`, `Domain.AND -> Domain` в Odoo 19 —
  `odoo_fwd.py:6–8`, OLS01007) і анотації атрибутів класу (`transaction: Transaction` в `odoo/api.py`
  18.0 — `odoo_types.py:27`, OLS01007).
- **Як у Python/Odoo.** PEP 563: з future-імпортом усі анотації — рядки, обчислюються ліниво; Python 3.14
  (PEP 649/749) відкладає обчислення анотацій і без імпорту. Правильна ситуація — прийняти з типом.
  Без future-імпорту на Python < 3.14 це `NameError` під час `def` (перевірено на 3.12).
- **Частота.** Файлів з future-імпортом: 5/18/54/96 (17/18/19/20). Анотацій у сигнатурах, що
  називають модульний клас/псевдонім нижче: 21/33/42 (18/19/20), у змінних 4/11/12 (там уже працює);
  приклади: `odoo/sql_db.py:133` (19), `odoo/tools/intervals.py`, `addons/api_doc/controllers/api_doc.py`.
  Бот: 3 (квотовані). typeshed: 3293 у стабах (стаби не перевірялися окремо — див. «Що не
  підтвердилось»).
- **Де в коді.** `python_arch_eval.rs::visit_func_def` (~996, `annotation_position`) і
  `handle_function_returns` (~1394, `max_infer`).
- **Рішення.** Прапорець файлу `future_annotations: bool` (`FileSymbol`), його ставить
  `python_arch_builder.rs` на `from __future__ import annotations`; ліниві анотації = прапорець або
  `python_version >= (3, 14)`. Для них — той самий запасний пошук, що в межі 3, крок 3 (спершу як
  зараз, якщо порожньо/лише `UNBOUND` — модульна область на `u32::MAX`). Спільний помічник
  `eval_annotation(session, expr, scope, position, lazy)` для параметрів, повернень і змінних. Запасний
  пошук саме в модулі, не в класі: `get_type_hints` для методів бере глобалі функції, тож поле класу
  `date = fields.Date()`, оголошене нижче, не має підмінити `-> date` (`datetime.date`). Обсяг S–M.
- **Критерій готовності.** Тест: `future_mod.py` — `f_later(i).need()` дає OLS01007; клас з полем
  `date`, визначеним після методу `-> date`, — тип `datetime.date`; без future-імпорту на 3.12
  `-> Later` лишається невідомим. Регресія 19/20 без нових діагностик.

### 6. `typing.cast` не дає типу

- **Що не так.** `cast(Item, x)` і `cast("Item", x)` — `Any`.
- **Відтворення.** `control.py:25–26` (рантайм-імпорт `Item`), `tc_names.py:84–85` — мовчання; hover
  `cast` показує останнє перевантаження typeshed `def cast(typ: object, val: Any) -> Any` (вибір
  перевантаження не бере `type[_T]`).
- **Як у Python/Odoo.** `cast(T, v)` повертає `v`; для типізатора — значення типу `T`. `cast(Item, v)` з
  `Item` лише під TYPE_CHECKING — `NameError` (перевірено), `cast("Item", v)` — нормально.
- **Частота.** Викликів `cast`: 4/4/6/9 (17/18/19/20), з рядковим типом 0/0/0/5; бот ≤ 2.
- **Де в коді.** Окремої обробки немає (`grep cast src/core` — нічого); результат іде із загального
  виклику стабу `typing.pyi`.
- **Рішення.** В `evaluation.rs::analyze_ast`, гілка `Expr::Call`: якщо функція — `typing.cast` /
  `typing_extensions.cast` (через `generics::resolve_imports` і дерево символу, як
  `generics::special_form` для `TYPING_MODULES`), результат — перший аргумент, обчислений як анотація
  (`for_annotation = true`; рядок — через `eval_forward_reference`), екземпляр. Обсяг S.
- **Критерій готовності.** Тест: `cast(Item, x).need()` і `cast("Item", x).need()` — OLS01007.

### 7. Рантайм-використання імені, якого в рантаймі немає — помилки немає

- **Що не так.** `Item()` / `isinstance(x, OD)` / `cast(Item, x)` у тілі функції, коли `Item`, `OD`
  імпортовані лише під `TYPE_CHECKING`.
- **Відтворення.** `runtime_use.py:16–18` — жодної діагностики (18/19/20). Також без діагностик (і так
  має лишитися): `:19` `cast("Item", x)`, `:20` ім'я з `else`, `:26` використання всередині
  `if TYPE_CHECKING:`, `:31` анотація локальної змінної, `:43` межа PEP 695 `[C: OD]`, `:47` `type Lazy = OD`.
  `:36` (`attr: Item` у класі) і `:39` (`def sig(x: Item)`) без future-імпорту — теж мовчання.
- **Як у Python/Odoo.** Перевірено на Python 3.12 (`python3 -I`): `:16–18` — `NameError` під час виконання;
  `:19, :20, :26, :31, :43, :47` — нормально (анотації локальних змінних не обчислюються, PEP 526; межі
  PEP 695 і `type` — ліниві); `:36, :39` — `NameError` під час створення класу/`def` на Python < 3.14 без
  future-імпорту. Це справжня помилка — **показати** (аналог правила ruff TC004 «import used at
  runtime»); pyright і mypy її не показують, бо вважають `TYPE_CHECKING` істиною.
- **Частота.** Справжніх випадків в Odoo 17–20: **0** (наївний підрахунок дав 20 у 20.0 — усі межі PEP 695
  `[C: Callable]` у `orm/decorators.py`, `orm/cache.py`, псевдоніми `type X = Callable[...]` у
  `populate`, і `pypdf`, визначене і в `else`). Бот: 0 (блоків немає). Тобто регресії на Odoo нова
  діагностика не дасть, але знайде помилку користувача, що переніс імпорт під `TYPE_CHECKING`.
- **Де в коді.** Немає. Ознака «визначено лише під TYPE_CHECKING» ніде не зберігається.
- **Рішення.**
  1. `python_arch_builder.rs::visit_if`: при `type_checking_branch == Some(true)` вести лічильник
     вкладеності; оголошення в тілі (імпорти, присвоєння, `class`, `def`) позначати
     `type_checking_only = true` (поле у `VariableSymbol`/`ClassSymbol`/`FunctionSymbol`); діапазони
     таких тіл зберігати у файлі (`FileSymbol.type_checking_ranges`).
  2. `evaluation.rs::analyze_ast`, гілка `Expr::Name`: якщо `is_in_validation && !for_annotation`, усі
     `inferred_syms` мають `type_checking_only`, вираз не в `type_checking_ranges` і не в лінивому
     контексті (межі PEP 695, значення `type X = …` — зберегти їхні діапазони там само) — нова
     діагностика **OLS01012** (або наступний вільний код; останній зараз OLS01011), рівень Warning:
     «`{0}` is defined only under TYPE_CHECKING: NameError when this code runs».
  3. Анотації (`:36, :39`) у першій версії не показувати; окремим кроком — лише без future-імпорту і
     коли `python_version < (3, 14)`.
  Ризики хибних: ім'я, перевизначене в рантаймі іншим шляхом (`try/except ImportError`, `global`,
  `else`) — тоді серед `inferred_syms` є не-TYPE_CHECKING-символ, діагностики немає; зіркові імпорти
  TYPE_CHECKING-імен з іншого модуля — не позначати (символ ще не `type_checking_only` у файлі-імпортері).
  Обсяг M.
- **Критерій готовності.** Тест на `runtime_use.py`: OLS01012 рівно на `:16, :17, :18`. Регресія Odoo
  18/19/20 і бот: 0 нових OLS01012.

### 8. Hover, перехід, перейменування всередині рядкової анотації

- **Що не так.** Навіть після меж 3–4 курсор на `Item` у `"Item"` потрапляє на `StringLiteral` у AST
  файлу: hover/goto/references/rename/semantic tokens не бачать імені.
- **Відтворення.** Не відтворено окремо (залежить від меж 3–4); hover на рядок зараз показує тип `str`.
- **Як у Python/Odoo.** Pyright/pylance підтримують навігацію всередині рядкових анотацій.
- **Частота.** Як межі 3–4 (≤ 20 на версію Odoo).
- **Де в коді.** Пошук виразу під курсором: `server/src/features/ast_utils.rs`, `hover.rs`,
  `definition.rs`, `references.rs`, `rename.rs`, `semantic_tokens.rs`.
- **Рішення.** Коли під курсором `StringLiteral`, що є анотацією, розібрати його
  `ruff_python_parser::typing::parse_type_annotation(string_expr, source)` (точні діапазони для
  простих рядків, `AnnotationKind::Simple`) і шукати вузол у розібраному виразі. Обсяг M, пріоритет P3.
- **Критерій готовності.** Тести hover/definition на `Item` у `"Item"` і `list["Item"]`.

## Пункти для ROADMAP

- [ ] **P1** Розділ після `if TYPE_CHECKING:` будувати за гілкою перевірки типів (`static_condition::type_checking_branch`, `python_arch_builder::visit_if`) — хибна OLS01003 на `odoo/sql_db.py` (19/20) і `odoo/tests/test_cursor.py` (20) (розділ «`if TYPE_CHECKING: … else: …`»)
- [ ] **P2** Імена лише під `TYPE_CHECKING` — завжди визначені для типів (той самий крок) — hover `Registry | Any` на 700–960 анотаціях Odoo 19/20, `X | None` (27/67 анотацій) втрачається (розділ «Імена лише під `TYPE_CHECKING`…»)
- [ ] **P2** Рядкова анотація — вираз, а не `str`: `Evaluation::eval_forward_reference` у `analyze_ast` (`for_annotation`) — хибний тип `str` у hover, OLS03002 на `self.env[x]` при `x: "..."` (розділ «Рядкова анотація цілком»)
- [ ] **P2** Рядки в аргументах типу й об'єднаннях (`list["Item"]`, `Optional["Item"]`, `"Item" | None`, `Callable[..., "Item"]`) через ту саму функцію; оновити `generics.md`/`decorators.md` і тести `fw_*` (розділ «Рядки всередині анотації»)
- [ ] **P3** Ліниві анотації (future-імпорт, Python ≥ 3.14): запасний пошук імені в модулі на кінці файлу — 21–42 сигнатури на версію Odoo (розділ «Неквотована анотація з future-імпортом…»)
- [ ] **P3** `typing.cast(T, v)` дає `T` (і рядковий `T`) (розділ «`typing.cast` не дає типу»)
- [ ] **P3** Нова діагностика OLS01012: рантайм-використання імені, визначеного лише під `TYPE_CHECKING` (NameError); в Odoo 0 випадків (розділ «Рантайм-використання…»)
- [ ] **P3** Hover/перехід/перейменування всередині рядкових анотацій (`parse_type_annotation`) (розділ «Hover, перехід… всередині рядкової анотації»)

Порядок реалізації: 1–2 (один крок, S) → 3–4 (M) → 5 (використовує запасний пошук з 3) → 6 → 7 → 8.

## Що не підтвердилось

- **Неквотовані анотації з TYPE_CHECKING-іменами працюють** (тип є, виклики перевіряються): імпорт,
  `typing.TYPE_CHECKING`, псевдонім `ItemAlias = Item`, `ItemList = list[Item]`, клас під блоком
  (`tc_names.py:67,70–72,74`), `OrderedDict` (`:76`), `Optional[Item]` (`future_mod.py:37`).
- **Циклічні імпорти через TYPE_CHECKING розв'язуються**: `cyc_a.py:20`, `cyc_b.py:17` (OLS01007); в
  Odoo 19/20 `Registry` (`self.pool`, `self.env.registry`), `Field` (`self._fields[...]`), `Transaction`,
  `odoo.http.request` (`Request`, у 20 — з `TYPE_CHECKING`/`else`) знаходяться (`odoo_types.py:19–21,25,27`).
- **TypeVar і псевдонім декораторів під TYPE_CHECKING** (`C = TypeVar("C", bound=Callable)`,
  `Decorator = Callable[[C], C]` в `orm/decorators.py`) працюють: `@api.depends` зберігає сигнатуру
  (`odoo_types.py:24`, OLS01007 у 18/19/20).
- **Посилання класу на себе** в анотаціях методів (з future-імпортом) і **анотації атрибутів класу**
  з класом нижче — працюють (межа 5).
- **Рантайм-використань TYPE_CHECKING-імен в Odoo немає** (межа 7): наївні 20 збігів у 20.0 — ліниві
  контексти або ім'я з `else`.
- **Зависання hover** під час проб — не сервер: мій клієнт слав позицію `character: -1` (голка не
  знайдена в рядку).
- Поза темою, для інших досліджень: `self.env.cr` — `Any` в Odoo 18/19/20 (hover, `odoo_types.py:22`):
  `python_arch_builder_hooks.rs` додає `Environment.cr` без значення, що затуляє анотацію
  `cr: BaseCursor`; OLS01007 на `odoo/tools/pdf/__init__.py:82/83/91` є і в 18.0 без TYPE_CHECKING
  (`pypdf` не встановлено) — не ця межа.
- Не перевірено: forward references у стабах typeshed (`ZipFile.getinfo -> ZipInfo` дає `Any`, але
  методи стабів без аргументів типу й так «нічого не кажуть», `docs/generics.md`), Python 3.14 (у
  системі лише 3.12; поведінка — за PEP 649/749).

## Додаток

Фікстура: `fixtures/01-type-checking/tc_probe/` (модуль Odoo, `depends: base`; файли лише для
статичного аналізу — кілька з них навмисно дали б `NameError` при імпорті). `odoo_fwd.py` потребує
`odoo.orm` (19+), у 18.0 — очікувана OLS02001. Інструменти: `fixtures/01-type-checking/tools/`.

Діагностики (кожна версія ~4 с):
```bash
fixtures/01-type-checking/tools/run.sh 19.0 19.0     # копіює tc_probe у W/addons, -p, друкує діагностики
```
Hover через LSP (сервер з `odools.toml` у `W/hws`: `odoo_path` версії, `addons_paths = [W/addons]`,
`python_command` = інтерпретатор):
```bash
fixtures/01-type-checking/tools/hv.sh 19.0 tc_names.py "34:x" "66:, m:2" "odoo_types.py|19:pool"
# формат проби: [файл|]рядок:голка[:зсув] — hover на першому входженні голки в рядку
```
Частота (лише читання):
```bash
for v in 17.0 18.0 19.0 20.0; do python3 -I tools/count.py ~/odoo_linter/.odoo-src/$v; done   # блоки, імена, рядкові анотації, рантайм-використання, cast
python3 -I tools/count.py ~/odoo_linter/.odoo-src/20.0 --examples 25                            # приклади
for v in 18.0 19.0 20.0; do python3 -I tools/union_count.py ~/odoo_linter/.odoo-src/$v; done  # `X | …` з TYPE_CHECKING-іменем
for v in 17.0 18.0 19.0 20.0; do python3 -I tools/later_count.py ~/odoo_linter/.odoo-src/$v; done  # імена класів нижче у файлі
python3 -I tools/count.py ~/odoo_bot_18/addons; python3 -I tools/count.py server/typeshed
```
Наявні діагностики всього Odoo: останні події `diagnostic` у
`scratchpad/whole-{18.0,19.0,20.0}-star.json`, відфільтровані за `code == "OLS01003"` і файлами з
блоками `TYPE_CHECKING` (`count.py --files`).

Рантайм-поведінка Python 3.12 (`python3 -I` з фрагментами): `def f(x: OD)` без future → `NameError`;
з future → `{'x': 'OD'}`; `def f(x: "Item" | None)` → `TypeError`, з future — нормально; локальна
`x: OD = 1` — нормально; `class A: x: OD` → `NameError`; `cast(OD, 1)` → `NameError`, `cast("OD", 1)` —
нормально; `def f[C: Callable]`, `type A = Callable[...]` — нормально; `OD()`, `isinstance(x, OD)` у
тілі функції → `NameError` під час виклику.
