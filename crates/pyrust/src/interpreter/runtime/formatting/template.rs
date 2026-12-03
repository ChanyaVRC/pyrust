// Template-parse cache for `str.format` / `str.format_map` (issue #2353).
//
// `format_str_template` previously re-scanned the template byte-by-byte on
// every call — locating `{…}` fields, splitting field-name / conversion /
// spec, and classifying the head as auto / index / named — so a hot
// `"…".format(…)` loop paid the full parse on each iteration.
//
// This module parses a template **once** into a `Vec<TemplateSeg>` of literal
// spans and pre-classified replacement fields, caches it keyed by the template
// content, and lets the renderer walk the cached descriptors doing only the
// per-call work (value resolution, conversion, spec expansion, `__format__`
// dispatch).
//
// ## Invisibility
//
// The cache is behaviourally invisible: a cached render produces byte-identical
// output **and identical errors** to a fresh parse, because the descriptor list
// reproduces the original scanner's exact decisions and ordering:
//
//  * Top-level structural errors (`Single '{'` / `Single '}'`) the scanner
//    raised mid-scan are stored as a trailing `TemplateSeg::Raise` placed at
//    the failure point, so earlier complete fields still render (and may raise
//    their own arg-dependent errors) first — matching CPython's left-to-right
//    `"{5} {".format()` → `IndexError` (not the trailing `Single '{'`).
//  * Accessor (`.attr` / `[key]`) handling is left to the existing
//    `apply_field_accessors`, fed the raw suffix, so every accessor error
//    (`Missing ']'`, attribute errors, subscript overflow) keeps its current
//    message and its current ordering relative to base resolution.
//  * Conversion (`!r`/`!s`/`!a`) and the unknown-conversion error fire during
//    render in field order, exactly as before.
//  * Nested-spec expansion (`{:{width}}`) renders the spec as a template of its
//    own (CPython's recursive `build_string`), only when the spec actually
//    contains `{`, and fails with `Max string recursion exceeded` once the
//    nesting is deeper than [`MAX_RECURSION`] levels.
//
// ## Memory bound
//
// A per-thread content-keyed map bounded to [`TEMPLATE_CACHE_MAX`] entries.
// Each entry owns its parsed descriptors (plain `String`s + enums, no `Value`
// references), so the cache holds no interpreter state and frees cleanly. On
// reaching the cap the map is cleared wholesale (templates in real programs are
// few; the cap only guards pathological generators of distinct templates).

/// How the head segment of a replacement field selects its base value.
enum FieldHead {
    /// `{}` / `{:spec}` — auto-numbered positional.
    Auto,
    /// `{0}` / `{2.x}` — explicit positional index.
    Index(usize),
    /// `{name}` — keyword / mapping key.
    Named(String),
}

/// Borrowed counterpart of [`FieldHead`].  The renderer resolves a field head
/// against a borrowed key (`&str`), so keyword names never need re-allocation
/// at resolution time (#2375).
enum FieldHeadRef<'a> {
    Auto,
    Index(usize),
    Named(&'a str),
}

impl FieldHead {
    /// Borrow this owned head as a [`FieldHeadRef`] for the renderer.
    fn as_ref(&self) -> FieldHeadRef<'_> {
        match self {
            FieldHead::Auto => FieldHeadRef::Auto,
            FieldHead::Index(n) => FieldHeadRef::Index(*n),
            FieldHead::Named(s) => FieldHeadRef::Named(s.as_str()),
        }
    }
}

/// A pre-classified replacement field.  Everything here is template-derived and
/// call-invariant; only value resolution + spec expansion happen per call.
struct ParsedField {
    head: FieldHead,
    /// Accessor suffix (`.attr` / `[key]` chain) fed verbatim to
    /// `apply_field_accessors`.  Empty when the field has no accessors.
    accessors: String,
    /// Conversion flag (`r`/`s`/`a`, or an invalid char raised at render time).
    conversion: Option<char>,
    /// Raw format spec (text after the field's `:`).
    spec: String,
    /// Whether `spec` contains a `{`, i.e. needs per-call nested expansion.
    spec_has_braces: bool,
}

