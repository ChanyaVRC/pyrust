//! TokenList and Terminal method/property implementations for
//! `email._header_value_parser`.

use indexmap::IndexMap;

use crate::builtin_modules::email_parseaddr::support::{code_points, split_whitespace};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, Value};

use super::fold::refold_parse_tree;
use super::support::{
    add_defect, call_kw, call_method, call_pos, escape_comment_rust, has_surrogates, hvp_attr,
    is_dot_atom_end_cp, is_token_list, list_items, make_token_with_items, py_repr, py_str,
    quote_string_rust, token_type_of, trim_end_py, trim_py, trim_start_py,
};

pub(super) fn token_list_init(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let list_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("list")
            .ok_or_else(|| PyError::runtime("list class not found".to_string()))?,
    );
    let list_init = interp.get_attr(&list_cls, "__init__")?;
    let mut expanded = Vec::with_capacity(1 + args.len() + kwargs.len());
    expanded.push(ExpandedCallArg {
        name: None,
        value: self_val.clone(),
    });
    for a in args {
        expanded.push(ExpandedCallArg {
            name: None,
            value: a.clone(),
        });
    }
    for (k, v) in kwargs {
        expanded.push(ExpandedCallArg {
            name: Some(k),
            value: v,
        });
    }
    interp.call_function_expanded(list_init, &expanded)?;
    interp.assign_attr(self_val.clone(), "defects", Value::list(Vec::new()))?;
    Ok(Value::none())
}

pub(super) fn token_list_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = String::new();
    for item in &items {
        out.push_str(&py_str(interp, item)?);
    }
    Ok(Value::string(out))
}

pub(super) fn token_list_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cname = interp
        .get_attr(&cls, "__name__")?
        .as_str()
        .unwrap_or("TokenList")
        .to_string();
    let list_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("list")
            .ok_or_else(|| PyError::runtime("list class not found".to_string()))?,
    );
    let list_repr = interp.get_attr(&list_cls, "__repr__")?;
    let r = call_pos(interp, list_repr, std::slice::from_ref(self_val))?;
    Ok(Value::string(format!(
        "{cname}({})",
        r.as_str().unwrap_or("[]")
    )))
}

pub(super) fn token_list_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = String::new();
    for item in &items {
        let v = interp.get_attr(item, "value")?;
        if interp.truthy_value(&v)? {
            out.push_str(&py_str(interp, &v)?);
        }
    }
    Ok(Value::string(out))
}

pub(super) fn token_list_all_defects(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let own = interp.get_attr(self_val, "defects")?;
    let mut out = list_items(interp, &own)?;
    let items = list_items(interp, self_val)?;
    for item in &items {
        let child_defects = interp.get_attr(item, "all_defects")?;
        out.extend(list_items(interp, &child_defects)?);
    }
    Ok(Value::list(out))
}

pub(super) fn token_list_startswith_fws(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    call_method(interp, &first, "startswith_fws", &[])
}

pub(super) fn token_list_as_ew_allowed(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for part in &items {
        let allowed = interp.get_attr(part, "as_ew_allowed")?;
        if !interp.truthy_value(&allowed)? {
            return Ok(Value::bool_(false));
        }
    }
    Ok(Value::bool_(true))
}

pub(super) fn token_list_comments(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for tok in &items {
        let c = interp.get_attr(tok, "comments")?;
        out.extend(list_items(interp, &c)?);
    }
    Ok(Value::list(out))
}

pub(super) fn token_list_fold(
    interp: &mut Interpreter,
    self_val: &Value,
    policy: &Value,
) -> Result<Value> {
    refold_parse_tree(interp, self_val, policy)
}

pub(super) fn token_list_pp_lines(
    interp: &mut Interpreter,
    self_val: &Value,
    indent: &str,
) -> Result<Vec<String>> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cname = interp
        .get_attr(&cls, "__name__")?
        .as_str()
        .unwrap_or("TokenList")
        .to_string();
    let tt = interp.get_attr(self_val, "token_type")?;
    let tt_str = py_str(interp, &tt)?;
    let mut lines = vec![format!("{indent}{cname}/{tt_str}(")];
    let child_indent = format!("{indent}    ");
    let items = list_items(interp, self_val)?;
    for token in &items {
        if let Ok(pp_fn) = interp.get_attr(token, "_pp") {
            let sub = call_pos(interp, pp_fn, &[Value::string(&child_indent)])?;
            for line_val in list_items(interp, &sub)? {
                lines.push(py_str(interp, &line_val)?);
            }
        } else {
            let r = py_repr(interp, token)?;
            lines.push(format!(
                "{child_indent}!! invalid element in token list: {r}"
            ));
        }
    }
    let defects = interp.get_attr(self_val, "defects")?;
    let extra = if interp.truthy_value(&defects)? {
        format!(" Defects: {}", py_str(interp, &defects)?)
    } else {
        String::new()
    };
    lines.push(format!("{indent}){extra}"));
    Ok(lines)
}

