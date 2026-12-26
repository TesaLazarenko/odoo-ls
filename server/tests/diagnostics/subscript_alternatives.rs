use super::case_failures;

/// The item of a call that returns several types (`f()[0]`) is judged as a value of any of them, and what is reported
/// inside the brackets is reported once.
#[test]
fn test_subscript_alternatives() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.record_or_user(flag)[0].search([('login', '=', 1)])", None),
        ("self.record_or_user(flag)[0].write({'login': 'x'})", None),
        ("value[0].search([('login', '!=', 1)])", None),
        ("self.write({'day': self.record_or_user(flag)[1]})", None),
        ("self.write({'day': self.unknown_or_int(flag, thing)[0]})", None),
        ("self.record_or_user(flag)[self.env['unknown.model'].id]", Some(("OLS03002", "'unknown.model'"))),
        ("(self.env if flag else self.with_user(1).env)['unknown.model.of.two']", Some(("OLS03002", "'unknown.model.of.two'"))),
    ];
    let failures = case_failures("subscript_alternatives.py", cases);
    assert!(failures.is_empty(), "subscript alternatives:\n{}", failures.join("\n"));
}

/// Of records of one of several models (`f()[0]`), or what their methods and fields give, a field is reported when no
/// model has it, once, whatever the order of the models. One model beside `None` or `False` is judged as alone.
#[test]
fn test_fields_of_several_models() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.user_or_partner(flag)[0].write({'login': 'a1'})", None),
        ("self.user_or_partner(flag)[0].create({'login': 'a2'})", None),
        ("self.user_or_partner(flag)[0].copy({'login': 'a3'})", None),
        ("self.partner_or_user(flag)[0].write({'login': 'b1'})", None),
        ("self.partner_or_user(flag)[0].create({'login': 'b2'})", None),
        ("self.partner_or_user(flag)[0].search([('login', '=', 'b3')])", None),
        ("self.partner_or_user(flag)[0].sudo().search([('login', '=', 'b4')])", None),
        ("self.user_or_partner(flag)[0].sudo().write({'login': 'c1'})", None),
        ("self.user_or_partner(flag)[0].sudo().search([('login', '=', 'c2')])", None),
        ("self.user_or_partner(flag)[0].sudo().search([], order='login')", None),
        ("self.user_or_partner(flag)[0].with_context(a=1).search([('login', '=', 'c3')])", None),
        ("self.user_or_partner(flag)[0].exists().write({'login': 'c4'})", None),
        ("self.user_or_partner(flag)[0].sudo()[0].write({'login': 'c5'})", None),
        ("self.user_or_partner(flag)[0].search([], limit=1).write({'login': 'c6'})", None),
        ("self.user_or_partner(flag)[0].filtered(lambda r: r.write({'login': 'c7'}))", None),
        ("self.user_or_partner_returned(flag).write({'login': 'c8'})", None),
        ("self.user_or_partner_or_unknown(flag, thing)[0].write({'login': 'c9'})", None),
        ("(self.env['res.users'] if flag else self.env['res.partner'])[0].write({'login': 'd1'})", None),
        ("(self.env['res.users'] if flag else self.env['res.partner'])[:1].write({'login': 'd2'})", None),
        ("records.write({'login': 'e1'})", None),
        ("records.sudo().search([('login', '=', 'e2')])", None),
        ("one.write({'login': 'e3'})", None),
        ("one.write({'nowhere_1': 1})", Some(("OLS03014", "'nowhere_1'"))),
        ("self.record_or_other(flag)[0].link_id.write({'login': 'f1'})", None),
        ("self.record_or_other(flag)[0].link_id.sudo().search([('login', '=', 'f2')])", None),
        ("self.record_or_other(flag)[0].mapped('link_id').write({'login': 'f3'})", None),
        ("link.write({'login': 'f4'})", None),
        ("self.record_or_other(flag)[0].link_id.write({'nowhere_2': 1})", Some(("OLS03014", "'nowhere_2'"))),
        ("self.user_or_partner(flag)[0].write({'nowhere_3': 1})", Some(("OLS03014", "'nowhere_3'"))),
        ("self.partner_or_user(flag)[0].create({'nowhere_4': 1})", Some(("OLS03014", "'nowhere_4'"))),
        ("self.user_or_partner(flag)[0].search([('nowhere_5', '=', 1)])", Some(("OLS03011", "'nowhere_5'"))),
        ("self.user_or_partner(flag)[0].sudo().search([('nowhere_6', '=', 1)])", Some(("OLS03011", "'nowhere_6'"))),
        ("self.user_or_partner(flag)[0].search([], order='nowhere_7')", Some(("OLS03014", "nowhere_7"))),
        ("records.search([('nowhere_8', '=', 1)])", Some(("OLS03011", "'nowhere_8'"))),
        ("(self.env['res.users'] if flag else ())[0].write({'nowhere_9': 1})", Some(("OLS03014", "'nowhere_9'"))),
        ("user.search([('nowhere_10', '=', 1)])", Some(("OLS03011", "'nowhere_10'"))),
        ("other_user.search([('nowhere_11', '=', 1)])", Some(("OLS03011", "'nowhere_11'"))),
        ("some_users.search([('nowhere_12', '=', 1)])", Some(("OLS03011", "'nowhere_12'"))),
        ("self.none_or_users(flag)[0].partner_id.search([('nowhere_13', '=', 1)])", Some(("OLS03011", "'nowhere_13'"))),
        ("self.text_or_users(flag)[0].search([('nowhere_14', '=', 1)])", Some(("OLS03011", "'nowhere_14'"))),
        ("self.text_or_users(flag)[0].partner_id.search([('nowhere_15', '=', 1)])", Some(("OLS03011", "'nowhere_15'"))),
        ("page['methods'].update({'post': 'h1'})", None),
        ("pages['methods'].update({'post': 'h2'})", None),
        ("any_user.write({'is_company': True})", None),
        ("(first or self.env['res.partner']).write({'login': 'g1'})", None),
        ("(first or self.env['res.partner']).search([('login', '=', 'g2')])", None),
        ("self.write({'day': first or 5})", None),
        ("self.unknown_or_partner(flag, thing)[0].write({'login': 'g3'})", None),
        ("numbered.write({'login': 'e4'})", None),
        ("page['user'].partner_id.search([('nowhere_16', '=', 1)])", Some(("OLS03011", "'nowhere_16'"))),
    ];
    let failures = case_failures("subscript_alternatives.py", cases);
    assert!(failures.is_empty(), "fields of several models:\n{}", failures.join("\n"));
}

