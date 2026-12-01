//! `AddrlistClass` and `AddressList` of `Lib/email/_parseaddr.py`.
//!
//! The parser state lives on the instance (`self.field`, `self.pos`,
//! `self.commentlist` and the character classes `self.specials`,
//! `self.LWS`, `self.FWS`, `self.atomends`, `self.phraseends`), exactly as in
//! the source.  A native method loads that state into a [`Parser`], runs the
//! algorithm and stores `pos` / `commentlist` back, also when it raises.
//!
//! The methods call each other through `self` in the source
//! (`self.getcomment()`, `self.getatom(...)`, ...).  [`Parser::call`] keeps
//! that: when the instance or a subclass overrides one of them, the override
//! is called with the state written back first and reloaded afterwards;
//! otherwise the native implementation runs directly.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, Value};

use super::support::{
    Sig, append, bind, call, concat, getitem, item, iterate, join, join_value, list, method,
    next_item, s, sig, test, text_of, truthy, tuple, type_error,
};

// ---------------------------------------------------------------------------
// Method identities
// ---------------------------------------------------------------------------

/// The parser methods the source calls through `self`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum M {
    Gotonext,
    Getaddrlist,
    Getaddress,
    Getrouteaddr,
    Getaddrspec,
    Getdomain,
    Getdelimited,
    Getquote,
    Getcomment,
    Getdomainliteral,
    Getatom,
    Getphraselist,
}

impl M {
    pub(super) const ALL: [M; 12] = [
        M::Gotonext,
        M::Getaddrlist,
        M::Getaddress,
        M::Getrouteaddr,
        M::Getaddrspec,
        M::Getdomain,
        M::Getdelimited,
        M::Getquote,
        M::Getcomment,
        M::Getdomainliteral,
        M::Getatom,
        M::Getphraselist,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            M::Gotonext => "gotonext",
            M::Getaddrlist => "getaddrlist",
            M::Getaddress => "getaddress",
            M::Getrouteaddr => "getrouteaddr",
            M::Getaddrspec => "getaddrspec",
            M::Getdomain => "getdomain",
            M::Getdelimited => "getdelimited",
            M::Getquote => "getquote",
            M::Getcomment => "getcomment",
            M::Getdomainliteral => "getdomainliteral",
            M::Getatom => "getatom",
            M::Getphraselist => "getphraselist",
        }
    }

    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

// Per-interpreter state (`gil_local!`):
// (a) Why: deciding whether `self.getcomment` (etc.) still resolves to the
//     native method needs the function objects stored in the class
//     dictionary of `AddrlistClass`, and `AddressList(None)` needs the class.
// (b) Every import generation is kept (a re-import after
//     `del sys.modules[...]` creates new classes and old instances keep
//     working); the newest `AddressList` is the one `__add__` / `__sub__`
//     build.  Only module-owned function and class objects are stored.
pyrust_core::gil_local! {
    static NATIVE: RefCell<Vec<(Value, M)>> = const { RefCell::new(Vec::new()) };
    static ADDRESS_LIST: RefCell<Option<Rc<RefCell<PyClass>>>> = const { RefCell::new(None) };
}

/// Record the native methods of `AddrlistClass` and the `AddressList` class.
pub(super) fn install(addrlist: &Rc<RefCell<PyClass>>, address_list: &Rc<RefCell<PyClass>>) {
    let methods: Vec<(Value, M)> = {
        let class = addrlist.borrow();
        M::ALL
            .iter()
            .filter_map(|m| class.attrs.get(m.name()).map(|v| (v.clone(), *m)))
            .collect()
    };
    NATIVE.with(|native| native.borrow_mut().extend(methods));
    ADDRESS_LIST.with(|slot| *slot.borrow_mut() = Some(Rc::clone(address_list)));
}

fn is_native(raw: &Value, m: M) -> bool {
    NATIVE.with(|native| {
        native
            .borrow()
            .iter()
            .any(|(value, id)| *id == m && value.is_identical_to(raw))
    })
}

/// The methods `this` overrides (instance attribute or class attribute that
/// is not the native function), as a bit set over [`M`].
fn overrides(this: &Value) -> u16 {
    let Some(instance) = this.as_py_instance_rc() else {
        return 0;
    };
    let instance = instance.borrow();
    let mut bits = 0;
    for m in M::ALL {
        let native = !instance.attrs.contains_key(m.name())
            && crate::interpreter::lookup_class_attr(&instance.class, m.name())
                .is_some_and(|raw| is_native(&raw, m));
        if !native {
            bits |= m.bit();
        }
    }
    bits
}

// ---------------------------------------------------------------------------
// Field items
// ---------------------------------------------------------------------------

