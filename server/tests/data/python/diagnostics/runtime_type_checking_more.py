# Runtime positions, closure/local bindings and aliases of TYPE_CHECKING-only names.
import typing
from typing import TYPE_CHECKING
from typing import TYPE_CHECKING as TC

if TYPE_CHECKING:
    class PatternItem:
        pass
    class GuardItem:
        pass
    class MappingValueItem:
        pass
    class SequenceItem:
        pass
    class KeyItem:
        pass
    class CauseItem:
        pass
    class AliasItem:
        pass
    class TypingDotItem:
        pass


if TC:
    class TcAliasItem:
        pass


if typing.TYPE_CHECKING:
    class TypingAliasDotItem:
        pass


type StringAlias[T] = "list[T]"


def alias_uses():
    a = AliasItem()  # OLS01012
    b = TcAliasItem()  # OLS01012
    c = TypingDotItem()  # OLS01012
    d = TypingAliasDotItem()  # OLS01012
    return a, b, c, d


def match_patterns(value):
    match value:
        case PatternItem():  # OLS01012
            pass
        case _ if GuardItem():  # OLS01012
            pass
        case {KeyItem.KEY: _}:  # OLS01012
            pass
        case [SequenceItem()]:  # OLS01012
            pass
        case {"key": MappingValueItem()}:  # OLS01012
            pass


def runtime_mapping_key():
    mapping = {KeyItem(): 1}  # OLS01012
    return mapping


def raise_cause():
    raise ValueError from CauseItem()  # OLS01012


def outer_closure():
    TYPE_CHECKING = True

    class C:
        def m(self):
            if TYPE_CHECKING:
                class ClosureItem:
                    pass
            return ClosureItem()

    return C


class OuterShadow:
    TYPE_CHECKING = False

    class Inner:
        if TYPE_CHECKING:
            class X:
                pass
        use = X()  # OLS01012


probe = lambda: (TYPE_CHECKING := False)

if TYPE_CHECKING:
    class LItem:
        pass


def use_l():
    return LItem()  # OLS01012


def local_walrus_tc():
    def inner():
        if TYPE_CHECKING:
            class WalrusItem:
                pass
        return WalrusItem()

    (TYPE_CHECKING := True)
    return inner


def local_delete_tc():
    def inner():
        if TYPE_CHECKING:
            class DeletedItem:
                pass
        return DeletedItem()

    del TYPE_CHECKING
    return inner


if TYPE_CHECKING:
    AnnotationOnly: int


def use_annotation_only():
    # Annotation-only declarations are types, not runtime values: intentionally no OLS01012.
    return AnnotationOnly


if TYPE_CHECKING:
    class LoopConditionItem:
        pass
    class ComprehensionItem:
        pass
    class ComprehensionIterItem:
        pass
    class WithContextItem:
        pass
    class FStringItem:
        pass
    class AssertItem:
        pass
    class YieldItem:
        pass
    class PatternValueItem:
        pass
    class PatternOrItem:
        pass


def runtime_loop_and_comprehension_positions(values):
    while LoopConditionItem():  # OLS01012
        break
    listed = [ComprehensionItem() for _ in range(1)]  # OLS01012
    filtered = [value for value in ComprehensionIterItem()]  # OLS01012
    mapped = {value: ComprehensionItem() for value in values}  # OLS01012
    set_built = {ComprehensionItem() for value in values}  # OLS01012
    generated = (value for value in ComprehensionIterItem())  # OLS01012
    return listed, filtered, mapped, set_built, generated


def runtime_with_assert_fstring_positions():
    with WithContextItem():  # OLS01012
        assert AssertItem()  # OLS01012
        assert True, FStringItem()  # OLS01012
    return f"{ComprehensionItem()}"  # OLS01012


def runtime_yield_position():
    yield YieldItem()  # OLS01012


def runtime_pattern_value_and_or(value):
    match value:
        case PatternValueItem.KEY:  # OLS01012
            pass
        case PatternOrItem.ONE | None:  # OLS01012
            pass


def parameter_shadows_type_checking(TYPE_CHECKING):
    if TYPE_CHECKING:
        class ParameterItem:
            pass
    return ParameterItem()


def for_target_shadows_type_checking():
    for TYPE_CHECKING in ():
        if TYPE_CHECKING:
            class ForTargetItem:
                pass
    return ForTargetItem()


def with_target_shadows_type_checking():
    with open(__file__) as TYPE_CHECKING:
        if TYPE_CHECKING:
            class WithTargetItem:
                pass
    return WithTargetItem()


def except_target_shadows_type_checking():
    try:
        raise RuntimeError()
    except RuntimeError as TYPE_CHECKING:
        if TYPE_CHECKING:
            class ExceptTargetItem:
                pass
    return ExceptTargetItem()


def match_capture_shadows_type_checking(value):
    match value:
        case TYPE_CHECKING:
            if TYPE_CHECKING:
                class MatchCaptureItem:
                    pass
    return MatchCaptureItem()
