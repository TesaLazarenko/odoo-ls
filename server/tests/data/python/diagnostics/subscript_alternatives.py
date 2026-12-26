import os
from typing import Any, Callable, Final, Generic, Iterable, Mapping, Optional, Sequence, TypedDict, TypeVar, overload

T = TypeVar("T")


class One:
    def take(self, a): ...
    def none(self): ...


class Two:
    def take(self, a, b): ...
    def none(self): ...


class Third:
    def none(self, a): ...


class Box(Generic[T]):
    def __getitem__(self, index) -> T: ...


def both() -> tuple[int, One] | tuple[int, Two]: ...
def swapped() -> tuple[int, Two] | tuple[int, One]: ...
def same() -> tuple[int, One] | tuple[str, One]: ...
def boxes() -> Box[One] | Box[Two]: ...
def optional() -> tuple[int, One] | None: ...
def longer() -> tuple[int, One] | tuple[int, One, Two]: ...
def lists() -> tuple[int, list[One]] | tuple[int, list[Two]]: ...
def list_or_none() -> tuple[None, None] | tuple[int, list[One]]: ...
def list_or_any() -> tuple[int, list[One]] | tuple[int, Any]: ...
def empty() -> tuple[()] | tuple[int, One]: ...
def bare() -> tuple | tuple[int, One]: ...
def string() -> str | tuple[int, One]: ...
def one_or_two() -> One | Two: ...
def any_or_one() -> tuple[int, Any] | tuple[int, One]: ...
def text_or_list() -> str | list[str]: ...
def one_or_given(x: T) -> tuple[One, int] | tuple[T, int]: ...
def given_or_one(x: T) -> tuple[T, int] | tuple[One, int]: ...
@overload
def by_type(x: list[T]) -> tuple[T, int]: ...
@overload
def by_type(x: int) -> tuple[One, int]: ...


# One of the types takes the arguments: the value may be of this type
def fits_one():
    both()[1].take(1)
    both()[1].take(1, 2)
    swapped()[1].take(1)
    swapped()[1].take(1, 2)
    boxes()[0].take(1)
    boxes()[0].take(1, 2)
    value = both()
    value[1].take(1)
    value[1].take(1, 2)
    box = boxes()
    box[0].take(1, 2)
    index, item = both()
    item.take(1)
    item.take(1, 2)


# No type takes them
def fits_none():
    both()[1].take()  # OLS01007
    both()[1].none(1)  # OLS01007
    swapped()[1].none(1)  # OLS01007
    same()[1].take()  # OLS01007
    optional()[1].take()  # OLS01007
    longer()[1].take()  # OLS01007
    longer()[2].take(1)  # OLS01007
    value = both()
    value[1].none(1)  # OLS01007
    index, item = both()
    item.none(1)  # OLS01007


# The values of a loop are of one of the types
def loops():
    for one in list_or_none()[1]:
        one.take()  # OLS01007
    for item in lists()[1]:
        item.take(1)
        item.take(1, 2)
        item.none(1)  # OLS01007
    for value in list_or_any()[1]:
        value.take()


# An empty tuple gives no item, one of unknown items may give any
def without_items():
    empty()[1].take()  # OLS01007
    bare()[1].take()
    string()[1].split(",")


def unknown_pair(ok, unknown):
    if not ok:
        return None, None
    return unknown.compute(), 1


# `None` is not all that the value may be
def unknown_value(ok, unknown):
    first, second = unknown_pair(ok, unknown)
    (first or One()).take()
    (unknown_pair(ok, unknown)[0] or One()).take()


# The items of a literal are what it holds at first: a call on one is not judged
def literals(ok):
    one = {"k": One()}
    two = {"k": Two()}
    (one if ok else two)["k"].take(1)
    (one if ok else two)["k"].take()


