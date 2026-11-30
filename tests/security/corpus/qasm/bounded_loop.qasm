OPENQASM 3.0;
include "stdgates.inc";
qubit[4] q;
bit[4] c;
for i in [0:3] {
  h q[i];
}
c = measure q;
