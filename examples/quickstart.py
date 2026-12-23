from heyit import Circuit, Runtime

bell = Circuit(2).h(0).cx(0, 1)
counts = Runtime.local().sample(bell.measure_all(), shots=256, seed=42).counts
assert set(counts) == {"00", "11"}
print(counts)