# nor on one of several types: the code puts others there later
def changed_literals(ok, unknown):
    values = {"a": both()[1]}
    values["a"] = Third()
    values["a"].none(1)
    values.get("a").none(1)
    values.pop("a").none(1)
    values.setdefault("a", Third()).none(1)
    (values["a"] or One()).none(1)
    (One() or values["a"]).none(1)
    (values["a"] if ok else One()).none(1)
    (one_or_two() or values["a"]).none(1)
    (values["a"] or one_or_two()).none(1)
    (values["a"], 1)[0].none(1)
    [values["a"]][0].none(1)
    value = values["a"]
    value.none(1)
    updated = {"a": both()[1]}
    updated.update(unknown.values)
    updated["b"].none(1)
    items = [both()[1]]
    items.append(Third())
    items[1].none(1)
    items[1:][0].none(1)
    items.pop().none(1)
    next(iter(items)).none(1)
    list(items)[1].none(1)
    max(items).none(1)
    unique = {both()[1]}
    unique.add(Third())
    unique.pop().none(1)
    nested = {"a": {"b": both()[1]}}
    nested["a"]["b"] = Third()
    nested["a"]["b"].none(1)
    whole = {"a": both()}
    whole["a"] = (1, Third())
    whole["a"][1].none(1)
    index, item = whole["a"]
    item.none(1)
    objects = [One(), Two()]
    objects.append(Third())
    objects[2].none(1)
    copied = [One(), Two()][:]
    copied.append(Third())
    copied[2].none(1)


# Nothing changes a literal whose item is read where it is written, nor a tuple
def literals_in_place():
    [One(), Two()][0].none(1)  # OLS01007
    {"a": One(), "b": Two()}["a"].none(1)  # OLS01007
    [both()[1]][0].none(1)  # OLS01007
    [One(), Two()][0].take(1, 2)
    [any_or_one()[1]][0].none(1)
    pair = (both()[1], 1)
    pair[0].none(1)  # OLS01007


# An overload that does not take the arguments gives no type; one that may take them does
def overloads(text: str, unknown):
    os.path.splitext(text)[0].split(1, 2, 3)  # OLS01007
    whole = os.path.splitext(text)
    whole[0].split(1, 2, 3)  # OLS01007
    text_or_list()[0].split(1, 2, 3)  # OLS01007
    os.path.splitext(unknown.path)[0].split(1, 2, 3)
    by_type(unknown)[0].none(1)
    by_type(unknown.items)[0].none(1)
    one_or_given(unknown)[0].none(1)
    one_or_given(unknown.item)[0].none(1)
    given_or_one(unknown)[0].none(1)


# A declared type says what the literal may hold later: an object of a subclass too, whose methods may take other arguments
def declared_literals():
    single: dict[str, One] = {"a": One()}
    single["a"].take()
    single.get("a").take()
    several: dict[str, One | Two] = {"a": One(), "b": Two()}
    several["a"].none(1)
    several.pop("a").none(1)
    listed: list[One] = [One()]
    listed[0].take()
    nested: dict[str, list[One]] = {"a": [One()]}
    nested["a"][0].take()
    bare: dict = {"a": One(), "b": Two()}
    bare["a"].none(1)
    several.get("a").none(1)
    nested.get("a")[0].take()
    pairs: dict[str, tuple[One, int]] = {"a": (One(), 1)}
    pairs["a"][0].take()  # OLS01007
    dicts: dict[str, dict[str, One | Two]] = {"a": {"b": One(), "c": Two()}}
    dicts["a"]["b"].none(1)
    mapping: Mapping[str, One] = {"a": One()}
    mapping.get("a").take()
    optional_list: Optional[list[One]] = [One()]
    optional_list[0].take()
    optional_item: dict[str, One | None] = {"a": One(), "b": None}
    optional_item["a"].take()
    fixed: tuple[list[One], int] = ([One()], 1)
    fixed[0][0].take()


class SubOne(One): ...


class Changed(One):
    def none(self, a=None): ...
    def own(self): ...


class OtherChanged(One):
    def own(self, a): ...


class Movie(TypedDict, total=False):
    one: One
    third: Third
    anything: Any
    rows: list


AnyRows = list[Any]


