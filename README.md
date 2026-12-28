# EduEngine in Rust (first steps)

A port of [EduEngine](https://github.com/ArtemVetik/EduEngine) (MIT, Copyright (c) 2024 ArtemVetik), one part at a time.

| Part | State |
|---|---|
| `VariableSizeMemoryAllocator`, `RingBuffer` | ported, no `unsafe`, same answers as the C++ on 3 million calls |
| everything else | not started |

`./compare.sh` builds the original C++ (unchanged files in `tests/cpp`, with a stand-in for `pch.h`) and the port, gives both the
same random calls and compares every answer.

One difference on purpose: the C++ ring buffer grants a request so large that `m_Tail + size` overflows, and then miscounts. The port refuses it.
Kept as in the C++: an empty ring can refuse a request that would fit, because it does not go back to the start.
