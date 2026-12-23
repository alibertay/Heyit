from math import pi, sin

from heyit import Circuit

for theta in (0, pi / 4, pi / 2, pi):
    probability = abs(Circuit(1).ry(0, theta).statevector()[1]) ** 2
    assert abs(probability - sin(theta / 2) ** 2) < 1e-12
    print(theta, probability)
