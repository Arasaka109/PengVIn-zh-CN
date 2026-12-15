#pragma once
#include <cstdint>

namespace training {
enum Skill { Strength, Cardio, Focus };
struct Value {
    int level = 0; // The game counts from zero.
    int points = 0;
    int sessions = 0;
    bool operator==(const Value &v) const { return level == v.level && points == v.points && sessions == v.sessions; }
};
constexpr uint32_t characters[] = {0x072b3ff4u, 0xd058819fu}; // Jason, Lucia
inline int highest(int who, Skill skill) { return who == 1 && skill == Strength ? 4 : 3; }
inline bool allowed(int who, Skill skill, Value v) {
    return v.level >= 0 && v.level <= highest(who, skill) && v.points >= 0 && v.sessions >= 0 &&
           v.sessions <= (skill == Focus ? 0 : 3);
}
// The highest regular level (index): Lucia's strength index 4 is her one special body, never a reward step.
constexpr int kTopRegular = 3;
// One regular strength or cardio level is one reward item: +10 to the character's maximum health or stamina
// (Game Modes / Shared 1.0.2.1, research/training/NOTES.md).
constexpr int kRewardPerLevel = 10;
// The character attributes the Fitness app's rewards land on (character attribute natives, either lead, in play or not).
struct Fitness {
    int maxHealth = -1, maxStamina = -1, muscle = -1, weight = -1;  // -1: not known
};
unsigned ready(double now, unsigned wanted);
bool read(int who, Skill skill, Value &result);
bool write(int who, Skill skill, Value desired);
bool fitness(int who, Fitness &out);  // false when the game gives no character attributes for `who`
void forgetLocation();
} // namespace training
