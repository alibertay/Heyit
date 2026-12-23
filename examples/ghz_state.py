from heyit import Circuit, Runtime

ghz = Circuit(3).h(0).cx(0, 1).cx(1, 2)
counts = Runtime.local().sample(ghz.measure_all(), shots=512, seed=7).counts
assert set(counts) == {"000", "111"}
print(counts)
