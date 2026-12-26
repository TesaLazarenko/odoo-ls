import ntpath
import os
from typing import Any, Dict, Generic, List, Literal, NamedTuple, Optional, Sequence, Tuple, TypedDict, TypeVar, Union, overload

from missing_library import Missing

T = TypeVar("T")


class Item:
    def only_item(self): ...


class Other:
    def only_other(self): ...


class NoItem: ...


class Untyped:
    def __getitem__(self, index):
        return unknown_function(index)


class Box(Generic[T]):
    def __getitem__(self, index) -> T: ...


class Named(NamedTuple):
    a: int
    b: str


class Typed(TypedDict):
    k: int


def pair() -> tuple[str, int] | tuple[Literal[False], Literal[False]]: ...
def pair_swapped() -> tuple[Literal[False], Literal[False]] | tuple[str, int]: ...
def pair_plain() -> tuple[str, int] | tuple[bool, bool]: ...
def pair_union() -> Union[Tuple[str, int], Tuple[bool, bool]]: ...
def pair_none() -> tuple[str, int] | tuple[None, None]: ...
def none_pair() -> tuple[None, None] | tuple[str, int]: ...
def item_none() -> tuple[str, int | None]: ...
def three() -> tuple[str, int] | tuple[str, bool] | tuple[str, float]: ...
def optional() -> tuple[str, int] | None: ...
def none_first() -> None | tuple[str, int]: ...
def int_or_pair() -> int | tuple[str, int]: ...
def no_item() -> NoItem | tuple[str, int]: ...
def longer() -> tuple[str, int] | tuple[Item, Other, float]: ...
def longer_first() -> tuple[Item, Other, float] | tuple[str, int]: ...
def nested() -> tuple[tuple[str, int], int] | tuple[tuple[Item, Other], int]: ...
def lists() -> list[int] | list[str]: ...
def list_dict() -> list[int] | dict[int, Item]: ...
def dicts() -> dict[str, Item] | dict[str, Other]: ...
def boxes() -> Box[Item] | Box[Other]: ...
def variadic() -> tuple[int, ...] | tuple[str, ...]: ...
def named() -> Named | tuple[Item, Other]: ...
def typed() -> Typed | dict[str, Item]: ...
def bare() -> tuple | tuple[bool, bool]: ...
def any_pair() -> tuple[str, int] | Any: ...
def bare_list() -> list | list[int]: ...
def items() -> tuple[int, Item] | tuple[int, Other]: ...
def bare_item() -> tuple | tuple[int, Item]: ...
def string() -> str | tuple[str, int]: ...
def untyped() -> Untyped | tuple[str, int]: ...
def one() -> tuple[str] | tuple[Item, int]: ...
def any_length() -> tuple[str, ...] | tuple[Item, int]: ...
def empty_tuple() -> tuple[()] | tuple[int, Item]: ...
def empty_tuple_swapped() -> tuple[int, Item] | Tuple[()]: ...
def item() -> tuple[int, Item]: ...
def list_none() -> tuple[int, list[Item]] | tuple[None, None]: ...
def none_list() -> tuple[None, None] | tuple[int, list[Item]]: ...
def list_or_none() -> tuple[int, list[Item] | None]: ...
def list_number() -> tuple[int, list[Item]] | tuple[Literal[False], Literal[False]]: ...
def two_lists() -> tuple[int, list[Item]] | tuple[int, list[Other]]: ...
def two_lists_swapped() -> tuple[int, list[Other]] | tuple[int, list[Item]]: ...
def list_any() -> tuple[int, list[Item]] | tuple[int, Any]: ...
def pairs_none() -> tuple[int, list[tuple[int, Item]]] | tuple[None, None]: ...
def dict_none() -> tuple[int, dict[str, Item]] | tuple[None, None]: ...
def optional_list() -> list[Item] | None: ...
def text_or_list() -> str | list[str]: ...
def bytes_or_list() -> bytes | list[str]: ...
def item_or_given(x: T) -> tuple[Item, int] | tuple[T, int]: ...
def given_or_item(x: T) -> tuple[T, int] | tuple[Item, int]: ...
@overload
def by_type(x: list[T]) -> tuple[T, int]: ...
@overload
def by_type(x: int) -> tuple[Item, int]: ...


