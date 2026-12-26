# Fields added to a class with `setattr` and `__set_name__`, asserted by tests/diagnostics/setattr_fields.rs: one case per line, which must
# stay unique and ASCII-only.
from odoo import api, fields, models


class SetattrDemo(models.Model):
    _name = 'setattr_fields.demo'
    _description = 'Setattr Demo'
    _rec_name = 'title'
    _order = 'code desc'

    name = fields.Char()
    parent_id = fields.Many2one('setattr_fields.demo')
    other_id = fields.Many2one('setattr_fields.other')
    line_ids = fields.One2many('setattr_fields.demo', 'owner_id')
    same_title = fields.Char(related='title')
    parent_title = fields.Char(related='parent_id.title')
    other_title = fields.Char(related='other_id.title')
    total = fields.Integer(compute='_compute_total')

    @api.depends('title', 'parent_id.title')
    def _compute_total(self):
        self.total = 0

    @api.depends('parent_id.other_id.title')
    def _compute_other(self):
        pass

    @api.constrains('title')
    def _check_title(self):
        pass

    @api.onchange('code')
    def _onchange_code(self):
        pass

    def use_added(self):
        self.create({'name': 'a', 'title': 'b'})
        self.write({'title': 'b'})
        self.copy({'title': 'b'})
        self.new({'title': 'b'})
        self.search([('title', '=', 'b')], order='title')
        self.search([('parent_id.title', '=', 'b')])
        self.search([('other_id.title', '=', 'b')])
        self.filtered_domain([('title', '=', 'b')])
        self.search([('code.name', '=', 'b')], order='code.id')
        self.sorted('title')
        self.mapped('title')
        self.env['setattr_fields.other'].create({'title': 'b'})
        return self.title


for added_name in ('title', 'code', 'owner_id'):
    added_field = fields.Char()
    setattr(SetattrDemo, added_name, added_field)
    added_field.__set_name__(SetattrDemo, added_name)


class SetattrOther(models.Model):
    _name = 'setattr_fields.other'
    _description = 'Setattr Other'
    _rec_name = "title"

    demo_id = fields.Many2one('setattr_fields.demo')
    demo_title = fields.Char(related='demo_id.title')
    typo_title = fields.Char(related='demoo_id.title')

    def use_other(self):
        self.search([('demo_id.title', '=', 'o')])
        self.search([('title', '=', 'o')])


# the models that have the fields of the demo


class SetattrHeir(models.Model):
    _name = 'setattr_fields.heir'
    _inherit = 'setattr_fields.demo'
    _description = 'Setattr Heir'
    _rec_name = 'heir_title'


class SetattrDelegate(models.Model):
    _name = 'setattr_fields.delegate'
    _inherits = {'setattr_fields.demo': 'demo_id'}
    _description = 'Setattr Delegate'
    _rec_name = 'delegate_title'

    demo_id = fields.Many2one('setattr_fields.demo', required=True, ondelete='cascade')


class SetattrExtension(models.Model):
    _inherit = 'setattr_fields.demo'
    _order = 'extension_title'


class SetattrParent(models.Model):
    _name = 'setattr_fields.parent'
    _description = 'Setattr Parent'
    _rec_name = 'title_of_child'


class SetattrChild(models.Model):
    _name = 'setattr_fields.child'
    _inherit = 'setattr_fields.parent'
    _description = 'Setattr Child'
    _order = 'title_of_child'


field_of_child = fields.Char()
setattr(SetattrChild, 'title_of_child', field_of_child)
field_of_child.__set_name__(SetattrChild, 'title_of_child')


class SetattrExtended(models.Model):
    _name = 'setattr_fields.extended'
    _description = 'Setattr Extended'
    _rec_name = 'title_of_extension'


class SetattrOfExtension(models.Model):
    _inherit = 'setattr_fields.extended'
    _order = 'title_of_extension'


