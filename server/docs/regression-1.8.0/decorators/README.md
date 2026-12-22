# The decorator plan, checked on its commit (74f93e74)

The plan ("decorators: the name of a function means the result of its decorators", two stages) was implemented in
74f93e74 `[IMP] server: decorators change what the name of a function means`, before this branch
(`server/src/core/decorators.rs`). Each test of the plan and where it is (the suites run on every Odoo version, in
both AST cache modes):

| plan | test |
|---|---|
| 1. `@decorator` (the form of a private project) | `ols01007_decorators.py`: `wrapped = with_env(entrypoint)`; probe `wrapped` of `test_decorated_call_results` |
| 2. `def ident(f: T) -> T`, `return f` keep OLS01007 | `ols01007_decorators.py`: `one()`, `two(1, 2)` |
| 3. `-> Callable[[T, list], T]` (`model_create_multi`) | `Model().create()` (OLS01007), `Model().create([])` |
| 4. wrapper `(*args, **kwargs)` without `wraps` | `three()` / `three(1, 2, 3)`: checked against the function, the wrapper passing everything to it; probe `c` |
| 5. `functools.wraps` | `four()`; probe `d` |
| 6. fixed wrapper under `staticmethod` | `Holder.five(1, 2)`, `Holder().five(1, 2)`, `Holder.five(1)` |
| 7. `functools.cache`: `cache_clear`, result | `six(1, 2)`; probes `g`, `cleared` |
| 8. method through `self`, stacked, unresolved | `Registered`'s `self.m()`; probes `m`, `h`, `p` |
| 9. two candidates, one not checked: no OLS01009 | `seven(1, 2)` |
| stage 2: `Callable` with TypeVar binding | probes `e`, `f`, `a` |
| stage 2: `contextmanager`, `with f() as x` | `with managed():` (OLS01007); probe `cm` |
| stage 2: an object with `__call__` as decorator, calling an object | `registered()`; probes `rg`, `called` |
| stage 2: `decorator(caller, func)` (Odoo 18 `ormcache`) | `WithCache().cached()`; probes `dp`, `wc` |

The verification steps of the plan (`check.sh`, builds of 74f93e74^ and 74f93e74):
- no new diagnostic on Odoo 18.0 and 20.0 (`diff-*.txt`): 20.0 none changed; 18.0 two OLS01007 removed,
  `_model_create_single(method)` and `_model_create_multi(method)` in `odoo/api.py`, the `@decorator` form Odoo runs
  on every `create`;
- time and memory within +5% (`time.txt`, two runs each): 18.0 10.5-10.9 s after against 11.1-11.2 s before,
  680-683 MB against 688-693 MB; 20.0 13.9-15.3 s against 15.0-18.2 s, 836-838 MB against 828-831 MB (+0.9%);
- a module of a private project (`private-module.txt`): OLS01007 on one call before, none after; in the bot's interpreter, a
  function of the same form (`@decorator def with_env(func, self, *args, **kwargs)`, then
  `with_env(method)`) is called with one argument and keeps the signature of `method`.