def give_nothing():
    return []


def pair_inferred(ok):
    if ok:
        return ("model", 1)
    return (False, False)


def through():
    return pair()[1]


def one_inferred(ok):
    if ok:
        return ("a",)
    return (1, Item())


def none_or_unknown_pair(ok, unknown):
    if not ok:
        return None, None
    return unknown.compute(), 1


def none_or_unknown_value(ok, unknown):
    if not ok:
        return None, None
    return unknown.compute()


def returned_list():
    return list_none()[1]


# known by its default only: the caller may give another value
def default_list(values=None):
    if not values:
        values = list_none()[1]
    return values


def item_or_other(ok):
    if ok:
        return Item(), 1
    return Other(), 1


def item_or_given_whole(ok, given):
    if ok:
        return Item(), 1
    if given:
        return given
    return Other(), 1


def item_or_default_whole(ok, given=None):
    if ok:
        return Item(), 1
    if given:
        return given
    return Other(), 1


def item_or_computed(ok, given):
    if ok:
        return Item(), 1
    if given:
        return given.compute()
    return Other(), 1


def item_or_empty(ok, given):
    if ok:
        return {"k": Item()}
    if given:
        return {}
    return {"k": Other()}


def only_item_or_computed(ok, given):
    if ok:
        return Item(), 1
    return given.compute()


def lists_or_computed(ok, given):
    if ok:
        return [Item()], 1
    if given:
        return given.compute()
    return None, None


def object_or_item() -> tuple[object, int] | tuple[Item, str]: ...
def item_none_other() -> tuple[Item, int] | None | tuple[Other, int]: ...
def item_or_missing() -> tuple[Item, int] | Missing | tuple[Other, int]: ...
def item_list_other() -> tuple[Item, int] | list | tuple[Other, int]: ...
def item_by_key() -> dict[str, Item] | list[Other]: ...
def item_by_key_last() -> list[Other] | dict[str, Item]: ...
def item_by_key_bytes() -> dict[str, Item] | bytes: ...
def item_by_key_sequence() -> dict[str, Item] | Sequence[Other]: ...


class Holder:
    def __init__(self):
        self.empty = {}
        self.literal: dict[str, Item] = {}
        self.literal_first = {"z": 1}
        self.pair = ("a", 1)

    def fill(self, value: dict[str, Item]):
        self.empty = value
        self.literal = {"z": 1}
        self.literal_first = value
        self.pair = (False, False)

    @property
    def prop(self) -> tuple[str, int] | tuple[bool, bool]: ...


class HolderReversed:
    def fill(self, value: dict[str, Item]):
        self.empty = value

    def clear(self):
        self.empty = {}


class TupleHolder:
    def __init__(self):
        self.empty = ()
        self.unknown = (None, None)
        self.known = (None, 1)
        self.only = (None, None)

    def fill(self, unknown):
        self.empty = item()
        self.unknown = unknown.compute()
        self.known = item()

    def first(self):
        return self.unknown[0]

    def unpacked(self):
        first, second = self.unknown
        return first


class TupleHolderReversed:
    def fill(self, unknown):
        self.empty = item()
        self.unknown = unknown.compute()

    def clear(self):
        self.empty = ()
        self.unknown = (None, None)


