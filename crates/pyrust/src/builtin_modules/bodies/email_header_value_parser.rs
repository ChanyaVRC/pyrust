// `email._header_value_parser` module — 100% native-Rust Python 3.12.3 implementation (issue #3981).
//
// RFC 5322 / RFC 2045 / RFC 2047 / RFC 2231 structured header parser, token
// tree model (`TokenList` and subclasses, `Terminal` and subclasses), parser
// routines (`get_*`, `parse_*`), and header folding (`_refold_parse_tree`,
// `_fold_as_ew`, `_fold_mime_parameters`).
//
// Reference: <https://github.com/python/cpython/blob/v3.12.3/Lib/email/_header_value_parser.py>

#[path = "email_header_value_parser/fold.rs"]
mod fold;
#[path = "email_header_value_parser/parsers.rs"]
mod parsers;
#[path = "email_header_value_parser/support.rs"]
mod support;
#[path = "email_header_value_parser/tokens.rs"]
mod tokens;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::Result;
use crate::interpreter::builtin_args::{OptValueRef, PyBool, PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

const MODULE_DOC: &str =
    "Header value parser implementing various email-related RFC parsing rules.";

fn pair_val((tok, rem): (Value, String)) -> Value {
    Value::tuple(vec![tok, Value::string(rem)])
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let sys_mod = interp.load_module("sys")?;
    let urllib_mod = interp.load_module("urllib")?;
    let _ = interp.load_module("urllib.parse")?;
    let string_mod = interp.load_module("string")?;
    let hexdigits = interp.get_attr(&string_mod, "hexdigits")?;
    let operator_mod = interp.load_module("operator")?;
    let itemgetter = interp.get_attr(&operator_mod, "itemgetter")?;
    let ew_mod = interp.load_module("email._encoded_words")?;
    let errors_mod = interp.load_module("email.errors")?;
    let utils_mod = interp.load_module("email.utils")?;

    // Link `_InvalidEwError` to inherit from `email.errors.HeaderParseError`.
    let hpe_cls = interp.get_attr(&errors_mod, "HeaderParseError")?;
    if let ValueKind::PyClass(hpe_rc) = hpe_cls.kind()
        && let Some(inv_ew_val) = module.borrow().attrs.get("_InvalidEwError").cloned()
        && let ValueKind::PyClass(inv_rc) = inv_ew_val.kind()
    {
        link_class_bases(inv_rc, vec![Rc::clone(hpe_rc)]);
    }

    // Compile regex objects matching CPython 3.12.3.
    let re_compile = interp.get_attr(&re_mod, "compile")?;
    let re_escape = interp.get_attr(&re_mod, "escape")?;
    let re_verbose = interp.get_attr(&re_mod, "VERBOSE")?;
    let re_multiline = interp.get_attr(&re_mod, "MULTILINE")?;
    let rfc2047_flags = support::call_method(interp, &re_verbose, "__or__", &[re_multiline])?;

    let rfc2047_pat = r"
   =\?            # literal =?
   [^?]*          # charset
   \?             # literal ?
   [qQbB]         # literal 'q' or 'b', case insensitive
   \?             # literal ?
  .*?             # encoded word
  \?=             # literal ?=
";
    let rfc2047_matcher = support::call_pos(
        interp,
        re_compile.clone(),
        &[Value::string(rfc2047_pat), rfc2047_flags],
    )?;

    let wsp_re = support::call_pos(interp, re_compile.clone(), &[Value::string("([ \t]+)")])?;
    let wsp_splitter = interp.get_attr(&wsp_re, "split")?;

    let esc_atom = support::call_pos(
        interp,
        re_escape.clone(),
        &[Value::string(support::ATOM_ENDS_STR)],
    )?;
    let atom_re = support::call_pos(
        interp,
        re_compile.clone(),
        &[Value::string(format!(
            "[^{}]+",
            esc_atom.as_str().unwrap_or("")
        ))],
    )?;
    let non_atom_end_matcher = interp.get_attr(&atom_re, "match")?;

    let np_re = support::call_pos(
        interp,
        re_compile.clone(),
        &[Value::string("[\x00-\x20\x7F]")],
    )?;
    let non_printable_finder = interp.get_attr(&np_re, "findall")?;

    let esc_tok = support::call_pos(
        interp,
        re_escape.clone(),
        &[Value::string(support::TOKEN_ENDS_STR)],
    )?;
    let tok_re = support::call_pos(
        interp,
        re_compile.clone(),
        &[Value::string(format!(
            "[^{}]+",
            esc_tok.as_str().unwrap_or("")
        ))],
    )?;
    let non_token_end_matcher = interp.get_attr(&tok_re, "match")?;

    let esc_attr = support::call_pos(
        interp,
        re_escape.clone(),
        &[Value::string(support::ATTRIBUTE_ENDS_STR)],
    )?;
    let attr_re = support::call_pos(
        interp,
        re_compile.clone(),
        &[Value::string(format!(
            "[^{}]+",
            esc_attr.as_str().unwrap_or("")
        ))],
    )?;
    let non_attribute_end_matcher = interp.get_attr(&attr_re, "match")?;

    let esc_eattr = support::call_pos(
        interp,
        re_escape,
        &[Value::string(support::EXTENDED_ATTRIBUTE_ENDS_STR)],
    )?;
    let eattr_re = support::call_pos(
        interp,
        re_compile,
        &[Value::string(format!(
            "[^{}]+",
            esc_eattr.as_str().unwrap_or("")
        ))],
    )?;
    let non_extended_attribute_end_matcher = interp.get_attr(&eattr_re, "match")?;

    // Construct terminal singletons (`DOT`, `ListSeparator`, `RouteComponentMarker`).
    let vt_cls = module.borrow().attrs.get("ValueTerminal").cloned().unwrap();
    let dot_val = support::call_pos(
        interp,
        vt_cls.clone(),
        &[Value::string("."), Value::string("dot")],
    )?;
    let list_sep_val = support::call_pos(
        interp,
        vt_cls.clone(),
        &[Value::string(","), Value::string("list-separator")],
    )?;
    interp.assign_attr(list_sep_val.clone(), "as_ew_allowed", Value::bool_(false))?;
    let route_marker_val = support::call_pos(
        interp,
        vt_cls,
        &[Value::string("@"), Value::string("route-component-marker")],
    )?;

    let mut attrs = module.borrow_mut();
    attrs.insert_attr("re".to_string(), re_mod);
    attrs.insert_attr("sys".to_string(), sys_mod);
    attrs.insert_attr("urllib".to_string(), urllib_mod);
    attrs.insert_attr("hexdigits".to_string(), hexdigits);
    attrs.insert_attr("itemgetter".to_string(), itemgetter);
    attrs.insert_attr("_ew".to_string(), ew_mod);
    attrs.insert_attr("errors".to_string(), errors_mod);
    attrs.insert_attr("utils".to_string(), utils_mod);

    attrs.insert_attr("WSP".to_string(), support::make_char_set(support::WSP_STR));
    attrs.insert_attr(
        "CFWS_LEADER".to_string(),
        support::make_char_set(support::CFWS_LEADER_STR),
    );
    attrs.insert_attr(
        "SPECIALS".to_string(),
        support::make_char_set(support::SPECIALS_STR),
    );
    attrs.insert_attr(
        "ATOM_ENDS".to_string(),
        support::make_char_set(support::ATOM_ENDS_STR),
    );
    attrs.insert_attr(
        "DOT_ATOM_ENDS".to_string(),
        support::make_char_set(support::DOT_ATOM_ENDS_STR),
    );
    attrs.insert_attr(
        "PHRASE_ENDS".to_string(),
        support::make_char_set(support::PHRASE_ENDS_STR),
    );
    attrs.insert_attr(
        "TSPECIALS".to_string(),
        support::make_char_set(support::TSPECIALS_STR),
    );
    attrs.insert_attr(
        "TOKEN_ENDS".to_string(),
        support::make_char_set(support::TOKEN_ENDS_STR),
    );
    attrs.insert_attr(
        "ASPECIALS".to_string(),
        support::make_char_set(support::ASPECIALS_STR),
    );
    attrs.insert_attr(
        "ATTRIBUTE_ENDS".to_string(),
        support::make_char_set(support::ATTRIBUTE_ENDS_STR),
    );
    attrs.insert_attr(
        "EXTENDED_ATTRIBUTE_ENDS".to_string(),
        support::make_char_set(support::EXTENDED_ATTRIBUTE_ENDS_STR),
    );

    attrs.insert_attr("rfc2047_matcher".to_string(), rfc2047_matcher);
    attrs.insert_attr("DOT".to_string(), dot_val);
    attrs.insert_attr("ListSeparator".to_string(), list_sep_val);
    attrs.insert_attr("RouteComponentMarker".to_string(), route_marker_val);
    attrs.insert_attr("_wsp_splitter".to_string(), wsp_splitter);
    attrs.insert_attr("_non_atom_end_matcher".to_string(), non_atom_end_matcher);
    attrs.insert_attr("_non_printable_finder".to_string(), non_printable_finder);
    attrs.insert_attr("_non_token_end_matcher".to_string(), non_token_end_matcher);
    attrs.insert_attr(
        "_non_attribute_end_matcher".to_string(),
        non_attribute_end_matcher,
    );
    attrs.insert_attr(
        "_non_extended_attribute_end_matcher".to_string(),
        non_extended_attribute_end_matcher,
    );
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("email"),
    }

    fn quote_string(value: PyValue) -> Result<Value> {
        let s = support::py_str(_interp, &value.0)?;
        Ok(Value::string(support::quote_string_rust(&s)))
    }

    // ─── TokenList hierarchy ────────────────────────────────────────────────

    class TokenList("list") {
        constants {
            "token_type" => Value::none(),
            "syntactic_break" => Value::bool_(true),
            "ew_combine_allowed" => Value::bool_(true),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kw: IndexMap<String, Value>,
        ) -> Result<Value> {
            tokens::token_list_init(_interp, self_val.0, args, kw)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_str(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_repr(_interp, self_val.0)
        }

        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_value(_interp, self_val.0)
        }

        #[getter]
        fn all_defects(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_all_defects(_interp, self_val.0)
        }

        fn startswith_fws(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_startswith_fws(_interp, self_val.0)
        }

        #[getter]
        fn as_ew_allowed(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_as_ew_allowed(_interp, self_val.0)
        }

        #[getter]
        fn comments(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::token_list_comments(_interp, self_val.0)
        }

        fn fold(
            #[positional_only] self_val: PyValueRef<'_>,
            #[keyword_only] policy: PyValue,
        ) -> Result<Value> {
            tokens::token_list_fold(_interp, self_val.0, &policy.0)
        }

        fn pprint(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("".into())] indent: PyStr<'_>,
        ) -> Result<Value> {
            tokens::token_list_pprint(_interp, self_val.0, indent.0.as_ref())
        }

        fn ppstr(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("".into())] indent: PyStr<'_>,
        ) -> Result<Value> {
            tokens::token_list_ppstr(_interp, self_val.0, indent.0.as_ref())
        }

        fn _pp(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("".into())] indent: PyStr<'_>,
        ) -> Result<Value> {
            tokens::token_list_pp(_interp, self_val.0, indent.0.as_ref())
        }
    }

    class WhiteSpaceTokenList("TokenList") {
        #[getter]
        fn value(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::string(" "))
        }

        #[getter]
        fn comments(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::ws_token_list_comments(_interp, self_val.0)
        }
    }

    class UnstructuredTokenList("TokenList") {
        constants {
            "token_type" => Value::string("unstructured"),
        }
    }

    class Phrase("TokenList") {
        constants {
            "token_type" => Value::string("phrase"),
        }
    }

    class Word("TokenList") {
        constants {
            "token_type" => Value::string("word"),
        }
    }

    class CFWSList("WhiteSpaceTokenList") {
        constants {
            "token_type" => Value::string("cfws"),
        }
    }

    class Atom("TokenList") {
        constants {
            "token_type" => Value::string("atom"),
        }
    }

    class Token("TokenList") {
        constants {
            "token_type" => Value::string("token"),
            "encode_as_ew" => Value::bool_(false),
        }
    }

    class EncodedWord("TokenList") {
        constants {
            "token_type" => Value::string("encoded-word"),
            "cte" => Value::none(),
            "charset" => Value::none(),
            "lang" => Value::none(),
        }
    }

    class QuotedString("TokenList") {
        constants {
            "token_type" => Value::string("quoted-string"),
        }

        #[getter]
        fn content(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::quoted_string_content(_interp, self_val.0)
        }

        #[getter]
        fn quoted_value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::quoted_string_quoted_value(_interp, self_val.0)
        }

        #[getter]
        fn stripped_value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::quoted_string_content(_interp, self_val.0)
        }
    }

    class BareQuotedString("QuotedString") {
        constants {
            "token_type" => Value::string("bare-quoted-string"),
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::bare_quoted_string_str(_interp, self_val.0)
        }

        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::bare_quoted_string_value(_interp, self_val.0)
        }
    }

    class Comment("WhiteSpaceTokenList") {
        constants {
            "token_type" => Value::string("comment"),
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::comment_str(_interp, self_val.0)
        }

        fn quote(
            #[positional_only] _self: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            tokens::comment_quote(_interp, &value.0)
        }

        #[getter]
        fn content(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::comment_content(_interp, self_val.0)
        }

        #[getter]
        fn comments(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::comment_comments(_interp, self_val.0)
        }
    }

    class AddressList("TokenList") {
        constants {
            "token_type" => Value::string("address-list"),
        }

        #[getter]
        fn addresses(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_list_addresses(_interp, self_val.0)
        }

        #[getter]
        fn mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_list_mailboxes(_interp, self_val.0, "mailboxes")
        }

        #[getter]
        fn all_mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_list_mailboxes(_interp, self_val.0, "all_mailboxes")
        }
    }

    class Address("TokenList") {
        constants {
            "token_type" => Value::string("address"),
        }

        #[getter]
        fn display_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_display_name(_interp, self_val.0)
        }

        #[getter]
        fn mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_mailboxes(_interp, self_val.0, false)
        }

        #[getter]
        fn all_mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::address_mailboxes(_interp, self_val.0, true)
        }
    }

    class MailboxList("TokenList") {
        constants {
            "token_type" => Value::string("mailbox-list"),
        }

        #[getter]
        fn mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_list_mailboxes(_interp, self_val.0, false)
        }

        #[getter]
        fn all_mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_list_mailboxes(_interp, self_val.0, true)
        }
    }

    class GroupList("TokenList") {
        constants {
            "token_type" => Value::string("group-list"),
        }

        #[getter]
        fn mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::group_list_mailboxes(_interp, self_val.0, "mailboxes")
        }

        #[getter]
        fn all_mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::group_list_mailboxes(_interp, self_val.0, "all_mailboxes")
        }
    }

    class Group("TokenList") {
        constants {
            "token_type" => Value::string("group"),
        }

        #[getter]
        fn mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::group_mailboxes(_interp, self_val.0, "mailboxes")
        }

        #[getter]
        fn all_mailboxes(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::group_mailboxes(_interp, self_val.0, "all_mailboxes")
        }

        #[getter]
        fn display_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::group_display_name(_interp, self_val.0)
        }
    }

    class NameAddr("TokenList") {
        constants {
            "token_type" => Value::string("name-addr"),
        }

        #[getter]
        fn display_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::name_addr_display_name(_interp, self_val.0)
        }

        #[getter]
        fn local_part(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::name_addr_last_attr(_interp, self_val.0, "local_part")
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::name_addr_last_attr(_interp, self_val.0, "domain")
        }

        #[getter]
        fn route(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::name_addr_last_attr(_interp, self_val.0, "route")
        }

        #[getter]
        fn addr_spec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::name_addr_last_attr(_interp, self_val.0, "addr_spec")
        }
    }

    class AngleAddr("TokenList") {
        constants {
            "token_type" => Value::string("angle-addr"),
        }

        #[getter]
        fn local_part(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::angle_addr_find(_interp, self_val.0, "addr-spec", "local_part")
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::angle_addr_find(_interp, self_val.0, "addr-spec", "domain")
        }

        #[getter]
        fn route(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::angle_addr_find(_interp, self_val.0, "obs-route", "domains")
        }

        #[getter]
        fn addr_spec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::angle_addr_addr_spec(_interp, self_val.0)
        }
    }

    class ObsRoute("TokenList") {
        constants {
            "token_type" => Value::string("obs-route"),
        }

        #[getter]
        fn domains(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::obs_route_domains(_interp, self_val.0)
        }
    }

    class Mailbox("TokenList") {
        constants {
            "token_type" => Value::string("mailbox"),
        }

        #[getter]
        fn display_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_display_name(_interp, self_val.0)
        }

        #[getter]
        fn local_part(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_first_attr(_interp, self_val.0, "local_part")
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_first_attr(_interp, self_val.0, "domain")
        }

        #[getter]
        fn route(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_route(_interp, self_val.0)
        }

        #[getter]
        fn addr_spec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mailbox_first_attr(_interp, self_val.0, "addr_spec")
        }
    }

    class InvalidMailbox("TokenList") {
        constants {
            "token_type" => Value::string("invalid-mailbox"),
        }

        #[getter]
        fn display_name(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn local_part(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn domain(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn route(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn addr_spec(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }
    }

    class Domain("TokenList") {
        constants {
            "token_type" => Value::string("domain"),
            "as_ew_allowed" => Value::bool_(false),
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::domain_prop(_interp, self_val.0)
        }
    }

    class DotAtom("TokenList") {
        constants {
            "token_type" => Value::string("dot-atom"),
        }
    }

    class DotAtomText("TokenList") {
        constants {
            "token_type" => Value::string("dot-atom-text"),
            "as_ew_allowed" => Value::bool_(true),
        }
    }

    class NoFoldLiteral("TokenList") {
        constants {
            "token_type" => Value::string("no-fold-literal"),
            "as_ew_allowed" => Value::bool_(false),
        }
    }

    class AddrSpec("TokenList") {
        constants {
            "token_type" => Value::string("addr-spec"),
            "as_ew_allowed" => Value::bool_(false),
        }

        #[getter]
        fn local_part(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::addr_spec_local_part(_interp, self_val.0)
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::addr_spec_domain(_interp, self_val.0)
        }

        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::addr_spec_value(_interp, self_val.0)
        }

        #[getter]
        fn addr_spec(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::addr_spec_addr_spec(_interp, self_val.0)
        }
    }

    class ObsLocalPart("TokenList") {
        constants {
            "token_type" => Value::string("obs-local-part"),
            "as_ew_allowed" => Value::bool_(false),
        }
    }

    class DisplayName("Phrase") {
        constants {
            "token_type" => Value::string("display-name"),
            "ew_combine_allowed" => Value::bool_(false),
        }

        #[getter]
        fn display_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::display_name_display_name(_interp, self_val.0)
        }

        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::display_name_value(_interp, self_val.0)
        }
    }

    class LocalPart("TokenList") {
        constants {
            "token_type" => Value::string("local-part"),
            "as_ew_allowed" => Value::bool_(false),
        }

        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::local_part_value(_interp, self_val.0)
        }

        #[getter]
        fn local_part(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::local_part_local_part(_interp, self_val.0)
        }
    }

    class DomainLiteral("TokenList") {
        constants {
            "token_type" => Value::string("domain-literal"),
            "as_ew_allowed" => Value::bool_(false),
        }

        #[getter]
        fn domain(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::domain_prop(_interp, self_val.0)
        }

        #[getter]
        fn ip(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::domain_literal_ip(_interp, self_val.0)
        }
    }

    class MIMEVersion("TokenList") {
        constants {
            "token_type" => Value::string("mime-version"),
            "major" => Value::none(),
            "minor" => Value::none(),
        }
    }

    class Parameter("TokenList") {
        constants {
            "token_type" => Value::string("parameter"),
            "sectioned" => Value::bool_(false),
            "extended" => Value::bool_(false),
            "charset" => Value::string("us-ascii"),
        }

        #[getter]
        fn section_number(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::parameter_section_number(_interp, self_val.0)
        }

        #[getter]
        fn param_value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::parameter_param_value(_interp, self_val.0)
        }
    }

    class InvalidParameter("Parameter") {
        constants {
            "token_type" => Value::string("invalid-parameter"),
        }
    }

    class Attribute("TokenList") {
        constants {
            "token_type" => Value::string("attribute"),
        }

        #[getter]
        fn stripped_value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::attribute_stripped_value(_interp, self_val.0)
        }
    }

    class Section("TokenList") {
        constants {
            "token_type" => Value::string("section"),
            "number" => Value::none(),
        }
    }

    class Value("TokenList") {
        constants {
            "token_type" => Value::string("value"),
        }

        #[getter]
        fn stripped_value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::value_stripped_value(_interp, self_val.0)
        }
    }

    class MimeParameters("TokenList") {
        constants {
            "token_type" => Value::string("mime-parameters"),
            "syntactic_break" => Value::bool_(false),
        }

        #[getter]
        fn params(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mime_parameters_params(_interp, self_val.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::mime_parameters_str(_interp, self_val.0)
        }
    }

    class ParameterizedHeaderValue("TokenList") {
        constants {
            "syntactic_break" => Value::bool_(false),
        }

        #[getter]
        fn params(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::parameterized_header_value_params(_interp, self_val.0)
        }
    }

    class ContentType("ParameterizedHeaderValue") {
        constants {
            "token_type" => Value::string("content-type"),
            "as_ew_allowed" => Value::bool_(false),
            "maintype" => Value::string("text"),
            "subtype" => Value::string("plain"),
        }
    }

    class ContentDisposition("ParameterizedHeaderValue") {
        constants {
            "token_type" => Value::string("content-disposition"),
            "as_ew_allowed" => Value::bool_(false),
            "content_disposition" => Value::none(),
        }
    }

    class ContentTransferEncoding("TokenList") {
        constants {
            "token_type" => Value::string("content-transfer-encoding"),
            "as_ew_allowed" => Value::bool_(false),
            "cte" => Value::string("7bit"),
        }
    }

    class HeaderLabel("TokenList") {
        constants {
            "token_type" => Value::string("header-label"),
            "as_ew_allowed" => Value::bool_(false),
        }
    }

    class MsgID("TokenList") {
        constants {
            "token_type" => Value::string("msg-id"),
            "as_ew_allowed" => Value::bool_(false),
        }

        fn fold(
            #[positional_only] self_val: PyValueRef<'_>,
            policy: PyValue,
        ) -> Result<Value> {
            tokens::msg_id_fold(_interp, self_val.0, &policy.0)
        }
    }

    class MessageID("MsgID") {
        constants {
            "token_type" => Value::string("message-id"),
        }
    }

    class InvalidMessageID("MessageID") {
        constants {
            "token_type" => Value::string("invalid-message-id"),
        }
    }

    class Header("TokenList") {
        constants {
            "token_type" => Value::string("header"),
        }
    }

    // ─── Terminal hierarchy ─────────────────────────────────────────────────

    class Terminal("str") {
        constants {
            "as_ew_allowed" => Value::bool_(true),
            "ew_combine_allowed" => Value::bool_(true),
            "syntactic_break" => Value::bool_(true),
        }

        fn __new__(
            #[positional_only] cls: PyValueRef<'_>,
            value: PyValue,
            token_type: PyValue,
        ) -> Result<Value> {
            tokens::terminal_new(_interp, cls.0, value.0, token_type.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::terminal_repr(_interp, self_val.0)
        }

        fn pprint(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::terminal_pprint(_interp, self_val.0)
        }

        #[getter]
        fn all_defects(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::terminal_all_defects(_interp, self_val.0)
        }

        fn _pp(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default("".into())] indent: PyStr<'_>,
        ) -> Result<Value> {
            tokens::terminal_pp(_interp, self_val.0, indent.0.as_ref())
        }

        fn pop_trailing_ws(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::none())
        }

        #[getter]
        fn comments(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::list(Vec::new()))
        }

        fn __getnewargs__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            tokens::terminal_getnewargs(_interp, self_val.0)
        }
    }

    class WhiteSpaceTerminal("Terminal") {
        #[getter]
        fn value(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::string(" "))
        }

        fn startswith_fws(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(true))
        }
    }

    class ValueTerminal("Terminal") {
        #[getter]
        fn value(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            Ok(self_val.0.clone())
        }

        fn startswith_fws(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::bool_(false))
        }
    }

    class EWWhiteSpaceTerminal("WhiteSpaceTerminal") {
        #[getter]
        fn value(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::string(""))
        }

        fn __str__(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            Ok(Value::string(""))
        }
    }

    /// Invalid encoded word found while parsing headers.
    exception _InvalidEwError(Exception);

    // ─── Parser functions ───────────────────────────────────────────────────

    fn _validate_xtext(xtext: PyValue) -> Result<Value> {
        support::validate_xtext(_interp, &xtext.0)?;
        Ok(Value::none())
    }

    fn _get_ptext_to_endchars(value: PyValue, endchars: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        let e = support::expect_str(_interp, &endchars.0)?;
        let (pt, rem, had_qp) = support::get_ptext_to_endchars(&v, &e);
        Ok(Value::tuple(vec![
            Value::string(pt),
            Value::string(rem),
            Value::bool_(had_qp),
        ]))
    }

    fn get_fws(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_fws_impl(_interp, &v)?))
    }

    fn get_encoded_word(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_encoded_word_impl(_interp, &v)?))
    }

    fn get_unstructured(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::get_unstructured_impl(_interp, &v)
    }

    fn get_qp_ctext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_qp_ctext_impl(_interp, &v)?))
    }

    fn get_qcontent(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_qcontent_impl(_interp, &v)?))
    }

    fn get_atext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_atext_impl(_interp, &v)?))
    }

    fn get_bare_quoted_string(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_bare_quoted_string_impl(_interp, &v)?))
    }

    fn get_comment(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_comment_impl(_interp, &v)?))
    }

    fn get_cfws(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_cfws_impl(_interp, &v)?))
    }

    fn get_quoted_string(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_quoted_string_impl(_interp, &v)?))
    }

    fn get_atom(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_atom_impl(_interp, &v)?))
    }

    fn get_dot_atom_text(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_dot_atom_text_impl(_interp, &v)?))
    }

    fn get_dot_atom(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_dot_atom_impl(_interp, &v)?))
    }

    fn get_word(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_word_impl(_interp, &v)?))
    }

    fn get_phrase(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_phrase_impl(_interp, &v)?))
    }

    fn get_local_part(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_local_part_impl(_interp, &v)?))
    }

    fn get_obs_local_part(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_obs_local_part_impl(_interp, &v)?))
    }

    fn get_dtext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_dtext_impl(_interp, &v)?))
    }

    fn _check_for_early_dl_end(value: PyValue, domain_literal: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        let early = parsers::check_for_early_dl_end_impl(_interp, &v, &domain_literal.0)?;
        Ok(Value::bool_(early))
    }

    fn get_domain_literal(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_domain_literal_impl(_interp, &v)?))
    }

    fn get_domain(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_domain_impl(_interp, &v)?))
    }

    fn get_addr_spec(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_addr_spec_impl(_interp, &v)?))
    }

    fn get_obs_route(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_obs_route_impl(_interp, &v)?))
    }

    fn get_angle_addr(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_angle_addr_impl(_interp, &v)?))
    }

    fn get_display_name(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_display_name_impl(_interp, &v)?))
    }

    fn get_name_addr(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_name_addr_impl(_interp, &v)?))
    }

    fn get_mailbox(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_mailbox_impl(_interp, &v)?))
    }

    fn get_invalid_mailbox(value: PyValue, endchars: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        let e = support::expect_str(_interp, &endchars.0)?;
        Ok(pair_val(parsers::get_invalid_mailbox_impl(_interp, &v, &e)?))
    }

    fn get_mailbox_list(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_mailbox_list_impl(_interp, &v)?))
    }

    fn get_group_list(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_group_list_impl(_interp, &v)?))
    }

    fn get_group(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_group_impl(_interp, &v)?))
    }

    fn get_address(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_address_impl(_interp, &v)?))
    }

    fn get_address_list(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_address_list_impl(_interp, &v)?))
    }

    fn get_no_fold_literal(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_no_fold_literal_impl(_interp, &v)?))
    }

    fn get_msg_id(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_msg_id_impl(_interp, &v)?))
    }

    fn parse_message_id(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_message_id_impl(_interp, &v)
    }

    fn parse_mime_version(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_mime_version_impl(_interp, &v)
    }

    fn get_invalid_parameter(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_invalid_parameter_impl(_interp, &v)?))
    }

    fn get_ttext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_ttext_impl(_interp, &v)?))
    }

    fn get_token(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_token_impl(_interp, &v)?))
    }

    fn get_attrtext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_attrtext_impl(_interp, &v)?))
    }

    fn get_attribute(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_attribute_impl(_interp, &v)?))
    }

    fn get_extended_attrtext(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_extended_attrtext_impl(_interp, &v)?))
    }

    fn get_extended_attribute(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_extended_attribute_impl(_interp, &v)?))
    }

    fn get_section(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_section_impl(_interp, &v)?))
    }

    fn get_value(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_value_impl(_interp, &v)?))
    }

    fn get_parameter(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        Ok(pair_val(parsers::get_parameter_impl(_interp, &v)?))
    }

    fn parse_mime_parameters(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_mime_parameters_impl(_interp, &v)
    }

    fn _find_mime_parameters(tokenlist: PyValue, value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::find_mime_parameters_impl(_interp, &tokenlist.0, &v)?;
        Ok(Value::none())
    }

    fn parse_content_type_header(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_content_type_header_impl(_interp, &v)
    }

    fn parse_content_disposition_header(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_content_disposition_header_impl(_interp, &v)
    }

    fn parse_content_transfer_encoding_header(value: PyValue) -> Result<Value> {
        let v = support::expect_str(_interp, &value.0)?;
        parsers::parse_content_transfer_encoding_header_impl(_interp, &v)
    }

    // ─── Folding helpers ────────────────────────────────────────────────────

    fn _steal_trailing_WSP_if_exists(lines: PyValue) -> Result<Value> {
        fold::steal_trailing_wsp_py(_interp, &lines.0)
    }

    fn _refold_parse_tree(
        parse_tree: PyValue,
        #[keyword_only] policy: PyValue,
    ) -> Result<Value> {
        fold::refold_parse_tree(_interp, &parse_tree.0, &policy.0)
    }

    fn _fold_as_ew(
        to_encode: PyValue,
        lines: PyValue,
        maxlen: PyValue,
        last_ew: OptValueRef<'_>,
        ew_combine_allowed: PyBool,
        charset: PyValue,
    ) -> Result<Value> {
        let te = support::expect_str(_interp, &to_encode.0)?;
        let cs = support::expect_str(_interp, &charset.0)?;
        let ml = fold::parse_maxlen_arg(&maxlen.0)?;
        let le = match last_ew.as_value() {
            Some(v) if !v.is_none() => v.as_int().and_then(|n| usize::try_from(n).ok()),
            _ => None,
        };
        fold::fold_as_ew_py(
            _interp,
            &te,
            &lines.0,
            ml,
            le,
            ew_combine_allowed.0,
            &cs,
        )
    }

    fn _fold_mime_parameters(
        part: PyValue,
        lines: PyValue,
        maxlen: PyValue,
        encoding: PyValue,
    ) -> Result<Value> {
        let enc = support::expect_str(_interp, &encoding.0)?;
        let ml = fold::parse_maxlen_arg(&maxlen.0)?;
        fold::fold_mime_parameters_py(_interp, &part.0, &lines.0, ml, &enc)
    }
}
