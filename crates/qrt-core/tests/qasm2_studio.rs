use qrt_core::{
    hash_circuit,
    qasm::{export_qasm2, parse_qasm2},
    Limits,
};
#[test]
fn two_dialect() {
    let l = Limits::default();
    let s="OPENQASM 2.0; include \"qelib1.inc\"; qreg a[1]; qreg b[1]; gate custom(t) u,v { ry(t) u; cx u,v; } custom(pi/3) a[0],b[0];";
    for source in [
        s,
        "OPENQASM 2.0; qreg a[2]; creg c[2]; barrier a; reset a[0]; measure a -> c;",
    ] {
        let c = parse_qasm2(source, &l).unwrap();
        assert_eq!(
            hash_circuit(&c),
            hash_circuit(&parse_qasm2(&export_qasm2(&c).unwrap(), &l).unwrap())
        );
    }
}
