# Generic types

The server keeps the type arguments of parameterized types and substitutes the type
variables of generic classes and functions. Code: `server/src/core/generics.rs`, tests:
`server/tests/python/test_generics.rs` on `tests/data/python/expressions/generics.py`.

## What is supported

| Case | Example | Result |
|---|---|---|
| Containers | `def f() -> list[Item]`, `f()[0]`, `d: dict[str, Item]`, `d["k"]`, `d.get("k")` | `Item`, `Item \| None` |
| `for` loops | `for x in items`, `for k, v in d.items()`, `for i, x in enumerate(items)` | `Item`, `str`/`Item`, `int`/`Item` |
| Nested | `list[list[Item]]()[0][0]` | `Item` |
| Generic classes | `class Box(Generic[T])`, `Box[Item]().get()`, `class ItemBox(Box[Item])` | `Item` |
| Members of generic classes | `value: T`, `@property def prop(self) -> T`, `def clone(self) -> Self` on `Box[Item]` | `Item`, `Item`, `Box[Item]` |
| Tuples | `tuple[int, Item]()[1]`, `[-1]`; `tuple[Item, ...]()[0]`; `for k, v in ...` | `Item` |
| Inherited bases | `class R(dict, Generic[K, V])`, `class S(Mapping[str, Item])` | members of `dict`, `Mapping` with their types |
| Generic functions | `def first(xs: Iterable[T]) -> T`, `sorted(items)`, `next(it)` | `Item` |
| Constructors | `Box(Item())`, `Box(value=Item())`, `list(items)`, `dict(pairs)`, `enumerate(items)`, `zip(xs, ys)` | type arguments bound from `__init__`/`__new__` (positional and keyword arguments; the annotated result of `__new__`, `zip[tuple[_T1, _T2]]`) |
| Special forms | `Optional[X]`, `X \| None`, `type[X]`/`Type[X]`, `List`/`Dict`/`Set`/`Tuple`/`DefaultDict`... | X or None, the class X, `builtins`/`collections` classes |
| PEP 695 | `class Stack[S]`, `def last[L](xs: list[L]) -> L` | as `Generic[...]` |

Hover shows the type arguments: `dict[str, Item]`, `tuple[int, Item]`.

## How

- A parameterized type is the evaluation of its class with `ContextKey::TypeArgs`.
- A generic class records its type parameters and the type arguments it gives to its bases
  (`ClassSymbol.generics`, set when its bases are loaded).
- A member found on a generic class gets the values of that class's type variables
  (`ContextKey::TypeBindings`), computed from the receiver along the bases; what the member
  returns is substituted with them. A type variable left unbound gives nothing (Any).
- Overloads are chosen by the call: positional arguments by position, keyword arguments by
  name, every parameter without default given, `None` parameters only for `None`; by
  `slice` for `__getitem__`. The results of the chosen overloads are merged
  (`generics::merge_alternatives`): duplicates removed, and several different types (`None`
  aside) or a type variable left unbound give nothing, as for an annotation.
- Methods of stubs and libraries (external files) are evaluated on demand when the receiver
  binds type variables (`SyncOdoo::ensure_evaluations_for_use`). On a receiver without type
  arguments they give nothing, as before, even when another call already evaluated them:
  the result does not depend on the order of the analysis.

## Limits

- A union of several types (`A | B`, `Union[A, B]`) stays unknown, as before: without the
  narrowing that `isinstance`/`match` give at run time, every call would be checked against
  each of them (on Odoo 20 this gave false OLS01009 on `cryptography` key types and OLS03014
  on `mapped() -> list | BaseModel`). Only `X | None` and `Optional[X]` are modeled.
- Not modeled: TypeVarTuple, bounds and constraints of type variables, variance, `Literal`.
  `Callable[...]` and `ParamSpec`: see `decorators.md` (the arguments of a callable value are
  not checked; `P.args`/`P.kwargs` and `Concatenate` are not modeled).
- Structural protocols: a member counts only when it returns the type variable itself
  (`SupportsNext.__next__ -> T`), and only for a class that has every method of the
  protocol. `Iterable.__iter__ -> Iterator[T]` does not bind, so a class with `__iter__` that
  does not inherit `Iterable` is not matched.
- The server narrows simple names with `isinstance` (`type_narrowing.rs`), not call results
  or attributes.
- A tuple of different types (`tuple[int, Item]`) gives its items by unpacking or by an
  integer literal index; iterated, or indexed by another expression, it is unknown.
- `**kwargs` and `*args` given to a call bind nothing.
- Forward references in type arguments (`list["Item"]`, `Mapping[str, "BaseModel"]`) and in
  unions (`"Item" | None`) are unknown, not the type `str`; `Optional["Item"]` is unknown.

## Measurements

`--parse` of the whole of Odoo (`-t` the Odoo directory), CPU (user + sys) as the mean of
three runs, interleaved, on a machine with other load; "before" is the parent commit:

| | Before | After |
|---|---|---|
| Odoo 19.0, CPU | 13.28 s | 13.78 s (+3.8%) |
| Odoo 20.0, CPU | 15.58 s | 16.24 s (+4.2%) |
| Odoo 19.0, memory | 702 MB | 703 MB |
| Odoo 20.0, memory | 812 MB | 812 MB |
| Odoo 18.0 diagnostics | 3484 | 3469 |
| Odoo 19.0 diagnostics | 2583 | 2567 |
| Odoo 20.0 diagnostics | 2679 | 2679 |

The lists of diagnostics were compared, not only their numbers. Odoo 18.0 and 19.0 lose 15
false OLS01001 `//Unhandled// not found` each (`Generic[...]`/`Protocol[...]` bases in
`odoo/tools`, in `odoo/fields.py` or `odoo/orm/fields*.py`, in `test_lint`), 19.0 also the false OLS01007
`__class__ takes 2 positional arguments but 3 was given` on
`records.__class__(env, ids, prefetch_ids)` (`odoo/orm/fields_numeric.py:317`). In all three,
one message is reworded (`aiosmtpdsmtpSession not found` becomes `aiosmtpd.smtp.Session not
found`). No diagnostic is added. The four false diagnostics found while reviewing this change
(`max(rows(), key=...)`, `pair()[1].pop("k", None)`, OLS01009 and OLS01007) are covered by
the fixture, which has no diagnostic.
