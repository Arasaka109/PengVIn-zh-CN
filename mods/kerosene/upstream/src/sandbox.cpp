// Kerosene - Sandbox (0.12.0, by Gamen0ut, pull request #174; asked for in issue #126): physics toys built on one core, scan the peds and vehicles around you and push
// them, or make things around you. research/sandbox/NOTES.md has what each is built on.
//   - Shockwave: one push away from you, now (a row: bind it under Settings > Key Bindings to have it on a key).
//   - Force Field: the same push, several times a second, for anything that comes inside the radius.
//   - Gravity Inverter: what's around you loses its gravity and floats up to a ceiling; off gives gravity back.
//   - Vehicle Gun: each shot (or the Launch Vehicle row) spawns a vehicle of the chosen class ahead of the camera and
//     fires it the way it looks.
//   - Car Rain / Ped Rain: vehicles (or peds, or animals) made high above random spots around you, falling.
//   - Meteor Shower: explosions at random spots around you, outside a safe radius.
//   - Ejector Seat: out of the vehicle and straight up, the vehicle can blow up under you.
//   - Tornado: a funnel that wanders around you; what it reaches spins around it, rises and is thrown out at the top.
//   - Black Hole: a point where you look that pulls everything in and swallows (deletes) what reaches its core.
//   - Telekinesis: the ped, vehicle or prop you look at floats in front of you, follows your aim, and is thrown.
//   - Fire Trail: fires behind you as you run or drive, put out after a while.
//   - Super Punch: a punch that lands throws what it hit (and, with Punch Shockwave, what's around it).
//   - Dash: a short jump forward (the way you look, or your vehicle faces), stopped before walls.
//   - Ignition Touch: peds you touch (or hit with your vehicle) catch fire.
//   - Chain Explosions: a wrecked vehicle sets off the ones next to it.
//   - Zombie Mode: some of the peds around turn on the others (and you), with their fists.
//   - Freeze Gun / Gravity Gun: what you shoot stops where it is (shoot again to let it go) / floats up for a while.
//   - Ragdoll Gun: peds you shoot fall over (and, with Keep Them Alive, live).
//   - Money Gun: each shot drops cash where it lands (Spooner's loot props that pay when picked up).
//   - Earthquake: the camera jolts, vehicles around you hop and slide, peds fall.
//   - Low-Gravity Cars: vehicles lose the game's gravity and get a share of it back as a push down every frame.
//   - Ground Slam: in the air on foot, straight down fast, and what's around where you land is thrown away.
//   Tornado and Black Hole are seen through the game's own particle effects (unnamed START natives, listed in
//   research/sandbox/NOTES.md), moved every frame; shapes drawn on screen are the other Look.
// Every push is APPLY_FORCE_TO_ENTITY with the arguments the Force Gun uses (weapons.cpp, checked in game): an impulse
// scaled by the entity's mass, so the same number moves a ped and a truck alike. The SDK has no GET_ENTITY_VELOCITY:
// the inverter tells "still on the ground" from the height it was taken at.
#include "kerosene.h"

#include <algorithm>
#include <cmath>
#include <deque>

