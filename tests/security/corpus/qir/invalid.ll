; not valid LLVM IR on purpose
define void @main() {
  call void @__quantum__rt__unknown()
  ret void
}
