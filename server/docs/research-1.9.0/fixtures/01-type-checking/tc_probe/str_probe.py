# Is a whole-string annotation the type `str` (with its value) or unknown? env[...] reports an
# unknown model name when it knows the string value.
from odoo import models


def ret_str(x) -> "no.such.model":  # 6
    return x


class StrProbe(models.AbstractModel):
    _name = 'tc.str.probe'
    _description = 'x'

    def m(self, j: "no.such.model2"):  # 14
        self.env[j]  # 15
        self.env[ret_str(1)]  # 16
        self.env["no.such.model3"]  # 17: control