field_of_extension = fields.Char()
setattr(SetattrOfExtension, 'title_of_extension', field_of_extension)
field_of_extension.__set_name__(SetattrOfExtension, 'title_of_extension')


# a literal name


class SetattrLiteral(models.Model):
    _name = 'setattr_fields.literal'
    _description = 'SetattrLiteral'
    _rec_name = 'literal_title'
    _order = 'literal_titel'


literal_field = fields.Char()
setattr(SetattrLiteral, 'literal_title', literal_field)
literal_field.__set_name__(SetattrLiteral, 'literal_title')


class SetattrReversed(models.Model):
    _name = 'setattr_fields.reversed'
    _description = 'SetattrReversed'
    _rec_name = 'title_reversed'


reversed_field = fields.Char()
reversed_field.__set_name__(SetattrReversed, 'title_reversed')
print(reversed_field)
setattr(SetattrReversed, 'title_reversed', reversed_field)


class SetattrSameField(models.Model):
    _name = 'setattr_fields.same_field'
    _description = 'SetattrSameField'
    _rec_name = 'title_same_field'
    _order = 'title_same_field_too'


same_field = fields.Char()
setattr(SetattrSameField, 'title_same_field', same_field)
same_field.__set_name__(SetattrSameField, 'title_same_field')
same_field = fields.Char()
setattr(SetattrSameField, 'title_same_field_too', same_field)
same_field.__set_name__(SetattrSameField, 'title_same_field_too')


# one of the two calls adds no field


class SetattrAlone(models.Model):
    _name = 'setattr_fields.alone'
    _description = 'SetattrAlone'
    _rec_name = 'title_alone'
    _order = 'title_alone_in_loop'


setattr(SetattrAlone, 'title_alone', fields.Char())
for added_name in ('title_alone_in_loop',):
    alone_field = fields.Char()
    setattr(SetattrAlone, added_name, alone_field)


class SetattrAloneInFunction(models.Model):
    _name = 'setattr_fields.alone_in_function'
    _description = 'SetattrAloneInFunction'
    _rec_name = 'title_alone_in_function'


def add_alone(cls, name):
    field = fields.Char()
    setattr(cls, name, field)


add_alone(SetattrAloneInFunction, 'title_alone_in_function')


class SetattrNameAlone(models.Model):
    _name = 'setattr_fields.name_alone'
    _description = 'SetattrNameAlone'
    _rec_name = 'title_name_alone'


name_alone_field = fields.Char()
name_alone_field.__set_name__(SetattrNameAlone, 'title_name_alone')


# the two calls are for different names, classes, fields or bodies


class SetattrTwoNames(models.Model):
    _name = 'setattr_fields.two_names'
    _description = 'SetattrTwoNames'
    _rec_name = 'title_two_names'
    _order = 'title_other_name'


two_names_field = fields.Char()
setattr(SetattrTwoNames, 'title_two_names', two_names_field)
two_names_field.__set_name__(SetattrTwoNames, 'title_other_name')


class SetattrTwoClasses(models.Model):
    _name = 'setattr_fields.two_classes'
    _description = 'SetattrTwoClasses'
    _rec_name = 'title_two_classes'


class SetattrTwoClassesToo(models.Model):
    _name = 'setattr_fields.two_classes_too'
    _description = 'SetattrTwoClassesToo'
    _rec_name = 'title_two_classes_too'


two_classes_field = fields.Char()
setattr(SetattrTwoClasses, 'title_two_classes', two_classes_field)
two_classes_field.__set_name__(SetattrTwoClassesToo, 'title_two_classes')
setattr(SetattrTwoClasses, 'title_two_classes_too', two_classes_field)
two_classes_field.__set_name__(SetattrTwoClassesToo, 'title_two_classes_too')


class SetattrTwoFields(models.Model):
    _name = 'setattr_fields.two_fields'
    _description = 'SetattrTwoFields'
    _rec_name = 'title_two_fields'


setattr(SetattrTwoFields, 'title_two_fields', two_classes_field)
two_names_field.__set_name__(SetattrTwoFields, 'title_two_fields')


