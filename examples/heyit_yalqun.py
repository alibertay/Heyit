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


# The imaginary GHZ component and the sign of the second record have
# identical Z probabilities. Compare amplitudes after reopening as well.
ghz = Circuit(3).h(0).cx(0, 1).cx(1, 2)
cases = [
    (ghz.s(2), [1, 0, 0, 0, 0, 0, 0, 1j]),
    (ghz.z(1), [1, 0, 0, 0, 0, 0, 0, -1]),
    (Circuit(3).x(2).h(0).s(0), [0, 0, 0, 0, 1, 1j, 0, 0]),
]
schema3 = """table R {
    stored state: statevector<3>
    stored conditional value: i64 {
        when q[2] == 0 => 10
        when q[2] == 1 => 20
    }
}
query add(v:statevector<3>) => R.insert(state:v)
query read() => R when true select @rid,value
"""
with TemporaryDirectory() as folder:
    path = Path(folder) / "phase.ydb"
    expected = {}
    with Database.open(path) as db:
        db.register(schema3)
        for circuit, amplitudes in cases:
            reference = np.array(amplitudes, np.complex128) / np.sqrt(2)
            vector = np.asarray(circuit.statevector(), dtype=np.complex128)
            np.testing.assert_allclose(vector, reference, atol=1e-14)
            row = db.execute_in("global", "add", v=vector)
            expected[row] = reference
            vector[:] = 0

    assert len(expected) == 3
    with Database.open(path) as db:
        for row, reference in expected.items():
            np.testing.assert_allclose(db.state(row, "state"), reference, atol=1e-14)
            weights = np.abs(reference) ** 2
            for axis in range(3):
                probability = weights[(np.arange(8) >> axis) & 1 == 1].sum()
                actual = db.probability(row, "state", [axis], "Z", 1)
                np.testing.assert_allclose(actual, probability, atol=1e-12)
            mean = db.expected_value("read", row, "state", "value")
            np.testing.assert_allclose(mean, weights @ ([10] * 4 + [20] * 4))
        assert [r["value"] for r in db.execute_in("100", "read")] == [20] * 3
        print("GHZ phases, qubit ordering and three persistent records verified.")
