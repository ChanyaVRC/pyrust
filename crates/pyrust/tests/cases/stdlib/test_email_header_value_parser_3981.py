"""CPython 3.12.3 differential parity tests for email._encoded_words,
email._header_value_parser, and email.headerregistry.*Header.value_parser
(issue #3981).
"""

import sys
import email
import email._encoded_words as ew
import email._header_value_parser as hvp
from email import errors, headerregistry, policy


# --- 1. Package binding & module exports ------------------------------------

assert email._encoded_words is ew
assert email._header_value_parser is hvp
assert sys.modules["email._encoded_words"] is ew
assert sys.modules["email._header_value_parser"] is hvp
assert ew.__package__ == "email"
assert hvp.__package__ == "email"
assert ew.__all__ == [
    "decode_q",
    "encode_q",
    "decode_b",
    "encode_b",
    "len_q",
    "len_b",
    "decode",
    "encode",
]
print("pkg_binding", True)


# --- 2. email._encoded_words ------------------------------------------------

assert ew.decode_q(b"hello_world=21=3F") == (b"hello world!?", [])
assert ew.encode_q(b"hello world!?") == "hello_world!=3F"
assert ew.len_q(b"hello world!?") == len("hello_world!=3F")

assert ew.encode_b(b"hello") == "aGVsbG8="
assert ew.len_b(b"") == 0
assert ew.len_b(b"a") == 4
assert ew.len_b(b"ab") == 4
assert ew.len_b(b"abc") == 4
assert ew.len_b(b"abcd") == 8

b_ok, d_ok = ew.decode_b(b"aGVsbG8=")
assert b_ok == b"hello" and d_ok == []

b_pad, d_pad = ew.decode_b(b"aGVsbG8")
assert b_pad == b"hello"
assert [type(d).__name__ for d in d_pad] == ["InvalidBase64PaddingDefect"]

b_chr, d_chr = ew.decode_b(b"aGVs!bG8=")
assert b_chr == b"hello"
assert [type(d).__name__ for d in d_chr] == ["InvalidBase64CharactersDefect"]

b_both, d_both = ew.decode_b(b"aGVs!bG8")
assert b_both == b"hello"
assert [type(d).__name__ for d in d_both] == [
    "InvalidBase64CharactersDefect",
    "InvalidBase64PaddingDefect",
]

b_len, d_len = ew.decode_b(b"a")
assert b_len == b"a"
assert [type(d).__name__ for d in d_len] == ["InvalidBase64LengthDefect"]

assert ew.decode("=?utf-8?b?aGVsbG8=?=") == ("hello", "utf-8", "", [])
assert ew.decode("=?utf-8*en?q?hello_world?=") == ("hello world", "utf-8", "en", [])
assert ew.decode("=?ISO-8859-1?Q?caf=E9?=") == ("café", "ISO-8859-1", "", [])

# Undecodable bytes defect
s_ud, cs_ud, lang_ud, def_ud = ew.decode("=?utf-8?q?=FF=FE?=")
assert cs_ud == "utf-8" and lang_ud == ""
assert [type(d).__name__ for d in def_ud] == ["UndecodableBytesDefect"]

# Unknown charset defect vs unknown-8bit (no CharsetError defect)
s_uk, cs_uk, lang_uk, def_uk = ew.decode("=?bogus-charset?q?abc?=")
assert s_uk == "abc" and cs_uk == "bogus-charset" and lang_uk == ""
assert [type(d).__name__ for d in def_uk] == ["CharsetError"]

s_u8, cs_u8, lang_u8, def_u8 = ew.decode("=?unknown-8bit?q?abc?=")
assert s_u8 == "abc" and cs_u8 == "unknown-8bit" and def_u8 == []

# Encode auto-selection, explicit encoding, and lang
assert ew.encode("hello world") == "=?utf-8?q?hello_world?="
assert ew.encode("hello", encoding="b") == "=?utf-8?b?aGVsbG8=?="
assert ew.encode("héllo", lang="fr") == "=?utf-8*fr?q?h=C3=A9llo?="
assert ew.encode("日本語テスト") == "=?utf-8?b?5pel5pys6Kqe44OG44K544OI?="
assert ew.decode(ew.encode("日本語テスト", lang="ja")) == (
    "日本語テスト",
    "utf-8",
    "ja",
    [],
)

