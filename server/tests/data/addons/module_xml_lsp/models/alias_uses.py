from . import alias_b
from .alias_b import AliasAl as AliasOther


def in_uses():
    from .alias_b import AliasAl as AliasZ
    return AliasOther(), AliasZ()


class AliasHolder:
    from .alias_b import AliasAl

    def m(self):
        return self.AliasAl()


def with_fallback():
    try:
        from .alias_b import AliasAl
    except ImportError:
        AliasAl = None
    return AliasAl()


def typed(x: "alias_b.AliasAl | None" = None):
    return x
