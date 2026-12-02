//! CPython 3.12.3 docstrings of the native `unittest.mock` classes and callables.
//!
//! Generated from `Lib/unittest/mock.py` (class `__doc__`s and the `__doc__` of
//! every documented function, method and property getter).

pub(super) const DOC_NONCALLABLEMOCK: Option<&str> = Some("A non-callable version of `Mock`");
pub(super) const DOC_CALLABLEMIXIN: Option<&str> = None;
pub(super) const DOC_MOCK: Option<&str> = Some(
    "\n    Create a new `Mock` object. `Mock` takes several optional arguments\n    that specify the behaviour of the Mock object:\n\n    * `spec`: This can be either a list of strings or an existing object (a\n      class or instance) that acts as the specification for the mock object. If\n      you pass in an object then a list of strings is formed by calling dir on\n      the object (excluding unsupported magic attributes and methods). Accessing\n      any attribute not in this list will raise an `AttributeError`.\n\n      If `spec` is an object (rather than a list of strings) then\n      `mock.__class__` returns the class of the spec object. This allows mocks\n      to pass `isinstance` tests.\n\n    * `spec_set`: A stricter variant of `spec`. If used, attempting to *set*\n      or get an attribute on the mock that isn't on the object passed as\n      `spec_set` will raise an `AttributeError`.\n\n    * `side_effect`: A function to be called whenever the Mock is called. See\n      the `side_effect` attribute. Useful for raising exceptions or\n      dynamically changing return values. The function is called with the same\n      arguments as the mock, and unless it returns `DEFAULT`, the return\n      value of this function is used as the return value.\n\n      If `side_effect` is an iterable then each call to the mock will return\n      the next value from the iterable. If any of the members of the iterable\n      are exceptions they will be raised instead of returned.\n\n    * `return_value`: The value returned when the mock is called. By default\n      this is a new Mock (created on first access). See the\n      `return_value` attribute.\n\n    * `unsafe`: By default, accessing any attribute whose name starts with\n      *assert*, *assret*, *asert*, *aseert*, or *assrt* raises an AttributeError.\n      Additionally, an AttributeError is raised when accessing\n      attributes that match the name of an assertion method without the prefix\n      `assert_`, e.g. accessing `called_once` instead of `assert_called_once`.\n      Passing `unsafe=True` will allow access to these attributes.\n\n    * `wraps`: Item for the mock object to wrap. If `wraps` is not None then\n      calling the Mock will pass the call through to the wrapped object\n      (returning the real result). Attribute access on the mock will return a\n      Mock object that wraps the corresponding attribute of the wrapped object\n      (so attempting to access an attribute that doesn't exist will raise an\n      `AttributeError`).\n\n      If the mock has an explicit `return_value` set then calls are not passed\n      to the wrapped object and the `return_value` is returned instead.\n\n    * `name`: If the mock has a name then it will be used in the repr of the\n      mock. This can be useful for debugging. The name is propagated to child\n      mocks.\n\n    Mocks can also be called with arbitrary keyword arguments. These will be\n    used to set attributes on the mock after it is created.\n    ",
);
pub(super) const DOC_MAGICMIXIN: Option<&str> = None;
pub(super) const DOC_NONCALLABLEMAGICMOCK: Option<&str> =
    Some("A version of `MagicMock` that isn't callable.");
