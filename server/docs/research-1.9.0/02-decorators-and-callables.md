# 02. Декоратори і callable-типи

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

Декоратори Odoo 17–20 (`api.*`, `http.route`, `tools.ormcache*`, `api.ormcache` у 20) і stdlib
(`contextmanager` на функціях і методах, `cache`/`lru_cache(...)`, `singledispatch`, `abstractmethod`,
`staticmethod`/`classmethod` поверх власних декораторів, `@x.setter`/`@x.deleter`) працюють: фікстура дає однаковий
результат на 17/18/19/20, тип результату зберігається, справжні помилки виклику видно. У `--parse` усього Odoo 18/19/20
жодна OLS01007/01008/01009 не йде від декоратора, у трекованій теці бота діагностик 0.
Хибні діагностики є в трьох формах, яких немає ні в Odoo, ні в боті, але які звичайні в інших Python-проєктах.
Це обгортка, що підставляє аргумент (`return f(cr, *args, **kwargs)` під `functools.wraps`, також у бібліотеці без стабів),
`functools.update_wrapper`/`wraps` на обгортці з власними параметрами і декоратор класу, що повертає не клас.
Найбільша втрата на частому коді — `with cm() as x` над `@contextmanager` без анотації: у Odoo 25–54 таких
функцій повертають значення, і за назвою це ~110–225 місць `with … as x`. Ще одна — дрібна помилка (S): результат
`Callable[..., X]` або `__call__ -> X` губиться, коли `X` імпортовано по імені.
Рекомендовано: P1 — перевіряти, як обгортка передає аргументи (S, далі M); P2 — розгортати імпорт у результатах
callable/`__call__` (S) і виводити тип генератора з `yield` (M); решта — P3.

## Межі

### Обгортка, що підставляє чи прибирає аргументи (`functools.wraps`, `(*args, **kwargs)`)

- **Що не так** — `def with_cr(f): @functools.wraps(f) def inner(*args, **kwargs): return f(1, *args, **kwargs)`;
  `@with_cr def h(cr, a, b)`; виклик `h(1, 2)` правильний (cr підставляє обгортка), але сервер перевіряє його проти `h`.
- **Відтворення** — `fixtures/02-decorators/addons/dec_probe/p01_paramspec.py:40` — `OLS01007 h takes 3 positional
  arguments but 2 was given` (17/18/19/20). Те саме з декоратором бібліотеки без стабів: `p15_library.py:7`
  (`lib_query(1, 2)`, `deco_lib.inject_session` з `fixtures/02-decorators/lib`) і з ним же у модулі (`p15_library.py:24`).
  У Python усі три рядки виконуються (`runtime_check.py`).
- **Як у Python/Odoo** — `functools.wraps` лише копіює `__name__`/`__doc__`/`__wrapped__`; викликається `inner(*args,
  **kwargs)`. Правильний код — сервер має мовчати. pyright бере підпис самої обгортки (`(*args, **kwargs)` — будь-які
  аргументи); сервер свідомо бере підпис `f` (більше перевірок), але для обгортки, що змінює аргументи, це хибно.
- **Частота** — Odoo 17–20: 0. `scan/wrapscan.py` знаходить обгортки з `wraps`/`(*args, **kwargs)`, які
  викликають `f` з іншими першими позиційними: це `after_commit` (calendar, 6–10 використань) і
  `none_values_filtered`/`allow_empty_iterable` (0 використань), усі з тією ж кількістю аргументів. Бот: 0.
  Бібліотеки контейнера не міряно.
- **Де в коді** — `server/src/core/decorators.rs::classify` (функція з `is_wrapper` або `is_pass_through` → `None`, тобто
  «підпис `f`») і `apply_decorators::keeps_argument`; тіло обгортки не дивляться.
- **Рішення** — під час ARCH_EVAL обгортки знайти в її тілі виклик обгорнутого параметра (аргумент `wraps(...)` чи
  параметр декоратора) і порівняти позиційні аргументи до першого `*args` з власними параметрами обгортки.
  Чисте передавання → підпис `f`, як зараз. Інакше — крок S: `Loose` (не перевіряти); крок M: підпис `f` без
  підставлених параметрів (семантика `Concatenate`), записаний у `FunctionSymbol`. Ризик — лише менше діагностик.
