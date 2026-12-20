# Scopes, aliases, shadowing and statement positions of TYPE_CHECKING-only names.
import typing
import typing as t
import typing_extensions
import typing_extensions as te
from typing import TYPE_CHECKING
from typing import TYPE_CHECKING as TC
from typing_extensions import TYPE_CHECKING as TC_EXT


def builtins_are_not_type_checking_only(x):
    return len(x)


if TC:
    class AliasItem:
        pass

if TC_EXT:
    class ExtAliasItem:
        pass

if typing.TYPE_CHECKING:
    class TypingDotItem:
        pass

if t.TYPE_CHECKING:
    class TypingAliasDotItem:
        pass

if typing_extensions.TYPE_CHECKING:
    class TypingExtDotItem:
        pass

if te.TYPE_CHECKING:
    class TypingExtAliasDotItem:
        pass

if not TYPE_CHECKING:
    RuntimeElse = object
else:
    class ElseTcItem:
        pass

if not TC:
    pass
else:
    class NotAliasElseItem:
        pass

if len("x"):
    pass
elif TYPE_CHECKING:
    class ElifItem:
        pass


if TYPE_CHECKING:
    class Item:
        pass
    class DefaultItem:
        pass
    class PosOnlyItem:
        pass
    class KwOnlyItem:
        pass
    class DecItem:
        pass
    class ClassDecItem:
        pass
    class BaseItem:
        pass
    class MetaItem:
        pass
    class ForItem:
        pass
    class AsyncForItem:
        pass
    class MatchItem:
        pass
    class GuardItem:
        pass
    class ClassFieldItem:
        pass
    class GlobalItem:
        pass
    class LaterAssigned:
        pass
    from collections import OrderedDict as AnnotatedOD


if TC:
    @DecItem
    def decorated_in_type_checking_branch():
        return 1


def alias_uses():
    a = AliasItem()  # OLS01012
    b = ExtAliasItem()  # OLS01012
    c = TypingDotItem()  # OLS01012
    d = TypingAliasDotItem()  # OLS01012
    e = TypingExtDotItem()  # OLS01012
    f = TypingExtAliasDotItem()  # OLS01012
    g = ElseTcItem()  # OLS01012
    h = ElifItem()  # OLS01012
    i = Item()  # OLS01012
    j = NotAliasElseItem()  # OLS01012
    return a, b, c, d, e, f, g, h, i, j


def default_arg(x=DefaultItem()):  # OLS01012
    return x


def posonly_arg(x=PosOnlyItem(), /):  # OLS01012
    return x


def kwonly_arg(*, x=KwOnlyItem()):  # OLS01012
    return x


@DecItem  # OLS01012
def bare_decorated():
    return 1


@DecItem()  # OLS01012
def called_decorated():
    return 1


@ClassDecItem  # OLS01012
class Decorated:
    pass


@ClassDecItem()  # OLS01012
class DecoratedCalled:
    pass


class Based(BaseItem):  # OLS01012
    pass


class WithMeta(metaclass=MetaItem):  # OLS01012
    pass


class BaseTypeArgs(list[BaseItem]):  # OLS01012
    pass


def for_uses():
    for y in ForItem():  # OLS01012
        return y
    return None


async def async_for_uses():
    async for y in AsyncForItem():  # OLS01012
        return y
    return None


def match_uses(value):
    match value:
        case MatchItem():  # OLS01012
            pass
        case _ if GuardItem():  # OLS01012
            pass


def match_subject_uses():
    match MatchItem():  # OLS01012
        case _:
            pass


class AliasMethodScope:
    def method(self):
        if TC:
            class MethodAliasItem:
                pass
        return MethodAliasItem()  # OLS01012


class HasFieldAboveMethod:
    ClassFieldItem = 1

    def method(self):
        return ClassFieldItem()  # OLS01012


class DirectClassBody:
    if TYPE_CHECKING:
        class BodyItem:
            pass

    use = BodyItem()  # OLS01012


class DirectClassRuntimeField:
    if TYPE_CHECKING:
        class OwnItem:
            pass

    OwnItem = object
    use = OwnItem()


def setup_global():
    global GlobalItem
    GlobalItem = object


def use_global():
    return GlobalItem()


def nonlocal_outer():
    if TYPE_CHECKING:
        class NonlocalItem:
            pass

    def setup():
        nonlocal NonlocalItem
        NonlocalItem = object

    def use():
        return NonlocalItem()

    return setup, use


AnnotatedOD: object


def use_annotated():
    return AnnotatedOD()  # OLS01012


class AnnotationOnlyNoTc:
    attr: object
    value = attr


def use_later_assigned():
    return LaterAssigned()


LaterAssigned = object


def local_later_assigned():
    LocalAssigned: object
    LocalAssigned = object
    return LocalAssigned()


def local_annotated_with_value():
    LocalValue: object = object()
    return LocalValue


def local_shadow():
    TYPE_CHECKING = True
    if TYPE_CHECKING:
        class LocalItem:
            pass
    return LocalItem()


class NotTyping:
    TYPE_CHECKING = True


if NotTyping.TYPE_CHECKING:
    class ArbitraryItem:
        pass


use_arbitrary = ArbitraryItem()

if TYPE_CHECKING:
    BuiltinInTc = len([])

runtime_builtin = len([])
