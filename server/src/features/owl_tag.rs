//! The component tags of OWL templates (package D of docs/work/js-impl/DESIGN-D.md): the props written on `<Child .../>`.
//!
//! A tag gets one function in the virtual doc of its component (`__ols_pN`), where its props are the keys of an
//! object literal that is checked against the props of the class, so that TypeScript answers hover, definition and
//! the values of a literal union, and lists the names of the props at a member access:
//!
//! ```js
//! /** @this {Parent} */ function __ols_p3() { <locals> const Child = Parent.components["Child"];
//!  /** @type {__OlsP<typeof Child>} */ (__ols_any).__ols_e; return /** @satisfies {__OlsP<typeof Child>} */ ({ ...(T_PROPS), name: (expr), }); }
//! ```
//!
//! [`tag_props_text`] builds that text without a session or a bridge, so that another consumer (the diagnostics of
//! package G) can reuse it. The pure helpers of the cursor in a tag ([`scan_tag`], [`tag_zone`]) work on the text of the
//! file, which is the only one that has the tag as it is typed.

use std::ops::Range;

use crate::features::owl_expr::balanced_expr;

/// The prefix of the name of the function of a tag.
pub(crate) const TAG_FN_PREFIX: &str = "__ols_p";
/// The name read at the member access that is completed for the names of the props.
pub(crate) const TAG_PROBE: &str = "__ols_e";
/// The local that holds the class of a `t-component`.
const DYNAMIC_LOCAL: &str = "__ols_c";

/// The header a doc with tags needs (Owl 2: the types of the props of `static props`, Owl 3: of `useProps`), as `@typedef`s: `__OlsP<C>` is the
/// object type of the props of the class `C` (`{}` when they are not known, `any` for an `any`), `__ols_any` the value that is cast to it.
pub(crate) fn tag_helper_types(owl2: bool) -> String {
    let mut text = String::from("/** @type {any} */ var __ols_any;\n/** @template T @typedef {0 extends (1 & T) ? true : false} __OlsAny */\n");
    if owl2 {
        text.push_str(OWL2_TYPES);
    } else {
        text.push_str(OWL3_TYPES);
    }
    text
}

const OWL2_TYPES: &str = "\
/** @template T @typedef {T extends StringConstructor ? string : T extends NumberConstructor ? number : T extends BooleanConstructor ? boolean : T extends DateConstructor ? Date : T extends ArrayConstructor ? any[] : T extends FunctionConstructor ? (...args: any[]) => any : T extends { type: infer U } ? __OlsType<U> : any} __OlsType */
/** @template S @typedef {{ [K in keyof S]: S[K] extends { optional: boolean } ? K : never }[keyof S]} __OlsOpt */
/** @template S @template {keyof S} P @typedef {P extends \"record\" ? (S extends { record: { type: ObjectConstructor }; readonly: { type: BooleanConstructor } } ? import(\"@web/views/fields/standard_field_props\").StandardFieldProps[\"record\"] : __OlsType<S[P]>) : __OlsType<S[P]>} __OlsOf */
/** @template S @template {keyof S} K @typedef {{ [P in K]: __OlsOf<S, P> }} __OlsReq */
/** @template S @template {keyof S} K @typedef {{ [P in K]?: __OlsOf<S, P> }} __OlsMay */
/** @template C @typedef {C extends abstract new (...a: any[]) => { props: infer P } ? (__OlsAny<P> extends true ? unknown : string extends keyof P ? unknown : P) : unknown} __OlsInst */
/** @template C @typedef {__OlsAny<C> extends true ? any : (C extends { props: infer S } ? (__OlsAny<S> extends true ? {} : S extends readonly any[] ? {} : __OlsReq<S, Exclude<keyof S, __OlsOpt<S> | \"*\">> & __OlsMay<S, Exclude<__OlsOpt<S>, \"*\">>) : {}) & __OlsInst<C>} __OlsP */
";