class SetattrTwoBodies(models.Model):
    _name = 'setattr_fields.two_bodies'
    _description = 'SetattrTwoBodies'
    _rec_name = 'title_two_bodies'


two_bodies_field = fields.Char()
setattr(SetattrTwoBodies, 'title_two_bodies', two_bodies_field)


def set_name_only():
    two_bodies_field.__set_name__(SetattrTwoBodies, 'title_two_bodies')


set_name_only()


# what adds no field


class SetattrValues(models.Model):
    _name = 'setattr_fields.values'
    _description = 'SetattrValues'
    _rec_name = 'title_of_values'


def plain_function(self):
    return 1


plain_property = property(plain_function)
setattr(SetattrValues, 'title_of_values', plain_property)
plain_property.__set_name__(SetattrValues, 'title_of_values')
field_class = fields.Char
setattr(SetattrValues, 'title_of_values', field_class)
field_class.__set_name__(SetattrValues, 'title_of_values')
field_of_all = fields.Char()
setattr(models.BaseModel, 'title_of_values', field_of_all)  # every model would have it
field_of_all.__set_name__(models.BaseModel, 'title_of_values')


class SetattrShadowed(models.Model):
    _name = 'setattr_fields.shadowed'
    _description = 'SetattrShadowed'
    _rec_name = 'title_of_shadowed'


def add_with_own_setattr():
    def setattr(target, name, value):
        return target, name, value
    field = fields.Char()
    setattr(SetattrShadowed, 'title_of_shadowed', field)
    field.__set_name__(SetattrShadowed, 'title_of_shadowed')


add_with_own_setattr()


class SetattrUnknown(models.Model):
    _name = 'setattr_fields.unknown'
    _description = 'SetattrUnknown'
    _rec_name = 'title_of_unknown'


def unknown_class(name):
    return globals()[name]


unknown_field = fields.Char()
setattr(unknown_class('SetattrUnknown'), 'title_of_unknown', unknown_field)
unknown_field.__set_name__(unknown_class('SetattrUnknown'), 'title_of_unknown')


class SetattrOwnClass(models.Model):
    _name = 'setattr_fields.own_class'
    _description = 'SetattrOwnClass'
    _rec_name = 'title_of_type'

    # the class of the registry, whose fields are collected already
    def _register_hook(self):
        field = fields.Char()
        setattr(type(self), 'title_of_type', field)
        field.__set_name__(type(self), 'title_of_type')


# functions


class SetattrInFunction(models.Model):
    _name = 'setattr_fields.in_function'
    _description = 'SetattrInFunction'
    _rec_name = 'title_in_function'


def add_in_function():
    field = fields.Char()
    setattr(SetattrInFunction, 'title_in_function', field)
    field.__set_name__(SetattrInFunction, 'title_in_function')


add_in_function()


class SetattrGiven(models.Model):
    _name = 'setattr_fields.given'
    _description = 'SetattrGiven'
    _rec_name = 'title_given'
    _order = 'titel_given'


class SetattrGivenField(models.Model):
    _name = 'setattr_fields.given_field'
    _description = 'SetattrGivenField'
    _rec_name = 'title_given_field'


class SetattrGivenKeywords(models.Model):
    _name = 'setattr_fields.given_keywords'
    _description = 'SetattrGivenKeywords'
    _rec_name = 'title_given_keywords'


class SetattrGivenNames(models.Model):
    _name = 'setattr_fields.given_names'
    _description = 'SetattrGivenNames'
    _rec_name = 'title_given_names'


class SetattrNotGiven(models.Model):
    _name = 'setattr_fields.not_given'
    _description = 'SetattrNotGiven'
    _rec_name = 'title_not_given'
    _order = 'title_given_plain'


def add_given(cls: type[models.Model], name):
    if not cls:
        return
    field = fields.Char()
    setattr(cls, name, field)
    field.__set_name__(cls, name)


