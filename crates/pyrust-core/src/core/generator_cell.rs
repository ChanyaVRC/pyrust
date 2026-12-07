// Storage behind `ValueKind::Generator`: the object's immutable Python type
// tag and its Python-visible display names, kept *outside* the type-erased
// execution state so that classification never has to borrow a frame that is
// currently running (issue #2978).

/// Which Python type a generator-tagged value presents as.
///
/// Fixed when the object is created and never mutated, so `type()`,
/// `isinstance`, `repr()`, `dir()` and the copy-refusal noun can all be
/// answered while the object's body is executing — the point at which its
/// state cell is mutably checked out and unreadable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GeneratorKind {
    /// A built-in iterator (`map`, `zip`, `range_iterator`, a provider
    /// iterator, …).  These release the state cell before running any user
    /// code, so their finer-grained type name is still read from the concrete
    /// state itself rather than from this tag.
    Iterator,
    /// A `def` body containing `yield`.
    Generator,
    /// An `async def` body without `yield`.
    Coroutine,
    /// An `async def` body containing `yield`.
    AsyncGenerator,
}

impl GeneratorKind {
    /// The CPython type name for a Python frame object.
    ///
    /// `None` for [`GeneratorKind::Iterator`], which covers many concrete
    /// built-in iterator types that share no single name.
    pub fn frame_type_name(self) -> Option<&'static str> {
        match self {
            GeneratorKind::Iterator => None,
            GeneratorKind::Generator => Some("generator"),
            GeneratorKind::Coroutine => Some("coroutine"),
            GeneratorKind::AsyncGenerator => Some("async_generator"),
        }
    }
}

/// The writable `__name__` / `__qualname__` pair of a generator frame object.
///
/// Separate from the frame's compile-time `fn_name` / `qualname` (which back
/// tracebacks and `co_name` / `co_qualname`, and which CPython does not let a
/// `g.__name__ = …` assignment change).
pub struct GeneratorNames {
    pub name: std::sync::Arc<str>,
    pub qualname: std::sync::Arc<str>,
    /// Captured `(filename, lineno, funcname)` frame tuple for `coro.cr_origin`
    /// when `sys.set_coroutine_origin_tracking_depth(depth > 0)` was active at
    /// coroutine creation time, or `None` otherwise (issue #3959).
    pub cr_origin: Option<Value>,
}

/// The allocation a `ValueKind::Generator` value points at.
///
/// [`Deref`](std::ops::Deref)s to the state cell so the existing
/// `state_rc.borrow()` / `try_borrow_mut()` call sites keep working unchanged;
/// the tag and the names are reached through the accessors and are readable
/// even while that cell is checked out.
/// The execution state stays first in the allocation: every resume and every
/// iterator step reads its borrow flag and box pointer, and keeping them at
/// offset 0 leaves that pair on the cache line the `Rc` header already pulled
/// in.  Trailing the cold identity fields behind it measured ~2% on a
/// generator-expression drive.
#[repr(C)]
pub struct GeneratorCell {
    state: RefCell<Box<dyn Any>>,
    kind: GeneratorKind,
    /// Whether a plain generator may participate in the legacy await
    /// protocol (`types.coroutine`).  Fixed when the activation is created,
    /// just like `kind`, so it remains readable while the frame is running.
    iterable_coroutine: bool,
    /// GC registry back-link (U14b), in the `repr(C)` padding after the two
    /// flag bytes so the allocation does not grow. Only Python frames
    /// (`Value::generator_frame`) are tracked; built-in iterators stay
    /// untracked.
    gc: GcLink,
    /// `None` for built-in iterators, which expose no `__name__`.
    /// Shared with `GeneratorFrame` so the never-awaited coroutine warning
    /// observes runtime `__qualname__` updates without borrowing the execution
    /// state cell (issue #2981).
    names: Option<Rc<RefCell<GeneratorNames>>>,
    /// Originating `UserFunction` for Python frame objects (`gi_code` /
    /// `cr_code` / `ag_code`), kept beside the execution state so code
    /// introspection remains readable while the body runs and after exhaustion
    /// or `close()` (#2980).
    function: Option<Rc<UserFunction>>,
    /// Stable heap address of the boxed `GeneratorFrame` owned by `state`,
    /// used to match a currently-running activation against `vm_frame_views`
    /// without borrowing the checked-out state cell (#2980).
    frame_ptr: Option<std::ptr::NonNull<()>>,
}

impl GeneratorCell {
    /// The immutable Python type tag.
    pub fn kind(&self) -> GeneratorKind {
        self.kind
    }

    /// Whether this activation carries `CO_ITERABLE_COROUTINE` semantics.
    pub fn is_iterable_coroutine(&self) -> bool {
        self.iterable_coroutine
    }

    /// Originating `UserFunction` for a generator / coroutine / async generator.
    pub fn function(&self) -> Option<&Rc<UserFunction>> {
        self.function.as_ref()
    }

    /// Stable heap address of the boxed `GeneratorFrame` payload, if any.
    pub fn frame_ptr(&self) -> Option<std::ptr::NonNull<()>> {
        self.frame_ptr
    }

    /// The Python-visible `__name__`, or `None` for a built-in iterator.
    pub fn name(&self) -> Option<std::sync::Arc<str>> {
        self.names.as_ref().map(|n| n.borrow().name.clone())
    }

    /// The Python-visible `__qualname__`, or `None` for a built-in iterator.
    pub fn qualname(&self) -> Option<std::sync::Arc<str>> {
        self.names.as_ref().map(|n| n.borrow().qualname.clone())
    }

    /// Overwrite `__name__`.  No-op on a built-in iterator, which has none.
    pub fn set_name(&self, value: &str) {
        if let Some(names) = self.names.as_ref() {
            names.borrow_mut().name = std::sync::Arc::from(value);
        }
    }

    /// Overwrite `__qualname__`.  No-op on a built-in iterator.
    pub fn set_qualname(&self, value: &str) {
        if let Some(names) = self.names.as_ref() {
            names.borrow_mut().qualname = std::sync::Arc::from(value);
        }
    }

    /// Captured `cr_origin` tuple when coroutine origin tracking was enabled
    /// at coroutine creation time, or `None` otherwise.
    pub fn cr_origin(&self) -> Option<Value> {
        self.names
            .as_ref()
            .and_then(|n| n.borrow().cr_origin.clone())
    }
}

impl std::ops::Deref for GeneratorCell {
    type Target = RefCell<Box<dyn Any>>;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
