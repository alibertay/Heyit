from heyit import Circuit, Policy, QrtError, Runtime

runtime = Runtime.local()
assert runtime.backends()
print(runtime.backends())
try:
    runtime.plan(Circuit(1).h(0).measure_all(), shots=8, policy=Policy(backend="missing-backend"))
except QrtError as error:
    print(error)
else:
    raise AssertionError("unexpected backend accepted")
