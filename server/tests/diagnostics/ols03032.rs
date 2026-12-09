use super::case_failures;

/// Test OLS03032 and OLS03033: the format string of a translation or of a logger against the arguments
/// given. Each case is a statement of `format_strings.py`, found by its line.
#[test]
fn test_ols03032_format_strings() {
    let fails = |pointed: &'static str| Some(("OLS03032", pointed));
    let odd = |pointed: &'static str| Some(("OLS03033", pointed));
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        // a translation without arguments is not formatted
        ("_(\"Nothing to format\")", None),
        ("_(\"Later: %s\") % name", None),
        ("_(\"Kept for later: %(name)s\")", None),
        ("_(\"One %s\", name)", None),
        ("_(\"Two %s %s\", name)", fails("\"Two %s %s\"")),
        ("_(\"None\", name)", fails("\"None\"")),
        // `*` takes a value too
        ("_(\"Wide %*d\", count)", fails("\"Wide %*d\"")),
        ("_(\"Wide enough %*d\", 5, count)", None),
        ("_(\"Key %(name)s\", name=name)", None),
        ("_(\"Key twice %(name)s %(name)s\", name=name)", None),
        ("_(\"Missing %(name)s %(count)d\", name=name)", fails("\"Missing %(name)s %(count)d\"")),
        ("_(\"Unused %(name)s\", name=name, count=count)", odd("count=count")),
        ("_(\"Dollar $(name)s\", name=name)", odd("name=name")),
        ("_(\"Mixed %s %(name)s\", count, name=name)", fails("name=name")),
        ("_(\"Key with positional %(name)s\", name)", fails("\"Key with positional %(name)s\"")),
        ("_(\"Bad format %y\", name)", fails("\"Bad format %y\"")),
        ("_(\"Ends with %\", name)", fails("\"Ends with %\"")),
        // `% o` is a conversion for Python
        ("_(\"Percent 100% of %s\", name)", fails("\"Percent 100% of %s\"")),
        ("_(\"Percent 100%% of %s\", name)", None),
        // spread arguments are not counted
        ("_(\"Spread %s %s\", *items)", None),
        ("_(\"Spread keys %(name)s\", **values)", None),
        ("_lt(\"Lazy %s %s\", name)", fails("\"Lazy %s %s\"")),
        ("self.env._(\"Env %s %s\", name)", fails("\"Env %s %s\"")),
        ("raise ValueError(_(\"Nested %s %s\", name))", fails("\"Nested %s %s\"")),
        ("_logger.info(\"Nothing to format\")", None),
        ("_logger.info(\"One %s\", name)", None),
        ("_logger.info(\"Two %s %s\", name)", fails("\"Two %s %s\"")),
        ("_logger.warning(\"None\", name)", fails("\"None\"")),
        ("_logger.error(\"Failed to fetch origin/%\", name)", fails("\"Failed to fetch origin/%\"")),
        // a percent sign of the text, without arguments: logged as it is
        ("_logger.info(\"Progress: 50% done\")", None),
        ("_logger.info(\"Progress: 50%\")", None),
        ("_logger.exception(\"Error while sending: %s\")", odd("\"Error while sending: %s\"")),
        ("_logger.warning(\"%(name)s has no value\")", odd("\"%(name)s has no value\"")),
        // one mapping for the keys
        ("_logger.info(\"Mapping %(name)s\", values)", None),
        ("_logger.info(\"Mapping twice %(name)s\", values, count)", fails("\"Mapping twice %(name)s\"")),
        ("_logger.info(\"Dict %s\", {\"a\": 1})", None),
        ("_logger.info(\"Dict alone\", {\"a\": 1})", None),
        ("_logger.log(level, \"Level %s %s\", name)", fails("\"Level %s %s\"")),
        ("_logger.log(level, \"Level %s\", name)", None),
        ("_logger.info(\"Spread %s %s\", *values)", None),
        ("_logger.info(\"Extra %s\", name, exc_info=True)", None),
        ("logging.info(\"Module %s %s\", name)", fails("\"Module %s %s\"")),
    ];
    let failures = case_failures("format_strings.py", cases);
    assert!(failures.is_empty(), "format string diagnostics:\n{}", failures.join("\n"));
}
