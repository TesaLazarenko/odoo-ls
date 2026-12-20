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
| Comprehensions | `[r for r in rows]`, `{k: v for k, v in d.items()}`, `{t[1] for t in pairs}`, `(x for x in items)` | `list[...]`, `dict[str, ...]`, `set[str]`, `Generator[Item, None, None]`, from the type of the element in the scope of the comprehension (tests: `test_containers.rs`) |
| Literals | `[1, 2]`, `[1, "a"]`, `("a", 1)`, `{"a": 1}`, `{1.0}`, `{"x": {"y": [1]}}`, `{**other, "b": 1.0}` | `list[int]`, `list[int \| str]`, `tuple[str, int]`, `dict[str, int]`, `set[float]`, nested; with the keys and values of a known mapping `other` |
| Ternary | `items if flag else []` | the types of both branches, merged as for `a or b`: `list[Item]` |
| `tuple(items)` | `tuple(h.items())` | `tuple[Item, ...]`, any number of items |
| Star targets | `head, *rest = items` | `rest`: `list[Item]` (of a `tuple[A, B, C]`, the positions it takes) |
| Unions of names | `IdType = int \| NewId`, `Alias: TypeAlias = int \| Item`, then `x: IdType` | `int \| NewId`: the classes, also when imported; `TypeAlias` is no type of the alias |
| Odoo `mapped` | `records.mapped("name")` | `list[str]`: what the `__get__` of the field class gives |
| `typing.cast` | `cast(Item, v)`, `cast("Item \| None", v)`, `cast(typ=..., val=...)` | the instance of the named type (`Item`, `Item \| None`), also through import aliases, module attributes, re-exports, `from ... import *` and assignment aliases, and `Self`/`"Self"` in a method; an unknown type stays unknown |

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

A container built from values has type arguments only when the type of every item is known for sure and is an
object: `[unknown]`, `[x for x in param]` with `param` not annotated, `[Item, Holder]` (classes) stay a `list`
without them, as before; `[]` too. With an empty literal in `items or []`, the `list` without type arguments is
dropped next to `list[Item]` (`merge_alternatives`). A protocol's `__getitem__(int)` (`SupportsLenAndGetItem`,
`reversed(items)`) binds from the overloads of the class that take no `slice`.

The item types of a literal list, set or dict are what it holds at first, while code often puts other values in
later (`result = {'warnings': OrderedSet()}`, then `result['value'] = {...}`). They are alternatives of an open union
(`ContextKey::UnionAlternative`): hover and go to definition show them, a call on an item is not reported. The items
of a comprehension and of a tuple are exact. A signature shows the name of a type alias it is annotated with
(`x: Explicit`), not the types it stands for, as pyright does.

## Limits