# Tables & _QByteMap
assert isinstance(ew._q_byte_map, ew._QByteMap)
assert ew._q_byte_map[ord(" ")] == "_"
assert ew._q_byte_map[ord("A")] == "A"
assert ew._q_byte_map[0xFF] == "=FF"
assert set(ew._cte_decoders.keys()) == {"q", "b"}
assert set(ew._cte_encoders.keys()) == {"q", "b"}
assert set(ew._cte_encode_length.keys()) == {"q", "b"}
print("encoded_words", True)


# --- 3. email._header_value_parser constants & helpers ----------------------

assert hvp.WSP == {" ", "\t"}
assert hvp.CFWS_LEADER == {" ", "\t", "("}
assert "." in hvp.SPECIALS and "." not in hvp.DOT_ATOM_ENDS
assert hvp.quote_string('a"b\\c') == r'"a\"b\\c"'
assert hvp.DOT == "." and hvp.DOT.token_type == "dot"
assert hvp.ListSeparator == "," and hvp.ListSeparator.as_ew_allowed is False
assert hvp.RouteComponentMarker == "@"
assert issubclass(hvp._InvalidEwError, errors.HeaderParseError)
print("constants", True)


# --- 4. email._header_value_parser unstructured & encoded-words -------------

u1 = hvp.get_unstructured("Hello   world")
assert isinstance(u1, hvp.UnstructuredTokenList)
assert isinstance(u1, hvp.TokenList)
assert isinstance(u1, list)
assert str(u1) == "Hello   world"
assert u1.value == "Hello world"
assert u1.all_defects == []

u2 = hvp.get_unstructured("=?utf-8?q?Hello?= =?utf-8?q?_World?=")
assert str(u2) == "Hello World"
assert u2.value == "Hello World"
assert u2.all_defects == []
assert u2[0].token_type == "encoded-word"
assert u2[0].charset == "utf-8"
assert u2[1].token_type == "fws"
assert isinstance(u2[1], hvp.EWWhiteSpaceTerminal)
assert str(u2[1]) == "" and u2[1].value == ""

u3 = hvp.get_unstructured("foo=?utf-8?q?bar?=baz")
assert str(u3) == "foobarbaz"
assert len(u3.all_defects) == 2

ew_tok, ew_rem = hvp.get_encoded_word("=?utf-8*en?b?aGVsbG8=?= rest")
assert isinstance(ew_tok, hvp.EncodedWord)
assert str(ew_tok) == "hello" and ew_tok.charset == "utf-8" and ew_tok.lang == "en"
assert ew_rem == " rest"
assert ew_tok.all_defects == []
print("unstructured", True)


# --- 5. Basic grammar parsers (CFWS, comments, quoted strings, atoms) -------

cfws, rem = hvp.get_cfws(" (hello (nested) world)  rest")
assert isinstance(cfws, hvp.CFWSList)
assert cfws.value == " "
assert cfws.comments == ["hello (nested) world"]
assert rem == "rest"

qs, rem = hvp.get_quoted_string(' "hello \\"world\\"" rest')
assert isinstance(qs, hvp.QuotedString)
assert qs.content == 'hello "world"'
assert qs.stripped_value == 'hello "world"'
assert rem == "rest"

atom, rem = hvp.get_atom("  hello(cmt) world")
assert isinstance(atom, hvp.Atom)
assert atom.value == " hello "
assert atom.comments == ["cmt"]
assert rem == "world"

da, rem = hvp.get_dot_atom(" foo.bar.baz rest")
assert isinstance(da, hvp.DotAtom)
assert da.value == " foo.bar.baz "
assert rem == "rest"

phrase, rem = hvp.get_phrase('Alice "Q." Smith <a@b.com>')
assert isinstance(phrase, hvp.Phrase)
assert rem == "<a@b.com>"
print("basic_grammar", True)


# --- 6. Address / Mailbox / Group / Domain / Route parsers ------------------

aspec, rem = hvp.get_addr_spec("alice@example.com")
assert isinstance(aspec, hvp.AddrSpec)
assert aspec.local_part == "alice"
assert aspec.domain == "example.com"
assert aspec.addr_spec == "alice@example.com"
assert rem == ""
assert aspec.all_defects == []

aspec_q, rem = hvp.get_addr_spec('"alice smith"@example.com')
assert aspec_q.local_part == "alice smith"
assert aspec_q.addr_spec == '"alice smith"@example.com'
assert rem == ""