pub(super) fn token_list_pp(
    interp: &mut Interpreter,
    self_val: &Value,
    indent: &str,
) -> Result<Value> {
    let lines = token_list_pp_lines(interp, self_val, indent)?;
    let vals: Vec<Value> = lines.into_iter().map(Value::string).collect();
    call_pos(
        interp,
        Value::builtin_function("iter"),
        &[Value::list(vals)],
    )
}

pub(super) fn token_list_ppstr(
    interp: &mut Interpreter,
    self_val: &Value,
    indent: &str,
) -> Result<Value> {
    let lines = token_list_pp_lines(interp, self_val, indent)?;
    Ok(Value::string(lines.join("\n")))
}

pub(super) fn token_list_pprint(
    interp: &mut Interpreter,
    self_val: &Value,
    indent: &str,
) -> Result<Value> {
    let ppstr_fn = interp.get_attr(self_val, "ppstr")?;
    let pp = call_kw(interp, ppstr_fn, &[], &[("indent", Value::string(indent))])?;
    call_pos(interp, Value::builtin_function("print"), &[pp])?;
    Ok(Value::none())
}

// --- WhiteSpaceTokenList ---

pub(super) fn ws_token_list_comments(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("comment") {
            out.push(interp.get_attr(x, "content")?);
        }
    }
    Ok(Value::list(out))
}

// --- QuotedString / BareQuotedString ---

pub(super) fn quoted_string_content(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("bare-quoted-string") {
            return interp.get_attr(x, "value");
        }
    }
    Ok(Value::none())
}

pub(super) fn quoted_string_quoted_value(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut res = String::new();
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("bare-quoted-string") {
            res.push_str(&py_str(interp, x)?);
        } else {
            let v = interp.get_attr(x, "value")?;
            res.push_str(&py_str(interp, &v)?);
        }
    }
    Ok(Value::string(res))
}

pub(super) fn bare_quoted_string_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut inner = String::new();
    for x in &items {
        inner.push_str(&py_str(interp, x)?);
    }
    Ok(Value::string(quote_string_rust(&inner)))
}

pub(super) fn bare_quoted_string_value(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    token_list_str(interp, self_val)
}

// --- Comment ---

pub(super) fn comment_quote(interp: &mut Interpreter, value: &Value) -> Result<Value> {
    let s = py_str(interp, value)?;
    if token_type_of(interp, value)?.as_deref() == Some("comment") {
        return Ok(Value::string(s));
    }
    Ok(Value::string(escape_comment_rust(&s)))
}

pub(super) fn comment_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = String::from("(");
    for x in &items {
        let q = call_method(interp, self_val, "quote", std::slice::from_ref(x))?;
        out.push_str(&py_str(interp, &q)?);
    }
    out.push(')');
    Ok(Value::string(out))
}

pub(super) fn comment_content(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    token_list_str(interp, self_val)
}

pub(super) fn comment_comments(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let content = interp.get_attr(self_val, "content")?;
    Ok(Value::list(vec![content]))
}

// --- AddressList / Address / MailboxList / GroupList / Group ---

pub(super) fn address_list_addresses(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for x in items {
        if token_type_of(interp, &x)?.as_deref() == Some("address") {
            out.push(x);
        }
    }
    Ok(Value::list(out))
}

pub(super) fn address_list_mailboxes(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: &str,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("address") {
            let mbs = interp.get_attr(x, attr)?;
            out.extend(list_items(interp, &mbs)?);
        }
    }
    Ok(Value::list(out))
}

pub(super) fn address_display_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    if token_type_of(interp, &first)?.as_deref() == Some("group") {
        interp.get_attr(&first, "display_name")
    } else {
        Ok(Value::none())
    }
}

