// Typed direct-dispatch handles for per-site `CallMethod` caches (#3379).
//
// The fast-path domain owns the per-site cache state and its guards; this
// module owns the decision of *which* built-in method a site resolves to and
// how that resolved method is executed.  The fast path never sees a method
// name table, a `pyrust_builtins` spec, or a registry key: it stores the opaque
// `Copy` handles below and hands them back here on every hit.

/// Hot exact-`str` methods cached directly on `Insn::CallMethod` and bound
/// `Insn::Call` sites (#3634, #3829).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectStrMethod {
    Upper,
    Lower,
    Strip,
    Split,
    RSplit,
    Join,
    StartsWith,
    EndsWith,
    Replace,
    Find,
    Format,
}

impl DirectStrMethod {
    #[inline]
    fn resolve(method: &str) -> Option<Self> {
        match method {
            "upper" => Some(Self::Upper),
            "lower" => Some(Self::Lower),
            "strip" => Some(Self::Strip),
            "split" => Some(Self::Split),
            "rsplit" => Some(Self::RSplit),
            "join" => Some(Self::Join),
            "startswith" => Some(Self::StartsWith),
            "endswith" => Some(Self::EndsWith),
            "replace" => Some(Self::Replace),
            "find" => Some(Self::Find),
            "format" => Some(Self::Format),
            _ => None,
        }
    }

    #[inline(always)]
    const fn name(self) -> &'static str {
        match self {
            Self::Upper => "upper",
            Self::Lower => "lower",
            Self::Strip => "strip",
            Self::Split => "split",
            Self::RSplit => "rsplit",
            Self::Join => "join",
            Self::StartsWith => "startswith",
            Self::EndsWith => "endswith",
            Self::Replace => "replace",
            Self::Find => "find",
            Self::Format => "format",
        }
    }
}

/// Per-kind typed route for an exact built-in container method.
#[derive(Clone, Copy, Debug)]
enum DirectContainerRoute {
    List(pyrust_builtins::list::MethodSpec),
    Dict(pyrust_builtins::dict::MethodSpec),
    Set(pyrust_builtins::set::MethodSpec),
    Str(DirectStrMethod),
}

/// A non-dunder method on an exact built-in container receiver, resolved once
/// for a `CallMethod` site.
///
/// The handle is valid only for a receiver of the same [`BuiltinContainerKind`]
/// (checked by [`Self::receiver_matches`]); the method name is captured by
/// the typed spec, so the cache key is the call site itself.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectContainerMethod {
    kind: BuiltinContainerKind,
    route: DirectContainerRoute,
}

impl DirectContainerMethod {
    /// Resolve `method` on an exact built-in container `receiver`.
    ///
    /// `list` / `dict` / `set` publish full typed method specs; `str` caches
    /// its hottest methods (`upper`, `lower`, `strip`, `split`, `rsplit`,
    /// `join`, `startswith`, `endswith`, `replace`, `find`, `format`,
    /// #3634, #3829).  Returns `None` for other receivers/names (`tuple` /
    /// `bytes`, colder `str` methods, dunder names, and unknown names).
    pub(crate) fn resolve(receiver: &Value, method: &str) -> Option<Self> {
        let kind = BuiltinContainerKind::classify(Some(receiver))?;
        if method.starts_with("__") {
            return None;
        }
        let route = match kind {
            BuiltinContainerKind::List => {
                DirectContainerRoute::List(pyrust_builtins::list::method_spec(method)?)
            }
            BuiltinContainerKind::Dict => {
                DirectContainerRoute::Dict(pyrust_builtins::dict::method_spec(method)?)
            }
            BuiltinContainerKind::Set => {
                DirectContainerRoute::Set(pyrust_builtins::set::method_spec(method)?)
            }
            BuiltinContainerKind::Str => {
                DirectContainerRoute::Str(DirectStrMethod::resolve(method)?)
            }
            BuiltinContainerKind::Tuple | BuiltinContainerKind::Bytes => return None,
        };
        Some(Self { kind, route })
    }

    /// Whether `receiver` is an exact container of the kind this handle was
    /// resolved for.  Subclass instances are `PyInstance`s and never match.
    #[inline(always)]
    pub(crate) fn receiver_matches(self, receiver: Option<&Value>) -> bool {
        BuiltinContainerKind::classify(receiver) == Some(self.kind)
    }

    /// The Python method name this handle dispatches.
    #[inline(always)]
    pub(crate) const fn method_name(self) -> &'static str {
        match self.route {
            DirectContainerRoute::List(spec) => spec.method().name(),
            DirectContainerRoute::Dict(spec) => spec.method().name(),
            DirectContainerRoute::Set(spec) => spec.method().name(),
            DirectContainerRoute::Str(method) => method.name(),
        }
    }
}

/// Non-reentrant direct execution tag for hot `collections.deque` instance
/// methods (#3632). Kept opaque to `fast_path`; all method-name recognition
/// and `pyrust_builtins` storage access stay inside `builtin_methods`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectDequeOp {
    Append,
    AppendLeft,
    Pop,
    PopLeft,
}

impl DirectDequeOp {
    #[inline(always)]
    const fn method_name(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::AppendLeft => "appendleft",
            Self::Pop => "pop",
            Self::PopLeft => "popleft",
        }
    }
}