dl, rem = hvp.get_domain_literal("[127.0.0.1]")
assert isinstance(dl, hvp.DomainLiteral)
assert dl.domain == "[127.0.0.1]"
assert dl.ip == "127.0.0.1"
assert rem == ""

aspec_dl, rem = hvp.get_addr_spec("user@[192.0.2.1]")
assert aspec_dl.local_part == "user"
assert aspec_dl.domain == "[192.0.2.1]"
assert rem == ""

aa_route, rem = hvp.get_angle_addr("<@relay1.net,@relay2.net:alice@example.com>")
assert isinstance(aa_route, hvp.AngleAddr)
assert aa_route.route == ["relay1.net", "relay2.net"]
assert aa_route.local_part == "alice"
assert aa_route.domain == "example.com"
assert aa_route.addr_spec == "alice@example.com"
assert [type(d).__name__ for d in aa_route.all_defects] == ["ObsoleteHeaderDefect"]
assert rem == ""

aa_null, rem = hvp.get_angle_addr("<>")
assert aa_null.addr_spec == "<>"
assert [type(d).__name__ for d in aa_null.all_defects] == ["InvalidHeaderDefect"]

al, rem = hvp.get_address_list(
    'Alice Smith <alice@example.com>, Team: "Bob, Jr." <bob@example.org>, carol@example.org;'
)
assert isinstance(al, hvp.AddressList)
assert rem == ""
assert len(al.addresses) == 2
assert al.addresses[0].display_name is None
assert al.addresses[1].display_name == "Team"
assert [mb.addr_spec for mb in al.mailboxes] == [
    "alice@example.com",
    "bob@example.org",
    "carol@example.org",
]
assert al.mailboxes[0].display_name == "Alice Smith"
assert al.mailboxes[1].display_name == "Bob, Jr."
assert al.all_defects == []

# Invalid address recovery in address list
al_bad, rem = hvp.get_address_list("not an address, good@example.com")
assert rem == ""
assert [mb.addr_spec for mb in al_bad.mailboxes] == ["good@example.com"]
assert len(al_bad.all_mailboxes) == 2
assert len(al_bad.all_defects) > 0
print("addresses", True)


# --- 7. MIME Version, Content-Type, Content-Disposition, CTE, Message-ID ----

mv = hvp.parse_mime_version("1.0 (comment)")
assert isinstance(mv, hvp.MIMEVersion)
assert mv.major == 1 and mv.minor == 0 and mv.all_defects == []

mv_bad = hvp.parse_mime_version("1.")
assert mv_bad.major == 1 and mv_bad.minor is None
assert len(mv_bad.all_defects) == 1

ct = hvp.parse_content_type_header(
    "text/html; charset=utf-8; filename*0*=utf-8'en'hello%20; filename*1*=world%21.txt"
)
assert isinstance(ct, hvp.ContentType)
assert ct.maintype == "text" and ct.subtype == "html"
assert dict(ct.params) == {"charset": "utf-8", "filename": "hello world!.txt"}
assert ct.all_defects == []

ct_empty = hvp.parse_content_type_header("")
assert ct_empty.maintype == "text" and ct_empty.subtype == "plain"
assert [type(d).__name__ for d in ct_empty.all_defects] == ["HeaderMissingRequiredValue"]

cd = hvp.parse_content_disposition_header('attachment; filename="report.pdf"')
assert isinstance(cd, hvp.ContentDisposition)
assert cd.content_disposition == "attachment"
assert dict(cd.params) == {"filename": "report.pdf"}
assert cd.all_defects == []

cte = hvp.parse_content_transfer_encoding_header("Quoted-Printable")
assert isinstance(cte, hvp.ContentTransferEncoding)
assert cte.cte == "quoted-printable"
assert cte.all_defects == []

mid = hvp.parse_message_id("<abc.123@example.com>")
assert isinstance(mid, hvp.MessageID)
assert str(mid) == "<abc.123@example.com>"
assert mid.all_defects == []

mid_lit = hvp.parse_message_id("<abc@[127.0.0.1]>")
assert isinstance(mid_lit, hvp.MessageID)
assert mid_lit.all_defects == []

mid_bad = hvp.parse_message_id("not-a-msgid")
assert isinstance(mid_bad, hvp.InvalidMessageID)
assert len(mid_bad.all_defects) == 1
print("mime_and_msgid", True)