# One that says nothing of the items, or says it with a wider type: the literal is only what is there at first
def declared_wider_than_the_literal(ok):
    of_any: dict[str, Any] = {"a": One()}
    of_any["b"] = Third()
    of_any["b"].none(1)
    of_any.get("b").none(1)
    of_any.pop("b").none(1)
    of_any.setdefault("c", Third()).none(1)
    for value in of_any.values():
        value.none(1)
    for key, value in of_any.items():
        value.none(1)
    (of_any.get("b") or of_any["b"]).none(1)
    of_several: dict[str, Any] = {"a": One(), "b": Two()}
    of_several.get("c").none(1)
    rows: list[Any] = [One()]
    rows.append(Third())
    rows[1].none(1)
    rows[1:][0].none(1)
    rows.pop().none(1)
    aliased: AnyRows = [One(), Two()]
    aliased.pop().none(1)
    for one in aliased[1:]:
        one.none(1)
    unique: set[Any] = {One()}
    unique.pop().none(1)
    sequence: Sequence[Any] = [One()]
    sequence[0].none(1)
    iterable: Iterable[Any] = [One()]
    for one in iterable:
        one.none(1)
    optional_dict: Optional[dict[str, Any]] = {"a": One()}
    optional_dict.get("b").none(1)
    final: Final[dict[str, Any]] = {"a": One()}
    final.get("b").none(1)
    built: dict[str, Any] = dict({"a": One()})
    built.get("b").none(1)
    chosen: dict[str, Any] = {"a": One()} if ok else {"b": Two()}
    chosen.get("c").none(1)
    generated: dict[str, Any] = {key: One() for key in "ab"}
    generated.get("c").none(1)
    groups: dict[str, list] = {"a": [One()]}
    groups["a"].append(Third())
    groups["a"][1].none(1)
    groups["a"].pop().none(1)
    for one in groups["a"][1:]:
        one.none(1)
    two: dict[str, list] = {"a": [One(), Two()]}
    two["a"][2].none(1)
    two["a"].pop().none(1)
    mix: dict[str, dict] = {"a": {"b": One()}}
    mix["a"]["c"].none(1)
    mix["a"].get("c").none(1)
    deep: dict[str, dict[str, Any]] = {"a": {"b": One(), "c": Two()}}
    deep.get("a").get("d").none(1)
    tuples: list[tuple] = [("a", One())]
    tuples[1][1].none(1)
    tuples.pop()[1].none(1)
    of_objects: dict[str, tuple[object, int]] = {"a": (One(), 1)}
    of_objects["b"][0].none(1)
    fixed: tuple[list, int] = ([One()], 1)
    fixed[0].pop().none(1)
    objects: list[object] = [One()]
    objects[1].none(1)
    objects.pop().none(1)
    one_or_object: dict[str, One | object] = {"a": One()}
    one_or_object["b"].none(1)
    one_or_object.get("b").none(1)
    missing: dict[str, "Missing"] = {"a": One()}
    missing["b"].none(1)
    missing.get("b").none(1)
    one_or_missing: dict[str, "One | Missing"] = {"a": One()}
    one_or_missing.get("b").none(1)
    one_or_third: dict[str, One | Third] = {"a": One()}
    one_or_third["b"].none(1)
    one_or_third.get("b").none(1)
    two_dicts: dict[str, One] | dict[str, Third] = {"a": One()}
    two_dicts.get("b").none(1)
    lists: dict[str, list[One] | list[Any]] = {"a": [One()]}
    lists["a"].pop().none(1)
    # a list now, another sequence may be there later
    sequences: dict[str, Sequence[One]] = {"a": [One()]}
    sequences["a"].pop(1, 2, 3)


def declared_type_variable(given: T):
    of_variable: dict[str, T] = {"a": One()}
    of_variable["b"].none(1)
    of_variable.get("b").none(1)


# a value of a subclass: another one may be there later, `own` and `none` are not those of the declared class
def declared_base_class():
    base: dict[str, One] = {"a": Changed()}
    base["b"] = OtherChanged()
    base["b"].own(1)
    base.get("b").own(1)
    base.pop("b").own(1)
    base.get("a").none(1)
    listed: list[One] = [One(), Changed()]
    listed[1].own(1)
    listed.pop().own(1)