def add_given_field(cls, name, field):
    setattr(cls, name, field)
    field.__set_name__(cls, name)


def add_keywords(name, *, cls):
    field = fields.Char()
    setattr(cls, name, field)
    field.__set_name__(cls, name)


def add_never_called(cls):
    field = fields.Char()
    setattr(cls, 'title_not_given', field)
    field.__set_name__(cls, 'title_not_given')


add_given(SetattrGiven, 'title_given')
add_given_field(SetattrGivenField, 'title_given_field', fields.Char())
add_given_field(SetattrNotGiven, 'title_given_plain', plain_function)
add_given_field(SetattrNotGiven, 'title_given_plain')
add_keywords(cls=SetattrGivenKeywords, name='title_given_keywords')
for added_name in ('title_given_names',):
    add_given(SetattrGivenNames, added_name)


class SetattrPrefixed(models.Model):
    _name = 'setattr_fields.prefixed'
    _description = 'SetattrPrefixed'
    _rec_name = 'other_title'


def add_prefixed(cls, name):
    name = f'other_{name}'
    field = fields.Char()
    setattr(cls, name, field)
    field.__set_name__(cls, name)


add_prefixed(SetattrPrefixed, 'title')


class SetattrImported(models.Model):
    _name = 'setattr_fields.imported'
    _description = 'SetattrImported'
    _rec_name = 'title_imported'


class SetattrImportedDotted(models.Model):
    _name = 'setattr_fields.imported_dotted'
    _description = 'SetattrImportedDotted'
    _rec_name = 'title_imported_dotted'


class SetattrImportedNothing(models.Model):
    _name = 'setattr_fields.imported_nothing'
    _description = 'SetattrImportedNothing'
    _rec_name = 'title_imported_nothing'


from . import setattr_tools
from .setattr_tools import add_nothing, add_one
add_one(SetattrImported, 'title_imported')
setattr_tools.add_one(SetattrImportedDotted, 'title_imported_dotted')
add_nothing(SetattrImportedNothing, 'title_imported_nothing')


# the class of a loop


class SetattrFirst(models.Model):
    _name = 'setattr_fields.first'
    _description = 'SetattrFirst'
    _rec_name = 'title_in_loop'


class SetattrSecond(models.Model):
    _name = 'setattr_fields.second'
    _description = 'SetattrSecond'
    _rec_name = 'title_in_second_loop'


for looped in (SetattrFirst, SetattrSecond):
    looped_field = fields.Char()
    setattr(looped, 'title_in_loop', looped_field)
    looped_field.__set_name__(looped, 'title_in_loop')


class SetattrRule(models.Model):
    _name = 'setattr_fields.rule'
    _description = 'Setattr Rule'

    def search_rules(self):
        self.env['ir.rule'].search([('global', '=', True)])
        self.env['ir.rule'].search([('globl', '=', True)])


# `locals()[name] = field` in the body of the class


class LocalsDemo(models.Model):
    _name = 'setattr_fields.locals'
    _description = 'Locals Demo'
    _rec_name = 'title_in_body'

    for body_name in ('title_in_body', 'code_in_body'):
        locals()[body_name + ''] = fields.Char()


class LocalsLiteral(models.Model):
    _name = 'setattr_fields.locals_literal'
    _description = 'Locals Literal'
    _rec_name = 'title_literal_in_body'
    _order = 'titel_literal_in_body'

    vars()['title_literal_in_body'] = fields.Char()


class LocalsValues(models.Model):
    _name = 'setattr_fields.locals_values'
    _description = 'Locals Values'
    _rec_name = 'title_of_local_value'

    for body_name in ('one', 'two'):
        locals()[body_name] = 5

    def fill(self, name):
        locals()[name] = fields.Char()


class LocalsUpdate(models.Model):
    _name = 'setattr_fields.locals_update'
    _description = 'Locals Update'
    _rec_name = 'title_of_update'

    locals().update({'title_of_%s' % body_name: fields.Char() for body_name in ('update', 'other')})