/// A native-class instance method (`collections.deque.append`,
/// `Counter.most_common`, …) resolved once for a `CallMethod` site.
///
/// Holds the registry dispatch entry that [`invoke_class_method`] would reach
/// for the resolved unbound `BuiltinFunction`: a method descriptor with no
/// canonical primitive owner and no protocol/legacy special routing.  For
/// those, `invoke_class_method` performs no receiver validation of its own and
/// calls `dispatch([receiver, *args])`, so a cache hit calling the same entry
/// directly is behaviour-identical — it only skips re-resolving the registry
/// key and allocating a receiver `Value`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectNativeMethod {
    dispatch: crate::builtin_registry::BuiltinDispatchFn,
    deque_op: Option<DirectDequeOp>,
}

impl DirectNativeMethod {
    /// Resolve the unbound class attribute a `CallMethod` inline cache
    /// approved for a user/native-class instance.
    pub(crate) fn resolve(unbound: &Value) -> Option<Self> {
        let ValueKind::BuiltinFunction(name) = unbound.kind() else {
            return None;
        };
        let name: &'static str = name;
        let registration = crate::builtin_registry::lookup_registration(name)?;
        let metadata = registration.metadata;
        if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            || metadata.descriptor_owner_tag().is_some()
            || metadata.python_name().starts_with("__")
            || legacy_builtin_protocol_method(name).is_some()
            || is_interpreter_routed_builtin_method(name)
        {
            return None;
        }
        let deque_op = match name {
            "collections.deque.append" => Some(DirectDequeOp::Append),
            "collections.deque.appendleft" => Some(DirectDequeOp::AppendLeft),
            "collections.deque.pop" => Some(DirectDequeOp::Pop),
            "collections.deque.popleft" => Some(DirectDequeOp::PopLeft),
            _ => None,
        };
        Some(Self {
            dispatch: registration.dispatch,
            deque_op,
        })
    }

    /// Resolve an unbound native `MethodDescriptor` `__next__` slot for direct
    /// single-receiver dispatch in `ForIter` (#4016).
    ///
    /// Unlike [`Self::resolve`], this permits `"__next__"` while keeping every
    /// `invoke_class_method` equivalence guard (`call_protocol.rs:388-579`):
    /// - registered `MethodDescriptor` (never `ModuleFunction`, which
    ///   `call_protocol.rs:419-424` invokes unbound via `call_function_expanded`),
    /// - no canonical primitive owner (`descriptor_owner_tag()` and
    ///   `canonical_builtin_descriptor_owner_tag()` both `None`, so
    ///   `call_protocol.rs:150-185` and `432-446` perform no receiver or
    ///   canonical-protocol routing),
    /// - not a legacy protocol sentinel (`call_protocol.rs:447-488`),
    /// - not an interpreter-routed builtin method (`call_protocol.rs:493-525`).
    pub(crate) fn resolve_next_registration(
        unbound: &Value,
    ) -> Option<&'static crate::builtin_registry::BuiltinReg> {
        let ValueKind::BuiltinFunction(name) = unbound.kind() else {
            return None;
        };
        let registration = crate::builtin_registry::lookup_registration(name)?;
        let metadata = registration.metadata;
        if metadata.kind != crate::builtin_registry::BuiltinCallableKind::MethodDescriptor
            || metadata.descriptor_owner_tag().is_some()
            || crate::interpreter::canonical_builtin_descriptor_owner_tag(
                unbound,
                Some(registration),
            )
            .is_some()
            || legacy_builtin_protocol_method(name).is_some()
            || is_interpreter_routed_builtin_method(name)
        {
            return None;
        }
        Some(registration)
    }
}

/// Built-in method keys that `invoke_class_method` routes to an interpreter
/// adapter instead of their registry entry.  They must never be cached as a
/// direct registry dispatch.
fn is_interpreter_routed_builtin_method(name: &str) -> bool {
    matches!(
        name,
        "BaseExceptionGroup.derive"
            | "BaseExceptionGroup.subgroup"
            | "BaseExceptionGroup.split"
            | "module.__init__"
            | "module.__repr__"
    )
}

/// Exact receiver kind for a direct zero-arg bound `__len__` call (`xs.__len__()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectLenKind {
    List,
    Tuple,
    Dict,
    Set,
    Str,
    Bytes,
    Range,
    Deque,
}

impl DirectLenKind {
    #[inline]
    fn classify(receiver: &Value) -> Option<Self> {
        match receiver.kind() {
            ValueKind::List(_) => Some(Self::List),
            ValueKind::Tuple(_) => Some(Self::Tuple),
            ValueKind::Dict(_) => Some(Self::Dict),
            ValueKind::Set(_) => Some(Self::Set),
            ValueKind::Str(_) => Some(Self::Str),
            ValueKind::Bytes(_) => Some(Self::Bytes),
            ValueKind::Range { .. } => Some(Self::Range),
            ValueKind::PyInstance(_) if crate::interpreter::is_exact_deque_value(receiver) => {
                Some(Self::Deque)
            }
            _ => None,
        }
    }

