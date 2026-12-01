# 12. Odoo decorators (all of Odoo 17-20)
from collections import OrderedDict

from odoo import api, fields, http, models, tools


class DecProbe(models.Model):
    _name = 'dec.probe'
    _description = 'Decorators probe'

    name = fields.Char()
    total = fields.Integer(compute='_compute_total')

    @api.depends('name')
    def _compute_total(self) -> OrderedDict:
        return OrderedDict()

    @api.depends(lambda self: ['name'])
    def _compute_lambda(self) -> OrderedDict:
        return OrderedDict()

    @api.depends_context('lang')
    def _compute_ctx(self) -> OrderedDict:
        return OrderedDict()

    @api.onchange('name')
    def _onchange_name(self) -> OrderedDict:
        return OrderedDict()

    @api.constrains('name')
    def _check_name(self) -> OrderedDict:
        return OrderedDict()

    @api.ondelete(at_uninstall=False)
    def _unlink_check(self) -> OrderedDict:
        return OrderedDict()

    @api.autovacuum
    def _gc_probe(self) -> OrderedDict:
        return OrderedDict()

    @api.model
    def _get_od(self, x) -> OrderedDict:
        return OrderedDict()

    @api.private
    def _private_od(self, x) -> OrderedDict:
        return OrderedDict()

    @api.model_create_multi
    def create(self, vals_list):
        return super().create(vals_list)

    @tools.ormcache('x')
    def _cached(self, x) -> OrderedDict:
        return OrderedDict()

    @tools.ormcache_context('x', keys=('lang',))
    def _cached_ctx(self, x) -> OrderedDict:
        return OrderedDict()

    @api.model
    @tools.ormcache()
    def _cached_model(self) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self._compute_total().move_to_end()      # L68 probe
        self._compute_total(1)                   # L69 real error
        self._compute_lambda().move_to_end()     # L70 probe
        self._compute_ctx().move_to_end()        # L71 probe
        self._onchange_name().move_to_end()      # L72 probe
        self._check_name().move_to_end()         # L73 probe
        self._unlink_check().move_to_end()       # L74 probe
        self._gc_probe().move_to_end()           # L75 probe
        self._get_od(1).move_to_end()            # L76 probe
        self._private_od(1).move_to_end()        # L77 probe
        self.create({'name': 'a'})               # L78 correct: silent
        self.create([{'name': 'a'}]).name        # L79 correct: silent
        self.create()                            # L80 real error
        self._cached(1).move_to_end()            # L81 probe
        self._cached()                           # L82 real error
        self._cached_ctx(1).move_to_end()        # L83 probe
        self._cached_model().move_to_end()       # L84 probe
        self._cached.__cache__                   # L85 Odoo 18+: lookup.__cache__ is set by ormcache
        self.env.registry.clear_cache()          # L86 silent


class DecController(http.Controller):
    @http.route('/dec/probe', type='http', auth='public')
    def page(self, **kw) -> OrderedDict:
        return OrderedDict()

    @http.route('/dec/probe2', auth='public')
    def page2(self, a, b=None) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.page().move_to_end()                # L99 probe
        self.page2(1).move_to_end()              # L100 probe
        self.page2()                             # L101 real error
