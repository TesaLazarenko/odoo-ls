from .compat import TYPE_CHECKING as CompatTC
from .shadow import TYPE_CHECKING as ShadowTC


if CompatTC:
    class CompatItem:
        pass


if ShadowTC:
    class ShadowItem:
        pass


def uses_compat():
    return CompatItem()  # OLS01012


def uses_shadow():
    return ShadowItem()


from .stars import *
from .shadow_stars import *
from .alias_reexport import TYPE_CHECKING as AliasTC


if CompatTC:
    class AfterOtherImportItem:
        pass


def uses_after_other_import():
    return AfterOtherImportItem()  # OLS01012


if TYPE_CHECKING:
    class AfterShadowStarItem:
        pass


def uses_after_shadow_star():
    return AfterShadowStarItem()


if AliasTC:
    class AliasReexportItem:
        pass


def uses_alias_reexport():
    return AliasReexportItem()  # OLS01012