/// One token of a parsed template.
enum TemplateSeg {
    /// Literal text with `{{`/`}}` already un-escaped.
    Literal(String),
    /// A replacement field.
    Field(ParsedField),
    /// A structural error the original scanner raised at this point.  Rendering
    /// raises it here (after earlier segments ran), preserving error ordering.
    Raise(&'static str),
}

/// A fully parsed template: an ordered list of segments.
struct ParsedTemplate {
    segs: Vec<TemplateSeg>,
}

/// CPython's `build_string` recursion budget for `str.format`: the top-level
/// template is rendered with this depth and every nested format spec with one
/// less; a spec reached with depth 0 raises `Max string recursion exceeded`.
const MAX_RECURSION: u32 = 2;

/// Maximum number of distinct templates cached per thread.  Real programs use
/// few distinct templates; this only bounds pathological distinct-template
/// generators.  On overflow the cache is cleared wholesale.
const TEMPLATE_CACHE_MAX: usize = 512;

// Thread-local justification:
// (a) Why `thread_local!`: Caches parsed `str.format` templates as `!Send`
//     `Rc<ParsedTemplate>` in a dynamically-populated `RefCell<HashMap>` on the
//     hot formatting path; a global `RwLock`/`Arc` map would add lock and
//     atomic contention to every `str.format` call.
// (b) Multi-interpreter / multi-threaded impact: Entries are pure immutable
//     parsed templates with no `Value`/interpreter references, so sharing on
//     one thread has zero semantic bleed; separate threads own bounded caches.
thread_local! {
    /// Per-thread `template content -> parsed descriptors` cache.  Entries own
    /// their data (no `Value`/interpreter references), so the table is safe to
    /// hold strong across calls and frees independently.
    static TEMPLATE_CACHE: RefCell<HashMap<Box<str>, Rc<ParsedTemplate>>> =
        RefCell::new(HashMap::new());
}

/// Return the parsed descriptors for `template`, parsing + caching on first use.
fn get_or_parse_template(template: &str) -> Rc<ParsedTemplate> {
    TEMPLATE_CACHE.with(|cache| {
        if let Some(parsed) = cache.borrow().get(template) {
            return Rc::clone(parsed);
        }
        let parsed = Rc::new(parse_template(template));
        let mut map = cache.borrow_mut();
        if map.len() >= TEMPLATE_CACHE_MAX {
            map.clear();
        }
        map.insert(template.into(), Rc::clone(&parsed));
        parsed
    })
}

/// Classify an unterminated replacement field (a `{` whose matching `}` was
/// never found) into CPython 3.12's exact `ValueError` message.  `field` is the
/// text after the opening `{` to the end of the template.
///
/// Mirrors CPython's `MarkupIterator_next` state machine:
///  * empty field (bare trailing `{`) → `Single '{' encountered in format string`
///  * field name never closed (`{x`, `{a.b`, `{0[`) → `expected '}' before end of string`
///  * `!` then end → `end of string while looking for conversion specifier`
///  * `!c` then a stray char → `expected ':' after conversion specifier`
///  * format spec (after `:`) never closed (`{x:`, `{x!r:`) → `unmatched '{' in format spec`
///
/// Render a conversion char for the "Unknown conversion specifier" message the
/// way CPython does. CPython builds the message with `PyUnicode_FromFormat`'s
/// `%c`, which prints printable ASCII (`0x21..=0x7e`) literally and every other
/// code point as `\x` + minimal lowercase hex (e.g. `ñ` → `\xf1`, space → `\x20`,
/// `€` → `\x20ac`).
fn fmt_conversion_char(c: char) -> String {
    let cp = c as u32;
    if (0x21..=0x7e).contains(&cp) {
        c.to_string()
    } else {
        format!("\\x{cp:x}")
    }
}

fn classify_unterminated_field(field: &str) -> &'static str {
    if field.is_empty() {
        return "Single '{' encountered in format string";
    }
    // Field-name phase: scan until a ':' (spec) or '!' (conversion) that is *not*
    // inside an accessor subscript.  CPython's field_name_split only recognises
    // the spec/conversion delimiters at bracket depth 0, so `{a[b:c` stays a
    // field name (→ "expected '}'") rather than entering a spec.
    let fb = field.as_bytes();
    let mut in_bracket = false;
    let mut k = 0;
    while k < fb.len() {
        match fb[k] {
            b'[' => {
                in_bracket = true;
                k += 1;
            }
            b']' => {
                in_bracket = false;
                k += 1;
            }
            b':' if in_bracket => k += 1,
            b'!' if in_bracket => k += 1,
            b':' => return "unmatched '{' in format spec",
            b'!' => {
                // Conversion phase.  The byte after '!' is the conversion char.
                if fb.get(k + 1).is_none() {
                    return "end of string while looking for conversion specifier";
                }
                // After the conversion char CPython expects ':' (→ spec) or '}'.
                // A '}' here would have terminated the field, so an unterminated
                // field can only continue into a spec or hit a stray char.
                return match fb.get(k + 2) {
                    None | Some(b':') => "unmatched '{' in format spec",
                    Some(_) => "expected ':' after conversion specifier",
                };
            }
            _ => k += 1,
        }
    }
    // Reached end of string still inside the field name.
    "expected '}' before end of string"
}

