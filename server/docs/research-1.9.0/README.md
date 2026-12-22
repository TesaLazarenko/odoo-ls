# Дослідження меж odoo-ls для 1.9.0

Вісім досліджень, з яких складено [ROADMAP-1.9.0.md](../../../ROADMAP-1.9.0.md) (версія в тегу `1.9.0-rc69`). Кожне — від HEAD 94248334
(`integration-1.8.0`), 2026-11-30.

| № | Файл | Фікстура |
|---|---|---|
| 01 | [`if TYPE_CHECKING:` і рядкові анотації](01-type-checking-and-forward-refs.md) | `fixtures/01-type-checking/` |
| 02 | [Декоратори й callable-типи](02-decorators-and-callables.md) | `fixtures/02-decorators/` |
| 03 | [Дженеріки й типи виразів](03-generics-and-type-system.md) | `fixtures/03-generics/` |
| 04 | [Звуження й потік керування](04-narrowing-and-flow.md) | `fixtures/04-narrowing/` |
| 05 | [Класи й модулі, що синтезують члени](05-class-constructs.md) | `fixtures/05-class-constructs/` |
| 06 | [Діагностики на самому Odoo](06-odoo-diagnostics-stock.md) | `fixtures/06-diagnostics-stock/` |
| 07 | [JavaScript: lint і OWL](07-js-lint-and-js-features.md) | `fixtures/07-js/` |
| 08 | [Можливості LSP за типами файлів і TODO](08-lsp-features-and-todos.md) | `fixtures/08-lsp-features/` |

Кожен файл має розділи: Підсумок, Межі (відтворення, як у Python/Odoo, частота, місце в коді, рішення, критерій
готовності), Пункти для ROADMAP, Що не підтвердилось, Додаток (команди).

## Як відтворити

Фікстура — модуль Odoo, який сервер аналізує в режимі `--parse` (або через LSP для hover і навігації). Тип значення
видно без hover за пробою: виклик методу відомого типу з неправильною кількістю аргументів дає OLS01007, невідомого —
нічого. Скрипти беруть параметри з оточення:

- `B` — бінарник `odoo_ls_server`, зібраний з 94248334 (`cargo build --release`), обов'язковий;
- `PY` — Python модулів (типово `python3`);
- `OLS_SCRATCH` — робоча папка (типово `/tmp/ols-research`); дослідження 06 читає там
  `whole-{18.0,19.0,20.0}-star.json` — `--parse` усього Odoo тим самим бінарником;
- `TSSERVER` — для LSP-проб JS (07, 08), типово `tsserver` з `PATH`.

Сирці Odoo — `~/odoo_linter/.odoo-src/{17.0,18.0,19.0,20.0}`. У додатках досліджень `scratchpad/rmap/star` і
`scratchpad/pybin/python` — це `B` і `PY` тієї сесії.

Перевірка після досліджень (окремо від агентів, що їх писали): діагностики фікстур 01–06 і CLI-частини 07, перезапущені
скриптами з цими параметрами, збіглися з записаним виводом (03 — з точністю до порядку рядків); hover-проба 01 показала
`pool: (Registry | Any)`, як у розділі 2.
