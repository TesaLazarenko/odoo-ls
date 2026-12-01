# Odoo 19/20: annotations naming a class defined later or the class itself (future import).
from odoo.orm.domains import Domain


def probe(model):
    d1 = Domain.AND([])  # 6: -> Domain inside class Domain
    d2 = Domain('name', '=', 'x').optimize(model)  # 7: -> Domain
    d1.optimize()  # 8: OLS01007 if Domain is known
    return d1, d2