const OWL3_TYPES: &str = "\
/** @template V @typedef {__OlsAny<V> extends true ? never : V extends { [isProps]: PropertyKey } ? (x: import(\"@odoo/owl\").GetPropsWithOptionals<V>) => void : never} __OlsMember */
/** @template T @typedef {{ [K in keyof T]: __OlsMember<T[K]> }[keyof T]} __OlsMembers */
/** @template T @typedef {T extends { props: infer P } ? __OlsMember<P> : never} __OlsOwn */
/** @template C @typedef {C extends { propsSchema: infer S } ? (__OlsAny<S> extends true ? never : S extends {} ? __OlsMember<import(\"@odoo/owl\").ResolveProps<S>> : never) : never} __OlsSchema */
/** @template I @typedef {{ [K in keyof I as K extends `${string}?` ? never : K]: I[K] } & { [K in keyof I as K extends `${infer N}?` ? N : never]?: I[K] }} __OlsNames */
/** @template F @typedef {__OlsAny<F> extends true ? {} : [F] extends [never] ? {} : F extends (x: infer I) => void ? __OlsNames<I> : {}} __OlsRead */
/** @template A, B, C @typedef {[A] extends [never] ? ([B] extends [never] ? C : B) : A} __OlsFirst */
/** @template C @typedef {__OlsAny<C> extends true ? any : C extends abstract new (...a: any[]) => infer I ? __OlsRead<__OlsFirst<__OlsSchema<C>, __OlsOwn<I>, __OlsMembers<I>>> : {}} __OlsP */
";

/// What a prop of a tag holds.
pub(crate) enum AttrValue {
    /// An expression, written as the value of the key.
    Expr(Piece),
    /// A value that goes elsewhere (a `.signal`, an unfinished or empty one): the key has an `any`.
    Any,
    /// The plain text of a `.translate`: a string.
    Text,
}

/// An expression of the XML in the text of a tag: where it is, and what it was compiled to.
#[derive(Clone)]
pub(crate) struct Piece {
    pub xml_start: usize,
    pub xml_len: usize,
    pub compiled: String,
    pub inserts: Vec<(usize, usize)>,
}

/// One attribute of a tag.
pub(crate) struct TagAttr {
    /// The prop: the name before the first `.`
    pub key: String,
    /// Where the name starts in the XML, and its length with its suffixes (`.bind`)
    pub name_start: usize,
    pub name_len: usize,
    pub value: AttrValue,
}

/// The class of a tag.
pub(crate) enum TagTarget<'a> {
    /// `<Child/>`: the entry of the map `components` of the class
    Named(&'a str),
    /// `<t t-component="expr"/>`
    Dynamic(Piece),
}

/// A tag in a virtual doc: what package G and the completion of the names of the props need.
// the fields after `probe_v_byte` are for the diagnostics of package G, which reads them
#[allow(dead_code)]
pub(crate) struct TagSite {
    /// The offset of its `<` in the XML
    pub start: usize,
    /// The range of the static name in the XML; empty for a `t-component`
    pub name: Range<usize>,
    /// The props written on it: the name, and where the whole attribute name is in the XML
    pub keys: Vec<(String, Range<usize>)>,
    /// The byte of the virtual doc the names of the props are completed at
    pub probe_v_byte: usize,
    /// Whether it has content, which is the `slots` prop
    pub has_content: bool,
    /// Whether it has a `t-props`
    pub spread: bool,
    /// Whether it is a `t-component`
    pub dynamic: bool,
    /// See [`TagText::complete`]
    pub complete: bool,
}

/// Where a part of the text of a tag stands.
pub(crate) struct TagText {
    /// The text from `const` to the closing brace of the function; the caller writes the head and the locals
    pub text: String,
    /// Offset in `text` of the member to complete at, the names of the props
    pub probe: usize,
    /// `(index of the attribute, offset of its key)`, quoted keys included (the offset is the one of the name)
    pub keys: Vec<(usize, usize)>,
    /// `(index of the attribute, offset of the compiled expression)`
    pub values: Vec<(usize, usize)>,
    /// Offset of the compiled `t-props`, which is spread first
    pub spread: Option<usize>,
    /// Offset of the compiled expression of a `t-component`
    pub dynamic: Option<usize>,
    /// Whether the list of the props is all there is: false with a `t-props` (the names it brings are unknown)
    pub complete: bool,
}

fn is_identifier(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || matches!(c, '_' | '$')) && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
}

