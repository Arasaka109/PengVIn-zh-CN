#pragma once
// PengVIn mod ABI v1 port of Kerosene: compatibility header for main.cpp.
// The old separate runtime put this JSON into `.pengvin.mod` and exported
// `pengvin_mod_load_v1`. The native host's launcher wants all four metadata fields, so
// port/kerosene.cpp writes the one `.pengvin.mod` section of the library and this
// macro only keeps the literal compiling. The old entry points that main.cpp still
// defines stay inside the library, which exports `pengvin_mod_entry` only (src/lib.rs).
#include <main.h>
#define PENGVIN_METADATA(json_literal) \
    [[maybe_unused]] static constexpr char pengvin_legacy_metadata[] = json_literal