    #[inline]
    fn try_len(self, receiver: &Value) -> Option<Value> {
        let len = match (self, receiver.kind()) {
            (Self::List, ValueKind::List(items)) => items.len() as i64,
            (Self::Tuple, ValueKind::Tuple(items)) => items.len() as i64,
            (Self::Dict, ValueKind::Dict(items)) => items.len() as i64,
            (Self::Set, ValueKind::Set(items)) => items.len() as i64,
            (Self::Str, ValueKind::Str(_)) => receiver.str_codepoint_len() as i64,
            (Self::Bytes, ValueKind::Bytes(rc)) => rc.len() as i64,
            (Self::Range, ValueKind::Range { start, stop, step }) => {
                i64::try_from(crate::value::range_len(start, stop, step)).ok()?
            }
            (Self::Deque, ValueKind::PyInstance(inst)) => {
                pyrust_builtins::deque_storage::try_instance_len(&inst.borrow())? as i64
            }
            _ => return None,
        };
        Some(Value::int(len))
    }
}

#[derive(Clone, Copy, Debug)]
enum DirectBoundMethodRoute {
    Container(DirectContainerMethod),
    Len(DirectLenKind),
    Deque(DirectDequeOp),
}

/// Pre-resolved compact opaque dispatch handle for a bound built-in method
/// called at an `Insn::Call` site (`ap = out.append; ap(x)`,
/// `f = xs.__len__; f()`, `da = dq.append; da(x)`, issue #3678).
///
/// Subclass `PyInstance` receivers (other than exact `collections.deque`) and
/// explicit descriptor bindings (`target_descriptor.is_some()`) decline to
/// resolve and stay on the generic path.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DirectBoundMethod(DirectBoundMethodRoute);

impl DirectBoundMethod {
    /// Whether `value` is a bound built-in method object (`BoundMethodOps`).
    #[inline]
    pub(crate) fn is_bound_builtin_method(value: &Value) -> bool {
        pyrust_builtins::bound_method::is_bound_method(value)
    }

    /// Resolve a bound built-in method `Value` into a reusable direct handle.
    pub(crate) fn resolve(function: &Value) -> Option<Self> {
        pyrust_builtins::bound_method::with_bound_method(
            function,
            |method, receiver, target_descriptor| {
                if target_descriptor.is_some() {
                    return None;
                }
                if method == "__len__" {
                    return DirectLenKind::classify(receiver)
                        .map(|k| Self(DirectBoundMethodRoute::Len(k)));
                }
                if let Some(container) = DirectContainerMethod::resolve(receiver, method) {
                    return Some(Self(DirectBoundMethodRoute::Container(container)));
                }
                if crate::interpreter::is_exact_deque_value(receiver) {
                    let op = match method {
                        "append" => DirectDequeOp::Append,
                        "appendleft" => DirectDequeOp::AppendLeft,
                        "pop" => DirectDequeOp::Pop,
                        "popleft" => DirectDequeOp::PopLeft,
                        _ => return None,
                    };
                    return Some(Self(DirectBoundMethodRoute::Deque(op)));
                }
                None
            },
        )
        .flatten()
    }

    /// Whether a distinct bound-method `Value` at the same call site (e.g.
    /// `for xs in lists: ap = xs.append; ap(x)`) targets the exact same method
    /// and receiver kind as this cached handle.
    #[inline]
    pub(crate) fn matches_bound_method(self, function: &Value) -> bool {
        pyrust_builtins::bound_method::with_bound_method(
            function,
            |method, receiver, target_descriptor| {
                if target_descriptor.is_some() {
                    return false;
                }
                match self.0 {
                    DirectBoundMethodRoute::Container(handle) => {
                        method == handle.method_name() && handle.receiver_matches(Some(receiver))
                    }
                    DirectBoundMethodRoute::Len(kind) => {
                        method == "__len__" && DirectLenKind::classify(receiver) == Some(kind)
                    }
                    DirectBoundMethodRoute::Deque(op) => {
                        method == op.method_name()
                            && crate::interpreter::is_exact_deque_value(receiver)
                    }
                }
            },
        )
        .unwrap_or(false)
    }
}

/// Pure non-reentrant `dict.get(key[, default])` lookup for exact dicts when
/// the key cannot trigger user `__hash__` or `__eq__`.
#[inline]
fn try_pure_dict_get(receiver: &Value, key: &Value, default: Option<&Value>) -> Option<Value> {
    let probe = pyrust_core::ValueKeyRef::try_new(key)?;
    let dict = receiver.as_dict()?;
    if !dict.may_have_dynamic_key()
        || (!matches!(
            key.kind(),
            ValueKind::Tuple(_) | ValueKind::BuiltinObject { .. }
        ) && !dict.may_have_object_key())
    {
        return Some(match dict.get(&probe) {
            Some(v) => v.clone(),
            None => default.cloned().unwrap_or_else(Value::none),
        });
    }
    None
}

/// Bit-test for `Py_UNICODE_ISSPACE` on an ASCII byte (`\t\n\x0b\x0c\r`,
/// `\x1c`..=`\x1f`, and space).
#[inline(always)]
fn is_py_ascii_space_byte(c: u8) -> bool {
    const PY_ASCII_SPACE_MASK: u64 = (0b1_1111 << 0x09) | (0b1111 << 0x1C) | (1 << 0x20);
    c <= 0x20 && ((PY_ASCII_SPACE_MASK >> c) & 1) != 0
}

#[cold]
#[inline(never)]
fn str_upper_unicode(s: &str) -> Value {
    Value::string(pyrust_builtins::string::unicode_upper(s))
}