/// The records in a list or dict literal: a field is reported as for the records themselves, when each model that the
/// literal holds lacks it and no type in it is unknown.
#[test]
fn test_records_of_a_literal() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("[self.env['res.users']][0].write({'nowhere_20': 1})", Some(("OLS03014", "'nowhere_20'"))),
        ("{'user': self.env['res.users']}['user'].write({'nowhere_21': 1})", Some(("OLS03014", "'nowhere_21'"))),
        ("{'user': self.env['res.users']}['user'].create({'nowhere_22': 1})", Some(("OLS03014", "'nowhere_22'"))),
        ("data['user'].write({'nowhere_23': 1})", Some(("OLS03014", "'nowhere_23'"))),
        ("listed[0].write({'nowhere_24': 1})", Some(("OLS03014", "'nowhere_24'"))),
        ("listed[-1:][0].write({'nowhere_25': 1})", Some(("OLS03014", "'nowhere_25'"))),
        ("listed.pop().write({'nowhere_26': 1})", Some(("OLS03014", "'nowhere_26'"))),
        ("user.write({'nowhere_27': 1})", Some(("OLS03014", "'nowhere_27'"))),
        ("self.users_or_nothing(flag)['rec'].write({'nowhere_28': 1})", Some(("OLS03014", "'nowhere_28'"))),
        ("page['user'].write({'nowhere_29': 1})", Some(("OLS03014", "'nowhere_29'"))),
        ("page['user'].partner_id.write({'nowhere_30': 1})", Some(("OLS03014", "'nowhere_30'"))),
        ("both['partner'].write({'nowhere_31': 1})", Some(("OLS03014", "'nowhere_31'"))),
        ("both['partner'].write({'login': 'h1'})", None),
        ("both['partner'].sudo().write({'login': 'h2'})", None),
        ("both['partner'].company_id.write({'nowhere_32': 1})", Some(("OLS03014", "'nowhere_32'"))),
        ("[users, partner][0].write({'nowhere_33': 1})", Some(("OLS03014", "'nowhere_33'"))),
        ("[users, partner][0].write({'login': 'h3'})", None),
        ("[users, partner][0].company_id.search([('nowhere_34', '=', 1)])", Some(("OLS03011", "'nowhere_34'"))),
        ("self.list_of_one_model(flag)[0].write({'nowhere_35': 1})", Some(("OLS03014", "'nowhere_35'"))),
        ("self.list_of_one_model(flag)[0].write({'login': 'h4'})", None),
        ("{'user': self.unknown_or_partner(flag, thing)[0]}['user'].write({'login': 'h5'})", None),
        ("unsure[0].write({'login': 'h6'})", None),
        ("(unsure[0] or partner).write({'login': 'h7'})", None),
        ("(partner or unsure[0]).write({'login': 'h8'})", None),
        ("both['partner'].search([('login', '=', 'h9')])", None),
        ("both['partner'].update({'login': 'h10'})", None),
        ("[users, partner][0].sudo().search([('nowhere_36', '=', 1)])", Some(("OLS03011", "'nowhere_36'"))),
        (
            "{'user': users, 'page': 'home'}['user'].search([('nowhere_37', '=', 1)])",
            Some(("OLS03011", "'nowhere_37'")),
        ),
        ("data['user'].search([('nowhere_38', '=', 1)])", None),
        ("(users or partner).write({'nowhere_39': 1})", Some(("OLS03014", "'nowhere_39'"))),
    ];
    let failures = case_failures("subscript_alternatives.py", cases);
    assert!(failures.is_empty(), "records of a literal:\n{}", failures.join("\n"));
}

