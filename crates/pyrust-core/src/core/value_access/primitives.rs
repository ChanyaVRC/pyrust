impl Value {
    // ── Private unsafe helpers ───────────────────────────────────────────────

    unsafe fn str_hdr(&self) -> *const u8 {
        (self.0 & PAYLOAD_MASK) as *const u8
    }

    #[inline(always)]
    unsafe fn str_heap_as_bytes(&self) -> &[u8] {
        debug_assert!(self.is_str() && !str_is_inline_bits(self.0));
        unsafe {
            let hdr = self.str_hdr();
            let sub_len = *(hdr.add(4) as *const u32) as usize;
            let rc_type = *(hdr as *const u32);
            let ref_ptr = if rc_type & STR_TYPE_B == 0 {
                hdr.add(16)
            } else {
                *(hdr.add(8) as *const *const u8)
            };
            std::slice::from_raw_parts(ref_ptr, sub_len)
        }
    }

    /// Borrow the UTF-8 `&str` of a heap-allocated (non-inline) `TAG_STR`
    /// [`Value`] without re-checking `is_str()` or `str_is_inline_bits()`.
    ///
    /// # Safety
    /// Caller must guarantee `self` is a live `TAG_STR` value with
    /// `!str_is_inline_bits(self.0)`.
    #[inline(always)]
    pub(crate) unsafe fn str_heap_as_str(&self) -> &str {
        unsafe { std::str::from_utf8_unchecked(self.str_heap_as_bytes()) }
    }

    unsafe fn str_as_bytes(&self) -> &[u8] {
        // Inline (SSO, #2832): the bytes live in this value's own NaN-box
        // payload, starting one byte in (past the marker/length byte).  The
        // returned slice borrows from `self`, so its lifetime is bounded by
        // `&self` — sound because a moved value can't be borrowed concurrently.
        if str_is_inline_bits(self.0) {
            let len = ((self.0 >> 1) & 0b111) as usize;
            unsafe {
                let ptr = (&self.0 as *const u64 as *const u8).add(1);
                return std::slice::from_raw_parts(ptr, len);
            }
        }
        unsafe { self.str_heap_as_bytes() }
    }

    unsafe fn str_as_str(&self) -> &str {
        unsafe { std::str::from_utf8_unchecked(self.str_as_bytes()) }
    }

    /// Borrow the inner `Rc<RefCell<PyInstance>>` of a `Value` known by
    /// construction invariant to be `TAG_OPAQUE` wrapping `Opaque::PyInstance`
    /// (e.g. `Opaque::BoundMethod::receiver`).
    ///
    /// # Safety
    /// Caller must guarantee `self` is a live `TAG_OPAQUE` value whose payload
    /// is `Opaque::PyInstance`.
    #[inline(always)]
    unsafe fn py_instance_rc_unchecked(&self) -> &Rc<RefCell<PyInstance>> {
        debug_assert!(top16(self.0) == TAG_OPAQUE);
        match unsafe { &*self.opaque_ptr() } {
            Opaque::PyInstance(rc) => rc,
            _ => unreachable!("expected Opaque::PyInstance receiver"),
        }
    }

    /// Raw pointer to the shared [`TupleInner`] backing.  Caller must guarantee
    /// `self` is a TAG_TUPLE value (#2268).
    unsafe fn tuple_inner_ptr(&self) -> *const TupleInner {
        (self.0 & PAYLOAD_MASK) as *const TupleInner
    }

    /// Borrow the inner tuple header.  SAFETY: `self` must be a TAG_TUPLE value
    /// and the Rc must be live (which it is for any reachable `Value`).
    unsafe fn tuple_inner(&self) -> &TupleInner {
        unsafe { &*self.tuple_inner_ptr() }
    }

    /// Raw pointer to the shared [`ListInner`] backing.  Caller must guarantee
    /// `self` is a TAG_LIST value.
    unsafe fn list_inner_ptr(&self) -> *const ListInner {
        (self.0 & PAYLOAD_MASK) as *const ListInner
    }

    /// Borrow the inner list header.  SAFETY: `self` must be a TAG_LIST value
    /// and the Rc must be live (which it is for any reachable `Value`).
    unsafe fn list_inner(&self) -> &ListInner {
        unsafe { &*self.list_inner_ptr() }
    }

    unsafe fn opaque_slot_ptr(&self) -> *mut OpaqueSlot {
        (self.0 & PAYLOAD_MASK) as *mut _
    }

    unsafe fn opaque_ptr(&self) -> *mut Opaque {
        unsafe { std::ptr::addr_of_mut!((*self.opaque_slot_ptr()).value).cast::<Opaque>() }
    }

    // ── Public primitive accessors ───────────────────────────────────────────

    /// Fast scalar truthiness for NaN-boxed immediate `None`, `bool`, and
    /// inline `int`, using direct bit-checks without decoding [`ValueKind`].
    ///
    /// Returns `None` for floats, strings, containers, bigints, user objects,
    /// and `Value::unset()` so callers fall back to the full truthiness
    /// protocol (and unbound-register diagnostics).
    #[inline(always)]
    pub fn try_scalar_truthiness(&self) -> Option<bool> {
        match top16(self.0) {
            TAG_BOOL => Some((self.0 & 1) != 0),
            TAG_INT => Some(self.0 != TAG_INT_BITS),
            TAG_NONE => Some(false),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> bool {
        debug_assert!(
            !self.is_unset(),
            "Value::as_bool() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        (self.0 & 1) != 0
    }

    pub fn as_int_raw(&self) -> i64 {
        debug_assert!(
            !self.is_unset(),
            "Value::as_int_raw() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        let raw = (self.0 & PAYLOAD_MASK) as i64;
        if self.0 & INT_SIGN_BIT != 0 {
            raw | !PAYLOAD_MASK as i64
        } else {
            raw
        }
    }

    pub fn as_float_raw(&self) -> f64 {
        debug_assert!(
            !self.is_unset(),
            "Value::as_float_raw() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        f64::from_bits(self.0)
    }

    /// Fast inline `i48` int extraction (`TAG_INT` only, no opaque deref).
    ///
    /// Returns `None` for out-of-`i48` ints stored in `Opaque::PyInt64` /
    /// `Opaque::PyBigInt`,
    /// `bool`, `float`, and all other variants so hot numeric loops can keep
    /// the common inline-int path branch-minimal and handle wider ints / bools
    /// on a cold branch.
    #[inline(always)]
    pub fn as_inline_int(&self) -> Option<i64> {
        debug_assert!(
            !self.is_unset(),
            "Value::as_inline_int() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        if top16(self.0) == TAG_INT {
            Some(((self.0 << 16) as i64) >> 16)
        } else {
            None
        }
    }

    /// Fast `float` extraction (excludes reserved positive-NaN sentinels).
    #[inline(always)]
    pub fn as_float(&self) -> Option<f64> {
        debug_assert!(
            !self.is_unset(),
            "Value::as_float() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        let tag = top16(self.0);
        if tag <= TAG_FLOAT_MAX
            && (tag != 0x7FF8
                || (self.0 != NOT_IMPLEMENTED_BITS
                    && self.0 != UNSET_BITS
                    && self.0 != ELLIPSIS_BITS))
        {
            Some(f64::from_bits(self.0))
        } else {
            None
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        debug_assert!(
            !self.is_unset(),
            "Value::as_str() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        if self.is_str() {
            Some(unsafe { self.str_as_str() })
        } else {
            None
        }
    }

    /// Fast `bytes` slice extraction across both inline `Opaque::SmallBytes`
    /// (`2..=31` B) and heap `Opaque::Bytes(Rc<Vec<u8>>)` (#4206).
    #[inline]
    pub fn as_bytes(&self) -> Option<&[u8]> {
        debug_assert!(
            !self.is_unset(),
            "Value::as_bytes() called on an uninitialised register slot (Value::unset()). \
             A CheckLocal instruction is missing for this read."
        );
        if top16(self.0) != TAG_OPAQUE {
            return None;
        }
        match unsafe { &*self.opaque_ptr() } {
            Opaque::SmallBytes { len, bytes } => Some(&bytes[..*len as usize]),
            Opaque::Bytes(rc) => Some(rc.as_slice()),
            _ => None,
        }
    }

    /// Return an `Rc<Vec<u8>>` for an exact `bytes` value, sharing the existing
    /// `Rc` for `>= 32`-byte heap buffers and materializing an `Rc<Vec<u8>>`
    /// for inline `Opaque::SmallBytes` (`2..=31` B) (#4206).
    #[inline]
    pub fn as_bytes_rc(&self) -> Option<Rc<Vec<u8>>> {
        if top16(self.0) != TAG_OPAQUE {
            return None;
        }
        match unsafe { &*self.opaque_ptr() } {
            Opaque::Bytes(rc) => Some(Rc::clone(rc)),
            Opaque::SmallBytes { len, bytes } => Some(Rc::new(bytes[..*len as usize].to_vec())),
            _ => None,
        }
    }
}