#[cold]
#[inline(never)]
fn str_lower_unicode(s: &str) -> Value {
    Value::string(pyrust_builtins::string::unicode_lower(s))
}

/// Direct 0-arg `s.upper()` for exact `str` receivers (#3829).
/// Fills the NaN-boxed inline or owned string buffer in a single pass for
/// ASCII receivers (zero intermediate `String` allocation) and delegates
/// non-ASCII receivers to `pyrust_builtins::string::unicode_upper`.
#[inline]
fn str_upper_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if receiver.str_is_ascii() {
        let src = s.as_bytes();
        // SAFETY: uppercasing ASCII bytes produces valid ASCII UTF-8 of the
        // exact same length, and every byte in `buf` is initialized.
        unsafe {
            Value::string_from_fill(src.len(), |buf| {
                for (dst, &b) in buf.iter_mut().zip(src) {
                    *dst = b.to_ascii_uppercase();
                }
                Some(true)
            })
        }
    } else {
        str_upper_unicode(s)
    }
}

/// Direct 0-arg `s.lower()` for exact `str` receivers (#3829).
#[inline]
fn str_lower_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if receiver.str_is_ascii() {
        let src = s.as_bytes();
        // SAFETY: lowercasing ASCII bytes produces valid ASCII UTF-8 of the
        // exact same length, and every byte in `buf` is initialized.
        unsafe {
            Value::string_from_fill(src.len(), |buf| {
                for (dst, &b) in buf.iter_mut().zip(src) {
                    *dst = b.to_ascii_lowercase();
                }
                Some(true)
            })
        }
    } else {
        str_lower_unicode(s)
    }
}

#[cold]
#[inline(never)]
fn str_strip_whitespace_unicode(receiver: &Value, s: &str) -> Value {
    let mut start = 0usize;
    let mut end = s.len();
    while let Some((cp, next)) = pyrust_core::cesu8_next_codepoint(s, start) {
        if !pyrust_builtins::string::is_python_space_cp(cp) {
            break;
        }
        start = next;
    }
    while end > start {
        match pyrust_core::cesu8_prev_codepoint(s, end) {
            Some((cp, prev)) if pyrust_builtins::string::is_python_space_cp(cp) => {
                end = prev;
            }
            _ => break,
        }
    }
    if end - start == s.len() {
        receiver.clone()
    } else {
        receiver.string_slice(start, end)
    }
}

/// Direct 0-arg `s.strip()` (or `s.strip(None)`) for exact `str` receivers (#3829).
#[inline]
fn str_strip_whitespace_exact(receiver: &Value) -> Value {
    let s = receiver.as_str().unwrap();
    if !receiver.str_is_ascii() {
        return str_strip_whitespace_unicode(receiver, s);
    }
    let b = s.as_bytes();
    let mut start = 0usize;
    let mut end = b.len();
    while start < end && is_py_ascii_space_byte(b[start]) {
        start += 1;
    }
    while end > start && is_py_ascii_space_byte(b[end - 1]) {
        end -= 1;
    }
    if end - start == b.len() {
        receiver.clone()
    } else {
        receiver.string_slice(start, end)
    }
}

/// Direct 1-arg `s.strip(chars)` for exact `str` receivers with `None` or
/// ASCII exact-`str` `chars` (#3829). Defers non-ASCII `chars`, `str`
/// subclasses, and wrong-type arguments to `call_str_method`.
#[inline]
fn try_str_strip_1arg(receiver: &Value, arg: &Value) -> Option<Value> {
    if arg.is_none() {
        return Some(str_strip_whitespace_exact(receiver));
    }
    let chars = arg.as_str()?;
    let s = receiver.as_str().unwrap();
    if chars.is_empty() {
        return Some(receiver.clone());
    }
    let b = s.as_bytes();
    let mut start = 0usize;
    let mut end = b.len();
    if chars.len() == 1 {
        // A 1-byte `&str` is strictly ASCII (< 0x80), which never appears as a
        // continuation or lead byte of any multi-byte UTF-8/CESU-8 sequence.
        let needle = chars.as_bytes()[0];
        while start < end && b[start] == needle {
            start += 1;
        }
        while end > start && b[end - 1] == needle {
            end -= 1;
        }
    } else if chars.is_ascii() {
        let mut bitmap = [0u64; 2];
        for byte in chars.bytes() {
            bitmap[(byte >> 6) as usize] |= 1u64 << (byte & 63);
        }
        while start < end {
            let c = b[start];
            if c >= 0x80 || (bitmap[(c >> 6) as usize] & (1u64 << (c & 63))) == 0 {
                break;
            }
            start += 1;
        }
        while end > start {
            let c = b[end - 1];
            if c >= 0x80 || (bitmap[(c >> 6) as usize] & (1u64 << (c & 63))) == 0 {
                break;
            }
            end -= 1;
        }
    } else {
        return None;
    }
    if end - start == b.len() {
        Some(receiver.clone())
    } else {
        Some(receiver.string_slice(start, end))
    }
}

