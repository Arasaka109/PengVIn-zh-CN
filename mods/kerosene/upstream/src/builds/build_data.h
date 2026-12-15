// Kerosene - what one game build needs: the numbers that change from build to build.
//
// Only engine adapters read these. A feature names a setting (engine::combat::Flag::AlwaysFight); the table
// says what id that is in this build. -1 means "not known for this build": the adapter skips it.
#pragma once
#include <cstdint>

#include "../engine.h"

namespace builds {

struct BuildData {
    uint32_t build = 0;       // the game executable's PE timestamp
    const char* name = "";    // "Xbox Series 1.0.2.1"

    // Combat settings: the game's own enum values (found in its executable; tools/re/combat).
    int flag[int(engine::combat::Flag::Count)];
    int fl[int(engine::combat::Float::Count)];
    int movement[int(engine::combat::Movement::Count)];
    int ability[int(engine::combat::Ability::Count)];
    int range[int(engine::combat::Range::Count)];
    int targetLoss[int(engine::combat::TargetLoss::Count)];

    // When a ped counts as out of a fight. This build leaves peds "alive" at a handful of health.
    int downHealth = 20;             // at or below: down
    int downRagdollHealth = 100;     // at or below while ragdolled: down

    // Natives whose SDK wrapper is wrong for this build: the hook's id, called by hand.
    struct {
        uint64_t getPlayerWantedLevel = 0;  // (int player) -> int
    } vicehook;

    BuildData() {
        for (int& v : flag) v = -1;
        for (int& v : fl) v = -1;
        for (int& v : movement) v = -1;
        for (int& v : ability) v = -1;
        for (int& v : range) v = -1;
        for (int& v : targetLoss) v = -1;
    }
    int& operator[](engine::combat::Flag f) { return flag[int(f)]; }
    int& operator[](engine::combat::Float f) { return fl[int(f)]; }
};

}  // namespace builds
