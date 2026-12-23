from heyit import Circuit, Runtime

plan = Runtime.local().plan(Circuit(2).h(0).cx(0, 1).measure_all(), shots=128, seed=11)
assert plan["plan_hash"]
print(plan["explanation"])