/// `self.field` as the sequence the source indexes.
enum Items {
    /// A `str`: one item per code point (`bounds[i]..bounds[i + 1]`).
    Text { text: String, bounds: Vec<usize> },
    /// Any other sequence: `field[i]` for each index, `str` items as text.
    Seq(Vec<SeqItem>),
}

enum SeqItem {
    Str(String),
    Obj(Value),
}

/// One item of the field, by position.
#[derive(Clone, Copy)]
struct It(usize);

impl Items {
    fn load(interp: &mut Interpreter, field: &Value) -> Result<Items> {
        if let Some(text) = text_of(field) {
            let text = text.into_owned();
            let mut bounds: Vec<usize> = super::support::code_points(&text)
                .map(|(start, _, _)| start)
                .collect();
            bounds.push(text.len());
            return Ok(Items::Text { text, bounds });
        }
        let values = match field.as_list() {
            Some(items) => items.clone(),
            None => match field.as_tuple() {
                Some(items) => items.to_vec(),
                None => {
                    let n = super::support::length(interp, field)?;
                    let mut values = Vec::new();
                    for i in 0..n {
                        values.push(item(interp, field, i)?);
                    }
                    values
                }
            },
        };
        Ok(Items::Seq(
            values
                .into_iter()
                .map(|value| match text_of(&value) {
                    Some(text) => SeqItem::Str(text.into_owned()),
                    None => SeqItem::Obj(value),
                })
                .collect(),
        ))
    }

    fn len(&self) -> usize {
        match self {
            Items::Text { bounds, .. } => bounds.len() - 1,
            Items::Seq(items) => items.len(),
        }
    }

    fn text(&self, it: It) -> Option<&str> {
        match self {
            Items::Text { text, bounds } => Some(&text[bounds[it.0]..bounds[it.0 + 1]]),
            Items::Seq(items) => match &items[it.0] {
                SeqItem::Str(text) => Some(text),
                SeqItem::Obj(_) => None,
            },
        }
    }

    fn value(&self, it: It) -> Value {
        match self {
            Items::Seq(items) => match &items[it.0] {
                SeqItem::Obj(value) => value.clone(),
                SeqItem::Str(text) => s(text),
            },
            Items::Text { .. } => s(self.text(it).unwrap_or_default()),
        }
    }
}

/// A character class such as `self.LWS` (normally a `str`).
#[derive(Clone)]
enum Chars {
    Text(String),
    Obj(Value),
}

impl Chars {
    fn of(value: &Value) -> Chars {
        match text_of(value) {
            Some(text) => Chars::Text(text.into_owned()),
            None => Chars::Obj(value.clone()),
        }
    }

    fn value(&self) -> Value {
        match self {
            Chars::Text(text) => s(text),
            Chars::Obj(value) => value.clone(),
        }
    }
}

/// The character-class attributes the methods read.
#[derive(Clone, Copy)]
enum Class {
    Specials,
    Lws,
    Fws,
    Atomends,
    Phraseends,
}

impl Class {
    fn attr(self) -> &'static str {
        match self {
            Class::Specials => "specials",
            Class::Lws => "LWS",
            Class::Fws => "FWS",
            Class::Atomends => "atomends",
            Class::Phraseends => "phraseends",
        }
    }
}

/// `''.join(list)` built up item by item.
struct Joiner {
    parts: Vec<Value>,
}

impl Joiner {
    /// `[]`.
    fn new() -> Joiner {
        Joiner { parts: Vec::new() }
    }

    /// `['']`.
    fn with_empty() -> Joiner {
        Joiner { parts: vec![s("")] }
    }

    fn push(&mut self, value: Value) {
        self.parts.push(value);
    }

