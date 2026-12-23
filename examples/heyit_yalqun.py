"""Optional integration. Install both candidates and NumPy."""
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np
from heyit import Circuit
from yalqun import Database

SCHEMA = """table R {
   stored state: statevector<2>
   stored conditional value: i64 {
       when q[0] == 0 => 10
       when q[0] == 1 => 20
   }
   virtual conditional other: i64 explicit {
       when |00> => 10
       when |01> => 10
       when |10> => 20
       when |11> => 20
   }
}
query add(v:statevector<2>) => R.insert(state:v)
query replace(id:rid,v:statevector<2>) => R(id).update(state:v)
query read() => R when true select @rid,value,other
query remove(id:rid) => R(id).delete()
"""
reference = np.array([1, 0, 0, 1], dtype=np.complex128) / np.sqrt(2)
bell = Circuit(2).h(0).cx(0, 1)
vector = np.asarray(bell.statevector(), dtype=np.complex128)
np.testing.assert_allclose(vector, reference, atol=1e-14)
weights = np.abs(reference) ** 2

with TemporaryDirectory(prefix="Bell ölçüm ") as folder:
    path = Path(folder) / "results.ydb"
    with Database.open(path) as db:
        db.register(SCHEMA)
        with db.transaction("global"):
            rid = db.execute_in("global", "add", v=vector)
        vector[:] = 0  # Storage must own the inserted state.
        del vector, bell
        for index, probability in enumerate(weights):
            actual = db.probability(rid, "state", [0, 1], "Z", index)
            np.testing.assert_allclose(actual, probability, atol=1e-12)
        value = db.expected_value("read", rid, "state", "value")
        np.testing.assert_allclose(value, weights @ [10, 20, 10, 20])
        # An asymmetric probe detects reversed qubit order, unlike Bell alone.
        probe = np.asarray(Circuit(2).x(0).statevector(), dtype=np.complex128)
        np.testing.assert_allclose(probe, [0, 1, 0, 0])
        other = db.execute_in("global", "add", v=probe)
        assert db.probability(other, "state", [0], "Z", 1) == 1
        db.execute_in("global", "replace", id=other, v=reference)

    with Database.open(path) as db:
        assert db.execute_in("11", "read")[0]["value"] == 20
        for row in (rid, other):
            np.testing.assert_allclose(db.expected_value("read", row, "state", "value"), 15)
        print("Reopened both states. Conditional mean = 15.")