def declared_typed_dict():
    movie: Movie = {"one": One(), "rows": [One()]}
    movie["one"].take()  # OLS01007
    movie.get("one").take()  # OLS01007
    movie["third"].none()  # OLS01007
    movie["third"].none(1)
    movie.get("third").none(1)
    movie.pop("third").none(1)
    movie.setdefault("third", Third()).none(1)
    movie.get("anything").none(1)
    movie["rows"][1].none(1)
    movie.get("rows")[1].none(1)
    for value in movie.values():
        value.none(1)
    movies: list[Movie] = [{"one": One(), "rows": [One()]}]
    movies[0]["one"].take()
    movies[0].get("one").take()
    movies[0].get("third").none(1)
    movies[0]["rows"].pop().none(1)


CHANGED_LATER: dict[str, Any] = {"a": One()}


class DeclaredInClass:
    of_any: dict[str, Any] = {"a": One()}
    groups: dict[str, list] = {"a": [One()]}

    def read(self):
        CHANGED_LATER.get("b").none(1)
        self.of_any.get("b").none(1)
        self.groups["a"][1].none(1)


class DeclaredAttributes:
    def __init__(self, given: dict[str, One]):
        self.items: dict[str, One] = {}
        self.given = given
        self.other = given

    def fill(self):
        self.items = {"a": SubOne()}
        self.given = {"a": One()}
        self.other = {"a": Two()}

    def read(self):
        self.items["a"].take()
        self.given["a"].take()
        self.other["a"].take()


class Declared:
    def __init__(self):
        self.items = {}
        self.pair = ()
        self.empty = (None, None)

    def fill(self, items: dict[str, One], unknown):
        self.items = items
        self.pair = same()
        self.empty = unknown.compute()

    def read(self):
        self.items["k"].take()  # OLS01007
        self.pair[1].take()  # OLS01007
        (self.empty[0] or One()).take()


class Plain:
    def apply(self): return self


class Limited(Plain):
    def apply(self, limit=None): return self


class Other:
    def apply(self): return self


class Step(TypedDict, total=False):
    rule: Plain
    rules: list[Plain]
    either: Plain | Other


RULES: dict[str, Plain] = {"a": Plain()}


# An object of a subclass, whose method takes one argument more, may be put in the literal after it is written
def declared_subclass_later(name, ok, given: dict[str, Plain]):
    Plain().apply(1)  # OLS01007
    rules: dict[str, Plain] = {"a": Plain()}
    rules["b"] = Limited()
    rules["b"].apply(1)
    rules[name].apply(1)
    if isinstance(rules["b"], Limited):
        rules["b"].apply(1)
    rules.get("b").apply(1)
    rules.pop("b").apply(1)
    rules.setdefault("c", Limited()).apply(1)
    same = rules
    same["b"].apply(1)
    rule = rules["b"]
    rule.apply(1)
    [rules["b"]][0].apply(1)
    list(rules.values())[0].apply(1)
    RULES["b"].apply(1)
    listed: list[Plain] = [Plain()]
    listed.append(Limited())
    listed[-1].apply(1)
    listed[1:][0].apply(1)
    listed.pop().apply(1)
    first, *rest = listed
    first.apply(1)
    unique: set[Plain] = {Plain()}
    unique.pop().apply(1)
    mapping: Mapping[str, Plain] = {"a": Plain()}
    mapping["a"].apply(1)
    optional: Optional[dict[str, Plain]] = {"a": Plain()}
    optional["b"].apply(1)
    final: Final[dict[str, Plain]] = {"a": Plain()}
    final["b"].apply(1)
    or_none: dict[str, Plain | None] = {"a": Plain(), "b": None}
    or_none["a"].apply(1)
    either: dict[str, Plain | Other] = {"a": Plain(), "b": Other()}
    either["a"].apply(1)
    chosen: dict[str, Plain] = {"a": Plain()} if ok else {"b": Plain()}
    chosen["b"].apply(1)
    nested: dict[str, list[Plain]] = {"a": [Plain()]}
    nested["a"].append(Limited())
    nested["a"][1].apply(1)
    nested["a"].pop().apply(1)
    nested.get("a")[1].apply(1)
    for one in nested["a"]:
        one.apply(1)
    dicts: dict[str, dict[str, Plain]] = {"a": {"b": Plain()}}
    dicts["a"].get("c").apply(1)


