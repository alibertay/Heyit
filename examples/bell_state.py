from heyit import Circuit

state = Circuit(2).h(0).cx(0, 1).statevector()
assert abs(state[0] - 2**-0.5) < 1e-12 and state[0] == state[3]
print(state)