- A union of several types (`A | B`, `Union[A, B]`, several overloads with different results)
  is each of its types, marked as an alternative (`generics::union_of`): hover shows `A | B`, and
  a call on such a value is reported only when its arguments fit none of the types, as without
  the narrowing that `isinstance`/`match` give at run time the value may be of any. A union with
  `Any` (`X | Any`, typeshed's `X | MaybeNone`) is open: a call on it is not reported.
- `Literal[...]` is the type of its values (`Literal["a", 1]` is `str | int`).
- A type variable with a bound or constraints (`TypeVar("T", bound=B)`, `TypeVar("T", A, B)`,
  `def f[T: B]`, also a forward reference `bound="B"`): a value of type `T` in the body is what
  the bound says (`follow_ref`). Without bound, unknown as before.
- A value of callable type `Callable[[A, B], R]` named by a parameter or a variable is called
  with exactly as many positional arguments and no keyword (OLS01007, OLS01008); `Callable[...,
  R]` and `Callable[P, R]` take anything. An attribute declared `Callable[...]` is not checked:
  subclasses often give it a function with defaults (the tests of `odoo.tools.mimetypes`). Type variables are bound through parameters of callable type for every call
  (`map(f, xs)` is `map[R]`, `defaultdict(lambda: Item())`).
- A TypeVarTuple (`Ts = TypeVarTuple("Ts")`, `def f[*Ts]`) given by `*args: *Ts` or
  `*args: Unpack[Ts]` is the types of the other positional arguments, in order, and `tuple[*Ts]`
  is a tuple of them (`pack(1, "a")` is `tuple[int, str]`).
- Not modeled: variance, `P.args`/`P.kwargs` and `Concatenate` (see `decorators.md`).
- Structural protocols: a member counts only when it returns the type variable itself
  (`SupportsNext.__next__ -> T`), and only for a class that has every method of the
  protocol. `Iterable.__iter__ -> Iterator[T]` does not bind, so a class with `__iter__` that
  does not inherit `Iterable` is not matched.
- The server narrows simple names with `isinstance` (`type_narrowing.rs`), not call results
  or attributes.
- A tuple of different types (`tuple[int, Item]`) gives its items by unpacking or by an
  integer literal index; iterated, or indexed by another expression, it is unknown.
- `**kwargs` and `*args` given to a call bind nothing.
- The item types of a literal (`{"a": 1}`, `[x]`) are marked (`ContextKey::LiteralItem`): code often puts
  other values in later. They leave a function only through a `return`, `yield` or lambda body that is the
  literal itself (`generics::drop_literal_items`); otherwise the container is bare (`dict`), or `Any` when the
  marked value itself is returned. A call on a marked item is not checked.
- A string in an annotation is a forward reference (`x: "Item"`, `list["Item"]`,
  `Optional["Item"]`, `"Item" | None`, `"list[Item]"`): the expression it holds, evaluated at the
  end of the scope of the annotation, then of its module, as `typing.get_type_hints` does late.
  One that does not parse or names nothing is unknown (`"Lator" | None` is not `None`), never
  the type `str`; its diagnostics are dropped. Hover, go-to-definition, Find References, rename
  and semantic tokens see the names inside it (`"Item"`, `list["Item"]`, also through implicit
  concatenation and escapes); `Literal[...]` values and `Annotated[...]` metadata are not
  annotation expressions, also through import aliases. The string type argument of a
  `typing.cast` call is an annotation context too, also through import aliases and re-exports.
- `TYPE_CHECKING` imported from another module is resolved statically from the source file's AST
  for canonical `TYPE_CHECKING` re-exports and `from ... import *`; a source module that binds the
  name to something else shadows it for the importer. Only the name `TYPE_CHECKING` is traced
  across modules: a source that re-exports it under another name
  (`from typing import TYPE_CHECKING as TC`, then `from .source import TC`) is not followed, while
  the importer may alias `TYPE_CHECKING` (`from .source import TYPE_CHECKING as TC`).
- Annotations are lazy with `from __future__ import annotations` (PEP 563), in `.pyi` stubs, and
  on Python 3.14+ (PEP 649/749): a name declared later (`def f() -> Later` before `class Later`,
  in `list[Later]`, `Callable[..., Later]` and unions) is looked up at the end of its scope and
  module, with its PEP 695 type parameters in scope. A class-body annotation sees the class
  namespace (`class C: Alias = int; x: Alias`, also a class declared below it in the body). With
  PEP 563 a method annotation does not see the fields of its class (`-> date` keeps the module's
  `date`). On Python 3.14+ annotations see closure locals of enclosing functions, and a method
  annotation is evaluated lazily with its directly enclosing class namespace; a nested function,
  a `type` alias in a method body and a nested class do not see an enclosing class namespace, and
  a class's own type-parameter bounds hide its body. An eager PEP 695 function annotation in a
  class body is evaluated there and sees the class namespace too. PEP 695 bounds and `type` alias
  values are lazy in every version and see closure locals in functions and the enclosing class
  namespace directly in a class body (except a class's own bounds hiding its body). Removing
  `from __future__ import annotations` by an edit makes annotations eager again, except on Python
  3.14+.
- A literal tuple or list star for the arguments of `typing.cast` (`cast(*(Item, None))`,
  `cast(*(), Item, x)`) and `cast(typ=..., val=...)` give the type; a dynamic spread or malformed
  call shape stays unknown or gets the usual argument diagnostics.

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
