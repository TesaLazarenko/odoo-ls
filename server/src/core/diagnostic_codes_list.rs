// This file contains only the list of diagnostic codes and their documentation for OdooLS diagnostics.
// Each entry is a doc comment and a code, followed by its default severity and message template.
//
// To add a new code, add it here in the same format.
/*
Error codes for OdooLS diagnostics are in the format:
OLS<Section><CodeNumber> (OLSXXYYY)
Sections:
- Python / Syntax 01
- Import, unused names 02
- Odoo / inheritance, model dependency, missing dependencies ,modules... 03
    - 033XX: Deprecations
- Manifest 04
- XML/CSV 05
- JavaScript/TypeScript 06
 */

diagnostic_codes! {
/**
See the error message to get the details from Ruff
*/
OLS01000, DiagnosticSetting::Error, "Unable to parse Python file: {0}",
/**
* The symbol you used as a base class can not be resolved.
* Be sure that the symbol is referring to a valid python class.
*/
OLS01001, DiagnosticSetting::Warning, "{0} not found",
/**
* The symbol you used as a base class is not a class, or not evaluated to a class.
* Be sure that the symbol is referring to a valid python class.
*/
OLS01002, DiagnosticSetting::Warning, "{0} not found",
/**
* A base class that has multiple possible definitions. No longer reported: one definition runs, and the server takes
* the first one (the `try` or `if` branch).
*/
OLS01003, DiagnosticSetting::Warning, "Multiple definition found for base class",
/**
*/
OLS01004, DiagnosticSetting::Error, "Non-static method should have at least one parameter",
/**
*/
OLS01005, DiagnosticSetting::Error, "First Argument to super must be a class",
/**
*/
OLS01006, DiagnosticSetting::Error, "Super calls outside a class scope must have at least one argument",
/**
* Number of positional arguments given as parameter to the function is wrong.
*/
OLS01007, DiagnosticSetting::Error, "{0} takes {1} positional arguments but {2} was given",
/**
* You gave a named parameter that is not present in the function definition.
*/
OLS01008, DiagnosticSetting::Error, "{0} got an unexpected keyword argument '{1}'",
/**
 * Arguments are not valid for all function or method definitions
 */
OLS01009, DiagnosticSetting::Warning, "Arguments are not valid for all function or method definitions",
/**
 * Arguments are not valid for all function or method definitions
 */
OLS01010, DiagnosticSetting::Error, "Missing keyword-only argument(s): {0}",
/**
 * A positional-only parameter was passed as a keyword argument
 */
OLS01011, DiagnosticSetting::Error, "{0} got some positional-only arguments passed as keyword arguments: '{1}'",
/**
 * A name is used at run time, but it is declared only under `if TYPE_CHECKING:` (a type checker sees it, Python does not).
 */
OLS01012, DiagnosticSetting::Warning, "{0} is defined only under TYPE_CHECKING: NameError when this code runs",
/**
* A value (of a type known for sure) or a module of the standard library does not have the attribute. It raises AttributeError.
*/
OLS01013, DiagnosticSetting::Warning, "'{0}' is not an attribute of {1}",
/**
* An operator is given two values that it does not take together (`"x" + 5`). It raises TypeError.
*/
OLS01014, DiagnosticSetting::Warning, "The operator '{0}' does not take {1} and {2}",
/**
* A value is used as what it is not: a number that is called, iterated or given an index. It raises TypeError.
*/
OLS01015, DiagnosticSetting::Warning, "{0} does not support {1}",
/**
* A value has no such item: a key that its `TypedDict` does not declare, an index out of a tuple, a string index of a list.
*/
OLS01016, DiagnosticSetting::Warning, "There is no {0} in {1}",
/**
* An argument, a returned value or a variable has a value of another type than its annotation says.
*/
OLS01017, DiagnosticSetting::Warning, "{0} is declared {1}, but is given {2}",
/**
* A name that is read is defined nowhere: not in the file, nor is it a builtin; or a variable of a function is read above every statement that assigns it. It raises NameError.
*/
OLS01018, DiagnosticSetting::Error, "{0}",
/**
* Python refuses the statement whatever the values are: `raise "text"`, `with 5:`, a wrong number of values to unpack. It raises TypeError or ValueError.
*/
OLS01019, DiagnosticSetting::Error, "This always fails: {0}",
/**
* The attribute is a property without a setter. Assigning it raises AttributeError.
*/
OLS01020, DiagnosticSetting::Error, "'{0}' of {1} is a property without a setter: it cannot be assigned",
/**
* A function is declared to return a value or None (`-> str | None`, `re.match`), or a field that is not required may be empty (False), and the attribute is read without a check. Disabled by default.
*/
OLS01021, DiagnosticSetting::Disabled, "The value may be {1}, which has no '{0}'",
/**
* The default of a parameter is None, which its annotation does not tell (`value: str = None`). Disabled by default.
*/
OLS01022, DiagnosticSetting::Disabled, "The default of '{0}' is None, but it is declared {1}",
/**
* Check your python environment, the effective your sys.path and your addon paths.
*/
OLS02001, DiagnosticSetting::Warning, "{0} not found",
/**
* The extension failed to evaluate a symbol. This occurs more specifically when the extension detect a loop in the imports.
* If your code is working fine, it can happen if you use too many "import *" that can break the extension flow for now.
*/
OLS02002, DiagnosticSetting::Warning, "Failed to evaluate {0}",
/**
* An import whose name is never used in the file: editors show it greyed out. An import that is needed all the same (another file imports the name from this one, or importing the module has an effect) is kept with `# noqa: F401`, with `import name as name` or with the name in `__all__`.
* An import that may fail (in a `try` that handles `ImportError`) is not reported, nor those of an `__init__.py`, except the imports of the `__init__.py` of an Odoo module that come from outside the module.
*/
OLS02003, DiagnosticSetting::Hint, "'{0}' is imported but never used in this file",
/**
* A variable of a function that is assigned but never read, also by `with ... as name` and `:=`, or the name of an `except ... as name` anywhere: editors show it greyed out. Disabled by default, as PyCharm and Pylance have such a check of their own; `OLS02004 = "Hint"` in the `diagnostic_settings` of the configuration enables it.
* Not reported: names that start with `_`, `context` (Odoo reads the language of a translation from it), parameters that get no other value, names unpacked from several values, the names of `for` and `match`. A variable that is needed all the same is kept with `# noqa: F841` or with a name that starts with `_`.
*/
OLS02004, DiagnosticSetting::Disabled, "'{0}' is assigned but never used",
/**
* Code after a `return`, a `raise`, a `continue` or a `break` of the same block never runs: editors show it greyed out.
*/
OLS02005, DiagnosticSetting::Hint, "This code never runs",
/**
* A function or a method is defined again below in the same block, with no use between: only the last one stays. A test method that is hidden so never runs.
*/
OLS02006, DiagnosticSetting::Warning, "'{0}' is defined again on line {1}: this definition is lost",
/**
* `assert (condition, "message")` tests a tuple that is not empty: it never fails.
*/
OLS02007, DiagnosticSetting::Warning, "An assert of a tuple is always true: remove the parentheses",
/**
* The function is `async def`: calling it without `await` only makes a coroutine, and nothing runs.
*/
OLS02008, DiagnosticSetting::Warning, "'{0}' is async: without 'await' the call does nothing",
/**
* A function in a condition is always true: the parentheses of the call are missing.
*/
OLS02009, DiagnosticSetting::Warning, "'{0}' is a function: the condition is always true",
/**
* The function is declared to return a value, and gives None when it comes to its end.
*/
OLS02010, DiagnosticSetting::Warning, "'{0}' is declared to return a value, but may end without a return",
/**
* The name is declared `Final`, and is assigned again.
*/
OLS02011, DiagnosticSetting::Warning, "'{0}' is Final, but is assigned again",
/**
* The method overrides another one of the model, and requires an argument that those who call it do not give.
*/
OLS02012, DiagnosticSetting::Warning, "'{0}' requires the argument '{1}', which the method it overrides does not take",
/**
* With the Environment (often via self.env, or in @api.returns, you are trying to get a recordset of a model that is not defined in the current module or in the dependencies of the current module.
* Even if it could work, this is strongly not recommended, as the model you are referring to could be not available on a live database.
* Do not forget that even if your model is in an auto-installed module, it can be uninstalled by a user.
*/
OLS03001, DiagnosticSetting::Error, "This model is not in the dependencies of your module.",
/**
* With the Environment (often via self.env, or in @api.returns, you are trying to get a recordset of a model that is unknown by OdooLS.
* It means that if the model exists in the codebase, OdooLS is not aware of it.
* Check the addons path you provided to be sure that the module declaring this model is in an addon path.
*/
OLS03002, DiagnosticSetting::Error, "Unknown model. Check your addons path",
/**
* The symbol you are importing is in a module that is not in the dependencies of the current module.
* You should check the dependencies in the __manifest__.py file of your module.
*/
OLS03003, DiagnosticSetting::Error, "{0} is not in the dependencies of the module",
/**
* The declared model is specifying an inheritance to a model that is not declared in the visible modules by the current one.
* Consider updating the manifest of your module to include the relevant module.
*/
OLS03004, DiagnosticSetting::Error, "Model is inheriting from a model not declared in the dependencies of the module. Check the manifest.",
/**
* The extension found some classes inheriting this model, but didn't find any class that declare it first, with only a _name.
*/
OLS03005, DiagnosticSetting::Error, "This model is inherited, but never declared.",
/**
* The provided domain is not a list of tuples. A domain should be in the form [("field", "operator", "value")]
*/
OLS03006, DiagnosticSetting::Error, "Domains should be a list of tuples",
/**
* Tuples in a domain should contains 3 elements: ("field", "operator", "value")
*/
OLS03007, DiagnosticSetting::Error, "Domain tuple should have 3 elements",
/**
* For an string that represents an operator in a search domain, the only valid values are '&', '|' or '!'
*/
OLS03008, DiagnosticSetting::Error, "A String value in search domain tuple should be '&', '|' or '!'",
/**
* Comparison operators in search domain tuples should be of one of these values:
* "=", "!=", ">", ">=", "<", "<=", "=?", "=like", "like", "not like", "ilike", "not ilike", "=ilike", "in", "not in", "child_of", "parent_of", "any", "not any"
* From saas-18.2, also "not =like" and "not =ilike"
*/
OLS03009, DiagnosticSetting::Error, "Invalid comparison operator",
/**
* If you use a search domain operator (&, ! or |, they should be followed by tuples or lists.
*/
OLS03010, DiagnosticSetting::Error, "Missing tuple after a search domain operator",
/**
* In a search domain, the first element of a tuple must be a member of the model, or of any model in a relation if expression contains "." (see documentation)
*/
OLS03011, DiagnosticSetting::Error, "Invalid search domain field: {0} is not a member of {1}",
/**
* In a search domain, when using a dot separator on a Date field, you can use the following granularities to access part of the date:
* "year_number", "quarter_number", "month_number", "iso_week_number", "day_of_week", "day_of_month", "day_of_year", "hour_number", "minute_number", "second_number"
*/
OLS03012, DiagnosticSetting::Error, "Invalid search domain field: Unknown date granularity",
/**
* In a search domain, when using a dot separator, it should be used either on a Date or Relational field.
* If you used a relational field and get this error, check that the comodel of this field is valid.
*/
OLS03013, DiagnosticSetting::Error, "Invalid search domain field: Invalid dot notation",
/**
* In related keyword argument, decorators api.onchange/depends/constrains, the _order of a model,
* the order of a search method or the key of `sorted` given as a string, the field provided should
* exist and be able to be resolved from current module
*/
OLS03014, DiagnosticSetting::Error, "Field does not exist on model or not in dependencies",
/**
* In relational fields, comodel_name's value supplied exists but is not in dependencies
*/
OLS03015, DiagnosticSetting::Error, "Field comodel_name's value is not in dependencies",
/**
* In relational fields, comodel_name's value does not exist in current configuration
*/
OLS03016, DiagnosticSetting::Error, "Field comodel_name's values does not exist",
/**
* Type of references field in related keyword argument does not match the current field
*/
OLS03017, DiagnosticSetting::Error, "Related field is not of the same type",
/**
* For compute, search, inverse arguments, this error is shown when the method is not found on the current model
*/
OLS03018, DiagnosticSetting::Error, "Method does not exist on current model",
/**
* The compute method is set to modify a certain field(s).
* Consider marking the modified field with the compute method
*/
OLS03019, DiagnosticSetting::Warning, "Compute method not set to modify this field",
/**
 * _name is set on a class which creates a model, but the name is already used by another model.
 * Hence, this model is shadowing an existing model.
 */
OLS03020, DiagnosticSetting::Warning, "Model {0} is shadowing an existing model in dependencies",
/**
 * On a One2many field, the inverse_name should be a field on the comodel.
 */
OLS03021, DiagnosticSetting::Error, "Inverse field {0} does not exist on comodel {1}",
/**
 * On a One2many field, the inverse_name should be a field on the comodel that is a Many2one or a Many2oneReference to the current model,
 * or an Integer (the id of a res_model/res_id pair, which Odoo supports without the inverse cache).
 */
OLS03022, DiagnosticSetting::Error, "Inverse field is neither a Many2one, a Many2oneReference nor an Integer field",
/**
 * On a One2many field, the inverse_name should be a field on the comodel that is a Many2one to the current model
 * -> current_model is not right
 */
OLS03023, DiagnosticSetting::Error, "Inverse field {0} is not pointing to the current model {1}, but rather to {2}",
/**
 * Models declared in a function are not supported by OdooLS. This info is indicating that no features will be enabled for this model.
 */
OLS03024, DiagnosticSetting::Info, "Models declared in a function are not supported by OdooLS. OdooLS will use it as a normal class for the rest of the function only",
/**
* The 'access' operator in search domain tuples was introduced in 19.3. Thus it is only a valid operator from this version.
*/
OLS03025, DiagnosticSetting::Error, "Invalid comparison operator: 'access' is only available from Odoo version 19.3",
/**
* Invalid value for operator: 'access'; The value should be one of 'read', 'write', 'create', or 'unlink'
*/
OLS03026, DiagnosticSetting::Error, "Invalid value for operator: 'access'; The value should be one of 'read', 'write', 'create', or 'unlink'",
/**
* Invalid field for operator: 'access'; The field should be a model id or a Many2One field to a model
*/
OLS03027, DiagnosticSetting::Error, "Invalid field for operator: 'access'; The field should be a model id or a Many2One field to a model",
/**
* You are accessing a method or field that only exists because of a model extension (_inherit)
* declared in a module that is not in the dependencies of the current module. This works only
* because that module currently happens to be installed alongside yours ("indirect inheritance")
* and can break if it's ever made optional or uninstalled. Add it to your manifest's depends.
*/
OLS03028, DiagnosticSetting::Warning, "'{0}' is only defined through indirect inheritance from module '{1}', which are not declared as a dependency",
/**
* Invalid order string, like the `_order` of a model or the `order` of a search method.
* Either a malformed string or an invalid field/property combination or a wrong keyword.
* An item names a field and at most one property of it (`regex_order`).
* Also the key of `sorted` given as a string: before 19.0 the name of one field, nothing else (no
* direction, `,`, `.` nor space); from 19.0 an order, where an item may add a `:func`, and a relational
* field must be a many2one, with no property or `.id`. An empty key is invalid in all versions.
*/
OLS03029, DiagnosticSetting::Error, "Invalid order: {0}",
/**
* A path through a `Properties` field names one property of it, and nothing after: `properties.my_prop`.
* The name of a property has only lowercase letters, digits and `_` (`check_property_field_value_name`).
* Before 18.1, a property is compared with `=`, `!=`, `<`, `<=`, `>`, `>=`, `in`, `not in`, `like`,
* `ilike`, `not like` and `not ilike` only.
*/
OLS03030, DiagnosticSetting::Error, "Invalid search domain field: {0}",
/**
* A value Odoo cannot store in the field: it raises on it, or empties the field instead. Reported on an
* assignment to a field of records (`records.sequence = "x"`), on the values given to `create`, `write`,
* `copy`, `update` or `new`, and on the items an override of these methods sets in them
* (`vals["sequence"] = "x"`) when their type is `ValuesType` or is taken from the overridden method.
*/
OLS03031, DiagnosticSetting::Error, "Field '{0}' of model '{1}' is {2}: it cannot take {3}",
/**
* The format string of a translation (`_("...", ...)`, `_lt(...)`, `self.env._(...)`) or of a logger
* (`_logger.info("...", ...)`) cannot be formatted with the arguments given: Python refuses the string, the
* number of arguments is not the number of its placeholders, a key has no argument, or positional and
* keyword arguments are mixed. The translation raises; the logger prints a logging error instead of the message.
* Only a literal string is checked, and not a call that spreads its arguments (`*args`, `**kwargs`).
*/
OLS03032, DiagnosticSetting::Warning, "Format string: {0}",
/**
* The format string of a translation or of a logger is formatted, but not as written: a keyword argument
* of a translation is not used in the string, or the string of a logger has placeholders and no argument,
* and is logged as it is.
*/
OLS03033, DiagnosticSetting::Warning, "Format string: {0}",
/**
* The attribute read on records is no member of their model: no field, method nor attribute of the model, of the
* models it inherits and of their Python classes, in any module the server knows.
* Reported only when the model is known entirely: not on an abstract model (its methods run on the records
* of the models that inherit it), nor when a base class or a module of `depends` is not found, nor on a name of a
* manual field (`x_...`) or of a field that `setattr` and `__set_name__`, or `locals()[name]` in the class body, may add
* to the model. Nor when the value may be of another type, which the server does not know.
*/
OLS03034, DiagnosticSetting::Warning, "'{0}' is not a member of model '{1}'",
/**
* A literal compared with a `Selection` field, given to it or searched in a domain is none of its values, in any module
* the server knows: the comparison is always false, and Odoo refuses to store the value.
* Not told when a declaration of the field has a selection that cannot be read (a method, a function, `related`), nor
* on a field of an abstract model.
*/
OLS03035, DiagnosticSetting::Warning, "'{0}' is not a value of the selection field '{1}' of model '{2}'",
/**
* An aggregate of `_read_group` (`"amount:sum"`) ends with a function that Odoo does not know. It raises on it.
*/
OLS03036, DiagnosticSetting::Error, "'{0}' is not an aggregate function",
/**
* A domain compares a field with a value that the database cannot compare it with: a text that is no number or no date,
* records in place of their ids, or before 18.2 a single value after `in`. The search raises.
*/
OLS03037, DiagnosticSetting::Error, "Field '{0}' of model '{1}' is {2}: it cannot be compared with {3}",
/**
* A command given to a One2many or Many2many field starts with a number that is none of `Command` (0 to 6).
*/
OLS03038, DiagnosticSetting::Error, "{0} is not a command of the field '{1}'",
/**
* The parameter `ondelete` of a field takes one of a few values: "set null", "restrict" and "cascade" (the last two only for a Many2many).
*/
OLS03039, DiagnosticSetting::Error, "'{0}' is not a value of 'ondelete' of a {1}",
/**
* A translation (`_()`, `_lt()`, `env._()`) is given an f-string with values. Odoo looks a translation up by the text it is
* given, and the translation files hold the text of the source: this one is never found. Also the reason of OLS03041 to
* OLS03043. Not told in tests.
*/
OLS03040, DiagnosticSetting::Warning, "The text is never translated: give the values of the f-string as arguments of the translation",
/**
* A translation is given a text whose values are put in with `%` before: `_("Hello %s" % name)`.
*/
OLS03041, DiagnosticSetting::Warning, "The text is never translated: '%' puts the values in before the translation, give them as its arguments",
/**
* A translation is given a text whose values are put in with `format` before: `_("Hello {}".format(name))`.
*/
OLS03042, DiagnosticSetting::Warning, "The text is never translated: 'format' puts the values in before the translation, give them as its arguments",
/**
* A translation is given a text joined with a value: `_("Hello " + name)`.
*/
OLS03043, DiagnosticSetting::Warning, "The text is never translated: it is joined with a value before the translation, give the value as an argument",
/**
* A translation is given one of two texts: `_("Yes" if ok else "No")`. The translation files get them joined ("YesNo").
*/
OLS03044, DiagnosticSetting::Warning, "The texts are never translated: translate each of them, not the choice between them",
/**
* The text of an error that Odoo shows to the user (`UserError`, `ValidationError`, `AccessError`, `MissingError`) is
* written there and is not translated. Not told in tests, nor for a text without words.
*/
OLS03045, DiagnosticSetting::Info, "The text of {0} is not translated",
/**
* `_()` of Odoo is called while the module is loaded, in the body of the file or of a class: the language of the user is
* not known then, and it gives the text as written. `LazyTranslate`, `_lt` before Odoo 18, translates when the text is shown.
*/
OLS03046, DiagnosticSetting::Warning, "'_' translates nothing while the module is loaded, use {0}",
/**
* The parameters given to a query (`cr.execute`, `cr.executemany`, `cr.execute_values`, `SQL(...)` of Odoo) do not fit the
* placeholders of its text: another number of them, a name that is missing, or both kinds together. The query raises.
* Only a literal text with parameters written in the call is checked, and not under `assertRaises`.
*/
OLS03047, DiagnosticSetting::Error, "SQL query: {0}",
/**
* A text field of a record (`Char`, `Text`, `Html`) is put into the text of a query, by an f-string, `%`, `.format`, `+` or
* `join`. A quote in it breaks the query, or changes what it does: SQL injection. Not told in tests.
* `# pylint: disable=sql-injection` and `# noqa: S608` turn it off, for a line or, on a line of their own, for the rest of the block.
*/
OLS03048, DiagnosticSetting::Warning, "SQL injection: the field '{0}' is put into the text of the query, give it as a parameter",
/**
* What the browser sent (a parameter of a method with `@route`, `request.params`, `request.httprequest.args`...) is put into
* the text of a query, without a check among constants before. Not told in tests; turned off as OLS03048.
*/
OLS03049, DiagnosticSetting::Warning, "SQL injection: '{0}' comes from the browser and is put into the text of the query, give it as a parameter",
/**
* Form is no longer available on odoo.tests.common, thus it should not be imported from there.
*/
OLS03301, DiagnosticSetting::Warning, "Deprecation Warning: Since 17.0: odoo.tests.common.Form is deprecated, use odoo.tests.Form",
/**
* Deprecation Warning
*/
OLS03302, DiagnosticSetting::Warning, "The active key is deprecated",
/**
 * XML Defined Model with the same name already exists. This can lead to unexpected behavior.
 */
OLS03303, DiagnosticSetting::Warning, "Model {0} is already defined in XML. This can lead to unexpected behavior.",
/**
* Since Odoo 20.0, `odoo.tools.ormcache` and `odoo.tools.cache` are given by the `__getattr__` of `odoo.tools` with a
* DeprecationWarning: they are in `odoo.api` (`odoo.orm.cache`).
*/
OLS03304, DiagnosticSetting::Warning, "Deprecation Warning: Since 20.0 import {0} from odoo.api",
/**
* A __manifest__.py file should be evaluated with a literal_eval to a single dictionary.
* Do not store any other information in it.
*/
OLS04001, DiagnosticSetting::Error, "A manifest should contain exactly one dictionary",
/**
* A __manifest__.py dictionary should have at most one definition per key
*/
OLS04002, DiagnosticSetting::Error, "A manifest should not have duplicate keys",
/**
* The name key on the __manifest__.py should be a string
*/
OLS04003, DiagnosticSetting::Error, "The name of the module should be a string",
/**
* "depends" value in module manifest should be a list
*/
OLS04004, DiagnosticSetting::Error, "The depends value should be a list",
/**
* Values in the manifest's "depends" list should be strings
*/
OLS04005, DiagnosticSetting::Error, "The depends key should be a list of strings",
/**
* A module cannot have its own name as a dependency in its manifest
*/
OLS04006, DiagnosticSetting::Error, "A module cannot depend on itself",
/**
* "data" value in module manifest should be a list
*/
OLS04007, DiagnosticSetting::Error, "The data value should be a list",
/**
* Values in the manifest's "data" list should be strings
*/
OLS04008, DiagnosticSetting::Error, "The data key should be a list of strings",
/**
* Keys of the dictionary in manifest files have to be string literals
*/
OLS04009, DiagnosticSetting::Error, "Manifest keys should be strings",
/**
* Module has dependency on a dependency that is either wrong or does not exist.
* Check that module folder exists, and it contains __init__.py and __manifest__.py
*/
OLS04010, DiagnosticSetting::Error, "Module {0} depends on {1} which is not found. Please review your addons paths",
/**
* Dict unpacking should be avoided. Do not create a dictionary with values that must be unpacked like in {"a":1, **d}
*/
OLS04011, DiagnosticSetting::Error, "Do not use dict unpacking to build your manifest",
/**
* Module dependency cycle: make sure nested dependencies are correct
*/
OLS04012, DiagnosticSetting::Error, "Module dependency: module {0} depends on current module",
/**
* The assets value should be a dictionnary
*/
OLS04013, DiagnosticSetting::Error, "The assets value should be a dictionary",
/**
* 'OR' Expression is not allowed in assets definition.
*/
OLS04014, DiagnosticSetting::Error, "'OR' Expression is not allowed in assets definition.",
/**
* Bundle name should be expressed with strings
*/
OLS04015, DiagnosticSetting::Error, "Bundle name should be expressed with strings",
/**
* Bundle content should be expressed with a list of strings
*/
OLS04016, DiagnosticSetting::Error, "Bundle content should be expressed with a list of strings",
/**
* An element of a bundle should be a string or a tuple of ('action': string, 'path': string)
*/
OLS04017, DiagnosticSetting::Error, "An element of a bundle should be a string or a tuple of ('action': string, 'path': string)",
/**
* Tuple element should be a string
*/
OLS04018, DiagnosticSetting::Error, "Tuple element should be a string in asset bundle definition",
/**
* Unknown action value for a tuple element.
*/
OLS04019, DiagnosticSetting::Error, "Unknown action value for a tuple element. Values are 'prepend', 'append', 'replace', 'before', 'after', 'include' or 'remove'.",
/**
* Unknown action value for a tuple element.
*/
OLS04020, DiagnosticSetting::Error, "Unexpected tuple length. Tuple should be {0} elements long.",
/**
* Odoo loads the first module of a name it finds in the addons paths (`odoo/addons`, the addons paths
* of the configuration, then the `addons` folder of Odoo if they do not list it): a module of the
* same name in a later path is not loaded, and the server does not analyze it either.
*/
OLS04021, DiagnosticSetting::Warning, "Module {0} is not loaded: the addons path {1} comes first and has a module of the same name",
/**
* Parsing error in XML file
*/
OLS05000, DiagnosticSetting::Error, "Unable to parse XML file: {0}",
/**
* The XML ID you referenced has not been found in any XML in this module or its dependencies
*/
OLS05001, DiagnosticSetting::Error, "Unknown XML ID",
/**
* You provided an XML ID that has no module specified. Specify the module which XML_ID belong to with 'module.xml_id'
*/
OLS05002, DiagnosticSetting::Error, "Unspecified module. Add the module name before the XML ID: 'module.xml_id'",
/**
* The given module is unknown
*/
OLS05003, DiagnosticSetting::Error, "Unknown module",
/**
* odoo, openerp and data nodes can not contain this attribute.
*/
OLS05004, DiagnosticSetting::Error, "Invalid attribute",
/**
* This tag is invalid
*/
OLS05005, DiagnosticSetting::Error, "Invalid node tag",
/**
*/
OLS05006, DiagnosticSetting::Error, "menuitem node must contains an id attribute",
/**
* This attribute is not valid in a menuitem node
*/
OLS05007, DiagnosticSetting::Error, "Invalid attribute {0} in menuitem node",
/**
*/
OLS05008, DiagnosticSetting::Error, "Sequence attribute must be a string representing an integer",
/**
*/
OLS05009, DiagnosticSetting::Error, "SubmenuItem is not allowed when action and parent attributes are defined on a menuitem",
/**
*/
OLS05010, DiagnosticSetting::Error, "web_icon attribute is not allowed when parent is specified",
/**
*/
OLS05011, DiagnosticSetting::Error, "Invalid child node {0} in menuitem",
/**
*/
OLS05012, DiagnosticSetting::Error, "parent attribute is not allowed in submenuitems",
/**
*/
OLS05013, DiagnosticSetting::Error, "Invalid attribute {0} in record node",
/**
* A <record> node in XML must have a 'model' attribute.
*/
OLS05014, DiagnosticSetting::Error, "record node must contain a model attribute",
/**
* Only <field> nodes are allowed as children of <record>.
*/
OLS05015, DiagnosticSetting::Error, "Invalid child node {0} in record. Only field node is allowed",
/**
* A <field> node in XML must have a 'name' attribute.
*/
OLS05016, DiagnosticSetting::Error, "field node must contain a name attribute",
/**
* A <field> node cannot have more than one of the following attributes: type, ref, eval, search.
*/
OLS05017, DiagnosticSetting::Error, "field node cannot have more than one of the attributes type, ref, eval or search",
/**
* The content of a <field type="int"> must be a valid integer or 'None'.
*/
OLS05018, DiagnosticSetting::Error, "Invalid content for int field: {0}",
/**
* The content of a <field type="float"> must be a valid float.
*/
OLS05019, DiagnosticSetting::Error, "Invalid content for float field: {0}",
/**
* Only valid child nodes are allowed in <field type="list|tuple">.
*/
OLS05020, DiagnosticSetting::Error, "Invalid child node {0} in list/tuple field",
/**
* <field> or <value> nodes with a 'file' attribute must not have text content.
*/
OLS05021, DiagnosticSetting::Error, "text content is not allowed on a value that contains a file attribute",
/**
* <field> nodes with 'ref', 'eval', or 'search' attributes must not have text content.
*/
OLS05022, DiagnosticSetting::Error, "text content is not allowed on a field with {0} attribute",
/**
* The 'model' attribute is only allowed on <field> nodes with 'eval' or 'search'.
*/
OLS05023, DiagnosticSetting::Error, "model attribute is not allowed on field node without eval or search attribute",
/**
* The 'use' attribute is only allowed on <field> nodes with 'search'.
*/
OLS05024, DiagnosticSetting::Error, "use attribute is only allowed on field node with search attribute",
/**
* The attribute is not valid for <field> nodes.
*/
OLS05025, DiagnosticSetting::Error, "Invalid attribute {0} in field node",
/**
* Only <record> nodes are allowed as children of <field> (except for xml/html fields).
*/
OLS05026, DiagnosticSetting::Error, "Fields only allow 'record' children nodes",
/**
* The 'search' attribute cannot be used together with 'eval', 'type', `file`, or text data on a <value> node.
*/
OLS05027, DiagnosticSetting::Error, "search attribute is not allowed when eval, type, file, or text content is present",
/**
* The 'eval' attribute cannot be used together with 'search', 'type', `file`, or text data on a <value> node.
*/
OLS05028, DiagnosticSetting::Error, "eval attribute is not allowed when search, type, file, or text content is present",
/**
* The 'type' attribute cannot be used together with 'search' or 'eval' on a <value> node.
*/
OLS05029, DiagnosticSetting::Error, "type attribute is not allowed when search or eval attribute is present",
/**
* <value> nodes with a 'file' attribute must not have text content.
*/
OLS05030, DiagnosticSetting::Error, "text content is not allowed on a value that contains a file attribute",
/**
* The 'file' attribute cannot be used together with 'search' or 'eval' on a <value> node.
*/
OLS05031, DiagnosticSetting::Error, "file attribute is not allowed when search or eval attribute is present",
/**
* The attribute is not valid for <value> nodes.
*/
OLS05032, DiagnosticSetting::Error, "Invalid attribute {0} in value node",
/**
* A <delete> node in XML must have a 'model' attribute.
*/
OLS05033, DiagnosticSetting::Error, "delete node must contain a model attribute",
/**
* A <delete> node cannot have both 'id' and 'search' attributes at the same time.
*/
OLS05034, DiagnosticSetting::Error, "delete node cannot have both id and search attributes",
/**
* A <delete> node must have either an 'id' or a 'search' attribute.
*/
OLS05035, DiagnosticSetting::Error, "delete node must have either id or search attribute",
/**
* Empty Value data, text data or file attribute has to be provided on a <value> node.
*/
OLS05036, DiagnosticSetting::Error, "Empty Value data, text data or file attribute has to be provided when `type` attribute is present",
/**
* Empty Value data, one of text data, `file`, `eval`, or `search` has to be provided.
*/
OLS05037, DiagnosticSetting::Error, "Empty Value data, one of text data, `file`, `eval`, or `search` has to be provided",
/**
* You provided an empty XML ID. Please provide a valid XML ID.
*/
OLS05039, DiagnosticSetting::Error, "Empty XML ID. Please provide a valid XML ID.",
/**
* The 'binding_views' attribute must match the required pattern.
*/
OLS05040, DiagnosticSetting::Error, "binding_views attribute must be a comma-separated list of view types matching ^([a-z]+(,[a-z]+)*)?$, found {0}",
/**
* A <report> node must have the specified attribute (string, model, or name).
*/
OLS05041, DiagnosticSetting::Error, "report node must contain a {0} attribute",
/**
* The attribute is not valid for <report> nodes.
*/
OLS05042, DiagnosticSetting::Error, "Invalid attribute {0} in report node",
/**
* <report> nodes cannot have text content.
*/
OLS05043, DiagnosticSetting::Error, "report node cannot have text content",
/**
* A <function> node must have the specified attribute (model or name).
*/
OLS05044, DiagnosticSetting::Error, "function node must contain a {0} attribute",
/**
* <function> nodes cannot have <value> children when 'eval' attribute is present.
*/
OLS05045, DiagnosticSetting::Error, "function node cannot have value children when eval attribute is present",
/**
* The attribute is not valid for <function> nodes.
*/
OLS05046, DiagnosticSetting::Error, "Invalid attribute {0} in function node",
/**
* <function> nodes cannot have <function> children when 'eval' attribute is present.
*/
OLS05047, DiagnosticSetting::Error, "function node cannot have function children when eval attribute is present",
/**
* Only valid child nodes are allowed in <function> nodes.
*/
OLS05048, DiagnosticSetting::Error, "Invalid child node {0} in function node",
/**
*/
OLS05049, DiagnosticSetting::Error, "Data file {0} not found in the module",
/**
*/
OLS05050, DiagnosticSetting::Error, "Data file {0} is not a valid XML, CSV, or SQL file",
/**
* An XML_ID should be in the format 'xml_id' or 'module.xml_id', but can't contain more dots
*/
OLS05051, DiagnosticSetting::Error, "Invalid XML ID '{0}'. It should not contain more than one dot.",
/**
* The given parent_id does not exist in the dependents modules, or is not a menuitem
*/
OLS05052, DiagnosticSetting::Error, "Parent menuitem with id '{0}' does not exist",
/**
 * A menuitem is specifying an action that has not been declared before the menuitem.
 */
OLS05053, DiagnosticSetting::Error, "Action with id '{0}' does not exist",
/**
 * A menuitem is specifying a group that has not been declared before the menuitem
 */
OLS05054, DiagnosticSetting::Error, "Group(s) with id(s) '{0}' does not exist",
/**
 * Model not found in current module or its dependencies
 */
OLS05055, DiagnosticSetting::Error, "Model '{0}' not found in module '{1}' or its dependencies",
/**
 * Model not found
 */
OLS05056, DiagnosticSetting::Error, "Model '{0}' not found",
/**
 * Field not found in model
 */
OLS05057, DiagnosticSetting::Error, "Field '{0}' not found in model '{1}'",
/**
* The attribute is not valid for <asset> nodes.
*/
OLS05058, DiagnosticSetting::Error, "Invalid attribute {0} in asset node",
/**
* A <asset> node must have an id attribute.
*/
OLS05059, DiagnosticSetting::Error, "asset node must contain an id attribute",
/**
* A <asset> node must have a name attribute.
*/
OLS05060, DiagnosticSetting::Error, "asset node must contain a name attribute",
/**
* The attribute is not valid for <bundle> nodes inside <asset>.
*/
OLS05061, DiagnosticSetting::Error, "Invalid attribute {0} in the bundle node under asset",
/**
* The attribute is not valid for <path> nodes inside <asset>.
*/
OLS05062, DiagnosticSetting::Error, "Invalid attribute {0} in the path node under asset",
/**
* Only bundle, path, or field nodes are allowed as children of <asset>.
*/
OLS05063, DiagnosticSetting::Error, "Invalid child node {0} in asset node. Only bundle, path, or field allowed",
/**
* bundle node is required inside <asset>.
*/
OLS05064, DiagnosticSetting::Error, "Bundle node is required inside <asset>",
/**
* path node is required inside <asset>.
*/
OLS05065, DiagnosticSetting::Error, "Path node is required inside <asset>",
/**
* Bundle node in asset cannot be empty.
*/
OLS05066, DiagnosticSetting::Error, "Bundle node in asset cannot be empty",
/**
* Path node in asset cannot be empty.
*/
OLS05067, DiagnosticSetting::Error, "Path node in asset cannot be empty",
/**
 * Unknown language code
 */
OLS05068, DiagnosticSetting::Warning, "Unknown language code: '{0}'. Additional languages can be set in the configuration file.",
/**
* CSV record has more fields than the header row.
*/
OLS05069, DiagnosticSetting::Warning, "CSV record has {0} fields but expected {1}",
/**
* CSV parsing error, typically caused by unclosed quotes or malformed field data.
*/
OLS05070, DiagnosticSetting::Error, "CSV parsing error: {0}",
/**
* Good practice is to have a template name that is under the format module_name.template_name
*/
OLS05071, DiagnosticSetting::Info, "It is good practice to have template names with the format module_name.template_name",
/**
* Duplicate Template ID. This t-name is already used somewhere else.
*/
OLS05072, DiagnosticSetting::Error, "Duplicate template ID",
/**
* A t-call references a template that does not exist in the loaded modules
*/
OLS05073, DiagnosticSetting::Error, "Template '{0}' not found or not in module dependencies",
/**
* A t-call references a template whose module is not declared as a dependency
*/
OLS05074, DiagnosticSetting::Error, "Template '{0}' is not declared in any dependency of module '{1}'",
/**
* A t-call references a template whose module is not declared as a dependency
*/
OLS05075, DiagnosticSetting::Warning, "It is discouraged to declare a template at the root of the file. Consider adding an 'odoo' or 'template' node as root of the file",
/**
* The same field is declared twice in a record or an asset node, or twice in a CSV header row.
* Odoo keeps the last declaration, so the earlier ones have no effect.
*/
OLS05076, DiagnosticSetting::Warning, "Duplicate declaration of field '{0}'. Only the last one is used",
/**
* A template with `t-inherit-mode="extension"` modifies the inherited template in place: its
* `t-name` is ignored by Odoo.
*/
OLS05077, DiagnosticSetting::Warning, "With t-inherit-mode:'extension', t-name is irrelevant and can be removed",
/**
* `env.ref()` names an XML ID of a module that is not the current module nor one of its manifest
* dependencies: the record only exists when that module happens to be installed too.
*/
OLS05078, DiagnosticSetting::Error, "XML ID of module '{0}', which is not in the dependencies of module '{1}'",
/**
* The value of `widget` of a field or of `name` of a `<widget>` in a view names no widget that any module registers
* (`fields`, `formatters` or `view_widgets` of the registry). Odoo warns and falls back to the default widget.
*/
OLS05079, DiagnosticSetting::Warning, "Unknown widget '{0}'",
/**
* The `js_class` of a view names no view that any module registers (`views` of the registry).
*/
OLS05080, DiagnosticSetting::Warning, "Unknown view class '{0}' (js_class)",
/**
* A template uses a component tag that is not in the `static components` of the component that owns the template.
*/
OLS05081, DiagnosticSetting::Warning, "Component '{0}' is not in the static components of '{1}'",
/**
* A component tag passes a prop that the component does not declare. Info in Owl 3, where props are not checked at run time.
*/
OLS05082, DiagnosticSetting::Warning, "'{0}' is not a prop of component '{1}'",
/**
* A component tag leaves out a prop that the component requires.
*/
OLS05083, DiagnosticSetting::Warning, "Component '{1}' requires the prop '{0}'",
/**
* A template of a component reads a name that the component does not have.
*/
OLS05084, DiagnosticSetting::Info, "'{0}' is not a member of component '{1}'",
/**
* A data file gives a numeric field a value that Odoo cannot convert: `int(value)` for an
* integer field, `float(value)` for a float or monetary field (`convert.py`). Read as Python's
* `int()`/`float()` read it (whitespace, `_`, exponents, ...); a value with a `%()` placeholder is
* not checked.
*/
OLS05085, DiagnosticSetting::Error, "'{0}' is not a valid {1} value for field '{2}'",
/**
* A view names a field that its model does not have, in any module the server knows: `<field name>`, also in the view of
* a relational field, or a field in `invisible`, `domain`, `context`, `xpath`... Odoo refuses to load the view.
* Not told when the model or one of its bases, or a module of `depends`, is not found.
*/
OLS05086, DiagnosticSetting::Error, "The view names the field '{0}', which model '{1}' does not have",
/**
* A button of type object (or another element that calls a method) names a method that the model of the view does not
* have, in any module the server knows. Odoo refuses to load the view.
*/
OLS05087, DiagnosticSetting::Error, "The view calls the method '{0}', which model '{1}' does not have",
/**
* Template not found
*/
OLS06000, DiagnosticSetting::Error, "Template not found",
/**
* An `@module/...` import names a module that is not the file's own module, nor one of its
* manifest dependencies. 
*/
OLS06001, DiagnosticSetting::Error, "'{0}' is not in the dependencies of module '{1}'",
/**
* A JS import names a module that does not exist: an `@module/...` path of a loaded module, or a
* relative path, with no such file, and no file defining that name (`@odoo-module alias=`,
* `odoo.define`). Odoo's loader cannot load the importing module ("The following modules are
* needed by other modules but have not been defined").
*/
OLS06002, DiagnosticSetting::Info, "Cannot find module '{0}'",
/**
* A JS import asks a module for a name it does not export (and it has no `export *`). Odoo's
* transpiled `import` gives `undefined` for it.
*/
OLS06003, DiagnosticSetting::Info, "'{0}' is not exported by '{1}'",
/**
* `useService` or `dependencies` names a service that no module registers (`services` of the registry).
*/
OLS06004, DiagnosticSetting::Warning, "Unknown service '{0}'",
}