- **Критерій готовності** — у `tests/data/python/diagnostics/ols01007_decorators.py` додати `with_cr`/`inject_session`:
  `h(1, 2)` мовчить, `h(1)` (S: мовчить; M: OLS01007). `--parse` Odoo 18/19/20 без змін, бот — 0.

### `functools.update_wrapper`, `wraps(f)(w)` і `@wraps(f)` на обгортці з власними параметрами

- **Що не так** — `def wrapper(b): ...; return functools.update_wrapper(wrapper, f)` (так само `return
  functools.wraps(f)(wrapper)` або `@functools.wraps(f) def wrapper(b)`): декорована `one(a, b)` викликається як `one(2)`.
- **Відтворення** — `p02_update_wrapper.py:18` (`update_wrapper`), `:68` (`wraps(f)(wrapper)`), `:84` (`@wraps(f) def
  wrapper(b)`): `OLS01007 one/four/five takes 2 positional arguments but 1 was given`. Правильно працюють
  `update_wrapper` як оператор з `return wrapper` (`:52–53`) і pass-through (`:34–36`).
- **Як у Python/Odoo** — `update_wrapper(wrapper, wrapped)` повертає сам `wrapper`; у typeshed результат —
  `_Wrapped[_PWrapped, _RWrapped, _PWrapper, _RWrapper]` з `__call__(*args: _PWrapper.args, ...) -> _RWrapper`, тобто
  підпис обгортки. Правильний код — мовчати.
- **Частота** — `update_wrapper`: 7/7/7/8 рядків в Odoo 17/18/19/20, жоден не повертається з декоратора
  (`tools/facade.py`, `http.py` endpoint, `website/models/ir_http.py`, у 20 — `mail/tools/store_handler.py` на `self`).
  `wraps(f)(w)`: 0/0/1/2, лише в `patch.object` тестів livechat. `@wraps` на обгортці з іншими параметрами: 0. Бот: 0.
- **Де в коді** — `decorators.rs::has_pass_through_call`: `*args: _PWrapper.args` вважається передаванням до `f`, тож
  `_Wrapped` стає `Typed` (перевірка проти `f`). `apply_decorators`: `@wraps` ставить `is_wrapper`, і `classify`
  повертає `None` для будь-якої обгортки з цим прапорцем, навіть з власними параметрами.
- **Рішення** — (1) `has_pass_through_call`: `*args`, анотований як `P.args` ParamSpec-а, не є передаванням до `f` →
  `Loose`, а краще прив'язати `_PWrapper` до першого аргументу. (2) `call_one`: виклик `functools.update_wrapper(w, f)`
  і `functools.wraps(f)(w)` дає `w` з прапорцем `is_wrapper`. (3) `classify`: `is_wrapper` означає «підпис `f`» лише
  для обгортки pass-through. Обгортка з власними параметрами йде у `Wrapper(g)` — перевірка проти `g`, як без `wraps`.
  Обсяг S–M, ризик низький (діагностики лише зникають або переходять на підпис обгортки).
- **Критерій готовності** — рядки `p02:18/68/84` мовчать, `p02:53` і далі дає OLS01007. Тести — у
  `ols01007_decorators.py`. `--parse` Odoo 18/19/20: `website/models/ir_http.py` і `tools/facade.py` без нових діагностик.

### Декоратор класу, що повертає не клас

- **Що не так** — `@to_instance class Singleton` (декоратор повертає `cls()`): `Singleton.get()` — виклик методу
  екземпляра.
- **Відтворення** — `p05_class_decorator.py:17` — `OLS01007 get takes 1 positional arguments but 0 was given`.
  `@to_factory class Made` + `Made(1)` (`:33`) мовчить лише тому, що аргументи конструктора тут не перевіряються.
- **Як у Python/Odoo** — `@d class C` — це `C = d(C)`. Правильний код — мовчати.
- **Частота** — 0. Декоратори класів Odoo (1270/1618/1876/2658: `tagged`, `freeze_time`, `patch.object`,
  `dataclass`, `total_ordering`) і бота (48: `tagged`, `dataclass`, `rabbit_controller`, `register_worker`)
  повертають сам клас. Бот `worker_spawner/spawner/registry.py::register_worker` анотований `(cls: type[BaseWorker]) ->
  type[BaseWorker]`: якщо застосувати анотацію буквально, клас звузиться до базового.
