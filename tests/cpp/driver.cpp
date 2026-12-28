// Drives the engine's own, unchanged allocator files with a script and prints every answer.
#include "RingBuffer.h"
#include "VariableSizeMemoryAllocator.h"
#include <cstdio>
#include <memory>
#include <vector>
using namespace EduEngine;
int main() {
  auto v = std::make_unique<VariableSizeMemoryAllocator>(1); auto r = std::make_unique<RingBuffer>(1);
  std::vector<std::pair<size_t, size_t>> live; char op; size_t a, b;
  auto drain = [&] { r->FinishCurrentFrame({0, 0}); r->ReleaseCompletedFrames({~0ull, ~0ull}); };
  while (scanf(" %c %zu", &op, &a) == 2) switch (op) {
    case 'V': v = std::make_unique<VariableSizeMemoryAllocator>(a); live.clear(); puts("V"); break;
    case 'A': { size_t at = v->Allocate(a); if (at != v->InvalidOffset) live.push_back({at, a}); printf("%lld %zu\n", (long long)at, v->GetFreeSize()); break; }
    case 'F': if (!live.empty()) { size_t i = a % live.size(); auto x = live[i]; live[i] = live.back(); live.pop_back(); v->Free(x.first, x.second); } printf("%zu\n", v->GetFreeSize()); break;
    case 'R': drain(); r = std::make_unique<RingBuffer>(a); puts("R"); break;
    case 'S': { size_t at = r->Allocate(a); printf("%lld %zu\n", (long long)at, r->GetUsedSize()); break; }
    case 'E': scanf("%zu", &b); r->FinishCurrentFrame({a, b}); printf("%zu\n", r->GetUsedSize()); break;
    case 'C': scanf("%zu", &b); r->ReleaseCompletedFrames({a, b}); printf("%zu\n", r->GetUsedSize()); break;
  }
  drain();
}
