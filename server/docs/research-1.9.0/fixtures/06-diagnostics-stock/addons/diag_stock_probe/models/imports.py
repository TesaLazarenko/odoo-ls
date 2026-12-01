# Imports that Python accepts: the server reports them (06-diagnostics-stock).
from collections.abc import Buffer  # Python >= 3.12: in collections.abc through `__all__ += ["Buffer"]`

try:
    import odoo.addons.sale as sale_module  # sale is outside the dependencies
except ModuleNotFoundError:  # a subclass of ImportError
    sale_module = None


def _unaccent(x):
    return x


class Holder:
    def __init__(self, has_unaccent):
        # as odoo/modules/registry.py: a function stored on the instance is not bound
        self.unaccent = _unaccent if has_unaccent else lambda x: x


def plain(x):
    return x


def use_holder():
    h = Holder(True)
    return h.unaccent(1), plain(2), Buffer


def private_names():
    # defined at module level of lxml/html/__init__.py (not in its __all__)
    from lxml.html import _contains_block_level_tag, _looks_like_full_html_bytes, defs  # noqa: PLC0415
    return _contains_block_level_tag, _looks_like_full_html_bytes, defs