pub(super) const DOC_ASYNCMAGICMIXIN: Option<&str> = None;
pub(super) const DOC_MAGICMOCK: Option<&str> = Some(
    "\n    MagicMock is a subclass of Mock with default implementations\n    of most of the magic methods. You can use MagicMock without having to\n    configure the magic methods yourself.\n\n    If you use the `spec` or `spec_set` arguments then *only* magic\n    methods that exist in the spec will be created.\n\n    Attributes and the return value of a `MagicMock` will also be `MagicMocks`.\n    ",
);
pub(super) const DOC_MAGICPROXY: Option<&str> = None;
pub(super) const DOC_ASYNCMOCKMIXIN: Option<&str> = None;
pub(super) const DOC_ASYNCMOCK: Option<&str> = Some(
    "\n    Enhance :class:`Mock` with features allowing to mock\n    an async function.\n\n    The :class:`AsyncMock` object will behave so the object is\n    recognized as an async function, and the result of a call is an awaitable:\n\n    >>> mock = AsyncMock()\n    >>> iscoroutinefunction(mock)\n    True\n    >>> inspect.isawaitable(mock())\n    True\n\n\n    The result of ``mock()`` is an async function which will have the outcome\n    of ``side_effect`` or ``return_value``:\n\n    - if ``side_effect`` is a function, the async function will return the\n      result of that function,\n    - if ``side_effect`` is an exception, the async function will raise the\n      exception,\n    - if ``side_effect`` is an iterable, the async function will return the\n      next value of the iterable, however, if the sequence of result is\n      exhausted, ``StopIteration`` is raised immediately,\n    - if ``side_effect`` is not defined, the async function will return the\n      value defined by ``return_value``, hence, by default, the async function\n      returns a new :class:`AsyncMock` object.\n\n    If the outcome of ``side_effect`` or ``return_value`` is an async function,\n    the mock async function obtained when the mock object is called will be this\n    async function itself (and not an async function returning an async\n    function).\n\n    The test author can also specify a wrapped object with ``wraps``. In this\n    case, the :class:`Mock` object behavior is the same as with an\n    :class:`.Mock` object: the wrapped object may have methods\n    defined as async function functions.\n\n    Based on Martin Richard's asynctest project.\n    ",
);
pub(super) const DOC_PROPERTYMOCK: Option<&str> = Some(
    "\n    A mock intended to be used as a property, or other descriptor, on a class.\n    `PropertyMock` provides `__get__` and `__set__` methods so you can specify\n    a return value when it is fetched.\n\n    Fetching a `PropertyMock` instance from an object calls the mock, with\n    no args. Setting it calls the mock with the value being set.\n    ",
);
pub(super) const DOC_PATCH: Option<&str> = None;
pub(super) const DOC_PATCH_DICT: Option<&str> = Some(
    "\n    Patch a dictionary, or dictionary like object, and restore the dictionary\n    to its original state after the test.\n\n    `in_dict` can be a dictionary or a mapping like container. If it is a\n    mapping then it must at least support getting, setting and deleting items\n    plus iterating over keys.\n\n    `in_dict` can also be a string specifying the name of the dictionary, which\n    will then be fetched by importing it.\n\n    `values` can be a dictionary of values to set in the dictionary. `values`\n    can also be an iterable of `(key, value)` pairs.\n\n    If `clear` is True then the dictionary will be cleared before the new\n    values are set.\n\n    `patch.dict` can also be called with arbitrary keyword arguments to set\n    values in the dictionary::\n\n        with patch.dict('sys.modules', mymodule=Mock(), other_module=Mock()):\n            ...\n\n    `patch.dict` can be used as a context manager, decorator or class\n    decorator. When used as a class decorator `patch.dict` honours\n    `patch.TEST_PREFIX` for choosing which methods to wrap.\n    ",
);
pub(super) const DOC_CALL: Option<&str> = Some(
    "\n    A tuple for holding the results of a call to a mock, either in the form\n    `(args, kwargs)` or `(name, args, kwargs)`.\n\n    If args or kwargs are empty then a call tuple will compare equal to\n    a tuple without those values. This makes comparisons less verbose::\n\n        _Call(('name', (), {})) == ('name',)\n        _Call(('name', (1,), {})) == ('name', (1,))\n        _Call(((), {'a': 'b'})) == ({'a': 'b'},)\n\n    The `_Call` object provides a useful shortcut for comparing with call::\n\n        _Call(((1, 2), {'a': 3})) == call(1, 2, a=3)\n        _Call(('foo', (1, 2), {'a': 3})) == call.foo(1, 2, a=3)\n\n    If the _Call has no name then it will match any name.\n    ",
);
pub(super) const DOC_CALLLIST: Option<&str> = None;
pub(super) const DOC_ANY: Option<&str> = Some("A helper object that compares equal to everything.");
pub(super) const DOC_ANYCOMPARER: Option<&str> = Some(
    "A list which checks if it contains a call which may have an\n    argument of ANY, flipping the components of item and self from\n    their traditional locations so that ANY is guaranteed to be on\n    the left.",
);
pub(super) const DOC_SENTINELOBJECT: Option<&str> = Some("A unique, named, sentinel object.");
pub(super) const DOC_SENTINEL: Option<&str> =
    Some("Access attributes to return a named object, usable as a sentinel.");
pub(super) const DOC_SPECSTATE: Option<&str> = None;
pub(super) const DOC_MOCKITER: Option<&str> = None;
pub(super) const DOC_ASYNCITERATOR: Option<&str> =
    Some("\n    Wraps an iterator in an asynchronous iterator.\n    ");
pub(super) const DOC_BASE: Option<&str> = None;
pub(super) const DOC_INVALIDSPECERROR: Option<&str> =
    Some("Indicates that an invalid value was used as a mock spec.");

