# 05. Конструкції, що синтезують члени класу чи модуля

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

Хибних OLS01001 «not found» на атрибутах немає взагалі: сервер не повідомляє про невідомий атрибут, а
OLS01001/OLS01002/OLS01003 стосуються лише базових класів. Тому динамічні атрибути (`__getattr__`,
`setattr`, `type(...)`, метаклас) і більшість синтезованих членів (`Enum`, `NamedTuple`, `TypedDict`)
сервер просто не типізує, і це межа можливостей (P2–P3). Справжні хибні діагностики на правильному коді
є в чотирьох місцях. (1) Функцію, збережену в атрибуті екземпляра (`self.unaccent = _unaccent`),
сервер викликає як метод і прив'язує `self`, звідси OLS01007: 10/14/11 разів в Odoo 18/19/20.
(2) Імена, які дає модульний `__getattr__` (PEP 562), дають OLS02001. Найчастіше це
`from odoo.tools import ormcache` в Odoo 20 (код, перенесений з 17–19) і неповні стаби typeshed
(`from pygments.lexers import PythonLexer`). (3) Базовий клас із кількома визначеннями (try/except
ImportError, if/else) дає OLS01003, і сервер відкидає цю базу: 9–10 разів у кожній версії.
(4) OLS03024 «Models declared in a function» з'являється на будь-якому класі у функції, хоча
моделей серед них лише ~13 %: 63/56/82 разів. Рекомендовано: P1 — пункти 1–3 (обсяг S–M кожен) і
OLS01002 для бази з невідомим значенням (S); P2 — OLS03024 (S) і типізація членів `Enum` (M); решта — P3.

## Межі

### Функція в атрибуті екземпляра викликається як метод

- **Що не так** — `self.unaccent = _unaccent if ... else lambda x: x` (`odoo/modules/registry.py:204`),
  `self.env.registry._auto_install_template = try_loading` (`account/models/ir_module.py:83`). Якщо
  функцію записано в `__dict__` екземпляра, Python її не прив'язує, тож `self.unaccent(x)` — правильний
  виклик з одним аргументом. Сервер вважає її методом і рахує `self`.
- **Відтворення** — `fixtures/05-class-constructs/addons/rc05/dyn.py`:
  - рядок 94 `reg.unaccent("a")` → OLS01007 `_plain takes 1 positional arguments but 2 was given`;
  - рядок 95 `reg.on_close()` (лямбда) → OLS01007 `<lambda> takes 0 positional arguments but 1 was given`;
  - рядок 97 `reg.late("a")` (присвоєно ззовні) → OLS01007.

  Рядок 99 `Registry.on_class = _plain; reg.on_class()` — без діагностики, і це правильно: функція на
  класі прив'язується. Рядок 67 `Gen.m2 = Gen.m; Gen().m2(1, 2)` → OLS01007, теж правильно.
