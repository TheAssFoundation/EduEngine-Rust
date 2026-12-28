#!/bin/bash
# compare.sh [SEED] [CALLS] : the port must answer like the C++.
set -euo pipefail; cd "$(dirname "$0")"; t=$(mktemp -d); trap 'rm -rf -- "$t"' EXIT
clang++ -std=c++20 -O2 -DNDEBUG -w tests/cpp/{driver,VariableSizeMemoryAllocator,RingBuffer}.cpp -o "$t/cpp"
cargo build --release --quiet
python3 tests/make.py "$t/calls" "${1:-$RANDOM}" "${2:-3000000}"
"$t/cpp" < "$t/calls" > "$t/a"; target/release/edu-heaps < "$t/calls" > "$t/b"
cmp "$t/a" "$t/b" && echo "$(wc -l < "$t/a") answers, all the same"
