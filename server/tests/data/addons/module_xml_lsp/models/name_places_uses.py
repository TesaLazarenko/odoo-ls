from .name_places import places_module
from .name_stars import star_function as places_star


def use_places():
    from .name_package.implementation import name_function as places_function
    return places_star, places_function, places_module


def use_alias_inside():
    from .name_package import NameAlias
    from . import name_package
    return NameAlias(), name_package.NameAlias


def open_place():
    return {'type': 'ir.actions.act_window', 'res_model': 'xml_lsp.value.order', 'name': 'x'}
