# a field in all the places of an expression and a statement: each is a reference (never run)
from odoo import api, fields, models


class Position(models.Model):
    _name = 'xml_lsp.position'
    _description = 'Position'

    place_mark = fields.Char()
    other_ids = fields.Many2many('xml_lsp.position')

    def one(self, a=None, *b, **c):
        return a

    def m(self, unk, flag, thing):
        rec = self.browse(1)
        unk[rec.place_mark]
        unk[rec.place_mark]['a'] = 1
        unk[0][rec.place_mark]['a'][rec.place_mark] = 1
        unk['a'][rec.place_mark] += 1
        unk[rec.place_mark:rec.place_mark:rec.place_mark]
        unk[rec.place_mark, rec.place_mark]
        unk.foo(rec.place_mark, *rec.place_mark, k=rec.place_mark, **rec.place_mark)
        unk.foo(rec.place_mark).bar[rec.place_mark].baz(rec.place_mark)
        unk(rec.place_mark)(rec.place_mark)
        thing(rec.place_mark)
        thing.a.b[rec.place_mark].c(rec.place_mark)
        {}[rec.place_mark]
        {}[rec.place_mark] = 1
        [][rec.place_mark]
        (1, 2)[rec.place_mark]
        'abc'[rec.place_mark]
        {'a': 1}.get(rec.place_mark, rec.place_mark)[rec.place_mark]
        unk + rec.place_mark
        rec.place_mark + unk
        unk + unk[rec.place_mark] + rec.place_mark
        -rec.place_mark
        not rec.place_mark
        ~unk[rec.place_mark]
        unk < rec.place_mark < unk[rec.place_mark]
        rec.place_mark if rec.place_mark else rec.place_mark
        unk[rec.place_mark] if unk[rec.place_mark] else unk[rec.place_mark]
        rec.place_mark and unk[rec.place_mark] or rec.place_mark
        [rec.place_mark, *rec.place_mark, unk[rec.place_mark]]
        (rec.place_mark, unk[rec.place_mark])
        {rec.place_mark, unk[rec.place_mark]}
        {rec.place_mark: rec.place_mark, **rec.place_mark, unk[rec.place_mark]: unk[rec.place_mark]}
        [r.place_mark for r in rec if r.place_mark]
        [unk[r.place_mark] for r in rec if unk[r.place_mark]]
        {r.place_mark: unk[r.place_mark] for r in rec}
        {r.place_mark for r in rec}
        [rec.place_mark for x in unk if rec.place_mark for y in unk[rec.place_mark]]
        list(r.place_mark for r in rec)
        f"{rec.place_mark} {rec.place_mark!r:>{rec.place_mark}} {unk[rec.place_mark]:{unk[rec.place_mark]}}"
        f"{f'{rec.place_mark}'}" 'x' f'{rec.place_mark}'
        lambda: rec.place_mark
        lambda x=rec.place_mark: unk[rec.place_mark]
        rec.filtered(lambda r: r.place_mark and unk[r.place_mark])
        rec.sorted(key=lambda r: unk[r.place_mark])
        rec.mapped(lambda r: (r.place_mark, unk[r.place_mark]))
        unk.filtered(lambda r: rec.place_mark)
        sorted(rec, key=lambda r: r.place_mark)
        (y := rec.place_mark)
        (z := unk[rec.place_mark])
        rec.place_mark = rec.place_mark
        rec.place_mark, unk[rec.place_mark] = rec.place_mark, unk[rec.place_mark]
        [rec.place_mark, *rec.other_ids] = rec.place_mark
        a = b = rec.place_mark = unk[rec.place_mark] = rec.place_mark
        c: int = rec.place_mark
        unk[rec.place_mark]: int = rec.place_mark
        rec.place_mark += rec.place_mark
        unk[rec.place_mark] += unk[rec.place_mark]
        del unk[rec.place_mark]
        del rec.place_mark
        del unk[rec.place_mark], unk[0][rec.place_mark]
        assert rec.place_mark, rec.place_mark
        assert unk[rec.place_mark], unk[rec.place_mark]
        if rec.place_mark:
            pass
        elif rec.place_mark:
            pass
        while rec.place_mark:
            break
        else:
            rec.place_mark
        for rec.place_mark in unk[rec.place_mark]:
            pass
        else:
            rec.place_mark
        for unk[rec.place_mark] in rec.place_mark:
            pass
        for i, (unk[rec.place_mark], j) in rec.place_mark:
            pass
        with unk(rec.place_mark) as unk[rec.place_mark], rec.place_mark as rec.place_mark:
            rec.place_mark
        try:
            rec.place_mark
        except unk[rec.place_mark]:
            rec.place_mark
        except (ValueError, rec.place_mark):
            pass
        else:
            rec.place_mark
        finally:
            rec.place_mark
        match rec.place_mark:
            case rec.place_mark:
                pass
            case 1 if rec.place_mark:
                pass
            case {'a': rec.place_mark}:
                unk[rec.place_mark]
        def inner(p=rec.place_mark, *, q=unk[rec.place_mark]) -> rec.place_mark:
            return rec.place_mark
        @unk(rec.place_mark)
        def deco():
            yield rec.place_mark
            x = yield unk[rec.place_mark]
            yield from unk[rec.place_mark]
        @unk[rec.place_mark]
        class C(unk[rec.place_mark], k=rec.place_mark):
            d = rec.place_mark
        async def co():
            await unk[rec.place_mark]
            async with unk[rec.place_mark] as q:
                async for w in unk[rec.place_mark]:
                    [w async for w in unk[rec.place_mark]]
        print(rec.place_mark, sep=rec.place_mark)
        self.one(rec.place_mark, rec.place_mark, k=rec.place_mark)
        self.one(unk[rec.place_mark], *unk[rec.place_mark], **unk[rec.place_mark])
        self.env['xml_lsp.position'].browse(unk[rec.place_mark]).place_mark
        self.env['xml_lsp.position'].search([('place_mark', '=', rec.place_mark), ('id', 'in', unk[rec.place_mark])], limit=rec.place_mark)
        self.env[rec.place_mark]
        self.env.ref(rec.place_mark)
        rec.write({'place_mark': rec.place_mark, rec.place_mark: 1, 'other_ids': [(0, 0, {'place_mark': unk[rec.place_mark]})]})
        rec.with_context(a=rec.place_mark, **{'b': rec.place_mark}).place_mark
        rec.sudo().with_env(unk).place_mark
        rec.other_ids[0].place_mark
        rec.other_ids[:1].place_mark
        (rec | rec.other_ids).place_mark
        (rec if flag else rec.other_ids).place_mark
        (rec or rec.other_ids).place_mark
        (rec and rec.other_ids).place_mark
        getattr(rec, 'place_mark')
        setattr(rec, 'place_mark', rec.place_mark)
        isinstance(rec.place_mark, str)
        str(rec.place_mark).strip(rec.place_mark)[rec.place_mark]
        '%s' % rec.place_mark
        '%s %s' % (rec.place_mark, unk[rec.place_mark])
        '{}'.format(rec.place_mark)
        ','.join(r.place_mark for r in rec)
        dict(a=rec.place_mark)[rec.place_mark]
        max(rec.place_mark, unk[rec.place_mark], key=lambda r: unk[rec.place_mark])
        raise ValueError(rec.place_mark) from unk[rec.place_mark]
        global gg
        return rec.place_mark

    def n(self):
        for rec in self:
            for other in rec.other_ids.filtered('place_mark'):
                yield other.place_mark
            yield rec.other_ids.sorted('place_mark')
            yield rec.other_ids.mapped('place_mark')
        return self.read_group([], ['place_mark'], ['place_mark'])