/// The records in a literal given to a name whose declared type says nothing of the items (`dict[str, Any]`,
/// `dict[str, list]`), or a wider one (`list[models.BaseModel]`): others may be there later, no field is reported.
#[test]
fn test_records_of_a_declared_literal() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("user_values['b'].write({'day': 'i1'})", None),
        ("user_values.get('b').write({'day': 'i2'})", None),
        ("user_values.get('b').sudo().write({'day': 'i3'})", None),
        ("user_values.get('b').browse(1).write({'day': 'i4'})", None),
        ("other_values.get('b').write({'day': 'i5'})", None),
        ("other_values['b'].sudo().write({'day': 'i6'})", None),
        ("other_values.pop('b').search([('day', '=', 'i7')])", None),
        ("other_values.get('b').link_id.write({'login': 'i8'})", None),
        ("user.write({'day': 'j1'})", None),
        ("user.sudo().write({'day': 'j2'})", None),
        ("other_lists['a'][1].write({'day': 'j3'})", None),
        ("one.write({'day': 'j4'})", None),
        ("one.sudo().write({'day': 'j5'})", None),
        ("user_records[1].write({'day': 'k1'})", None),
        ("user_records.pop().write({'day': 'k2'})", None),
        ("record.write({'day': 'k3'})", None),
        ("other_records.pop().search([('day', '=', 'k4')])", None),
        ("other_records.pop().sudo().write({'day': 'k5'})", None),
        ("aliased_user.write({'day': 'k6'})", None),
        ("bare['user'].write({'nowhere_40': 1})", Some(("OLS03014", "'nowhere_40'"))),
        ("bare.get('user').write({'nowhere_41': 1})", Some(("OLS03014", "'nowhere_41'"))),
        ("own_values['a'].write({'nowhere_42': 1})", Some(("OLS03014", "'nowhere_42'"))),
        ("own_values.get('a').write({'nowhere_43': 1})", Some(("OLS03014", "'nowhere_43'"))),
        ("own_dict['own'].write({'nowhere_44': 1})", Some(("OLS03014", "'nowhere_44'"))),
        ("own_dict.get('own').write({'nowhere_45': 1})", Some(("OLS03014", "'nowhere_45'"))),
        ("own_dicts[0]['own'].write({'nowhere_46': 1})", Some(("OLS03014", "'nowhere_46'"))),
        ("own_dicts[0].get('own').write({'nowhere_47': 1})", Some(("OLS03014", "'nowhere_47'"))),
    ];
    let failures = case_failures("subscript_alternatives.py", cases);
    assert!(failures.is_empty(), "records of a declared literal:\n{}", failures.join("\n"));
}

/// Records beside a value that is not known as a whole (`return given`, `return given.compute()`): the item may be of any
/// model. `None`, `False` or `{}` in its place leave the known models.
#[test]
fn test_records_beside_an_unknown_value() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.user_or_given(flag, given)[0].write({'day': 'l1'})", None),
        ("self.user_or_given(flag, given)[0].search([('day', '=', 'l2')])", None),
        ("self.user_or_given(flag, given)[0].sudo().write({'day': 'l3'})", None),
        ("self.user_or_given(flag, given)[0].filtered(lambda r: r.write({'day': 'l4'}))", None),
        ("self.user_or_given(flag, given)[0][0].write({'day': 'l5'})", None),
        ("(self.user_or_given(flag, given)[0] | self).write({'day': 'l6'})", None),
        ("given_user.write({'day': 'l7'})", None),
        ("self.user_or_computed(flag, given)[0].write({'day': 'm1'})", None),
        ("self.user_or_computed(flag, given)[0].search([('day', '=', 'm2')])", None),
        ("self.user_or_computed(flag, given)[0].sudo().write({'day': 'm3'})", None),
        ("computed_user.write({'day': 'm4'})", None),
        ("whole[0].write({'day': 'm5'})", None),
        ("self.pair[0].write({'day': 'n1'})", None),
        ("self.user_or_false(flag, given)[0].write({'nowhere_50': 1})", Some(("OLS03014", "'nowhere_50'"))),
        ("self.user_or_false(flag, given)[0].sudo().search([('nowhere_51', '=', 1)])", Some(("OLS03011", "'nowhere_51'"))),
        ("self.one_of_three(flag, given)['rec'].write({'nowhere_52': 1})", Some(("OLS03014", "'nowhere_52'"))),
    ];
    let failures = case_failures("subscript_alternatives.py", cases);
    assert!(failures.is_empty(), "records beside an unknown value:\n{}", failures.join("\n"));
}