# or in the dict of a `TypedDict`
def declared_typed_dict_later(given: Step):
    step: Step = {"rule": Plain()}
    step["rule"] = Limited()
    step.get("rule").apply(1)
    step.pop("rule").apply(1)
    lists: Step = {"rule": Plain(), "rules": [Plain()]}
    lists.get("rules")[0].apply(1)
    empty: Step = {}
    empty.get("rule").apply(1)
    steps: list[Step] = [{"rule": Plain()}]
    steps[0]["rule"] = Limited()
    steps[0]["rule"].apply(1)
    steps[0].get("rule").apply(1)
    steps[0]["either"].apply(1)
    steps[0]["rules"][0].apply(1)
    steps[0].get("rules").pop().apply(1)
    for one in steps:
        one["rule"].apply(1)
    steps.pop()["rule"].apply(1)
    by_name: dict[str, Step] = {"a": {"rule": Plain()}}
    by_name["a"]["rule"].apply(1)
    fixed: tuple[Step, int] = ({"rule": Plain()}, 1)
    fixed[0]["rule"].apply(1)
    given["rule"].apply(1)  # OLS01007
    given.get("rule").apply(1)  # OLS01007


class Engine:
    rules: dict[str, Plain] = {"a": Plain()}
    steps: list[Step] = [{"rule": Plain()}]

    # written before the declared value or after it
    def fill(self):
        self.early = {"a": Plain()}
        self.early_lists = {"a": [Plain()]}

    def __init__(self, given: dict[str, Plain]):
        self.early = given
        self.early_lists: dict[str, list[Plain]] = {}
        self.late = given
        self.only_given = given

    def fill_late(self):
        self.late = {"a": Plain()}

    def run(self):
        self.rules["b"] = Limited()
        self.rules["b"].apply(1)
        self.rules.get("b").apply(1)
        self.steps[0]["rule"].apply(1)
        self.early["b"].apply(1)
        self.early_lists["a"][0].apply(1)
        self.early_lists["a"].pop().apply(1)
        self.late["b"].apply(1)
        self.only_given["b"].apply(1)  # OLS01007


from missing_library import Missing  # OLS02001
from missing_library import missing  # OLS02001


class Extended(Missing): ...


class Keyed(list): ...


# `Third` has no `take`: a wrong call on the item of these functions is one on `One`, as long as nothing else may be there
def given_whole(ok, given):
    if ok:
        return Third(), 1
    if given:
        return given
    return One(), 1


def default_whole(ok, given=None):
    if ok:
        return Third(), 1
    if given:
        return given
    return One(), 1


def default_tuple(ok, given=(1, 2)):
    if ok:
        return Third(), 1
    if given:
        return given
    return One(), 1


def default_alias(ok, given=None):
    if ok:
        return Third(), 1
    other = given
    if other:
        return other
    return One(), 1


def given_all(ok, *given):
    if ok:
        return Third(), 1
    if given:
        return given
    return One(), 1


def given_by_name(ok, **given):
    if ok:
        return {"k": Third()}
    if given:
        return given
    return {"k": One()}


def computed_first(ok, given):
    if given:
        return given.compute()
    if ok:
        return Third(), 1
    return One(), 1


def computed(ok, given):
    if ok:
        return Third(), 1
    if given:
        return given.compute()
    return One(), 1


def computed_last(ok, given):
    if ok:
        return Third(), 1
    if given:
        return One(), 1
    return given["k"]


def computed_missing(ok, given):
    if ok:
        return Third(), 1
    if given:
        return missing()
    return One(), 1


def list_of_given(ok, given):
    if ok:
        return Third(), 1
    if given:
        return [given, 1]
    return One(), 1


def list_filled(ok, given):
    if ok:
        return [Third()]
    rows = []
    for row in given:
        rows.append(row)
    if rows:
        return rows
    return [One()]


async def computed_later(ok, given):
    if ok:
        return Third(), 1
    if given:
        return given.compute()
    return One(), 1


def through_default(ok, given=None):
    return default_whole(ok, given)


def through_computed(ok, given):
    return computed(ok, given)


def item_through_default(ok, given=None):
    return default_whole(ok, given)[0]


