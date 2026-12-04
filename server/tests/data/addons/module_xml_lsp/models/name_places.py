# the places that name what is declared elsewhere, see name_places_uses.py
from dataclasses import dataclass, replace
from typing import TYPE_CHECKING, List, Optional, TypeAlias, TypeVar, Union

from odoo import http, models

from . import name_stars as places_module
from .name_stars import star_function as places_star

if TYPE_CHECKING:
    from .name_package.implementation import NameThing as PlacesThing

PlacesVar = TypeVar('PlacesVar', bound='PlacesBase')
PlacesAlias: TypeAlias = "PlacesBase | None"
PlacesUnion = Union['PlacesBase', None]

__all__ = ['places_hook'] + ['PlacesBase']


def places_hook(env):
    return places_star(star_arg=1)


class PlacesBase:
    def __init_subclass__(cls, places_flag=False):
        cls.places_set = places_flag


class PlacesChild(PlacesBase, places_flag=True):
    def use(self, nested: "Optional['PlacesBase']") -> "List['PlacesChild']":
        return getattr(self, 'places_set')


@dataclass
class PlacesData:
    places_one: int


@dataclass
class PlacesMore(PlacesData):
    places_two: int = 0


def places_data(data):
    match data:
        case PlacesData(places_one=1):
            return replace(PlacesMore(places_one=1, places_two=2), places_one=2)


class PlacesController(http.Controller):
    @http.route(['/places', '/places/<int:places_id>/<model("res.partner"):places_partner>'], type='http')
    def places(self, places_id=None, places_partner=None):
        return places_id, places_partner


class PlacesModel(models.Model):
    _name = 'xmllspplace'
    _description = 'Place'

    def places_prepare(self):
        return {}

    def places_models(self, other):
        self.env.get('xmllspplace')
        'xmllspplace' in self.env.registry
        self.env[other or 'xmllspplace']
        self.env['ir.model']._get('xmllspplace')
        return {'name': 'xmllspplace', 'res_model': 'xmllspplace'}


class PlacesExtension(models.Model):
    _inherit = 'xmllspplace'

    def places_prepare(self, places_force=False):
        return super().places_prepare()

    def places_call(self):
        return self.places_prepare(places_force=True)
