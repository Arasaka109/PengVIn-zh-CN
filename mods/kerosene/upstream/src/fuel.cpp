// Kerosene - fuel: Refuel and Infinite Fuel for the vehicle you're in (0.10.1, Gamen0ut, pull request #54).
//
// GTA VI vehicles have fuel tanks (the powertrain component's CFuelTank list: capacity, level, a minimum level). The
// natives, from VISE (MIT, docs/re-deep/vehicle-physics-controls-1.0.2.1.md, static analysis of this build):
//   _SET_PETROL_LEVEL_FRACTION      0x27AF2B2CB362AC7B (vehicle, 0..1)   every tank = fraction x capacity
//   _SET_MIN_PETROL_LEVEL_FRACTION  0x6B5AE56CDDA2D72A (vehicle, 0..1)   the level can't drop below fraction x capacity
//   _GET_VEHICLE_PETROL_CAPACITY_AND_LEVEL 0x9D3825FF88C2ACF0 (vehicle, float* capacity, float* level)
// Checked in game on 1.0.2.1 (larp, Gamen0ut): a car at 25.4 / 50 read 50 / 50 after Refuel and the gauge showed full;
// with the minimum at 1.0 the tank was back at 50 / 50 at once from 25, and stayed full after minutes of driving.
//
// Infinite Fuel puts the minimum at 1.0 on the car you're in, and back to 0 on the one you left, and on the current one
// when you turn it off. The minimum is set when you change cars and checked again every few seconds (not every frame).
// UI fiber (vehicles::tick, menu actions).
#include "kerosene.h"

namespace vfuel {
namespace {
constexpr uint64_t kSetLevel = 0x27AF2B2CB362AC7Bull;
constexpr uint64_t kSetMinimum = 0x6B5AE56CDDA2D72Aull;
constexpr uint64_t kRead = 0x9D3825FF88C2ACF0ull;
constexpr double kCheckEvery = 0.5, kReassertEvery = 5.0;

bool g_infinite = false;
Vehicle g_held;           // the vehicle whose minimum Kerosene raised
double g_next = 0, g_reassert = 0;

void setMinimum(const Vehicle& v, float fraction) {
    if (game::exists(v) && game::nativeOk(kSetMinimum)) vh::invoke<void>(kSetMinimum, v, fraction);
}
}  // namespace

bool supported() { return game::nativeOk(kSetLevel) && game::nativeOk(kSetMinimum); }

bool read(const Vehicle& v, float* capacity, float* level) {
    if (!game::exists(v) || !game::nativeOk(kRead)) return false;
    alignas(16) float cap[4] = {}, lvl[4] = {};
    vh::invoke<void>(kRead, v, cap, lvl);
    if (capacity) *capacity = cap[0];
    if (level) *level = lvl[0];
    return cap[0] > 0.f && lvl[0] >= 0.f;
}

std::string status(const Vehicle& v) {
    float cap = 0, lvl = 0;
    if (!read(v, &cap, &lvl)) return game::exists(v) ? std::string("?") : std::string();
    const int pct = int(lvl / cap * 100.f + 0.5f);
    return util::fmt("%d%%", pct < 0 ? 0 : pct > 100 ? 100 : pct);
}

bool refuel(const Vehicle& v) {
    if (!game::exists(v) || !game::nativeOk(kSetLevel)) return false;
    vh::invoke<void>(kSetLevel, v, 1.0f);
    return true;
}

bool& infinite() { return g_infinite; }

void tick(double now) {
    if ((!g_infinite && !g_held.valid()) || now < g_next) return;  // off, and nothing to put back: no work
    g_next = now + kCheckEvery;
    const Vehicle v = game::vehicle();
    if (g_held.valid() && (!g_infinite || g_held != v)) {  // turned off, or you left that car: it burns fuel again
        setMinimum(g_held, 0.f);
        g_held = Vehicle();
    }
    if (!g_infinite || !v.valid() || !supported()) return;
    if (g_held != v || now >= g_reassert) {  // a new car at once; the same one again now and then, in case the game reset it
        setMinimum(v, 1.0f);
        if (g_held != v) util::log("fuel: infinite fuel on the vehicle you're in");
        g_held = v;
        g_reassert = now + kReassertEvery;
    }
}

}  // namespace vfuel
