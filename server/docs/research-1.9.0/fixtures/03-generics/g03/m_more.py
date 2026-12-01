from typing import Self

from odoo import fields, models


class G03Extra(models.Model):
    _name = 'g03.extra'
    _description = 'g03 extra'

    name = fields.Char()
    other_id = fields.Many2one('g03.extra')

    def ping(self, a): ...

    def by_name(self) -> dict[str, Self]: ...

    def as_list(self) -> list[Self]: ...

    def pair(self):
        return self, self.other_id

    def probe_unpack(self):
        a, b = self.create([{}, {}])
        b.ping()                                        # recordset unpacking
        c, d = self.search([], limit=2)
        d.ping()
        e, f = self.pair()                              # tuple display returned by a method
        f.ping()
        self.pair()[1].ping()
        (g,) = self
        g.ping()

    def probe_boolop(self):
        p = self.other_id or self.env['g03.extra']
        p.ping()                                        # or of two records of one model
        q = self.other_id or self
        q.ping()
        (self.other_id and self).ping()
        r = self.other_id if self.name else self
        r.ping()

    def probe_self_generic(self):
        self.by_name()['x'].ping()                     # dict[str, Self]
        self.as_list()[0].ping()                       # list[Self]
        for x in self.as_list():
            x.ping()

    def probe_env_name(self):
        self.env[self._name].ping()
        self.env[self.other_id._name].ping()

    def probe_with(self):
        with self.env.registry.cursor() as cr:
            cr.execute()                               # Cursor.execute needs query: OLS01007 if typed
        with self.env.cr.savepoint() as sp:
            sp.rollback(1, 2, 3)

    def probe_cr(self):
        self.env.cr.execute()
        cr2 = self.env.registry.cursor()
        cr2.execute()
