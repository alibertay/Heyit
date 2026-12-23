from heyit import Circuit, Runtime

counts = Runtime.local().sample(Circuit(1).x(0).measure_all(), shots=32).counts
assert counts == {"1": 32}
print(counts)
