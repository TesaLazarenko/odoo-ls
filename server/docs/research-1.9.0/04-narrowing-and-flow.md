# 04. Звуження типів і потік керування

Стан: дослідження від 2026-11-30, HEAD 94248334.

## Підсумок

Сервер звужує простий локальний name через `isinstance` (кортеж, `X | Y`, `not` + `return`/`raise`,
`assert`, `and`/`or`, `while`, тернарний оператор). Інші форми звуження він не розпізнає: `type(x) is C`, `match`,
`TypeGuard`/`TypeIs`, атрибути, `'f' in X._fields`, `X._name == 'm'`, від'ємне звуження в `else`. Гілку,
що виходить через `continue`/`break`/`sys.exit()`/`NoReturn` або вкладений `if`/`try`/`with`/`match`, він вважає
такою, що не виходить. Хибні діагностики-**помилки** (P1) дають три механізми:
(1) звуження до базового класу затирає точніший тип: `isinstance(recs, models.BaseModel)` → `OLS03011`
«name is not a member of BaseModel», а `isinstance(sub, Base)` → `OLS01007`;
(2) Odoo-охоронці `'f' in self._fields` і `self._name == 'm'` не звужують. У реальному коді це дає
`OLS03011` у `base_setup/models/res_users.py:22` (Odoo 18, 19, 20);
(3) значення з гілки, що закінчується `continue` чи `sys.exit()`, просочується далі, і на об'єднанні моделей
з'являється `OLS03011`. Решта меж — втрата типу без хибних діагностик (P2/P3), а на звичайних класах це
попередження `OLS01009`. Серед них дві дешеві: walrus у лівій частині порівняння, `(m := f()) is not None`,
не оголошується (47–110 місць на версію), а ім'я `except E as e` не має типу (531–811 місць). У цілому Odoo
зараз видно лише одну хибну діагностику цієї теми (base_setup). Решта P1 відтворюються фікстурою, але в
корпусі майже не трапляються. Обсяг: P1 — S+M+M (~1–1,5 тижня), P2 — S+S+M+L, P3 — по S.

## Межі

### Звуження до базового класу затирає точніший тип (BaseModel, підкласи)

- **Що не так.** `resolve_narrowing_for_check` замінює тип імені типом із `isinstance`, навіть коли відомий
  тип уже є його підкласом:
  ```python
  recs = self.env['res.partner']
  if isinstance(recs, models.BaseModel):
      recs.filtered_domain([('is_company', '=', True)])   # OLS03011 is_company is not a member of BaseModel
  def c38(s: Sub):                       # Sub.m(self, a) перевизначає Base.m(self)
      if isinstance(s, Base): s.m(1)     # OLS01007 m takes 1 positional arguments but 2 was given
  ```
  Значення невідомого типу (параметр), звужене до `models.BaseModel`/`models.Model`, стає абстрактною
  моделлю без полів. Через це будь-яке поле в домені чи значеннях стає помилкою.
- **Відтворення.** `fixtures/04-narrowing/addons/nf/flow.py:379` → OLS01007.
  `odoo_flow.py:37, 44, 73` (відомий recordset) → OLS03011 «… of BaseModel/Model»;
  `odoo_flow.py:30, 67, 78` (невідоме значення) → OLS03011, `:66` → OLS03014. `odoo_flow.py:83` (`read`) — тихо.
