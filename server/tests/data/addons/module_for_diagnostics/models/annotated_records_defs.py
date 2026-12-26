# Records of one of several models by an annotation, asserted by tests/diagnostics/subscript_alternatives.rs: one case per
# line, which must stay unique and ASCII-only. The same cases as in annotated_records.py, with the models of this file.
from __future__ import annotations

from odoo import fields, models
from odoo.missing_library import Missing  # noqa


class Extended(Missing): ...


class Dynamic:
    def __getattr__(self, name): ...


class LineA(models.Model):
    _name = 'annotated_records.line.a'
    _description = 'Annotated Records Line A'

    only_a = fields.Char()

    def apply(self, x): ...


class DocA(models.Model):
    _name = 'annotated_records.doc.a'
    _description = 'Annotated Records Doc A'

    doc_a = fields.Char()
    line_id = fields.Many2one('annotated_records.line.a')
    line_ids = fields.Many2many('annotated_records.line.a')

    def first(self):
        return self.line_ids[:1]

    @property
    def last(self) -> LineA: ...


class LineB(models.Model):
    _name = 'annotated_records.line.b'
    _description = 'Annotated Records Line B'

    only_b = fields.Char()

    def apply(self, x, y): ...


class DocB(models.Model):
    _name = 'annotated_records.doc.b'
    _description = 'Annotated Records Doc B'

    doc_b = fields.Char()
    line_id = fields.Many2one('annotated_records.line.b')
    line_ids = fields.Many2many('annotated_records.line.b')

    def first(self):
        return self.line_ids[:1]

    @property
    def last(self) -> LineB: ...


class AnnotatedRecordsLocal(models.Model):
    _name = 'annotated_records.local'
    _description = 'Annotated Records Local'

    def pair(self, ok) -> tuple[DocA, str] | tuple[DocB, str]: ...
    def one(self, ok) -> DocA | DocB: ...
    def text_or_one(self, ok) -> tuple[DocA, str] | tuple[str, str]: ...
    def none_or_one(self, ok) -> tuple[None, None] | tuple[DocA, str]: ...
    def missing_or_one(self, ok) -> tuple[DocA, str] | tuple[Missing, str]: ...
    def object_or_one(self, ok) -> DocA | object: ...
    def extended_or_one(self, ok) -> DocA | Extended: ...
    def dynamic_or_one(self, ok) -> DocA | Dynamic: ...

    def calls(self, ok, given: DocA | DocB):
        # the value may be of the model that has the field
        self.pair(ok)[0].write({'doc_a': 'a1'})
        self.pair(ok)[0].line_id.write({'only_a': 'a2'})
        self.pair(ok)[0].search([('doc_b', '=', 'a3')])
        self.one(ok).write({'doc_b': 'a4'})
        given.write({'doc_a': 'a5'})
        doc = self.pair(ok)[0]
        doc.write({'doc_a': 'b1'})
        doc.line_id.write({'only_a': 'b2'})
        doc.line_id.apply(1)
        doc.line_ids.apply(1)
        doc.line_id.apply(1, 2)
        doc.line_id.sorted('only_a')
        doc.first().apply(1)
        doc.sudo().write({'doc_b': 'b3'})
        line = doc.line_id
        line.write({'only_a': 'c1'})
        line.apply(1)
        last = doc.last
        last.write({'only_b': 'c2'})
        last.apply(1)
        for each in doc.line_ids:
            each.write({'only_b': 'd1'})
            each.apply(1)
            each.write({'nowhere_1': 1})
        unpacked, text = self.pair(ok)
        unpacked.write({'doc_a': 'e1'})
        unpacked.line_id.write({'only_a': 'e2'})
        listed = [self.env['annotated_records.doc.a'], self.env['annotated_records.doc.b']]
        of_listed = listed[0].line_id
        of_listed.write({'only_a': 'f1'})
        of_listed.write({'nowhere_2': 1})
        # no model has it
        self.pair(ok)[0].write({'nowhere_3': 1})
        self.pair(ok)[0].line_id.write({'nowhere_4': 1})
        doc.write({'nowhere_5': 1})
        doc.search([('nowhere_6', '=', 1)])
        doc.line_id.write({'nowhere_7': 1})
        doc.sudo().write({'nowhere_8': 1})
        line.write({'nowhere_9': 1})
        last.write({'nowhere_10': 1})
        unpacked.write({'nowhere_11': 1})
        given.write({'nowhere_12': 1})
        given.line_id.write({'nowhere_13': 1})
        self.text_or_one(ok)[0].write({'nowhere_14': 1})
        self.none_or_one(ok)[0].write({'nowhere_15': 1})
        # one of the types is not known
        self.missing_or_one(ok)[0].write({'elsewhere_1': 1})
        missing = self.missing_or_one(ok)[0]
        missing.write({'elsewhere_2': 1})
        self.object_or_one(ok).write({'elsewhere_3': 1})
        self.extended_or_one(ok).write({'elsewhere_4': 1})
        extended = self.extended_or_one(ok)
        extended.write({'elsewhere_5': 1})
        self.dynamic_or_one(ok).write({'elsewhere_6': 1})
