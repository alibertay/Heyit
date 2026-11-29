#!/usr/bin/env python3
"""Restricted QIR Base-style importer.

Uses the real PyQIR parser/verifier for .ll/.bc, then accepts only a small,
documented static call subset. It never executes or JIT-compiles LLVM IR.
"""
from __future__ import annotations

import argparse
import json
import re
import struct
import sys
from pathlib import Path

import pyqir
from pyqir import Context, Module


class QirError(Exception):
    pass


def load_module(path: Path) -> Module:
    context = Context()
    data = path.read_bytes()
    if path.suffix.lower() == ".bc":
        module = Module.from_bitcode(context, data, path.name)
    else:
        try:
            text = data.decode("utf-8")
        except UnicodeDecodeError as error:
            raise QirError(f"QIR source is not valid UTF-8: {error}") from error
        module = Module.from_ir(context, text, path.name)
    error = module.verify()
    if error is not None:
        raise QirError(f"QIR verification failed: {error}")
    return module


def split_args(text: str) -> list[str]:
    parts, current, depth = [], [], 0
    for char in text:
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        if char == "," and depth == 0:
            parts.append("".join(current).strip())
            current = []
        else:
            current.append(char)
    if current:
        parts.append("".join(current).strip())
    return parts


def parse_index(value: str) -> int:
    value = value.strip()
    if value == "ptr null":
        return 0
    match = re.fullmatch(r"ptr inttoptr \(i64 (-?\d+) to ptr\)", value)
    if match:
        index = int(match.group(1))
        if index < 0:
            raise QirError("negative qubit/result index")
        return index
    if value.startswith("ptr @"):
        raise QirError("global qubit/result pointers are unsupported")
    raise QirError(f"dynamic or unsupported qubit/result operand: {value[:120]}")


def parse_double(value: str) -> float:
    value = value.strip()
    if not value.startswith("double "):
        raise QirError(f"expected a double literal, got {value[:80]}")
    literal = value[len("double "):].strip()
    if literal.startswith("0x") and len(literal) >= 18:
        try:
            bits = bytes.fromhex(literal[2:].rjust(16, "0"))
            result = struct.unpack(">d", bits)[0]
        except Exception as error:  # noqa: BLE001
            raise QirError(f"invalid LLVM hex double: {literal}") from error
    else:
        try:
            result = float(literal)
        except ValueError as error:
            raise QirError(f"invalid double literal: {literal}") from error
    if result != result or result in (float("inf"), float("-inf")):
        raise QirError("non-finite QIR rotation angle")
    return result


GATE_ONE = {
    "__quantum__qis__h__body": "h",
    "__quantum__qis__x__body": "x",
    "__quantum__qis__y__body": "y",
    "__quantum__qis__z__body": "z",
    "__quantum__qis__s__body": "s",
    "__quantum__qis__s__adj": "sdg",
    "__quantum__qis__t__body": "t",
    "__quantum__qis__t__adj": "tdg",
}
GATE_ROT = {
    "__quantum__qis__rx__body": "rx",
    "__quantum__qis__ry__body": "ry",
    "__quantum__qis__rz__body": "rz",
}
GATE_TWO = {
    "__quantum__qis__cnot__body": "cx",
    "__quantum__qis__cx__body": "cx",
    "__quantum__qis__cz__body": "cz",
    "__quantum__qis__swap__body": "swap",
}
UNSUPPORTED_INTRINSICS = (
    "__quantum__rt__qubit_allocate",
    "__quantum__rt__qubit_release",
    "__quantum__rt__result_allocate",
    "__quantum__rt__result_release",
    "__quantum__rt__array_",
    "__quantum__rt__string_",
    "__quantum__rt__read_result",
    "__quantum__qis__read_result",
    "__quantum__qis__ccx",
    "__quantum__qis__ccz",
    "__quantum__qis__cy",
    "__quantum__qis__rxx",
    "__quantum__qis__ryy",
    "__quantum__qis__rzz",
    "__quantum__qis__mresetz",
    "__quantum__qis__reset",
)
UNSUPPORTED_LLVM = (
    "br ", "switch ", "invoke ", "alloca ", "load ", "store ", "phi ",
    "select ", "landingpad ", "callbr ", "indirectbr ", "resume ",
)


def parse_entry(ir: str) -> dict:
    attrs = {}
    for match in re.finditer(r"attributes\s+#(\d+)\s*=\s*\{([^}]*)\}", ir):
        attrs[int(match.group(1))] = match.group(2)
    entries = []
    for match in re.finditer(r"define\s+void\s+@([A-Za-z0-9_$.]+)\(\)\s+#(\d+)\s*\{", ir):
        group = attrs.get(int(match.group(2)), "")
        if '"entry_point"' not in group:
            continue
        start = match.end()
        depth = 1
        i = start
        while i < len(ir) and depth:
            if ir[i] == "{":
                depth += 1
            elif ir[i] == "}":
                depth -= 1
            i += 1
        if depth:
            raise QirError("unterminated entry function")
        body = ir[start:i - 1]
        required_qubits = int(re.search(r'"required_num_qubits"="(\d+)"', group).group(1)) if re.search(r'"required_num_qubits"="(\d+)"', group) else None
        required_results = int(re.search(r'"required_num_results"="(\d+)"', group).group(1)) if re.search(r'"required_num_results"="(\d+)"', group) else None
        entries.append({
            "name": match.group(1),
            "body": body,
            "required_qubits": required_qubits,
            "required_results": required_results,
        })
    if len(entries) != 1:
        raise QirError(f"expected exactly one QIR entry point, found {len(entries)}")
    return entries[0]


