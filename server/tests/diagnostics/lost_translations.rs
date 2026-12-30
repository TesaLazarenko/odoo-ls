use super::case_failures;

/// Texts whose translation is never found (OLS03040 to OLS03044, OLS03046) and errors that are not translated (OLS03045).
#[test]
fn test_lost_translations() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("LOADED = _(\"Loaded\")", Some(("OLS03046", "_(\"Loaded\")"))),
        ("LATER = _lt(\"Later\")", None),
        ("CALLED = lambda: _(\"Called later\")", None),
        ("SILENCED = _(\"Silenced\")  # noqa: OLS03046", None),
        ("name = fields.Char(string=_(\"Label\"))", Some(("OLS03046", "_(\"Label\")"))),
        ("code = fields.Char(default=lambda self: _(\"New\"))", None),
        ("_(f\"Hello {name}\")", Some(("OLS03040", "f\"Hello {name}\""))),
        ("_(f\"Hello\")", None),
        ("_(\"One \" f\"two {name}\")", Some(("OLS03040", "\"One \" f\"two {name}\""))),
        ("_(\"Hello %s\" % name)", Some(("OLS03041", "\"Hello %s\" % name"))),
        ("_(\"Hello later %s\") % name", None),
        ("_(name % ok)", None),
        ("_(\"Hello {}\".format(name))", Some(("OLS03042", "\"Hello {}\".format(name)"))),
        ("_(\"Hello later {}\").format(name)", None),
        ("_(\"Hello \" + name)", Some(("OLS03043", "\"Hello \" + name"))),
        ("_(name + \" and \" + name)", Some(("OLS03043", "name + \" and \" + name"))),
        ("_(\"Hello \" + \"world\")", None),
        ("_(name + ok)", None),
        ("_(\"Yes\" if ok else \"No\")", Some(("OLS03044", "\"Yes\" if ok else \"No\""))),
        ("_(\"Yes\") if ok else _(\"No\")", None),
        ("_(\"Yes\" if ok else name)", None),
        ("_(reasons[name][0])", None),
        ("_lt(f\"Lazy {name}\")", Some(("OLS03040", "f\"Lazy {name}\""))),
        ("self.env._(\"Env %s\" % name)", Some(("OLS03041", "\"Env %s\" % name"))),
        ("self.env._(\"Env %s\", name)", None),
        ("raise UserError(\"No stock\")", Some(("OLS03045", "\"No stock\""))),
        ("UserError(f\"No {name}\")", Some(("OLS03045", "f\"No {name}\""))),
        ("UserError(_(\"No %s\", name))", None),
        ("ValidationError(\"No %s\" % name)", Some(("OLS03045", "\"No %s\" % name"))),
        ("ValidationError(\"No text {}\".format(name))", Some(("OLS03045", "\"No text {}\".format(name)"))),
        ("MissingError(name + \" is missing\")", Some(("OLS03045", "name + \" is missing\""))),
        ("MissingError(_(\"Missing\") + \" \" + name)", None),
        ("UserError(f\"{exc.args[0]}: {advice}\")", None),
        ("UserError(\"%(name)s: {advice}\" % exc)", None),
        ("UserError(\"%s: %s\" % (\"texts\", advice))", None),
        ("UserError(\"Adyen: \" + _(\"wrong key\"))", None),
        ("UserError(name)", None),
        ("AccessDenied(\"Wrong password\")", None),
        ("UserError(\"Silenced\")  # noqa: OLS03045", None),
        ("ValueError(\"Not for the user\")", None),
    ];
    let failures = case_failures("lost_translations.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The texts of tests are not translated.
#[test]
fn test_lost_translations_of_tests() {
    let failures = case_failures("tests/test_texts.py", &[
        ("_(f\"Hello {name}\")", None),
        ("UserError(\"No stock\")", None),
        ("_(\"Two %s %s\", name)", Some(("OLS03032", "\"Two %s %s\""))),
    ]);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