# --- 8. Token tree ppstr & fold ---------------------------------------------

pp = aspec.ppstr()
assert "AddrSpec/addr-spec(" in pp
assert "LocalPart/local-part(" in pp
assert "Domain/domain(" in pp

hdr = hvp.Header(
    [
        hvp.HeaderLabel(
            [
                hvp.ValueTerminal("Subject", "header-name"),
                hvp.ValueTerminal(":", "header-sep"),
            ]
        ),
        hvp.CFWSList([hvp.WhiteSpaceTerminal(" ", "fws")]),
        hvp.get_unstructured("Hello café"),
    ]
)
folded_ascii = hdr.fold(policy=policy.default)
folded_utf8 = hdr.fold(policy=policy.SMTPUTF8)
print("folded_ascii", repr(folded_ascii))
print("folded_utf8", repr(folded_utf8))


# --- 9. email.headerregistry.*Header.value_parser ---------------------------

assert isinstance(headerregistry.UnstructuredHeader.__dict__["value_parser"], staticmethod)
assert isinstance(headerregistry.DateHeader.__dict__["value_parser"], staticmethod)
assert isinstance(headerregistry.AddressHeader.__dict__["value_parser"], staticmethod)
assert isinstance(headerregistry.MIMEVersionHeader.__dict__["value_parser"], staticmethod)
assert isinstance(headerregistry.ContentTypeHeader.__dict__["value_parser"], staticmethod)
assert isinstance(headerregistry.ContentDispositionHeader.__dict__["value_parser"], staticmethod)
assert isinstance(
    headerregistry.ContentTransferEncodingHeader.__dict__["value_parser"], staticmethod
)
assert isinstance(headerregistry.MessageIDHeader.__dict__["value_parser"], staticmethod)

assert headerregistry.UnstructuredHeader.value_parser is hvp.get_unstructured
assert headerregistry.UniqueUnstructuredHeader.value_parser is hvp.get_unstructured
assert headerregistry.DateHeader.value_parser is hvp.get_unstructured
assert headerregistry.UniqueDateHeader.value_parser is hvp.get_unstructured
assert headerregistry.MIMEVersionHeader.value_parser is hvp.parse_mime_version
assert headerregistry.ContentTypeHeader.value_parser is hvp.parse_content_type_header
assert headerregistry.ContentDispositionHeader.value_parser is hvp.parse_content_disposition_header
assert (
    headerregistry.ContentTransferEncodingHeader.value_parser
    is hvp.parse_content_transfer_encoding_header
)
assert headerregistry.MessageIDHeader.value_parser is hvp.parse_message_id

assert callable(headerregistry.AddressHeader.value_parser)
assert headerregistry.UniqueAddressHeader.value_parser is headerregistry.AddressHeader.value_parser
assert headerregistry.SingleAddressHeader.value_parser is headerregistry.AddressHeader.value_parser
assert (
    headerregistry.UniqueSingleAddressHeader.value_parser
    is headerregistry.AddressHeader.value_parser
)

vp_al = headerregistry.AddressHeader.value_parser("Alice <alice@example.com>")
assert isinstance(vp_al, hvp.AddressList)
assert len(vp_al.mailboxes) == 1
assert vp_al.mailboxes[0].addr_spec == "alice@example.com"

# End-to-end HeaderRegistry parsing with RFC 2231 params & RFC 2047 subjects
reg = headerregistry.HeaderRegistry()
h_sub = reg("Subject", "=?utf-8?q?Caf=C3=A9_Menu?=")
assert str(h_sub) == "Café Menu"
assert isinstance(h_sub._parse_tree, hvp.UnstructuredTokenList)

h_ct = reg("Content-Type", "text/plain; charset=utf-8; name*=utf-8''caf%C3%A9.txt")
assert h_ct.maintype == "text" and h_ct.subtype == "plain"
assert dict(h_ct.params) == {"charset": "utf-8", "name": "café.txt"}
assert isinstance(h_ct._parse_tree, hvp.ContentType)

h_to = reg("To", "Alice <alice@example.com>, Team: bob@example.org;")
assert len(h_to.groups) == 2 and len(h_to.addresses) == 2
assert isinstance(h_to._parse_tree, hvp.AddressList)
print("headerregistry_vp", True)
print("ALL_3981_PASSED")