def check(ok: bool, i: int, holder: Holder, reversed_holder: HolderReversed, tuples: TupleHolder,
          reversed_tuples: TupleHolderReversed, unknown, values=None, path: str = "", raw: bytes = b"",
          texts: list[Other] = []):
    call = pair()
    last = pair()[1]
    first = pair()[0]
    negative = pair()[-1]
    negative_first = pair()[-2]
    swapped = pair_swapped()[1]
    plain = pair_plain()[1]
    union = pair_union()[1]
    none = pair_none()[1]
    none_swapped = none_pair()[1]
    none_item = item_none()[1]
    of_three = three()[1]
    inferred = pair_inferred(ok)[1]
    called = through()
    whole = pair()
    of_whole = whole[1]
    whole_none = pair_none()
    of_whole_none = whole_none[1]
    unpacked, unpacked_last = pair()
    unpacked_none, unpacked_none_last = pair_none()
    unknown_index = pair()[i]
    out_of_all = pair()[5]
    sliced = pair()[0:1]
    sliced_item = pair()[0:1][0]
    of_optional = optional()[1]
    of_none_first = none_first()[1]
    of_int = int_or_pair()[1]
    of_no_item = no_item()[1]
    of_longer = longer()[2]
    of_longer_last = longer()[-1]
    of_longer_first = longer_first()[2]
    of_nested = nested()[0]
    of_nested_item = nested()[0][1]
    of_nested_same = nested()[1]
    of_lists = lists()[0]
    of_lists_slice = lists()[0:1]
    of_list_dict = list_dict()[0]
    of_dicts = dicts()["k"]
    of_boxes = boxes()[0]
    of_variadic = variadic()[0]
    of_named = named()[1]
    of_typed = typed()["k"]
    of_bare = bare()[1]
    of_any = any_pair()[1]
    of_bare_list = bare_list()[0]
    ternary = (pair() if ok else optional())[1]
    either = (optional() or pair())[1]
    empty = holder.empty["k"]
    empty_last = reversed_holder.empty["k"]
    literal = holder.literal["k"]
    literal_first = holder.literal_first["k"]
    attribute = holder.pair[1]
    prop = holder.prop[1]
    members = items()[1]
    of_bare_last = bare_item()[1]
    of_str = string()[1]
    of_untyped_getitem = untyped()[1]
    of_one = one()[1]
    of_one_last = one()[-1]
    of_one_inferred = one_inferred(ok)[1]
    of_any_length = any_length()[1]
    of_empty = empty_tuple()[1]
    of_empty_swapped = empty_tuple_swapped()[1]
    of_empty_negative = empty_tuple()[-1]
    of_empty_unknown_index = empty_tuple()[i]
    whole_empty = empty_tuple()
    of_empty_whole = whole_empty[1]
    of_empty_literal = (item() if ok else ())[1]
    of_empty_attribute = tuples.empty[1]
    of_empty_attribute_last = reversed_tuples.empty[1]
    empty_alone = ()[0]
    empty_shown = ()
    filled = ()
    filled += (Item(),)
    of_filled = (filled if ok else item())[1]
    none_or_unknown = tuples.unknown[0]
    none_or_unknown_last = reversed_tuples.unknown[0]
    none_or_unknown_returned = tuples.first()
    none_or_unknown_unpacked = tuples.unpacked()
    none_or_known = tuples.known[0]
    none_or_unknown_item = none_or_unknown_pair(ok, unknown)[0]
    unpacked_unknown, unpacked_number = none_or_unknown_pair(ok, unknown)
    none_or_unknown_call = none_or_unknown_value(ok, unknown)[0]
    none_only = tuples.only[0]
    for x in list_none()[1]:
        loop_none = x
    for x in none_list()[1]:
        loop_none_first = x
    list_value = none_list()[1]
    for x in list_value:
        loop_variable = x
    unpacked_index, unpacked_list = none_list()
    for x in unpacked_list:
        loop_unpacked = x
    for x in list_or_none()[1]:
        loop_one_type = x
    for x in list_number()[1]:
        loop_number = x
    for x in two_lists()[1]:
        loop_two = x
    for x in two_lists_swapped()[1]:
        loop_two_swapped = x
    for x in list_any()[1]:
        loop_any = x
    for n, x in pairs_none()[1]:
        loop_pairs = x
    for x in returned_list():
        loop_returned = x
    for x in optional_list():
        loop_optional = x
    for x in default_list([1]):
        loop_default_call = x
    if ok:
        values = list_none()[1]
    for x in values:
        loop_default = x
    comprehension = [x for x in list_value]
    dict_comprehension = {x: 1 for x in list_value}
    added = list_value + list_value
    number = pair_none()[1] + 1
    number_right = 1 + pair_none()[1]
    mapping = dict_none()[1]
    unpacked_mapping = {**mapping}
    list_first = list_none()[1]
    head, *rest = list_first
    _, *rest_none_first = list_value
    by_key = sorted(list_value, key=lambda x: x.only_item())
    form_optional = Optional[Item]
    form_list = List[Item]
    form_dict = Dict[str, Item]
    path_call = os.path.splitext(path)
    path_root = os.path.splitext(path)[0]
    path_whole = path_call[0]
    path_unpacked, path_extension = os.path.splitext(path)
    path_name = os.path.split(path)[1]
    path_drive = os.path.splitdrive(path)[0]
    path_windows = ntpath.splitext(path)[0]
    path_raw = os.path.splitext(raw)[0]
    path_unknown = os.path.splitext(unknown.path)[0]
    given_unknown = given_or_item(unknown.item)[0]
    given_unknown_last = item_or_given(unknown.item)[0]
    given_parameter = given_or_item(unknown)[0]
    given_parameter_last = item_or_given(unknown)[0]
    given_known = given_or_item(1)[0]
    overload_unknown = by_type(unknown.items)[0]
    overload_of_list = by_type(texts)[0]
    of_text = text_or_list()[0]
    of_text_slice = text_or_list()[:1]
    of_bytes = bytes_or_list()[0]
    in_literal = {"a": items()[1]}["a"]
    any_values: dict[str, Any] = {"a": Item()}
    declared_any = any_values["a"]
    declared_any_get = any_values.get("a")
    any_list: list[object] = [Item()]
    declared_object = any_list[0]
    lists: dict[str, list] = {"a": [Item()]}
    declared_list = lists["a"]
    declared_list_item = lists["a"][0]
    same_values: dict[str, Item] = {"a": Item()}
    declared_same = same_values["a"]
    declared_dict: Typed = {"k": 1}
    declared_dict_get = declared_dict.get("k")
    several_values: dict[str, Item | Other] = {"a": Item(), "b": Other()}
    declared_several = several_values["a"]
    nested_values: dict[str, list[Item]] = {"a": [Item()]}
    declared_nested = nested_values["a"][0]
    dict_list: list[Typed] = [{"k": 1}]
    declared_dict_item = dict_list[0]
    declared_dict_field = dict_list[0]["k"]
    declared_dict_field_get = dict_list[0].get("k")
    beside_nothing = item_or_other(ok)[0]
    beside_given = item_or_given_whole(ok, unknown)[0]
    beside_default = item_or_default_whole(ok, unknown)[0]
    beside_computed = item_or_computed(ok, unknown)[0]
    beside_empty = item_or_empty(ok, unknown)["k"]
    whole_computed = item_or_computed(ok, unknown)
    beside_computed_whole = whole_computed[0]
    beside_missing = item_or_missing()[0]
    beside_list = item_list_other()[0]
    beside_none = item_none_other()[0]
    one_beside_computed = only_item_or_computed(ok, unknown)[0]
    beside_ternary = (unknown.compute() if ok else item_or_other(ok))[0]
    none_beside_computed = lists_or_computed(ok, unknown)[0]
    beside_object = object_or_item()[0]
    key_first = item_by_key()["k"]
    key_last = item_by_key_last()["k"]
    key_bytes = item_by_key_bytes()["k"]
    key_sequence = item_by_key_sequence()["k"]
    key_number = item_by_key()[0]
    key_slice = item_by_key()[:1]
    several_values_item = {"a": True, "b": 1, "c": "x", "d": pair_plain()[1]}
    several_values_read = several_values_item["a"]
    several_items = [Item(), Other(), 1, item_or_other(ok)[0]]
    values_empty = {"a": (), "b": tuple(unknown), "c": 1, "d": "x", "e": True}
    values_empty_read = values_empty["d"]
    values_given_empty = {"a": give_nothing(), "b": [], "c": 1, "d": "x", "e": True}
    plain_item = Item() if ok else Other()
    values_nested = [(item_or_other(ok)[0], 1), (plain_item, 1), 1, "x", True]
    values_declared = {"a": any_values, "b": {"b": 1}, "c": 1, "d": "x"}
    too_many_items = [Item(), Other(), 1, "x", 1.5, item_or_other(ok)[0]]
    items()[1].only
