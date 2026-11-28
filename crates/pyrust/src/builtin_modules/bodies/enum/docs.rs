// Docstrings of the `enum` classes, generated from CPython 3.12.3's
// `Lib/enum.py` (`json.dumps(cls.__doc__)`).

const ENUM_TYPE_DOC: &str = "\n    Metaclass for Enum\n    ";

const ENUM_DICT_DOC: &str = "\n    Track enum member order and ensure member names are not reused.\n\n    EnumType will use the names found in self._member_names as the\n    enumeration member names.\n    ";

const ENUM_DOC: &str = "\n    Create a collection of name/value pairs.\n\n    Example enumeration:\n\n    >>> class Color(Enum):\n    ...     RED = 1\n    ...     BLUE = 2\n    ...     GREEN = 3\n\n    Access them by:\n\n    - attribute access:\n\n      >>> Color.RED\n      <Color.RED: 1>\n\n    - value lookup:\n\n      >>> Color(1)\n      <Color.RED: 1>\n\n    - name lookup:\n\n      >>> Color['RED']\n      <Color.RED: 1>\n\n    Enumerations can be iterated over, and know how many members they have:\n\n    >>> len(Color)\n    3\n\n    >>> list(Color)\n    [<Color.RED: 1>, <Color.BLUE: 2>, <Color.GREEN: 3>]\n\n    Methods can be added to enumerations, and members can have their own\n    attributes -- see the documentation for details.\n    ";

const REPR_ENUM_DOC: &str =
    "\n    Only changes the repr(), leaving str() and format() to the mixed-in type.\n    ";

const INT_ENUM_DOC: &str = "\n    Enum where members are also (and must be) ints\n    ";

const STR_ENUM_DOC: &str = "\n    Enum where members are also (and must be) strings\n    ";

const FLAG_BOUNDARY_DOC: &str = "\n    control how out of range values are handled\n    \"strict\" -> error is raised             [default for Flag]\n    \"conform\" -> extra bits are discarded\n    \"eject\" -> lose flag status\n    \"keep\" -> keep flag status and all bits [default for IntFlag]\n    ";

const FLAG_DOC: &str = "\n    Support for flags\n    ";

const INT_FLAG_DOC: &str = "\n    Support for integer-based Flags\n    ";

const ENUM_CHECK_DOC: &str = "\n    various conditions to check an enumeration for\n    ";

const NONMEMBER_DOC: &str =
    "\n    Protects item from becoming an Enum member during class creation.\n    ";

const MEMBER_DOC: &str = "\n    Forces item to become an Enum member during class creation.\n    ";

const AUTO_DOC: &str =
    "\n    Instances are replaced with an appropriate value in Enum class suites.\n    ";

const PROPERTY_DOC: &str = "\n    This is a descriptor, used to define attributes that act differently\n    when accessed through an enum member and through an enum class.\n    Instance access is the same as property(), but access to an attribute\n    through the enum class will instead look in the class' _member_map_ for\n    a corresponding enum member.\n    ";

const PROTO_MEMBER_DOC: &str =
    "\n    intermediate step for enum members between class execution and final creation\n    ";

const VERIFY_DOC: &str =
    "\n    Check an enumeration for various constraints. (see EnumCheck)\n    ";

const ENUM_NAME_DOC: &str = "The name of the Enum member.";

const ENUM_VALUE_DOC: &str = "The value of the Enum member.";