pub(super) fn address_mailboxes(
    interp: &mut Interpreter,
    self_val: &Value,
    include_invalid: bool,
) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    match token_type_of(interp, &first)?.as_deref() {
        Some("mailbox") => Ok(Value::list(vec![first])),
        Some("invalid-mailbox") => {
            if include_invalid {
                Ok(Value::list(vec![first]))
            } else {
                Ok(Value::list(Vec::new()))
            }
        }
        _ => interp.get_attr(
            &first,
            if include_invalid {
                "all_mailboxes"
            } else {
                "mailboxes"
            },
        ),
    }
}

pub(super) fn mailbox_list_mailboxes(
    interp: &mut Interpreter,
    self_val: &Value,
    include_invalid: bool,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for x in items {
        let tt = token_type_of(interp, &x)?;
        if tt.as_deref() == Some("mailbox")
            || (include_invalid && tt.as_deref() == Some("invalid-mailbox"))
        {
            out.push(x);
        }
    }
    Ok(Value::list(out))
}

pub(super) fn group_list_mailboxes(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: &str,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    if items.is_empty() || token_type_of(interp, &items[0])?.as_deref() != Some("mailbox-list") {
        return Ok(Value::list(Vec::new()));
    }
    interp.get_attr(&items[0], attr)
}

pub(super) fn group_mailboxes(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: &str,
) -> Result<Value> {
    let third = call_method(interp, self_val, "__getitem__", &[Value::int(2)])?;
    if token_type_of(interp, &third)?.as_deref() != Some("group-list") {
        return Ok(Value::list(Vec::new()));
    }
    interp.get_attr(&third, attr)
}

pub(super) fn group_display_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    interp.get_attr(&first, "display_name")
}

// --- NameAddr / AngleAddr / ObsRoute / Mailbox ---

pub(super) fn name_addr_display_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    if items.len() == 1 {
        return Ok(Value::none());
    }
    interp.get_attr(&items[0], "display_name")
}

pub(super) fn name_addr_last_attr(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: &str,
) -> Result<Value> {
    let last = call_method(interp, self_val, "__getitem__", &[Value::int(-1)])?;
    interp.get_attr(&last, attr)
}

pub(super) fn angle_addr_find(
    interp: &mut Interpreter,
    self_val: &Value,
    target_tt: &str,
    attr: &str,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some(target_tt) {
            return interp.get_attr(x, attr);
        }
    }
    Ok(Value::none())
}

pub(super) fn angle_addr_addr_spec(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("addr-spec") {
            let lp = interp.get_attr(x, "local_part")?;
            let aspec = interp.get_attr(x, "addr_spec")?;
            if interp.truthy_value(&lp)? {
                return Ok(aspec);
            }
            let lp_s = py_str(interp, &lp)?;
            let aspec_s = py_str(interp, &aspec)?;
            return Ok(Value::string(format!(
                "{}{}",
                quote_string_rust(&lp_s),
                aspec_s
            )));
        }
    }
    Ok(Value::string("<>"))
}

pub(super) fn obs_route_domains(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut out = Vec::new();
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("domain") {
            out.push(interp.get_attr(x, "domain")?);
        }
    }
    Ok(Value::list(out))
}

pub(super) fn mailbox_display_name(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    if token_type_of(interp, &first)?.as_deref() == Some("name-addr") {
        interp.get_attr(&first, "display_name")
    } else {
        Ok(Value::none())
    }
}

pub(super) fn mailbox_route(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    if token_type_of(interp, &first)?.as_deref() == Some("name-addr") {
        interp.get_attr(&first, "route")
    } else {
        Ok(Value::none())
    }
}

pub(super) fn mailbox_first_attr(
    interp: &mut Interpreter,
    self_val: &Value,
    attr: &str,
) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    interp.get_attr(&first, attr)
}

// --- Domain / AddrSpec / DisplayName / LocalPart / DomainLiteral ---

pub(super) fn domain_prop(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let val = token_list_value(interp, self_val)?;
    let s = py_str(interp, &val)?;
    let joined: String = split_whitespace(&s).concat();
    Ok(Value::string(joined))
}

pub(super) fn addr_spec_local_part(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    interp.get_attr(&first, "local_part")
}

pub(super) fn addr_spec_domain(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    if items.len() < 3 {
        return Ok(Value::none());
    }
    interp.get_attr(items.last().unwrap(), "domain")
}

