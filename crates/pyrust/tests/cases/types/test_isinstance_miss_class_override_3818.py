# Regression test for issue #3818: isinstance miss-tail guard must only fall
# back to dynamic `__class__` lookup when the class defines a custom
# `__getattribute__` (not `object.__getattribute__`) or a `__class__` override.

import unittest.mock


class Base:
    pass


class Child(Base):
    pass


class Other:
    pass


# 1. Plain user-class hit / miss (must not invoke generic __class__ fallback)
d = Child()
print("plain_hit_exact:", isinstance(d, Child))
print("plain_hit_base:", isinstance(d, Base))
print("plain_hit_object:", isinstance(d, object))
print("plain_miss_int:", isinstance(d, int))
print("plain_miss_other:", isinstance(d, Other))

# 2. __getattr__ is never reached for __class__ on plain instances
getattr_calls = []


class WithGetAttr:
    def __getattr__(self, name):
        getattr_calls.append(name)
        if name == "__class__":
            return Child
        raise AttributeError(name)


wg = WithGetAttr()
print("with_getattr_miss_child:", isinstance(wg, Child))
print("with_getattr_miss_int:", isinstance(wg, int))
print("with_getattr_calls:", getattr_calls)

# 3. Instance-dict "__class__" cannot shadow object.__class__ data descriptor
plain = Other()
plain.__dict__["__class__"] = Child
print("inst_dict_class_miss:", isinstance(plain, Child))
print("inst_dict_class_hit:", isinstance(plain, Other))


# 4. Class with __class__ @property returning another class (resolved via issubclass)
class PropProxy:
    @property
    def __class__(self):
        return Child


pp = PropProxy()
print("prop_hit_own:", isinstance(pp, PropProxy))
print("prop_hit_target:", isinstance(pp, Child))
print("prop_hit_base:", isinstance(pp, Base))
print("prop_miss_other:", isinstance(pp, Other))
print("prop_miss_int:", isinstance(pp, int))


# 5. Class with custom data descriptor for __class__
class ClassDescriptor:
    def __get__(self, obj, owner=None):
        if obj is None:
            return self
        return Child

    def __set__(self, obj, value):
        pass


class DescProxy:
    __class__ = ClassDescriptor()


dp = DescProxy()
print("desc_hit_target:", isinstance(dp, Child))
print("desc_hit_base:", isinstance(dp, Base))
print("desc_miss_other:", isinstance(dp, Other))


# 6. Custom __getattribute__ returning forged __class__ (direct & inherited)
class GetAttrProxy:
    def __getattribute__(self, name):
        if name == "__class__":
            return Child
        return object.__getattribute__(self, name)


class GetAttrProxySub(GetAttrProxy):
    pass


gp = GetAttrProxy()
print("getattribute_hit_own:", isinstance(gp, GetAttrProxy))
print("getattribute_hit_target:", isinstance(gp, Child))
print("getattribute_hit_base:", isinstance(gp, Base))
print("getattribute_miss_other:", isinstance(gp, Other))
print("getattribute_miss_int:", isinstance(gp, int))

gps = GetAttrProxySub()
print("getattribute_sub_hit_base:", isinstance(gps, Base))
print("getattribute_sub_miss_other:", isinstance(gps, Other))


# 6b. Custom __getattribute__ raising AttributeError -> falls through to __getattr__
class FallbackProxy:
    def __getattribute__(self, name):
        if name == "__class__":
            raise AttributeError(name)
        return object.__getattribute__(self, name)

    def __getattr__(self, name):
        if name == "__class__":
            return Child
        raise AttributeError(name)


fp = FallbackProxy()
print("getattribute_fallback_hit:", isinstance(fp, Base))
print("getattribute_fallback_miss:", isinstance(fp, Other))


# 6c. Custom __getattribute__ returning a non-class for __class__
class BadClassProxy:
    def __getattribute__(self, name):
        if name == "__class__":
            return 123
        return object.__getattribute__(self, name)


bp = BadClassProxy()
print("bad_class_miss_other:", isinstance(bp, Other))
print("bad_class_hit_own:", isinstance(bp, BadClassProxy))


# 7. unittest.mock.Mock(spec=...)
m_child = unittest.mock.Mock(spec=Child)
print("mock_child_hit_child:", isinstance(m_child, Child))
print("mock_child_hit_base:", isinstance(m_child, Base))
print("mock_child_miss_other:", isinstance(m_child, Other))
print("mock_child_miss_int:", isinstance(m_child, int))

m_base = unittest.mock.Mock(spec=Base)
print("mock_base_hit_base:", isinstance(m_base, Base))
print("mock_base_miss_child:", isinstance(m_base, Child))


# 8. Mixed hit/miss tuple classinfo (and nested tuples / unions)
print("tuple_plain_hit_tail:", isinstance(d, (int, Other, Base)))
print("tuple_plain_hit_mid:", isinstance(d, (Other, Child, str)))
print("tuple_plain_miss:", isinstance(d, (int, str, Other)))
print("tuple_plain_nested_hit:", isinstance(d, ((int, Other), (str, Base))))
print("tuple_plain_nested_miss:", isinstance(d, ((int, Other), (str, float))))
print("union_plain_hit:", isinstance(d, int | Base))
print("union_plain_miss:", isinstance(d, int | Other))

print("tuple_prop_hit:", isinstance(pp, (int, Other, Base)))
print("tuple_prop_miss:", isinstance(pp, (int, Other)))
print("tuple_getattribute_hit:", isinstance(gp, (Other, str, Base)))
print("tuple_getattribute_miss:", isinstance(gp, (Other, str)))
print("tuple_mock_hit:", isinstance(m_child, (int, Other, Base)))
print("tuple_mock_miss:", isinstance(m_child, (int, Other)))


# 9. Runtime mutation invalidation: adding/removing __getattribute__ on an
# ancestor class or leaf class after repeated cached misses
class MutBase:
    pass


class MutSub(MutBase):
    pass


ms = MutSub()
# Warm the miss-tail cache
for _ in range(5):
    assert not isinstance(ms, Base)
print("mut_initial_miss:", isinstance(ms, Base))


def custom_ga(self, name):
    if name == "__class__":
        return Child
    return object.__getattribute__(self, name)


# Attach custom __getattribute__ to ancestor class at runtime
MutBase.__getattribute__ = custom_ga
print("mut_base_ga_hit:", isinstance(ms, Base))
print("mut_base_ga_hit_child:", isinstance(ms, Child))
print("mut_base_ga_miss_other:", isinstance(ms, Other))

# Delete ancestor __getattribute__ -> reverts to plain miss
del MutBase.__getattribute__
print("mut_base_ga_deleted_miss:", isinstance(ms, Base))

# Attach custom __getattribute__ to leaf class at runtime
MutSub.__getattribute__ = custom_ga
print("mut_sub_ga_hit:", isinstance(ms, Base))
print("mut_sub_ga_miss_other:", isinstance(ms, Other))

# Remove custom __getattribute__ -> reverts to plain miss
del MutSub.__getattribute__
print("mut_sub_ga_deleted_miss:", isinstance(ms, Base))