- **Де в коді** — декоратори класу не обчислюються (`decorators.md`, «Class decorators are not applied»); для `ClassDef`
  немає аналога `apply_decorators`.
- **Рішення** — застосовувати декоратор класу, лише коли його результат інформативний і не є класом чи `type[...]`
  (екземпляр, функція). Тоді ім'я отримує цей результат. Якщо результат — `type[X]`, а аргумент — підклас `X`, або
  результат нічого не каже, лишати сам клас (без звуження, як у `register_worker`). Обсяг M. Пріоритет за правилом
  P1 (хибна діагностика), але реальна частота 0 — можна ставити після інших P1.
- **Критерій готовності** — `p05:17–18` мовчать (`:18` дає лише OLS01007 на `move_to_end`). Тест на `type[Base]`
  (лишається підклас). `--parse` Odoo і бота без змін.

### Результат callable-типу або `__call__`, що називає імпортований клас

- **Що не так** — `def c() -> Callable[[int], Decimal]` з `from decimal import Decimal`: `c()(1)` — тип невідомий.
  Те саме з `class C: def __call__(self, x) -> Decimal` (`C()(1)`) і з декоратором, що дає `Callable[..., Decimal]`.
  З `decimal.Decimal` (атрибут модуля) або з класом цього ж файлу тип є.
- **Відтворення** — `p16_callable_result.py:16`, `:29`, `:40` — мовчать; `:17`, `:18`, `:30` — OLS01007 (тип відомий).
  У фікстурі декораторів так губиться й `OrderedDict` (`p06_loose.py:31`, `:52`).
- **Як у Python/Odoo** — втрата типу, хибних діагностик немає.
- **Частота** — `Callable[` в анотаціях: 7/15/60/95 рядків в Odoo 17/18/19/20. Результати з імпортованим по імені класом
  у 20: `Domain` ×5, `SQL` ×4, `Distribution` ×2, `datetime`, `Response`, `Element` (`orm/domains.py`,
  `tools/sql.py`...). Плюс кожен `__call__` чи декоратор-фабрика з такою анотацією.
- **Де в коді** — `server/src/core/evaluation.rs`, виклик значення callable-типу (`decorators::call_callable`, ~р. 1104)
  і об'єкта (`decorators::call_instance`, ~р. 1116, і ~р. 1362 для декорованого імені). Результат фільтрують
  `decorators::is_informative` без `SymbolTable::follow_ref`. Анотація `Decimal` у файлі — змінна імпорту
  (`SymbolKey::Variable`), а для неї `is_informative` дає `false`. `decorators::call_value` робить `follow_ref` перед
  `is_informative`, тому для декораторів, що повертають функцію, такої проблеми немає.
- **Рішення** — у трьох місцях `evaluation.rs` перед `is_informative` розгортати результат через `follow_ref`, як у
  `call_value`. Обсяг S. Ризик: з'являться типи там, де їх не було, тож потрібна регресія Odoo 18/19/20 (нові
  діагностики на `Domain`/`SQL`, перевірені фактами Odoo).
- **Критерій готовності** — `p16:16/29/40` і `p06:31/52` дають OLS01007 на пробі. Тест на hover `Decimal` для
  `c()(1)` у `tests/python/test_decorators.rs`. Регресія `--parse` 18/19/20 — лише підтверджені нові діагностики.

### `@contextmanager` над генератором без анотації; тип генератора

- **Що не так** — `@contextmanager def cm(): yield Res()` → у `with cm() as r` тип `r` невідомий. Ширше: тип функції з
  `yield` не виводиться (`for x in gen()` — невідомо), а `return <значення>` у генераторі береться як результат виклику.
- **Відтворення** — `p09_contextmanager.py:28` і `p17_generator.py:26` мовчать (з анотацією `-> Iterator[...]` /
  `Generator[...]` тип є: `p09:24/26/49/51/53`). `p17:24` (`for item in gen(0)`) мовчить. `p17:22`: `gen(1).one()` дає
  `OLS01007 one takes 2 positional arguments but 1 was given`, тобто сервер вважає `gen(1)` екземпляром `Res`, хоча
  це генератор (у Python — AttributeError).