    fn join(&self, interp: &mut Interpreter) -> Result<Value> {
        join(interp, "", &self.parts)
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// The state of one `AddrlistClass` instance while a native method runs.
pub(super) struct Parser {
    this: Value,
    field: Value,
    items: Items,
    pos: i64,
    pos_dirty: bool,
    /// `self.commentlist`, loaded on first use.
    commentlist: Option<Value>,
    commentlist_dirty: bool,
    classes: [Option<Chars>; 5],
    overrides: u16,
}

impl Parser {
    /// Load the state of `this`.
    pub(super) fn load(interp: &mut Interpreter, this: &Value) -> Result<Parser> {
        let field = interp.get_attr(this, "field")?;
        let items = Items::load(interp, &field)?;
        let pos = load_pos(interp, this, &field)?;
        Ok(Parser {
            this: this.clone(),
            field,
            items,
            pos,
            pos_dirty: false,
            commentlist: None,
            commentlist_dirty: false,
            classes: [None, None, None, None, None],
            overrides: overrides(this),
        })
    }

    /// Write `pos` and `commentlist` back to the instance.
    pub(super) fn store(&mut self, interp: &mut Interpreter) -> Result<()> {
        if self.pos_dirty {
            interp.assign_attr(self.this.clone(), "pos", Value::int(self.pos))?;
            self.pos_dirty = false;
        }
        if self.commentlist_dirty {
            if let Some(cl) = &self.commentlist {
                interp.assign_attr(self.this.clone(), "commentlist", cl.clone())?;
            }
            self.commentlist_dirty = false;
        }
        Ok(())
    }

    /// Reload the state after Python code (an override) ran.
    fn reload(&mut self, interp: &mut Interpreter) -> Result<()> {
        let field = interp.get_attr(&self.this, "field")?;
        if !field.is_identical_to(&self.field) {
            self.items = Items::load(interp, &field)?;
            self.field = field;
        }
        self.pos = load_pos(interp, &self.this, &self.field)?;
        self.commentlist = None;
        self.classes = [None, None, None, None, None];
        self.overrides = overrides(&self.this);
        Ok(())
    }

    /// Run method `m` natively.
    pub(super) fn run(&mut self, interp: &mut Interpreter, m: M, args: &[Value]) -> Result<Value> {
        match m {
            M::Gotonext => self.gotonext(interp),
            M::Getaddrlist => self.getaddrlist(interp),
            M::Getaddress => self.getaddress(interp),
            M::Getrouteaddr => self.getrouteaddr(interp),
            M::Getaddrspec => self.getaddrspec(interp),
            M::Getdomain => self.getdomain(interp),
            M::Getdelimited => self.getdelimited(interp, &args[0], &args[1], &args[2]),
            M::Getquote => self.getquote(interp),
            M::Getcomment => self.getcomment(interp),
            M::Getdomainliteral => self.getdomainliteral(interp),
            M::Getatom => {
                let atomends = args.first().cloned().unwrap_or_else(Value::none);
                self.getatom(interp, &atomends)
            }
            M::Getphraselist => self.getphraselist(interp),
        }
    }

    /// `self.<m>(*args)`: the native method, or the override.
    fn call(&mut self, interp: &mut Interpreter, m: M, args: &[Value]) -> Result<Value> {
        if self.overrides & m.bit() == 0 {
            return self.run(interp, m, args);
        }
        self.store(interp)?;
        let result = method(interp, &self.this.clone(), m.name(), args);
        self.reload(interp)?;
        result
    }

    // -- state accessors ----------------------------------------------------

    fn len(&self) -> i64 {
        self.items.len() as i64
    }

    /// `self.pos < len(self.field)`.
    fn more(&self) -> bool {
        self.pos < self.len()
    }

    fn advance(&mut self) {
        self.pos += 1;
        self.pos_dirty = true;
    }

    fn set_pos(&mut self, pos: i64) {
        self.pos = pos;
        self.pos_dirty = true;
    }

    /// `self.field[self.pos]`.
    fn at(&self, interp: &mut Interpreter) -> Result<It> {
        let len = self.len();
        let index = if self.pos < 0 {
            self.pos + len
        } else {
            self.pos
        };
        if (0..len).contains(&index) {
            return Ok(It(index as usize));
        }
        // Out of range: the field's own `__getitem__` raises the error.
        item(interp, &self.field, self.pos)?;
        Err(PyError::named("IndexError", "string index out of range"))
    }

    /// `self.field[self.pos] in chars`.
    fn is_in(&self, interp: &mut Interpreter, it: It, chars: &Chars) -> Result<bool> {
        if let (Some(text), Chars::Text(set)) = (self.items.text(it), chars) {
            return Ok(set.contains(text));
        }
        test(interp, &self.items.value(it), BinaryOp::In, &chars.value())
    }

    /// `self.field[self.pos] in literal`.
    fn is_in_lit(&self, interp: &mut Interpreter, it: It, literal: &str) -> Result<bool> {
        if let Some(text) = self.items.text(it) {
            return Ok(literal.contains(text));
        }
        test(interp, &self.items.value(it), BinaryOp::In, &s(literal))
    }

    /// `self.field[self.pos] == literal`.
    fn is(&self, interp: &mut Interpreter, it: It, literal: &str) -> Result<bool> {
        if let Some(text) = self.items.text(it) {
            return Ok(text == literal);
        }
        test(interp, &self.items.value(it), BinaryOp::Eq, &s(literal))
    }

    /// `self.field[self.pos] != value`.
    fn is_not(&self, interp: &mut Interpreter, it: It, value: &Value) -> Result<bool> {
        if let (Some(text), Some(other)) = (self.items.text(it), value.as_str()) {
            return Ok(text != other);
        }
        test(interp, &self.items.value(it), BinaryOp::Ne, value)
    }

    /// `self.field[self.pos] == literal`, reading the current item.
    fn here_is(&self, interp: &mut Interpreter, literal: &str) -> Result<bool> {
        let it = self.at(interp)?;
        self.is(interp, it, literal)
    }

    /// `self.field[self.pos] in literal`, reading the current item.
    fn here_in_lit(&self, interp: &mut Interpreter, literal: &str) -> Result<bool> {
        let it = self.at(interp)?;
        self.is_in_lit(interp, it, literal)
    }

    /// `self.field[self.pos] in self.<class>`.
    fn class_has(&mut self, interp: &mut Interpreter, it: It, class: Class) -> Result<bool> {
        let chars = self.class(interp, class)?;
        self.is_in(interp, it, &chars)
    }

    /// `self.<class>`.
    fn class(&mut self, interp: &mut Interpreter, class: Class) -> Result<Chars> {
        if let Some(chars) = &self.classes[class as usize] {
            return Ok(chars.clone());
        }
        let value = interp.get_attr(&self.this, class.attr())?;
        let chars = Chars::of(&value);
        self.classes[class as usize] = Some(chars.clone());
        Ok(chars)
    }

    /// `self.commentlist`.
    fn commentlist(&mut self, interp: &mut Interpreter) -> Result<Value> {
        if let Some(cl) = &self.commentlist {
            return Ok(cl.clone());
        }
        let cl = interp.get_attr(&self.this, "commentlist")?;
        self.commentlist = Some(cl.clone());
        Ok(cl)
    }

    /// `self.commentlist = value`.
    fn set_commentlist(&mut self, value: Value) {
        self.commentlist = Some(value);
        self.commentlist_dirty = true;
    }

    /// `self.commentlist.append(self.getcomment())`.
    fn append_comment(&mut self, interp: &mut Interpreter) -> Result<()> {
        // The source reads `self.commentlist` before calling `getcomment`.
        let cl = self.commentlist(interp)?;
        let comment = self.call(interp, M::Getcomment, &[])?;
        append(interp, &cl, comment)
    }

    // -- the methods ----------------------------------------------------------

    /// `gotonext()`: skip white space and extract comments.
    fn gotonext(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let mut wslist = Joiner::new();
        while self.more() {
            let lws = self.class(interp, Class::Lws)?;
            let lws_nl = match &lws {
                Chars::Text(text) => Chars::Text(format!("{text}\n\r")),
                Chars::Obj(value) => Chars::of(&concat(interp, value, &s("\n\r"))?),
            };
            let it = self.at(interp)?;
            if self.is_in(interp, it, &lws_nl)? {
                if !self.is_in_lit(interp, it, "\n\r")? {
                    wslist.push(self.items.value(it));
                }
                self.advance();
            } else if self.is(interp, it, "(")? {
                self.append_comment(interp)?;
            } else {
                break;
            }
        }
        wslist.join(interp)
    }

    /// `getaddrlist()`: parse all addresses.
    fn getaddrlist(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let result = list(Vec::new());
        while self.more() {
            let ad = self.call(interp, M::Getaddress, &[])?;
            if truthy(interp, &ad)? {
                // result += ad
                let items = interp.collect_iterable(&ad)?;
                result.list_extend(items)?;
            } else {
                result.list_push(tuple(vec![s(""), s("")]))?;
            }
        }
        Ok(result)
    }

    /// `getaddress()`: parse the next address.
    fn getaddress(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.set_commentlist(list(Vec::new()));
        self.call(interp, M::Gotonext, &[])?;

        let oldpos = self.pos;
        let oldcl = self.commentlist(interp)?;
        let plist = self.call(interp, M::Getphraselist, &[])?;

        self.call(interp, M::Gotonext, &[])?;
        let mut returnlist = list(Vec::new());

        if !self.more() {
            // Bad email address technically, no domain.
            if truthy(interp, &plist)? {
                let cl = self.commentlist(interp)?;
                let name = join_value(interp, " ", &cl)?;
                let first = item(interp, &plist, 0)?;
                returnlist = list(vec![tuple(vec![name, first])]);
            }
        } else if self.here_in_lit(interp, ".@")? {
            // email address is just an addrspec
            // this isn't very efficient since we start over
            self.set_pos(oldpos);
            self.set_commentlist(oldcl);
            let addrspec = self.call(interp, M::Getaddrspec, &[])?;
            let cl = self.commentlist(interp)?;
            let name = join_value(interp, " ", &cl)?;
            returnlist = list(vec![tuple(vec![name, addrspec])]);
        } else if self.here_is(interp, ":")? {
            // address is a group
            returnlist = list(Vec::new());

            let fieldlen = self.len();
            self.advance();
            while self.more() {
                self.call(interp, M::Gotonext, &[])?;
                if self.pos < fieldlen && self.here_is(interp, ";")? {
                    self.advance();
                    break;
                }
                let next = self.call(interp, M::Getaddress, &[])?;
                returnlist = super::support::binop(interp, &returnlist, BinaryOp::Add, &next)?;
            }
        } else if self.here_is(interp, "<")? {
            // Address is a phrase then a route addr
            let routeaddr = self.call(interp, M::Getrouteaddr, &[])?;

            let cl = self.commentlist(interp)?;
            let name = if truthy(interp, &cl)? {
                let phrase = join_value(interp, " ", &plist)?;
                let comments = join_value(interp, " ", &cl)?;
                let name = concat(interp, &phrase, &s(" ("))?;
                let name = concat(interp, &name, &comments)?;
                concat(interp, &name, &s(")"))?
            } else {
                join_value(interp, " ", &plist)?
            };
            returnlist = list(vec![tuple(vec![name, routeaddr])]);
        } else if truthy(interp, &plist)? {
            let cl = self.commentlist(interp)?;
            let name = join_value(interp, " ", &cl)?;
            let first = item(interp, &plist, 0)?;
            returnlist = list(vec![tuple(vec![name, first])]);
        } else {
            let specials = self.class(interp, Class::Specials)?;
            let it = self.at(interp)?;
            if self.is_in(interp, it, &specials)? {
                self.advance();
            }
        }

        self.call(interp, M::Gotonext, &[])?;
        if self.more() && self.here_is(interp, ",")? {
            self.advance();
        }
        Ok(returnlist)
    }

    /// `getrouteaddr()`: parse a route address (Return-path value).
    fn getrouteaddr(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let it = self.at(interp)?;
        if !self.is(interp, it, "<")? {
            return Ok(Value::none());
        }

        let mut expectroute = false;
        self.advance();
        self.call(interp, M::Gotonext, &[])?;
        let mut adlist = s("");
        while self.more() {
            if expectroute {
                self.call(interp, M::Getdomain, &[])?;
                expectroute = false;
            } else {
                let it = self.at(interp)?;
                if self.is(interp, it, ">")? {
                    self.advance();
                    break;
                } else if self.is(interp, it, "@")? {
                    self.advance();
                    expectroute = true;
                } else if self.is(interp, it, ":")? {
                    self.advance();
                } else {
                    adlist = self.call(interp, M::Getaddrspec, &[])?;
                    self.advance();
                    break;
                }
            }
            self.call(interp, M::Gotonext, &[])?;
        }

        Ok(adlist)
    }

    /// `aslist and not aslist[-1].strip()`.
    fn last_is_blank(interp: &mut Interpreter, aslist: &[Value]) -> Result<bool> {
        let Some(last) = aslist.last() else {
            return Ok(false);
        };
        if let Some(text) = last.as_str() {
            return Ok(super::support::is_blank(text));
        }
        let stripped = method(interp, last, "strip", &[])?;
        Ok(!truthy(interp, &stripped)?)
    }

    /// `getaddrspec()`: parse an RFC 2822 addr-spec.
    fn getaddrspec(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let mut aslist: Vec<Value> = Vec::new();

        self.call(interp, M::Gotonext, &[])?;
        while self.more() {
            let mut preserve_ws = true;
            let it = self.at(interp)?;
            if self.is(interp, it, ".")? {
                if Self::last_is_blank(interp, &aslist)? {
                    aslist.pop();
                }
                aslist.push(s("."));
                self.advance();
                preserve_ws = false;
            } else if self.is(interp, it, "\"")? {
                let quoted = self.call(interp, M::Getquote, &[])?;
                let quoted = super::quote_value(interp, &quoted)?;
                aslist.push(wrap(interp, "\"%s\"", quoted)?);
            } else if self.class_has(interp, it, Class::Atomends)? {
                if Self::last_is_blank(interp, &aslist)? {
                    aslist.pop();
                }
                break;
            } else {
                let atom = self.call(interp, M::Getatom, &[])?;
                aslist.push(atom);
            }
            let ws = self.call(interp, M::Gotonext, &[])?;
            if preserve_ws && truthy(interp, &ws)? {
                aslist.push(ws);
            }
        }

        if !self.more() || !self.here_is(interp, "@")? {
            return join(interp, "", &aslist);
        }

        aslist.push(s("@"));
        self.advance();
        self.call(interp, M::Gotonext, &[])?;
        let domain = self.call(interp, M::Getdomain, &[])?;
        if !truthy(interp, &domain)? {
            // Invalid domain, return an empty address instead of returning a
            // local part to denote failed parsing.
            return Ok(s(""));
        }
        let local = join(interp, "", &aslist)?;
        concat(interp, &local, &domain)
    }

    /// `getdomain()`: get the complete domain name from an address.
    fn getdomain(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let mut sdlist: Vec<Value> = Vec::new();
        while self.more() {
            let it = self.at(interp)?;
            let lws = self.class(interp, Class::Lws)?;
            if self.is_in(interp, it, &lws)? {
                self.advance();
            } else if self.is(interp, it, "(")? {
                self.append_comment(interp)?;
            } else if self.is(interp, it, "[")? {
                sdlist.push(self.call(interp, M::Getdomainliteral, &[])?);
            } else if self.is(interp, it, ".")? {
                self.advance();
                sdlist.push(s("."));
            } else if self.is(interp, it, "@")? {
                // bpo-34155: Don't parse domains with two `@` like
                // `a@malicious.org@important.com`.
                return Ok(s(""));
            } else if self.class_has(interp, it, Class::Atomends)? {
                break;
            } else {
                sdlist.push(self.call(interp, M::Getatom, &[])?);
            }
        }
        join(interp, "", &sdlist)
    }

    /// `getdelimited(beginchar, endchars, allowcomments=True)`.
    fn getdelimited(
        &mut self,
        interp: &mut Interpreter,
        beginchar: &Value,
        endchars: &Value,
        allowcomments: &Value,
    ) -> Result<Value> {
        let it = self.at(interp)?;
        if self.is_not(interp, it, beginchar)? {
            return Ok(s(""));
        }

        let endchars = Chars::of(endchars);
        let mut slist = Joiner::with_empty();
        let mut quote = false;
        self.advance();
        while self.more() {
            let it = self.at(interp)?;
            if quote {
                slist.push(self.items.value(it));
                quote = false;
            } else if self.is_in(interp, it, &endchars)? {
                self.advance();
                break;
            } else if truthy(interp, allowcomments)? && self.is(interp, it, "(")? {
                slist.push(self.call(interp, M::Getcomment, &[])?);
                // have already advanced pos from getcomment
                continue;
            } else if self.is(interp, it, "\\")? {
                quote = true;
            } else {
                slist.push(self.items.value(it));
            }
            self.advance();
        }

        slist.join(interp)
    }

    fn delimited(
        &mut self,
        interp: &mut Interpreter,
        begin: &str,
        end: &str,
        allowcomments: bool,
    ) -> Result<Value> {
        self.call(
            interp,
            M::Getdelimited,
            &[s(begin), s(end), Value::bool_(allowcomments)],
        )
    }

    /// `getquote()`.
    fn getquote(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.delimited(interp, "\"", "\"\r", false)
    }

    /// `getcomment()`.
    fn getcomment(&mut self, interp: &mut Interpreter) -> Result<Value> {
        self.delimited(interp, "(", ")\r", true)
    }

    /// `getdomainliteral()`.
    fn getdomainliteral(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let inner = self.delimited(interp, "[", "]\r", false)?;
        wrap(interp, "[%s]", inner)
    }

    /// `getatom(atomends=None)`.
    fn getatom(&mut self, interp: &mut Interpreter, atomends: &Value) -> Result<Value> {
        let mut atomlist = Joiner::with_empty();
        let atomends = if atomends.is_none() {
            self.class(interp, Class::Atomends)?
        } else {
            Chars::of(atomends)
        };

        while self.more() {
            let it = self.at(interp)?;
            if self.is_in(interp, it, &atomends)? {
                break;
            }
            atomlist.push(self.items.value(it));
            self.advance();
        }

        atomlist.join(interp)
    }

    /// `getphraselist()`: parse a sequence of RFC 2822 phrases.
    fn getphraselist(&mut self, interp: &mut Interpreter) -> Result<Value> {
        let plist = list(Vec::new());

        while self.more() {
            let it = self.at(interp)?;
            let fws = self.class(interp, Class::Fws)?;
            if self.is_in(interp, it, &fws)? {
                self.advance();
            } else if self.is(interp, it, "\"")? {
                plist.list_push(self.call(interp, M::Getquote, &[])?)?;
            } else if self.is(interp, it, "(")? {
                self.append_comment(interp)?;
            } else if self.class_has(interp, it, Class::Phraseends)? {
                break;
            } else {
                let phraseends = self.class(interp, Class::Phraseends)?.value();
                plist.list_push(self.call(interp, M::Getatom, &[phraseends])?)?;
            }
        }

        Ok(plist)
    }
}

/// `fmt % value` for a one-`%s` format, natively for a `str` value.
fn wrap(interp: &mut Interpreter, fmt: &str, value: Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(s(&fmt.replacen("%s", text, 1)));
    }
    super::support::binop(interp, &s(fmt), BinaryOp::Mod, &value)
}

/// `self.pos` as an index.
fn load_pos(interp: &mut Interpreter, this: &Value, field: &Value) -> Result<i64> {
    let pos = interp.get_attr(this, "pos")?;
    if let Some(n) = pos.as_int() {
        return Ok(n);
    }
    // A non-int position: the source's `self.field[self.pos]` raises.
    getitem(interp, field, &pos)?;
    Err(type_error(format!(
        "pos must be an int, not {}",
        super::support::type_name(&pos)
    )))
}

// ---------------------------------------------------------------------------
// Python-level methods
// ---------------------------------------------------------------------------

const INIT: Sig = sig("AddrlistClass.__init__", &["self", "field"], 0);
const GOTONEXT: Sig = sig("AddrlistClass.gotonext", &["self"], 0);
const GETADDRLIST: Sig = sig("AddrlistClass.getaddrlist", &["self"], 0);
const GETADDRESS: Sig = sig("AddrlistClass.getaddress", &["self"], 0);
const GETROUTEADDR: Sig = sig("AddrlistClass.getrouteaddr", &["self"], 0);
const GETADDRSPEC: Sig = sig("AddrlistClass.getaddrspec", &["self"], 0);
const GETDOMAIN: Sig = sig("AddrlistClass.getdomain", &["self"], 0);
const GETDELIMITED: Sig = sig(
    "AddrlistClass.getdelimited",
    &["self", "beginchar", "endchars", "allowcomments"],
    1,
);
const GETQUOTE: Sig = sig("AddrlistClass.getquote", &["self"], 0);
const GETCOMMENT: Sig = sig("AddrlistClass.getcomment", &["self"], 0);
const GETDOMAINLITERAL: Sig = sig("AddrlistClass.getdomainliteral", &["self"], 0);
const GETATOM: Sig = sig("AddrlistClass.getatom", &["self", "atomends"], 1);
const GETPHRASELIST: Sig = sig("AddrlistClass.getphraselist", &["self"], 0);

/// `AddrlistClass.__init__(self, field)` on an already bound `this`.
pub(super) fn init_state(interp: &mut Interpreter, this: &Value, field: Value) -> Result<()> {
    let specials = "()<>@,:;.\"[]";
    let lws = " \t";
    let cr = "\r\n";
    let set = |interp: &mut Interpreter, name: &str, value: Value| {
        interp.assign_attr(this.clone(), name, value)
    };
    set(interp, "specials", s(specials))?;
    set(interp, "pos", Value::int(0))?;
    set(interp, "LWS", s(lws))?;
    set(interp, "CR", s(cr))?;
    set(interp, "FWS", s(&format!("{lws}{cr}")))?;
    let atomends = format!("{specials}{lws}{cr}");
    set(interp, "atomends", s(&atomends))?;
    // Note that RFC 2822 now specifies `.' as obs-phrase, meaning that it
    // is obsolete syntax.  RFC 2822 requires that we recognize obsolete
    // syntax, so allow dots in phrases.
    set(interp, "phraseends", s(&atomends.replace('.', "")))?;
    set(interp, "field", field)?;
    set(interp, "commentlist", list(Vec::new()))?;
    Ok(())
}

/// `AddrlistClass.__init__(self, field)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let field = b.req(1);
    init_state(interp, &this, field)?;
    Ok(Value::none())
}