/// Docstring of a native `unittest.mock` callable, by registry key.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("unittest.mock.")?;
    let doc = match name {
        "NonCallableMock.attach_mock" => {
            "\n        Attach a mock as an attribute of this one, replacing its name and\n        parent. Calls to the attached mock will be recorded in the\n        `method_calls` and `mock_calls` attributes of this one."
        }
        "NonCallableMock.mock_add_spec" => {
            "Add a spec to a mock. `spec` can either be an object or a\n        list of strings. Only attributes on the `spec` can be fetched as\n        attributes from the mock.\n\n        If `spec_set` is True then only attributes on the spec can be set."
        }
        "NonCallableMock.reset_mock" => "Restore the mock object to its initial state.",
        "NonCallableMock.configure_mock" => {
            "Set attributes on the mock through keyword arguments.\n\n        Attributes plus return values and side effects can be set on child\n        mocks using standard dot notation and unpacking a dictionary in the\n        method call:\n\n        >>> attrs = {'method.return_value': 3, 'other.side_effect': KeyError}\n        >>> mock.configure_mock(**attrs)"
        }
        "NonCallableMock.__dir__" => "Filter the output of `dir(mock)` to only useful members.",
        "NonCallableMock._get_call_signature_from_name" => {
            "\n        * If call objects are asserted against a method/function like obj.meth1\n        then there could be no name for the call object to lookup. Hence just\n        return the spec_signature of the method/function being asserted against.\n        * If the name is not empty then remove () and split by '.' to get\n        list of names to iterate through the children until a potential\n        match is found. A child mock is created only during attribute access\n        so if we get a _SpecState then no attributes of the spec were accessed\n        and can be safely exited.\n        "
        }
        "NonCallableMock._call_matcher" => {
            "\n        Given a call (or simply an (args, kwargs) tuple), return a\n        comparison key suitable for matching with other calls.\n        This is a best effort method which relies on the spec's signature,\n        if available, or falls back on the arguments themselves.\n        "
        }
        "NonCallableMock.assert_not_called" => "assert that the mock was never called.\n        ",
        "NonCallableMock.assert_called" => {
            "assert that the mock was called at least once\n        "
        }
        "NonCallableMock.assert_called_once" => {
            "assert that the mock was called only once.\n        "
        }
        "NonCallableMock.assert_called_with" => {
            "assert that the last call was made with the specified arguments.\n\n        Raises an AssertionError if the args and keyword args passed in are\n        different to the last call to the mock."
        }
        "NonCallableMock.assert_called_once_with" => {
            "assert that the mock was called exactly once and that that call was\n        with the specified arguments."
        }
        "NonCallableMock.assert_has_calls" => {
            "assert the mock has been called with the specified calls.\n        The `mock_calls` list is checked for the calls.\n\n        If `any_order` is False (the default) then the calls must be\n        sequential. There can be extra calls before or after the\n        specified calls.\n\n        If `any_order` is True then the calls can be in any order, but\n        they must all appear in `mock_calls`."
        }
        "NonCallableMock.assert_any_call" => {
            "assert the mock has been called with the specified arguments.\n\n        The assert passes if the mock has *ever* been called, unlike\n        `assert_called_with` and `assert_called_once_with` that only pass if\n        the call is the most recent one."
        }
        "NonCallableMock._get_child_mock" => {
            "Create the child mocks for attributes and return value.\n        By default child mocks will be the same type as the parent.\n        Subclasses of Mock may want to override this to customize the way\n        child mocks are made.\n\n        For non-callable mocks the callable variant will be used (rather than\n        any custom subclass)."
        }
        "NonCallableMock._calls_repr" => {
            "Renders self.mock_calls as a string.\n\n        Example: \"\nCalls: [call(1), call(2)].\"\n\n        If self.mock_calls is empty, an empty string is returned. The\n        output will be truncated if very long.\n        "
        }
        "NonCallableMagicMock.mock_add_spec" => {
            "Add a spec to a mock. `spec` can either be an object or a\n        list of strings. Only attributes on the `spec` can be fetched as\n        attributes from the mock.\n\n        If `spec_set` is True then only attributes on the spec can be set."
        }
        "MagicMock.mock_add_spec" => {
            "Add a spec to a mock. `spec` can either be an object or a\n        list of strings. Only attributes on the `spec` can be fetched as\n        attributes from the mock.\n\n        If `spec_set` is True then only attributes on the spec can be set."
        }
        "AsyncMockMixin.assert_awaited" => {
            "\n        Assert that the mock was awaited at least once.\n        "
        }
        "AsyncMockMixin.assert_awaited_once" => {
            "\n        Assert that the mock was awaited exactly once.\n        "
        }
        "AsyncMockMixin.assert_awaited_with" => {
            "\n        Assert that the last await was with the specified arguments.\n        "
        }
        "AsyncMockMixin.assert_awaited_once_with" => {
            "\n        Assert that the mock was awaited exactly once and with the specified\n        arguments.\n        "
        }
        "AsyncMockMixin.assert_any_await" => {
            "\n        Assert the mock has ever been awaited with the specified arguments.\n        "
        }
        "AsyncMockMixin.assert_has_awaits" => {
            "\n        Assert the mock has been awaited with the specified calls.\n        The :attr:`await_args_list` list is checked for the awaits.\n\n        If `any_order` is False (the default) then the awaits must be\n        sequential. There can be extra calls before or after the\n        specified awaits.\n\n        If `any_order` is True then the awaits can be in any order, but\n        they must all appear in :attr:`await_args_list`.\n        "
        }
        "AsyncMockMixin.assert_not_awaited" => {
            "\n        Assert that the mock was never awaited.\n        "
        }
        "AsyncMockMixin.reset_mock" => "\n        See :func:`.Mock.reset_mock()`\n        ",
        "_patch.__enter__" => "Perform the patch.",
        "_patch.__exit__" => "Undo the patch.",
        "_patch.start" => "Activate a patch, returning any created mock.",
        "_patch.stop" => "Stop an active patch.",
        "_patch_dict.__enter__" => "Patch the dict.",
        "_patch_dict.__exit__" => "Unpatch the dict.",
        "_patch_dict.start" => "Activate a patch, returning any created mock.",
        "_patch_dict.stop" => "Stop an active patch.",
        "_Call.call_list" => {
            "For a call object that represents multiple calls, `call_list`\n        returns a list of all the intermediate calls as well as the\n        final call."
        }
        "create_autospec" => {
            "Create a mock object using another object as a spec. Attributes on the\n    mock will use the corresponding attribute on the `spec` object as their\n    spec.\n\n    Functions or methods being mocked will have their arguments checked\n    to check that they are called with the correct signature.\n\n    If `spec_set` is True then attempting to set attributes that don't exist\n    on the spec object will raise an `AttributeError`.\n\n    If a class is used as a spec then the return value of the mock (the\n    instance of the class) will have the same spec. You can use a class as the\n    spec for an instance object by passing `instance=True`. The returned mock\n    will only be callable if instances of the mock are callable.\n\n    `create_autospec` will raise a `RuntimeError` if passed some common\n    misspellings of the arguments autospec and spec_set. Pass the argument\n    `unsafe` with the value True to disable that check.\n\n    `create_autospec` also takes arbitrary keyword arguments that are passed to\n    the constructor of the created mock."
        }
        "mock_open" => {
            "\n    A helper function to create a mock to replace the use of `open`. It works\n    for `open` called directly or used as a context manager.\n\n    The `mock` argument is the mock object to configure. If `None` (the\n    default) then a `MagicMock` will be created for you, with the API limited\n    to methods or attributes available on standard file handles.\n\n    `read_data` is a string for the `read`, `readline` and `readlines` of the\n    file handle to return.  This is an empty string by default.\n    "
        }
        "seal" => {
            "Disable the automatic generation of child mocks.\n\n    Given an input Mock, seals it to ensure no further mocks will be generated\n    when accessing an attribute that was not already defined.\n\n    The operation recursively seals the mock passed in, meaning that\n    the mock itself, any mocks generated by accessing one of its attributes,\n    and all assigned mocks without a name or spec will be sealed.\n    "
        }
        "patch" => {
            "\n    `patch` acts as a function decorator, class decorator or a context\n    manager. Inside the body of the function or with statement, the `target`\n    is patched with a `new` object. When the function/with statement exits\n    the patch is undone.\n\n    If `new` is omitted, then the target is replaced with an\n    `AsyncMock if the patched object is an async function or a\n    `MagicMock` otherwise. If `patch` is used as a decorator and `new` is\n    omitted, the created mock is passed in as an extra argument to the\n    decorated function. If `patch` is used as a context manager the created\n    mock is returned by the context manager.\n\n    `target` should be a string in the form `'package.module.ClassName'`. The\n    `target` is imported and the specified object replaced with the `new`\n    object, so the `target` must be importable from the environment you are\n    calling `patch` from. The target is imported when the decorated function\n    is executed, not at decoration time.\n\n    The `spec` and `spec_set` keyword arguments are passed to the `MagicMock`\n    if patch is creating one for you.\n\n    In addition you can pass `spec=True` or `spec_set=True`, which causes\n    patch to pass in the object being mocked as the spec/spec_set object.\n\n    `new_callable` allows you to specify a different class, or callable object,\n    that will be called to create the `new` object. By default `AsyncMock` is\n    used for async functions and `MagicMock` for the rest.\n\n    A more powerful form of `spec` is `autospec`. If you set `autospec=True`\n    then the mock will be created with a spec from the object being replaced.\n    All attributes of the mock will also have the spec of the corresponding\n    attribute of the object being replaced. Methods and functions being\n    mocked will have their arguments checked and will raise a `TypeError` if\n    they are called with the wrong signature. For mocks replacing a class,\n    their return value (the 'instance') will have the same spec as the class.\n\n    Instead of `autospec=True` you can pass `autospec=some_object` to use an\n    arbitrary object as the spec instead of the one being replaced.\n\n    By default `patch` will fail to replace attributes that don't exist. If\n    you pass in `create=True`, and the attribute doesn't exist, patch will\n    create the attribute for you when the patched function is called, and\n    delete it again afterwards. This is useful for writing tests against\n    attributes that your production code creates at runtime. It is off by\n    default because it can be dangerous. With it switched on you can write\n    passing tests against APIs that don't actually exist!\n\n    Patch can be used as a `TestCase` class decorator. It works by\n    decorating each test method in the class. This reduces the boilerplate\n    code when your test methods share a common patchings set. `patch` finds\n    tests by looking for method names that start with `patch.TEST_PREFIX`.\n    By default this is `test`, which matches the way `unittest` finds tests.\n    You can specify an alternative prefix by setting `patch.TEST_PREFIX`.\n\n    Patch can be used as a context manager, with the with statement. Here the\n    patching applies to the indented block after the with statement. If you\n    use \"as\" then the patched object will be bound to the name after the\n    \"as\"; very useful if `patch` is creating a mock object for you.\n\n    Patch will raise a `RuntimeError` if passed some common misspellings of\n    the arguments autospec and spec_set. Pass the argument `unsafe` with the\n    value True to disable that check.\n\n    `patch` takes arbitrary keyword arguments. These will be passed to\n    `AsyncMock` if the patched object is asynchronous, to `MagicMock`\n    otherwise or to `new_callable` if specified.\n\n    `patch.dict(...)`, `patch.multiple(...)` and `patch.object(...)` are\n    available for alternate use-cases.\n    "
        }
        "_patch_object" => {
            "\n    patch the named member (`attribute`) on an object (`target`) with a mock\n    object.\n\n    `patch.object` can be used as a decorator, class decorator or a context\n    manager. Arguments `new`, `spec`, `create`, `spec_set`,\n    `autospec` and `new_callable` have the same meaning as for `patch`. Like\n    `patch`, `patch.object` takes arbitrary keyword arguments for configuring\n    the mock object it creates.\n\n    When used as a class decorator `patch.object` honours `patch.TEST_PREFIX`\n    for choosing which methods to wrap.\n    "
        }
        "_patch_multiple" => {
            "Perform multiple patches in a single call. It takes the object to be\n    patched (either as an object or a string to fetch the object by importing)\n    and keyword arguments for the patches::\n\n        with patch.multiple(settings, FIRST_PATCH='one', SECOND_PATCH='two'):\n            ...\n\n    Use `DEFAULT` as the value if you want `patch.multiple` to create\n    mocks for you. In this case the created mocks are passed into a decorated\n    function by keyword, and a dictionary is returned when `patch.multiple` is\n    used as a context manager.\n\n    `patch.multiple` can be used as a decorator, class decorator or a context\n    manager. The arguments `spec`, `spec_set`, `create`,\n    `autospec` and `new_callable` have the same meaning as for `patch`. These\n    arguments will be applied to *all* patches done by `patch.multiple`.\n\n    When used as a class decorator `patch.multiple` honours `patch.TEST_PREFIX`\n    for choosing which methods to wrap.\n    "
        }
        "_patch_stopall" => "Stop all active patches. LIFO to unroll nested patches.",
        "_get_method" => "Turns a callable object (like a mock) into a real function",
        "_must_skip" => {
            "\n    Return whether we should skip the first argument on spec's `entry`\n    attribute.\n    "
        }
        "_get_signature_object" => {
            "\n    Given an arbitrary, possibly callable object, try to create a suitable\n    signature object.\n    Return a (reduced func, signature) tuple, or None.\n    "
        }
        "_instance_callable" => {
            "Given an object, return True if the object is callable.\n    For classes, return True if instances would be callable."
        }
        _ => return None,
    };
    Some(Some(doc))
}