/// Direct 1-arg `s.startswith(prefix)` / `s.endswith(suffix)` for exact `str`
/// receivers with exact `str` or tuple-of-exact-`str` arguments (#3829).
#[inline]
fn try_str_affix_1arg(receiver: &Value, arg: &Value, is_prefix: bool) -> Option<Value> {
    let s = receiver.as_str().unwrap();
    if let Some(p) = arg.as_str() {
        let matched = if is_prefix {
            s.starts_with(p)
        } else {
            s.ends_with(p)
        };
        return Some(Value::bool_(matched));
    }
    if let ValueKind::Tuple(affixes) = arg.kind() {
        for item in affixes.iter() {
            let p = item.as_str()?;
            let matched = if is_prefix {
                s.starts_with(p)
            } else {
                s.ends_with(p)
            };
            if matched {
                return Some(Value::bool_(true));
            }
        }
        return Some(Value::bool_(false));
    }
    None
}

/// Direct 1-arg `s.find(sub)` for exact `str` receivers and exact `str`
/// needles (#3829).
#[inline]
fn try_str_find_1arg(receiver: &Value, arg: &Value) -> Option<Value> {
    let sub = arg.as_str()?;
    if sub.is_empty() {
        return Some(Value::int(0));
    }
    let s = receiver.as_str().unwrap();
    match s.find(sub) {
        Some(byte_pos) => {
            let idx = if receiver.str_is_ascii() || s[..byte_pos].is_ascii() {
                byte_pos
            } else {
                pyrust_core::str_codepoint_count(&s[..byte_pos])
            };
            Some(Value::int(idx as i64))
        }
        None => Some(Value::int(-1)),
    }
}

/// Direct 2-arg `s.replace(old, new)` for exact `str` receivers and non-empty
/// exact `str` needles (#3829). Empty needles and non-exact-`str` arguments
/// defer to `call_str_method`.
#[inline]
fn try_str_replace_2arg(receiver: &Value, old_val: &Value, new_val: &Value) -> Option<Value> {
    let old = old_val.as_str()?;
    let new = new_val.as_str()?;
    if old == new {
        return Some(receiver.clone());
    }
    if old.is_empty() {
        return None;
    }
    let s = receiver.as_str().unwrap();
    let mut matches = s.match_indices(old);
    let Some((first_start, first_part)) = matches.next() else {
        return Some(receiver.clone());
    };
    let mut result = String::with_capacity(s.len());
    result.push_str(&s[..first_start]);
    result.push_str(new);
    let mut last_end = first_start + first_part.len();
    for (start, part) in matches {
        result.push_str(&s[last_end..start]);
        result.push_str(new);
        last_end = start + part.len();
    }
    result.push_str(&s[last_end..]);
    Some(Value::string(result))
}