/// Parse `template` into [`TemplateSeg`]s, mirroring `format_str_template`'s
/// scanner exactly.  Structural errors become a trailing [`TemplateSeg::Raise`]
/// at the failure point rather than aborting the parse, so the renderer can
/// preserve left-to-right error ordering.
fn parse_template(template: &str) -> ParsedTemplate {
    let bytes = template.as_bytes();
    let mut segs: Vec<TemplateSeg> = Vec::new();
    let mut lit = String::new();
    let mut i = 0;

    macro_rules! flush_lit {
        () => {
            if !lit.is_empty() {
                segs.push(TemplateSeg::Literal(std::mem::take(&mut lit)));
            }
        };
    }

    while i < bytes.len() {
        let c = bytes[i];
        if c == b'{' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                lit.push('{');
                i += 2;
                continue;
            }
            // Find the matching '}', tracking nested braces (e.g. "{:{w}}").
            let mut depth = 1;
            let mut j = i + 1;
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
                j += 1;
            }
            if depth != 0 {
                flush_lit!();
                // The field opened at `i` never reached its closing '}'.  Classify
                // the unterminated field the way CPython's MarkupIterator does so the
                // message distinguishes a bare '{', an unterminated field name, an
                // unterminated conversion, and an unterminated format spec.
                segs.push(TemplateSeg::Raise(classify_unterminated_field(
                    &template[i + 1..],
                )));
                return ParsedTemplate { segs };
            }
            let field = &template[i + 1..j];
            i = j + 1;

            let (field_name, conversion, spec) = match split_field_conv_spec(field) {
                Ok(parts) => parts,
                Err(msg) => {
                    // Malformed conversion flag (`{x!}`, `{x!ab}`, `{x!r!s}`).
                    // CPython raises this `ValueError` in field order, after any
                    // earlier complete fields render, so defer it as a `Raise`
                    // segment at this point rather than aborting earlier output.
                    flush_lit!();
                    segs.push(TemplateSeg::Raise(msg));
                    return ParsedTemplate { segs };
                }
            };

            let (head_str, rest) = split_head_and_accessors(field_name);
            let head = if head_str.is_empty() {
                FieldHead::Auto
            } else if let Ok(n) = head_str.parse::<usize>() {
                FieldHead::Index(n)
            } else {
                FieldHead::Named(head_str.to_string())
            };

            flush_lit!();
            segs.push(TemplateSeg::Field(ParsedField {
                head,
                accessors: rest.to_string(),
                conversion,
                spec: spec.to_string(),
                spec_has_braces: spec.contains('{'),
            }));
        } else if c == b'}' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'}' {
                lit.push('}');
                i += 2;
            } else {
                flush_lit!();
                segs.push(TemplateSeg::Raise(
                    "Single '}' encountered in format string",
                ));
                return ParsedTemplate { segs };
            }
        } else {
            // Walk one UTF-8 char (start byte + continuation bytes).
            let ch_start = i;
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
            lit.push_str(&template[ch_start..i]);
        }
    }
    flush_lit!();
    ParsedTemplate { segs }
}

