use ruff_python_ast::{Expr, ExprAttribute, ExprName};

#[derive(Debug, Clone)]
pub enum AssignTargetType {
    Name(ExprName),
    Attribute(ExprAttribute),
}

#[derive(Debug, Clone)]
pub struct Assign {
    pub target: AssignTargetType,
    pub value: Option<Expr>,
    pub annotation: Option<Expr>,
    pub index: Option<usize>, //If index is set, it means that value is not unpackable, and that the target should be associated to the 'index' element of value
    /// With `index`: the number of targets unpacked (`a, b = pair()`: 2).
    pub unpacked_len: Option<usize>,
    /// With `index` and `unpacked_len`: a `*name`, which takes a list of the items not taken by the other targets.
    pub starred: bool,
}

/// The `*name` at `index` of `len` targets unpacking `value` (`head, *rest = items`), linked to the list it takes;
/// a `*` of something other than a name gives nothing known.
fn starred_assigns(target: &Expr, value: &Expr, index: usize, len: usize) -> Vec<Assign> {
    match target {
        Expr::Starred(starred) if let Expr::Name(name) = starred.value.as_ref() => vec![Assign {
            target: AssignTargetType::Name(name.clone()),
            annotation: None,
            value: Some(value.clone()),
            index: Some(index),
            unpacked_len: Some(len),
            starred: true,
        }],
        _ => unknown_assigns(target, value),
    }
}

/// The names bound by an assignment target, in the order of the text: those of nested and starred targets too
/// (`a, (b, *c)`), not those of attributes and subscripts.
pub fn target_names<'e>(target: &'e Expr, names: &mut Vec<&'e ExprName>) {
    match target {
        Expr::Name(name) => names.push(name),
        Expr::Tuple(tuple) => tuple.elts.iter().for_each(|element| target_names(element, names)),
        Expr::List(list) => list.elts.iter().for_each(|element| target_names(element, names)),
        Expr::Starred(starred) => target_names(&starred.value, names),
        _ => {}
    }
}

/// The names of `target` unpacked from `value`, with nothing known of theirs: an index without the number of targets.
fn unknown_assigns(target: &Expr, value: &Expr) -> Vec<Assign> {
    let mut names = vec![];
    target_names(target, &mut names);
    names
        .into_iter()
        .map(|name| Assign {
            target: AssignTargetType::Name(name.clone()),
            annotation: None,
            value: Some(value.clone()),
            index: Some(0),
            unpacked_len: None,
            starred: false,
        })
        .collect()
}