/// The text of the function of a tag, after the locals of its scope: see the module doc. Pure.
pub(crate) fn tag_props_text(parent: &str, target: TagTarget<'_>, t_props: Option<Piece>, attrs: &[TagAttr]) -> TagText {
    let mut text = String::new();
    let mut out = TagText { text: String::new(), probe: 0, keys: vec![], values: vec![], spread: None, dynamic: None, complete: t_props.is_none() };
    let class = match &target {
        TagTarget::Named(name) => {
            // a dotted name is no identifier
            let local = if is_identifier(name) { name } else { DYNAMIC_LOCAL };
            text.push_str(&format!("const {local} = {parent}.components[\"{name}\"]; "));
            local.to_string()
        }
        TagTarget::Dynamic(piece) => {
            text.push_str(&format!("const {DYNAMIC_LOCAL} = ("));
            out.dynamic = Some(text.len());
            text.push_str(&piece.compiled);
            text.push_str("); ");
            DYNAMIC_LOCAL.to_string()
        }
    };
    text.push_str(&format!("/** @type {{__OlsP<typeof {class}>}} */ (__ols_any)."));
    out.probe = text.len();
    text.push_str(TAG_PROBE);
    text.push_str(&format!("; return /** @satisfies {{__OlsP<typeof {class}>}} */ ({{ "));
    if let Some(piece) = &t_props {
        text.push_str("...(");
        out.spread = Some(text.len());
        text.push_str(&piece.compiled);
        text.push_str("), ");
    }
    for (index, attr) in attrs.iter().enumerate() {
        if is_identifier(&attr.key) {
            out.keys.push((index, text.len()));
            text.push_str(&attr.key);
        } else {
            text.push('"');
            out.keys.push((index, text.len()));
            text.push_str(&attr.key.replace(['"', '\\'], "_"));
            text.push('"');
        }
        text.push_str(": ");
        match &attr.value {
            AttrValue::Expr(piece) => {
                text.push('(');
                out.values.push((index, text.len()));
                text.push_str(&piece.compiled);
                text.push(')');
            }
            AttrValue::Any => text.push_str("/** @type {any} */ (undefined)"),
            AttrValue::Text => text.push_str("/** @type {string} */ (\"\")"),
        }
        text.push_str(", ");
    }
    text.push_str("}); }");
    out.text = text;
    out
}

/// Whether `value` can stand as an expression in the object literal of a tag: it has something to say, and its brackets and strings are
/// closed, so that it cannot swallow the keys after it.
pub(crate) fn fits_in_literal(value: &str) -> bool {
    // a comment would swallow what the literal writes after the value
    !value.trim().is_empty() && balanced_expr(value) && !value.contains("//") && !value.contains("/*")
}

/// One attribute as it is typed in the tag: its name, and its value if there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanAttr {
    pub name: Range<usize>,
    /// Between the quotes (the end is the end of the text for a value that is not closed)
    pub value: Option<Range<usize>>,
}

/// The opening tag at `start` (a `<`) read from the text of the file, as it is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TagScan {
    pub name: Range<usize>,
    pub attrs: Vec<ScanAttr>,
    /// The offset of the `>` or `/>` that ends the tag, if it has one before the next `<` outside a value
    pub end: Option<usize>,
    /// Where the scan stopped
    pub stop: usize,
}

fn is_name_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':' | b'-' | b'$') || c >= 0x80
}

/// Read the tag that starts at `start`: over the quoted values, to the `>`, or to the next `<` outside a value, or to the end.
pub(crate) fn scan_tag(xml: &str, start: usize) -> Option<TagScan> {
    let bytes = xml.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut i = start + 1;
    let name_start = i;
    while i < bytes.len() && is_name_char(bytes[i]) {
        i += 1;
    }
    let mut scan = TagScan { name: name_start..i, attrs: vec![], end: None, stop: i };
    while i < bytes.len() {
        match bytes[i] {
            b'>' => {
                scan.end = Some(i);
                scan.stop = i;
                return Some(scan);
            }
            b'/' if bytes.get(i + 1) == Some(&b'>') => {
                scan.end = Some(i);
                scan.stop = i;
                return Some(scan);
            }
            b'<' => {
                scan.stop = i;
                return Some(scan);
            }
            c if c.is_ascii_whitespace() || c == b'/' => i += 1,
            _ => {
                let name_start = i;
                while i < bytes.len() && is_name_char(bytes[i]) {
                    i += 1;
                }
                if i == name_start {
                    // a byte that is no name (a stray quote...): not part of the tag
                    i += 1;
                    continue;
                }
                let name = name_start..i;
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if let Some(&quote) = bytes.get(j).filter(|q| matches!(q, b'"' | b'\'')) {
                        let value_start = j + 1;
                        let value_end = bytes[value_start..].iter().position(|b| *b == quote).map_or(bytes.len(), |p| value_start + p);
                        scan.attrs.push(ScanAttr { name, value: Some(value_start..value_end) });
                        i = (value_end + 1).min(bytes.len());
                        continue;
                    }
                    scan.attrs.push(ScanAttr { name, value: None });
                    i = j;
                    continue;
                }
                scan.attrs.push(ScanAttr { name, value: None });
            }
        }
    }
    scan.stop = i;
    Some(scan)
}

