// Kerosene - engine: everything a feature needs from the game, in Kerosene's own words and types.
//
// The one rule: a feature that includes "core.h" + "engine.h" (and not "kerosene.h") cannot see the hook's
// natives, ids or types, so it keeps working when the hook or the game build changes. Only an engine adapter
// (engine_vicehook.cpp today) talks to the hook, and only the build tables (src/builds/) hold numbers that
// belong to one game build. See src/ENGINE.md for how to move a feature over, add a build or swap the hook.
//
// Threading: calls marked "worker" may wait, so make them only from a jobs::post job. Everything else is
// safe from either fiber.
#pragma once
#include <cmath>
#include <cstdint>
#include <string>
#include <utility>
#include <vector>

namespace engine {

// A game entity (ped, vehicle, object, ped group). Opaque: compare it, store it, pass it back.
struct Handle {
    uint64_t a = 0, b = 0;
    bool valid() const { return a != 0 || b != 0; }
    bool operator==(const Handle& o) const { return a == o.a && b == o.b; }
    bool operator!=(const Handle& o) const { return !(*this == o); }
};

struct Vec3 {
    float x = 0, y = 0, z = 0;
};
inline float dist(Vec3 a, Vec3 b) {
    const float dx = a.x - b.x, dy = a.y - b.y, dz = a.z - b.z;
    return std::sqrt(dx * dx + dy * dy + dz * dz);
}
inline float dist2d(Vec3 a, Vec3 b) {
    const float dx = a.x - b.x, dy = a.y - b.y;
    return std::sqrt(dx * dx + dy * dy);
}

// ---- the running game build ------------------------------------------------------------------
namespace build {
uint32_t id();       // the game executable's build stamp
const char* name();  // "Xbox Series 1.0.2.1"
bool known();        // false: no table in src/builds/ for this build; the newest table is used instead
}  // namespace build

// ---- the player and the world around them ----------------------------------------------------
namespace world {
Handle player();                                    // the ped you control
Handle playerVehicle();                             // the vehicle you're using, or none
int wantedLevel();
bool playerShooting();
Handle aimedEntity();                               // what you're free-aiming at right now
Handle recentAimedPed(double maxAgeSeconds);        // the ped you aim at, or aimed at within that time
std::vector<Handle> nearbyPeds(float radius, int max);  // not you, not other players; nearest first
std::vector<Handle> nearbyVehicles(float radius, int max);  // not the one you're in; nearest first
std::vector<Handle> pedsNear(Handle ped, int max);       // the game's nearby list of any ped (yours is short, ~16)
std::vector<Handle> vehiclesNear(Handle ped, int max);   // the vehicles in that ped's nearby list
bool groundZ(Vec3 at, float* z);
bool waypoint(Vec3* out);                           // false: no waypoint set (z may be 0: not loaded yet)
void clock(int* hours, int* minutes);               // the game's time of day
bool playerAiming();                                // free aiming with a weapon (corroborated, not verified)
}  // namespace world

// ---- the screen and the camera that renders it ----------------------------------------------
namespace screen {
bool project(Vec3 w, float* x, float* y);           // window fractions 0..1 (origin top left); false: off screen
Vec3 cameraPosition();                              // the camera the game rendered this frame
float cameraYaw();                                  // radians; forward = (-sin yaw, cos yaw, 0)
}  // namespace screen

// ---- any entity ------------------------------------------------------------------------------
namespace entity {
bool exists(Handle e);
bool isPed(Handle e);
bool isDead(Handle e);
Vec3 position(Handle e);
float heading(Handle e);                            // the game's own unit (radians in GTA VI)
void setHeading(Handle e, float h);
Vec3 offset(Handle e, float right, float forward, float up);  // a point relative to the entity
float speed(Handle e);                              // m/s
bool inAir(Handle e);
int health(Handle e);
int maxHealth(Handle e);
void setHealth(Handle e, int value);                // sets the maximum too
void setInvincible(Handle e, bool on);              // no damage at all
void keep(Handle e);                                // never streamed out or cleaned up by the game
void teleport(Handle e, Vec3 at);
bool remove(Handle& e);                             // true when it is gone
uint64_t model(Handle e);                           // the game's 64-bit model key
bool damagedByAnyPed(Handle e);
bool damagedBy(Handle victim, Handle attacker);
void clearDamage(Handle e);                         // forget who last hurt it
void shieldFrom(Handle e, uint32_t side);           // nobody in that relationship group can hurt it
}  // namespace entity

// ---- peds ------------------------------------------------------------------------------------
namespace ped {
bool isPlayer(Handle p);
bool isHuman(Handle p);                             // false for animals (the Animations page filters on it)
bool isRagdoll(Handle p);
bool isFalling(Handle p);
bool isShooting(Handle p);
bool isFleeing(Handle p);
bool inCombatWith(Handle p, Handle target);
bool isDown(Handle p);                              // dead or out of a fight (this build's rules: builds/)
Handle vehicleUsing(Handle p);                      // in it, or getting in or out
bool isKilled(Handle p);                            // dead as this build leaves them: flagged dead, or at or below down health
bool inAnyVehicle(Handle p);                        // sitting in one now (IS_PED_IN_ANY_VEHICLE, as Freeze World uses it)

// Behaviour
void ignoreEvents(Handle p);                        // no reacting to fear and shock events; keep our task
void setAim(Handle p, int accuracy, int shootRate);
void setRagdoll(Handle p, bool allowed);            // from anything, the player's bumps included
void resistKnockdown(Handle p);                     // bullet hits and bumps don't knock it over
void giveWeaponSet(Handle p, int index);            // the game's loadouts, see weaponSetNames()
const char* const* weaponSetNames();
int weaponSetCount();

// Tasks
void clearTasks(Handle p, bool immediately);
void fight(Handle p, Handle target);
void follow(Handle p, Handle leader, Vec3 offset, float pace);  // pace: 1 walk, 2 run, 3 sprint
void standStill(Handle p);
void leaveVehicle(Handle p);
bool putInVehicle(Handle p, Handle vehicle, int seat);
void registerTarget(Handle p, Handle target);       // tells a fighting ped about another enemy
Handle currentTarget(Handle p);                     // who it is after right now (combat or the law's chase), or none
void forgetTarget(Handle p, Handle target);         // takes target off its list of enemies
bool facing(Handle p, Handle other, float degrees); // other is within that cone in front of it
void clearDefensiveArea(Handle p);

// Sides and groups
uint32_t side(Handle p);                            // relationship group hash
void setSide(Handle p, uint32_t side);
void setHomeSide(Handle p, uint32_t side);          // the group the game puts it back in (default: the model's own)
void stripLaw(Handle p);                            // no police, guard or bounty role: it reports, arrests and chases no one
uint32_t homeSide(Handle p);
bool canSee(Handle p, Handle target);               // in its fight, it can see that target
int relationTo(Handle p, Handle other);
Handle groupOf(Handle leader);                      // none while the game has taken the group away
bool inGroup(Handle p, Handle group);
void joinGroup(Handle p, Handle group);
void leaveGroup(Handle p);
void setGroupTeleport(Handle p, Handle group, bool allowed);  // the game's "pop to the leader"
}  // namespace ped

namespace vehicle {
bool seatFree(Handle v, int seat);
Handle pedInSeat(Handle v, int seat);
}  // namespace vehicle

// ---- the game's own map blips (minimap and pause map) ----------------------------------------
// A blip is an int handle, 0 for none. Styles, icons and modifiers are the game's names as util::joaat hashes
// (blip_style_enemy, blip_npc, blip_modifier_pulse_forever ...: research/map/BLIPS.md). The game checks every
// handle, so a stale one is harmless; it removes a blip that follows an entity when that entity goes.
namespace blips {
bool available();                                   // every native below is in the running game
int addAt(Vec3 at, uint32_t style);                 // a blip at a point (tested in game)
bool attach(int& blip, Handle e);                   // make it follow e (tested); the handle may change
void setIcon(int blip, uint32_t icon);              // the icon drawn (tested); 0 is ignored
bool setScale(int blip, float scale);               // 1 = the style's size (not yet tested)
bool addModifier(int blip, uint32_t modifier);      // pulse, hidden ... (not yet tested)
void setPriority(int blip, int priority);           // draw order on the map, higher on top (queued by the game; any int)
bool moveTo(int blip, Vec3 at);                     // SET_BLIP_COORDS (tested): for blips that aren't pinned
bool exists(int blip);
Vec3 position(int blip);
void remove(int& blip);                             // and sets it to 0 (tested)
}  // namespace blips

// ---- models (worker) -------------------------------------------------------------------------
namespace assets {
bool loadModel(uint64_t key, int timeoutMs);        // worker
void releaseModel(uint64_t key);
bool createPed(uint64_t key, Vec3 at, float heading, Handle* out);  // worker
}  // namespace assets

// ---- combat settings -------------------------------------------------------------------------
// Kerosene's names for the game's combat settings. Each build table maps them to that build's ids;
// a setting the running build has no id for is skipped, never guessed.
namespace combat {
enum class Flag : uint8_t {
    AlwaysFight, AlwaysFlee, CanBeOverwhelmed, CanCharge, CanChaseTargetOnFoot, CanCommandeerVehicles,
    CanFightArmedPedsWhenNotArmed, CanInvestigate, DisableBulletReactions, DisableEntryReactions,
    DisableFleeFromCombat, DisablePinnedDown, DisableReactToBuddyShot, DisableSeekDueToLineOfSight, DoDrivebys,
    FleeIfVehicleDamaged, FleeWhilstInVehicle, LeaveVehicles, MaintainMinDistanceToTarget,
    OpenCombatWhenDefensiveAreaIsReached, PermitChargeBeyondDefensiveArea, QuitWhenTargetFleesInteractionFight,
    SwitchToAdvanceIfCantFindCover, UseCover, UseVehicle, FleeIfAnyPassengerDamagedByTarget, WaitToFleeUntilSiege,
    WaitToFleeUntilBreach, CanShootFromBoat, AllowFleeAsAmbientBoatOwner,
    FleeIfAmbientAndInDifferentInteriorThanTarget, IntimidatedWhenDisarmed, CanArrest, CanExecuteTarget,
    UseSweptSphereFriendlyBlockingDetection,
    Count
};
enum class Float : uint8_t {
    BulletReactionChance, ChanceOfLastManFleeFromCombat, DisarmWhenShotChance, MaxShootingDistance,
    MinimumDistanceToTarget, PinnedDownHeavilySuppressedAmount, PinnedDownModeratelySuppressedAmount,
    StartStandAndFireDistance, TriggerChargeTimeFar, TriggerChargeTimeNear, StumbleOnShotAtChance,
    Count
};
enum class Movement : uint8_t { Stationary, Defensive, WillAdvance, WillRetreat, Count };
enum class Ability : uint8_t { Poor, Average, Professional, Count };
enum class Range : uint8_t { Near, Medium, Far, VeryFar, Count };
enum class TargetLoss : uint8_t { ExitTask, NeverLoseTarget, SearchForTarget, Count };

struct Style {
    Ability ability = Ability::Professional;
    Movement movement = Movement::Stationary;
    Range range = Range::Far;
    TargetLoss targetLoss = TargetLoss::NeverLoseTarget;
    std::vector<Flag> on, off;
    std::vector<std::pair<Float, float>> floats;
};
void apply(Handle p, const Style& s);
int flag(Handle p, Flag f);       // 1 or 0 as the game holds it; -1: this build has no id for it
float value(Handle p, Float f);   // NAN: this build has no id for it
int movement(Handle p);           // the game's movement id as it holds it
}  // namespace combat

}  // namespace engine