/// Run method `m` on `this` natively, storing the state back.
pub(super) fn run_method(
    interp: &mut Interpreter,
    this: &Value,
    m: M,
    args: &[Value],
) -> Result<Value> {
    let mut parser = Parser::load(interp, this)?;
    let result = parser.run(interp, m, args);
    let stored = parser.store(interp);
    let value = result?;
    stored?;
    Ok(value)
}

/// A parser method called from Python.
pub(super) fn entry(interp: &mut Interpreter, m: M, args: &[ExpandedCallArg]) -> Result<Value> {
    let sig = match m {
        M::Gotonext => &GOTONEXT,
        M::Getaddrlist => &GETADDRLIST,
        M::Getaddress => &GETADDRESS,
        M::Getrouteaddr => &GETROUTEADDR,
        M::Getaddrspec => &GETADDRSPEC,
        M::Getdomain => &GETDOMAIN,
        M::Getdelimited => &GETDELIMITED,
        M::Getquote => &GETQUOTE,
        M::Getcomment => &GETCOMMENT,
        M::Getdomainliteral => &GETDOMAINLITERAL,
        M::Getatom => &GETATOM,
        M::Getphraselist => &GETPHRASELIST,
    };
    let mut b = bind(sig, args)?;
    let this = b.req(0);
    let rest: Vec<Value> = match m {
        M::Getdelimited => vec![b.req(1), b.req(2), b.or(3, || Value::bool_(true))],
        M::Getatom => vec![b.or_none(1)],
        _ => Vec::new(),
    };
    run_method(interp, &this, m, &rest)
}

