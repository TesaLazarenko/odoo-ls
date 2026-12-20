from __future__ import annotations

from datetime import date
import typing
from typing import Annotated, Callable


def f_later(x) -> Later:
    ...


def f_param(value: Later):
    value.need()  # OLS01007


def f_kwonly(*, value: Later):
    value.need()  # OLS01007


def f_star(*args: Later, **kwargs: Later):
    args[0].need()  # OLS01007
    kwargs["x"].need()  # OLS01007


var_later: Later
quoted_var: "Later"


def f_list() -> list[Later]:
    ...


def f_dict() -> dict[str, Later]:
    ...


def f_tuple() -> tuple[int, Later]:
    ...


def f_callable() -> Callable[..., Later]:
    ...


def f_union() -> list[Later] | None:
    ...


def f_annotated() -> Annotated[Later, "meta"]:
    ...


def f_typing_list() -> typing.List[Later]:
    ...


def f_type_param[T](x: list[tuple[T, Later]]) -> tuple[T, Later]:
    pair = x[0]
    second = pair[1]
    second.need()  # OLS01007
    return pair


class Box:
    pass


box = Box()
box.later_attr: Later


class Marker:
    pass


class Holder:
    attr: Later
    quoted_attr: "Later"

    def method(self) -> Later:
        ...

    def quoted(self) -> "Later":
        ...

    def when(self) -> date:
        return date.today()

    def set_instance_attr(self):
        self.instance_attr: Later

    date = Marker


class HolderAbove:
    date = Marker

    def when(self) -> date:
        return date.today()

    def when_list(self) -> list[date]:
        return [date.today()]


class Later:
    def need(self, a): ...


f_later(Later()).need()  # OLS01007
f_later(Later()).need(1)
var_later.need()  # OLS01007
quoted_var.need()  # OLS01007
box.later_attr.need()  # OLS01007
holder = Holder()
holder.attr.need()  # OLS01007
holder.quoted_attr.need()  # OLS01007
holder.method().need()  # OLS01007
holder.quoted().need()  # OLS01007
holder.set_instance_attr()
holder.instance_attr.need()  # OLS01007
f_param(Later())
f_kwonly(value=Later())
f_star(Later(), x=Later())
when_value = holder.when()
when_value

f_list()[0].need()  # OLS01007
f_dict()["k"].need()  # OLS01007
f_tuple()[1].need()  # OLS01007
f_callable()().need()  # OLS01007
f_union()[0].need()  # OLS01007
f_annotated().need()  # OLS01007
f_typing_list()[0].need()  # OLS01007
f_type_param([])[1].need()  # OLS01007
list_result = f_list()
dict_result = f_dict()
tuple_result = f_tuple()
callable_result = f_callable()
union_result = f_union()
annotated_result = f_annotated()
typing_list_result = f_typing_list()
when_above = HolderAbove().when()
when_above
when_above_list = HolderAbove().when_list()
when_above_list
list_result
dict_result
tuple_result
callable_result
union_result
annotated_result
typing_list_result


Alias = str


class ClassOwnAlias:
    Alias = int
    value: Alias

    def module_alias_method(self) -> Alias:
        ...


module_alias_value = ClassOwnAlias().module_alias_method()


class ClassOwnInner:
    value: Inner

    class Inner:
        def need(self, a): ...


T = str


def f_type_param_precedence[T](x: T) -> T:
    T = int
    return x


class MutualA:
    b: MutualB


class MutualB:
    a: MutualA


type CycleX = CycleY
type CycleY = CycleX