- **Як у Python/Odoo** — виклик функції з `yield` завжди дає генератор, `return x` лише задає `StopIteration.value`.
  pyright виводить `Generator[Y, Any, R]` з `yield`/`return`. Для `contextmanager` значення `with … as x` — це перший
  `yield`.
- **Частота** (`scan/cmscan.py`, `scan/genret.py`). `@contextmanager`, що віддають значення: 25/30/34/54 (Odoo 17/18/19/20),
  з анотацією — 0/0/0/1. `with f(...) as x` за іменем таких функцій — 109/144/151/225. Бот: 4 з анотацією,
  1 без. Генератори: 263/283/342/407, з анотацією 3/7/26/35, з `return <значення>` 72/61/62/84.
  `asynccontextmanager`: 0.
- **Де в коді** — `server/src/core/python_arch_eval.rs`: `Expr::Yield` лише обходиться (`visit_expr`), а оцінки
  функції (`FunctionSymbol.evaluations`) збираються з `return`. Далі `contextmanager` (`Callable[_P, Iterator[_T_co]]`)
  не має з чого прив'язати `_T_co`.
- **Рішення** — для функції з `yield`/`yield from` у власному тілі (не у вкладених функціях) оцінка — `Generator[Y,
  Any, R]` з typeshed. `Y` — об'єднання оцінок значень `yield` (`yield from x` → елементи `x`; голий `yield` → `None`),
  `R` — оцінки `return`. Тоді `contextmanager` зв'яже `_T_co`, `for` над генератором піде через `__iter__`/`__next__`,
  а `gen().one()` перестане бути `Res.one`. Обсяг M. Ризик: нові типи в ~1000 місць Odoo; потрібна регресія.
- **Критерій готовності** — `p09:28`, `p17:24`, `p17:26` дають OLS01007 на пробі, `p17:22` мовчить. Тести hover у
  `test_decorators.rs` (`with cm() as r` → `Res`). Регресія `--parse` 18/19/20 з перевіркою фактами Odoo.

### `ParamSpec`: `P.args`/`P.kwargs`, `Concatenate`

- **Що не так** — `def with_cr(f: Callable[Concatenate[int, P], R]) -> Callable[P, R]`: `g(1)` (бракує аргументу)
  не видно.
- **Відтворення** — `p01_paramspec.py:22` мовчить (правильно), `:23` — тип результату є, `:24` — помилку не видно.
  `Callable[P, R]` без `Concatenate`: `:57` — OLS01007 (працює). `Concatenate`, що додає аргумент (`:73–74`) — мовчить,
  тип є.
- **Як у Python/Odoo** — PEP 612. Лише втрата перевірки.
- **Частота** — `ParamSpec`: 0/0/1/0 (Odoo 19 `odoo/tools/func.py`), `Concatenate` в коді (не в коментарях) і `P.args`:
  0. Бот: 0.
- **Де в коді** — `server/src/core/generics.rs`: `Concatenate` — `Opaque`, а `CallableParams::Any` → `Loose`.
- **Рішення** — `Concatenate[X, P]` при зв'язуванні з функцією → `P` = її параметри без перших. Результат
  `Callable[P, R]` → `CallableParams::Of(f)` з відкинутими параметрами. Обсяг M. P3.
- **Критерій готовності** — `p01:24` дає OLS01007, `p01:22` мовчить.

### Дескриптори з `__get__` як декоратори

- **Що не так** — `class value_desc: def __get__(self, obj, cls) -> OrderedDict`; `@value_desc def v(self)` →
  `self.v` — не те, що дає `__get__`.
- **Відтворення** — `p03_descriptor.py:36` (тип `self.v` невідомий), `:38` (`self.v()` не перевіряється). Форма Odoo 20
  `store_handler` (`update_wrapper(self, func)` + `__get__` → `func.__get__`): `:68–70` мовчать, тип результату
  (від `f`) є.