- **Як у Python/Odoo.** `isinstance` не змінює об'єкт: `isinstance(Sub(), Base)` → об'єкт лишається `Sub`
  (перевірено `python3 -I`). Специфікація звуження ([typing spec: narrowing](https://typing.python.org/en/latest/spec/narrowing.html),
  pyright «narrowing for isinstance») каже: якщо оголошений тип — підтип перевіреного, він зберігається.
  Обидва випадки правильні, і сервер має мовчати.
- **Частота.** `isinstance(…, BaseModel|Model|AbstractModel|TransientModel)`: 65/74/93/99 (Odoo 17/18/19/20),
  бот 0. Як охоронець (`if`/`assert`/ранній вихід): 26/32/48/49. Охоронець, за яким іде виклик
  `search`/`write`/`create`/`filtered_domain`… на тому самому імені: 0 у всіх версіях. Тобто це латентна
  хибна помилка: у корпусі її поки немає, але її дасть перший такий модуль.
  `isinstance` загалом: 1087/1337/1583/1861, бот 35.
- **Де в коді.** `server/src/core/python_arch_eval.rs::resolve_narrowing_for_check`: бере лише
  `check.type_exprs` і ігнорує `narrowed_from`, хіба що тип не розв'язався. Друга половина в
  `server/src/core/evaluation.rs::validate_call_arguments` (≈2175, `on_object.as_model_symbol_key()`):
  абстрактний `BaseModel`/`Model` вважається моделлю, і `validate_tuple_search_domain` перевіряє поля проти неї.
  Той самий механізм без звуження дає 4 хибні `OLS03011 id is not a member of BaseModel` у
  `odoo/models.py:1615, 4155, 6619, 6762` (whole-18.0).
- **Рішення.** (а) Правило pyright у `resolve_narrowing_for_check`. Для кожного затіненого значення
  (`narrowed_from`), чий клас є підкласом перевіреного, зберегти його. Для перевіреного класу, що є
  підкласом затіненого, взяти перевірений. Для непов'язаних — як зараз. Для невідомого — перевірений.
  Перевірку на підклас варто взяти наявну, через базові класи символу класу. Моделі Odoo успадковують
  `BaseModel` через `models.Model`, тож recordset відомої моделі збережеться.
  (б) У валідаторах доменів, значень і порядку вважати модель невідомою, коли символ — сам
  `BaseModel`/`Model`/`AbstractModel`/`TransientModel` без `_name`: перевіряти лише форму.
  Ризик: (а) нічого не додає, лише зберігає тип; (б) прибирає діагностики. Обсяг S–M.
- **Критерій готовності.** Нові випадки в `tests/python/test_isinstance_narrowing.rs` (за зразком `assert_narrows`):
  `isinstance(sub, Base)` → `Sub`; `isinstance(recs_partner, models.BaseModel)` → `res.partner`.
  Фікстура: `flow.py:379` і `odoo_flow.py:30–78` без діагностик (`:91` має лишитись).
  Регресія whole-18.0 має прибрати 4 `id is not a member of BaseModel` і нічого не додати.

### Odoo-охоронці `'f' in X._fields` і `X._name == 'm'` не звужують

- **Що не так.**
  ```python
  if 'email_normalized' not in self._fields:
      raise UserError(...)
  self.search([('email_normalized', 'in', emails)])   # OLS03011: поле з mail, якого немає в depends
  ```
  Так само в абстрактному mixin: `if self._name == 'res.partner': self.search([('is_company', '=', True)])`
  дає OLS03011 «is_company is not a member of NfMixin». Об'єднання моделей
  (`recs = env['res.users'] if f else env['res.partner']`), розгалужене за `recs._name`, теж дає
  OLS03011/OLS03014 у гілці, де модель відома.
- **Відтворення.** `odoo_flow.py:109` (форма base_setup), `:88`, `:90` (mixin), `:16`, `:50` (об'єднання
  моделей + `_name`) → OLS03011/OLS03014. Реальний випадок: `addons/base_setup/models/res_users.py:22` →
  OLS03011 у whole-18.0, 19.0, 20.0.
- **Як у Odoo.** `_fields` — поля моделі в реєстрі, тобто всіх встановлених модулів, а не лише залежностей.
  Перевірка `in _fields` — штатний спосіб написати код для необов'язкового модуля. `_name` — фактична модель
  recordset. Код правильний, і сервер має мовчати.
- **Частота.** `'f' in X._fields`: 77/138/140/133, бот 0. Як охоронець: 25/64/75/56. Охоронець, за яким іде
  домен або значення з тим самим полем на тому самому об'єкті: 1/2/2/2 (`base_setup/models/res_users.py`,
  `mail/models/update.py`; друге не дає діагностики, бо поле в залежностях).
  `X._name ==/in`: 117/162/177/197, бот 1. Як `if`-охоронець: 56/64/70/84. З доменом чи значеннями на тому
  самому імені: 0.
- **Де в коді.** `server/src/core/type_narrowing.rs::match_isinstance_check` розпізнає лише виклик
  `isinstance(<Name>, …)`. Валідатори (`evaluation.rs::validate_tuple_search_domain`,
  `python_validator/record_values.rs`, `python_validator/order.rs`) не знають про охоронця.