// ---------------------------------------------------------------------------
// AddressList
// ---------------------------------------------------------------------------

const AL_INIT: Sig = sig("AddressList.__init__", &["self", "field"], 0);
const AL_LEN: Sig = sig("AddressList.__len__", &["self"], 0);
const AL_ADD: Sig = sig("AddressList.__add__", &["self", "other"], 0);
const AL_IADD: Sig = sig("AddressList.__iadd__", &["self", "other"], 0);
const AL_SUB: Sig = sig("AddressList.__sub__", &["self", "other"], 0);
const AL_ISUB: Sig = sig("AddressList.__isub__", &["self", "other"], 0);
const AL_GETITEM: Sig = sig("AddressList.__getitem__", &["self", "index"], 0);

/// `AddressList(None)` of the newest import generation.
fn new_address_list(interp: &mut Interpreter) -> Result<Value> {
    let class = ADDRESS_LIST
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("email._parseaddr: AddressList is missing".into()))?;
    call(interp, Value::py_class(class), &[Value::none()])
}

/// `AddressList.__init__(self, field)`.
pub(super) fn al_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_INIT, args)?;
    let this = b.req(0);
    let field = b.req(1);
    init_state(interp, &this, field.clone())?;
    let addresslist = if truthy(interp, &field)? {
        method(interp, &this, "getaddrlist", &[])?
    } else {
        list(Vec::new())
    };
    interp.assign_attr(this, "addresslist", addresslist)?;
    Ok(Value::none())
}