def computed_lists(ok, given):
    if ok:
        return [Third()], 1
    if given:
        return given.compute()
    return [One()], 1


def third_or_one() -> tuple[Third, int] | tuple[One, int]: ...
def third_or_missing() -> tuple[Third, int] | Missing | tuple[One, int]: ...
def third_or_extended() -> tuple[Third, int] | Extended | tuple[One, int]: ...
def third_or_object() -> tuple[Third, int] | object | tuple[One, int]: ...
def third_or_list() -> tuple[Third, int] | list | tuple[One, int]: ...
def third_or_dict() -> dict[str, Third] | dict | dict[str, One]: ...
def third_or_variable(x: T) -> tuple[Third, int] | T | tuple[One, int]: ...
def third_or_missing_inside() -> tuple[tuple[Third, int] | Missing | tuple[One, int], int]: ...
def object_or_one() -> tuple[object, int] | tuple[One, str]: ...
def one_or_object() -> tuple[One, str] | tuple[object, int]: ...
def object_lists() -> tuple[list[object], int] | tuple[list[One], str]: ...
def list_of_object() -> list[object] | list[One]: ...


# One whole type is not known: the item may be of any
def unknown_alternative(ok, given, default=None):
    given_whole(ok, given)[0].take(1, 2)
    given_whole(ok, given)[-2].take(1, 2)
    given_whole(ok, given)[ok].take(1, 2)
    default_whole(ok, given)[0].take(1, 2)
    default_tuple(ok, given)[0].take(1, 2)
    default_alias(ok, given)[0].take(1, 2)
    given_all(ok, given)[0].take(1, 2)
    given_by_name(ok, k=given)["k"].take(1, 2)
    computed_first(ok, given)[0].take(1, 2)
    computed(ok, given)[0].take(1, 2)
    computed_last(ok, given)[0].take(1, 2)
    computed_missing(ok, given)[0].take(1, 2)
    list_of_given(ok, given)[0].take(1, 2)
    list_filled(ok, given)[0].take(1, 2)
    through_default(ok, given)[0].take(1, 2)
    through_computed(ok, given)[0].take(1, 2)
    item_through_default(ok, given).take(1, 2)
    whole = computed(ok, given)
    whole[0].take(1, 2)
    whole = default_whole(ok, given)
    whole[0].take(1, 2)
    third_or_missing()[0].take(1, 2)
    third_or_extended()[0].take(1, 2)
    third_or_object()[0].take(1, 2)
    third_or_list()[0].take(1, 2)
    third_or_dict()["k"].take(1, 2)
    third_or_variable(given)[0].take(1, 2)
    third_or_missing_inside()[0][0].take(1, 2)
    (given if ok else third_or_one())[0].take(1, 2)
    (default if ok else third_or_one())[0].take(1, 2)
    (missing() if ok else third_or_one())[0].take(1, 2)
    (third_or_one() if ok else given.compute())[0].take(1, 2)
    for one in computed_lists(ok, given)[0]:
        one.take(1, 2)
    [one.take(1, 2) for one in computed_lists(ok, given)[0]]
    computed_lists(ok, given)[0].pop().take(1, 2)
    computed_lists(ok, given)[0][0].take(1, 2)
    sorted(computed_lists(ok, given)[0], key=lambda one: one.take(1, 2))


async def unknown_alternative_awaited(ok, given):
    (await computed_later(ok, given))[0].take(1, 2)


# `object` says as little of an item
def object_alternative():
    object_or_one()[0].take(1, 2)
    one_or_object()[0].take(1, 2)
    whole = object_or_one()
    whole[0].take(1, 2)
    first, second = object_or_one()
    first.take(1, 2)
    list_of_object()[0].take(1, 2)
    object_lists()[0][0].take(1, 2)
    for one in object_lists()[0]:
        one.take(1, 2)


def none_whole(ok, given):
    if ok:
        return Third(), 1
    if given:
        return None
    return One(), 1


def nothing_whole(ok, given):
    if ok:
        return Third(), 1
    if given:
        return
    return One(), 1


def false_whole(ok, given):
    if ok:
        return Third(), 1
    if given:
        return False
    return One(), 1