impl Interpreter {
    /// Execute a cached exact-container method with positional `pos`.
    ///
    /// Equivalent to `dispatch_builtin_container_method(kind, receiver,
    /// method, pos, {}, false)` for the non-dunder `method` the handle was
    /// resolved from, minus the name match and generic dunder routing.
    pub(crate) fn call_direct_container_method(
        &mut self,
        handle: DirectContainerMethod,
        receiver: Value,
        pos: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        match handle.route {
            DirectContainerRoute::List(spec) => {
                let kw = PyDict::default();
                self.dispatch_list_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Dict(spec) => {
                let kw = PyDict::default();
                self.dispatch_dict_container_spec(receiver, spec, pos, &kw, false)
            }
            DirectContainerRoute::Set(spec) => {
                let kw = PyDict::default();
                self.dispatch_set_container_spec(receiver, spec, pos.into_vec(), &kw)
            }
            DirectContainerRoute::Str(DirectStrMethod::Format) => {
                let template = receiver
                    .as_str()
                    .ok_or_else(|| PyError::runtime("internal: expected str".to_string()))?;
                self.format_str_template(template, &pos, &[])
            }
            DirectContainerRoute::Str(method) => self.call_str_method(method.name(), receiver, pos),
        }
    }

    /// Allocation-free zero-argument form of [`Self::call_direct_container_method`]
    /// for hot non-reentrant container methods (`str.upper()`, `str.lower()`,
    /// `str.strip()`, `str.split()`, `str.rsplit()`, `list.pop()`,
    /// #3634, #3678, #3829). Returns `Ok(None)` when the handle has no 0-arg
    /// fast body or needs slow-path error reporting.
    #[inline]
    pub(crate) fn try_call_direct_container_method_0arg(
        handle: DirectContainerMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Str(DirectStrMethod::Upper) => {
                Ok(Some(str_upper_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Lower) => {
                Ok(Some(str_lower_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Strip) => {
                Ok(Some(str_strip_whitespace_exact(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Split) => {
                Ok(Some(pyrust_builtins::string::split_0arg(receiver)))
            }
            DirectContainerRoute::Str(DirectStrMethod::RSplit) => {
                Ok(Some(pyrust_builtins::string::rsplit_0arg(receiver)))
            }
            DirectContainerRoute::List(spec)
                if matches!(spec.method(), pyrust_builtins::list::Method::Pop) =>
            {
                Ok(receiver.list_with_mut(|items| items.pop()).flatten())
            }
            _ => Ok(None),
        }
    }

    /// Single-dispatch allocation-free 1-arg form of
    /// [`Self::call_direct_container_method`] for hot non-reentrant container
    /// methods (`list.append(x)`, `dict.get(k)`, `set.add(int | str)`,
    /// `str.join(list | tuple)`, `str.split(sep)`, `str.rsplit(sep)`,
    /// `str.strip(chars)`, `str.startswith(p)`, `str.endswith(s)`,
    /// `str.find(sub)`).
    #[inline(always)]
    pub(crate) fn try_call_direct_container_method_1arg_direct(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::List(spec)
                if matches!(spec.method(), pyrust_builtins::list::Method::Append) =>
            {
                receiver.list_push(arg.clone())?;
                Ok(Some(Value::none()))
            }
            DirectContainerRoute::Dict(spec)
                if matches!(spec.method(), pyrust_builtins::dict::Method::Get) =>
            {
                Ok(try_pure_dict_get(receiver, arg, None))
            }
            DirectContainerRoute::Set(spec)
                if matches!(spec.method(), pyrust_builtins::set::Method::Add) =>
            {
                // A set holding an Object key (`Decimal(1)`, user `__eq__`)
                // may already contain a Python-equal entry; such sets take the
                // general deduplicating path (#3714).
                let key = if let Some(i) = arg.as_int() {
                    PyKey::Int(i)
                } else if arg.is_str() {
                    PyKey::Str(arg.clone())
                } else {
                    return Ok(None);
                };
                Ok(receiver
                    .set_add_unless_crossing(key)?
                    .is_none()
                    .then(Value::none))
            }
            DirectContainerRoute::Str(DirectStrMethod::Join) => {
                pyrust_builtins::string::try_join_exact_seq(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::Split) => {
                pyrust_builtins::string::try_split_1arg(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::RSplit) => {
                pyrust_builtins::string::try_rsplit_1arg(receiver, arg)
            }
            DirectContainerRoute::Str(DirectStrMethod::Strip) => {
                Ok(try_str_strip_1arg(receiver, arg))
            }
            DirectContainerRoute::Str(DirectStrMethod::StartsWith) => {
                Ok(try_str_affix_1arg(receiver, arg, true))
            }
            DirectContainerRoute::Str(DirectStrMethod::EndsWith) => {
                Ok(try_str_affix_1arg(receiver, arg, false))
            }
            DirectContainerRoute::Str(DirectStrMethod::Find) => {
                Ok(try_str_find_1arg(receiver, arg))
            }
            _ => Ok(None),
        }
    }

    /// Allocation-free borrowed two-argument form of
    /// [`Self::call_direct_container_method`] for `dict.get(key, default)`
    /// and `str.replace(old, new)`.
    #[inline(always)]
    pub(crate) fn try_call_direct_container_method_2arg_ref(
        handle: DirectContainerMethod,
        receiver: &Value,
        arg0: &Value,
        arg1: &Value,
    ) -> Result<Option<Value>> {
        match handle.route {
            DirectContainerRoute::Dict(spec)
                if matches!(spec.method(), pyrust_builtins::dict::Method::Get) =>
            {
                Ok(try_pure_dict_get(receiver, arg0, Some(arg1)))
            }
            DirectContainerRoute::Str(DirectStrMethod::Replace) => {
                Ok(try_str_replace_2arg(receiver, arg0, arg1))
            }
            _ => Ok(None),
        }
    }

    /// Allocation-free zero-argument form of [`Self::call_direct_native_method`]
    /// for hot non-reentrant native methods (`collections.deque.pop`,
    /// `collections.deque.popleft`, #3632).
    ///
    /// Returns `Ok(Some(value))` when handled directly, `Ok(None)` when the
    /// handle has no 0-arg fast body or needs slow-path initialization/error
    /// reporting, and `Err(err)` for canonical empty-deque `IndexError`.
    #[inline]
    pub(crate) fn try_call_direct_native_method_0arg(
        handle: DirectNativeMethod,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        let left = match handle.deque_op {
            Some(DirectDequeOp::Pop) => false,
            Some(DirectDequeOp::PopLeft) => true,
            _ => return Ok(None),
        };
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Ok(None);
        };
        let popped = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_pop_end(&inst, left)
        };
        match popped {
            Some(Ok(value)) => Ok(Some(value)),
            Some(Err(())) => Err(PyError::named(
                "IndexError",
                "pop from an empty deque".to_string(),
            )),
            None => Ok(None),
        }
    }

    /// Allocation-free single-argument form of
    /// [`Self::call_direct_native_method`] for hot non-reentrant native methods
    /// (`collections.deque.append`, `collections.deque.appendleft`, #3632).
    ///
    /// Returns `Ok(value)` when handled directly, or `Err(arg)` to hand `arg`
    /// back to the general native dispatch path without cloning.
    #[inline]
    pub(crate) fn try_call_direct_native_method_1arg(
        handle: DirectNativeMethod,
        receiver: &Value,
        arg: Value,
    ) -> std::result::Result<Value, Value> {
        let left = match handle.deque_op {
            Some(DirectDequeOp::Append) => false,
            Some(DirectDequeOp::AppendLeft) => true,
            _ => return Err(arg),
        };
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Err(arg);
        };
        let pushed = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_push_end(&inst, arg, left)
        };
        match pushed {
            Ok(evicted) => {
                drop(evicted);
                Ok(Value::none())
            }
            Err(arg) => Err(arg),
        }
    }

    /// Execute a cached native-class instance method: `receiver` followed by
    /// the positional `args`, exactly as `invoke_class_method` would pass them
    /// to the registry entry.
    pub(crate) fn call_direct_native_method(
        &mut self,
        handle: DirectNativeMethod,
        receiver: Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        let mut combined = std::mem::take(&mut self.cold.invoke_arg_buf);
        combined.clear();
        combined.push(ExpandedCallArg {
            name: None,
            value: receiver,
        });
        combined.extend(
            args.into_iter()
                .map(|value| ExpandedCallArg { name: None, value }),
        );
        let result = (handle.dispatch)(self, &combined);
        combined.clear();
        self.cold.invoke_arg_buf = combined;
        result
    }

    /// Single-borrow fast dispatch for hot non-reentrant bound built-in
    /// methods at `Insn::Call` (`list.append`, `list.pop`, `dict.get`,
    /// `set.add`, `str.split`/`rsplit`/`join`, `xs.__len__`, `deque.append`/
    /// `appendleft`/`pop`/`popleft`, #3678).
    #[inline(always)]
    pub(crate) fn try_call_direct_bound_method_fast(
        handle: DirectBoundMethod,
        function: &Value,
        args: &[Value],
    ) -> Result<Option<Value>> {
        match pyrust_builtins::bound_method::with_bound_receiver(function, |receiver| {
            match (handle.0, args) {
                (DirectBoundMethodRoute::Container(c), [arg]) if !arg.is_unset() => {
                    Self::try_call_direct_container_method_1arg_direct(c, receiver, arg)
                }
                (DirectBoundMethodRoute::Len(kind), []) => Ok(kind.try_len(receiver)),
                (DirectBoundMethodRoute::Container(c), []) => {
                    Self::try_call_direct_container_method_0arg(c, receiver)
                }
                (DirectBoundMethodRoute::Container(c), [arg0, arg1])
                    if !arg0.is_unset() && !arg1.is_unset() =>
                {
                    Self::try_call_direct_container_method_2arg_ref(c, receiver, arg0, arg1)
                }
                (DirectBoundMethodRoute::Deque(op), []) => {
                    Self::try_call_direct_deque_op_0arg(op, receiver)
                }
                (DirectBoundMethodRoute::Deque(op), [arg]) if !arg.is_unset() => {
                    Ok(Self::try_call_direct_deque_op_1arg(op, receiver, arg))
                }
                _ => Ok(None),
            }
        }) {
            Some(result) => result,
            None => Ok(None),
        }
    }

    #[inline(always)]
    fn try_call_direct_deque_op_0arg(op: DirectDequeOp, receiver: &Value) -> Result<Option<Value>> {
        let left = match op {
            DirectDequeOp::Pop => false,
            DirectDequeOp::PopLeft => true,
            DirectDequeOp::Append | DirectDequeOp::AppendLeft => return Ok(None),
        };
        let Some(inst_rc) = receiver.as_py_instance_rc() else {
            return Ok(None);
        };
        let popped = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_pop_end(&inst, left)
        };
        match popped {
            Some(Ok(value)) => Ok(Some(value)),
            Some(Err(())) => Err(PyError::named(
                "IndexError",
                "pop from an empty deque".to_string(),
            )),
            None => Ok(None),
        }
    }

    #[inline(always)]
    fn try_call_direct_deque_op_1arg(
        op: DirectDequeOp,
        receiver: &Value,
        arg: &Value,
    ) -> Option<Value> {
        let left = match op {
            DirectDequeOp::Append => false,
            DirectDequeOp::AppendLeft => true,
            DirectDequeOp::Pop | DirectDequeOp::PopLeft => return None,
        };
        let inst_rc = receiver.as_py_instance_rc()?;
        let pushed = {
            let inst = inst_rc.borrow();
            pyrust_builtins::deque_storage::try_push_end(&inst, arg.clone(), left)
        };
        match pushed {
            Ok(evicted) => {
                drop(evicted);
                Some(Value::none())
            }
            Err(_) => None,
        }
    }

    /// General fallback for a cached bound built-in method when the call may
    /// re-enter Python or needs arity/overflow diagnostics. Drops the
    /// `BoundMethodState` borrow before running user code.
    pub(crate) fn call_direct_bound_method_slow(
        &mut self,
        handle: DirectBoundMethod,
        function: &Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        match handle.0 {
            DirectBoundMethodRoute::Container(c) => {
                let Some(receiver) = pyrust_builtins::bound_method::clone_bound_receiver(function)
                else {
                    return self.call_direct_bound_method_generic(function, args);
                };
                self.call_direct_container_method(c, receiver, args)
            }
            DirectBoundMethodRoute::Len(_) | DirectBoundMethodRoute::Deque(_) => {
                self.call_direct_bound_method_generic(function, args)
            }
        }
    }

    fn call_direct_bound_method_generic(
        &mut self,
        function: &Value,
        args: smallvec::SmallVec<[Value; 4]>,
    ) -> Result<Value> {
        let expanded: Vec<ExpandedCallArg> = args
            .into_iter()
            .map(|value| ExpandedCallArg { name: None, value })
            .collect();
        self.call_function_expanded(function.clone(), &expanded)
    }

    /// Expanded-argument entry for `call_with_builtin_site_cache` (cold miss
    /// fill, `CallMemo` bypass, `LoadSuperMethod` generic tail, unit tests).
    pub(crate) fn call_direct_bound_method_expanded(
        &mut self,
        handle: DirectBoundMethod,
        function: Value,
        args: &[ExpandedCallArg],
    ) -> Result<Value> {
        if args.iter().any(|arg| arg.name.is_some()) {
            return self.call_function_expanded(function, args);
        }
        let pos: smallvec::SmallVec<[Value; 4]> =
            args.iter().map(|arg| arg.value.clone()).collect();
        if let Some(result) = Self::try_call_direct_bound_method_fast(handle, &function, &pos)? {
            return Ok(result);
        }
        self.call_direct_bound_method_slow(handle, &function, pos)
    }
}

#[cfg(test)]
mod direct_str_method_site_tests {
    use super::{DirectContainerMethod, Interpreter, Value, ValueKind};
    use crate::bytecode::BuiltinMethodCacheEntry;

    #[test]
    fn direct_str_method_handles_resolve_and_stay_compact() {
        assert!(
            std::mem::size_of::<DirectContainerMethod>() <= 8,
            "DirectContainerMethod grew to {} B",
            std::mem::size_of::<DirectContainerMethod>()
        );
        let s = Value::string("hello");
        for name in [
            "upper",
            "lower",
            "strip",
            "split",
            "rsplit",
            "join",
            "startswith",
            "endswith",
            "replace",
            "find",
            "format",
        ] {
            let handle = DirectContainerMethod::resolve(&s, name)
                .unwrap_or_else(|| panic!("expected DirectContainerMethod for str.{name}"));
            assert_eq!(handle.method_name(), name);
            assert!(handle.receiver_matches(Some(&s)));
            assert!(!handle.receiver_matches(Some(&Value::bytes(b"hello".to_vec()))));
            assert!(!handle.receiver_matches(Some(&Value::int(0))));
            assert!(!handle.receiver_matches(None));
        }
        assert!(DirectContainerMethod::resolve(&s, "__len__").is_none());
        assert!(DirectContainerMethod::resolve(&s, "no_such_method").is_none());
        assert!(DirectContainerMethod::resolve(&Value::bytes(b"hi".to_vec()), "upper").is_none());
    }

    #[test]
    fn hot_str_method_sites_stay_container_and_demote_on_polymorphism() {
        let mut interp = Interpreter::default();
        interp
            .exec_source(
                r#"
class SubStr(str):
    def upper(self):
        return "override:" + str.upper(self)

def m_upper(s): return s.upper()
def m_lower(s): return s.lower()
def m_strip(s): return s.strip()
def m_split(s): return s.split()
def m_join(s, xs): return s.join(xs)
def m_startswith(s, p): return s.startswith(p)
def m_endswith(s, p): return s.endswith(p)
def m_replace(s, a, b): return s.replace(a, b)
def m_find(s, sub): return s.find(sub)
def m_format(s, x): return s.format(x)
def m_poly_sub(s): return s.upper()
def m_poly_bytes(s): return s.upper()

for _ in range(4):
    assert m_upper("abc") == "ABC"
    assert m_lower("ABC") == "abc"
    assert m_strip("  hi  ") == "hi"
    assert m_split("a b") == ["a", "b"]
    assert m_join("-", ["a", "b"]) == "a-b"
    assert m_startswith("hello", "he") is True
    assert m_endswith("hello", "lo") is True
    assert m_replace("aab", "a", "x") == "xxb"
    assert m_find("hello", "ll") == 2
    assert m_format("v={}", 7) == "v=7"

assert m_poly_sub("abc") == "ABC"
assert m_poly_sub("abc") == "ABC"
assert m_poly_sub(SubStr("abc")) == "override:ABC"

assert m_poly_bytes("abc") == "ABC"
assert m_poly_bytes(b"abc") == b"ABC"
"#,
                None,
                None,
            )
            .expect("str method site cache probe script must execute");

        let entry_at = |name: &str, interp: &mut Interpreter| {
            let func = interp
                .lookup_name(name)
                .expect("lookup succeeds")
                .unwrap_or_else(|| panic!("{name} must be defined"));
            let ValueKind::UserFunction(f) = func.kind() else {
                panic!("{name} must be a UserFunction");
            };
            let code = f
                .precompiled_code
                .as_deref()
                .and_then(|any| any.downcast_ref::<crate::bytecode::FnCode>())
                .expect("FnCode");
            let pc = code
                .insns
                .iter()
                .position(|insn| matches!(insn, crate::bytecode::Insn::CallMethod { .. }))
                .expect("CallMethod site");
            code.builtin_method_cache.borrow().get(pc).cloned()
        };

        for fn_name in [
            "m_upper",
            "m_lower",
            "m_strip",
            "m_split",
            "m_join",
            "m_startswith",
            "m_endswith",
            "m_replace",
            "m_find",
            "m_format",
        ] {
            assert!(
                matches!(
                    entry_at(fn_name, &mut interp),
                    Some(BuiltinMethodCacheEntry::Container(_))
                ),
                "{fn_name} should stay cached as Container, got {:?}",
                entry_at(fn_name, &mut interp)
            );
        }

        for poly_fn in ["m_poly_sub", "m_poly_bytes"] {
            assert!(
                matches!(
                    entry_at(poly_fn, &mut interp),
                    Some(BuiltinMethodCacheEntry::Megamorphic)
                ),
                "{poly_fn} should demote to Megamorphic after second receiver shape"
            );
        }
    }
}