/// `for x in obj.addresslist:`, iterated live as the source does.
fn addresses(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    let value = interp.get_attr(obj, "addresslist")?;
    iterate(interp, &value)
}

/// `x in obj.addresslist`.
fn listed(interp: &mut Interpreter, x: &Value, obj: &Value) -> Result<bool> {
    let container = interp.get_attr(obj, "addresslist")?;
    test(interp, x, BinaryOp::In, &container)
}

/// `obj.addresslist.append(x)`.
fn add_to(interp: &mut Interpreter, obj: &Value, x: Value) -> Result<()> {
    let target = interp.get_attr(obj, "addresslist")?;
    append(interp, &target, x)
}

/// `AddressList.__len__(self)`.
pub(super) fn al_len(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_LEN, args)?;
    let this = b.req(0);
    let addresslist = interp.get_attr(&this, "addresslist")?;
    super::support::call_builtin(interp, "len", &[addresslist])
}

/// `AddressList.__add__(self, other)`: set union.
pub(super) fn al_add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_ADD, args)?;
    let this = b.req(0);
    let other = b.req(1);
    let newaddr = new_address_list(interp)?;
    let own = interp.get_attr(&this, "addresslist")?;
    let copy = super::support::slice(interp, &own, None, None)?;
    interp.assign_attr(newaddr.clone(), "addresslist", copy)?;
    let others = addresses(interp, &other)?;
    while let Some(x) = next_item(interp, &others)? {
        if !listed(interp, &x, &this)? {
            add_to(interp, &newaddr, x)?;
        }
    }
    Ok(newaddr)
}