/// What the cursor is on in an opening tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TagZone {
    /// The name of the tag
    Name(Range<usize>),
    /// The name of an attribute, the cursor inside it or at its end
    AttrName(Range<usize>),
    /// Between the attributes: a name can be typed
    Blank,
    /// In a value (an expression)
    Value,
}

/// Where `offset` is in the opening tag at `start`; `None` when it is outside it (after the `>`, or in another tag).
pub(crate) fn tag_zone(xml: &str, start: usize, offset: usize) -> Option<TagZone> {
    let scan = scan_tag(xml, start)?;
    if offset <= start || offset > scan.stop.max(scan.name.end) {
        return None;
    }
    if let Some(end) = scan.end && offset > end {
        return None;
    }
    if offset <= scan.name.end {
        return Some(TagZone::Name(scan.name));
    }
    for attr in &scan.attrs {
        if attr.name.start <= offset && offset <= attr.name.end {
            return Some(TagZone::AttrName(attr.name.clone()));
        }
        if let Some(value) = &attr.value && value.start <= offset && offset <= value.end.min(xml.len()) {
            // the end of an unfinished value is where the text of the tag ends
            if offset < value.end || scan.end.is_some() || offset == value.end {
                return Some(TagZone::Value);
            }
        }
    }
    Some(TagZone::Blank)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zones_of_a_tag() {
        let xml = "<t><Child la=\"a > b\" count=\"1\" /><x/></t>";
        let start = xml.find("<Child").unwrap();
        let at = |needle: &str, shift: usize| xml.find(needle).unwrap() + shift;
        assert_eq!(tag_zone(xml, start, at("Child", 2)), Some(TagZone::Name(start + 1..start + 6)));
        assert!(matches!(tag_zone(xml, start, at("la=", 1)), Some(TagZone::AttrName(_))));
        assert_eq!(tag_zone(xml, start, at("a > b", 3)), Some(TagZone::Value));
        assert!(matches!(tag_zone(xml, start, at("count", 5)), Some(TagZone::AttrName(_))));
        assert_eq!(tag_zone(xml, start, at("/>", 0)), Some(TagZone::Blank));
        assert_eq!(tag_zone(xml, start, at("/><x", 2)), None);
    }

    #[test]
    fn an_unfinished_tag_stops_at_the_next_tag_and_keeps_its_values() {
        let xml = "<t><Child cou\n  <Child label=\"'x'\"/></t>";
        let start = xml.find("<Child").unwrap();
        let scan = scan_tag(xml, start).unwrap();
        assert_eq!(&xml[scan.attrs[0].name.clone()], "cou");
        assert_eq!(scan.end, None);
        assert_eq!(tag_zone(xml, start, xml.find("cou").unwrap() + 3), Some(TagZone::AttrName(scan.attrs[0].name.clone())));
        let text = "<t><Child label=\"'x";
        let scan = scan_tag(text, text.find("<Child").unwrap()).unwrap();
        assert_eq!(scan.attrs[0].value, Some(text.find("'x").unwrap()..text.len()));
    }

    #[test]
    fn the_text_of_a_tag_has_keys_and_values_at_their_offsets() {
        let attrs = vec![
            TagAttr { key: "label".into(), name_start: 10, name_len: 5, value: AttrValue::Expr(Piece { xml_start: 17, xml_len: 3, compiled: "'x'".into(), inserts: vec![] }) },
            TagAttr { key: "aria-label".into(), name_start: 30, name_len: 10, value: AttrValue::Any },
        ];
        let text = tag_props_text("Parent", TagTarget::Named("Child"), None, &attrs);
        assert!(text.text.contains("const Child = Parent.components[\"Child\"];"));
        assert_eq!(&text.text[text.keys[0].1..text.keys[0].1 + 5], "label");
        assert_eq!(&text.text[text.values[0].1..text.values[0].1 + 3], "'x'");
        assert_eq!(&text.text[text.keys[1].1..text.keys[1].1 + 10], "aria-label");
        assert_eq!(&text.text[text.probe..text.probe + 7], TAG_PROBE);
        assert!(text.complete);
    }
}