- **Як у Python/Odoo** — дескриптор (Descriptor HowTo). Лише втрата типу.
- **Частота** — Odoo 20 `@store_handler`: 36 (35 методів); прямих викликів 2
  (`mail/controllers/discuss/channel.py:129,139`) і 2 через `super()`. Решта класів із `__get__` в Odoo — поля і
  прапорці (`lazy_property`, `classproperty`), які сервер уже розуміє. Бот: 0.
- **Де в коді** — `decorators.rs::classify`: екземпляр без pass-through `__call__` → `Loose`. Доступ до атрибута не
  викликає `__get__` значення.
- **Рішення** — для `Loose`-екземпляра класу з `__get__` атрибут через екземпляр — результат `__get__` (з анотації чи
  тіла), а якщо він нічого не каже — `f`. Обсяг M. P3.
- **Критерій готовності** — `p03:36` дає OLS01007.

### `property(...)` як виклик (`w = property(fget, fset)`)

- **Що не так** — `w = property(_get_w, _set_w)`; `x = property(_get_x)` + `@x.setter`.
- **Відтворення** — `p13_property.py:47`, `:50` — тип атрибута невідомий. Форма декоратора працює (`:44–46`, `:55`),
  сетер і делетер не дають діагностик.
- **Як у Python/Odoo** — `property(fget, fset, fdel, doc)` — те саме, що `@property`. Лише втрата типу.
- **Частота** — `= property(`: 48/49/48/45 в Odoo 17/18/19/20 (`fields.py` `_related_* = property(attrgetter(...))`;
  у 17/18 `BaseModel._cr/_uid/_context = property(lambda self: self.env.X)` — `self._cr|_context|_uid` трапляється
  1118/1013 разів). Чи дасть це тип на `self._cr`, залежить від типу `env.cr`, а його сервер зараз теж не дає (перевірка
  `env.cr.mogrify()` мовчить) — **не відтворено** як окрему вигоду. Бот: 0.
- **Де в коді** — `server/src/core/python_arch_builder.rs::visit_func_def` ставить `is_property` лише для декоратора.
  Присвоєння `property(...)` дає екземпляр `builtins.property`.
- **Рішення** — у тілі класу `name = property(fget, ...)` (функція, лямбда, ім'я методу) вважати властивістю з
  результатом `fget`. Обсяг S–M. P3.
- **Критерій готовності** — `p13:47/50` дають OLS01007.

### `functools.partial` / `partialmethod`

- **Що не так** — `p = partial(make, 1); p(2, 3)` — тип результату невідомий. Так само `set_done = partialmethod(_set,
  'done')`.
- **Відтворення** — `p07_partial.py:12`, `:27` мовчать. Хибних діагностик немає (`:11`, `:13–15`, `:26`, `:28`, `:31`).
  `@partial(tagged, tag='x')` як декоратор працює (`:46`).
- **Як у Python/Odoo** — `partial.__call__` віддає результат `func`. Лише втрата типу.
- **Частота** — `partial(`: 42/52/69/80 рядків в Odoo 17/18/19/20, бот 3. `partialmethod`: 0.
- **Де в коді** — `partial(Generic[_T])` у typeshed отримує `_T` з `__new__(cls, func: Callable[..., _T], ...)`.
  Прив'язування через `__new__` не робиться, тож `call_instance` без аргументів типу нічого не дає.
- **Рішення** — зв'язувати типові змінні класу з аргументів `__new__`/`__init__` при створенні екземпляра (`generics.rs`;
  перетинається з дослідженням generics). `partialmethod` — через `__get__` (див. дескриптори). Обсяг M. P3.
- **Критерій готовності** — `p07:12` дає OLS01007.

### Аргументи `Loose`-імені й декорованих методів не перевіряються

- **Що не так** — декоратор дає `Callable[[int], X]` або об'єкт з `__call__(self, x)`, тож справжній підпис — `(x)`;
  `two(1, 2)` не видно. Так само `self.m()` для `@lru_cache(maxsize=None)` на методі й `self.show()` для
  `singledispatchmethod`.
- **Відтворення** — `p06_loose.py:30`, `:51`; `p10_lru_cache.py:42`; `p08_singledispatch.py:45` — мовчать. Описано в
  `decorators.md` («Checking the arguments of a callable type»).