- **Як у Python/Odoo** — функції є дескрипторами лише як атрибути класу. Атрибут екземпляра повертається
  як є ([Data model, «Instance methods»](https://docs.python.org/3/reference/datamodel.html#instance-methods)).
  Перевірено в `fixtures/05-class-constructs/pycheck.py`: `reg.unaccent('a')` → `'a'`. Це правильна
  ситуація, і сервер має прийняти її мовчки.
- **Частота** — із результатів `--parse` усього Odoo: 10 (18.0), 14 (19.0), 11 (20.0) хибних OLS01007.
  Це `registry.unaccent(...)` у `website/models/website.py`, `odoo/models.py` або `odoo/orm/fields*.py`,
  `registry.py`; `_delayed_account_translator`/`_auto_install_template` в `account/models/ir_module.py`;
  `unaccent_python`; у 20.0 ще `self._when_closed()` (`odoo/tests/test_cursor.py:125`). Шаблон
  `self.x = lambda` трапляється 3/3/4 рази в Odoo 17/18/20; у ботах 0.
- **Де в коді** — `server/src/core/evaluation.rs`: гілка `Expr::Attribute` ставить
  `ContextKey::IsAttrOfInstance` для будь-якого члена (≈ рядок 1550). Гілка виклику передає його як
  `on_instance` у `Evaluation::validate_call_arguments` (≈ 1324, функція — 2166).
  `generics::binds_first_param` (`generics.rs:595`) теж дивиться лише на цей прапорець. Атрибути,
  присвоєні через `obj.x = ...`, — ext-символи (`symbols/storage.rs`, `ExtSymbolStore`; див.
  `tests/python/test_instance_attributes.rs`). Їх не відрізняють від членів, оголошених у тілі класу.
- **Рішення** — під час присвоєння ext-символу запам'ятати, через що його впроваджено: через екземпляр
  (`self.x =`, `obj.x =`, база — instance) чи через клас (`Cls.x =`, `cls.x =`). Якщо член — змінна,
  впроваджена через екземпляр, і її значення — функція чи лямбда, то `on_instance = None`: перший
  параметр не прив'язується, і перевірка йде як для звичайної функції. Те саме треба зробити для
  `binds_first_param`. Ризик: змінна з тіла класу (`x = f`) має й далі прив'язуватися, бо Python так
  робить. Обсяг S–M.
- **Критерій готовності** — у фікстурі `dyn.py` рядки 94, 95, 97 без діагностики. `reg.unaccent()` без
  аргументів дає OLS01007 «takes 1 … but 0». Рядки 67 і 99 без змін. Тест у `tests/python` на файл
  `instance_attributes.py` (додати функцію в атрибут). Регресія: у `--parse` 18/19/20 зникають рівно
  10/14/11 OLS01007 (`_unaccent`, `<lambda>`, `load_account_translations`, `try_loading`), нових немає.

### Модульний `__getattr__` (PEP 562) і неповні стаби

- **Що не так** — `from mod import name`, де `name` дає `def __getattr__(name)` модуля, дає OLS02001
  «not found».
- **Відтворення**:
  - `addons/rc05/modga_use.py:2` `from .modga import lazy_value` → OLS02001. Повідомлення зіпсоване:
    `/.home…odoo-src.18.0.odoo.addons.rc05.modga.lazy_value not found` — шлях із крапками і не той корінь.
  - `addons/rc05_imp/imp.py:5` `from odoo.tools import ormcache` → в Odoo 20 OLS02001
    `odoo.tools.ormcache not found`, в 17–19 нічого (там це справжнє ім'я).
  - `imp.py:8` `from pygments.lexers import PythonLexer` → OLS02001 у будь-якій версії. Стаб typeshed
    `stubs/Pygments/pygments/lexers/__init__.pyi` закінчується `def __getattr__(name: str): ...  # incomplete module`.
  - `imp.py:4` `from odoo.tests.common import Form` → OLS03301 (застарілий імпорт) у всіх версіях. Проте
    в Odoo 20 `odoo/tests/common.py` уже не має `__getattr__` і імені `Form`, тож це ImportError —
    помилку там недооцінено.

  `modga.lazy_value` (рядок 5) мовчить, тип невідомий (рядок 6, проба мовчить).
- **Як у Python/Odoo** — PEP 562: `from m import x` викликає `m.__getattr__('x')`. Перевірено в
  `pycheck.py`. В Odoo 20 `odoo/tools/__init__.py:22-28` повертає `odoo.orm.cache.ormcache` з
  `DeprecationWarning("Since 20.0 import ormcache from odoo.api")`. Отже імпорт правильний, але
  застарілий. Специфікація типізації вимагає вважати, що модуль зі стабом `def __getattr__` має будь-яке
  ім'я (неповний стаб).
- **Частота** — в Odoo 17/18/19 `from odoo.tools import ormcache|cache` трапляється 9/9/15 разів, а
  `tools.ormcache` — 59/52/56 разів. В Odoo 20 обох уже 0: їх перенесено на `api.ormcache`. Тож межа
  вдарить по сторонніх модулях, які переносять на 20. У ботах (18.0) `tools.ormcache` трапляється 1 раз.
  Модульний `__getattr__` у самому Odoo є у 2–3 модулях на версію (`web/controllers/__init__.py`,
  `odoo/tests/common.py` 17–19, `odoo/tools/__init__.py` 20). У typeshed таких стабів 39 (Pygments,
  tensorflow, `encodings`, `__main__`).
- **Де в коді** — `server/src/core/import_resolver.rs::resolve_import_stmt`. Для `Form` є лише
  вузький гачок: `resolve_import_stmt_hook` (рядок 40) і `SymbolTable::member_symbol_hook`
  (`symbols/symbol_table_impl.rs` ≈ 2104), без меж версій. Діагностику дає
  `python_arch_eval.rs` ≈ 471 (OLS02001).
- **Рішення**:
  1. Загальне. Коли ім'я не знайдено у файлі модуля, де є функція верхнього рівня `__getattr__`, імпорт
     вважається знайденим. Значення — результат `__getattr__` (його evaluations), а коли він порожній,
     то тип невідомий. OLS02001 при цьому немає. Так само для `module.name`.
  2. Гачок Odoo 20+ (як для `Form`). `odoo.tools.ormcache`/`cache` розв'язуються в
     `odoo.orm.cache.ormcache`/`odoo.orm.cache` з діагностикою застарілості, текст — з самого Odoo.
  3. Обмежити гачок `Form` версіями 17.0–19.x. У 20 має лишатися OLS02001.

  Ризик: друкарська помилка в імені з такого модуля стане невидимою. Це прийнятно, бо Python і
  специфікація теж приймають таке ім'я. Обсяг S (1) + S (2, 3).
- **Критерій готовності** — `modga_use.py:2` і `imp.py:8` без діагностики. Тест `tests/python`
  (`from .m import x` при модульному `__getattr__`). Тест у `tests/odoo` для 20: `from odoo.tools import ormcache`
  дає діагностику застарілості, а не OLS02001. Регресія `--parse` 17–20 без нових діагностик.

### Базовий клас із кількома визначеннями (OLS01003)

- **Що не так** — `try: from werkzeug.routing import NumberConverter except ImportError: from
  werkzeug.routing.converters import NumberConverter`, потім `class SignedIntConverter(NumberConverter)`.
  Сервер видає OLS01003 «Multiple definition found for base class» і **викидає базу**: члени базового
  класу зникають.
- **Відтворення**:
  - `addons/rc05/bases2.py:7` — обидва визначення — той самий клас (реекспорт через `base_b.py`) →
    OLS01003. Рядок 11 `SameClassTwice().m(1)` мовчить: базу втрачено.
  - `bases.py:59` (try/except, `StrEnum` або власний клас), `bases.py:71` (if/else), `bases.py:93`
    (`Probe if True else object`) → OLS01003.
  - `en.py:52` `class Mode(StrEnum)` → OLS01003.
- **Як у Python/Odoo** — виконується одна гілка, і клас має одну базу. Це правильний код, де
  попередження зайве.
- **Частота** — `--parse` усього Odoo дає 9 (18.0), 9 (19.0), 10 (20.0), і всі на правильному коді:
  `ir_http.py` (`NumberConverter`), `cli/upgrade_code.py` (`Command`), `test_lint` (`PyLinter = object`),
  `sql_db.py` (`psycopg2.extensions.connection`/`ConnectionInfo`, 20: `_CursorProtocol`),
  `service/server.py` (`WSGIHandler` з gevent), `tools/misc.py` (`xlwt.Workbook`),
  `tools/pdf` (`PdfFileWriter`), `auth_totp_mail(_enforce)/controllers/home.py`,
  `test_l10n/tests/test_country.py`.
- **Де в коді** — `server/src/core/python_arch_eval.rs::load_base_classes` (≈ 879–945): гілки
  `eval_base.len() > 1` і `ref_sym.len() > 1` дають діагностику і `continue`.
- **Рішення** — спершу прибрати дублікати після `follow_ref`: той самий клас — одна база. Цього
  досить для реекспортів (`NumberConverter`). Якщо після цього лишилося кілька різних класів, взяти їх
  усі як альтернативні бази без діагностики. Це те саме, що наявні альтернативи union: член шукається
  в будь-якій, а виклик повідомляється, лише якщо не підходить жодна. Простіший варіант — взяти першу
  (гілку `try`). Якщо серед визначень є не-клас (`PyLinter = object`, `xlwt = None`), брати лише класи.
  Обсяг: дублікати — S, альтернативи — M.
- **Критерій готовності** — у `bases.py`/`bases2.py`/`en.py` немає OLS01003, а `SameClassTwice().m(1)`
  дає OLS01007. Регресія: зникають 9/9/10 OLS01003 і нових немає. MRO моделей не змінюється, бо
  `_inherit` не зачеплено.

### Базовий клас, значення якого невідоме (OLS01002)

- **Що не так** — `Alias3 = mod.Probe`, де `mod = importlib.import_module(...)`, потім `class J(Alias3)`
  → OLS01002 «Alias3 not found». Клас-база є в рантаймі, але сервер не може обчислити її значення.
- **Відтворення** — `addons/rc05/bases.py:79` (розпакування кортежу) і `bases.py:86` (просте
  присвоєння) → OLS01002.
- **Як у Python/Odoo** — правильний код (`odoo/tools/pdf/__init__.py:61`:
  `PdfReaderBase, PdfWriter, ... = pypdf.PdfReader, ...` після `importlib.import_module`).
- **Частота** — 3 (18.0), 3 (19.0), 5 (20.0; ще 2 через відсутній на хості `pypdf`).
- **Де в коді** — `load_base_classes`: коментар каже «if it's a variable and not a value … skip
  diagnostic». Але `VariableSymbol::is_value` (`symbols/storage/variable_symbol.rs:114`) — це
  `!evaluations.iter().any(|x| x.value.is_none())`, і для **порожніх** evaluations воно дає `true`.
  Невідома змінна вважається «значенням не-класом». Це ймовірна причина, вивід зроблено з коду.
- **Рішення** — OLS01002 лише якщо змінна має evaluations і всі вони — значення. Порожні evaluations
  означають невідомий тип, і тоді сервер мовчить. Обсяг S.
- **Критерій готовності** — `bases.py:79,86` без діагностики. Тест: `class X(1)` або `X = 5; class C(X)`
  і далі дає OLS01002. Регресія: зникають OLS01002 у `tools/pdf`.

### OLS03024 на класах, що не є моделями

- **Що не так** — будь-який клас усередині функції отримує Info OLS03024 «Models declared in a function
  are not supported by OdooLS», навіть `class MockedDatetime(datetime)` чи `class PriorityQueue`.
- **Відтворення** — `addons/rc05/bases.py:40` `class Inner(Probe)` у функції → OLS03024.
- **Як у Python/Odoo** — звичайний локальний клас. Повідомлення неправдиве: це не модель.
- **Частота** — 63/56/82 діагностик у `--parse` 18/19/20. За AST класів у функціях в Odoo 17/18/19/20
  відповідно 47/52/50/73 не-моделей проти 8/8/7/9 моделей. У ботах 5 не-моделей і 0 моделей.
- **Де в коді** — `server/src/core/python_arch_eval.rs::visit_class_def` (≈ 975–978) перевіряє лише
  `get_in_parents(..., FUNCTION)`. Чи клас є моделлю, вирішує
  `PythonOdooBuilder::is_symbol_model` (`python_odoo_builder.rs:350`), але її викликають лише в
  гілці `else`.
- **Рішення** — видавати OLS03024 лише тоді, коли клас успадковує `BaseModel` (`is_symbol_model` без
  побічних ефектів або `ClassSymbol::inherits`). Обсяг S.
- **Критерій готовності** — `bases.py:40` без діагностики. Тест на модель у функції (OLS03024 лишається).
  Регресія: у 18.0 лишаються лише класи `models.Model` (`ir_model.py:482`, `test_new_fields.py`).

### Члени `Enum`

- **Що не так** — `Color.RED` має тип значення (`1`, `"g"`, `auto()`), а не члена класу `Color`.
  Не типізовано `.name`, `.value`, ітерацію `for c in Color`, `Color["RED"]` і функціональне
  `Enum("Animal", "ANT BEE")`. Через тип значення є і хибна діагностика: власний метод enum, названий
  як метод типу значення, перевіряється за сигнатурою з `str`.
- **Відтворення** — `addons/rc05/en.py`:
  - `Color.RED.describe(1)` (рядок 22), `Color["RED"].describe(1)` (24), ітерація (26),
    `Holder.P.value.m(1)` (71) і `Color.RED.name.upper(1)` (73) — мовчать.
  - `Color("g").describe(1)` (72) → OLS01007: виклик класу дає екземпляр, і це працює.
  - **Рядок 83 `Kind.A.count()` → хибна OLS01007 `count takes 2 positional arguments but 1 was given`**:
    сервер бере `str.count`.
  - `en_odoo.py:5` `Command.CREATE.bit_length(1)` → OLS01007. Це правильно лише тому, що значення `0` —
    `int`, як і `IntEnum`.
- **Як у Python/Odoo** — члени є екземплярами класу (`type(Kind.A) is Kind`), а `Kind.A.count()`
  повертає 1, а не помилку (`pycheck.py`). Див. [enum HOWTO](https://docs.python.org/3/howto/enum.html).
  `Kind.A.upper()` — AttributeError, яку сервер теж не бачить.
- **Частота** — підкласів Enum в Odoo 17/18/19/20: 10/32/33/40. Серед них `odoo.fields.Command`
  (17/18) і `odoo/orm/commands.py` (20), а `Command.create(...)` — з найчастіших викликів у модулях.
  Ще є `ir_cron` (20), `bus/websocket.py`, `tools/sql.py`. Функціональних `Enum("X", ...)` 0. У ботах 0.
  Хибних OLS01007 через збіг імен у `--parse` Odoo — 0.
- **Де в коді** — у `server/src/` немає жодної обробки `Enum`/`EnumMeta`. Атрибути класу
  обчислюються зі значення присвоєння. `name`/`value` у стабі — властивості зовнішнього класу, які
  без зв'язаних аргументів типу не читаються (`SyncOdoo::readable_without_bindings`, `odoo.rs:1536`).
- **Рішення** — гачок у ARCH_EVAL для класу, що успадковує `enum.Enum`. Присвоєння в тілі класу, крім
  dunder/`_sunder_`, функцій, дескрипторів і вкладених класів, стають екземплярами цього класу, а
  значення запам'ятовується. `.value` — тип запам'ятованого значення: для `auto()` це `int`, у
  `StrEnum` — `str`. `.name` — `str`. `Color[...]`, ітерація і `Color(v)` — екземпляр. Обсяг M.
  Ризик: `_ignore_`, `nonmember`/`member` і `property` у тілі треба виключити, інакше будуть нові
  хибні типи.
- **Критерій готовності** — проби `en.py` 22/24/26/71/73 дають OLS01007, а рядок 83 — ні. Тест
  `tests/python` з `IntEnum`/`StrEnum`/`Flag`. Регресія 17–20 без нових діагностик.

### Методи стабів, що повертають `Self` (`NamedTuple._replace`, pydantic, attrs)

- **Що не так** — `pr._replace(a=2)`, `Pair._make(...)` (`-> typing_extensions.Self` у
  `typing.pyi:1018-1020`), pydantic v1 `st.copy()`/`Status.parse_obj()` і `attrs.evolve(x)` дають
  невідомий тип.
- **Відтворення** — `nt.py:18,21`, `libs.py:30,31,53` мовчать. Для порівняння `dataclasses.replace(pt)`
  (`dc.py:21`) і `parse_obj_as(List[Status], ...)` (`libs.py:32`) дають тип: це функції модуля з
  TypeVar.
- **Як у Python** — повертають екземпляр того самого класу.
- **Частота** — `NamedTuple`-класів в Odoo 3/4/10/20, `namedtuple()` 18/11/6/5. Pydantic є в ботах
  (2 файли, 4 класи, pydantic 1.10.26 у контейнері `odoo-bot18-odoo` і на хості). attrs у коді Odoo і
  ботів не використовується.
- **Де в коді** — `SyncOdoo::ensure_evaluations_for_use`/`readable_without_bindings` (`odoo.rs` ≈ 1520–1539).
  Метод класу із зовнішнього файлу без зв'язаних аргументів типу «нічого не каже», і це свідоме
  рішення 1.8.0 (`docs/generics.md`). Чому мовчить `attrs.evolve(inst: _T) -> _T`, не з'ясовано:
  ймовірно, через реекспорт `attrs/__init__.pyi` → `attr`. Не відтворено окремо.
- **Рішення** — вузький виняток: результат `Self`/`typing_extensions.Self` методу зовнішнього класу
  — це отримувач, бо прив'язувати нічого не треба. pydantic v1 `cls: Type['Model'] -> 'Model'`
  вимагає зв'язування TypeVar через `cls`/`self` у рядковій формі, тож це тема generics. Обсяг S
  (Self), M (TypeVar через `self`/`cls`).
- **Критерій готовності** — проби `nt.py:18,21` і `libs.py:31` дають OLS01007. Регресія без нових діагностик.

### `NamedTuple`/`namedtuple`: індекс, розпакування, функціональні форми

- **Що не так** — поля класу `NamedTuple` типізовано (`nt.py:16`), власні методи теж (`nt.py:24`,
  `nt.py:41` на класі над `namedtuple()`). Не типізовано `pr[1]` (рядок 17), розпакування
  `a, b = pr` (23), поля `NamedTuple("Fn", [("p", Probe)])` (44) і поля `namedtuple("Coord", "x y")`.
- **Як у Python** — `NamedTuple` — це `tuple[int, Probe]` з іменами.
- **Частота** — див. вище. Здебільшого в `odoo/tools`, `http`, `l10n_*`. У ботах 1 клас.
- **Рішення** — для класу над `NamedTuple` скласти з анотованих полів аргументи типу бази
  `tuple[...]`. Тоді індекс літералом і розпакування запрацюють механізмом `generics`
  («A tuple of different types … by unpacking or by an integer literal index»). Для `namedtuple()`
  треба синтезувати клас з полями `Any`. Обсяг M. P3.
- **Критерій готовності** — проби `nt.py:17,23,44` дають OLS01007.

### Ключі `TypedDict`

- **Що не так** — `mv["probe"]`, `mv.get("probe")`, успадковані ключі й параметр типу `Movie` дають
  невідомий тип.
- **Відтворення** — `td.py:13,14,16,26,30,34` мовчать.
- **Як у Python** — у рантаймі це `dict`, ключі описані для типізації
  ([PEP 589](https://peps.python.org/pep-0589/), `Required`/`NotRequired` — PEP 655).
- **Частота** — класів `TypedDict`: 0/0/2/6 (Odoo 17/18/19/20: `http/session.py`, `routing_map.py`,
  `ir_http.py`, `tools/babel`). Функціональних 0, у ботах 0.
- **Рішення** — індекс рядковим літералом на значенні типу TypedDict дає тип анотації ключа з
  урахуванням баз. `.get(k)` дає `T | None`. Обсяг M. P3.

### Аргументи конструктора класу не перевіряються

- **Що не так** — `Point(1, Probe(), [], 4)`, `Point(x=1, y=Probe(), z=3)`, `Point()`, `Frozen(1)` при
  `kw_only` (`dc.py:15-17,34`) і навіть `Probe(1, 2)` (`probe.py:9`) мовчать. У Python це TypeError
  (`pycheck.py`).
- **Де в коді** — `evaluation.rs` ≈ 1213–1245: `__init__` шукають лише заради гачків, а виклик
  `validate_call_arguments` для конструктора закоментовано.
- **Рішення** — не вмикати перевірку конструкторів без синтезованих сигнатур. Інакше з'являться хибні
  діагностики на `@dataclass` (поля → параметри, `field(init=False)`, `KW_ONLY`, `InitVar`, успадкування),
  `NamedTuple`, `TypedDict(...)`, pydantic (`**data`), attrs (`attr.ib`), `Enum(value)` і метакласах із
  `__call__` (`dyn.py:36` `WithMeta(1, 2, 3)` правильно). Якщо вмикати, то лише для класів, де `__init__`
  чи `__new__` визначено явно у файлі (не в стабі), без метакласу з `__call__` і без декораторів класу.
  Обсяг L. P3.

### Динамічні атрибути: `__getattr__` класу, метаклас, `type(...)`, `setattr`, `Form`

- **Що не так** — сервер мовчить (і це правильно), але тип невідомий. Сюди належать
  `Lazy().anything` з `__getattr__ -> Probe` (`dyn.py:11`), `WithMeta()` з метакласом
  `__call__ -> Probe` (37), атрибут з `setattr(Target, name, ...)` у циклі (48), `type("Made", (Probe,), {})()` (51).
  Так само поля `odoo.tests.Form` (`form_use.py:7`; `f.nonexistent` в Odoo — AttributeError, сервер мовчить).
- **Частота** — `__getattr__` у класах Odoo 10–13 на версію, зокрема `odoo/tests/form.py`, і `Form(`
  трапляється ~2300 разів у тестах кожної версії. `type(name, bases, ns)` 2–7, у ботах 5 у 3 файлах.
  `setattr(Клас, ...)` 3–9 (`base_sparse_field`, `base_automation`).
- **Рішення** — для `__getattr__` з анотацією або простим `return` брати його результат як тип
  невідомого атрибута, лише для мовчазного вводу (hover, автодоповнення), без нових діагностик.
  `Form(env[m])` можна типізувати гачком: атрибути — поля моделі `m`. Обсяг M. P3.

### Поля моделі, додані динамічно (OLS03011)

- **Відтворення** — `odoo_models.py:67` (`locals()['f_%d' % i] = fields.Char()` у циклі тіла класу) і
  `odoo_models.py:88` (`setattr(Synth, 'g_a', fields.Char())` після класу) → OLS03011
  «Invalid search domain field». В Odoo поле існує.
- **Частота** — 0 в Odoo 17–20 і в ботах (AST, див. додаток). Odoo додає поля `_add_field` лише
  в `ir_model.py` (поля `x_` з бази) і в `models.py`. Магічні поля сервер уже додає
  (`python_odoo_builder.rs::_add_magic_fields`).
- **Рішення** — не робити. Якщо колись треба буде, OLS03011 можна не видавати для класу, тіло якого
  містить `locals()[...] =` чи на який є `setattr(Клас, ...)`. P3.

### `id` у доменах методів самого `BaseModel`

- **Відтворення** — `--parse` 18.0: `odoo/models.py:1615, 4155, 6619, 6762` → OLS03011
  `id is not a member of BaseModel`. У 19/20 такого немає.
- **Як в Odoo** — `self` у методах `BaseModel` — будь-яка модель, і `id` є завжди.
- **Де в коді** — `_add_magic_fields` працює лише для класів-моделей (`_name`), а `BaseModel` має `_name = None`.
- **Рішення** — для `BaseModel` додати `id`/`display_name` (як `env` у `python_arch_builder_hooks.rs`)
  або не перевіряти домен, коли `self` — `BaseModel`. Обсяг S. P3, бо лише ядро Odoo 18.

### Базовий клас — виклик зі стабу (OLS01001)

- **Відтворення** — `bases.py:28` `class D(TypedDict("D", {...}))` → OLS01001 `TypedDict() not found`.
  `bases2.py:31` `class W(type.__new__(type, "Tmp", (), {}))` → OLS01001 `type.__new__() not found`.
  Натомість виклик власної фабрики (`bases.py:45`, `bases2.py:27`) мовчить або дає базу, і
  `class Field(MetaField('DummyField', (object,), {}))` (`odoo/fields.py` 17/18) теж без діагностики.
- **Частота** — 0 в Odoo і ботах (база-виклик — лише `odoo/fields.py`).
- **Рішення** — для бази-виклику (`Expr::Call`) з порожнім обчисленням не видавати OLS01001, а
  вважати базу невідомою. Обсяг S. P3.

## Пункти для ROADMAP

- [ ] **P1** Функція чи лямбда, присвоєна атрибуту екземпляра (`self.x = f`, `obj.x = f`), не прив'язує `self` під час виклику — хибні OLS01007 на `registry.unaccent(...)`, `_auto_install_template(...)`: 10/14/11 в Odoo 18/19/20 (розділ «Функція в атрибуті екземпляра викликається як метод»)
- [ ] **P1** Модульний `__getattr__` (PEP 562, неповні стаби typeshed): ім'я з такого модуля знайдене, тип — результат `__getattr__` — хибна OLS02001 на `from pygments.lexers import PythonLexer`, `from .m import lazy` (розділ «Модульний `__getattr__` (PEP 562) і неповні стаби»)
- [ ] **P1** Odoo 20: `from odoo.tools import ormcache|cache` розв'язується в `odoo.orm.cache` з попередженням про застарілість замість OLS02001; гачок `odoo.tests.common.Form` лише для 17.0–19.x — код, перенесений з 17–19 (9–15 імпортів і 52–59 `tools.ormcache` на версію) (розділ «Модульний `__getattr__` (PEP 562) і неповні стаби»)
- [ ] **P1** Базовий клас із кількома визначеннями (try/except ImportError, if/else): дублікати після `follow_ref` — одна база, різні класи — альтернативні бази без OLS01003 — 9–10 хибних OLS01003 на версію, і базу зараз втрачено (розділ «Базовий клас із кількома визначеннями (OLS01003)»)
- [ ] **P1** OLS01002 лише для змінної, всі evaluations якої — значення; невідома (порожні evaluations) — мовчки — `VariableSymbol::is_value` істинне для порожніх, хибні OLS01002 у `odoo/tools/pdf` (розділ «Базовий клас, значення якого невідоме (OLS01002)»)
- [ ] **P2** OLS03024 лише для класів, що успадковують `BaseModel` — 63/56/82 Info на версію, ~87 % з них не моделі (розділ «OLS03024 на класах, що не є моделями»)
- [ ] **P2** Члени `Enum` як екземпляри класу, `.name`/`.value`, `Color[...]`, ітерація — зараз тип значення, звідси хибна OLS01007 на власному методі з іменем методу `str`/`int`; `Command` Odoo — `IntEnum` (розділ «Члени `Enum`»)
- [ ] **P3** Результат `Self` методу зовнішнього класу — це отримувач (`NamedTuple._replace/_make`, pydantic `copy`) (розділ «Методи стабів, що повертають `Self`»)
- [ ] **P3** `NamedTuple` як `tuple[...]` полів: індекс літералом, розпакування, функціональні `NamedTuple()`/`namedtuple()` (розділ «`NamedTuple`/`namedtuple`: індекс, розпакування, функціональні форми»)
- [ ] **P3** Типи ключів `TypedDict` (`d["k"]`, `.get`, бази) (розділ «Ключі `TypedDict`»)
- [ ] **P3** Перевірку аргументів конструктора вмикати лише з синтезованими сигнатурами (`@dataclass`, `NamedTuple`, pydantic, attrs, `Enum`, метаклас із `__call__`) (розділ «Аргументи конструктора класу не перевіряються»)
- [ ] **P3** Тип атрибута з `__getattr__` класу і полів `odoo.tests.Form` для hover та автодоповнення, без діагностик (розділ «Динамічні атрибути»)
- [ ] **P3** `id`/`display_name` у доменах методів `BaseModel` (Odoo 18 `odoo/models.py`, 4 OLS03011) (розділ «`id` у доменах методів самого `BaseModel`»)
- [ ] **P3** База-виклик із невідомим результатом (`TypedDict(...)`, `type.__new__(...)`) — без OLS01001 (розділ «Базовий клас — виклик зі стабу (OLS01001)»)

## Що не підтвердилось

- **Хибні «not found» на динамічних атрибутах.** Сервер узагалі не повідомляє про невідомий атрибут,
  тож `__getattr__`/`__getattribute__` класу, `setattr`, `type(...)`, `exec`, `__slots__` без
  присвоєння, атрибут з `__init_subclass__` (`Reg1.key`), `Base.register(int)` і `Ord(1).__ge__` від
  `total_ordering` мовчать (`dyn.py`, `slots_meta.py`). Ключові слова класу для `__init_subclass__`
  (`class Reg1(Registry, key="one")`) і `__class_getitem__` (`Box[int]`) теж без діагностик.
- **`@dataclass`.** Типи полів з анотацій працюють, разом з успадкуванням, вкладеним класом,
  `frozen/kw_only/slots`, `field(default_factory=...)`, `InitVar`, `__post_init__` і
  `dataclasses.replace` (`dc.py:14,21,33,57,58,67,78` дають очікувані OLS01007). Хибних немає.
- **pydantic v1 і attrs з контейнера.** Поля й власні методи типізовано (`libs.py:28,32,43,52`).
  `Status(nme="typo")` без діагностики — правильно, бо pydantic v1 ігнорує зайве. `A3.x` на класі
  attrs (у Python AttributeError) мовчить, і це прийнятно.
- **Моделі Odoo.** Поля через `_inherits` працюють у `related=`, `@api.depends`, доменах, `mapped`,
  атрибутах. Метод батька через `_inherits` (`odoo_models.py:45,109`) не розв'язується, і це правильно:
  делегуються лише поля ([ORM, Delegation](https://www.odoo.com/documentation/18.0/developer/reference/backend/orm.html#delegation)).
  `_inherit` з кількома батьками, міксини `AbstractModel` і магічні поля (`create_date`, `display_name`,
  `create_uid`, `write_date`) працюють (`odoo_models.py:37-56,91-102`). Однаково в 17/18/19/20.
- **`_inherit = 'base'` і `create_date` у домені → OLS03011** (`odoo_models.py:117`). Це не хибна
  діагностика: модель `base` — `AbstractModel` з `_log_access = _auto = False`
  (`odoo/models.py:821`), а моделі з `_log_access=False` поля не мають.
- **Дескриптори** (`__get__`) і присвоєння методу класу (`Gen.m2 = Gen.m`) працюють правильно
  (`dyn.py:67,79`).
- **`from .modga import *` з `__all__`, що містить ім'я з `__getattr__`** — без діагностики.
- **`IfExp` в `_inherit`** (`_inherit = [...] if c else [...]`) дає OLS03004 за обома гілками. В Odoo
  такого коду не знайдено, тому з фікстури прибрано.

## Додаток

Фікстури: `server/docs/research-1.9.0/fixtures/05-class-constructs/`. Там модулі `addons/rc05`
(залежить від `base`) і `addons/rc05_imp` (`base`, `web`), очікуваний вивід `expected-{17.0,18.0,19.0,20.0}.txt`,
а також скрипти `run.sh`, `count.py`, `ormcache.py`, `pycheck.py`. Проба типу: `Probe().m(1)` дає OLS01007,
лише коли тип відомий (`probe.py:8`).

Запуск (cwd скрипт ставить сам — `server/`, там typeshed):

```bash
B=<бінарник HEAD> OUT=<тимчасова тека> PY=/usr/bin/python3 \
  server/docs/research-1.9.0/fixtures/05-class-constructs/run.sh 18.0   # 17.0 18.0 19.0 20.0
python3 -I server/docs/research-1.9.0/fixtures/05-class-constructs/pycheck.py   # факти рантайму Python 3.12
```

Відмінності між версіями: в Odoo 20 додається `imp.py:5` (`odoo.tools.ormcache`); решта однакова.

Частота (AST; `count.py ROOT...`, `--files KEY` — список файлів):

```bash
for v in 17.0 18.0 19.0 20.0; do python3 -I count.py ~/odoo_linter/.odoo-src/$v/odoo ~/odoo_linter/.odoo-src/$v/addons; done
python3 -I count.py ~/odoo_bot_18/addons
for v in 17.0 18.0 19.0 20.0; do python3 -I ormcache.py ~/odoo_linter/.odoo-src/$v/odoo ~/odoo_linter/.odoo-src/$v/addons; done
grep -rlE '^def __getattr__' server/typeshed | wc -l                                       # 39
grep -rnE '(self|registry|cls\(\))\.\w+ = lambda' ~/odoo_linter/.odoo-src/18.0/{odoo,addons} --include='*.py' | wc -l
```

| Конструкція | 17.0 | 18.0 | 19.0 | 20.0 | боти |
|---|---|---|---|---|---|
| `@dataclass` | 1 | 30 | 33 | 37 | 5 |
| підклас `Enum`/`IntEnum`/`StrEnum`/`Flag` | 10 | 32 | 33 | 40 | 0 |
| клас `NamedTuple` / `namedtuple()` | 3 / 18 | 4 / 11 | 10 / 6 | 20 / 5 | 1 / 0 |
| клас `TypedDict` | 0 | 0 | 2 | 6 | 0 |
| `__getattr__` класу / модуля | 10 / 3 | 11 / 2 | 11 / 2 | 13 / 2 | 1 / 0 |
| `__slots__` | 33 | 42 | 52 | 64 | 3 |
| `__init_subclass__` | 5 | 5 | 9 | 10 | 0 |
| `metaclass=` | 6 | 6 | 2 | 3 | 0 |
| `type(name, bases, ns)` | 2 | 2 | 7 | 7 | 5 |
| `setattr(Клас, ...)` | 9 | 8 | 4 | 3 | 0 |
| клас у функції: не модель / модель | 47 / 8 | 52 / 8 | 50 / 7 | 73 / 9 | 5 / 0 |
| `from odoo.tools import ormcache` / `tools.ormcache` | 9 / 59 | 9 / 52 | 15 / 56 | 0 / 0 | 0 / 1 |
| `locals()[...]` у тілі класу | 0 | 0 | 0 | 0 | 0 |

Діагностики `--parse` усього Odoo (`scratchpad/whole-{18.0,19.0,20.0}-star.json`, остання подія на uri):

| Код | 18.0 | 19.0 | 20.0 |
|---|---|---|---|
| OLS01007 від функції в атрибуті екземпляра | 10 | 14 | 11 |
| OLS01003 (усі на правильному коді) | 9 | 9 | 10 |
| OLS01002 | 3 | 3 | 5 |
| OLS03024 | 63 | 56 | 82 |
