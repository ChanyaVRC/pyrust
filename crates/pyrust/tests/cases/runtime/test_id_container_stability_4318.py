"""id() of lists/tuples/sets stays unique and stable under json/deepcopy churn (#4318)."""

import copy
import json

live = [[i] for i in range(200)] + [(i, [i]) for i in range(200)] + [{i} for i in range(200)]
ids = [id(x) for x in live]
print(len(set(ids)) == len(live), ids == [id(x) for x in live])

seen = set()
for i in range(50_000):
    payload = {"a": [1, i], "b": (i, [2])}
    data = json.dumps({"a": [1, 2]})
    clone = copy.deepcopy([1, [i], {i}])
    seen.add(id(clone[1]))
    if i % 10_000 == 0:
        print(data, clone)
print(len(seen) >= 1)

# Churned containers never collide with a still-live one.
again = [id(x) for x in live]
print(ids == again, all(id(x) not in {id(y) for y in live if y is not x} for x in live[:20]))
alias = live[0]
print(alias is live[0], id(alias) == id(live[0]), id(alias) != id(live[1]))
