from odoo import api, fields, models


class G03Thing(models.Model):
    _name = 'g03.thing'
    _description = 'g03'

    name = fields.Char()
    partner_id = fields.Many2one('res.partner')
    line_ids = fields.One2many('g03.line', 'thing_id')

    def ping(self, a): ...

    def probe_self(self):
        self.ping()                      # sanity
        self.ensure_one(1)                      # sanity: arity on model method

    def probe_ops(self, other):
        r1 = self.browse(1)
        r2 = self.browse(2)
        (r1 | r2).ping()                 # __or__
        (r1 + r2).ping()                 # __add__
        (r1 & r2).ping()                 # __and__
        (r1 - r2).ping()                 # __sub__
        r3 = r1
        r3 |= r2
        r3.ping()                        # augmented |=
        r4 = self.env['g03.thing']
        r4 += r1
        r4.ping()                        # augmented +=
        (r1 | self.env['res.partner']).ping()   # mixed models: TypeError at runtime

    def probe_env(self, model_name):
        name = 'g03.thing'
        self.env[name].ping()            # variable bound to constant
        self.env[self._name].ping()      # _name of self
        self.env[model_name].ping()      # parameter: unknown is right
        M = 'g03.thing'
        self.env[M].ping()

    def probe_iter(self):
        for line in self.line_ids:
            line.ping()                  # for over x2many
        [l.ping() for l in self.line_ids]    # comprehension var
        {l.id: l.ping() for l in self.line_ids}
        any(l.ping() for l in self.line_ids)   # generator var
        self.line_ids.filtered(lambda l: l.ping())   # lambda param
        self.line_ids.sorted(key=lambda l: l.ping())
        self.line_ids.mapped(lambda l: l.ping())
        self.line_ids.filtered('name').ping()
        self.line_ids.sorted('name').ping()
        self.line_ids.sudo().ping()
        self.line_ids.with_context(a=1).ping()
        self.line_ids[0].ping()          # __getitem__ int
        self.line_ids[:2].ping()         # slice
        next(iter(self.line_ids)).ping()
        max(self.line_ids, key=lambda l: l.id).ping()
        sorted(self.line_ids, key=lambda l: l.id)[0].ping()
        list(self.line_ids)[0].ping()
        self.line_ids.exists().ping()
        self.line_ids.browse(1).ping()
        self.line_ids.new({}).ping()
        self.line_ids.create({}).ping()
        self.line_ids.search([]).ping()
        self.line_ids.copy().ping()
        self.line_ids.mapped('thing_id').ping()
        self.line_ids.thing_id.ping()
        self.line_ids.grouped('name')['x'].ping()
        for k, recs in self.line_ids.grouped('name').items():
            recs.ping()
        for line, thing in zip(self.line_ids, self):
            thing.ping()
        for i, line in enumerate(self.line_ids):
            line.ping()
        dict(self.line_ids._read_group([], ['thing_id'], ['__count']))


class G03Line(models.Model):
    _name = 'g03.line'
    _description = 'g03 line'

    name = fields.Char()
    thing_id = fields.Many2one('g03.thing')

    def ping(self, a): ...