- **Рішення.** (а) `'f' in X._fields` (і `not in` + вихід): у секції звуження запам'ятати для виразу `X`
  (ім'я або `self`) множину «полів під охороною». Валідатори домену, значень і порядку не повідомляють
  OLS03011/OLS03014 для цих імен на цьому об'єкті. Тип не змінюється.
  (б) `X._name == 'm'` / `X._name in ('m1', 'm2')`: звузити ім'я до `env['m']`. Моделі мають бути в
  залежностях, інакше — без звуження. Для `self` звуження не варто: `self` — параметр, і перевизначення
  ламає go-to-definition. Достатньо придушувати діагностики полів, як у (а), для полів моделей зі списку.
  Ризик хибних діагностик нульовий: лише прибирає. Обсяг M.
- **Критерій готовності.** Тест у `tests/python/` (поруч з доменними тестами) на обидві форми. Фікстура
  `odoo_flow.py:16, 50, 88, 90, 109` без діагностик, `:91` лишається. Регресія whole-18/19/20 прибирає рівно
  `base_setup/models/res_users.py:22`.

### Гілки, що завершуються не `return`/`raise`: `continue`, `break`, `sys.exit()`, `NoReturn`, вкладені

- **Що не так.** `body_always_exits` дивиться лише на останній оператор гілки і лише на `Return`/`Raise`.
  Тому значення з гілки, яка насправді не доходить до коду після `if`, потрапляє в об'єднання, а охоронець
  `if not isinstance(x, A): continue` не звужує:
  ```python
  for item in items:
      recs = self.env['res.users']
      if item:
          recs = self.env['res.partner']
          continue
      recs.search([('login', '=', 'x')])      # OLS03011 login is not a member of Partner
  ```
  Те саме для `sys.exit()`, функції `-> NoReturn`, `self.skipTest()`/`self.fail()` (у typeshed — `NoReturn`),
  `if/else`, де обидві гілки виходять, `try: return … finally:`, `with …: return`, `case …: return` і
  `for … else: return`. Окремо `while True:`: вихід із циклу зливається зі станом до циклу, хоча вийти можна
  лише через `break`.
- **Відтворення.** Помилка: `odoo_flow.py:100` → OLS03011. Попередження OLS01009 на `A | B` там, де
  можливий лише `A`: `flow.py:77` (`not isinstance` + `continue`), `:87` (`sys.exit`), `:97` (`NoReturn`),
  `:191`, `:200`, `:210` (гілка з `sys.exit`/`NoReturn`/`continue`), `:219`, `:229` (`while True`);
  `flow2.py:123` (`for…else: return`), `:135` (вкладений `if/else raise`), `:147` (`try/finally return`),
  `:159` (`match … return`), `:169` (`with … return`). Для порівняння `flow.py:182` (`raise`) і `:272`
  (`except: return`) дають правильний OLS01007 лише для `A`.
- **Як у Python.** Після `continue`/`break` решта тіла циклу в цій ітерації не виконується. `sys.exit`,
  `os._exit`, `TestCase.skipTest`/`fail` не повертаються (`typeshed/stdlib/sys/__init__.pyi:375`,
  `unittest/case.pyi:81,238`). `while True` без `break` не завершується нормально. Код правильний, і
  діагностики хибні.
- **Частота** (`if`-гілки, що закінчуються…, Odoo 17/18/19/20, бот). `continue`: 1430/1781/1983/2463, 15;
  `break`: 268/308/321/366, 5; вкладений `if/else` з виходом в обох гілках: 53/65/50/49, 0;
  `sys.exit`/`exit`: 18/18/27/32, 0; `self.skipTest`: 59/100/129/125, 0; `self.fail`: 9/11/16/41, 0;
  виклики `*raise*()`: 50/55/76/83, 1; `abort`: 11 у кожній. `if not isinstance(…): continue`:
  3/6/6/9, бот 1. `while True`: 35/40/40/47, бот 5. Функцій `-> NoReturn/Never`: 0/0/1/1. Хибна
  діагностика виникає лише тоді, коли гілка перед виходом присвоює значення іншого типу. У whole-18/19/20
  таких випадків не знайдено.
- **Де в коді.** `server/src/core/python_arch_builder.rs::body_always_exits` (коментар прямо каже: «Not
  exhaustive. `break`/`continue` don't count»). Також `visit_if`, `visit_while` (`exit_prev` завжди
  містить `previous_section`), `visit_for`, `visit_try`, `visit_match`. `Stmt::Continue(_) => {}` не
  записує секцію.
- **Рішення.** Рекурсивна `terminates(body) -> Option<Exit>`. `Return`/`Raise` → вихід із функції.
  `Continue` → секція йде в «зворотний край» циклу: новий стек `continue_sections`, як уже є
  `break_sections`, зливається на виході циклу. `Break` → як зараз (`break_sections`), але гілка більше
  не потрапляє в злиття після `if`. `if/else`, де всі гілки завершуються. `try`, де завершуються тіло й
  усі обробники, або `finally`. `with`, якщо завершується тіло. `match` з `case _`, де завершуються всі
  гілки. Виклики за списком імен: `sys.exit`, `os._exit`, `exit`, `quit`, `typing.assert_never`,
  `self.skipTest`, `self.fail`. Для `while True:`/`while 1:` вихід — лише `break_sections`. Справжній
  `NoReturn` користувацьких функцій вимагає типів під час ARCH, а секції будує синтаксичний
  `PythonArchBuilder`. Його варто винести окремо (P3, L), наприклад, повторним злиттям на ARCH_EVAL.
  Ризик: відкинута гілка, що насправді не виходить, звужує тип і може дати хибний OLS01007 замість OLS01009.
  Тому список імен лише з typeshed `NoReturn`. Обсяг M.
- **Критерій готовності.** Нові випадки в `test_isinstance_narrowing.rs` (`continue`-guard, `sys.exit`-guard,
  вкладений `if/else raise`, `while True`) і hover-тест типу після `if`. Фікстура: `odoo_flow.py:100` без
  діагностики. `flow.py:77–97, 191–229` і `flow2.py:123–169` дають OLS01007 «лише A», а не OLS01009
  (на `x.m(1)` — тиша). Регресія whole-18/19/20 без нових діагностик.

### Walrus у лівій частині порівняння не оголошується

- **Що не так.** `if (m := re.match(p, s)) is not None: m.group()`: ім'я `m` не має ні оголошення, ні
  типу. Ні hover, ні go-to-definition, ні перевірки викликів. Те саме для `v = (y := f()) is None`,
  `(y := f()) == 1`. Справа (`1 == (y := f())`), у `and` і як окремий вираз ім'я працює.
- **Відтворення.** `walrus_compare.py:12, 13, 34, 40` — тихо там, де `:18, 24, 29, 45` дають OLS01007
  (тип відомий). `flow.py:278–279` — те саме.
- **Як у Python.** PEP 572: walrus прив'язує ім'я в області видимості функції. Перевірено:
  `(mt := re.match(...)) is not None` прив'язує `Match`.
- **Частота.** Walrus: 333/920/1358/1910, бот 8. З них безпосередньо операнд порівняння: 14/47/74/110,
  бот 0. Хибних діагностик це не дає: ім'я лише невідоме. Але якщо вище є змінна з тим самим ім'ям, буде
  видно її значення.
- **Де в коді.** `server/src/core/python_arch_builder.rs::visit_expr`, гілка `Expr::Compare`, і
  `server/src/core/python_arch_eval.rs::visit_expr`, гілка `Expr::Compare`. Обидві відвідують лише
  `comparators()`, а не `left`. З тієї ж причини не відвідуються лямбди й тернарні оператори в лівій частині.
- **Рішення.** Відвідати `expr_compare.left` перед `comparators()` в обох фазах. Обсяг S. Заодно варто
  звужувати `(y := f()) is not None` як `y is not None`. Окремої користі це не дає: `None` методів не має
  (див. «Що не підтвердилось»).
- **Критерій готовності.** Hover-тест на `m` у `if (m := re.match(...)) is not None:` → `Match[str]`.
  Фікстура `walrus_compare.py:12, 13, 34, 40` → OLS01007. Регресія whole без нових діагностик, крім
  справжніх.

### Ім'я `except E as e` не має типу

- **Що не так.** У `except ValueError as e:` ім'я `e` не оголошене: `visit_try` не додає змінну для
  `handler.name`, а `_visit_try` її не обчислює. Hover, автодоповнення й перевірка викликів на `e`
  відсутні.
- **Відтворення.** `flow.py:237, 245, 253`, `flow2.py:81, 88, 95`: виклики з неправильною кількістю
  аргументів (`e.with_traceback()`, `e.hint()`) — тихо. Зовнішня змінна з тим самим ім'ям не підхоплюється
  (`flow2.py:178` тихо).
- **Як у Python.** `e` — екземпляр спійманого класу; для кортежу — один із класів. Для `except*` це
  `ExceptionGroup[...]` (PEP 654). Після блоку ім'я видаляється (PEP 3110). Перевірено `python3 -I`:
  після `except` маємо `NameError`.
- **Частота.** `except … as e`: 531/641/696/811, бот 18. `except*`: 0.
- **Де в коді.** `server/src/core/python_arch_builder.rs::visit_try` (немає `add_new_variable` для
  `h.name`), `server/src/core/python_arch_eval.rs::_visit_try`.
- **Рішення.** У builder: на початку секції обробника додати змінну `h.name` з діапазоном імені. В eval:
  обчислити `h.type_` (кортеж або `X | Y` дає альтернативи, як `collect_type_exprs`) і взяти екземпляри
  класів. `except*` → `ExceptionGroup`. Видалення після блоку можна не моделювати. Ризик: тип стає
  відомим, а виклики на ньому почнуть перевірятися. Діагностики на кшталт `e.args[0]` не постраждають,
  обмежень на атрибути сервер не має. Обсяг S.
- **Критерій готовності.** Hover-тест `e` → `ValueError`, `ValueError | KeyError`. Фікстура `flow2.py:81`
  → OLS01007, `flow.py:237` → OLS01007. Регресія whole: перевірити кожну нову діагностику (очікування —
  нуль або справжні помилки).

### Від'ємне звуження (`else` і `if isinstance(x, B): return`)

- **Що не так.** У `else` при `isinstance(x, B)` і після `if isinstance(x, B): return` тип `B` не
  виключається з `A | B`. `assert not isinstance(x, B)` теж нічого не дає. Тест фіксує це як намір
  («`else` of a positive check must NOT be narrowed to the checked subtype»): сервер не звужує до `B`, але й
  не виключає його.
- **Відтворення.** `flow.py:417, 427, 436` → OLS01009 там, де лишається лише `A`.
- **Як у Python.** pyright і mypy виключають `B` (narrowing on the negative branch). Код правильний.
- **Частота.** `if isinstance … else`: 206/243/281/328, бот 0. Хибна діагностика можлива лише на
  об'єднанні з потоку, а не з анотації. На анотованих `A | B` виклик і так перевіряється як альтернатива.
- **Де в коді.** `type_narrowing.rs::collect_narrowing_checks`: перевірка йде лише при `negated ==
  want_negated`. `python_arch_eval.rs::resolve_narrowing_for_check`.
- **Рішення.** Новий вид перевірки «виключити»: на якорі заперечення оголошувати звужену змінну, обчислену
  як `narrowed_from` мінус значення, чий клас є підкласом перевіреного. Якщо нічого не лишилось — не
  звужувати. Обсяг M (тієї ж перевірки на підклас, що в першій межі).
- **Критерій готовності.** Випадки в `test_isinstance_narrowing.rs` (`else` → `A`, `if isinstance(x, B):
  return` → `A`). Фікстура `flow.py:417, 427, 436` тихо.

### Звуження атрибутів (`self.x`), викликів і підписок

- **Що не так.** `isinstance(self.v, A)` не звужує `self.v`, тож на атрибуті з кількома присвоєннями
  лишається `A | B`. Тест `test_narrows_attribute` позначено `#[ignore]` («needs attribute type-hint
  resolution first»). `isinstance(f(), A)` не звужує нічого, і pyright теж: це правильно.
- **Відтворення.** `flow.py:392` → OLS01009. `flow.py:406` (виклик) → OLS01009, і це чесно.
- **Частота.** Ціль `isinstance` — атрибут: 73/81/112/150, бот 2; підписка (`x[k]`): 80/103/106/116;
  виклик: 15/19/22/22.
- **Де в коді.** `type_narrowing.rs::match_isinstance_call` (`let Expr::Name(target) = … else { return None }`).
- **Рішення.** Звуження ланцюжка імен (`self.a.b`) з інвалідацією на будь-якому присвоєнні
  `self.a…`/виклику методу. Pyright інвалідовує лише на присвоєнні, і це компроміс. Потрібен ключ звуження
  «шлях», а не ім'я, і підтримка в `get_narrowed_variable`. Обсяг L. Пріоритет P2: хибних помилок не
  знайдено, лише OLS01009 на об'єднаннях атрибутів.
- **Критерій готовності.** Зняти `#[ignore]` з `test_narrows_attribute`. Фікстура `flow.py:392` тихо.

### Інші форми: `type(x) is C`, `match`, `TypeGuard`/`TypeIs`, `hasattr`, `callable`

- **Що не так.** `type(x) is A` / `== A`, `match x: case A():`, `if is_a(x)` з `-> TypeGuard[A]`/`TypeIs[A]`
  не звужують. `case A() as y` оголошує `y`, але без типу. Узагалі шаблони `match` не обчислюються
  (`_visit_match` відвідує лише guard і тіло).
- **Відтворення.** `flow.py:106, 115` (`type`), `:125, :127` (`match`), `:137` (захоплення → тихо, тип
  невідомий), `:146, :155` (`TypeGuard`/`TypeIs`) → OLS01009. `:164` (`hasattr`) → OLS01009, і це чесно:
  жоден із класів не має `zzz`.
- **Як у Python.** PEP 634 (class patterns — `isinstance`), PEP 647 (`TypeGuard` звужує лише позитивну
  гілку), PEP 742 (`TypeIs` — обидві). `type(x) is C` pyright звужує до `C` (точний тип). Код правильний.
- **Частота.** `type(x) is/== C`: 4/11/10/17, бот 2. `match`: 18/36/55/74, з них class patterns
  0/5/11/14, value patterns 39/88/140/190, бот 0. Визначень `TypeGuard`/`TypeIs`: 0 скрізь. `hasattr`:
  213/212/237/250. `callable`: 46/47/57/95.
- **Де в коді.** `type_narrowing.rs::match_isinstance_check`, `python_arch_builder.rs::visit_match`,
  `python_arch_eval.rs::_visit_match`.
- **Рішення.** `type(x) is/== C` → та сама `IsinstanceCheck`, лише позитивна гілка (S). `match`: на
  початку кожного `case` з `MatchClass` оголосити звуження для суб'єкта-імені; для `MatchAs` з
  `MatchClass` — обчислити захоплене ім'я як екземпляр класу, для голого `case y:` — як суб'єкт (S–M).
  `TypeGuard`/`TypeIs`: потрібен тип повернення під час ARCH_EVAL. Звуження вже резолвиться там, але
  розпізнати виклик синтаксично не можна. P3, M, бо в корпусі 0. `hasattr`/`callable` не звужувати
  (pyright синтезує протоколи, користі мало).
- **Критерій готовності.** Випадки в `test_isinstance_narrowing.rs` для `type(x) is` і `match`. Фікстура
  `flow.py:106–137` без OLS01009, `:137` → OLS01007.

### Дрібні неточності потоку

- **`global`/`nonlocal`.** Присвоєння через `global G` у функції не входить у тип модульного `G`, а
  `nonlocal` — у тип змінної зовнішньої функції після виклику вкладеної. `flow.py:310`, `:321` → OLS01007
  (Error), хоча під час виконання значення може бути `B`. pyright теж вважає `G` об'єднанням і
  повідомляє, тому це не «хибно». Але правильний рівень — OLS01009. Частота: `global` 14/13/19/17,
  `nonlocal` 16/25/32/44. P3, S–M: додати оцінки присвоєнь `global` до модульної змінної.
- **Ціль `for` після циклу.** `x = B(); for x in [A()]: pass` → після циклу лише `A`, хоча порожній
  ітерабельний лишає `B` (`flow.py:345`). Присвоєння в тілі циклу зливаються правильно (`flow2.py:103`,
  `:112`). P3, S.
- **Недосяжний код.** Після `return`/`raise`/`sys.exit()` діагностики показуються (`flow.py:351, 357, 363`).
  pyright у недосяжному коді мовчить. Мертвого коду безпосередньо в тілах функцій Odoo — 0. P3, S після
  `terminates` із розділу про виходи: не перевіряти оператори після вихідного.
- **Об'єднання моделей із тернарного оператора** (`recs = env['res.users'] if f else env['res.partner']`).
  Домен перевіряється проти кожної моделі (`odoo_flow.py:11`, `:48` → OLS03011/OLS03014). Це чесно, як і
  в pyright, бо без кореляції умов обидві моделі можливі. Але правильний рівень — попередження, як
  OLS01009 для викликів. P3 — змінити лише рівень або вимагати, щоб поле не мала жодна модель
  (узгоджено з правилом альтернатив `generics.md`).

## Пункти для ROADMAP

- [ ] **P1** Звуження `isinstance` зберігає відомий тип, що вже є підкласом перевіреного (правило pyright), а
  валідатори доменів, значень і порядку вважають `BaseModel`/`Model`/`AbstractModel`/`TransientModel`
  без `_name` невідомою моделлю — `isinstance(recs, models.BaseModel)` дає хибні OLS03011/OLS03014,
  `isinstance(sub, Base)` — хибний OLS01007; заодно зникнуть 4 `id is not a member of BaseModel` в
  `odoo/models.py` 18.0 (розділ «Звуження до базового класу затирає точніший тип»)
- [ ] **P1** Охоронці `'f' in X._fields` / `not in` + вихід і `X._name == 'm'` / `in (…)` знімають
  OLS03011/OLS03014 для цих полів на цьому об'єкті — хибний OLS03011 у `base_setup/models/res_users.py:22`
  (18–20) (розділ «Odoo-охоронці `'f' in X._fields` і `X._name == 'm'` не звужують»)
- [ ] **P1** Рекурсивне визначення гілки, що завершується: `continue` (новий `continue_sections`),
  `break`, `if/else`/`try`/`with`/`match`, які завершуються всі, `sys.exit`/`os._exit`/`skipTest`/`fail`/
  `assert_never`, `while True` виходить лише через `break` — значення з такої гілки просочується і дає
  хибний OLS03011 на об'єднанні моделей та OLS01009 (розділ «Гілки, що завершуються не `return`/`raise`»)
- [ ] **P2** Відвідувати `left` у `Expr::Compare` в builder і eval — `(m := f()) is not None` не оголошує `m`,
  47–110 місць на версію (розділ «Walrus у лівій частині порівняння не оголошується»)
- [ ] **P2** Оголошувати й обчислювати ім'я `except E as e` (екземпляр E, кортеж → альтернативи, `except*` →
  `ExceptionGroup`) — 531–811 місць на версію без типу (розділ «Ім'я `except E as e` не має типу»)
- [ ] **P2** Від'ємне звуження: `else` при `isinstance(x, B)` і `if isinstance(x, B): return`/`assert not` виключають `B`
  (розділ «Від'ємне звуження»)
- [ ] **P2** Звуження атрибутів `isinstance(self.x, T)` (зняти `#[ignore]` з `test_narrows_attribute`) —
  73–150 місць на версію (розділ «Звуження атрибутів»)
- [ ] **P3** `type(x) is/== C` і `match`-шаблони класів звужують суб'єкт; `case C() as y` дає `y: C`
  (розділ «Інші форми»)
- [ ] **P3** `TypeGuard`/`TypeIs` і `NoReturn` користувацьких функцій для звуження та виходів — 0 у корпусі
  (розділи «Інші форми», «Гілки, що завершуються…»)
- [ ] **P3** `global`-присвоєння входять у тип модульної змінної; ціль `for` після циклу зберігає попереднє значення;
  без діагностик у недосяжному коді; домен на об'єднанні моделей — попередження, а не помилка
  (розділ «Дрібні неточності потоку»)

## Що не підтвердилось

- Без звуження `isinstance` хибних діагностик **на анотованих об'єднаннях** немає. Виклик на `A | B`
  з анотації повідомляється лише тоді, коли аргументи не підходять жодному типу
  (`flow2.py:25, 31, 36`, `flow3.py:21–37` тихо). Хибні OLS01009 дає лише об'єднання з потоку (два
  присвоєння).
- `if x is None: return`, `x is not None and x.m()`, `if not x` дають правильний результат без окремого
  звуження. Значення `None` не має методів і не впливає на перевірку виклику (`flow.py:289, 297` → OLS01007
  лише від `A`).
- Уже працюють (і покриті `test_isinstance_narrowing.rs`): кортеж і `X | Y` (`flow.py:56`), `not isinstance`
  + `return`/`raise` (`:66`), `assert isinstance`, ланцюжки `and`/`or`, `while`, тернарний оператор, `del`
  (`:337`), `try` з `except: return` (`:272`), гілка з `raise` (`:182`), walrus в `if`-тесті без порівняння
  (`walrus_compare.py:18–45`).
- Ім'я `except … as err` не підхоплює зовнішню змінну `err` (`flow2.py:178` тихо), тож хибних діагностик
  звідти немає — лише відсутній тип.
- OLS01007/OLS01009 у whole-18/19/20 біля `hasattr`/`callable`/`is None` спричинені не звуженням.
  `self.env.registry._delayed_account_translator(...)`, `registry.unaccent(...)`, `_unaccent` (`website.py`,
  `models.py`, `fields*.py`) і `populate/generators/misc.py:160` (`callable(self.evaluation)`) — це функція,
  збережена в атрибуті екземпляра, яку сервер викликає як зв'язаний метод (`flow3.py:48` відтворює без
  жодного охоронця). Це тема атрибутів і дескрипторів, а не звуження.
  `odoo/tests/common.py:505–521` (20.0) у мінімальній формі (`flow3.py:21–37`) не відтворено. Бот:
  `worker_spawner/spawner/runner.py:153` OLS01009 (атрибут `Any = None` + курсор + `is None`) у
  мінімальній формі (`flow3.py:89`) не відтворено. Причина лишається невідомою, але не звуження.