- **Як у Python/Odoo** — помилки, яких не видно, тобто лише втрата перевірки.
- **Частота** — не міряно статично (залежить від результату обчислення декоратора). В Odoo/боті хибних діагностик немає.
- **Рішення** — для `CallableParams::Positional` перевіряти лише кількість позиційних аргументів, а для екземпляра —
  проти `__call__` без `self`. Обсяг S–M. P3.
- **Критерій готовності** — `p06:30/51` дають OLS01007, `p06:15` (`Callable[..., int]`) мовчить.

### Дрібні межі

- **Повернений параметр через локальний псевдонім, коли параметр анотований** (`g = func; return g`) — `p04_alias.py:27`
  не перевіряється, тип є (`:28`). Без анотації працює (`:29`). Частота (`scan/aliasscan.py`): з анотацією 0/0/1/1,
  без — 13/16/16/19, бот 0. P3, обсяг S (`decorators.rs::call_function`: ланцюг `follow_ref` уже є, анотація ховає оцінку).
- **`@functools.lru_cache` без дужок на методі** — `p10_lru_cache.py:35` — тип губиться. На функції (`:59–60`) і з
  дужками на методі (`:31`) працює. Odoo: єдиний голий `@lru_cache` (`odoo/tools/misc.py::babel_locale_parse`) — на
  функції; бот 0. P3.
- **`asynccontextmanager` + `async with`** — `p09_contextmanager.py:66` — тип невідомий; виклик перевіряється (`:67`).
  Odoo/бот 0. P3.
- **`abc.abstractproperty`** — `p14_abstract.py:37` — тип невідомий. Застаріле, Odoo/бот 0. P3 (або не робити).
- **`dataclass`: `__init__` не синтезується** — `p05_class_decorator.py:43` (`Point(1, 2, 3)`) мовчить. Декоратор
  `dataclass` трапляється 1/30/30/31 (+ `dataclasses.dataclass` 0/0/3/6) разів в Odoo, у боті 5. Лише втрата
  перевірки; ймовірно, тема дослідження класів. P3.

## Пункти для ROADMAP