pub(super) fn addr_spec_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    if items.len() < 3 {
        return interp.get_attr(&items[0], "value");
    }
    let v0_val = interp.get_attr(&items[0], "value")?;
    let v1_val = interp.get_attr(&items[1], "value")?;
    let v2_val = interp.get_attr(&items[2], "value")?;
    let v0 = py_str(interp, &v0_val)?;
    let v1 = py_str(interp, &v1_val)?;
    let v2 = py_str(interp, &v2_val)?;
    Ok(Value::string(format!(
        "{}{}{}",
        trim_end_py(&v0),
        v1,
        trim_start_py(&v2)
    )))
}

pub(super) fn addr_spec_addr_spec(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let lp_val = interp.get_attr(self_val, "local_part")?;
    let lp_raw = py_str(interp, &lp_val)?;
    let needs_quote = code_points(&lp_raw).any(|(_, _, cp)| is_dot_atom_end_cp(cp));
    let lp = if needs_quote {
        quote_string_rust(&lp_raw)
    } else {
        lp_raw
    };
    let dom_val = interp.get_attr(self_val, "domain")?;
    if !dom_val.is_none() {
        let dom = py_str(interp, &dom_val)?;
        Ok(Value::string(format!("{lp}@{dom}")))
    } else {
        Ok(Value::string(lp))
    }
}

pub(super) fn display_name_display_name(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let mut res = list_items(interp, self_val)?;
    if res.is_empty() {
        return Ok(Value::string(""));
    }
    if token_type_of(interp, &res[0])?.as_deref() == Some("cfws") {
        res.remove(0);
    } else {
        let first_children = list_items(interp, &res[0])?;
        if !first_children.is_empty()
            && token_type_of(interp, &first_children[0])?.as_deref() == Some("cfws")
        {
            res[0] = make_token_with_items(interp, "TokenList", first_children[1..].to_vec())?;
        }
    }
    if !res.is_empty() {
        if token_type_of(interp, res.last().unwrap())?.as_deref() == Some("cfws") {
            res.pop();
        } else {
            let last_idx = res.len() - 1;
            let last_children = list_items(interp, &res[last_idx])?;
            if !last_children.is_empty()
                && token_type_of(interp, last_children.last().unwrap())?.as_deref() == Some("cfws")
            {
                let trimmed = last_children[..last_children.len() - 1].to_vec();
                res[last_idx] = make_token_with_items(interp, "TokenList", trimmed)?;
            }
        }
    }
    let tl = make_token_with_items(interp, "TokenList", res)?;
    interp.get_attr(&tl, "value")
}

pub(super) fn display_name_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let defects = interp.get_attr(self_val, "defects")?;
    let mut quote = interp.truthy_value(&defects)?;
    if !quote {
        for x in &items {
            if token_type_of(interp, x)?.as_deref() == Some("quoted-string") {
                quote = true;
                break;
            }
        }
    }
    if !items.is_empty() && quote {
        let mut pre = "";
        let mut post = "";
        let first_is_cfws = token_type_of(interp, &items[0])?.as_deref() == Some("cfws") || {
            let ch = list_items(interp, &items[0])?;
            !ch.is_empty() && token_type_of(interp, &ch[0])?.as_deref() == Some("cfws")
        };
        if first_is_cfws {
            pre = " ";
        }
        let last = items.last().unwrap();
        let last_is_cfws = token_type_of(interp, last)?.as_deref() == Some("cfws") || {
            let ch = list_items(interp, last)?;
            !ch.is_empty() && token_type_of(interp, ch.last().unwrap())?.as_deref() == Some("cfws")
        };
        if last_is_cfws {
            post = " ";
        }
        let dn_val = interp.get_attr(self_val, "display_name")?;
        let dn = py_str(interp, &dn_val)?;
        return Ok(Value::string(format!(
            "{pre}{}{post}",
            quote_string_rust(&dn)
        )));
    }
    token_list_value(interp, self_val)
}

pub(super) fn local_part_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    if token_type_of(interp, &first)?.as_deref() == Some("quoted-string") {
        interp.get_attr(&first, "quoted_value")
    } else {
        interp.get_attr(&first, "value")
    }
}

