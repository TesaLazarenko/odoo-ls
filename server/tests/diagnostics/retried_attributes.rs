use super::case_failures;

/// R2-I2(b): the evaluation of an attribute assignment is retried once its own attributes exist
/// (`self.x, self.y = self.y, ...`); the diagnostics of the value are reported once, not once per attempt.
#[test]
fn test_retried_attributes_report_once() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.retry_a, self.retry_b = self.retry_b, self.env['unknown.retry'].id", Some(("OLS03002", "'unknown.retry'"))),
        ("self.retry_c, self.retry_d = self.env['unknown.second'].id, self.retry_c", Some(("OLS03002", "'unknown.second'"))),
        ("self.retry_e = self.env['unknown.single'].id", Some(("OLS03002", "'unknown.single'"))),
        ("self.retry_f, self.retry_g = self.retry_g, one_arg(1, 2, 3)", Some(("OLS01007", "one_arg(1, 2, 3)"))),
    ];
    let failures = case_failures("retried_attributes.py", cases);
    assert!(failures.is_empty(), "retried attributes:\n{}", failures.join("\n"));
}
