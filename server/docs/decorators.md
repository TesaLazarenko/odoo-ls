# Decorators

In Python, `@d def f` means `f = d(f)`: after the definition, the name `f` is what the
decorator returned. The server applies the decorators of each `def` and uses the result for
calls and attributes of the name; definition and references still lead to the `def`, and hover
shows the `def` with a line `decorated: <value>`.
Code: `server/src/core/decorators.rs`, tests: `server/tests/python/test_decorators.rs` on
`tests/data/python/expressions/decorators.py`, and `tests/data/python/diagnostics/ols01007_decorators.py`.

## How a decorator is applied

When a function is built (ARCH_EVAL), its decorators are evaluated in the scope and at the
position of the `def`, from the bottom one up, and each is called with the current value:

- a function: its result, with a returned parameter replaced by the argument given to it (also
  through local variables: `lookup = ...; return lookup`) and its type variables bound from
  the argument (`def d(f: T) -> T`, `Callable[P, R]` given a function binds `P` to its
  parameters and `R` to its results);
- a class: an instance of it;
- an object: its `__call__`, with the type arguments of its class;
- a value of callable type (`Callable[[A], R]`): `R`, its type variables bound from the argument.

A decorator that is itself decorated (`@decorator def safe(func, *args, **kwargs)`) is called
as what its decorators made of it, not by its body: `@safe def target` is `safe(target)`.

Binding through a parameter of callable type (`Callable[P, R]` given a function) is done for
decorators, for calls of a value of callable type and for calls of what a decorator made of a
function, not for other calls (`defaultdict(lambda: ...)`, `map(self.browse, ids)`): there the
types it gives change what follows them; on Odoo 18/19/20 it made an OLS03028 disappear from
`pos_sale` tests.

The flags read by the builder (`staticmethod`, `classmethod`, `property`, `cached_property`,
`lazy_property`, `overload`...) are not applied. A result of which any alternative says
nothing (unknown, `Any`, `None`, a type variable left unbound, a variable without value, a
decorator giving nothing) leaves the name as it was: `def register(func=None)` giving `deco`
or `deco(func)` is the function itself. A returned parameter is recognized also when it is
annotated or has a default (`def hook(func: Callable[..., Any]): return func`).

## What the name becomes

| Result | Example | Calls | Attributes |
|---|---|---|---|
| the function itself | `def d(f: T) -> T`, `return f`, `api.model`, `ormcache` (Odoo 18 and 20) | checked against `f`, result of `f` | of `f` |
| a callable type with the parameters of `f` (`Callable[P, R]`) | `contextlib.contextmanager` | checked against `f`, result of the callable type | of `f` |
| a callable type with as many positional parameters as `f` | `api.model_create_multi` (Odoo 19/20) | as for `f` itself | of `f` |
| a wrapper passing its parameters and `*args` on unchanged: made with `functools.wraps` (`def wrapper(self, *args, **kwargs)`), or with no parameter of its own (`def wrapper(*args, **kwargs)`, as pyright reads it) | `http.route` | checked against `f`, result of `f` | of `f` |
| such a wrapper passing on other arguments than it is given: other positional arguments (`f(cr, *args, **kwargs)`), a part of them (`f(*args[1:])`), `args` bound again (`args = (cr,) + args`), the function it wraps (a parameter of the function the wrapper is defined in) called without them (`f(cr)`, `f(first, cr, *rest)`) or with a named keyword added (`f(*args, cr=cr, **kwargs)`). Reading `args` changes nothing (`len(args)`, a log, Odoo `check_identity`); `**kwargs` is not followed (`http.route` filters its own) | `with_cr` | not checked | of the values |
| another function with parameters of its own, the only possible one | `def wrapper(a, b)` | checked against it (with the `staticmethod`/`classmethod` flags of `f`, reported under the name of `f`), its result when it says something, else that of `f` | of `f` |
| several possible wrappers | `return first if cond else second` | as for `f` itself | of `f` |
| an object known to pass everything through: `functools._lru_cache_wrapper`, `functools._SingleDispatchCallable` | `functools.cache`, `functools.lru_cache`, `functools.singledispatch` | checked against `f`; result of the object, else of `f` | of the object (`f.cache_clear()`) |
| another object (also one with `__call__(self, *args, **kwargs)`: it may add arguments), or a callable type with other parameters | `Callable[..., int]`, `functools.partial(f, cr)`, `decorator.decorator` without the stub below | not checked; result of the object (`__call__`) or of the callable type, else of `f` | of the object |