namespace sandbox {
namespace {

// ---- the core: what's around you, and a push ----
constexpr int kMaxPeds = 48, kMaxVehicles = 32;
const char* const kAffectNames[] = {"Peds & Vehicles", "Peds Only", "Vehicles Only"};

struct Near {
    Entity e;
    Vector3 at;
    float d;
};

std::vector<Near> around(float radius, int affect) {
    std::vector<Near> out;
    const Vector3 c = game::coords(game::me());
    auto add = [&](const Entity& e) {
        if (!game::exists(e) || bodyguards::isBodyguard(e)) return;
        const Vector3 p = game::coords(e);
        const float d = game::dist(p, c);
        if (d <= radius) out.push_back({e, p, d});
    };
    if (affect != 2)
        for (const Ped& p : game::nearbyPeds(radius, kMaxPeds)) add(p);
    if (affect != 1)
        for (const Vehicle& v : game::nearbyVehicles(radius, kMaxVehicles)) add(v);
    return out;
}

void push(const Entity& e, float fx, float fy, float fz) {
    ENTITY::APPLY_FORCE_TO_ENTITY(e, 1, game::vec(fx, fy, fz), game::vec(0, 0, 0), 0, FALSE, TRUE, TRUE, FALSE, TRUE);
}

// Away from `c`, `strength` horizontally (weaker toward the edge of the radius) and a share of it up.
void pushAway(const Near& n, Vector3 c, float radius, float strength, float upShare) {
    float dx = n.at.x - c.x, dy = n.at.y - c.y;
    const float l = std::sqrt(dx * dx + dy * dy);
    if (l < 0.05f) { dx = 0.f; dy = 1.f; } else { dx /= l; dy /= l; }
    const float k = strength * (1.f - 0.5f * std::min(1.f, n.d / std::max(radius, 0.1f)));
    push(n.e, dx * k, dy * k, k * upShare);
}

template <typename T>
std::vector<std::string> names(const T& arr) { return std::vector<std::string>(std::begin(arr), std::end(arr)); }

// ---- Shockwave ----
float g_waveRadius = 15.f, g_waveStrength = 40.f;
int g_waveAffect = 0;
bool g_waveBlast = false;

void shockwave() {
    const Vector3 c = game::coords(game::me());
    const std::vector<Near> hit = around(g_waveRadius, g_waveAffect);
    for (const Near& n : hit) pushAway(n, c, g_waveRadius, g_waveStrength, 0.35f);
    // The look of it: a harmless blast out of sight under your feet would still hurt you, so it goes off well below.
    if (g_waveBlast) FIRE::ADD_EXPLOSION(game::vec(c.x, c.y, c.z - 6.f), 2, 0.5f, TRUE, TRUE, 1.0f);
    util::log("sandbox: shockwave %.0f m, strength %.0f: %d pushed", g_waveRadius, g_waveStrength, int(hit.size()));
}

// ---- Force Field ----
bool g_field = false;
float g_fieldRadius = 6.f, g_fieldStrength = 12.f;
int g_fieldAffect = 0;
double g_fieldNext = 0;

void fieldTick(double now) {
    if (!g_field || now < g_fieldNext) return;
    g_fieldNext = now + 0.1;
    const Vector3 c = game::coords(game::me());
    for (const Near& n : around(g_fieldRadius, g_fieldAffect)) pushAway(n, c, g_fieldRadius, g_fieldStrength, 0.15f);
}

// ---- Gravity Inverter ----
bool g_invert = false;
float g_invRadius = 30.f, g_ceiling = 15.f, g_lift = 6.f;
int g_invAffect = 0;
struct Floater {
    Entity e;
    float baseZ;
    double kicked;
    bool ped;
};
std::vector<Floater> g_floaters;
double g_invNext = 0;
constexpr size_t kMaxFloaters = 60;

void dropAll() {
    for (Floater& f : g_floaters)
        if (game::exists(f.e)) ENTITY::SET_ENTITY_HAS_GRAVITY(f.e, TRUE);
    g_floaters.clear();
}

void invertTick(double now) {
    if (!g_invert) {
        if (!g_floaters.empty()) dropAll();
        return;
    }
    // The scan for new ones ten times a second; the hold below every frame.
    if (now >= g_invNext) {
        g_invNext = now + 0.1;
        g_floaters.erase(std::remove_if(g_floaters.begin(), g_floaters.end(), [](const Floater& f) { return !game::exists(f.e); }),
                         g_floaters.end());
        for (const Near& n : around(g_invRadius, g_invAffect)) {
            if (g_floaters.size() >= kMaxFloaters) break;
            bool known = false;
            for (const Floater& f : g_floaters)
                if (f.e == n.e) { known = true; break; }
            if (known) continue;
            const bool ped = ENTITY::IS_ENTITY_A_PED(n.e) != FALSE;
            ENTITY::SET_ENTITY_HAS_GRAVITY(n.e, FALSE);
            if (ped) PED::SET_PED_CAN_RAGDOLL(n.e, TRUE);
            push(n.e, 0.f, 0.f, g_lift);
            g_floaters.push_back({n.e, n.at.z, now, ped});
        }
    }
    // Vehicles keep their gravity off once lifted, and are only stopped at the ceiling. A ped's gravity comes back from
    // its ragdoll (in game, 2026-12-12: lifted peds fell straight back): a ped is carried up every frame instead, at
    // Lift metres a second, then held at the ceiling. One still standing (its animation holds it) is knocked up again.
    for (Floater& f : g_floaters) {
        const float z = game::coords(f.e).z;
        const bool atTop = z >= f.baseZ + g_ceiling;
        if (!f.ped) {
            if (atTop) ENTITY::SET_ENTITY_VELOCITY(f.e, game::vec(0.f, 0.f, 0.f));
            else if (z < f.baseZ + 0.5f && now - f.kicked > 0.6) { push(f.e, 0.f, 0.f, g_lift); f.kicked = now; }
            continue;
        }
        if (z < f.baseZ + 0.5f && !PED::IS_PED_RAGDOLL(f.e) && now - f.kicked > 0.6) {
            push(f.e, 0.f, 0.f, g_lift);
            f.kicked = now;
            continue;
        }
        ENTITY::SET_ENTITY_VELOCITY(f.e, game::vec(0.f, 0.f, atTop ? 0.f : g_lift));
    }
}

// ---- Vehicle Launcher ----
const char* const kLaunchClasses[] = {"Any",        "Super",        "Sports",          "Sports Classics", "Muscle",
                                      "Coupes & Sedans", "SUVs & Pickups", "Off-Road",  "Vans & Buses",   "Industrial & Utility",
                                      "Police & Service", "Emergency & Military", "Motorcycles & Bicycles", "Planes", "Helicopters"};
int g_launchClass = 0, g_keepLaunched = 20;
float g_launchSpeed = 100.f;
std::deque<Vehicle> g_launched;
bool g_keepAll = false;  // Keep All Launched: nothing is deleted until Remove Launched Vehicles
bool g_vehGun = false;  // Vehicle Gun: every shot fires a vehicle the way you aim
double g_vehGunNext = 0;

// Rapid fire (in game, 2026-12-12: one vehicle at a time, each loading its model, couldn't keep up with a rifle):
//   - a pool of models of the class stays loaded while the gun is on, so a shot only waits for the create (a few frames);
//   - every shot is queued with the aim it had, and one worker job makes them in turn until the queue is empty;
//   - the launch speed is set again every frame for a moment: a vehicle just made isn't in the physics world yet, and a
//     single SET_ENTITY_VELOCITY was sometimes lost (it fell where it was made) or left it hanging in the air.
struct Shot {
    Vector3 from, dir, rot;  // rot: the camera's rotation (order 2), the vehicle's own: it points the way you aim
    float speed;
};
std::deque<Shot> g_shots;
bool g_draining = false;
constexpr size_t kMaxQueued = 12;
constexpr int kPoolSize = 8;
std::vector<uint64_t> g_pool;
int g_poolClass = -1;
bool g_poolLoading = false;
struct Boost {
    Entity v;
    Vector3 vel;
    double until;
};
std::vector<Boost> g_boosts;

// Models the game accepts as vehicles but never finished making (in game, 2026-12-12: three of "Any" hung the create
// for 300 frames, every time): skipped for the rest of the session.
std::vector<uint64_t> g_broken;

bool broken(uint64_t key) { return std::find(g_broken.begin(), g_broken.end(), key) != g_broken.end(); }

void markBroken(uint64_t key) {
    if (broken(key)) return;
    g_broken.push_back(key);
    std::string name = "?";
    for (const models::Model& m : models::list(models::VEHICLES))
        if (m.key == key) { name = m.category + "|" + m.name; break; }
    util::log("sandbox: 0x%016llX (%s) never finished: skipped from now on", (unsigned long long)key, name.c_str());
    g_pool.erase(std::remove(g_pool.begin(), g_pool.end(), key), g_pool.end());
}

std::vector<uint64_t> classModels(int cls) {
    std::vector<uint64_t> keys;
    for (const models::Model& m : models::list(models::VEHICLES)) {
        if (m.state < 0 || m.key == 0 || broken(m.key)) continue;
        if (cls == 0) {
            if (m.category == "Boats" || m.category == "Trailers & Trains") continue;
        } else if (m.category != kLaunchClasses[cls]) {
            continue;
        }
        if (std::find(keys.begin(), keys.end(), m.key) == keys.end()) keys.push_back(m.key);
    }
    return keys;
}

// Loads kPoolSize models of the chosen class (worker fiber), letting go of the last class's.
void ensurePool() {
    if (g_poolLoading || g_poolClass == g_launchClass) return;
    const int cls = g_launchClass;
    g_poolLoading = true;
    if (!jobs::post("Loading the Vehicle Gun's vehicles", [cls] {
            for (uint64_t k : g_pool) game::releaseModel(k);
            g_pool.clear();
            std::vector<uint64_t> keys = classModels(cls);
            for (size_t i = keys.size(); i > 1; --i) std::swap(keys[i - 1], keys[size_t(rand()) % i]);
            for (uint64_t k : keys) {
                if (int(g_pool.size()) >= kPoolSize) break;
                if (game::loadModel(k, 3000)) g_pool.push_back(k);
            }
            g_poolClass = cls;
            g_poolLoading = false;
            util::log("sandbox: vehicle gun: %d models loaded (class %s)", int(g_pool.size()), kLaunchClasses[cls]);
        }))
        g_poolLoading = false;
}

void releasePool() {
    if (g_pool.empty() && g_poolClass < 0) return;
    std::vector<uint64_t> pool;
    pool.swap(g_pool);
    g_poolClass = -1;
    jobs::post("Releasing the Vehicle Gun's vehicles", [pool] { for (uint64_t k : pool) game::releaseModel(k); });
}

void startBoost(const Entity& v, Vector3 vel) {
    ENTITY::FREEZE_ENTITY_POSITION(v, FALSE);
    ENTITY::SET_ENTITY_DYNAMIC(v, TRUE);
    PHYSICS::ACTIVATE_PHYSICS(v);
    ENTITY::SET_ENTITY_VELOCITY(v, vel);
    g_boosts.push_back({v, vel, util::now() + 0.3});
}

void boostTick(double now) {
    for (size_t i = 0; i < g_boosts.size();) {
        Boost& b = g_boosts[i];
        if (now > b.until || !game::exists(b.v)) {
            g_boosts[i] = g_boosts.back();
            g_boosts.pop_back();
            continue;
        }
        ENTITY::FREEZE_ENTITY_POSITION(b.v, FALSE);
        ENTITY::SET_ENTITY_VELOCITY(b.v, b.vel);
        ++i;
    }
}

void keepLaunched(const Vehicle& v) {
    g_launched.push_back(v);
    while (!g_keepAll && int(g_launched.size()) > g_keepLaunched) {
        Entity old = g_launched.front();
        g_launched.pop_front();
        if (game::exists(old) && old != game::vehicle()) game::deleteEntity(old);
    }
}

void drain() {
    if (g_draining || g_shots.empty()) return;
    g_draining = true;
    if (!jobs::post("Vehicle Gun", [] {
            while (!g_shots.empty()) {
                const Shot s = g_shots.front();
                g_shots.pop_front();
                uint64_t key = 0;
                bool loadedHere = false;
                if (!g_pool.empty() && g_poolClass == g_launchClass) {
                    key = g_pool[size_t(rand()) % g_pool.size()];
                } else {
                    const std::vector<uint64_t> keys = classModels(g_launchClass);
                    if (keys.empty()) { util::notify("Vehicle Gun: no vehicle in that class"); continue; }
                    key = keys[size_t(rand()) % keys.size()];
                    if (!game::loadModel(key, 3000)) { util::notify("Vehicle Gun: the model didn't load"); continue; }
                    loadedHere = true;
                }
                // 9 m ahead of the camera: clear of you (the camera sits a few metres behind) and of your vehicle.
                const Vector3 at = game::vec(s.from.x + s.dir.x * 9.f, s.from.y + s.dir.y * 9.f, s.from.z + s.dir.z * 9.f);
                Vehicle v;
                const bool ok = game::createVehicle(key, at, std::atan2(-s.dir.x, s.dir.y), &v);
                if (loadedHere) game::releaseModel(key);
                if (!ok || !game::exists(v)) { markBroken(key); continue; }
                ENTITY::SET_ENTITY_ROTATION(v, game::vec(s.rot.x, 0.f, s.rot.z), 2, TRUE);
                startBoost(v, game::vec(s.dir.x * s.speed, s.dir.y * s.speed, s.dir.z * s.speed));
                keepLaunched(v);
            }
            g_draining = false;
        }))
        g_draining = false;
}

// The magazine (in game, 2026-12-12: even with the models loaded, a car showed up several shots after the trigger):
// making a vehicle takes the game a few frames whatever starts it, so the gun keeps a few already made, frozen,
// hidden and without collision 25 m under you. A shot moves one to the muzzle, shows it and fires it in the same
// frame; the worker makes the next one meanwhile. Only an empty magazine falls back to the queue above.
int g_magSize = 30;
std::deque<Vehicle> g_mag;
int g_magClass = -1;
bool g_magFilling = false;

void deleteVehicle(Vehicle v) {
    Entity e = v;
    if (game::exists(e)) game::deleteEntity(e);
}

void flushMag() {
    while (!g_mag.empty()) { deleteVehicle(g_mag.front()); g_mag.pop_front(); }
    g_magClass = -1;
}

void refillMag() {
    if (!g_vehGun || g_magFilling || g_poolLoading || g_poolClass != g_launchClass || g_pool.empty()) return;
    if (int(g_mag.size()) >= g_magSize) return;
    g_magFilling = true;
    const int cls = g_launchClass;
    g_magClass = cls;
    if (!jobs::post("Loading the Vehicle Gun", [cls] {
            while (g_vehGun && g_launchClass == cls && g_poolClass == cls && !g_pool.empty() && int(g_mag.size()) < g_magSize) {
                const Vector3 c = game::coords(game::me());
                Vehicle v;
                const uint64_t key = g_pool[size_t(rand()) % g_pool.size()];
                if (!game::createVehicle(key, game::vec(c.x, c.y, c.z - 25.f), 0.f, &v) || !game::exists(v)) {
                    markBroken(key);
                    continue;
                }
                ENTITY::FREEZE_ENTITY_POSITION(v, TRUE);
                ENTITY::SET_ENTITY_VISIBLE(v, FALSE);
                ENTITY::SET_ENTITY_COLLISION(v, FALSE, FALSE, FALSE);
                ENTITY::SET_ENTITY_INVINCIBLE(v, TRUE);  // waiting under the map: in game the engine came out destroyed
                if (!g_vehGun || g_launchClass != cls) { deleteVehicle(v); break; }
                g_mag.push_back(v);
            }
            g_magFilling = false;
        }))
        g_magFilling = false;
}

// A loaded vehicle out of the magazine, now. False: the magazine is empty.
bool fireFromMag(Vector3 from, Vector3 d, Vector3 rot, float speed) {
    while (!g_mag.empty()) {
        const Vehicle v = g_mag.front();
        g_mag.pop_front();
        if (!game::exists(v)) continue;
        ENTITY::SET_ENTITY_COORDS_NO_OFFSET(v, game::vec(from.x + d.x * 9.f, from.y + d.y * 9.f, from.z + d.z * 9.f), FALSE,
                                            FALSE, FALSE, -1.0f);
        // Pitch and yaw of the camera (no roll): the nose up or down with your aim. The camera's and the entity's
        // rotation natives share their units, so the camera's value goes in as it is.
        ENTITY::SET_ENTITY_ROTATION(v, game::vec(rot.x, 0.f, rot.z), 2, TRUE);
        ENTITY::SET_ENTITY_COLLISION(v, TRUE, TRUE, FALSE);
        ENTITY::SET_ENTITY_VISIBLE(v, TRUE);
        // A car that waited under the map came out with its engine destroyed (in game, 2026-12-12): fired as new.
        ENTITY::SET_ENTITY_INVINCIBLE(v, FALSE);
        VEHICLE::SET_VEHICLE_FIXED(v);
        VEHICLE::SET_VEHICLE_ENGINE_HEALTH(v, 1000.f);
        VEHICLE::SET_VEHICLE_BODY_HEALTH(v, 1000.f);
        VEHICLE::SET_VEHICLE_PETROL_TANK_HEALTH(v, 1000.f);
        startBoost(v, game::vec(d.x * speed, d.y * speed, d.z * speed));
        keepLaunched(v);
        return true;
    }
    return false;
}

void launch() {
    const Vector3 from = CAM::GET_GAMEPLAY_CAM_COORD();
    const Vector3 rot = CAM::GET_GAMEPLAY_CAM_ROT(2);
    const Vector3 dir = game::rotToDir(rot);
    if (g_vehGun && g_magClass == g_launchClass && fireFromMag(from, dir, rot, g_launchSpeed)) {
        refillMag();
        return;
    }
    if (g_shots.size() >= kMaxQueued) return;  // more shots than vehicles can be made: the extra ones are dropped
    g_shots.push_back({from, dir, rot, g_launchSpeed});
    drain();
}

void clearLaunched() {
    int n = 0;
    while (!g_launched.empty()) {
        Entity e = g_launched.front();
        g_launched.pop_front();
        if (game::exists(e) && e != game::vehicle() && game::deleteEntity(e)) ++n;
    }
    util::notify("Removed %d launched vehicles", n);
}

// ---- Car Rain / Ped Rain ----
// One worker job per drop, the next one posted when it's done and the rate allows: a drop takes the game a few frames
// to make, so the rate is a most. Up to 8 models of the choice stay loaded while it rains. What fell stays (the oldest
// goes past Keep); turning the rain off keeps it until Remove.
const char* const kPedRainKinds[] = {"People", "Animals", "People & Animals"};
struct Rain {
    bool on = false, peds = false, busy = false;
    float radius = 40.f, height = 40.f, rate = 2.f;  // drops a second (at most)
    int kind = 0, keep = 30;                         // Car Rain: a Vehicle Gun class; Ped Rain: kPedRainKinds
    std::deque<Entity> made;
    std::vector<uint64_t> loaded;
    int loadedKind = -1;
    double next = 0;
};
Rain g_carRain, g_pedRain;

// A drop that hasn't fallen yet (in game, 2026-12-13: some rained cars hung where they were made, the 0.3 s boost
// over before the game took them into its physics): woken and sent down every frame until it's 2 m lower, 5 s at most.
struct Falling {
    Entity e;
    float fromZ;
    double until;
};
std::vector<Falling> g_falling;

void fallTick(double now) {
    for (size_t i = 0; i < g_falling.size();) {
        Falling& f = g_falling[i];
        if (now > f.until || !game::exists(f.e) || game::coords(f.e).z < f.fromZ - 2.f) {
            g_falling[i] = g_falling.back();
            g_falling.pop_back();
            continue;
        }
        ENTITY::FREEZE_ENTITY_POSITION(f.e, FALSE);
        ENTITY::SET_ENTITY_DYNAMIC(f.e, TRUE);
        PHYSICS::ACTIVATE_PHYSICS(f.e);
        ENTITY::SET_ENTITY_VELOCITY(f.e, game::vec(0.f, 0.f, -12.f));
        ++i;
    }
}

std::vector<uint64_t> pedModels(int kind) {
    std::vector<uint64_t> keys;
    for (const models::Model& m : models::list(models::PEDS)) {
        if (m.state < 0 || m.key == 0) continue;
        const bool animal = m.category.rfind("Animals", 0) == 0;
        const bool person = m.category == "Ambient Male" || m.category == "Ambient Female" || m.category == "Gangs" ||
                            m.category == "Police & Law" || m.category == "Service & Workers";
        if ((kind == 0 && !person) || (kind == 1 && !animal) || (kind == 2 && !person && !animal)) continue;
        if (std::find(keys.begin(), keys.end(), m.key) == keys.end()) keys.push_back(m.key);
    }
    return keys;
}

void trimRain(Rain& r) {
    while (int(r.made.size()) > r.keep) {
        Entity old = r.made.front();
        r.made.pop_front();
        if (game::exists(old) && old != game::vehicle()) game::deleteEntity(old);
    }
}

void releaseRain(Rain& r) {
    std::vector<uint64_t> keys;
    keys.swap(r.loaded);
    r.loadedKind = -1;
    if (!keys.empty()) jobs::post("Releasing the rain's models", [keys] { for (uint64_t k : keys) game::releaseModel(k); });
}

void clearRain(Rain& r) {
    int n = 0;
    while (!r.made.empty()) {
        Entity e = r.made.front();
        r.made.pop_front();
        if (game::exists(e) && e != game::vehicle() && e != game::me() && game::deleteEntity(e)) ++n;
    }
    util::notify("Removed %d", n);
}

void drop(Rain* r) {
    r->busy = true;
    if (!jobs::post(r->peds ? "Ped Rain" : "Car Rain", [r] {
            const int kind = r->kind;
            if (r->loadedKind != kind) {
                for (uint64_t k : r->loaded) game::releaseModel(k);
                r->loaded.clear();
                std::vector<uint64_t> keys = r->peds ? pedModels(kind) : classModels(kind);
                for (size_t i = keys.size(); i > 1; --i) std::swap(keys[i - 1], keys[size_t(rand()) % i]);
                for (uint64_t k : keys) {
                    if (r->loaded.size() >= 8) break;
                    if (game::loadModel(k, 3000)) r->loaded.push_back(k);
                }
                r->loadedKind = kind;
                if (r->loaded.empty()) util::notify("%s: no model of that kind loaded", r->peds ? "Ped Rain" : "Car Rain");
            }
            if (r->loaded.empty() || !r->on) { r->busy = false; return; }
            const Vector3 c = game::coords(game::me());
            const float a = float(rand()) / RAND_MAX * 6.2831853f;
            const float d = r->radius * std::sqrt(float(rand()) / RAND_MAX);
            const Vector3 at = game::vec(c.x + std::cos(a) * d, c.y + std::sin(a) * d, c.z + r->height);
            // Made right where it falls from. (Made 25 m under you and moved up, it threw you in the air, in game
            // 2026-12-13: the game seems to put a new vehicle on the ground above that spot, where you stand. The
            // "made in the sky never finishes" of 2026-12-12 was the game's vehicle budget, full of reload leftovers.)
            const uint64_t key = r->loaded[size_t(rand()) % r->loaded.size()];
            const float heading = float(rand()) / RAND_MAX * 6.2831853f - 3.1415927f;
            Entity e;
            bool ok;
            if (r->peds) {
                Ped p;
                ok = game::createPed(key, at, heading, &p);
                e = p;
                if (ok && game::exists(e)) PED::SET_PED_CAN_RAGDOLL(e, TRUE);
            } else {
                Vehicle v;
                ok = game::createVehicle(key, at, heading, &v);
                e = v;
            }
            if (!ok || !game::exists(e)) {
                if (!r->peds) markBroken(key);
                r->loaded.erase(std::remove(r->loaded.begin(), r->loaded.end(), key), r->loaded.end());
                game::releaseModel(key);
                if (r->loaded.empty()) r->loadedKind = -1;  // the next drop loads others
            }
            if (ok && game::exists(e)) {
                ENTITY::SET_ENTITY_COORDS_NO_OFFSET(e, at, FALSE, FALSE, FALSE, -1.0f);  // in case the game moved it
                // Woken up and sent down: one just made in the air can otherwise hang there (the Vehicle Gun's lesson).
                startBoost(e, game::vec(0.f, 0.f, -12.f));
                g_falling.push_back({e, at.z, util::now() + 5.0});
                r->made.push_back(e);
                trimRain(*r);
            }
            r->busy = false;
        }))
        r->busy = false;
}

void rainTick(Rain& r, double now) {
    if (!r.on) {
        if (!r.busy && r.loadedKind >= 0) releaseRain(r);
        return;
    }
    if (r.busy || now < r.next) return;
    r.next = now + 1.0 / std::max(r.rate, 0.1f);
    drop(&r);
}

// ---- Meteor Shower ----
bool g_meteor = false;
float g_metRadius = 60.f, g_metSafe = 12.f, g_metRate = 1.5f, g_metSize = 1.f;
int g_metType = 0;  // the game's explosion type (0: the one Explosive Landing uses)
double g_metNext = 0;

void meteorTick(double now) {
    if (!g_meteor || now < g_metNext) return;
    g_metNext = now + 1.0 / std::max(g_metRate, 0.1f);
    const Vector3 c = game::coords(game::me());
    const float lo = std::min(g_metSafe, g_metRadius - 1.f);
    const float a = float(rand()) / RAND_MAX * 6.2831853f;
    const float d = lo + (g_metRadius - lo) * std::sqrt(float(rand()) / RAND_MAX);
    Vector3 at = game::vec(c.x + std::cos(a) * d, c.y + std::sin(a) * d, c.z);
    float gz = 0.f;  // the ground there; a roof or a probe that failed far from you: your height
    if (game::groundZ(at, &gz) && std::fabs(gz - c.z) < 40.f) at.z = gz;
    FIRE::ADD_EXPLOSION(at, g_metType, g_metSize, TRUE, FALSE, 0.4f);
}

// ---- Ejector Seat ----
float g_ejectSpeed = 35.f;
bool g_ejectBlow = false, g_ejectSafe = true;
bool g_safeOn = false;
double g_safeFrom = 0, g_blowAt = 0;
Vehicle g_blowVeh;
// The launch itself (in game, 2026-12-13: put 3 m over the roof and sent up, it felt like a teleport): out of the seat
// where you sat, the car no longer touching you, and pushed up every frame, the speed climbing to Launch Speed in a
// tenth of a second, held 0.4 s; the car touches you again after 1 s.
double g_ejectFrom = -1;
Vehicle g_ejectVeh;

void eject() {
    const Vehicle v = game::vehicle();
    if (!game::exists(v)) { util::notify("Get in a vehicle first"); return; }
    const Ped me = game::me();
    const Vector3 seat = game::coords(me);
    ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(me, v, TRUE);
    ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(v, me, TRUE);
    TASK::CLEAR_PED_TASKS_IMMEDIATELY(me, FALSE, FALSE);  // out of the seat at once, no exit animation
    ENTITY::SET_ENTITY_COORDS_NO_OFFSET(me, seat, FALSE, FALSE, FALSE, -1.0f);  // back where you sat, not beside the car
    ENTITY::SET_ENTITY_VELOCITY(me, game::vec(0.f, 0.f, g_ejectSpeed * 0.4f));
    g_ejectVeh = v;
    g_ejectFrom = util::now();
    if (g_ejectSafe && !player::state().god) {
        ENTITY::SET_ENTITY_INVINCIBLE(me, TRUE);
        g_safeOn = true;
        g_safeFrom = util::now();
    }
    if (g_ejectBlow) { g_blowVeh = v; g_blowAt = util::now() + 0.4; }  // once you're clear of it
}

void ejectTick(double now) {
    if (g_ejectFrom >= 0) {
        const double t = now - g_ejectFrom;
        const Ped me = game::me();
        if (t < 0.4) {
            const float k = float(std::min(1.0, 0.4 + t / 0.1 * 0.6));
            ENTITY::SET_ENTITY_VELOCITY(me, game::vec(0.f, 0.f, g_ejectSpeed * k));
        } else if (t > 1.0) {
            if (game::exists(g_ejectVeh)) {
                ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(me, g_ejectVeh, FALSE);
                ENTITY::SET_ENTITY_NO_COLLISION_ENTITY(g_ejectVeh, me, FALSE);
            }
            g_ejectFrom = -1;
        }
    }
    if (g_blowAt > 0 && now >= g_blowAt) {
        g_blowAt = 0;
        if (game::exists(g_blowVeh)) VEHICLE::EXPLODE_VEHICLE(g_blowVeh, TRUE, FALSE, Entity{});
    }
    // Safe Landing: no damage until you're down (or 20 s), then back as it was (God Mode keeps its own).
    if (g_safeOn && now - g_safeFrom > 1.0) {
        const Ped me = game::me();
        if (!ENTITY::IS_ENTITY_IN_AIR(me) || now - g_safeFrom > 20.0) {
            g_safeOn = false;
            if (!player::state().god) ENTITY::SET_ENTITY_INVINCIBLE(me, FALSE);
        }
    }
}

// ---- Tornado, Black Hole: a point away from you that moves what's around it ----
// Both steer what they've caught with SET_ENTITY_VELOCITY every frame (the inverter's way, checked in game): a force
// once would be lost on a ped standing up or a car not yet awake. A ped still on its feet is first knocked into its
// ragdoll by a push, as the inverter does. The scan around the point is the one around you (the game's own nearby
// lists, nearest to you first), so its caps are higher here than the Force Field's.
constexpr int kFarPeds = 96, kFarVehicles = 64;
constexpr size_t kMaxCaught = 60;

struct Caught {
    Entity e;
    bool ped;
    double kicked;
};

bool inMag(const Entity& e) {
    for (const Vehicle& v : g_mag)
        if (v == e) return true;
    return false;
}

// What's within `radius` of `c` (flat distance), and no more than `below` under / `above` over it.
std::vector<Near> aroundPoint(Vector3 c, float radius, float below, float above, int affect) {
    std::vector<Near> out;
    const Vector3 me = game::coords(game::me());
    const float reach = std::min(250.f, game::dist(me, c) + radius + above);
    auto add = [&](const Entity& e) {
        if (!game::exists(e) || bodyguards::isBodyguard(e) || inMag(e)) return;
        const Vector3 p = game::coords(e);
        const float dx = p.x - c.x, dy = p.y - c.y;
        const float d = std::sqrt(dx * dx + dy * dy);
        if (d <= radius && p.z >= c.z - below && p.z <= c.z + above) out.push_back({e, p, d});
    };
    if (affect != 2)
        for (const Ped& p : game::nearbyPeds(reach, kFarPeds)) add(p);
    if (affect != 1)
        for (const Vehicle& v : game::nearbyVehicles(reach, kFarVehicles)) add(v);
    return out;
}

void catchNew(std::vector<Caught>& list, const std::vector<Near>& found, double now) {
    for (const Near& n : found) {
        if (list.size() >= kMaxCaught) return;
        bool known = false;
        for (const Caught& c : list)
            if (c.e == n.e) { known = true; break; }
        if (known) continue;
        const bool ped = ENTITY::IS_ENTITY_A_PED(n.e) != FALSE;
        if (ped) PED::SET_PED_CAN_RAGDOLL(n.e, TRUE);
        list.push_back({n.e, ped, 0.0});
        (void)now;
    }
}

// Sends one caught thing at `vel`; a ped still standing is knocked over first (at most every 0.6 s).
void steer(Caught& c, Vector3 vel, double now) {
    if (c.ped && !PED::IS_PED_RAGDOLL(c.e)) {
        if (now - c.kicked > 0.6) {
            push(c.e, vel.x * 0.3f, vel.y * 0.3f, 6.f);
            c.kicked = now;
        }
        return;
    }
    ENTITY::FREEZE_ENTITY_POSITION(c.e, FALSE);
    ENTITY::SET_ENTITY_VELOCITY(c.e, vel);
}

void releaseAll(std::vector<Caught>& list) {
    for (Caught& c : list)
        if (game::exists(c.e)) ENTITY::SET_ENTITY_HAS_GRAVITY(c.e, TRUE);
    list.clear();
}

// Where a line from `from` to `to` first hits (the Explosive rounds' probe, weapons.cpp), and what it hit.
// flags: 1 the map, 2 vehicles, 16 props; -1 everything.
bool probe(Vector3 from, Vector3 to, int flags, const Entity& ignore, Vector3* at, Entity* hitEnt) {
    const int h = SHAPETEST::START_EXPENSIVE_SYNCHRONOUS_SHAPE_TEST_LOS_PROBE(from, to, flags, ignore, 7);
    alignas(16) uint64_t hit[2] = {}, end[2] = {}, normal[2] = {}, ent[2] = {};
    const uint32_t st = vh::invoke<uint32_t>(0xAEF704E212175383ull, h, hit, end, normal, ent, FALSE);
    if (st != 2 || !(hit[0] & 0xFF)) return false;
    memcpy(at, end, sizeof(Vector3));
    if (hitEnt) { hitEnt->a = ent[0]; hitEnt->b = ent[1]; }
    return true;
}

// Where the camera's line hits, and what it hit.
bool cameraHit(float range, Vector3* at, Entity* hitEnt) {
    const Vector3 from = CAM::GET_GAMEPLAY_CAM_COORD();
    const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    const Vector3 to = game::vec(from.x + d.x * range, from.y + d.y * range, from.z + d.z * range);
    return probe(from, to, -1, game::me(), at, hitEnt);
}

// The ground under a point, or `fallback` (a probe that failed, or found a roof far off).
float groundAt(Vector3 at, float fallback) {
    float gz = 0.f;
    return game::groundZ(at, &gz) && std::fabs(gz - fallback) < 60.f ? gz : fallback;
}

// A point on screen: a few small squares, drawn while the world is shown.
void dot(Vector3 w, float px, uint32_t rgba) {
    float sx, sy;
    if (!game::worldToScreen(w, &sx, &sy)) return;
    ui::rect(sx - ui::PX(px * 0.5f), sy - ui::PY(px * 0.5f), ui::PX(px), ui::PY(px), rgba);
}

// The drawing moves 10 times a second, not every frame (npc.cpp: moved every frame it repainted the overlay each frame).
double stepped(double now) { return std::floor(now * 10.0) / 10.0; }

// ---- The game's particle effects (research/sandbox/NOTES.md (particle effects)) ----
// The SDK has no START_PARTICLE_FX_*; these unnamed natives are them (checked in game, 2026-12-13). Names are joaat
// hashes; every effect here is in the `core` asset, which the game keeps loaded. A looped effect started at a point
// is moved with SET_PARTICLE_FX_LOOPED_OFFSETS (world position): moving it fast leaves a trail of its particles.
namespace pfx {
constexpr uint32_t kCore = 0xC27BFEA1u;  // joaat("core")
constexpr uint64_t kLoopedAt = 0x98DF1D7AC33CD18Cull, kOnceAt = 0xAEF262DAD70A4BA1ull;
std::vector<int> g_live;  // every looped effect running, written to the reload file

bool ready() {
    if (STREAMING::HAS_NAMED_PTFX_ASSET_LOADED(kCore)) return true;
    STREAMING::REQUEST_NAMED_PTFX_ASSET(kCore);
    return false;
}
int start(uint32_t fx, Vector3 at, float scale) {
    if (!ready()) return 0;
    GRAPHICS::USE_PARTICLE_FX_ASSET(int(kCore));
    const int h = vh::invoke<int>(kLoopedAt, int(fx), at, Vector3{}, scale, FALSE, FALSE, FALSE, FALSE, 0);
    if (h > 0) g_live.push_back(h);
    return h;
}
// On an entity, `off` from its centre (follows it). The torch flame burned on the player (research/sandbox/NOTES.md).
int onEntity(uint32_t fx, const Entity& e, Vector3 off, float scale) {
    if (!ready()) return 0;
    GRAPHICS::USE_PARTICLE_FX_ASSET(int(kCore));
    const int h = vh::invoke<int>(0x5841BD5608DDAE5Full, int(fx), e, off, Vector3{}, scale, FALSE, FALSE, FALSE, FALSE, 0);
    if (h > 0) g_live.push_back(h);
    return h;
}
void once(uint32_t fx, Vector3 at, float scale) {
    if (!ready()) return;
    GRAPHICS::USE_PARTICLE_FX_ASSET(int(kCore));
    vh::invoke<int>(kOnceAt, int(fx), at, Vector3{}, scale, FALSE, FALSE, FALSE, FALSE, 0);
}
void stopHandle(int h) {
    GRAPHICS::STOP_PARTICLE_FX_LOOPED(h, FALSE);
    GRAPHICS::REMOVE_PARTICLE_FX(h, FALSE);
}
// Stops it making particles; the ones made stay and fade (stop() also removes them).
void release(int& h) {
    if (h <= 0) return;
    GRAPHICS::STOP_PARTICLE_FX_LOOPED(h, FALSE);
    g_live.erase(std::remove(g_live.begin(), g_live.end(), h), g_live.end());
    h = 0;
}
void stop(int& h) {
    if (h <= 0) return;
    stopHandle(h);
    g_live.erase(std::remove(g_live.begin(), g_live.end(), h), g_live.end());
    h = 0;
}

// A set of looped effects that follow points the owner sets each frame; started when shown, stopped when not.
struct Emitter { int h = 0; uint32_t fx = 0; float scale = 1.f; float r[4] = {}; };
// An emitter with its own random numbers (each one's path differs a little from the others').
Emitter make(uint32_t fx, float scale) {
    Emitter e{0, fx, scale};
    for (float& v : e.r) v = float(rand() % 1000) / 1000.f;
    return e;
}
void place(Emitter& e, Vector3 at) {
    if (e.h > 0 && !GRAPHICS::DOES_PARTICLE_FX_LOOPED_EXIST(e.h)) stop(e.h);
    if (e.h <= 0) e.h = start(e.fx, at, e.scale);
    else GRAPHICS::SET_PARTICLE_FX_LOOPED_OFFSETS(e.h, at, Vector3{});
}
void stopAll(std::vector<Emitter>& set) {
    for (Emitter& e : set) stop(e.h);
}
}  // namespace pfx

const char* const kLooks[] = {"Game Effects", "Screen Drawing", "Nothing"};

// ---- Tornado ----
const char* const kTornadoMoves[] = {"Wanders Around You", "Follows You", "Stays Put"};
bool g_tornado = false;
int g_tLook = 0;  // kLooks
float g_tRadius = 18.f, g_tHeight = 45.f, g_tSpin = 25.f, g_tLift = 12.f, g_tSpeed = 6.f, g_tRange = 60.f;
int g_tMove = 0, g_tAffect = 0;
Vector3 g_tc{}, g_tTarget{};  // the foot of the funnel, and where it heads
bool g_tPlaced = false;
double g_tScan = 0, g_tRetarget = 0, g_tLast = 0;
std::vector<Caught> g_tCaught;
struct Flung { Entity e; double until; };
std::vector<Flung> g_tFlung;  // thrown out at the top: not caught again for a moment, so it falls

void placeTornado(Vector3 at) {
    g_tc = game::vec(at.x, at.y, groundAt(at, at.z));
    g_tTarget = g_tc;
    g_tPlaced = true;
}

void tornadoAhead() {
    const Ped me = game::me();
    const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    const Vector3 c = game::coords(me);
    float fx = d.x, fy = d.y;
    const float l = std::sqrt(fx * fx + fy * fy);
    if (l < 0.1f) { fx = 0.f; fy = 1.f; } else { fx /= l; fy /= l; }
    placeTornado(game::vec(c.x + fx * 40.f, c.y + fy * 40.f, c.z));
}

void tornadoHere() {
    Vector3 at;
    if (cameraHit(300.f, &at, nullptr)) placeTornado(at); else tornadoAhead();
    if (!g_tornado) { g_tornado = true; }
}

void tornadoTick(double now) {
    const double dt = std::min(0.1, std::max(0.0, now - g_tLast));
    g_tLast = now;
    if (!g_tornado) {
        if (!g_tCaught.empty()) releaseAll(g_tCaught);
        g_tPlaced = false;
        return;
    }
    if (!g_tPlaced) tornadoAhead();
    const Vector3 me = game::coords(game::me());
    // Moving: toward a spot around you, a new one when it's reached (or every 8 s); or toward you.
    if (g_tMove == 0 && (now >= g_tRetarget || game::dist(g_tc, g_tTarget) < 3.f)) {
        const float a = float(rand()) / RAND_MAX * 6.2831853f;
        const float d = g_tRange * std::sqrt(float(rand()) / RAND_MAX);
        g_tTarget = game::vec(me.x + std::cos(a) * d, me.y + std::sin(a) * d, me.z);
        g_tRetarget = now + 8.0;
    } else if (g_tMove == 1) {
        g_tTarget = me;
    }
    Vector3 mv = game::vec(0.f, 0.f, 0.f);
    if (g_tMove != 2) {
        const float dx = g_tTarget.x - g_tc.x, dy = g_tTarget.y - g_tc.y;
        const float l = std::sqrt(dx * dx + dy * dy);
        if (l > 1.f) {
            mv = game::vec(dx / l * g_tSpeed, dy / l * g_tSpeed, 0.f);
            g_tc.x += mv.x * float(dt);
            g_tc.y += mv.y * float(dt);
        }
    }
    // New catches ten times a second; the ground under the funnel with them.
    if (now >= g_tScan) {
        g_tScan = now + 0.1;
        g_tc.z = groundAt(g_tc, g_tc.z);
        g_tFlung.erase(std::remove_if(g_tFlung.begin(), g_tFlung.end(),
                                      [&](const Flung& f) { return now > f.until || !game::exists(f.e); }),
                       g_tFlung.end());
        std::vector<Near> found = aroundPoint(g_tc, g_tRadius, 5.f, g_tHeight, g_tAffect);
        found.erase(std::remove_if(found.begin(), found.end(),
                                   [](const Near& n) {
                                       for (const Flung& f : g_tFlung)
                                           if (f.e == n.e) return true;
                                       return false;
                                   }),
                    found.end());
        catchNew(g_tCaught, found, now);
    }
    // Each caught thing: around the funnel, drawn to the radius it has at that height (narrow at the foot, wide at the
    // top), carried up; at the top it's thrown out and falls.
    for (size_t i = 0; i < g_tCaught.size();) {
        Caught& c = g_tCaught[i];
        if (!game::exists(c.e)) { g_tCaught[i] = g_tCaught.back(); g_tCaught.pop_back(); continue; }
        const Vector3 p = game::coords(c.e);
        float rx = p.x - g_tc.x, ry = p.y - g_tc.y;
        float l = std::sqrt(rx * rx + ry * ry);
        if (l < 0.3f) { rx = 1.f; ry = 0.f; l = 1.f; } else { rx /= l; ry /= l; }
        const float h = p.z - g_tc.z;
        if (l > g_tRadius * 1.6f || h > g_tHeight) {
            if (h > g_tHeight) {  // out of the top: flung outward
                ENTITY::SET_ENTITY_VELOCITY(c.e, game::vec(rx * g_tSpin * 0.8f, ry * g_tSpin * 0.8f, 4.f));
                g_tFlung.push_back({c.e, now + 4.0});
            }
            ENTITY::SET_ENTITY_HAS_GRAVITY(c.e, TRUE);
            g_tCaught[i] = g_tCaught.back();
            g_tCaught.pop_back();
            continue;
        }
        const float share = std::max(0.f, std::min(1.f, h / std::max(g_tHeight, 1.f)));
        const float ring = g_tRadius * (0.25f + 0.6f * share);
        const float in = std::max(-g_tSpin * 0.5f, std::min(g_tSpin * 0.5f, (ring - l) * 1.5f));
        const Vector3 vel = game::vec(-ry * g_tSpin + rx * in + mv.x, rx * g_tSpin + ry * in + mv.y, g_tLift);
        steer(c, vel, now);
        ++i;
    }
}

// The camera's flat right-hand direction: a world radius turned into a width on screen.
Vector3 camRight() {
    const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    float rx = d.y, ry = -d.x;
    const float l = std::sqrt(rx * rx + ry * ry);
    if (l < 0.01f) return game::vec(1.f, 0.f, 0.f);
    return game::vec(rx / l, ry / l, 0.f);
}

// A world point and a world radius as a screen centre and a half width (screen fraction). False: behind the camera.
bool project(Vector3 w, float radius, Vector3 right, float* sx, float* sy, float* half) {
    float ex, ey;
    if (!game::worldToScreen(w, sx, sy)) return false;
    if (!game::worldToScreen(game::vec(w.x + right.x * radius, w.y + right.y * radius, w.z), &ex, &ey)) return false;
    *half = std::fabs(ex - *sx);
    return true;
}

// A filled round shape facing the camera, from horizontal strips.
void disc(Vector3 w, float radius, Vector3 right, uint32_t rgba, int strips = 16) {
    float sx, sy, half;
    if (!project(w, radius, right, &sx, &sy, &half) || half < 0.0005f) return;
    const float halfY = half * ui::winAspect();
    const float h = 2.f * halfY / strips;
    for (int k = 0; k < strips; ++k) {
        const float t = -1.f + (k + 0.5f) * 2.f / strips;
        const float w2 = half * std::sqrt(std::max(0.f, 1.f - t * t));
        ui::rect(sx - w2, sy + t * halfY - h * 0.5f, w2 * 2.f, h + 0.0005f, rgba);
    }
}

uint32_t withAlpha(uint32_t rgb, uint32_t a) { return (rgb << 8) | a; }

void tornadoDraw(double now) {
    if (!g_tornado || !g_tPlaced || g_tLook != 1 || ui::hidden()) return;
    const float t = float(stepped(now));
    const Vector3 right = camRight();
    // The body: a translucent funnel, swaying, narrow at the ground and wide at the top; a darker core inside it.
    constexpr int kLevels = 28;
    float px = 0, py = 0, ph = 0, pc = 0;
    bool have = false;
    for (int lv = 0; lv <= kLevels; ++lv) {
        const float share = lv / float(kLevels);
        const float ring = g_tRadius * (0.25f + 0.6f * share);
        const float sway = std::sin(t * 0.9f + share * 3.f) * g_tRadius * 0.12f * share;
        const Vector3 c = game::vec(g_tc.x + right.x * sway, g_tc.y + right.y * sway, g_tc.z + share * g_tHeight);
        float sx, sy, half;
        if (!project(c, ring, right, &sx, &sy, &half)) { have = false; continue; }
        if (have) {
            const float top = std::min(py, sy), bottom = std::max(py, sy);
            const float cx = (px + sx) * 0.5f, hw = (ph + half) * 0.5f;
            const float hh = bottom - top + 0.0008f;
            ui::rect(cx - hw, top, hw * 2.f, hh, withAlpha(0x8C8578, 0x48));
            ui::rect(cx - hw * 0.55f, top, hw * 1.1f, hh, withAlpha(0x5E5850, 0x40));
            ui::rect(cx - hw * 0.2f, top, hw * 0.4f, hh, withAlpha(0x3E3A35, 0x38));
        }
        px = sx; py = sy; ph = half; pc = share;
        have = true;
    }
    (void)pc;
    // Spiral streaks going round it, lighter dust.
    for (int arm = 0; arm < 5; ++arm)
        for (int k = 0; k < 26; ++k) {
            const float share = k / 26.f;
            const float ring = g_tRadius * (0.25f + 0.6f * share);
            const float a = t * g_tSpin / std::max(ring, 1.f) + arm * 1.2566f + share * 7.f;
            const float sway = std::sin(t * 0.9f + share * 3.f) * g_tRadius * 0.12f * share;
            dot(game::vec(g_tc.x + right.x * sway + std::cos(a) * ring, g_tc.y + right.y * sway + std::sin(a) * ring,
                          g_tc.z + share * g_tHeight),
                3.f + 3.f * share, withAlpha(0xC8C0B0, 0x70));
        }
    // The dust cloud where it touches the ground.
    for (int k = 0; k < 3; ++k)
        disc(game::vec(g_tc.x, g_tc.y, g_tc.z + 1.f + k), g_tRadius * (0.9f - k * 0.2f), right, withAlpha(0x9A8C78, 0x30), 10);
}

// The Game Effects look: smoke emitters climbing a turning spiral (each leaves a trail of its smoke, so the funnel
// draws itself), and dirt blown out where it touches the ground. Moved every frame.
// Arms per level grow exponentially with the funnel: 5 at 10 m across, 15 at 20 m (x3 every 10 m), from 3 up to 15.
// The cap is the game's limit on one effect's particles: 40 emitters of this smoke broke every trail into blobs.
constexpr int kTLevels = 4;
int tornadoArms() {
    const float across = g_tRadius * 2.f;
    return std::clamp(int(std::lround(5.f * std::pow(3.f, (across - 10.f) / 10.f))), 3, 15);
}
// A level's height as a share of the funnel: the lowest sits by the ground, the highest near the top.
float tornadoLevel(int lv) { return 0.04f + 0.86f * lv / float(kTLevels - 1); }
std::vector<pfx::Emitter> g_tFx;
int g_tArms = 0;  // the arms g_tFx was made for
void tornadoFx(double now) {
    if (!g_tornado || !g_tPlaced || g_tLook != 0) {
        if (!g_tFx.empty()) { pfx::stopAll(g_tFx); g_tFx.clear(); }
        return;
    }
    const int kTArms = tornadoArms();
    if (kTArms != g_tArms && !g_tFx.empty()) { pfx::stopAll(g_tFx); g_tFx.clear(); }  // Radius changed
    if (g_tFx.empty()) {
        g_tArms = kTArms;
        static const uint32_t smoke = util::joaat("veh_engine_smoke_plane"), dirt = util::joaat("veh_air_downwash_dirt");
        for (int i = 0; i < kTArms * kTLevels; ++i) {
            const float share = tornadoLevel(i % kTLevels);
            g_tFx.push_back(pfx::make(smoke, 2.f + 1.5f * share));  // bigger puffs: denser, darker
        }
        g_tFx.push_back(pfx::make(dirt, std::max(1.f, g_tRadius / 8.f)));
    }
    const float t = float(now);
    for (int i = 0; i < kTArms * kTLevels; ++i) {
        const int arm = i / kTLevels, lv = i % kTLevels;
        const float share = tornadoLevel(lv);
        const float ring = g_tRadius * (0.25f + 0.6f * share);
        const float a = t * g_tSpin / std::max(ring, 1.f) + arm * 6.2831853f / kTArms + share * 2.f;
        const float sway = std::sin(t * 0.9f + share * 3.f) * g_tRadius * 0.12f * share;
        // Each arm sweeps up and down across its level's band (out of step with its neighbours), so the trails fill
        // the height between levels instead of leaving flat rings with sky between them.
        const float band = g_tHeight * 0.86f / (kTLevels - 1);
        const float bob = std::sin(t * 1.3f + arm * 2.399963f + lv * 1.1f) * band * 0.5f;
        pfx::place(g_tFx[i], game::vec(g_tc.x + std::cos(a) * ring + sway, g_tc.y + std::sin(a) * ring,
                                       g_tc.z + std::max(share * g_tHeight + bob, 1.f)));
    }
    pfx::place(g_tFx.back(), game::vec(g_tc.x, g_tc.y, g_tc.z + 0.5f));
}

// ---- Black Hole ----
bool g_hole = false, g_holeSwallow = true;
int g_hLook = 0;  // kLooks
float g_hRadius = 40.f, g_hPull = 20.f, g_hSwirl = 0.3f, g_hLift = 8.f, g_hCore = 3.f;
int g_hAffect = 0, g_hSwallowed = 0;
Vector3 g_hc{};
bool g_hPlaced = false;
double g_hScan = 0;
std::vector<Caught> g_hCaught;

// Swallowed things are deleted, but not the game's own story ones (a mission's ped or car): those stay at the core.
bool swallowable(const Entity& e) {
    return !ENTITY::IS_ENTITY_A_MISSION_ENTITY(e) || game::spawnedByKerosene(e);
}

void placeHole(Vector3 ground) {
    g_hc = game::vec(ground.x, ground.y, ground.z + g_hLift);
    g_hPlaced = true;
}

void holeHere() {
    Vector3 at;
    if (!cameraHit(300.f, &at, nullptr)) {
        const Vector3 from = CAM::GET_GAMEPLAY_CAM_COORD();
        const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
        at = game::vec(from.x + d.x * 40.f, from.y + d.y * 40.f, from.z + d.z * 40.f);
        at.z = groundAt(at, at.z);
    }
    placeHole(at);
    g_hole = true;
}

void holeTick(double now) {
    if (!g_hole) {
        if (!g_hCaught.empty()) releaseAll(g_hCaught);
        g_hPlaced = false;
        return;
    }
    if (!g_hPlaced) holeHere();
    if (now >= g_hScan) {
        g_hScan = now + 0.1;
        catchNew(g_hCaught, aroundPoint(g_hc, g_hRadius, g_hRadius, g_hRadius, g_hAffect), now);
    }
    // Toward the core, faster the closer it gets, with a little swirl; inside the core it's gone (or held there).
    for (size_t i = 0; i < g_hCaught.size();) {
        Caught& c = g_hCaught[i];
        if (!game::exists(c.e)) { g_hCaught[i] = g_hCaught.back(); g_hCaught.pop_back(); continue; }
        const Vector3 p = game::coords(c.e);
        const float dx = g_hc.x - p.x, dy = g_hc.y - p.y, dz = g_hc.z - p.z;
        const float d = std::sqrt(dx * dx + dy * dy + dz * dz);
        if (d > g_hRadius * 1.3f) {
            ENTITY::SET_ENTITY_HAS_GRAVITY(c.e, TRUE);
            g_hCaught[i] = g_hCaught.back();
            g_hCaught.pop_back();
            continue;
        }
        if (d < g_hCore) {
            if (g_holeSwallow && swallowable(c.e)) {
                Entity del = c.e;
                if (game::deleteEntity(del)) ++g_hSwallowed;
                g_hCaught[i] = g_hCaught.back();
                g_hCaught.pop_back();
                continue;
            }
            ENTITY::SET_ENTITY_HAS_GRAVITY(c.e, FALSE);
            ENTITY::SET_ENTITY_VELOCITY(c.e, game::vec(dx, dy, dz));
            ++i;
            continue;
        }
        const float ux = dx / d, uy = dy / d, uz = dz / d;
        const float speed = g_hPull * (0.4f + 0.6f * (1.f - std::min(1.f, d / g_hRadius))) + 2.f;
        const float sw = speed * g_hSwirl;
        steer(c, game::vec(ux * speed - uy * sw, uy * speed + ux * sw, uz * speed), now);
        ++i;
    }
}

// The end: a big blast at the core, and everything still around it thrown outward.
void collapse() {
    if (!g_hole || !g_hPlaced) { util::notify("No black hole open"); return; }
    const Vector3 c = g_hc;
    std::vector<Caught> list;
    list.swap(g_hCaught);
    g_hole = false;
    g_hPlaced = false;
    for (Caught& k : list)
        if (game::exists(k.e)) ENTITY::SET_ENTITY_HAS_GRAVITY(k.e, TRUE);
    FIRE::ADD_EXPLOSION(c, 2, 3.f, TRUE, FALSE, 1.5f);
    for (const Near& n : aroundPoint(game::vec(c.x, c.y, c.z - g_hRadius), g_hRadius, 0.f, g_hRadius * 2.f, g_hAffect))
        pushAway(n, c, g_hRadius, 80.f, 0.5f);
    util::log("sandbox: black hole collapsed, %d swallowed while it was open", g_hSwallowed);
    g_hSwallowed = 0;
}

// The Game Effects look: a dark ball of smoke at the core (emitters circling it tightly on tilted orbits), electric
// sparks and crackle there, a purple light, and a wider ring of smoke and sparks turning fast around it (the trails
// draw the accretion disc). Moved every frame. The game's smoke ignores SET_PARTICLE_FX_LOOPED_COLOUR (it stays
// grey); the light gives the purple.
constexpr int kHCore = 8, kHRing = 10, kHSparks = 6;
std::vector<pfx::Emitter> g_hFx;
void holeFx(double now) {
    if (!g_hole || !g_hPlaced || g_hLook != 0) {
        if (!g_hFx.empty()) { pfx::stopAll(g_hFx); g_hFx.clear(); }
        return;
    }
    static const uint32_t smoke = util::joaat("veh_engine_smoke_plane"),
                          sparks = util::joaat("ent_amb_electric_sparks_lrg"),
                          crackle = util::joaat("ent_amb_electric_crackle"),
                          burst = util::joaat("ent_anm_electric_sparks_burst_loop");
    if (g_hFx.empty()) {
        for (int i = 0; i < kHCore; ++i) g_hFx.push_back(pfx::make(smoke, 1.5f + g_hCore * 0.4f));
        for (int i = 0; i < kHRing; ++i) g_hFx.push_back(pfx::make(i % 3 == 2 ? sparks : smoke, i % 3 == 2 ? 1.5f : 2.f));
        g_hFx.push_back(pfx::make(crackle, 1.f + g_hCore * 0.3f));
        g_hFx.push_back(pfx::make(burst, 1.f + g_hCore * 0.3f));
        for (int i = 0; i < kHSparks; ++i) g_hFx.push_back(pfx::make(i % 2 ? burst : sparks, 2.5f));
    }
    const float t = float(now);
    for (int i = 0; i < kHCore; ++i) {  // the core: tight orbits in planes turned every which way
        const float* r = g_hFx[i].r;
        const float rad = g_hCore * (0.4f + 0.3f * r[0]);
        const float a = t * (4.f + 3.f * r[1]) + r[2] * 6.2831853f;
        const float tiltA = r[3] * 3.14159f, tiltB = r[0] * 6.2831853f;  // the orbit plane's tilt and its direction
        const float x = std::cos(a) * rad, y = std::sin(a) * rad * std::cos(tiltA), z = std::sin(a) * rad * std::sin(tiltA);
        pfx::place(g_hFx[i], game::vec(g_hc.x + x * std::cos(tiltB) - y * std::sin(tiltB),
                                       g_hc.y + x * std::sin(tiltB) + y * std::cos(tiltB), g_hc.z + z));
    }
    const float ring = g_hCore * 2.5f + 2.f;
    for (int i = 0; i < kHRing; ++i) {  // the disc: nearly flat, faster inside
        const float* r = g_hFx[kHCore + i].r;
        const float rr = ring * (0.75f + 0.5f * r[0]);
        const float a = t * 2.2f * ring / rr + i * 6.2831853f / kHRing + r[1];
        pfx::place(g_hFx[kHCore + i], game::vec(g_hc.x + std::cos(a) * rr, g_hc.y + std::sin(a) * rr,
                                                g_hc.z + std::sin(a * 2.f + t + r[2] * 6.28f) * 0.6f));
    }
    pfx::place(g_hFx[kHCore + kHRing], g_hc);
    pfx::place(g_hFx[kHCore + kHRing + 1], g_hc);
    for (int i = 0; i < kHSparks; ++i) {  // sparks on the edge of the dark ball, slowly going around (lightning)
        pfx::Emitter& e = g_hFx[kHCore + kHRing + 2 + i];
        const float a = t * (0.6f + e.r[0]) + i * 6.2831853f / kHSparks, b = (e.r[1] - 0.5f) * 2.4f;
        const float rad = g_hCore * 1.1f;
        pfx::place(e, game::vec(g_hc.x + std::cos(a) * std::cos(b) * rad, g_hc.y + std::sin(a) * std::cos(b) * rad,
                                g_hc.z + std::sin(b) * rad));
    }
    // A purple light at the core, flickering; drawn each frame.
    const float flick = 0.75f + 0.25f * std::sin(t * 23.f) * std::sin(t * 7.f);
    GRAPHICS::DRAW_LIGHT_WITH_RANGE(g_hc, 150, 60, 255, g_hCore * 8.f + 15.f, 250.f * flick);  // ~100 is dim, 1000 floods
}

void holeDraw(double now) {
    if (!g_hole || !g_hPlaced || g_hLook != 1 || ui::hidden()) return;
    const float t = float(stepped(now));
    const Vector3 right = camRight();
    // The glow around it, back to front.
    disc(g_hc, g_hCore * 3.2f, right, withAlpha(0x6A2CA0, 0x22), 20);
    disc(g_hc, g_hCore * 2.3f, right, withAlpha(0xC0602A, 0x30), 20);
    // The disc of matter: a flat ring around it (seen tilted, as it is in the world), turning, hotter on the inside. Its far
    // half goes behind the hole, its near half in front.
    const Vector3 cam = CAM::GET_GAMEPLAY_CAM_COORD();
    const float centre = game::dist(cam, g_hc);
    auto ring = [&](bool nearHalf) {
    for (int band = 0; band < 4; ++band) {
        const float r = g_hCore * (1.25f + band * 0.35f);
        const float turn = t * (2.2f - band * 0.35f);
        const uint32_t col = band == 0 ? withAlpha(0xFFE6A0, 0xD0) : band == 1 ? withAlpha(0xFFB050, 0xB0)
                           : band == 2 ? withAlpha(0xE07030, 0x90) : withAlpha(0xA04020, 0x70);
        const int n = 40 + band * 8;
        for (int k = 0; k < n; ++k) {
            const float a = turn + k * 6.2831853f / n;
            const Vector3 w = game::vec(g_hc.x + std::cos(a) * r, g_hc.y + std::sin(a) * r,
                                        g_hc.z + std::sin(a * 3.f + band) * 0.08f);
            if ((game::dist(cam, w) < centre) != nearHalf) continue;
            dot(w, band == 0 ? 6.f : 5.f, col);
        }
    }
    };
    ring(false);
    // The hole itself: black, over the far half of its disc.
    disc(g_hc, g_hCore * 1.08f, right, 0x00000060u, 24);
    disc(g_hc, g_hCore, right, 0x000000FAu, 24);
    ring(true);
}

// ---- Telekinesis ----
float g_tkDist = 8.f, g_tkThrow = 60.f, g_tkRange = 80.f;
Entity g_held;
bool g_heldPed = false;
double g_heldKick = 0;

void letGo() {
    if (game::exists(g_held)) ENTITY::SET_ENTITY_HAS_GRAVITY(g_held, TRUE);
    g_held = Entity{};
}

void grab() {
    Vector3 at;
    Entity e;
    if (!cameraHit(g_tkRange, &at, &e) || !e.valid() || !game::exists(e)) e = game::aimedEntity();
    if (!e.valid() || !game::exists(e)) { util::notify("Nothing to grab there: look at a ped, a vehicle or a prop"); return; }
    // A ped in a vehicle: the vehicle comes with them.
    if (ENTITY::IS_ENTITY_A_PED(e) && PED::IS_PED_IN_ANY_VEHICLE(e, FALSE, FALSE, FALSE)) {
        const Entity v = PED::GET_VEHICLE_PED_IS_USING(e, FALSE);
        if (game::exists(v)) e = v;
    }
    if (e == game::me() || e == game::vehicle() || bodyguards::isBodyguard(e) || inMag(e)) {
        util::notify("Can't grab that");
        return;
    }
    if (!ENTITY::IS_ENTITY_A_PED(e) && !ENTITY::IS_ENTITY_A_VEHICLE(e) && !ENTITY::IS_ENTITY_AN_OBJECT(e)) {
        util::notify("Nothing to grab there: look at a ped, a vehicle or a prop");
        return;
    }
    g_held = e;
    g_heldPed = ENTITY::IS_ENTITY_A_PED(e) != FALSE;
    g_heldKick = 0;
    if (g_heldPed) PED::SET_PED_CAN_RAGDOLL(e, TRUE);
    ENTITY::FREEZE_ENTITY_POSITION(e, FALSE);
    ENTITY::SET_ENTITY_DYNAMIC(e, TRUE);
    ENTITY::SET_ENTITY_HAS_GRAVITY(e, FALSE);
}

void throwHeld() {
    const Entity e = g_held;
    letGo();
    if (!game::exists(e)) return;
    const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    startBoost(e, game::vec(d.x * g_tkThrow, d.y * g_tkThrow, d.z * g_tkThrow));
}

void grabOrThrow() {
    if (g_held.valid() && game::exists(g_held)) throwHeld(); else grab();
}

// Held: steered every frame to a spot in front of the camera, Hold Distance away; it follows the aim.
void tkTick(double now) {
    if (!g_held.valid()) return;
    if (!game::exists(g_held)) { g_held = Entity{}; return; }
    if (g_heldPed && !PED::IS_PED_RAGDOLL(g_held) && now - g_heldKick > 0.6) {
        push(g_held, 0.f, 0.f, 5.f);  // knocked off its feet, as the Gravity Inverter does
        g_heldKick = now;
    }
    const Vector3 from = CAM::GET_GAMEPLAY_CAM_COORD();
    const Vector3 d = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    const Ped me = game::me();
    // The camera is a few metres behind you: the distance counts from you, so it's in front of you, not of the lens.
    const float back = game::dist(from, game::coords(me));
    const float reach = g_tkDist + back;
    const Vector3 want = game::vec(from.x + d.x * reach, from.y + d.y * reach, from.z + d.z * reach);
    const Vector3 p = game::coords(g_held);
    float vx = (want.x - p.x) * 8.f, vy = (want.y - p.y) * 8.f, vz = (want.z - p.z) * 8.f;
    const float l = std::sqrt(vx * vx + vy * vy + vz * vz);
    if (l > 60.f) { vx *= 60.f / l; vy *= 60.f / l; vz *= 60.f / l; }
    ENTITY::SET_ENTITY_VELOCITY(g_held, game::vec(vx, vy, vz));
}

// ---- Fire Trail ----
// Fires where you were a moment ago (never under you), Spacing apart, as you run or drive. The SDK has no
// REMOVE_SCRIPT_FIRE: the oldest is put out with STOP_FIRE_IN_RANGE at its spot when it's too old or too many.
// A script fire starts small and takes a few seconds to grow (in game: the trail looked odd), so each also gets the
// game's bonfire effect (research/sandbox/NOTES.md (particle effects)), full size at once, stopped with it.
bool g_fireTrail = false;
float g_ftSpacing = 2.5f, g_ftLife = 8.f, g_ftSize = 0.6f;
int g_ftMax = 30;
struct Fire {
    Vector3 at;
    double born;
    int fx = 0;  // the bonfire effect's handle
};
std::deque<Fire> g_fires;
std::deque<Fire> g_ftPath;  // where you've been, the last second
double g_ftNext = 0;

void putOut(Fire& f) {
    FIRE::STOP_FIRE_IN_RANGE(f.at, 1.2f);
    pfx::release(f.fx);  // its flames die down instead of vanishing
}

void clearFires() {
    for (Fire& f : g_fires) putOut(f);
    g_fires.clear();
    g_ftPath.clear();
}

void fireTick(double now) {
    while (!g_fires.empty() && (now - g_fires.front().born > g_ftLife || int(g_fires.size()) > g_ftMax)) {
        putOut(g_fires.front());
        g_fires.pop_front();
    }
    if (!g_fireTrail) {
        if (!g_ftPath.empty()) g_ftPath.clear();
        return;
    }
    if (now < g_ftNext) return;
    g_ftNext = now + 0.05;
    const Entity m = game::mover();
    const Vector3 here = game::coords(m);
    g_ftPath.push_back({here, now, 0});
    while (!g_ftPath.empty() && now - g_ftPath.front().born > 1.0) g_ftPath.pop_front();
    // The newest spot far enough behind you: 2.5 m on foot, 5 m behind a vehicle's centre.
    const float clear = game::vehicle().valid() ? 5.f : 2.5f;
    const Fire* spot = nullptr;
    for (auto it = g_ftPath.rbegin(); it != g_ftPath.rend(); ++it)
        if (game::dist(it->at, here) >= clear) { spot = &*it; break; }
    if (!spot) return;
    if (!g_fires.empty() && game::dist(g_fires.back().at, spot->at) < g_ftSpacing) return;
    Vector3 at = spot->at;
    at.z = groundAt(at, at.z - 1.f);
    FIRE::START_SCRIPT_FIRE(at, 25.f, Any(0), 1.0f, 0);  // the Incendiary rounds' fire (weapons.cpp): it burns things
    static const uint32_t bonfire = util::joaat("ent_amb_fire_bonfire");
    g_fires.push_back({at, now, pfx::ready() ? pfx::start(bonfire, at, g_ftSize) : 0});
}

// ---- Freeze Gun, Gravity Gun ----
// A shot (IS_PED_SHOOTING, the Vehicle Gun's test) at a ped, vehicle or prop: the camera's line finds it, as the gun
// modes on the Weapons page do. Freeze Gun: it stops where it is, in the air too; shoot it again to let it go.
// Gravity Gun: it loses its gravity and rises for Float Time, then falls.
bool g_freezeGun = false, g_gravGun = false;
float g_ggLift = 4.f, g_ggTime = 6.f;
double g_gunNext = 0;
std::vector<Entity> g_frozen;
struct Floating {
    Caught c;
    double until;
};
std::vector<Floating> g_floating;

Entity shotEntity() {
    Vector3 at;
    Entity e;
    if (!cameraHit(300.f, &at, &e) || !e.valid() || !game::exists(e)) e = game::aimedEntity();
    if (!e.valid() || !game::exists(e) || e == game::me() || e == game::vehicle() || bodyguards::isBodyguard(e) ||
        inMag(e))
        return Entity{};
    if (!ENTITY::IS_ENTITY_A_PED(e) && !ENTITY::IS_ENTITY_A_VEHICLE(e) && !ENTITY::IS_ENTITY_AN_OBJECT(e)) return Entity{};
    return e;
}

void unfreezeAll() {
    for (const Entity& e : g_frozen)
        if (game::exists(e)) ENTITY::FREEZE_ENTITY_POSITION(e, FALSE);
    g_frozen.clear();
}

void dropFloating() {
    for (Floating& f : g_floating)
        if (game::exists(f.c.e)) ENTITY::SET_ENTITY_HAS_GRAVITY(f.c.e, TRUE);
    g_floating.clear();
}

void freezeShot(const Entity& e) {
    auto it = std::find(g_frozen.begin(), g_frozen.end(), e);
    if (it != g_frozen.end()) {
        ENTITY::FREEZE_ENTITY_POSITION(e, FALSE);
        g_frozen.erase(it);
        return;
    }
    ENTITY::SET_ENTITY_VELOCITY(e, game::vec(0, 0, 0));
    ENTITY::FREEZE_ENTITY_POSITION(e, TRUE);
    g_frozen.push_back(e);
}

void gravityShot(const Entity& e, double now) {
    for (Floating& f : g_floating)
        if (f.c.e == e) { f.until = now + g_ggTime; return; }  // shot again: floats longer
    const bool ped = ENTITY::IS_ENTITY_A_PED(e) != FALSE;
    if (ped) PED::SET_PED_CAN_RAGDOLL(e, TRUE);
    ENTITY::FREEZE_ENTITY_POSITION(e, FALSE);
    ENTITY::SET_ENTITY_DYNAMIC(e, TRUE);
    ENTITY::SET_ENTITY_HAS_GRAVITY(e, FALSE);
    g_floating.push_back({{e, ped, 0.0}, now + g_ggTime});
}

extern bool g_ragGun, g_moneyGun;  // Ragdoll Gun, Money Gun: further down
void ragdollShot(const Entity& e, double now);
void moneyShot();

void gunsTick(double now) {
    if ((g_freezeGun || g_gravGun || g_ragGun || g_moneyGun) && now >= g_gunNext && PED::IS_PED_SHOOTING(game::me())) {
        g_gunNext = now + 0.15;
        const Entity e = g_freezeGun || g_gravGun || g_ragGun ? shotEntity() : Entity{};
        if (e.valid()) {
            if (g_freezeGun) freezeShot(e);
            else if (g_gravGun) gravityShot(e, now);
            else if (g_ragGun) ragdollShot(e, now);
        }
        if (g_moneyGun) moneyShot();
    }
    // Floating: up at Lift for the first second and a half, then a slow drift up until its time is over.
    for (size_t i = 0; i < g_floating.size();) {
        Floating& f = g_floating[i];
        if (!game::exists(f.c.e) || now > f.until) {
            if (game::exists(f.c.e)) ENTITY::SET_ENTITY_HAS_GRAVITY(f.c.e, TRUE);
            g_floating[i] = g_floating.back();
            g_floating.pop_back();
            continue;
        }
        const double age = g_ggTime - (f.until - now);
        steer(f.c, game::vec(0.f, 0.f, age < 1.5 ? g_ggLift : g_ggLift * 0.08f), now);
        ++i;
    }
    // Frozen things that are gone (deleted, cleaned up by the game) leave the list.
    g_frozen.erase(std::remove_if(g_frozen.begin(), g_frozen.end(), [](const Entity& e) { return !game::exists(e); }),
                   g_frozen.end());
}

// ---- Chain Explosions ----
// Every vehicle around you is watched; when one is wrecked (by anything), the ones within Chain Radius of it blow up
// a moment later, which wrecks them, which sets off theirs. Your own vehicle is never in the scan (nearbyVehicles).
bool g_chain = false;
float g_chainRadius = 8.f, g_chainDelay = 0.5f;
std::vector<Vehicle> g_chainAlive;
struct Fuse {
    Vehicle v;
    double at;
};
std::vector<Fuse> g_fuses;
double g_chainNext = 0;

void chainTick(double now) {
    for (size_t i = 0; i < g_fuses.size();) {
        if (now < g_fuses[i].at) { ++i; continue; }
        const Vehicle v = g_fuses[i].v;
        if (game::exists(v) && !ENTITY::IS_ENTITY_DEAD(v)) VEHICLE::EXPLODE_VEHICLE(v, TRUE, FALSE, Entity{});
        g_fuses[i] = g_fuses.back();
        g_fuses.pop_back();
    }
    if (!g_chain) {
        g_chainAlive.clear();
        return;
    }
    if (now < g_chainNext) return;
    g_chainNext = now + 0.1;
    std::vector<Vehicle> alive;
    std::vector<Vector3> blasts;
    for (const Vehicle& v : game::nearbyVehicles(150.f, 64)) {
        if (!game::exists(v)) continue;
        if (!ENTITY::IS_ENTITY_DEAD(v)) alive.push_back(v);
        else if (std::find(g_chainAlive.begin(), g_chainAlive.end(), v) != g_chainAlive.end())
            blasts.push_back(game::coords(v));  // wrecked since the last look
    }
    for (const Vector3& b : blasts)
        for (const Vehicle& v : alive) {
            if (game::dist(game::coords(v), b) > g_chainRadius) continue;
            bool lit = false;
            for (const Fuse& f : g_fuses) lit = lit || f.v == v;
            if (!lit) g_fuses.push_back({v, now + g_chainDelay * (0.6 + 0.8 * (rand() % 100) / 100.0)});
        }
    g_chainAlive.swap(alive);
}

// ---- Zombie Mode ----
// The peds around you are split once each: Infected Share of them turn (fists only, every other event ignored) and
// go after the nearest ped that didn't, and you too with Includes You; the others are left to run. Riot Mode's way of
// starting a fight (world.cpp: TASK_COMBAT_PED, again when they stop).
bool g_zombies = false, g_zYou = true;
int g_zShare = 50;
float g_zRadius = 60.f;
struct Turned {
    Ped p;
    bool zombie;
};
std::vector<Turned> g_turned;
double g_zNext = 0;

void stopZombies() {
    for (const Turned& t : g_turned)
        if (t.zombie && game::exists(t.p) && !PED::IS_PED_DEAD_OR_DYING(t.p, TRUE)) {
            PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(t.p, FALSE);
            TASK::CLEAR_PED_TASKS(t.p, FALSE, FALSE);
        }
    g_turned.clear();
}

void zombieTick(double now) {
    if (!g_zombies || now < g_zNext) return;
    g_zNext = now + 1.0;
    g_turned.erase(std::remove_if(g_turned.begin(), g_turned.end(), [](const Turned& t) { return !game::exists(t.p); }),
                   g_turned.end());
    for (const Near& n : around(g_zRadius, 1)) {
        if (PED::IS_PED_A_PLAYER(n.e) || PED::IS_PED_DEAD_OR_DYING(n.e, TRUE) || g_turned.size() >= 40) continue;
        bool known = false;
        for (const Turned& t : g_turned) known = known || t.p == n.e;
        if (known) continue;
        const bool z = rand() % 100 < g_zShare;
        if (z) {
            const uint32_t fists = WEAPON::_GET_DEFAULT_UNARMED_WEAPON_HASH(n.e);
            if (fists) WEAPON::SET_CURRENT_PED_WEAPON(n.e, fists, TRUE, 0, FALSE, FALSE, 0);
            PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(n.e, TRUE);
            PED::SET_PED_COMBAT_ATTRIBUTES(n.e, 46, TRUE);  // always fights
            PED::SET_PED_COMBAT_ATTRIBUTES(n.e, 5, TRUE);   // fights armed peds with its fists
        }
        g_turned.push_back({n.e, z});
    }
    const Ped me = game::me();
    const Vector3 mine = game::coords(me);
    for (const Turned& z : g_turned) {
        if (!z.zombie || PED::IS_PED_DEAD_OR_DYING(z.p, TRUE)) continue;
        const Vector3 at = game::coords(z.p);
        Ped target;
        float best = g_zYou ? game::dist(at, mine) : 1e9f;
        if (g_zYou) target = me;
        for (const Turned& t : g_turned) {
            if (t.zombie || PED::IS_PED_DEAD_OR_DYING(t.p, TRUE)) continue;
            const float d = game::dist(at, game::coords(t.p));
            if (d < best) { best = d; target = t.p; }
        }
        if (target.valid() && !PED::IS_PED_IN_COMBAT(z.p, target)) TASK::TASK_COMBAT_PED(z.p, target, 0, 0, 0, 0);
    }
}

// ---- Super Punch ----
// A punch (or a melee weapon's hit) that lands throws what it hit. Found in game (lab `melee`, 2026-12-13): on the frame
// a punch lands, the victim's health drops and HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY(victim, attacker) turns on; the
// attacker is IS_PED_IN_MELEE_COMBAT and GET_MELEE_TARGET_FOR_PED is the victim. A hit here is: health down since the
// last frame, damaged by you, and you in melee (or it's your melee target, or it's within arm's reach and you haven't
// fired for a moment): a shot from afar never counts. The flag is cleared once handled, so the next punch sets it again.
// A standing ped is knocked off its feet first (a small force), then thrown at Throw Speed once it's a ragdoll.
bool g_punch = false, g_punchWave = false;
float g_punchSpeed = 30.f, g_punchUp = 0.4f;
struct Punched {
    Entity e;
    Vector3 dir;
    double at, kicked, thrown;  // thrown: when the throw started (0: not yet)
    bool ped;
    float speed, up;
};
std::vector<Punched> g_punched;
std::vector<std::pair<Entity, int>> g_punchHp;  // health last frame, of what's within reach
double g_lastShot = 0;

void throwFrom(const Entity& e, Vector3 from, double now, float speed, float up) {
    for (const Punched& p : g_punched)
        if (p.e == e) return;
    const Vector3 at = game::coords(e);
    float dx = at.x - from.x, dy = at.y - from.y;
    const float l = std::sqrt(dx * dx + dy * dy);
    if (l < 0.05f) { dx = 0.f; dy = 1.f; } else { dx /= l; dy /= l; }
    const bool ped = ENTITY::IS_ENTITY_A_PED(e) != FALSE;
    if (ped) PED::SET_PED_CAN_RAGDOLL(e, TRUE);
    g_punched.push_back({e, game::vec(dx, dy, 0.f), now, 0.0, ped ? 0.0 : now, ped, speed, up});
}

void punchTick(double now) {
    const Ped by = game::me();
    if (by == game::me() && PED::IS_PED_SHOOTING(by)) g_lastShot = now;
    // Throws under way. A ped hit while standing plays its hit reaction first, which overrides a velocity (lab melee:
    // 30 m/s for one frame, then 5): it's kicked off its feet until it's a ragdoll (about half a second, up to 1.2 s),
    // then the throw's velocity is held for 0.2 s so it isn't lost.
    for (size_t i = 0; i < g_punched.size();) {
        Punched& p = g_punched[i];
        bool done = !game::exists(p.e) || now - p.at > 1.6;
        if (!done && p.thrown == 0) {
            if (PED::IS_PED_RAGDOLL(p.e) || now - p.at > 1.2) p.thrown = now;
            else if (now - p.kicked > 0.25) {
                push(p.e, p.dir.x * 4.f, p.dir.y * 4.f, 6.f);
                p.kicked = now;
            }
        }
        if (!done && p.thrown > 0) {
            const float v = p.speed;
            ENTITY::SET_ENTITY_VELOCITY(p.e, game::vec(p.dir.x * v, p.dir.y * v, v * p.up));
            done = now - p.thrown > 0.2;
        }
        if (done) {
            g_punched[i] = g_punched.back();
            g_punched.pop_back();
        } else ++i;
    }
    if (!g_punch) {
        g_punchHp.clear();
        return;
    }
    const Vector3 c = game::coords(by);
    const bool melee = PED::IS_PED_IN_MELEE_COMBAT(by) != FALSE;
    const Entity target = PED::GET_MELEE_TARGET_FOR_PED(by);
    std::vector<std::pair<Entity, int>> seen;
    auto look = [&](const Entity& e) {
        if (e == by || !game::exists(e) || bodyguards::isBodyguard(e)) return;
        const Vector3 at = game::coords(e);
        const float d = game::dist(at, c);
        if (d > 6.f) return;
        const int hp = ENTITY::GET_ENTITY_HEALTH(e);
        int was = hp;
        for (const auto& s : g_punchHp)
            if (s.first == e) was = s.second;
        seen.push_back({e, hp});
        if (hp >= was) return;
        const bool dmg = ENTITY::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY(e, by, TRUE, FALSE) != FALSE;
        const bool close = d < 3.f && now - g_lastShot > 0.5;
        if (!dmg) return;
        if (!melee && !(target == e) && !close) return;
        ENTITY::CLEAR_ENTITY_LAST_DAMAGE_ENTITY(e);
        throwFrom(e, c, now, g_punchSpeed, g_punchUp);
        util::log("sandbox: super punch %s at %.1f m (melee %d, target %d)", ENTITY::IS_ENTITY_A_PED(e) ? "ped" : "vehicle", d,
                  melee ? 1 : 0, target == e ? 1 : 0);
        if (g_punchWave)  // everyone else around the one hit goes too, half as hard
            for (const Near& n : around(8.f, 0)) {
                if (n.e == e || n.e == by || game::dist(n.at, at) > 6.f) continue;
                pushAway(n, at, 6.f, g_punchSpeed * 1.2f, 0.4f);
            }
    };
    for (const Ped& p : game::nearbyPeds(8.f, 24)) look(p);
    for (const Vehicle& v : game::nearbyVehicles(8.f, 12)) look(v);
    if (by != game::me()) look(game::me());
    g_punchHp.swap(seen);
}

// ---- Dash ----
// A short jump forward, now: on foot the way the camera looks, in a vehicle the way it faces (its speed kept). A line
// is probed ahead first (map, vehicles, props): a wall stops you just before it, never inside it. Then a line down from
// the new spot finds the floor there (not the roof above, as GET_GROUND_Z does from 1000 m): you land at the same
// height over it as now. In the air you stay at your height.
float g_dashDist = 12.f;

bool floorUnder(Vector3 at, const Entity& ignore, float* z) {
    Vector3 hit{};
    if (!probe(game::vec(at.x, at.y, at.z + 2.f), game::vec(at.x, at.y, at.z - 8.f), 1 | 2 | 16, ignore, &hit, nullptr))
        return false;
    *z = hit.z;
    return true;
}

void dash() {
    const Ped me = game::me();
    const Vehicle v = game::vehicle();
    const Entity m = game::exists(v) ? Entity(v) : Entity(me);
    const Vector3 c = game::coords(m);
    Vector3 dir;
    if (m == me) dir = game::rotToDir(CAM::GET_GAMEPLAY_CAM_ROT(2));
    else {
        const Vector3 f = game::offset(m, 0.f, 1.f, 0.f);
        dir = game::vec(f.x - c.x, f.y - c.y, 0.f);
    }
    const float l = std::sqrt(dir.x * dir.x + dir.y * dir.y);
    if (l < 0.01f) return;
    dir = game::vec(dir.x / l, dir.y / l, 0.f);
    const float half = m == me ? 0.4f : 2.8f;  // the body's front from its centre
    const Vector3 from = game::vec(c.x + dir.x * half, c.y + dir.y * half, c.z + 0.3f);
    float d = g_dashDist;
    Vector3 hit{};
    if (probe(from, game::vec(from.x + dir.x * d, from.y + dir.y * d, from.z), 1 | 2 | 16, m, &hit, nullptr))
        d = std::sqrt((hit.x - from.x) * (hit.x - from.x) + (hit.y - from.y) * (hit.y - from.y)) - 0.6f;
    if (d < 0.5f) { util::notify("Something is in the way"); return; }
    Vector3 to = game::vec(c.x + dir.x * d, c.y + dir.y * d, c.z);
    float here = 0.f, there = 0.f;
    if (!ENTITY::IS_ENTITY_IN_AIR(m) && floorUnder(c, m, &here) && floorUnder(to, m, &there)) to.z = there + (c.z - here);
    const float speed = ENTITY::GET_ENTITY_SPEED(m);
    ENTITY::SET_ENTITY_COORDS_NO_OFFSET(m, to, FALSE, FALSE, FALSE, -1.0f);
    if (m != me && speed > 1.f) VEHICLE::SET_VEHICLE_FORWARD_SPEED(v, speed, FALSE);
    util::log("sandbox: dash %.1f m%s", d, d < g_dashDist ? " (stopped before a wall)" : "");
}

// ---- Ignition Touch ----
// Peds you touch catch fire: START_ENTITY_FIRE (lab efire, 2026-12-13: its three extra arguments change nothing; the
// ped burns at about 20 health a second, on fire for as long as it lasts). Its own flames are hard to see, so each also
// gets the torch flame on its body (research/sandbox/NOTES.md) for a while. "Touch" is being within Touch Distance of you; in a vehicle,
// the vehicle touching them (IS_ENTITY_TOUCHING_ENTITY), or close at speed. Fireproof You puts you out at once.
bool g_ignite = false, g_igFireproof = true;
float g_igRange = 1.5f, g_igFlame = 6.f;
struct Lit {
    Entity e;
    double at;
    int fx;
};
std::vector<Lit> g_lit;
double g_igNext = 0;

void dimAll() {
    for (Lit& l : g_lit) pfx::release(l.fx);
    g_lit.clear();
}

void igniteTick(double now) {
    for (size_t i = 0; i < g_lit.size();) {
        Lit& l = g_lit[i];
        if (!game::exists(l.e) || now - l.at > g_igFlame) {
            pfx::release(l.fx);
            g_lit[i] = g_lit.back();
            g_lit.pop_back();
        } else ++i;
    }
    if (!g_ignite || now < g_igNext) return;
    g_igNext = now + 0.1;
    const Ped me = game::me();
    if (g_igFireproof && FIRE::IS_ENTITY_ON_FIRE(me)) FIRE::STOP_ENTITY_FIRE(me, TRUE, TRUE);
    const Vehicle v = game::vehicle();
    const bool driving = game::exists(v);
    const Vector3 c = game::coords(driving ? Entity(v) : Entity(me));
    const bool fast = driving && ENTITY::GET_ENTITY_SPEED(v) > 3.f;
    static const uint32_t torch = util::joaat("ent_amb_fire_torch");
    for (const Ped& p : game::nearbyPeds(driving ? 8.f : g_igRange + 2.f, 24)) {
        if (!game::exists(p) || bodyguards::isBodyguard(p)) continue;
        bool lit = false;
        for (const Lit& l : g_lit)
            if (l.e == p) lit = true;
        if (lit) continue;
        const float d = game::dist(game::coords(p), c);
        const bool touch = driving ? (ENTITY::IS_ENTITY_TOUCHING_ENTITY(v, p) || (fast && d < 3.f)) : d <= g_igRange;
        if (!touch) continue;
        FIRE::START_ENTITY_FIRE(p, 0.f, 0, 0);
        g_lit.push_back({p, now, pfx::onEntity(torch, p, game::vec(0.f, 0.f, 0.2f), 2.f)});
        util::log("sandbox: ignition touch: a ped at %.1f m%s", d, driving ? " (your vehicle)" : "");
    }
}

// ---- Ragdoll Gun ----
// A ped you shoot falls over, then is thrown at Knock Speed (Super Punch's throw). The SDK has no SET_PED_TO_RAGDOLL,
// and pushes alone never tip a standing ped that wasn't hit (lab sbxtest rag, 2026-12-13: shoved 12 m, never a ragdoll).
// TASK_KNOCKED_OUT(ped, 0, FALSE) makes it a ragdoll at once, but drops its health to 10: given back the next frame,
// and CLEAR_PED_TASKS at Down Time lets it stand up (about 1.7 s later). Keep Them Alive: the ped under your aim
// (GET_ENTITY_PLAYER_IS_FREE_AIMING_AT, or the camera's line) is invincible for a moment, so the bullet itself doesn't
// kill it; given back after 1 s.
bool g_ragGun = false, g_ragAlive = true;
float g_ragSpeed = 6.f, g_ragDown = 3.f;
struct Spared {
    Ped p;
    double until;
};
std::vector<Spared> g_spared;
struct Downed {
    Ped p;
    int hp;          // its health before the knockout
    double getUp;
};
std::vector<Downed> g_downed;

void spare(const Entity& e, double until) {
    if (!game::exists(e) || !ENTITY::IS_ENTITY_A_PED(e) || PED::IS_PED_A_PLAYER(e) || bodyguards::isBodyguard(e)) return;
    for (Spared& s : g_spared)
        if (s.p == e) { s.until = std::max(s.until, until); return; }
    ENTITY::SET_ENTITY_INVINCIBLE(e, TRUE);
    g_spared.push_back({e, until});
}

void unspareAll() {
    for (const Spared& s : g_spared)
        if (game::exists(s.p)) ENTITY::SET_ENTITY_INVINCIBLE(s.p, FALSE);
    g_spared.clear();
}

void ragdollShot(const Entity& e, double now) {
    if (!e.valid() || !ENTITY::IS_ENTITY_A_PED(e) || PED::IS_PED_DEAD_OR_DYING(e, TRUE)) return;
    if (g_ragAlive) spare(e, now + 1.5);
    bool already = false;
    for (Downed& d : g_downed)
        if (d.p == e) { d.getUp = now + g_ragDown; already = true; }
    if (!already) {
        const int hp = ENTITY::GET_ENTITY_HEALTH(e);
        if (!PED::IS_PED_A_PLAYER(e)) {
            PED::SET_PED_CAN_RAGDOLL(e, TRUE);
            TASK::TASK_KNOCKED_OUT(e, 0, FALSE);
            g_downed.push_back({e, hp, now + g_ragDown});
        }
    }
    throwFrom(e, CAM::GET_GAMEPLAY_CAM_COORD(), now, g_ragSpeed, 0.3f);
}

void downedTick(double now) {
    for (size_t i = 0; i < g_downed.size();) {
        Downed& d = g_downed[i];
        const bool alive = game::exists(d.p) && !PED::IS_PED_DEAD_OR_DYING(d.p, TRUE);
        // The knockout's drop to 10: given back while it's down (a bullet's damage, if any, already came off).
        if (alive && ENTITY::GET_ENTITY_HEALTH(d.p) < d.hp && ENTITY::GET_ENTITY_HEALTH(d.p) <= 10)
            ENTITY::SET_ENTITY_HEALTH(d.p, d.hp, Entity{}, FALSE, FALSE);
        if (alive && now < d.getUp) { ++i; continue; }
        if (alive) TASK::CLEAR_PED_TASKS(d.p, FALSE, FALSE);
        g_downed[i] = g_downed.back();
        g_downed.pop_back();
    }
}

void getAllUp() {
    for (const Downed& d : g_downed)
        if (game::exists(d.p) && !PED::IS_PED_DEAD_OR_DYING(d.p, TRUE)) TASK::CLEAR_PED_TASKS(d.p, FALSE, FALSE);
    g_downed.clear();
}

void ragTick(double now) {
    downedTick(now);
    if (g_ragGun && g_ragAlive) {
        Entity e = game::aimedEntity();
        if (!e.valid() && PLAYER::IS_PLAYER_FREE_AIMING(game::player())) {
            Vector3 at;
            cameraHit(150.f, &at, &e);
        }
        if (e.valid()) spare(e, now + 1.0);
    }
    for (size_t i = 0; i < g_spared.size();) {
        if (game::exists(g_spared[i].p) && now < g_spared[i].until) { ++i; continue; }
        if (game::exists(g_spared[i].p)) ENTITY::SET_ENTITY_INVINCIBLE(g_spared[i].p, FALSE);
        g_spared[i] = g_spared.back();
        g_spared.pop_back();
    }
}

// ---- Money Gun ----
// Each shot drops cash where it lands: Spooner's Debug: Loot props that pay when picked up (checked in game,
// 2026-12-11). Made on the worker fiber, like the Vehicle Gun's vehicles.
const char* const kMoneyKinds[] = {"Cash Roll", "Cash Clip", "Cash Envelope", "Marked Bills"};
const char* const kMoneyModels[] = {"prop_am_com_cash_roll_pocket_01a", "prop_am_com_cash_clip_pocket_01b",
                                    "prop_am_com_cash_envelope_pocket_01a", "0xCD618C56171950A2"};
bool g_moneyGun = false;
int g_moneyKind = 0, g_moneyPer = 1, g_moneyKeep = 30;
std::deque<Vector3> g_moneyAt;
std::deque<Object> g_cash;
bool g_moneyDraining = false;

uint64_t moneyKey(int kind) {
    const char* m = kMoneyModels[std::clamp(kind, 0, 3)];
    return m[0] == '0' && m[1] == 'x' ? strtoull(m + 2, nullptr, 16) : util::modelKey(m);
}

void trimCash() {
    g_cash.erase(std::remove_if(g_cash.begin(), g_cash.end(), [](const Object& o) { return !game::exists(o); }),
                 g_cash.end());
    while (int(g_cash.size()) > g_moneyKeep) {
        Entity e = g_cash.front();
        game::deleteEntity(e);
        g_cash.pop_front();
    }
}

void clearCash() {
    g_moneyAt.clear();
    for (Entity o : g_cash)
        if (game::exists(o)) game::deleteEntity(o);
    g_cash.clear();
}

void moneyDrain() {
    if (g_moneyDraining || g_moneyAt.empty()) return;
    g_moneyDraining = true;
    if (!jobs::post("Money Gun", [] {
            const uint64_t key = moneyKey(g_moneyKind);
            if (!game::loadModel(key, 3000)) {
                util::notify("Money Gun: the model didn't load");
                g_moneyAt.clear();
            }
            while (!g_moneyAt.empty()) {
                const Vector3 at = g_moneyAt.front();
                g_moneyAt.pop_front();
                for (int i = 0; i < g_moneyPer; ++i) {
                    const float a = float(rand() % 628) / 100.f, r = g_moneyPer > 1 ? 0.3f + float(rand() % 60) / 100.f : 0.f;
                    Object o;
                    if (!game::createObject(key, game::vec(at.x + std::cos(a) * r, at.y + std::sin(a) * r, at.z + 0.4f), &o) ||
                        !game::exists(o))
                        continue;
                    ENTITY::FREEZE_ENTITY_POSITION(o, FALSE);
                    ENTITY::SET_ENTITY_DYNAMIC(o, TRUE);
                    ENTITY::SET_ENTITY_VELOCITY(o, game::vec(std::cos(a) * 1.5f, std::sin(a) * 1.5f, 3.f));
                    g_cash.push_back(o);
                    util::log("sandbox: money gun dropped %s", kMoneyKinds[std::clamp(g_moneyKind, 0, 3)]);
                }
                trimCash();
            }
            game::releaseModel(key);
            g_moneyDraining = false;
        }))
        g_moneyDraining = false;
}

void moneyShot() {
    Vector3 at;
    Entity hit;
    if (!cameraHit(150.f, &at, &hit)) return;
    const Vector3 from = CAM::GET_GAMEPLAY_CAM_COORD();
    const float d = game::dist(from, at);  // back off the surface a little, toward the camera
    if (d > 0.5f) at = game::vec(at.x + (from.x - at.x) / d * 0.3f, at.y + (from.y - at.y) / d * 0.3f, at.z + (from.z - at.z) / d * 0.3f);
    if (g_moneyAt.size() < 8) g_moneyAt.push_back(at);
    moneyDrain();
}

// ---- Earthquake ----
// The ground shakes around you: the camera jolts (SHAKE_GAMEPLAY_CAM with GTA V's JOLT_SHAKE, the only name of ten
// that moved it, lab `shake` 2026-12-13; IS_GAMEPLAY_CAM_SHAKING never turns on), vehicles around you hop and slide,
// and peds stumble and fall at random.
bool g_quake = false, g_quakeMine = true;
float g_quakeStrength = 4.f, g_quakeRadius = 60.f;
double g_quakeNext = 0, g_quakeCam = 0;

float rnd(float a) { return (float(rand() % 2001) / 1000.f - 1.f) * a; }

void quakeTick(double now) {
    if (!g_quake) return;
    const float s = g_quakeStrength;
    if (now >= g_quakeCam) {
        g_quakeCam = now + 0.35 + (rand() % 30) / 100.0;
        CAM::SHAKE_GAMEPLAY_CAM(int(util::joaat("JOLT_SHAKE")), 0.15f * s);
    }
    if (now < g_quakeNext) return;
    g_quakeNext = now + 0.12 + (rand() % 12) / 100.0;
    for (const Near& n : around(g_quakeRadius, 0)) {
        const float k = s * (1.f - 0.6f * n.d / std::max(g_quakeRadius, 1.f));
        if (ENTITY::IS_ENTITY_A_PED(n.e)) {
            if (PED::IS_PED_A_PLAYER(n.e) || PED::IS_PED_IN_ANY_VEHICLE(n.e, FALSE, FALSE, FALSE)) continue;
            if (rand() % 1000 < int(k * 6.f)) {  // about 1 in 40 a tick at 4: most of them are down within a few seconds
                PED::SET_PED_CAN_RAGDOLL(n.e, TRUE);
                push(n.e, rnd(k * 0.8f), rnd(k * 0.8f), k * 0.9f);
            }
        } else if (rand() % 3 == 0) {
            push(n.e, rnd(k * 0.35f), rnd(k * 0.35f), k * (0.2f + float(rand() % 100) / 250.f));
        }
    }
    const Vehicle mine = game::vehicle();
    if (g_quakeMine && game::exists(mine) && rand() % 3 == 0)
        push(mine, rnd(s * 0.3f), rnd(s * 0.3f), s * (0.2f + float(rand() % 100) / 250.f));
}

// ---- Low-Gravity Cars ----
// Vehicles lose the game's gravity (SET_ENTITY_HAS_GRAVITY) and get a share of it back as a push down every frame: the
// push (Sandbox's impulse, scaled by mass) changes the speed by its number, measured in game (lab `lgrav`, 2026-12-13:
// 0.1 a frame fell as 2.75 m/s2 at 27.5 frames a second), so the push is 9.8 x share x the frame's time.
const char* const kLowGravWhich[] = {"Your Vehicle", "All Around You", "Others Only"};
bool g_lowGrav = false;
int g_lgShare = 25, g_lgWhich = 0;
float g_lgRadius = 120.f;
std::vector<Vehicle> g_light;
double g_lgLast = 0, g_lgScan = 0;

void heavyAll() {
    for (const Vehicle& v : g_light)
        if (game::exists(v)) ENTITY::SET_ENTITY_HAS_GRAVITY(v, TRUE);
    g_light.clear();
}

void lowGravTick(double now) {
    const double dt = std::clamp(now - g_lgLast, 0.0, 0.1);
    g_lgLast = now;
    if (!g_lowGrav) {
        if (!g_light.empty()) heavyAll();
        return;
    }
    if (now >= g_lgScan) {
        g_lgScan = now + 0.5;
        std::vector<Vehicle> want;
        const Vehicle mine = game::vehicle();
        if (g_lgWhich != 2 && game::exists(mine)) want.push_back(mine);
        if (g_lgWhich != 0)
            for (const Vehicle& v : game::nearbyVehicles(g_lgRadius, 64))
                if (game::exists(v) && v != mine && !bodyguards::isBodyguard(v) && !inMag(v)) want.push_back(v);
        for (const Vehicle& v : g_light)
            if (game::exists(v) && std::find(want.begin(), want.end(), v) == want.end())
                ENTITY::SET_ENTITY_HAS_GRAVITY(v, TRUE);
        for (const Vehicle& v : want)
            if (std::find(g_light.begin(), g_light.end(), v) == g_light.end()) ENTITY::SET_ENTITY_HAS_GRAVITY(v, FALSE);
        g_light.swap(want);
    }
    const float down = 9.8f * float(g_lgShare) / 100.f * float(dt);
    for (const Vehicle& v : g_light)
        if (game::exists(v) && down > 0.f) push(v, 0.f, 0.f, -down);
}

// ---- Ground Slam ----
// In the air on foot: straight down fast, then everything around where you land is thrown away from you. No damage
// to you from the fall or the blast (as the ejector's Safe Landing), given back half a second after you land.
bool g_slamBlast = false;
float g_slamSpeed = 40.f, g_slamRadius = 12.f, g_slamStrength = 50.f;
double g_slamFrom = -1, g_slamSafeUntil = 0, g_slamLast = 0;
double g_slamArmed = 0;  // pressed during a jump's take-off: starts once you're off the ground, until then
bool g_slamSafe = false;

// Off the ground: half a metre of air under your feet (your position is 1.03 m above them standing, lab sbxtest jump),
// or no floor within 300 m (Dash's floor probe only looks 8 m down), or the game says you're in the air or falling.
// A plain jump only lifts you about half a metre, and IS_ENTITY_IN_AIR is often off during it (Super Jump reads
// IS_PED_FALLING too): the first check wanted 1 m and the in-air flag, and refused your jumps (2026-12-13).
bool slamAirborne(const Ped& me) {
    const Vector3 at = game::coords(me);
    Vector3 floor{};
    const bool found = probe(at, game::vec(at.x, at.y, at.z - 300.f), 1 | 2 | 16, me, &floor, nullptr);
    return !found || at.z - floor.z > 1.5f || ENTITY::IS_ENTITY_IN_AIR(me) || PED::IS_PED_FALLING(me);
}

void slamStart();

void slam() {
    const Ped me = game::me();
    if (game::exists(game::vehicle())) { util::notify("Ground Slam: get out of the vehicle first"); return; }
    if (slamAirborne(me)) { slamStart(); return; }
    // A press during the take-off (IS_PED_JUMPING, still on the ground) waits for the jump to leave it.
    if (PED::IS_PED_JUMPING(me)) { g_slamArmed = util::now() + 1.0; return; }
    util::notify("Ground Slam: jump first");
}

void slamStart() {
    const Ped me = game::me();
    g_slamArmed = 0;
    g_slamFrom = util::now();
    if (!player::state().god && !g_slamSafe) {
        ENTITY::SET_ENTITY_INVINCIBLE(me, TRUE);
        g_slamSafe = true;
    }
    g_slamSafeUntil = 0;
}

void slamTick(double now) {
    const Ped me = game::me();
    const double dt = std::clamp(now - g_slamLast, 0.0, 0.1);
    g_slamLast = now;
    if (g_slamArmed > 0) {
        if (now > g_slamArmed || game::exists(game::vehicle())) g_slamArmed = 0;
        else if (slamAirborne(me)) slamStart();
    }
    if (g_slamFrom >= 0) {
        const double t = now - g_slamFrom;
        float fz = 0.f;
        const Vector3 at = game::coords(me);
        const bool floorNear = floorUnder(at, me, &fz);
        const bool landing = floorNear && at.z - fz < 1.3f;
        if (landing || (t > 0.3 && !ENTITY::IS_ENTITY_IN_AIR(me)) || t > 6.0) {
            g_slamFrom = -1;
            g_slamSafeUntil = now + 0.6;
            const Vector3 c = game::coords(me);
            for (const Near& n : around(g_slamRadius, 0)) pushAway(n, c, g_slamRadius, g_slamStrength, 0.5f);
            CAM::SHAKE_GAMEPLAY_CAM(int(util::joaat("JOLT_SHAKE")), 1.5f);
            if (g_slamBlast) FIRE::ADD_EXPLOSION(game::vec(c.x, c.y, c.z - 0.8f), 0, 1.f, TRUE, FALSE, 1.f);
            util::log("sandbox: ground slam after %.2f s", t);
        } else {
            // A ped's velocity set in the air barely holds (lab sbxtest slam, 2026-12-13: 15 m took 1.5 s at "40 m/s",
            // about a plain fall): you're moved down each frame instead, never below a metre over the floor.
            float z = at.z - g_slamSpeed * float(dt);
            if (floorNear) z = std::max(z, fz + 1.f);
            ENTITY::SET_ENTITY_COORDS_NO_OFFSET(me, game::vec(at.x, at.y, z), FALSE, FALSE, FALSE, -1.0f);
            ENTITY::SET_ENTITY_VELOCITY(me, game::vec(0.f, 0.f, -g_slamSpeed));
        }
    }
    if (g_slamSafe && g_slamFrom < 0 && now > g_slamSafeUntil) {
        g_slamSafe = false;
        if (!player::state().god) ENTITY::SET_ENTITY_INVINCIBLE(me, FALSE);
    }
}

// ---- What we made, kept across a hot reload ----
// A reload ends this DLL without a word to the game, so the magazine's hidden cars, the launched ones and the rain
// stayed in the world (in game, 2026-12-12: after a few reloads every vehicle create hung, Spawner's too: the game's
// vehicle budget was full). Their handles are written here as they change; after a reload they're deleted.
const wchar_t* const kMadeFile = L"sandbox_state.ini";
std::vector<Entity> g_saved;
std::vector<int> g_savedFx;
double g_saveNext = 0;

std::vector<Entity> madeNow() {
    std::vector<Entity> all(g_mag.begin(), g_mag.end());
    all.insert(all.end(), g_launched.begin(), g_launched.end());
    all.insert(all.end(), g_carRain.made.begin(), g_carRain.made.end());
    all.insert(all.end(), g_pedRain.made.begin(), g_pedRain.made.end());
    all.insert(all.end(), g_cash.begin(), g_cash.end());
    return all;
}

void saveMade(double now) {
    if (now < g_saveNext) return;
    g_saveNext = now + 1.0;
    std::vector<Entity> all = madeNow();
    if (all == g_saved && pfx::g_live == g_savedFx) return;
    util::Ini ini;
    ini.seti("pid", int(GetCurrentProcessId()));  // 0.12.0: a handle only means this thing in this run of the game
    ini.seti("count", int(all.size()));
    ini.seti("fxcount", int(pfx::g_live.size()));
    for (size_t i = 0; i < pfx::g_live.size(); ++i) ini.seti(util::fmt("fx%d", int(i)), pfx::g_live[i]);
    g_savedFx = pfx::g_live;
    for (size_t i = 0; i < all.size(); ++i)
        ini.set(util::fmt("e%d", int(i)), util::fmt("%llx:%llx", (unsigned long long)all[i].a, (unsigned long long)all[i].b));
    // 0.12.0: off the game's frame (it changes every second while it rains), as the menu's own settings are written
    ini.saveSoon(util::dataDir() + kMadeFile, "# Kerosene Sandbox: what it made (deleted after a hot reload)\n");
    g_saved.swap(all);
}

}  // namespace

void recoverAfterReload() {
    util::Ini ini;
    if (!ini.load(util::dataDir() + kMadeFile)) return;
    if (ini.geti("count", 0) <= 0 && ini.geti("fxcount", 0) <= 0) return;  // nothing left last time: nothing to write
    // 0.12.0: only after a hot reload in this same run of the game. A file left by a game that closed or crashed holds
    // handles that mean nothing now, or something else (a story mission's car): it's cleared, nothing is deleted.
    const bool sameRun = ini.geti("pid", 0) == int(GetCurrentProcessId());
    const int n = sameRun ? ini.geti("count", 0) : 0;
    const int nfx = sameRun ? ini.geti("fxcount", 0) : 0;  // the tornado's and black hole's effects keep running without it
    for (int i = 0; i < nfx; ++i) {
        const int h = ini.geti(util::fmt("fx%d", i), 0);
        if (h > 0) pfx::stopHandle(h);
    }
    int gone = 0;
    const Vehicle mine = game::vehicle();
    for (int i = 0; i < n; ++i) {
        const std::string v = ini.get(util::fmt("e%d", i));
        const size_t colon = v.find(':');
        if (colon == std::string::npos) continue;
        const unsigned long long a = std::strtoull(v.c_str(), nullptr, 16), b = std::strtoull(v.c_str() + colon + 1, nullptr, 16);
        if (!a && !b) continue;
        Entity e;
        e.a = a;
        e.b = b;
        if (e == mine || e == game::me() || !game::exists(e)) continue;
        if (game::deleteEntity(e)) ++gone;
    }
    util::Ini empty;
    empty.seti("count", 0);
    empty.saveSoon(util::dataDir() + kMadeFile, "# Kerosene Sandbox: what it made (deleted after a hot reload)\n");
    if (!sameRun) util::log("sandbox: what it made last time was in another run of the game; nothing deleted");
    else if (n > 0) util::log("sandbox: after the reload, %d of the %d things it had made were deleted", gone, n);
}

void reset() {
    g_field = false;
    g_invert = false;
    g_vehGun = false;
    g_carRain.on = g_pedRain.on = false;
    g_meteor = false;
    if (g_safeOn && !player::state().god) ENTITY::SET_ENTITY_INVINCIBLE(game::me(), FALSE);
    g_safeOn = false;
    g_blowAt = 0;
    g_tornado = false;
    pfx::stopAll(g_tFx);
    g_tFx.clear();
    releaseAll(g_tCaught);
    g_tFlung.clear();
    g_hole = false;
    pfx::stopAll(g_hFx);
    g_hFx.clear();
    releaseAll(g_hCaught);
    letGo();
    g_fireTrail = false;
    clearFires();
    g_chain = false;
    g_fuses.clear();
    g_punch = g_punchWave = false;
    g_ignite = false;
    dimAll();
    g_punched.clear();
    g_zombies = false;
    stopZombies();
    g_freezeGun = g_gravGun = false;
    unfreezeAll();
    g_ragGun = false;
    unspareAll();
    getAllUp();
    g_moneyGun = false;
    g_moneyAt.clear();
    g_quake = false;
    g_lowGrav = false;
    heavyAll();
    if (g_slamSafe && !player::state().god) ENTITY::SET_ENTITY_INVINCIBLE(game::me(), FALSE);
    g_slamSafe = false;
    g_slamFrom = -1;
    g_slamArmed = 0;
    dropFloating();
    g_shots.clear();
    flushMag();
    dropAll();
}

void tick(double now) {
    if (!game::exists(game::me())) return;
    fieldTick(now);
    invertTick(now);
    // Vehicle Gun: each shot IS_PED_SHOOTING reports fires a vehicle along the camera's aim (the Force Gun's line).
    if (g_vehGun) {
        ensurePool();
        if (g_magClass >= 0 && g_magClass != g_launchClass && !g_magFilling) flushMag();  // another class: a new magazine
        refillMag();
        if (now >= g_vehGunNext && PED::IS_PED_SHOOTING(game::me())) {
            g_vehGunNext = now + 0.05;
            launch();
        }
    } else {
        if (!g_magFilling && (!g_mag.empty() || g_magClass >= 0)) flushMag();
        if (!g_poolLoading && g_poolClass >= 0) releasePool();
    }
    rainTick(g_carRain, now);
    rainTick(g_pedRain, now);
    fallTick(now);
    meteorTick(now);
    ejectTick(now);
    tornadoTick(now);
    holeTick(now);
    tkTick(now);
    fireTick(now);
    gunsTick(now);
    chainTick(now);
    punchTick(now);
    igniteTick(now);
    ragTick(now);
    quakeTick(now);
    lowGravTick(now);
    slamTick(now);
    zombieTick(now);
    boostTick(now);
    tornadoFx(now);
    holeFx(now);
    saveMade(now);
    tornadoDraw(now);
    holeDraw(now);
}

int buildMenu() {
    const int id = ui::create("Sandbox", "sandbox");
    ui::get(id).newIn = "0.12.0";  // NEW on the Sandbox link until it's opened
    const int waveM = ui::create("Shockwave", "sandbox_shockwave");
    const int fieldM = ui::create("Force Field", "sandbox_field");
    const int invM = ui::create("Gravity Inverter", "sandbox_inverter");
    const int launchM = ui::create("Vehicle Gun", "sandbox_launcher");
    const int carRainM = ui::create("Car Rain", "sandbox_carrain");
    const int pedRainM = ui::create("Ped Rain", "sandbox_pedrain");
    const int meteorM = ui::create("Meteor Shower", "sandbox_meteor");
    const int ejectM = ui::create("Ejector Seat", "sandbox_eject");
    const int tornadoM = ui::create("Tornado", "sandbox_tornado");
    const int holeM = ui::create("Black Hole", "sandbox_hole");
    const int tkM = ui::create("Telekinesis", "sandbox_tk");
    const int fireM = ui::create("Fire Trail", "sandbox_firetrail");
    const int gunsM = ui::create("Freeze & Gravity Guns", "sandbox_guns");
    const int chainM = ui::create("Chain Explosions", "sandbox_chain");
    const int punchM = ui::create("Super Punch", "sandbox_punch");
    const int zombieM = ui::create("Zombie Mode", "sandbox_zombies");
    const int dashM = ui::create("Dash", "sandbox_dash");
    const int igniteM = ui::create("Ignition Touch", "sandbox_ignite");
    const int ragM = ui::create("Ragdoll Gun", "sandbox_ragdoll");
    const int moneyM = ui::create("Money Gun", "sandbox_money");
    const int quakeM = ui::create("Earthquake", "sandbox_quake");
    const int lgM = ui::create("Low-Gravity Cars", "sandbox_lowgrav");
    const int slamM = ui::create("Ground Slam", "sandbox_slam");
    g_pedRain.peds = true;
    g_pedRain.rate = 3.f;

    ui::get(id)
        .action("Shockwave", "Throws every ped and vehicle around you away from you, now. Bind it to a key under Settings > "
                "Key Bindings.", [] { shockwave(); })
        .link("Shockwave Settings", waveM, "Its radius, strength, what it throws, and a blast to see it.")
        .toggle("Force Field", &g_field, "Anything that comes near you is pushed away, several times a second.").noSave()
        .link("Force Field Settings", fieldM, "Its radius, strength and what it pushes.")
        .toggle("Gravity Inverter", &g_invert, "What's around you loses its gravity and floats up to the ceiling, where it "
                "stays. Off: everything falls back down.", [] { if (!g_invert) dropAll(); }).noSave()
        .link("Gravity Inverter Settings", invM, "Its radius, ceiling, lift and what floats.")
        .toggle("Vehicle Gun", &g_vehGun, "Every shot you fire also fires a vehicle of the chosen class the way you aim.")
        .link("Vehicle Gun Settings", launchM, "Which vehicles, how fast, how many stay in the world, and a launch "
              "without a gun.")
        .toggle("Car Rain", &g_carRain.on, "Vehicles fall from the sky around you.").noSave()
        .link("Car Rain Settings", carRainM, "Which vehicles, how wide, how high, how often, how many stay.")
        .toggle("Ped Rain", &g_pedRain.on, "People (or animals) fall from the sky around you.").noSave()
        .link("Ped Rain Settings", pedRainM, "Who falls, how wide, how high, how often, how many stay.")
        .toggle("Meteor Shower", &g_meteor, "Explosions hit random spots around you, never inside the safe radius.").noSave()
        .link("Meteor Shower Settings", meteorM, "How wide, how often, how big, and the safe radius.")
        .action("Ejector Seat", "Out of your vehicle and straight up. Bind it to a key under Settings > Key Bindings.",
                [] { eject(); })
        .link("Ejector Seat Settings", ejectM, "How high, a safe landing, and the vehicle blowing up.")
        .toggle("Tornado", &g_tornado, "A tornado forms 40 m ahead of you: what it reaches spins around it, rises and is "
                "thrown out at the top.").noSave()
        .link("Tornado Settings", tornadoM, "Its size, spin, how it moves, and putting it where you look.")
        .toggle("Black Hole", &g_hole, "A black hole opens where you look: everything around it is pulled in, and what "
                "reaches the core is gone.").noSave()
        .link("Black Hole Settings", holeM, "Its reach, pull, swallowing, and the collapse.")
        .action("Telekinesis: Grab / Throw", "Grabs the ped, vehicle or prop you look at (it floats in front of you and "
                "follows your aim); again: throws it the way you look. Bind it to a key under Settings > Key Bindings.",
                [] { grabOrThrow(); })
        .link("Telekinesis Settings", tkM, "How far it's held, how hard it's thrown, how far you can grab.")
        .toggle("Fire Trail", &g_fireTrail, "Fires start behind you as you run or drive.").noSave()
        .link("Fire Trail Settings", fireM, "How far apart, how long they burn, how many at once.")
        .toggle("Freeze Gun", &g_freezeGun, "What you shoot (a ped, vehicle or prop) stops where it is, in the air too. "
                "Shoot it again to let it go.", [] { if (g_freezeGun) g_gravGun = false; })
        .toggle("Gravity Gun", &g_gravGun, "What you shoot loses its gravity and floats up for a while, then falls.",
                [] { if (g_gravGun) g_freezeGun = false; })
        .link("Freeze & Gravity Gun Settings", gunsM, "Unfreeze everything, the float's lift and time.")
        .toggle("Super Punch", &g_punch, "A punch that lands, or a hit with a melee weapon, throws the ped or vehicle "
                "far. Shots don't count.")
        .link("Super Punch Settings", punchM, "How far they fly, and a shockwave around each hit.")
        .toggle("Chain Explosions", &g_chain, "When a vehicle near you is wrecked, the ones next to it blow up too, and "
                "theirs after them. Never your own vehicle.").noSave()
        .link("Chain Explosions Settings", chainM, "How close a vehicle must be to catch, and how quickly.")
        .toggle("Zombie Mode", &g_zombies, "Some of the peds around you turn and attack the others with their fists, and "
                "you too if Includes You is on.", [] { if (!g_zombies) stopZombies(); }).noSave()
        .link("Zombie Mode Settings", zombieM, "How many turn, how far, and whether they come for you.")
        .action("Dash", "A short jump forward: the way you look, or the way your vehicle faces (its speed kept). Stops "
                "before walls. Bind it to a key under Settings > Key Bindings.", [] { dash(); })
        .link("Dash Settings", dashM, "How far.")
        .toggle("Ignition Touch", &g_ignite, "Peds you touch, or hit with your vehicle, catch fire.")
        .link("Ignition Touch Settings", igniteM, "How close is a touch, how long the flames show, and keeping you "
              "from burning.")
        .toggle("Ragdoll Gun", &g_ragGun, "Peds you shoot fall over instead of dying.",
                [] { if (g_ragGun) g_freezeGun = g_gravGun = false; else unspareAll(); })
        .link("Ragdoll Gun Settings", ragM, "How hard they're knocked, and keeping them alive.")
        .toggle("Money Gun", &g_moneyGun, "Every shot you fire drops cash where it lands, to pick up.")
        .link("Money Gun Settings", moneyM, "Which cash, how much a shot, how much stays.")
        .toggle("Earthquake", &g_quake, "The ground shakes around you: the camera jolts, vehicles hop and slide, people "
                "stumble and fall.").noSave()
        .link("Earthquake Settings", quakeM, "How strong, how far, and your own vehicle.")
        .toggle("Low-Gravity Cars", &g_lowGrav, "Vehicles fall slowly, jump far and float over bumps. People don't.",
                [] { if (!g_lowGrav) heavyAll(); }).noSave()
        .link("Low-Gravity Cars Settings", lgM, "How much gravity is left, and which vehicles.")
        .action("Ground Slam", "In the air on foot: straight down, and everything around where you land is thrown away. "
                "Bind it to a key under Settings > Key Bindings.", [] { slam(); })
        .link("Ground Slam Settings", slamM, "How fast you fall, how far and hard the slam throws, a blast.");

    ui::get(waveM)
        .action("Shockwave", "Throws every ped and vehicle around you away from you, now.", [] { shockwave(); })
        .real("Radius", &g_waveRadius, 3.f, 60.f, 1.f, "%.0f m", "How far around you the shockwave reaches.")
        .real("Strength", &g_waveStrength, 5.f, 150.f, 5.f, "%.0f", "How hard it throws (the Force Gun is 60). Weaker "
              "toward the edge of the radius.")
        .list("Affects", &g_waveAffect, names(kAffectNames), "What it throws. Your bodyguards and your vehicle are never "
              "thrown.")
        .toggle("Blast Effect", &g_waveBlast, "A blast goes off under you with it, for the sound and the camera shake.");
    ui::get(fieldM)
        .toggle("Force Field", &g_field, "Anything that comes near you is pushed away, several times a second.").noSave()
        .real("Radius", &g_fieldRadius, 2.f, 30.f, 0.5f, "%.1f m", "How close things get before they're pushed.")
        .real("Strength", &g_fieldStrength, 2.f, 80.f, 1.f, "%.0f", "How hard each push is (ten a second).")
        .list("Affects", &g_fieldAffect, names(kAffectNames), "What it pushes. Your bodyguards and your vehicle are never "
              "pushed.");
    ui::get(invM)
        .toggle("Gravity Inverter", &g_invert, "What's around you loses its gravity and floats up to the ceiling.",
                [] { if (!g_invert) dropAll(); }).noSave()
        .real("Radius", &g_invRadius, 5.f, 80.f, 5.f, "%.0f m", "How far around you things start to float.")
        .real("Ceiling", &g_ceiling, 3.f, 80.f, 1.f, "%.0f m", "How high above where it was a thing floats.")
        .real("Lift", &g_lift, 2.f, 30.f, 1.f, "%.0f m/s", "How fast things rise.")
        .list("Affects", &g_invAffect, names(kAffectNames), "What floats. Your bodyguards and your vehicle never do.")
        .action("Drop Everything", "Gives gravity back to all that floats, now (the inverter keeps lifting what's new).",
                [] { dropAll(); });
    ui::get(launchM)
        .toggle("Vehicle Gun", &g_vehGun, "Every shot you fire also fires a vehicle of the chosen class the way you aim.")
        .action("Launch Vehicle", "Fires one vehicle the way the camera looks, no gun needed. Bind it to a key under "
                "Settings > Key Bindings.", [] { launch(); })
        .list("Vehicle Class", &g_launchClass, names(kLaunchClasses), "A random vehicle of this class each launch (8 of them stay loaded while the "
              "gun is on). Any: every class but boats, trailers and trains.")
        .real("Launch Speed", &g_launchSpeed, 10.f, 300.f, 10.f, "%.0f m/s", "How fast it leaves (100 m/s is 360 km/h).")
        .integer("Magazine", &g_magSize, 1, 40, 1, "%d", "How many vehicles the gun keeps made in advance (hidden under "
                 "you), so a shot fires one at once. More: longer bursts before it waits on the game, more vehicles in "
                 "the world.")
        .integer("Keep Launched", &g_keepLaunched, 1, 60, 1, "%d", "How many launched vehicles stay in the world: the "
                 "oldest goes when there are more (never the one you're in).")
        .toggle("Keep All Launched", &g_keepAll, "Every launched vehicle stays in the world (Keep Launched is ignored) "
                "until Remove Launched Vehicles. A long burst can slow the game down.")
        .action("Remove Launched Vehicles", "Deletes every vehicle you launched.", [] { clearLaunched(); });
    auto rainRows = [](ui::Menu& m, Rain& r, const char* what) {
        m.real("Radius", &r.radius, 5.f, 150.f, 5.f, "%.0f m", "How far around you things fall.")
            .real("Height", &r.height, 10.f, 200.f, 5.f, "%.0f m", "How high above you they appear.")
            .real("Rate", &r.rate, 0.5f, 10.f, 0.5f, "%.1f / s", "How many fall each second, at most (the game needs a "
                  "few frames to make each).")
            .integer("Keep", &r.keep, 1, 100, 1, "%d", "How many stay in the world: the oldest goes when there are more.");
        (void)what;
    };
    ui::Menu& cr = ui::get(carRainM);
    cr.toggle("Car Rain", &g_carRain.on, "Vehicles fall from the sky around you.").noSave()
        .list("Vehicle Class", &g_carRain.kind, names(kLaunchClasses), "A random vehicle of this class each drop (8 of them "
              "stay loaded while it rains).");
    rainRows(cr, g_carRain, "vehicles");
    cr.action("Remove Rained Vehicles", "Deletes every vehicle that fell (never the one you're in).",
              [] { clearRain(g_carRain); });
    ui::Menu& pr = ui::get(pedRainM);
    pr.toggle("Ped Rain", &g_pedRain.on, "People (or animals) fall from the sky around you.").noSave()
        .list("Who Falls", &g_pedRain.kind, names(kPedRainKinds), "People: street peds, gangs, police and workers. "
              "Animals: every animal in the list, fish included.");
    rainRows(pr, g_pedRain, "peds");
    pr.action("Remove Rained Peds", "Deletes every ped that fell.", [] { clearRain(g_pedRain); });
    ui::get(meteorM)
        .toggle("Meteor Shower", &g_meteor, "Explosions hit random spots around you, never inside the safe radius.").noSave()
        .real("Radius", &g_metRadius, 10.f, 200.f, 5.f, "%.0f m", "How far around you they hit.")
        .real("Safe Radius", &g_metSafe, 0.f, 50.f, 1.f, "%.0f m", "Nothing hits closer to you than this.")
        .real("Rate", &g_metRate, 0.2f, 10.f, 0.1f, "%.1f / s", "How many hit each second.")
        .real("Size", &g_metSize, 0.2f, 5.f, 0.1f, "%.1f", "How big each explosion is.")
        .integer("Explosion Type", &g_metType, 0, 80, 1, "%d", "The game's explosion type (the same numbers as the "
                 "Explosive rounds').");
    ui::get(ejectM)
        .action("Ejector Seat", "Out of your vehicle and straight up.", [] { eject(); })
        .real("Launch Speed", &g_ejectSpeed, 10.f, 100.f, 5.f, "%.0f m/s", "How fast you go up (35 m/s: about 60 m).")
        .toggle("Safe Landing", &g_ejectSafe, "No damage from the launch until you've landed (20 s at most).")
        .toggle("Blow Up Vehicle", &g_ejectBlow, "The vehicle you left explodes once you're clear of it.");
    ui::get(tornadoM)
        .toggle("Tornado", &g_tornado, "A tornado forms 40 m ahead of you (where the camera looks).").noSave()
        .action("Put It Where I Look", "Moves the tornado to the spot you look at (starts one if it's off).",
                [] { tornadoHere(); })
        .list("Movement", &g_tMove, names(kTornadoMoves), "Wanders Around You: heads for random spots within Wander "
              "Range of you. Follows You: comes after you (you're never caught). Stays Put: doesn't move.")
        .real("Radius", &g_tRadius, 5.f, 60.f, 1.f, "%.0f m", "How wide the funnel is at the bottom of its reach.")
        .real("Height", &g_tHeight, 10.f, 150.f, 5.f, "%.0f m", "How high things are carried before they're thrown out.")
        .real("Spin", &g_tSpin, 5.f, 80.f, 1.f, "%.0f m/s", "How fast things go around it.")
        .real("Lift", &g_tLift, 2.f, 40.f, 1.f, "%.0f m/s", "How fast things rise inside it.")
        .real("Speed", &g_tSpeed, 0.f, 30.f, 1.f, "%.0f m/s", "How fast the tornado itself moves.")
        .real("Wander Range", &g_tRange, 10.f, 200.f, 5.f, "%.0f m", "How far from you it wanders.")
        .list("Affects", &g_tAffect, names(kAffectNames), "What it catches. You, your vehicle and your bodyguards never.")
        .list("Look", &g_tLook, names(kLooks), "Game Effects: the game's own dust and smoke in the world. Screen "
              "Drawing: shapes drawn over the screen. Nothing: invisible.");
    ui::get(holeM)
        .toggle("Black Hole", &g_hole, "A black hole opens where you look.").noSave()
        .action("Put It Where I Look", "Moves the black hole to the spot you look at (opens one if it's closed).",
                [] { holeHere(); })
        .action("Collapse", "Closes it with a big blast: everything still around it is thrown outward.",
                [] { collapse(); })
        .real("Reach", &g_hRadius, 5.f, 120.f, 5.f, "%.0f m", "How far around it things are pulled.")
        .real("Pull", &g_hPull, 2.f, 80.f, 1.f, "%.0f m/s", "How fast things are pulled near the core (slower at the "
              "edge).")
        .real("Swirl", &g_hSwirl, 0.f, 1.5f, 0.05f, "%.2f", "How much things circle the core on their way in.")
        .real("Height", &g_hLift, 0.f, 40.f, 1.f, "%.0f m", "How far above the ground it opens.")
        .real("Core", &g_hCore, 1.f, 10.f, 0.5f, "%.1f m", "What comes this close is swallowed.")
        .toggle("Swallow", &g_holeSwallow, "What reaches the core is deleted. Off: it piles up at the core. A story "
                "mission's peds and vehicles are never deleted.")
        .list("Affects", &g_hAffect, names(kAffectNames), "What it pulls. You, your vehicle and your bodyguards never.")
        .list("Look", &g_hLook, names(kLooks), "Game Effects: the game's own smoke and electric sparks in the "
              "world, with a purple light at the core. Screen Drawing: shapes drawn over the screen. Nothing: invisible.");
    ui::get(tkM)
        .action("Grab / Throw", "Grabs what you look at; again: throws it the way you look.", [] { grabOrThrow(); })
        .action("Drop", "Lets go of what you hold: it falls.", [] { letGo(); })
        .real("Hold Distance", &g_tkDist, 3.f, 30.f, 0.5f, "%.1f m", "How far in front of you it floats.")
        .real("Throw Speed", &g_tkThrow, 10.f, 200.f, 5.f, "%.0f m/s", "How fast it leaves when thrown.")
        .real("Grab Range", &g_tkRange, 10.f, 300.f, 10.f, "%.0f m", "How far away you can grab something.");
    ui::get(fireM)
        .toggle("Fire Trail", &g_fireTrail, "Fires start behind you as you run or drive.").noSave()
        .real("Spacing", &g_ftSpacing, 1.f, 10.f, 0.5f, "%.1f m", "How far apart the fires are.")
        .real("Burn Time", &g_ftLife, 2.f, 60.f, 1.f, "%.0f s", "How long each fire burns before it's put out.")
        .real("Flame Size", &g_ftSize, 0.2f, 2.f, 0.1f, "%.1f", "How big the flames are from the start (the fire "
              "itself grows on its own).")
        .integer("Most Fires", &g_ftMax, 5, 60, 5, "%d", "How many burn at once: the oldest is put out first.")
        .action("Put Out All", "Puts out every fire of the trail, now.", [] { clearFires(); });
    ui::get(punchM)
        .toggle("Super Punch", &g_punch, "A punch that lands throws what it hit.")
        .real("Throw Speed", &g_punchSpeed, 5.f, 100.f, 5.f, "%.0f m/s", "How fast they fly off (30 m/s is 108 km/h).")
        .real("Upward", &g_punchUp, 0.f, 1.5f, 0.1f, "%.1fx", "How much of that goes up: 0 along the ground, 1 at 45 degrees.")
        .toggle("Punch Shockwave", &g_punchWave, "Everyone within 6 m of the one you hit is thrown away from it too.");
    ui::get(dashM)
        .action("Dash", "A short jump forward, now.", [] { dash(); })
        .real("Distance", &g_dashDist, 3.f, 50.f, 1.f, "%.0f m", "How far each dash goes (less when a wall is closer).");
    ui::get(igniteM)
        .toggle("Ignition Touch", &g_ignite, "Peds you touch, or hit with your vehicle, catch fire.")
        .real("Touch Distance", &g_igRange, 0.5f, 4.f, 0.25f, "%.2f m", "How close a ped must be to you to catch fire.")
        .real("Flame Time", &g_igFlame, 2.f, 30.f, 1.f, "%.0f s", "How long the big flames show on each (the ped burns "
              "on anyway).")
        .toggle("Fireproof You", &g_igFireproof, "You're put out at once if their fire spreads to you.");
    ui::get(ragM)
        .toggle("Ragdoll Gun", &g_ragGun, "Peds you shoot fall over instead of dying.",
                [] { if (g_ragGun) g_freezeGun = g_gravGun = false; else unspareAll(); })
        .real("Knock Speed", &g_ragSpeed, 0.f, 40.f, 1.f, "%.0f m/s", "How hard they're knocked away once they fall (0: "
              "they just drop).")
        .real("Down Time", &g_ragDown, 0.5f, 30.f, 0.5f, "%.1f s", "How long they lie there before getting up.")
        .toggle("Keep Them Alive", &g_ragAlive, "The ped you aim at can't be hurt for a moment, so the bullet doesn't "
                "kill it. Off: they fall and the bullet does its damage.");
    ui::get(moneyM)
        .toggle("Money Gun", &g_moneyGun, "Every shot you fire drops cash where it lands, to pick up.")
        .list("Cash", &g_moneyKind, names(kMoneyKinds), "Cash Roll, Cash Clip, Cash Envelope: into your wallet, a random "
              "amount each (about $60-$190). Marked Bills: +$400 each to the loot you carry (in a duffel bag).")
        .integer("Per Shot", &g_moneyPer, 1, 5, 1, "%d", "How many drop each shot, scattered a little.")
        .integer("Keep", &g_moneyKeep, 5, 100, 5, "%d", "How many lying around stay in the world: the oldest goes when "
                 "there are more.")
        .action("Remove Dropped Cash", "Deletes all the cash the gun dropped that's still lying around.",
                [] { clearCash(); });
    ui::get(quakeM)
        .toggle("Earthquake", &g_quake, "The ground shakes around you.").noSave()
        .real("Strength", &g_quakeStrength, 1.f, 10.f, 1.f, "%.0f", "How hard it shakes: the camera, how far vehicles "
              "hop, how often people fall.")
        .real("Radius", &g_quakeRadius, 10.f, 150.f, 10.f, "%.0f m", "How far around you vehicles and people shake.")
        .toggle("Shakes Your Vehicle", &g_quakeMine, "The vehicle you're in hops too.");
    ui::get(lgM)
        .toggle("Low-Gravity Cars", &g_lowGrav, "Vehicles fall slowly, jump far and float over bumps.",
                [] { if (!g_lowGrav) heavyAll(); }).noSave()
        .integer("Gravity", &g_lgShare, 0, 90, 5, "%d%%", "How much of the normal gravity they keep. 0: they float "
                 "off at the first bump. Less gravity: less grip too.")
        .list("Which Vehicles", &g_lgWhich, names(kLowGravWhich), "Your Vehicle: only the one you're in. All Around You: "
              "yours and every vehicle within the radius. Others Only: theirs, not yours.")
        .real("Radius", &g_lgRadius, 20.f, 250.f, 10.f, "%.0f m", "How far around you other vehicles lose their gravity.");
    ui::get(slamM)
        .action("Ground Slam", "In the air on foot: straight down, and a slam where you land.", [] { slam(); })
        .real("Fall Speed", &g_slamSpeed, 10.f, 100.f, 5.f, "%.0f m/s", "How fast you go down.")
        .real("Radius", &g_slamRadius, 3.f, 40.f, 1.f, "%.0f m", "How far around where you land things are thrown.")
        .real("Strength", &g_slamStrength, 5.f, 150.f, 5.f, "%.0f", "How hard they're thrown (the Shockwave's numbers).")
        .toggle("Blast", &g_slamBlast, "An explosion where you land too (it doesn't hurt you).");
    ui::get(chainM)
        .toggle("Chain Explosions", &g_chain, "When a vehicle near you is wrecked, the ones next to it blow up too.").noSave()
        .real("Chain Radius", &g_chainRadius, 2.f, 30.f, 1.f, "%.0f m", "How close a vehicle must be to a wreck to blow up.")
        .real("Delay", &g_chainDelay, 0.1f, 3.f, 0.1f, "%.1f s", "About how long before the next ones blow up (each a "
              "little different).");
    ui::get(zombieM)
        .toggle("Zombie Mode", &g_zombies, "Some of the peds around you turn and attack the others with their fists.",
                [] { if (!g_zombies) stopZombies(); }).noSave()
        .integer("Infected Share", &g_zShare, 10, 100, 10, "%d%%", "How many of the peds around you turn. The others are "
                 "who they go after. At 100% they only come for you (with Includes You).")
        .toggle("Includes You", &g_zYou, "They come for you too, when you're the closest.")
        .real("Range", &g_zRadius, 20.f, 150.f, 10.f, "%.0f m", "How far from you peds are turned.")
        .action("Start Over", "Lets everyone go, then turns peds again (a new split).", [] { stopZombies(); });
    ui::get(gunsM)
        .toggle("Freeze Gun", &g_freezeGun, "What you shoot stops where it is. Shoot it again to let it go.",
                [] { if (g_freezeGun) g_gravGun = false; })
        .action("Unfreeze All", "Lets go of everything the Freeze Gun stopped.", [] { unfreezeAll(); })
        .toggle("Gravity Gun", &g_gravGun, "What you shoot floats up for a while, then falls.",
                [] { if (g_gravGun) g_freezeGun = false; })
        .real("Lift", &g_ggLift, 1.f, 20.f, 0.5f, "%.1f m/s", "How fast it rises at first (then it drifts up slowly).")
        .real("Float Time", &g_ggTime, 1.f, 30.f, 1.f, "%.0f s", "How long it floats before it falls. Shoot it again to "
              "keep it up longer.")
        .action("Drop All", "Everything floating falls, now.", [] { dropFloating(); });
    return id;
}

}  // namespace sandbox