impl Interpreter {
    /// Resolve the base value for a positional/keyword field head, advancing the
    /// auto-numbering state machine.  Mirrors `format_str_template`'s inline
    /// logic so error messages and ordering are byte-identical.
    fn resolve_field_base(
        &self,
        head: &FieldHeadRef<'_>,
        positional: &[Value],
        keyword: &[(&str, Value)],
        auto_idx: &mut Option<usize>,
        saw_manual: &mut bool,
    ) -> Result<Value> {
        match head {
            FieldHeadRef::Auto => {
                if *saw_manual {
                    return Err(pyrust_core::value_err!(
                        "cannot switch from manual field specification to automatic field numbering"
                    ));
                }
                let Some(idx) = *auto_idx else { unreachable!() };
                *auto_idx = Some(idx + 1);
                positional.get(idx).cloned().ok_or_else(|| {
                    pyrust_core::index_err!(
                        "Replacement index {idx} out of range for positional args tuple"
                    )
                })
            }
            FieldHeadRef::Index(n) => {
                if auto_idx.is_some() && *auto_idx != Some(0) {
                    return Err(pyrust_core::value_err!(
                        "cannot switch from automatic field numbering to manual field specification"
                    ));
                }
                *saw_manual = true;
                *auto_idx = None;
                let n = *n;
                positional.get(n).cloned().ok_or_else(|| {
                    pyrust_core::index_err!(
                        "Replacement index {n} out of range for positional args tuple"
                    )
                })
            }
            FieldHeadRef::Named(name) => keyword
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .ok_or_else(|| PyError::key_error(Value::string(*name))),
        }
    }

    /// Render a single replacement field into `out` from borrowed,
    /// template-derived descriptors: value resolution, accessor application,
    /// conversion, spec expansion, and `__format__` dispatch.  Factored out of
    /// the cached renderer so the keyword lookup runs against a borrowed `&str`
    /// key (#2375) without re-allocating the name.
    #[allow(clippy::too_many_arguments)]
    fn render_one_field(
        &mut self,
        out: &mut String,
        head: &FieldHeadRef<'_>,
        accessors: &str,
        conversion: Option<char>,
        spec: &str,
        spec_has_braces: bool,
        positional: &[Value],
        keyword: &[(&str, Value)],
        auto_idx: &mut Option<usize>,
        saw_manual: &mut bool,
        depth: u32,
    ) -> Result<()> {
        let base = self.resolve_field_base(head, positional, keyword, auto_idx, saw_manual)?;
        let value = apply_field_accessors(self, base, accessors)?;
        let value = self.apply_field_conversion(value, conversion)?;

        let expanded_spec;
        let spec = if spec_has_braces {
            expanded_spec = self.expand_format_spec_args(
                spec,
                positional,
                keyword,
                auto_idx,
                saw_manual,
                depth - 1,
            )?;
            expanded_spec.as_str()
        } else {
            spec
        };

        let formatted = self.dispatch_dunder_format(&value, spec)?;
        out.push_str(&extract_str_value(&formatted));
        Ok(())
    }

    /// Cached implementation of `str.format`.  Walks the parsed template's
    /// descriptors; behaviour is identical to the inline scanner it replaces.
    pub(crate) fn format_str_template(
        &mut self,
        template: &str,
        positional: &[Value],
        keyword: &[(&str, Value)],
    ) -> Result<Value> {
        let parsed = get_or_parse_template(template);
        let mut out = String::with_capacity(template.len());
        let mut auto_idx: Option<usize> = Some(0);
        let mut saw_manual = false;

        for seg in &parsed.segs {
            match seg {
                TemplateSeg::Literal(s) => out.push_str(s),
                TemplateSeg::Raise(msg) => {
                    return Err(pyrust_core::value_err!(msg.to_string()));
                }
                TemplateSeg::Field(f) => {
                    self.render_one_field(
                        &mut out,
                        &f.head.as_ref(),
                        &f.accessors,
                        f.conversion,
                        &f.spec,
                        f.spec_has_braces,
                        positional,
                        keyword,
                        &mut auto_idx,
                        &mut saw_manual,
                        MAX_RECURSION,
                    )?;
                }
            }
        }
        Ok(Value::string(out))
    }