def empty_whole(ok, given):
    if ok:
        return Third(), 1
    if given:
        return []
    return One(), 1


def declared_whole(ok, given: tuple[One, int]):
    if ok:
        return Third(), 1
    if given:
        return given
    return One(), 1


def third_none_one() -> tuple[Third, int] | None | tuple[One, int]: ...
def third_int_one() -> tuple[Third, int] | int | tuple[One, int]: ...
def third_plain_one() -> tuple[Third, int] | Two | tuple[One, int]: ...


# What has no items leaves the others: they are known
def known_alternatives(ok, given):
    third_or_one()[0].take(1, 2)  # OLS01007
    none_whole(ok, given)[0].take(1, 2)  # OLS01007
    nothing_whole(ok, given)[0].take(1, 2)  # OLS01007
    false_whole(ok, given)[0].take(1, 2)  # OLS01007
    empty_whole(ok, given)[0].take(1, 2)  # OLS01007
    declared_whole(ok, given)[0].take(1, 2)  # OLS01007
    third_none_one()[0].take(1, 2)  # OLS01007
    third_int_one()[0].take(1, 2)  # OLS01007
    third_plain_one()[0].take(1, 2)  # OLS01007
    (() if ok else third_or_one())[0].take(1, 2)  # OLS01007
    (None if ok else third_or_one())[0].take(1, 2)  # OLS01007


# a key is one of the mapping
def by_key() -> dict[str, One] | list[Two]: ...
def by_key_last() -> list[Two] | dict[str, One]: ...
def by_key_or_keyed() -> dict[str, One] | Keyed: ...


def key_of_a_mapping():
    by_key()["k"].take(1, 2)  # OLS01007
    by_key_last()["k"].take(1, 2)  # OLS01007
    by_key_or_keyed()["k"].take(1, 2)


class UnknownAttributes:
    def __init__(self):
        self.pair = (Third(), 1)
        self.default = (Third(), 1)
        self.missing = (Third(), 1)
        self.annotated = (Third(), 1)
        self.known = (Third(), 1)
        self.table = {}

    def give(self, pair, table, default=None, annotated: tuple[One, int] = None):
        self.pair = pair
        self.default = default
        self.missing = missing()
        self.annotated = annotated
        self.table = {"k": table}

    def fill(self, table: dict[str, One]):
        self.pair = (One(), 1)
        self.default = (One(), 1)
        self.missing = (One(), 1)
        self.known = (One(), 1)
        self.table = table

    def read(self):
        self.pair[0].take(1, 2)
        self.default[0].take(1, 2)
        self.missing[0].take(1, 2)
        self.annotated[0].take(1, 2)  # OLS01007
        self.known[0].take(1, 2)  # OLS01007
        self.table["k"].take(1, 2)  # OLS01007


# The types of the members of a value that is one of several types
class First:
    value: One = One()
    same: One = One()
    items: list[One]

    def __init__(self):
        self.own = One()

    @property
    def prop(self) -> One: ...
    def give(self) -> One: ...


class Second:
    value: Two = Two()
    same: One = One()
    items: list[Two]

    def __init__(self):
        self.own = Two()

    @property
    def prop(self) -> Two: ...
    def give(self) -> Two: ...


def holders() -> tuple[First, int] | tuple[Second, int]: ...
def holder() -> First | Second: ...
def dicts() -> dict[str, One] | dict[str, Two]: ...
def classes() -> tuple[type[One], int] | tuple[type[Two], int]: ...
def optional_item() -> tuple[Optional[One], int] | tuple[Two, int]: ...
def returned(): return both()[1]


def holders_without_annotation(ok):
    if ok:
        return First(), 1
    return Second(), 1


# The value given to a name first
def given_to_a_name(ok):
    item = both()[1]
    item.take(1)
    item.take(1, 2)
    item.take()  # OLS01007
    other = item
    other.take(1)
    other.none(1)  # OLS01007
    chosen = both()[1] if ok else swapped()[1]
    chosen.take(1)
    chosen.none(1)  # OLS01007
    whole = one_or_two()
    whole.take(1)
    whole.none(1)  # OLS01007
    maybe = optional_item()[0]
    maybe.take(1)
    maybe.none(1)  # OLS01007
    result = returned()
    result.take(1)
    result.none(1)  # OLS01007
    returned().take(1)
    returned().none(1)  # OLS01007
    nested = lists()[1][0]
    nested.take(1)
    nested.none(1)  # OLS01007
    for one in lists()[1]:
        one.take(1)
        one.none(1)  # OLS01007
    [one.take(1) for one in lists()[1]]
    [one.none(1) for one in lists()[1]]  # OLS01007
    sorted(lists()[1], key=lambda one: one.take(1))