- [ ] **P1** Перевіряти, як обгортка (`functools.wraps`, `(*args, **kwargs)`) передає аргументи в обгорнуту функцію: якщо підставляє чи прибирає їх — не перевіряти за підписом `f` (S), далі — підпис без підставлених (M) — хибна OLS01007 на `h(1, 2)` для `return f(cr, *args, **kwargs)`, і в декораторах бібліотек (розділ «Обгортка, що підставляє чи прибирає аргументи»)
- [ ] **P1** `functools.update_wrapper(w, f)` і `wraps(f)(w)` дають `w`; `@wraps(f)` на обгортці з власними параметрами перевіряти проти обгортки; `*args: P.args` не вважати передаванням до `f` — хибна OLS01007 (розділ «`functools.update_wrapper`, `wraps(f)(w)`…»)
- [ ] **P1** Застосовувати декоратор класу, коли він повертає не клас (екземпляр, функцію), без звуження `type[Base]` — хибна OLS01007 на `Singleton.get()`; в Odoo/боті 0 випадків (розділ «Декоратор класу, що повертає не клас»)
- [ ] **P2** Розгортати імпорт (`follow_ref`) у результатах виклику значення callable-типу і об'єкта з `__call__` перед `is_informative` (`evaluation.rs`) — `Callable[..., Domain]`/`__call__ -> Decimal` з імпортованим класом дають невідомий тип; S (розділ «Результат callable-типу або `__call__`…»)
- [ ] **P2** Виводити тип функції з `yield` як `Generator[Y, Any, R]` — `with cm() as x` над `@contextmanager` без анотації (~110–225 місць Odoo), `for x in gen()`, і `return <значення>` у генераторі зараз береться як результат виклику (розділ «`@contextmanager` над генератором без анотації»)
- [ ] **P3** `Concatenate[X, P]` + `P.args`/`P.kwargs`: зв'язувати `P` з параметрами функції без перших і перевіряти виклики (розділ «`ParamSpec`…»)
- [ ] **P3** Атрибут через екземпляр дескриптора-декоратора — результат його `__get__` (Odoo 20 `store_handler`) (розділ «Дескриптори з `__get__`…»)
- [ ] **P3** `name = property(fget, ...)` у тілі класу як `@property` (розділ «`property(...)` як виклик»)
- [ ] **P3** Тип `partial(f, ...)(...)` і `partialmethod` (прив'язування типових змінних з `__new__`) (розділ «`functools.partial` / `partialmethod`»)
- [ ] **P3** Перевіряти кількість аргументів для `Loose`-імені (`Callable[[A], R]`, `__call__`) і методів з `lru_cache`/`singledispatchmethod` (розділ «Аргументи `Loose`-імені…»)
- [ ] **P3** Дрібне: псевдонім анотованого параметра, голий `@lru_cache` на методі, `asynccontextmanager`, `dataclass.__init__` (розділ «Дрібні межі»)
- [ ] **P3** Оновити `server/docs/decorators.md` «Not supported»: декоратори бібліотек без стабів застосовуються (див. «Що не підтвердилось»); додати обгортку з `update_wrapper` і `@wraps` на власних параметрах

## Що не підтвердилось

- **«Декоратори в бібліотеках без стабів не обчислюються»** (`decorators.md`) — для звичайної бібліотеки на `sys.path`
  без `.pyi`/`py.typed` вони застосовуються. `p15_library.py:9–11`: `lib_count([1])` перевіряється проти `count(items)`
  з тіла бібліотечного декоратора, `lib_count([1]).bit_length(1)` — OLS01007 (тип `int` з `len`), `lib_ident` зберігає
  тип. Межа там та сама, що й для власного коду (обгортка з підставлянням, `p15:7`).
- **Декоратори Odoo** — `api.model/depends(рядки і лямбда)/depends_context/onchange/constrains/ondelete/autovacuum/private/
  model_create_multi/returns(17/18)/readonly(18+)`, `http.route`, `tools.ormcache`, `ormcache_context`,
  `@api.model @tools.ormcache()`, `api.ormcache` (20): тип зберігається, справжні помилки видно, хибних діагностик
  немає (`p12_odoo.py`, `p12b_odoo_versions.py`, `p12c_odoo_20.py`; вивід фікстури на 17/18/19/20 однаковий). У 20
  `tools.ormcache` — модульний `__getattr__` (застаріле): декоратор невідомий, функція лишається як є, без втрат.
- **`contextmanager` на методі, `classmethod`, `staticmethod`** — `p09:48–56` правильні: тип є, `self.ctx()` дає
  OLS01007.
- **`cache`/`lru_cache(...)` на методах, `classmethod`/`staticmethod` поверх них** — `p10:30–41` правильні (крім голого
  `@lru_cache` на методі, див. вище).
- **`staticmethod`/`classmethod` поверх власного декоратора і навпаки** — `p11` без хибних діагностик (`A.c2(1)` з
  обгорткою `(a, b)` під `classmethod` мовчить).
- **`singledispatch`/`.register`/`singledispatchmethod`** — `p08`: хибних діагностик немає, тип є.
- **`@x.setter`/`@x.deleter`**, `abstractmethod` у всіх комбінаціях — `p13:44–46/55`, `p14:32–36` правильні.
- **У `--parse` усього Odoo 18/19/20 немає хибних діагностик від декораторів.** OLS01007/01008/01009 (`_unaccent`,
  `load_account_translations`, `try_loading`, `check_valid_signature_algorithm`, `db_url_open`, `callable` у
  `test_mimetypes`, `ir.config_parameter.init`, `pdf/__init__`...) не пов'язані з декораторами. У боті 0 діагностик у
  трекованій теці (`botfull-recheck-final.txt` регресії 1.8.0 у scratchpad сесії).
- **Odoo 20 `store_handler`** (дескриптор + `update_wrapper(self, func)`) — виклики `self.store_x(store)` і
  `super().store_x(...)` мовчать (`p03:68–70`).

## Додаток

Фікстура: `fixtures/02-decorators/addons/dec_probe/p01…p17*.py` (позначки `# L<n>` = номер рядка), бібліотека без стабів
`fixtures/02-decorators/lib/deco_lib`, очікуваний вивід на 18.0 — `fixtures/02-decorators/expected-18.0.txt`
(17.0/19.0/20.0 — ідентичний). Запуск (з HEAD 94248334, ~4 с):

```bash
B=<scratchpad>/rmap/star W=<scratch-folder> P=/usr/bin/python3 \
  server/docs/research-1.9.0/fixtures/02-decorators/run.sh 18.0     # або 17.0 / 19.0 / 20.0
```

`run.sh` копіює модуль у `$W/addons`, кладе `lib/` у `PYTHONPATH` інтерпретатора (обгортка `$W/pyext/python`) і
запускає `$B -p -c $O -a $O/addons -a $W/addons -t $W/addons --python $W/pyext/python` з cwd `server/`; `show.py`
друкує кожен позначений рядок з діагностиками.

Поведінка в Python (рядки модуля): `python3 -I fixtures/02-decorators/runtime_check.py <файл.py> [fixtures/02-decorators/lib]`.
Методи класів (p03, p09, p11, p13, p14) перевірено окремо в інтерпретаторі (`A.c3(1)` з `@logged @classmethod` —
`TypeError: 'classmethod' object is not callable`, решта — як у коментарях).

Підрахунок (усе лише читає `~/odoo_linter/.odoo-src/{17.0,18.0,19.0,20.0}` і `~/odoo_bot_18/addons`):

```bash
S=server/docs/research-1.9.0/fixtures/02-decorators/scan
python3 -I $S/decos.py <root> out.json      # усі декоратори функцій/класів за іменем (таблиця нижче)
python3 -I $S/wrapscan.py <root>            # обгортки wraps/(*args) з іншими першими аргументами виклику f
python3 -I $S/cmscan.py <root>              # contextmanager з анотацією/без, що віддають значення; with … as x
python3 -I $S/genret.py <root>              # генератори: усього, з анотацією, з return <значення>
python3 -I $S/aliasscan.py <root>           # g = param; return g — анотований параметр чи ні
grep -rE --include='*.py' 'update_wrapper|partialmethod|singledispatch|asynccontextmanager|ParamSpec|Concatenate|def __get__' <root>
grep -rhE --include='*.py' '= *property\(' <root> | wc -l
grep -rhoE --include='*.py' 'Callable\[[^]]*\], *[A-Za-z_.]+\]' 20.0 | sed -E 's/.*\], *//' | sort | uniq -c
```

| декоратор | 17.0 | 18.0 | 19.0 | 20.0 | бот |
|---|---|---|---|---|---|
| api.model | 2177 | 2634 | 2890 | 3183 | 26 |
| api.depends | 2707 | 3046 | 3379 | 3778 | 12 |
| api.depends_context | 164 | 193 | 246 | 334 | 1 |
| api.onchange | 456 | 483 | 488 | 526 | 1 |
| api.constrains | 431 | 498 | 528 | 576 | 4 |
| api.ondelete | 129 | 152 | 166 | 191 | 1 |
| api.autovacuum | 24 | 34 | 38 | 42 | 3 |
| api.model_create_multi | 330 | 360 | 386 | 397 | 4 |
| api.private | 22 | 23 | 34 | 41 | 1 |
| api.readonly | 0 | 25 | 69 | 67 | 0 |
| api.returns | 71 | 33 | 0 | 0 | 0 |
| http.route / route | 912 | 973 | 995 | 969 | 1 |
| ormcache (tools./api./без префікса) | 65 | 58 | 70 | 64 | 1 |
| ormcache_context | 8 | 8 | 0 | 0 | 0 |
| contextmanager | 94 | 117 | 141 | 167 | 12 |
| property | 178 | 180 | 194 | 244 | 11 |
| *.setter / *.deleter | 10 | 11 | 19 | 20 | 0 |
| staticmethod | 88 | 111 | 146 | 196 | 0 |
| classmethod | 1268 | 1642 | 1825 | 2105 | 17 |
| abstractmethod | 4 | 16 | 20 | 25 | 0 |
| functools.cache / lru_cache | 17 | 11 | 15 | 27 | 1 |
| cached_property / lazy_property | 19 | 25 | 43 | 50 | 0 |
| functools.wraps | 18 | 21 | 30 | 29 | 0 |
| декоратори класів (усі) | 1270 | 1618 | 1876 | 2658 | 48 |
| усі декоратори функцій | 12157 | 14146 | 15745 | 17620 | 110 |

Файлів `.py`: 7203 / 8233 / 8812 / 9627 / 149.