/// `targets` against the elements `values` of the literal `value`.
fn _link_tuples(targets: &[Expr], value: &Expr, values: &[Expr]) -> Vec<Assign> {
    // with a `*name` nothing is linked by position
    if targets.iter().any(Expr::is_starred_expr) {
        return targets.iter().flat_map(|target| unknown_assigns(target, value)).collect();
    }
    let mut res: Vec<Assign> = Vec::new();
    if targets.len() != values.len() {
        return res;
    }
    for (index, target) in targets.iter().enumerate() {
        match target {
            Expr::Attribute(_) => {},
            Expr::Subscript(_) => {},
            Expr::Name(expr) => {
                res.push(Assign {
                    target: AssignTargetType::Name(expr.clone()),
                    annotation: None,
                    value: Some(values.get(index).unwrap().clone()),
                    index: None,
                    unpacked_len: None,
                    starred: false,
                });
            }
            Expr::Tuple(expr) => {
                let value = values.get(index).unwrap();
                match value {
                    Expr::Tuple(t) => {
                        let mut inner_unpack = _link_tuples(&expr.elts, value, &t.elts);
                        res.append(&mut inner_unpack);
                    },
                    Expr::List(l) => {
                        let mut inner_unpack = _link_tuples(&expr.elts, value, &l.elts);
                        res.append(&mut inner_unpack);
                    },
                    _ => {
                        for (index, target) in expr.elts.iter().enumerate() {
                            match target {
                                Expr::Name(tar) => {
                                    res.push(Assign {
                                        target: AssignTargetType::Name(tar.clone()),
                                        annotation: None,
                                        value: Some(value.clone()),
                                        index: Some(index),
                                unpacked_len: Some(expr.elts.len()),
                                starred: false,
                                    });
                                }
                                Expr::Starred(_) => res.extend(starred_assigns(target, value, index, expr.elts.len())),
                                _ => {continue;}
                            }
                        }
                    }
                }
            },
            Expr::List(expr) => {
                let value = values.get(index).unwrap();
                match value {
                    Expr::Tuple(t) => {
                        let mut inner_unpack = _link_tuples(&expr.elts, value, &t.elts);
                        res.append(&mut inner_unpack);
                    },
                    Expr::List(l) => {
                        let mut inner_unpack = _link_tuples(&expr.elts, value, &l.elts);
                        res.append(&mut inner_unpack);
                    },
                    _ => {
                        for (index, target) in expr.elts.iter().enumerate() {
                            match target {
                                Expr::Name(tar) => {
                                    res.push(Assign {
                                        target: AssignTargetType::Name(tar.clone()),
                                        annotation: None,
                                        value: Some(value.clone()),
                                        index: Some(index),
                                unpacked_len: Some(expr.elts.len()),
                                starred: false,
                                    });
                                }
                                Expr::Starred(_) => res.extend(starred_assigns(target, value, index, expr.elts.len())),
                                _ => {continue;}
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    res
}

/*
Given an Expr, generate Assigns for each variable in the target, but as if targets are searching for an iterable value (as in a for-loop).
The assignations stop at 20 assigns. If more values are found, last assign will be a "unknown" value (None) and stop at 21
Ex: for a in [1, 2, 3], return [[("a", None, 1), ("a", None, 2), ("a", None, 3)]]
for a, b in [(1, 2), (3, 4)], return [[("a", None, 1), ("b", None, 2)], [("a", None, 3), ("b", None, 4)]]
*/
pub fn unpack_iter_assign(targets: &[Expr], annotation: Option<&Expr>, value: Option<&Expr>) -> Vec<Vec<Assign>> {
    const MAX_ASSIGN: usize = 20;
    let Some(value) = value else { return vec![unpack_assign(targets, annotation, None)]};
    let elts = match value {
        Expr::List(list) => &list.elts,
        Expr::Tuple(tuple) => &tuple.elts,
        Expr::Set(set) => &set.elts,
        _ => { return vec![unpack_assign(targets, annotation, None)] }
    };
    let mut res = Vec::new();
    for elt in elts.iter().take(MAX_ASSIGN) {
        let unpacked = unpack_assign(targets, annotation, Some(elt));
        res.push(unpacked);
    }
    if elts.len() > MAX_ASSIGN {
        let unpacked = unpack_assign(targets, annotation, None);
        res.push(unpacked);
    }
    res
}

/// The expressions of a `def` evaluated where it stands: its decorators and the defaults of its parameters.
pub fn expressions_of_def(function: &ruff_python_ast::StmtFunctionDef) -> impl Iterator<Item = &Expr> {
    function.decorator_list.iter().map(|decorator| &decorator.expression)
        .chain(function.parameters.iter().filter_map(|parameter| parameter.default()))
}

/// The expressions of a `class` evaluated where it stands: its decorators and its bases.
pub fn expressions_of_class(class: &ruff_python_ast::StmtClassDef) -> impl Iterator<Item = &Expr> {
    class.decorator_list.iter().map(|decorator| &decorator.expression)
        .chain(class.bases())
        .chain(class.keywords().iter().map(|keyword| &keyword.value))
}

/// The expressions of an f-string or a t-string, those of their format specifications too (`{x:>{width}}`).
pub fn interpolated(elements: &ruff_python_ast::InterpolatedStringElements) -> Vec<&Expr> {
    elements.interpolations().flat_map(|interpolation| {
        let in_spec = interpolation.format_spec.iter().flat_map(|spec| interpolated(&spec.elements));
        std::iter::once(interpolation.expression.as_ref()).chain(in_spec)
    }).collect()
}

pub fn unpack_assign(targets: &[Expr], annotation: Option<&Expr>, value: Option<&Expr>) -> Vec<Assign> {
    //Given the target, the annotation and the values, return a list of tuples (variable: ExprName, annotation, value)
    //for each variable, associating annotation and value for the right variable
    // Ex: for "a = b = 1", return [("a", None, 1), ("b", , None, 1)]
    // Ex: for "a: int = b: int = 1", return [("a", "int", 1), ("b", "int", 1)]
    // Ex: for "a, b = 1, 2", return [("a", None, 1), ("b", None, 2)]
    // Ex: for "a: int", return [("a", "int", None)]
    // Ex: for "(a, (b, c)) = (1, (2, 3))", return [("a", None, 1), ("b", None, 2), ("c", None, 3)]
    // Ex: for "a, b = b, a = 1, 2" return [("a", None, 1), ("b", None, 2), ("a", None, 2), ("b", None, 1)]
    // Ex: for "a, *b, c = 1, 2, 3, 4" return a, b and c without anything known: with a `*name` nothing is linked
    let mut res: Vec<Assign> = Vec::new();

    for target in targets {
        match target {
            Expr::Attribute(expr) => {
                match value {
                    Some(value) => {
                        res.push(Assign {
                            target: AssignTargetType::Attribute(expr.clone()),
                            annotation: annotation.cloned(),
                            value: Some(value.clone()),
                            index: None,
                    unpacked_len: None,
                    starred: false,
                        });
                    },
                    None => {
                        res.push(Assign {
                            target: AssignTargetType::Attribute(expr.clone()),
                            annotation: annotation.cloned(),
                            value: None,
                            index: None,
                    unpacked_len: None,
                    starred: false,
                        });
                    }
                }
            },
            Expr::Subscript(_) => {},
            Expr::Name(expr) => {
                match value {
                    Some(value) => {
                        res.push(Assign {
                            target: AssignTargetType::Name(expr.clone()),
                            annotation: annotation.cloned(),
                            value: Some(value.clone()),
                            index: None,
                    unpacked_len: None,
                    starred: false,
                        });
                    },
                    None => {
                        res.push(Assign {
                            target: AssignTargetType::Name(expr.clone()),
                            annotation: annotation.cloned(),
                            value: None,
                            index: None,
                    unpacked_len: None,
                    starred: false,
                        });
                    }
                }
            }
            Expr::Tuple(expr) => {
                // if we have a tuple, we want to untuple the value if possible. If not or because we don't know
                // the type of the value, we return the value with an index
                if let Some(value) = value {
                    match value {
                        Expr::Tuple(t) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &t.elts));
                            return res;
                        },
                        Expr::List(l) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &l.elts));
                            return res;
                        },
                        Expr::Set(s) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &s.elts));
                            return res;
                        },
                        _ => {}
                    }
                }
                for (index, target) in expr.elts.iter().enumerate() {
                    match target {
                        // Annotation and value can be None when evaluation for loop var in arch build and in document symbol
                        Expr::Name(tar) if annotation.is_none() || value.is_some() => {
                            res.push(Assign {
                                target: AssignTargetType::Name(tar.clone()),
                                annotation: None,
                                value: value.cloned(),
                                index: Some(index),
                                unpacked_len: Some(expr.elts.len()),
                                starred: false,
                            });
                        }
                        Expr::Starred(_) if let Some(value) = value => {
                            res.extend(starred_assigns(target, value, index, expr.elts.len()))
                        }
                        _ => {continue;}
                    }
                }
            }
            Expr::List(expr) => {
                // Same code than for Tuple
                if let Some(value) = value {
                    match value {
                        Expr::Tuple(t) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &t.elts));
                            return res;
                        },
                        Expr::List(l) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &l.elts));
                            return res;
                        },
                        Expr::Set(s) => {
                            res.append(&mut _link_tuples(&expr.elts, value, &s.elts));
                            return res;
                        },
                        _ => {}
                    }
                }
                for (index, target) in expr.elts.iter().enumerate() {
                    match target {
                        Expr::Name(tar) if annotation.is_none() || value.is_some() => {
                            res.push(Assign {
                                target: AssignTargetType::Name(tar.clone()),
                                annotation: None,
                                value: value.cloned(),
                                index: Some(index),
                                unpacked_len: Some(expr.elts.len()),
                                starred: false,
                            });
                        }
                        Expr::Starred(_) if let Some(value) = value => {
                            res.extend(starred_assigns(target, value, index, expr.elts.len()))
                        }
                        _ => {continue;}
                    }
                }
            },
            _ => {}
        }
    }

    res
}
