from odoo.tests import Form


def fill(env):
    f = Form(env['res.partner'])    # odoo.tests.form.Form: fields through __getattr__/__setattr__
    f.name = "x"
    f.name.upper(1)                 # probe: the value of a char field is a str -> OLS01007 would show it is typed
    f.child_ids.new()               # O2MProxy.new()
    f.nonexistent                   # AttributeError in Odoo (not a field of res.partner): not reported
    return f.save().name