def import_qir(path: Path) -> dict:
    module = load_module(path)
    ir = str(module)
    for forbidden in UNSUPPORTED_LLVM:
        if forbidden in ir:
            raise QirError(f"unsupported LLVM construct in QIR: {forbidden.strip()}")
    for forbidden in UNSUPPORTED_INTRINSICS:
        if forbidden in ir:
            raise QirError(f"unsupported QIR intrinsic: {forbidden}")
    entry = parse_entry(ir)
    events = []
    measured_results = set()
    outputs = []
    max_qubit = -1
    max_result = -1
    for raw_line in entry["body"].splitlines():
        line = raw_line.strip()
        if not line or line == "entry:" or line == "ret void":
            continue
        if line.endswith(":") and not line.startswith("call "):
            raise QirError(f"basic block/control-flow labels are unsupported: {line}")
        if not line.startswith("call void @"):
            raise QirError(f"unsupported LLVM instruction inside entry: {line[:160]}")
        match = re.fullmatch(r"call void @([A-Za-z0-9_$.]+)\((.*)\)", line)
        if not match:
            raise QirError(f"malformed QIR call: {line[:160]}")
        callee, arg_text = match.group(1), match.group(2)
        args = split_args(arg_text)
        if callee == "__quantum__rt__initialize":
            continue
        if callee == "__quantum__rt__result_record_output":
            if len(args) != 2:
                raise QirError("result_record_output expects two arguments")
            outputs.append(parse_index(args[0]))
            continue
        if callee in GATE_ONE:
            if len(args) != 1:
                raise QirError(f"{callee} expects one qubit")
            q = parse_index(args[0])
            events.append({"kind": "gate", "name": GATE_ONE[callee], "qubits": [q]})
            max_qubit = max(max_qubit, q)
        elif callee in GATE_ROT:
            if len(args) != 2:
                raise QirError(f"{callee} expects angle and qubit")
            angle = parse_double(args[0])
            q = parse_index(args[1])
            events.append({"kind": "gate", "name": GATE_ROT[callee], "qubits": [q], "angle": angle})
            max_qubit = max(max_qubit, q)
        elif callee in GATE_TWO:
            if len(args) != 2:
                raise QirError(f"{callee} expects two qubits")
            a, b = parse_index(args[0]), parse_index(args[1])
            events.append({"kind": "gate", "name": GATE_TWO[callee], "qubits": [a, b]})
            max_qubit = max(max_qubit, a, b)
        elif callee == "__quantum__qis__mz__body":
            if len(args) != 2:
                raise QirError("mz expects qubit and result")
            q, r = parse_index(args[0]), parse_index(args[1])
            events.append({"kind": "measure", "qubit": q, "result": r})
            measured_results.add(r)
            max_qubit = max(max_qubit, q)
            max_result = max(max_result, r)
        else:
            raise QirError(f"unsupported QIR call: {callee}")
    required_qubits = entry["required_qubits"] if entry["required_qubits"] is not None else max_qubit + 1
    required_results = entry["required_results"] if entry["required_results"] is not None else max_result + 1
    if max_qubit >= required_qubits:
        raise QirError("QIR qubit index exceeds required_num_qubits")
    if max_result >= required_results:
        raise QirError("QIR result index exceeds required_num_results")
    if outputs:
        if any(index >= required_results for index in outputs):
            raise QirError("result output index out of range")
        if not measured_results <= set(outputs):
            raise QirError("measured result is not listed in result_record_output")
        output_indices = outputs
    else:
        output_indices = list(range(required_results))
    if measured_results and not set(measured_results) <= set(output_indices):
        raise QirError("measured results are not present in the output set")
    mapping = {result: position for position, result in enumerate(output_indices)}
    lines = [
        "OPENQASM 3.0;",
        f"qubit[{required_qubits}] q;",
        f"bit[{len(output_indices)}] c;",
    ]
    for event in events:
        if event["kind"] == "gate":
            name = event["name"]
            qubits = event["qubits"]
            if name in {"rx", "ry", "rz"}:
                lines.append(f"{name}({event['angle']:.17g}) q[{qubits[0]}];")
            elif len(qubits) == 1:
                lines.append(f"{name} q[{qubits[0]}];")
            else:
                lines.append(f"{name} q[{qubits[0]}], q[{qubits[1]}];")
        elif event["kind"] == "measure":
            result = event["result"]
            if result not in mapping:
                raise QirError("measured result has no output position")
            lines.append(f"c[{mapping[result]}] = measure q[{event['qubit']}];")
    return {
        "schema": "qrt-qir-import/1",
        "input": str(path),
        "entry_point": entry["name"],
        "num_qubits": required_qubits,
        "num_clbits": len(output_indices),
        "output_result_indices": output_indices,
        "qasm": "\n".join(lines) + "\n",
        "supported_subset": "static QIR Base-style calls: h,x,y,z,s,s_adj,t,t_adj,rx,ry,rz,cnot/cx,cz,swap,mz,result_record_output,initialize; single basic block",
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--input", required=True)
    parser.add_argument("--format", choices=["qasm", "json"], default="json")
    args = parser.parse_args()
    try:
        report = import_qir(Path(args.input))
    except Exception as error:  # noqa: BLE001
        print(json.dumps({"ok": False, "error": f"{type(error).__name__}: {error}"}))
        return 1
    if args.format == "qasm":
        print(report["qasm"], end="")
    else:
        print(json.dumps({"ok": True, "data": report}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