- `typing.TypeIs` під Python 3.12 — справжня помилка імпорту (з'явився в 3.13). Фікстура використовує
  `typing_extensions`.
- Лямбда, що захоплює пізніше перевизначене ім'я (`flow.py:327`), — тихо, без хибного результату.

## Додаток

Фікстура: модуль `fixtures/04-narrowing/addons/nf` (`depends: base`). Очікуваний вивід HEAD 94248334 —
`fixtures/04-narrowing/expected-HEAD-94248334.txt` (68 рядків). Кожен рядок фікстури з `# L<n>`
позначає перевірку, коментар — що мало б бути.

```bash
# запуск фікстури (cwd встановлює сам скрипт: server/)
B=<бінарник сервера> PY=<python> server/docs/research-1.9.0/fixtures/04-narrowing/tools/run.sh 18.0 \
  | diff - server/docs/research-1.9.0/fixtures/04-narrowing/expected-HEAD-94248334.txt

# частота шаблонів (isinstance/match/type/walrus/except/if-виходи/_fields/_name...)
T=server/docs/research-1.9.0/fixtures/04-narrowing/tools
for v in 17.0 18.0 19.0 20.0; do python3 -I $T/count.py ~/odoo_linter/.odoo-src/$v/odoo ~/odoo_linter/.odoo-src/$v/addons; done
python3 -I $T/count.py ~/odoo_bot_18/addons
# охоронці isinstance(BaseModel) / 'f' in X._fields / X._name == з доменом чи значеннями після них
python3 -I $T/count2.py ~/odoo_linter/.odoo-src/18.0/odoo ~/odoo_linter/.odoo-src/18.0/addons
# if-гілки, що закінчуються skipTest/fail/exit/abort/*raise*()
python3 -I $T/count3.py ~/odoo_linter/.odoo-src/18.0/odoo ~/odoo_linter/.odoo-src/18.0/addons

# walrus безпосередньо в порівнянні
python3 -I -c "import ast,os,sys
c=0
for dp,_,fn in os.walk(sys.argv[1]):
  for f in fn:
    if f.endswith('.py'):
      try: t=ast.parse(open(os.path.join(dp,f),encoding='utf-8').read())
      except Exception: continue
      c+=sum(isinstance(s,ast.NamedExpr) for x in ast.walk(t) if isinstance(x,ast.Compare) for s in [x.left]+x.comparators)
print(c)" ~/odoo_linter/.odoo-src/18.0

# діагностики викликів і доменів у наявних whole-parse (остання подія на uri)
python3 -c "import json;last={}
for e in json.load(open('whole-18.0-star.json'))['events']:
    if e.get('type')=='diagnostic': last[e['uri']]=e['diagnostics']
for u,ds in last.items():
    for x in ds:
        if x.get('code') in ('OLS01007','OLS01009','OLS03011','OLS03014'): print(u, x['range']['start']['line']+1, x['code'], x['message'][:90])"
```

Зведена частота (Odoo 17/18/19/20, бот; файлів 7198/8228/8807/9620, 149):

| Шаблон | 17 | 18 | 19 | 20 | бот |
|---|---|---|---|---|---|
| `isinstance` | 1087 | 1337 | 1583 | 1861 | 35 |
| ціль — атрибут / підписка / виклик | 73/80/15 | 81/103/19 | 112/106/22 | 150/116/22 | 2/0/1 |
| `isinstance(…, BaseModel…)` (охоронець) | 65 (26) | 74 (32) | 93 (48) | 99 (49) | 0 |
| `if not isinstance` + `return`/`raise` (працює) | 41 | 72 | 75 | 91 | 2 |
| `if not isinstance` + `continue` | 3 | 6 | 6 | 9 | 1 |
| `if isinstance … else` | 206 | 243 | 281 | 328 | 0 |
| `assert isinstance` | 38 | 55 | 77 | 84 | 0 |
| `type(x) is/== C` | 4 | 11 | 10 | 17 | 2 |
| `match` / class patterns | 18/0 | 36/5 | 55/11 | 74/14 | 0/0 |
| `TypeGuard`/`TypeIs`, `-> NoReturn` | 0, 0 | 0, 0 | 0, 1 | 0, 1 | 0, 0 |
| `'f' in X._fields` (охоронець) | 77 (25) | 138 (64) | 140 (75) | 133 (56) | 0 |
| `X._name ==/in` (`if`-охоронець) | 117 (56) | 162 (64) | 177 (70) | 197 (84) | 1 (0) |
| walrus / у порівнянні | 333/14 | 920/47 | 1358/74 | 1910/110 | 8/0 |
| `except … as e` | 531 | 641 | 696 | 811 | 18 |
| `if`-гілка закінчується `continue` / `break` | 1430/268 | 1781/308 | 1983/321 | 2463/366 | 15/5 |
| … `sys.exit` / `skipTest` / `fail` | 18/59/9 | 18/100/11 | 27/129/16 | 32/125/41 | 0/0/0 |
| `while True` | 35 | 40 | 40 | 47 | 5 |
| `global` / `nonlocal` | 14/16 | 13/25 | 19/32 | 17/44 | 1/0 |

Bot addons, `--parse` з HEAD (`-t ~/odoo_bot_18/addons`, 4 с, 369 МБ): OLS01009 — 1, OLS01007 — 2. Жодна з
цих діагностик не спричинена звуженням: дві OLS01007 — функція, присвоєна атрибуту в тесті, а OLS01009 не
відтворено (див. «Що не підтвердилось»).