pub(super) fn local_part_local_part(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let dot = hvp_attr(interp, "DOT")?;
    let first = call_method(interp, self_val, "__getitem__", &[Value::int(0)])?;
    let mut toks = list_items(interp, &first)?;
    toks.push(dot.clone());

    let mut res: Vec<Value> = vec![dot.clone()];
    let mut last = dot;
    let mut last_is_tl = false;

    for tok in toks {
        let tok_tt = token_type_of(interp, &tok)?;
        if tok_tt.as_deref() == Some("cfws") {
            continue;
        }
        if last_is_tl && tok_tt.as_deref() == Some("dot") {
            let last_children = list_items(interp, &last)?;
            if !last_children.is_empty()
                && token_type_of(interp, last_children.last().unwrap())?.as_deref() == Some("cfws")
            {
                let trimmed = last_children[..last_children.len() - 1].to_vec();
                let new_last = make_token_with_items(interp, "TokenList", trimmed)?;
                *res.last_mut().unwrap() = new_last;
            }
        }
        let is_tl = is_token_list(interp, &tok)?;
        let last_tt = token_type_of(interp, &last)?;
        if is_tl && last_tt.as_deref() == Some("dot") {
            let tok_children = list_items(interp, &tok)?;
            if !tok_children.is_empty()
                && token_type_of(interp, &tok_children[0])?.as_deref() == Some("cfws")
            {
                let trimmed = tok_children[1..].to_vec();
                res.push(make_token_with_items(interp, "TokenList", trimmed)?);
            } else {
                res.push(tok);
            }
        } else {
            res.push(tok);
        }
        last = res.last().unwrap().clone();
        last_is_tl = is_tl;
    }

    let inner = if res.len() >= 2 {
        res[1..res.len() - 1].to_vec()
    } else {
        Vec::new()
    };
    let tl = make_token_with_items(interp, "TokenList", inner)?;
    interp.get_attr(&tl, "value")
}

pub(super) fn domain_literal_ip(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for x in &items {
        if token_type_of(interp, x)?.as_deref() == Some("ptext") {
            return interp.get_attr(x, "value");
        }
    }
    Ok(Value::none())
}

// --- Parameter / Attribute / Value / MimeParameters / ParameterizedHeaderValue ---

pub(super) fn parameter_section_number(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let sectioned = interp.get_attr(self_val, "sectioned")?;
    if interp.truthy_value(&sectioned)? {
        let sec = call_method(interp, self_val, "__getitem__", &[Value::int(1)])?;
        interp.get_attr(&sec, "number")
    } else {
        Ok(Value::int(0))
    }
}

pub(super) fn parameter_param_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for token in &items {
        let tt = token_type_of(interp, token)?;
        if tt.as_deref() == Some("value") {
            return interp.get_attr(token, "stripped_value");
        }
        if tt.as_deref() == Some("quoted-string") {
            for sub in &list_items(interp, token)? {
                if token_type_of(interp, sub)?.as_deref() == Some("bare-quoted-string") {
                    for inner in &list_items(interp, sub)? {
                        if token_type_of(interp, inner)?.as_deref() == Some("value") {
                            return interp.get_attr(inner, "stripped_value");
                        }
                    }
                }
            }
        }
    }
    Ok(Value::string(""))
}

pub(super) fn attribute_stripped_value(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for token in &items {
        if let Some(tt) = token_type_of(interp, token)?
            && tt.ends_with("attrtext")
        {
            return interp.get_attr(token, "value");
        }
    }
    Ok(Value::none())
}

pub(super) fn value_stripped_value(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    let mut token = items
        .first()
        .ok_or_else(|| PyError::named("IndexError", "list index out of range".to_string()))?;
    if token_type_of(interp, token)?.as_deref() == Some("cfws") {
        token = items
            .get(1)
            .ok_or_else(|| PyError::named("IndexError", "list index out of range".to_string()))?;
    }
    if let Some(tt) = token_type_of(interp, token)?
        && (tt.ends_with("quoted-string")
            || tt.ends_with("attribute")
            || tt.ends_with("extended-attribute"))
    {
        return interp.get_attr(token, "stripped_value");
    }
    interp.get_attr(self_val, "value")
}