def narrowed(ok):
    item = both()[1]
    if isinstance(item, One):
        item.take(1, 2)  # OLS01007
    elif ok:
        return
    item.take(1)
    item.none(1)  # OLS01007


def given_parameter(item: One | Two, either: type[One] | type[Two]):
    item.take(1)
    item.none(1)  # OLS01007
    either().take(1)


def members(ok):
    value = holders()[0].value
    value.take(1)
    value.none(1)  # OLS01007
    own = holders()[0].own
    own.take(1)
    own.none(1)  # OLS01007
    prop = holders()[0].prop
    prop.take(1)
    given = holders()[0].give()
    given.take(1)
    given.none(1)  # OLS01007
    same = holders()[0].same
    same.take()  # OLS01007
    first = holders()[0]
    of_first = first.value
    of_first.take(1)
    of_first.none(1)  # OLS01007
    of_property = first.prop
    of_property.take(1)
    for one in first.items:
        one.take(1)
        one.none(1)  # OLS01007
    whole = holder()
    of_whole = whole.value
    of_whole.take(1)
    of_whole.none(1)  # OLS01007
    inferred = holders_without_annotation(ok)[0].value
    inferred.take(1)
    inferred.none(1)  # OLS01007
    listed = [First(), Second()]
    of_listed = listed[0].value
    of_listed.take(1)
    of_listed.none(1)  # OLS01007
    single = {"a": First()}
    of_single = single["a"].value
    of_single.take()  # OLS01007


# The same class with other type arguments (`list[One] | list[Two]`), what its methods give
def methods_of_containers():
    lists()[1].pop().take(1)
    lists()[1].pop().none(1)  # OLS01007
    popped = lists()[1].pop()
    popped.take(1)
    popped.none(1)  # OLS01007
    lists()[1].copy()[0].take(1)
    copied = lists()[1].copy()[0]
    copied.take(1)
    dicts().get("a").take(1)
    dicts().get("a").none(1)  # OLS01007
    dicts().pop("a").take(1)
    value = dicts()["a"]
    value.take(1)
    value.none(1)  # OLS01007


def callables() -> tuple[Callable[[], One], int] | tuple[Callable[[], Two], int]: ...


def instances_of_classes():
    callables()[0]().take(1)
    called = callables()[0]()
    called.take(1)
    called.none(1)  # OLS01007
    classes()[0]().take(1)
    classes()[0]().none(1)  # OLS01007
    made = classes()[0]()
    made.take(1)
    made.none(1)  # OLS01007
    klass = classes()[0]
    klass().take(1)
    by_name = {"a": One, "b": Two}
    by_name["a"]().take(1)


class HoldsAnItem:
    def __init__(self):
        self.item = both()[1]
        self.step = LATER[0]["rule"]

    def read(self):
        self.item.take(1)
        self.item.none(1)  # OLS01007
        self.step.apply(1)


LATER: list[Step] = [{"rule": Plain()}]


# an object of a subclass in the place of a declared field, whatever name the class has here
def later_given_to_a_name():
    rule = LATER[0]["rule"]
    rule.apply(1)
    step: Step = {"rule": Limited()}
    rule = step.get("rule")
    rule.apply(1)
    both_or_later: dict[str, One | Two] = {"a": SubOne()}
    both_or_later["b"].none(1)
    pairs: dict[str, tuple[One, int]] = {"a": (One(), 1)}
    pair = pairs["a"]
    pair[0].take()  # OLS01007
    listed: list[tuple[One, int]] = [(One(), 1)]
    listed[0][0].take()  # OLS01007
    changed: list[tuple[One, int]] = [(Changed(), 1)]
    changed[0][0].none(1)