/// `AddressList.__iadd__(self, other)`: set union, in-place.
pub(super) fn al_iadd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_IADD, args)?;
    let this = b.req(0);
    let other = b.req(1);
    let others = addresses(interp, &other)?;
    while let Some(x) = next_item(interp, &others)? {
        if !listed(interp, &x, &this)? {
            add_to(interp, &this, x)?;
        }
    }
    Ok(this)
}

/// `AddressList.__sub__(self, other)`: set difference.
pub(super) fn al_sub(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_SUB, args)?;
    let this = b.req(0);
    let other = b.req(1);
    let newaddr = new_address_list(interp)?;
    let own = addresses(interp, &this)?;
    while let Some(x) = next_item(interp, &own)? {
        if !listed(interp, &x, &other)? {
            add_to(interp, &newaddr, x)?;
        }
    }
    Ok(newaddr)
}

/// `AddressList.__isub__(self, other)`: set difference, in-place.
pub(super) fn al_isub(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_ISUB, args)?;
    let this = b.req(0);
    let other = b.req(1);
    let others = addresses(interp, &other)?;
    while let Some(x) = next_item(interp, &others)? {
        if listed(interp, &x, &this)? {
            let own = interp.get_attr(&this, "addresslist")?;
            method(interp, &own, "remove", &[x])?;
        }
    }
    Ok(this)
}

/// `AddressList.__getitem__(self, index)`: make indexing, slices, and `in`
/// work.
pub(super) fn al_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AL_GETITEM, args)?;
    let this = b.req(0);
    let index = b.req(1);
    let addresslist = interp.get_attr(&this, "addresslist")?;
    getitem(interp, &addresslist, &index)
}