pub(super) fn mime_parameters_collect_params(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Vec<(String, String)>> {
    let items = list_items(interp, self_val)?;
    let mut grouped: IndexMap<String, Vec<(i64, Value)>> = IndexMap::new();
    for token in items {
        let Some(tt) = token_type_of(interp, &token)? else {
            continue;
        };
        if !tt.ends_with("parameter") {
            continue;
        }
        let children = list_items(interp, &token)?;
        if children.is_empty()
            || token_type_of(interp, &children[0])?.as_deref() != Some("attribute")
        {
            continue;
        }
        let name_val = interp.get_attr(&children[0], "value")?;
        let name = trim_py(&py_str(interp, &name_val)?).to_string();
        let sec_num = interp
            .get_attr(&token, "section_number")?
            .as_int()
            .unwrap_or(0);
        grouped.entry(name).or_default().push((sec_num, token));
    }

    let urllib_parse = interp.load_module("urllib.parse")?;
    let unquote_to_bytes = interp.get_attr(&urllib_parse, "unquote_to_bytes")?;
    let unquote = interp.get_attr(&urllib_parse, "unquote")?;

    let mut out = Vec::with_capacity(grouped.len());
    for (name, mut parts) in grouped {
        parts.sort_by_key(|(sec, _)| *sec);
        let first_param = &parts[0].1;
        let cs_val = interp.get_attr(first_param, "charset")?;
        let charset = py_str(interp, &cs_val)?;
        let fe_val = interp.get_attr(first_param, "extended")?;
        let first_extended = interp.truthy_value(&fe_val)?;
        if !first_extended && parts.len() > 1 && parts[1].0 == 0 {
            add_defect(
                interp,
                &parts[1].1,
                "InvalidHeaderDefect",
                Some("duplicate parameter name; duplicate(s) ignored"),
            )?;
            parts.truncate(1);
        }

        let mut value_parts = String::new();
        let mut expected_sec: i64 = 0;
        for (section_number, param) in parts {
            let ext_val = interp.get_attr(&param, "extended")?;
            let extended = interp.truthy_value(&ext_val)?;
            if section_number != expected_sec {
                if !extended {
                    add_defect(
                        interp,
                        &param,
                        "InvalidHeaderDefect",
                        Some("duplicate parameter name; duplicate ignored"),
                    )?;
                    continue;
                } else {
                    add_defect(
                        interp,
                        &param,
                        "InvalidHeaderDefect",
                        Some("inconsistent RFC2231 parameter numbering"),
                    )?;
                }
            }
            expected_sec += 1;
            let raw_val = interp.get_attr(&param, "param_value")?;
            let val_str = if extended {
                match call_pos(
                    interp,
                    unquote_to_bytes.clone(),
                    std::slice::from_ref(&raw_val),
                ) {
                    Ok(raw_bytes) => {
                        let decoded_val = match call_method(
                            interp,
                            &raw_bytes,
                            "decode",
                            &[Value::string(&charset), Value::string("surrogateescape")],
                        ) {
                            Ok(s) => s,
                            Err(e)
                                if e.class_name_is("LookupError")
                                    || e.class_name_is("UnicodeEncodeError") =>
                            {
                                call_method(
                                    interp,
                                    &raw_bytes,
                                    "decode",
                                    &[Value::string("us-ascii"), Value::string("surrogateescape")],
                                )?
                            }
                            Err(e) => return Err(e),
                        };
                        if has_surrogates(interp, &decoded_val)? {
                            add_defect(interp, &param, "UndecodableBytesDefect", None)?;
                        }
                        py_str(interp, &decoded_val)?
                    }
                    Err(e) if e.class_name_is("UnicodeEncodeError") => {
                        let decoded_val = call_kw(
                            interp,
                            unquote.clone(),
                            &[raw_val],
                            &[("encoding", Value::string("latin-1"))],
                        )?;
                        py_str(interp, &decoded_val)?
                    }
                    Err(e) => return Err(e),
                }
            } else {
                py_str(interp, &raw_val)?
            };
            value_parts.push_str(&val_str);
        }
        out.push((name, value_parts));
    }
    Ok(out)
}

pub(super) fn mime_parameters_params(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let pairs = mime_parameters_collect_params(interp, self_val)?;
    let list_vals: Vec<Value> = pairs
        .into_iter()
        .map(|(k, v)| Value::tuple(vec![Value::string(k), Value::string(v)]))
        .collect();
    call_pos(
        interp,
        Value::builtin_function("iter"),
        &[Value::list(list_vals)],
    )
}

pub(super) fn mime_parameters_str(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let params_iter = interp.get_attr(self_val, "params")?;
    let pairs = list_items(interp, &params_iter)?;
    let mut rendered = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let kv = list_items(interp, &pair)?;
        if kv.len() < 2 {
            continue;
        }
        let name = py_str(interp, &kv[0])?;
        let value = py_str(interp, &kv[1])?;
        if !value.is_empty() {
            rendered.push(format!("{}={}", name, quote_string_rust(&value)));
        } else {
            rendered.push(name);
        }
    }
    let joined = rendered.join("; ");
    if joined.is_empty() {
        Ok(Value::string(""))
    } else {
        Ok(Value::string(format!(" {joined}")))
    }
}

