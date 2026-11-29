OPENQASM 3.0;
include "stdgates.inc";
qubit[3] q;
bit[3] c;
// Prepare q0 in Ry(0.7)|0>, then teleport it to q2 using a Bell pair q1-q2.
ry(0.7) q[0];
h q[1];
cx q[1], q[2];
cx q[0], q[1];
h q[0];
c[0] = measure q[0];
c[1] = measure q[1];
if (c[1] == 1) x q[2];
if (c[0] == 1) z q[2];
c[2] = measure q[2];