A candidate whose call is not checked takes no part in the comparison of the candidates
(OLS01009). When several values give different result types, the result is unknown (as for
the overloads of a generic call, `generics::merge_alternatives`).

`functools.update_wrapper(w, f)`, `functools.wraps(f)(w)` and `@functools.wraps(f)` on `w` give
back the wrapper `w` itself: a pass-through wrapper (`*args, **kwargs`) keeps the signature of `f`,
while a wrapper with parameters of its own is checked against its own signature (its body gives
the result).

A wrapper that keeps the signature of its argument (`functools.wraps`, `(*args, **kwargs)`)
keeps the meaning of that argument when it is not the function itself: `@logged
@inject_cursor def m(self, cr, x)` is checked against the wrapper of `inject_cursor`.

Class decorators are applied (`decorators::apply_class_decorators`), from the bottom one up:
a result that is a class leaves the name the class (every class decorator of Odoo 17-20 and of
the addons checked gives back its argument: `tagged`, `dataclass`, `freeze_time`,
`patch.object`, `total_ordering`...; one annotated with a base class,
`def register(cls: type[Base]) -> type[Base]`, does not narrow the class to its base). A result
that is something else, a function or an instance (`def to_factory(cls): return make`), is what
the name means. A result that says nothing (`def to_instance(cls): return cls()`) leaves the
class, but the methods called through it are not checked.

## Callable types

`Callable[[A, B], R]`, `Callable[..., R]` and `Callable[P, R]` (from `typing` or
`collections.abc`) are instances of `builtins.function` with their signature
(`ContextKey::Signature`). Calling one gives `R`; a value of `Callable[[A, B], R]` named by a
parameter or a variable is called with exactly two positional arguments and no keyword (OLS01007,
OLS01008), while `Callable[..., R]` and `Callable[P, R]` take anything. An attribute declared
`Callable[...]` is not checked, as `generics.md` explains. Hover shows `Callable[[A, B], R]`. A
forward reference in it (`Callable[[int], "Item"]`) is the type it names, as in other type
arguments.

Calling an object (`Registry()(f)`, `self.env(su=True)`) gives the result of its `__call__`, with
the type arguments of the object and the type variables of the method bound from the arguments;
the arguments are not checked. On an object of a stub or a library without type arguments, only
a result bound from the arguments is given. On the whole of Odoo 18/19/20 this changes no
diagnostic. `with x as y`
uses the `__enter__` of `x` with its type arguments (`contextmanager`); on an object of a stub
or a library without type arguments (`open(...)`) it says nothing, as the other methods of
stubs do (see `generics.md`).

## Stubs

`server/additional_stubs/decorator/decorator.pyi` replaces typeshed's stub of the `decorator`
library with precise overloads: `decorator(caller)` gives `Callable[[_Func], _Func]` and
`decorator(caller, func)` gives `func`'s type (typeshed: `Callable[[Callable[..., Any]],
Callable[..., Any]]` for both). The built-in `additional_stubs` directory is searched before
typeshed's stubs (`SyncOdoo::default_stubs`); the directories of the `additional_stubs` setting
come after both, and `no_typeshed_stubs` removes both built-in directories, so this stub too
(the false OLS01007 on calls of functions made by `decorator` then comes back).

A library on `sys.path` without a stub or `py.typed` is read from its source, so its decorators
are applied like the project's own.

## Not supported

`P.args`/`P.kwargs` and `Concatenate`; the parameters a wrapper adds or removes (its calls are
not checked); descriptors with `__get__` other than the flags above.

A pass-through wrapper that adds or drops arguments (`return f(cr, *args, **kwargs)`) is not
checked against `f`. Returned parameters are recognized directly (`return func`), not through
a local alias (`g = func; return g`) when the parameter is annotated.
