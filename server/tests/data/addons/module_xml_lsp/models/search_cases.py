import dataclasses
import functools
import typing

from odoo import api, fields, models

from .alias_const import alias_func as appelé  # noqa: F401


class SearchUnicode(models.Model):
    _name = "xml_lsp.search.unicode"
    _description = "search of a name that starts with a letter outside of ASCII"

    état = fields.Char(string="état")
    label = fields.Char(compute="_compute_label")

    @api.depends("état")
    def _compute_label(self):
        for record in self:
            record.label = record.état


class SearchDemo(models.Model):
    _name = "xml_lsp.search.demo"
    _description = "a model a file of the demo data is named after"

    name = fields.Char()


class SearchPartial:
    def flagged(self, flag=0):
        return flag

    def partials(self):
        return functools.partial(self.flagged, flag=1)


class SearchCat:
    def feed(self, amount=1):
        return amount


class SearchDog:
    def feed(self, amount=1):
        return amount


class SearchOwl:
    def hoot(self, volume=1):
        return volume


class SearchRock:
    def hoot(self, other=1, **options):
        return other, options


class SearchBird:
    def fly(self, speed=1):
        return speed


class SearchSwift(SearchBird):
    def fly(self, speed=2):
        return speed


class SearchHorn:
    @typing.overload
    def blow(self, times: int) -> int: ...

    @typing.overload
    def blow(self, times: str) -> str: ...

    def blow(self, times=1):
        return times


@dataclasses.dataclass
class SearchLeft:
    width: int = 0


@dataclasses.dataclass
class SearchRight:
    width: int = 0


def search_unions(first):
    if first:
        pet = SearchCat()
        quiet = SearchOwl()
        bird = SearchBird()
        box = SearchLeft
    else:
        pet = SearchDog()
        quiet = SearchRock()
        bird = SearchSwift()
        box = SearchRight
    pet.feed(amount=2)
    quiet.hoot(volume=2)
    bird.fly(speed=3)
    SearchHorn().blow(times=2)
    return box(width=1)


@dataclasses.dataclass
class SearchPoint:
    along: int = 0
    # the default again
    along = 1


def search_point():
    return SearchPoint(along=2)


class SearchMarked(models.Model):
    _name = "xml_lsp.search.marked"
    _description = "a field that a method of an extension has the name of"

    search_mark = fields.Char()


class SearchMarkedMethod(models.Model):
    _inherit = "xml_lsp.search.marked"

    def search_mark(self):
        return True


class SearchRebound:
    from .alias_const import (
        alias_func as search_cal,
    )
    search_cal = staticmethod(search_cal)

    def read(self):
        return self.search_cal(1), SearchRebound.search_cal(2)


search_total = 0
# a total of the class
search_total += 1
