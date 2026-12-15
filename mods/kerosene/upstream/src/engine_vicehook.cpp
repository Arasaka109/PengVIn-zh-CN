// Kerosene - the engine on ViceHook: the only place engine:: calls become ViceHook natives.
//
// A new hook gets its own engine_<hook>.cpp with these same functions; features don't change.
// Numbers that belong to one game build come from src/builds/, never from here.
#include "kerosene.h"
#include "builds/builds.h"

#include <algorithm>

namespace engine {
namespace {
using H = Handle;
Entity E(H h) { return toEntity(h); }
H Hd(const Entity& e) { return toHandle(e); }

const builds::BuildData& table() {
    static bool known = false;
    static const builds::BuildData& d = [] () -> const builds::BuildData& {
        const builds::BuildData& t = builds::find(getGameVersion(), &known);
        if (!known)
            util::log("engine: game build %u has no table in src/builds/; using %u (%s). Check the numbers before trusting them.",
                      getGameVersion(), t.build, t.name);
        return t;
    }();
    return d;
}
}  // namespace

// ---- build -----------------------------------------------------------------------------------
namespace build {
uint32_t id() { return getGameVersion(); }
const char* name() { return table().name; }
bool known() { return table().build == getGameVersion(); }
}  // namespace build

// ---- world -----------------------------------------------------------------------------------
namespace world {
H player() { return Hd(game::me()); }
H playerVehicle() { return Hd(game::vehicle()); }
int wantedLevel() {
    const uint64_t id = table().vicehook.getPlayerWantedLevel;
    return id ? vh::invoke<int>(id, game::player()) : 0;  // takes the player index, not the ped
}
bool playerShooting() { return PED::IS_PED_SHOOTING(game::me()) != FALSE; }
H aimedEntity() { return Hd(game::aimedEntity()); }
H recentAimedPed(double maxAge) { return Hd(game::recentAimedPed(maxAge)); }
std::vector<H> nearbyPeds(float radius, int max) {
    std::vector<H> out;
    for (const Ped& p : game::nearbyPeds(radius, max)) out.push_back(Hd(p));
    return out;
}
std::vector<H> nearbyVehicles(float radius, int max) {
    std::vector<H> out;
    const Vector3 c = game::coords(game::me());
    std::vector<std::pair<float, H>> byDist;
    for (const Vehicle& v : game::nearbyVehicles(radius, max)) byDist.push_back({game::dist(game::coords(v), c), Hd(v)});
    std::sort(byDist.begin(), byDist.end(), [](const std::pair<float, H>& a, const std::pair<float, H>& b) { return a.first < b.first; });
    for (const auto& d : byDist) out.push_back(d.second);
    return out;
}
std::vector<H> pedsNear(H ped, int max) {
    std::vector<H> out;
    for (const Ped& p : game::pedsNear(E(ped), max)) out.push_back(Hd(p));
    return out;
}
std::vector<H> vehiclesNear(H ped, int max) {
    std::vector<H> out;
    for (const Vehicle& v : game::vehiclesNear(E(ped), max)) out.push_back(Hd(v));
    return out;
}
bool groundZ(Vec3 at, float* z) { return game::groundZ(toVector3(at), z); }
bool waypoint(Vec3* out) {
    if (!HUD::IS_WAYPOINT_ACTIVE()) return false;  // the pair Teleport to Waypoint uses (tested in game)
    *out = toVec3(MAP::_GET_WAYPOINT_COORDS());
    return true;
}
void clock(int* h, int* m) {
    *h = CLOCK::GET_CLOCK_HOURS();
    *m = CLOCK::GET_CLOCK_MINUTES();
}
bool playerAiming() { return PLAYER::IS_PLAYER_FREE_AIMING(game::player()) != FALSE; }
}  // namespace world

// ---- screen ----------------------------------------------------------------------------------
namespace screen {
bool project(Vec3 w, float* x, float* y) { return game::worldToScreen(toVector3(w), x, y); }
Vec3 cameraPosition() { return toVec3(CAM::GET_FINAL_RENDERED_CAM_COORD()); }
float cameraYaw() {
    const Vector3 r = CAM::GET_FINAL_RENDERED_CAM_ROT(2);
    return game::rotIsDegrees() ? r.z * 0.01745329252f : r.z;  // the units game.cpp learns in game
}
}  // namespace screen

// ---- entity ----------------------------------------------------------------------------------
namespace entity {
bool exists(H e) { return game::exists(E(e)); }
bool isPed(H e) { return game::isPed(E(e)); }
bool isDead(H e) { return ENTITY::IS_ENTITY_DEAD(E(e)) != FALSE; }
Vec3 position(H e) { return toVec3(game::coords(E(e))); }
float heading(H e) { return game::heading(E(e)); }
void setHeading(H e, float h) { ENTITY::SET_ENTITY_HEADING(E(e), h); }
Vec3 offset(H e, float r, float f, float u) { return toVec3(game::offset(E(e), r, f, u)); }
float speed(H e) { return ENTITY::GET_ENTITY_SPEED(E(e)); }
bool inAir(H e) { return ENTITY::IS_ENTITY_IN_AIR(E(e)) != FALSE; }
int health(H e) { return ENTITY::GET_ENTITY_HEALTH(E(e)); }
int maxHealth(H e) { return ENTITY::GET_ENTITY_MAX_HEALTH(E(e), FALSE); }
void setHealth(H e, int v) {
    ENTITY::SET_ENTITY_MAX_HEALTH(E(e), v);
    ENTITY::SET_ENTITY_HEALTH(E(e), v, Entity{}, FALSE, FALSE);
}
void setInvincible(H e, bool on) {
    ENTITY::SET_ENTITY_INVINCIBLE(E(e), on ? TRUE : FALSE);
    ENTITY::SET_ENTITY_CAN_BE_DAMAGED(E(e), on ? FALSE : TRUE);
}
void keep(H e) { ENTITY::SET_ENTITY_AS_MISSION_ENTITY(E(e), TRUE, TRUE); }
void teleport(H e, Vec3 at) { game::teleport(E(e), toVector3(at)); }
bool remove(H& e) {
    Entity x = E(e);
    const bool gone = game::deleteEntity(x);
    e = Hd(x);
    return gone;
}
uint64_t model(H e) { return game::modelOf(E(e)); }
bool damagedByAnyPed(H e) { return ENTITY::HAS_ENTITY_BEEN_DAMAGED_BY_ANY_PED(E(e)) != FALSE; }
bool damagedBy(H v, H a) { return ENTITY::HAS_ENTITY_BEEN_DAMAGED_BY_ENTITY(E(v), E(a), TRUE, FALSE) != FALSE; }
void clearDamage(H e) { ENTITY::CLEAR_ENTITY_LAST_DAMAGE_ENTITY(E(e)); }
void shieldFrom(H e, uint32_t side) { ENTITY::SET_ENTITY_CAN_BE_DAMAGED_BY_RELATIONSHIP_GROUP(E(e), FALSE, side); }
}  // namespace entity

// ---- ped -------------------------------------------------------------------------------------
namespace ped {
bool isPlayer(H p) { return PED::IS_PED_A_PLAYER(E(p)) != FALSE; }
bool isHuman(H p) { return PED::IS_PED_HUMAN(E(p)) != FALSE; }
bool isRagdoll(H p) { return PED::IS_PED_RAGDOLL(E(p)) != FALSE; }
bool isFalling(H p) { return PED::IS_PED_FALLING(E(p)) != FALSE; }
bool isShooting(H p) { return PED::IS_PED_SHOOTING(E(p)) != FALSE; }
bool isFleeing(H p) { return PED::IS_PED_FLEEING(E(p)) != FALSE; }
bool inCombatWith(H p, H t) { return PED::IS_PED_IN_COMBAT(E(p), E(t)) != FALSE; }
// Never IS_PED_DEAD_OR_DYING / IS_PED_FATALLY_INJURED / IS_PED_IN_WRITHE here: called on every nearby ped
// each tick they hung the game. Health and ragdoll answer the same question safely.
bool isDown(H p) {
    if (!entity::exists(p) || entity::isDead(p)) return true;
    const builds::BuildData& t = table();
    const int hp = entity::health(p);
    if (hp <= t.downHealth) return true;
    return hp <= t.downRagdollHealth && isRagdoll(p);
}
H vehicleUsing(H p) { return Hd(PED::GET_VEHICLE_PED_IS_USING(E(p), FALSE)); }
// Killed peds are often left at 6-10 health and not flagged dead (see isDown); no ragdoll rule here, so a ped
// knocked over but alive isn't counted.
bool isKilled(H p) {
    const int down = table().downHealth;
    // Health only for peds that have plenty to lose: a small animal's full health can be under the line.
    if (entity::health(p) <= down && entity::maxHealth(p) > down * 3) return true;
    return entity::isDead(p);
}
bool inAnyVehicle(H p) { return PED::IS_PED_IN_ANY_VEHICLE(E(p), FALSE, FALSE, FALSE) != FALSE; }

void ignoreEvents(H p) {
    PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(E(p), TRUE);
    PED::SET_PED_KEEP_TASK(E(p), TRUE);
}
void setAim(H p, int accuracy, int shootRate) {
    PED::SET_PED_ACCURACY(E(p), accuracy);
    PED::SET_PED_SHOOT_RATE(E(p), shootRate);
}
void setRagdoll(H p, bool allowed) {
    PED::SET_PED_CAN_RAGDOLL(E(p), allowed ? TRUE : FALSE);
    PED::SET_PED_CAN_RAGDOLL_FROM_PLAYER_IMPACT(E(p), allowed ? TRUE : FALSE);
}
void resistKnockdown(H p) {
    PED::SET_RAGDOLL_BLOCKING_FLAGS(E(p), 1 | 16);  // bullet impacts, bumps
    PED::SET_PED_CAN_BE_KNOCKED_OFF_VEHICLE(E(p), 1);
}
void giveWeaponSet(H p, int index) { game::giveWeaponSet(E(p), index); }
const char* const* weaponSetNames() { return game::kWeaponSetNames; }
int weaponSetCount() { return game::kWeaponSetCount; }

void clearTasks(H p, bool immediately) {
    if (immediately) TASK::CLEAR_PED_TASKS_IMMEDIATELY(E(p), FALSE, FALSE);
    else TASK::CLEAR_PED_TASKS(E(p), FALSE, FALSE);
}
void fight(H p, H target) { TASK::TASK_COMBAT_PED(E(p), E(target), 0, 0, 0, 0); }
void follow(H p, H leader, Vec3 off, float pace) {
    TASK::TASK_FOLLOW_TO_OFFSET_OF_ENTITY(E(p), E(leader), toVector3(off), pace, -1, 0.75f, TRUE, FALSE, FALSE, FALSE, FALSE);
}
void standStill(H p) { TASK::TASK_STAND_STILL(E(p), -1); }
void leaveVehicle(H p) { TASK::TASK_LEAVE_ANY_VEHICLE(E(p), 0, 0); }
bool putInVehicle(H p, H v, int seat) {
    PED::SET_PED_INTO_VEHICLE(E(p), E(v), seat);
    return VEHICLE::GET_PED_IN_VEHICLE_SEAT(E(v), seat) == E(p);
}
void registerTarget(H p, H t) { PED::REGISTER_TARGET(E(p), E(t), TRUE); }
H currentTarget(H p) { return Hd(PED::GET_CURRENT_TARGET_FOR_PED(E(p))); }
void forgetTarget(H p, H t) { PED::_REMOVE_TARGET(E(p), E(t)); }  // guide name; RDR2's _REMOVE_TARGET(ped, targetPed)
bool facing(H p, H o, float deg) { return PED::IS_PED_FACING_PED(E(p), E(o), deg) != FALSE; }
void clearDefensiveArea(H p) { PED::REMOVE_PED_DEFENSIVE_AREA(E(p), FALSE); }

uint32_t side(H p) { return PED::GET_PED_RELATIONSHIP_GROUP_HASH(E(p)); }
void setSide(H p, uint32_t s) { PED::SET_PED_RELATIONSHIP_GROUP_HASH(E(p), s); }
void setHomeSide(H p, uint32_t s) { PED::SET_PED_RELATIONSHIP_GROUP_DEFAULT_HASH(E(p), s); }
// The ped's law flags (RDR2's CLawBehavior: IsLaw, IsCop, CanReportSpottedPlayers, IsGuard, IsPolice, ... as bits),
// all cleared. Police and security models carry them from their model: with them the game's law system runs the
// ped (it answers crimes, arrests, goes after a wanted player) over our tasks.
void stripLaw(H p) { LAW::_SET_PED_LAW_BEHAVIOUR(E(p), 0); }
uint32_t homeSide(H p) { return PED::GET_PED_RELATIONSHIP_GROUP_DEFAULT_HASH(E(p)); }
bool canSee(H p, H t) { return PED::CAN_PED_IN_COMBAT_SEE_TARGET(E(p), E(t)) != FALSE; }
int relationTo(H p, H o) { return int(PED::GET_RELATIONSHIP_BETWEEN_PEDS(E(p), E(o))); }
H groupOf(H leader) { return Hd(PED::GET_PED_GROUP_INDEX(E(leader))); }
bool inGroup(H p, H g) { return PED::IS_PED_GROUP_MEMBER(E(p), E(g), FALSE) != FALSE; }
void joinGroup(H p, H g) { PED::SET_PED_AS_GROUP_MEMBER(E(p), E(g)); }
void leaveGroup(H p) { PED::REMOVE_PED_FROM_GROUP(E(p)); }
void setGroupTeleport(H p, H g, bool allowed) { PED::SET_PED_CAN_TELEPORT_TO_GROUP_LEADER(E(p), E(g), allowed ? TRUE : FALSE); }
}  // namespace ped

// ---- vehicle ---------------------------------------------------------------------------------
namespace vehicle {
bool seatFree(H v, int seat) { return VEHICLE::IS_VEHICLE_SEAT_FREE(E(v), seat) != FALSE; }
H pedInSeat(H v, int seat) { return Hd(VEHICLE::GET_PED_IN_VEHICLE_SEAT(E(v), seat)); }
}  // namespace vehicle

// ---- map blips -------------------------------------------------------------------------------
// GTA VI's blip natives are RDR2-style (a style hash first). Arguments as the game's own scripts pass them,
// from openrage's NativeDB for 1.0.2.1 (research/map/BLIPS.md); tested with the lab's blip commands.
namespace blips {
namespace {
constexpr uint64_t kAddForCoords = 0x09692FFDAAB262ACull, kSetAttached = 0x62918CED7CBC0752ull,
                   kSetSprite = 0xF812ADA38B08B2CDull, kRemove = 0xB8555AB50D3C3625ull, kExists = 0xBF7F4C4E327D05E8ull;
constexpr uint32_t kAttachHash = 0x48C76438u;  // the hash the game's scripts pass to _BLIP_SET_ATTACHED_ENTITY
}  // namespace
bool available() {
    for (uint64_t id : {kAddForCoords, kSetAttached, kSetSprite, kRemove, kExists})
        if (!game::nativeOk(id)) return false;
    return true;
}
int addAt(Vec3 at, uint32_t style) { return MAP::BLIP_ADD_FOR_COORDS(style, toVector3(at)); }
bool attach(int& blip, H e) {
    if (!blip || !entity::exists(e)) return false;
    const int got = _UNNAMED::_0x62918CED7CBC0752(blip, E(e), int(kAttachHash), 0, TRUE);
    if (got != 0 && got != -1) blip = got;
    return HUD::DOES_BLIP_EXIST(blip) != FALSE;
}
void setIcon(int blip, uint32_t icon) {
    if (blip && icon) HUD::SET_BLIP_SPRITE(blip, icon, FALSE);
}
bool setScale(int blip, float scale) { return blip && HUD::SET_BLIP_SCALE(blip, scale) != FALSE; }
bool addModifier(int blip, uint32_t modifier) { return blip && modifier && MAP::BLIP_ADD_MODIFIER(blip, modifier) != FALSE; }
// SET_BLIP_PRIORITY (0x028F05B3DB4CB0FA, 169 script calls): the handler only queues {blip, priority} for the map.
void setPriority(int blip, int priority) {
    if (blip) TASK::_0x028F05B3DB4CB0FA(blip, priority);
}
bool moveTo(int blip, Vec3 at) { return blip && HUD::SET_BLIP_COORDS(blip, toVector3(at)) != FALSE; }
bool exists(int blip) { return blip && HUD::DOES_BLIP_EXIST(blip) != FALSE; }
Vec3 position(int blip) { return blip ? toVec3(HUD::GET_BLIP_COORDS(blip)) : Vec3{}; }
void remove(int& blip) {
    if (!blip) return;
    // By pointer, as GTA V and RDR2 take it (a bare id read as an address would crash); a 16-byte cell.
    alignas(16) uint64_t cell[2] = {uint64_t(uint32_t(blip)), 0};
    HUD::REMOVE_BLIP(Any(reinterpret_cast<uintptr_t>(cell)));
    blip = 0;
}
}  // namespace blips

// ---- assets ----------------------------------------------------------------------------------
namespace assets {
bool loadModel(uint64_t key, int timeoutMs) { return game::loadModel(key, timeoutMs); }
void releaseModel(uint64_t key) { game::releaseModel(key); }
bool createPed(uint64_t key, Vec3 at, float heading, H* out) {
    Ped p;
    const bool ok = game::createPed(key, toVector3(at), heading, &p);
    *out = Hd(p);
    return ok;
}
}  // namespace assets

// ---- combat ----------------------------------------------------------------------------------
namespace combat {
void apply(H h, const Style& s) {
    const builds::BuildData& t = table();
    const Entity p = E(h);
    if (int v = t.ability[int(s.ability)]; v >= 0) PED::SET_PED_COMBAT_ABILITY(p, v);
    if (int v = t.movement[int(s.movement)]; v >= 0) PED::SET_PED_COMBAT_MOVEMENT(p, v);
    if (int v = t.range[int(s.range)]; v >= 0) PED::SET_PED_COMBAT_RANGE(p, v);
    if (int v = t.targetLoss[int(s.targetLoss)]; v >= 0) PED::SET_PED_TARGET_LOSS_RESPONSE(p, v);
    for (Flag f : s.on)
        if (int id = t.flag[int(f)]; id >= 0) PED::SET_PED_COMBAT_ATTRIBUTES(p, id, TRUE);
    for (Flag f : s.off)
        if (int id = t.flag[int(f)]; id >= 0) PED::SET_PED_COMBAT_ATTRIBUTES(p, id, FALSE);
    for (const auto& fv : s.floats)
        if (int id = t.fl[int(fv.first)]; id >= 0) PED::SET_COMBAT_FLOAT(p, id, fv.second);
}
int flag(H p, Flag f) {
    const int id = table().flag[int(f)];
    if (id < 0) return -1;
    return PED::_GET_PED_COMBAT_ATTRIBUTE(E(p), id) ? 1 : 0;
}
float value(H p, Float f) {
    const int id = table().fl[int(f)];
    if (id < 0) return NAN;
    return PED::GET_COMBAT_FLOAT(E(p), id);
}
int movement(H p) { return PED::GET_PED_COMBAT_MOVEMENT(E(p)); }
}  // namespace combat

}  // namespace engine