    /// Render a replacement field's format spec as a template of its own
    /// (CPython's `build_string(format_spec, ..., recursion_depth - 1)`),
    /// sharing the enclosing call's auto-numbering state.  `depth` is the
    /// recursion budget of the spec template; 0 means it is nested too deeply.
    fn expand_format_spec_args(
        &mut self,
        spec: &str,
        positional: &[Value],
        keyword: &[(&str, Value)],
        auto_idx: &mut Option<usize>,
        saw_manual: &mut bool,
        depth: u32,
    ) -> Result<String> {
        if depth == 0 {
            return Err(pyrust_core::value_err!("Max string recursion exceeded"));
        }
        let parsed = get_or_parse_template(spec);
        let mut out = String::with_capacity(spec.len());
        for seg in &parsed.segs {
            match seg {
                TemplateSeg::Literal(s) => out.push_str(s),
                TemplateSeg::Raise(msg) => {
                    return Err(pyrust_core::value_err!(msg.to_string()));
                }
                TemplateSeg::Field(f) => {
                    self.render_one_field(
                        &mut out,
                        &f.head.as_ref(),
                        &f.accessors,
                        f.conversion,
                        &f.spec,
                        f.spec_has_braces,
                        positional,
                        keyword,
                        auto_idx,
                        saw_manual,
                        depth,
                    )?;
                }
            }
        }
        Ok(out)
    }

    /// Cached implementation of `str.format_map`.  Like
    /// [`Self::format_str_template`] but resolves every field through
    /// `mapping[name]` and rejects positional fields, matching CPython 3.12.
    pub(crate) fn format_str_template_map(
        &mut self,
        template: &str,
        mapping: Value,
    ) -> Result<Value> {
        let parsed = get_or_parse_template(template);
        let mut out = String::with_capacity(template.len());
        self.render_template_map(&parsed, &mapping, &mut out, MAX_RECURSION)?;
        Ok(Value::string(out))
    }

    /// Render the segments of a parsed template against `mapping` (the
    /// `format_map` flavour of the renderer); `depth` is the template's
    /// remaining recursion budget.
    fn render_template_map(
        &mut self,
        parsed: &ParsedTemplate,
        mapping: &Value,
        out: &mut String,
        depth: u32,
    ) -> Result<()> {
        for seg in &parsed.segs {
            match seg {
                TemplateSeg::Literal(s) => out.push_str(s),
                TemplateSeg::Raise(msg) => {
                    return Err(pyrust_core::value_err!(msg.to_string()));
                }
                TemplateSeg::Field(f) => {
                    // format_map does not support positional fields.
                    let name = match &f.head {
                        FieldHead::Named(name) => name,
                        FieldHead::Auto | FieldHead::Index(_) => {
                            return Err(pyrust_core::value_err!(
                                "Format string contains positional fields"
                            ));
                        }
                    };
                    let base = self.eval_index(mapping, Value::string(name))?;
                    let value = apply_field_accessors(self, base, &f.accessors)?;
                    let value = self.apply_field_conversion(value, f.conversion)?;

                    let expanded_spec;
                    let spec = if f.spec_has_braces {
                        if depth <= 1 {
                            return Err(pyrust_core::value_err!("Max string recursion exceeded"));
                        }
                        let nested = get_or_parse_template(&f.spec);
                        let mut spec_out = String::with_capacity(f.spec.len());
                        self.render_template_map(&nested, mapping, &mut spec_out, depth - 1)?;
                        expanded_spec = spec_out;
                        expanded_spec.as_str()
                    } else {
                        f.spec.as_str()
                    };

                    let formatted = self.dispatch_dunder_format(&value, spec)?;
                    out.push_str(&extract_str_value(&formatted));
                }
            }
        }
        Ok(())
    }

    /// Apply a `str.format` conversion flag (`!r`/`!s`/`!a`) to a value.  Shared
    /// by the `format` and `format_map` renderers.  Takes `value` by value so
    /// the common no-conversion path returns it without an extra clone.
    fn apply_field_conversion(&mut self, value: Value, conversion: Option<char>) -> Result<Value> {
        Ok(match conversion {
            Some('r') => Value::string(render_instance_repr(self, &value)?),
            Some('s') => Value::string(self.render_value_as_str(&value)?),
            Some('a') => Value::string(ascii_repr_interp(self, &value)?),
            Some(c) => {
                return Err(pyrust_core::value_err!(
                    "Unknown conversion specifier {}",
                    fmt_conversion_char(c)
                ));
            }
            None => value,
        })
    }
}