/// Of records whose annotation names several models, imported or of the file, a field is reported when no model has it,
/// also where the value or a field of it is given to a name first. Nothing where one of the types is not known.
#[test]
fn test_annotated_records() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.pair(ok)[0].write({'doc_a': 'a1'})", None),
        ("self.pair(ok)[0].line_id.write({'only_a': 'a2'})", None),
        ("self.pair(ok)[0].search([('doc_b', '=', 'a3')])", None),
        ("self.one(ok).write({'doc_b': 'a4'})", None),
        ("given.write({'doc_a': 'a5'})", None),
        ("doc.write({'doc_a': 'b1'})", None),
        ("doc.line_id.write({'only_a': 'b2'})", None),
        ("doc.line_id.apply(1)", None),
        ("doc.line_ids.apply(1)", None),
        ("doc.line_id.apply(1, 2)", None),
        ("doc.line_id.sorted('only_a')", None),
        ("doc.first().apply(1)", None),
        ("doc.sudo().write({'doc_b': 'b3'})", None),
        ("line.write({'only_a': 'c1'})", None),
        ("line.apply(1)", None),
        ("last.write({'only_b': 'c2'})", None),
        ("last.apply(1)", None),
        ("each.write({'only_b': 'd1'})", None),
        ("each.apply(1)", None),
        ("each.write({'nowhere_1': 1})", Some(("OLS03014", "'nowhere_1'"))),
        ("unpacked.write({'doc_a': 'e1'})", None),
        ("unpacked.line_id.write({'only_a': 'e2'})", None),
        ("of_listed.write({'only_a': 'f1'})", None),
        ("of_listed.write({'nowhere_2': 1})", Some(("OLS03014", "'nowhere_2'"))),
        ("self.pair(ok)[0].write({'nowhere_3': 1})", Some(("OLS03014", "'nowhere_3'"))),
        ("self.pair(ok)[0].line_id.write({'nowhere_4': 1})", Some(("OLS03014", "'nowhere_4'"))),
        ("doc.write({'nowhere_5': 1})", Some(("OLS03014", "'nowhere_5'"))),
        ("doc.search([('nowhere_6', '=', 1)])", Some(("OLS03011", "'nowhere_6'"))),
        ("doc.line_id.write({'nowhere_7': 1})", Some(("OLS03014", "'nowhere_7'"))),
        ("doc.sudo().write({'nowhere_8': 1})", Some(("OLS03014", "'nowhere_8'"))),
        ("line.write({'nowhere_9': 1})", Some(("OLS03014", "'nowhere_9'"))),
        ("last.write({'nowhere_10': 1})", Some(("OLS03014", "'nowhere_10'"))),
        ("unpacked.write({'nowhere_11': 1})", Some(("OLS03014", "'nowhere_11'"))),
        ("given.write({'nowhere_12': 1})", Some(("OLS03014", "'nowhere_12'"))),
        ("given.line_id.write({'nowhere_13': 1})", Some(("OLS03014", "'nowhere_13'"))),
        ("self.text_or_one(ok)[0].write({'nowhere_14': 1})", Some(("OLS03014", "'nowhere_14'"))),
        ("self.none_or_one(ok)[0].write({'nowhere_15': 1})", Some(("OLS03014", "'nowhere_15'"))),
        ("self.missing_or_one(ok)[0].write({'elsewhere_1': 1})", None),
        ("missing.write({'elsewhere_2': 1})", None),
        ("self.object_or_one(ok).write({'elsewhere_3': 1})", None),
        ("self.extended_or_one(ok).write({'elsewhere_4': 1})", None),
        ("extended.write({'elsewhere_5': 1})", None),
        ("self.dynamic_or_one(ok).write({'elsewhere_6': 1})", None),
    ];
    let checked: &[(&str, Option<(&str, &str)>)] = &[
        ("checked.write({'doc_a': 'g1'})", None),
        ("checked.line_id.write({'only_a': 'g2'})", None),
        ("checked.line_id.apply(1)", None),
        ("checked.write({'nowhere_16': 1})", Some(("OLS03014", "'nowhere_16'"))),
        ("checked.line_id.write({'nowhere_17': 1})", Some(("OLS03014", "'nowhere_17'"))),
    ];
    let mut failures = case_failures("annotated_records_defs.py", cases);
    failures.extend(case_failures("annotated_records.py", &[cases, checked].concat()));
    assert!(failures.is_empty(), "annotated records:\n{}", failures.join("\n"));
}