pub(super) fn parameterized_header_value_params(
    interp: &mut Interpreter,
    self_val: &Value,
) -> Result<Value> {
    let items = list_items(interp, self_val)?;
    for token in items.iter().rev() {
        if token_type_of(interp, token)?.as_deref() == Some("mime-parameters") {
            return interp.get_attr(token, "params");
        }
    }
    Ok(Value::dict(PyDict::default()))
}

// --- MsgID ---

pub(super) fn msg_id_fold(
    interp: &mut Interpreter,
    self_val: &Value,
    policy: &Value,
) -> Result<Value> {
    let s = py_str(interp, self_val)?;
    let ls_val = interp.get_attr(policy, "linesep")?;
    let linesep = py_str(interp, &ls_val)?;
    Ok(Value::string(format!("{s}{linesep}")))
}

// --- Terminal and subclasses ---

pub(super) fn terminal_new(
    interp: &mut Interpreter,
    cls: &Value,
    value: Value,
    token_type: Value,
) -> Result<Value> {
    let str_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("str")
            .ok_or_else(|| PyError::runtime("str class not found".to_string()))?,
    );
    let str_new = interp.get_attr(&str_cls, "__new__")?;
    let inst = call_pos(interp, str_new, &[cls.clone(), value])?;
    interp.assign_attr(inst.clone(), "token_type", token_type)?;
    interp.assign_attr(inst.clone(), "defects", Value::list(Vec::new()))?;
    Ok(inst)
}

pub(super) fn terminal_repr(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cname = interp
        .get_attr(&cls, "__name__")?
        .as_str()
        .unwrap_or("Terminal")
        .to_string();
    let str_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("str")
            .ok_or_else(|| PyError::runtime("str class not found".to_string()))?,
    );
    let str_repr = interp.get_attr(&str_cls, "__repr__")?;
    let r = call_pos(interp, str_repr, std::slice::from_ref(self_val))?;
    Ok(Value::string(format!(
        "{cname}({})",
        r.as_str().unwrap_or("''")
    )))
}

pub(super) fn terminal_pprint(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cname = interp
        .get_attr(&cls, "__name__")?
        .as_str()
        .unwrap_or("Terminal")
        .to_string();
    let tt_val = interp.get_attr(self_val, "token_type")?;
    let tt = py_str(interp, &tt_val)?;
    call_pos(
        interp,
        Value::builtin_function("print"),
        &[Value::string(format!("{cname}/{tt}"))],
    )?;
    Ok(Value::none())
}

pub(super) fn terminal_all_defects(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let defects = interp.get_attr(self_val, "defects")?;
    Ok(Value::list(list_items(interp, &defects)?))
}

pub(super) fn terminal_pp(
    interp: &mut Interpreter,
    self_val: &Value,
    indent: &str,
) -> Result<Value> {
    let cls = interp.get_attr(self_val, "__class__")?;
    let cname = interp
        .get_attr(&cls, "__name__")?
        .as_str()
        .unwrap_or("Terminal")
        .to_string();
    let tt_val = interp.get_attr(self_val, "token_type")?;
    let tt = py_str(interp, &tt_val)?;
    let str_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("str")
            .ok_or_else(|| PyError::runtime("str class not found".to_string()))?,
    );
    let str_repr = interp.get_attr(&str_cls, "__repr__")?;
    let r = call_pos(interp, str_repr, std::slice::from_ref(self_val))?;
    let defects = interp.get_attr(self_val, "defects")?;
    let def_str = if interp.truthy_value(&defects)? {
        format!(" {}", py_str(interp, &defects)?)
    } else {
        String::new()
    };
    Ok(Value::list(vec![Value::string(format!(
        "{indent}{cname}/{tt}({}){def_str}",
        r.as_str().unwrap_or("''")
    ))]))
}

pub(super) fn terminal_getnewargs(interp: &mut Interpreter, self_val: &Value) -> Result<Value> {
    let s = py_str(interp, self_val)?;
    let tt = interp.get_attr(self_val, "token_type")?;
    Ok(Value::tuple(vec![Value::string(s), tt]))
}
