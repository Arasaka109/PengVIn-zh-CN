// Kerosene - Bodyguards: armed peds that follow you, ride with you and fight for you.
//
// Built on the engine (engine.h), not on the hook: no natives, no hook types, no build numbers here.
//
// Each guard takes the player's relationship group and joins the player's ped group when the game has one.
// Guards ignore the game's fear events and run only what the watchdog (tick) gives them:
//  * fight: anyone shooting, fighting or hurting you, or fighting a guard, is a foe until dead or calm.
//    The squad splits across them and shoots from where they stand. A bigger wave does not make them run:
//    the combat settings that make the game's combat task flee are switched off (kStandAndFight; the build
//    table in src/builds/ says what each one is called in the running game);
//  * regroup: if you move off during a fight, a guard left behind runs back to its slot, then fights again;
//  * follow: a follow task to their formation slot, used when nobody is shooting;
//  * ride: guards left outside your vehicle are seated in free passenger seats, and leave when you do;
//  * keep up: a guard left behind after a teleport, once the fight is over, is moved back;
//  * loyal: a guard never fights you. Police and security models lose their law role (makeOurs), you can't hurt a
//    guard by accident, one the game still turns on you is put back on your side (one that keeps turning is sent
//    away), one with you in its line of fire steps aside, and nobody on your side is ever a foe.
// Guard references are kept in state.ini so a hot reload keeps control of them.
//
// Translations (0.10.0): the guards' status text in the selected language, by xuanwoa (github.com/xuanwoa, pull
// request #15).
#include "core.h"
#include "engine.h"

namespace bodyguards {
namespace {
using engine::Handle;
using engine::Vec3;
namespace ent = engine::entity;
namespace pd = engine::ped;
namespace wd = engine::world;
namespace cb = engine::combat;

constexpr int kMax = 7;  // one per formation slot; the game's group took 12 in a test, so this is our limit
constexpr float kCatchUp = 30.f, kThreatRadius = 70.f;
constexpr float kLineClear = 0.9f, kStep = 2.2f;  // you within 0.9 m of a guard's shot: it steps 2.2 m aside
constexpr int kTurnsToBanish = 3;                  // turned on you this often in 30 s: sent away

// Stand and shoot: no flee decision, no cover, no charge, no chase, no backing off, no flinching.
// The security models use the game's GUARD combat profiles, which can be overwhelmed and have a 30%
// last-man flee: that was the "more cops arrive and they run" decision.
const cb::Style& standAndFight() {
    static const cb::Style s = [] {
        using F = cb::Flag;
        using V = cb::Float;
        cb::Style st;
        st.ability = cb::Ability::Professional;
        st.movement = cb::Movement::Stationary;  // shoot from where they stand
        st.range = cb::Range::VeryFar;           // people spraying from down the street still get shot
        st.targetLoss = cb::TargetLoss::NeverLoseTarget;
        st.on = {F::AlwaysFight, F::DisableFleeFromCombat, F::DisableBulletReactions, F::DisableEntryReactions,
                 F::DisablePinnedDown, F::DisableReactToBuddyShot, F::DisableSeekDueToLineOfSight,
                 F::CanFightArmedPedsWhenNotArmed, F::UseVehicle, F::LeaveVehicles, F::DoDrivebys, F::CanShootFromBoat,
                 F::UseSweptSphereFriendlyBlockingDetection};  // no firing through you
        st.off = {F::AlwaysFlee, F::CanBeOverwhelmed, F::CanCharge, F::CanChaseTargetOnFoot, F::CanCommandeerVehicles,
                  F::CanInvestigate, F::FleeIfVehicleDamaged, F::FleeWhilstInVehicle, F::MaintainMinDistanceToTarget,
                  F::OpenCombatWhenDefensiveAreaIsReached, F::PermitChargeBeyondDefensiveArea,
                  F::QuitWhenTargetFleesInteractionFight, F::SwitchToAdvanceIfCantFindCover, F::UseCover,
                  F::FleeIfAnyPassengerDamagedByTarget, F::WaitToFleeUntilSiege, F::WaitToFleeUntilBreach,
                  F::AllowFleeAsAmbientBoatOwner, F::FleeIfAmbientAndInDifferentInteriorThanTarget,
                  F::IntimidatedWhenDisarmed,
                  F::CanArrest, F::CanExecuteTarget};  // the police and guard profiles' arrest moves
        st.floats = {{V::ChanceOfLastManFleeFromCombat, 0.f}, {V::BulletReactionChance, 0.f},
                     {V::StumbleOnShotAtChance, 0.f}, {V::DisarmWhenShotChance, 0.f},
                     {V::MinimumDistanceToTarget, 0.f}, {V::PinnedDownHeavilySuppressedAmount, -1.f},
                     {V::PinnedDownModeratelySuppressedAmount, -1.f}, {V::StartStandAndFireDistance, 250.f},
                     {V::MaxShootingDistance, 100.f}, {V::TriggerChargeTimeFar, 100000.f},
                     {V::TriggerChargeTimeNear, 100000.f}};
        return st;
    }();
    return s;
}

struct Preset { const char* label; const char* models[3]; };
const Preset kPresets[] = {
    {"Private Security", {"s_m_x_aa_privatesecurityhighend_00", "s_m_x_aa_privatesecurityhigh_00", nullptr}},
    {"Elite Coast Guard", {"s_m_x_aa_elitecoastguardheavy_00", "s_m_x_aa_elitecoastguardlight_00", "s_m_x_aa_elitecoastguard_00"}},
    {"Penthouse Security", {"g_m_m_penthouse_security_00", "g_m_m_penthouse_security_01", nullptr}},
    {"Bouncers", {"s_m_m_aa_bouncerhigh_00", "s_m_x_aa_bouncerlow_00", nullptr}},
    {"Guardia", {"g_m_m_guardia_grd_00", "g_m_m_guardia_00", "g_f_m_guardia_00"}},
    {"Hitman", {"cs_the_hitman", "cs_hitman", nullptr}},
    {"Valentina's Bodyguard", {"cs_valentinabodyguard", nullptr, nullptr}},
    {"Female Security", {"s_f_x_aa_privatesecurityhighend_00", "s_f_x_di_privatesecurity_00", "s_f_x_aa_securityguard_00"}},
};
const char* const kHealthNames[] = {"Normal", "Tough (2x)", "Tank (4x)", "Invincible"};
// Formation slots around the leader: x right, y forward (metres).
const float kSlots[kMax][2] = {{-1.4f, -1.2f}, {1.4f, -1.2f}, {-2.4f, -2.6f}, {2.4f, -2.6f}, {0.f, -3.0f}, {-3.4f, -0.2f}, {3.4f, -0.2f}};
Vec3 slotOffset(int slot) { return Vec3{kSlots[slot % kMax][0], kSlots[slot % kMax][1], 0.f}; }

struct Guard {
    Handle ped;
    std::string name;
    Handle target;              // who it was told to fight
    double deadAt = 0, seatSince = 0, exitSince = 0;
    double taskedAt = 0;        // when we last gave it a follow or combat task
    double stuckSince = 0;      // following, far from you and not moving
    double leashAt = 0;         // last time we put them back in their slot
    float lastDist = 0;         // distance to you last tick, to catch a guard bolting away
    Handle ride;                // the vehicle it rides in with you
    int followPace = 0;         // the pace of its follow task (1 walk, 2 run, 3 sprint), 0: none
    bool regrouping = false;    // in a fight, running back to its slot because you moved off
    bool stepping = false;      // in a fight, stepping out of the line that runs through you
    Vec3 stepOff;               // where to, in your frame
    double stepUntil = 0, stepAt = 0;
    double hurtYouAt = 0;       // the tick it hurt you
    int fightingYou = 0;        // ticks in a row the game said it was fighting you
    std::vector<double> turns;  // when it turned on you, the last 30 s
    bool banished = false;      // turned on you too often: removed after this tick
    int firingAtYou = 0;        // ticks in a row it fired with you in front of it and no foe there
};
std::vector<Guard> g_guards;

// Everyone the squad is fighting. A ped becomes a foe by fighting or hurting you or a guard, or by being
// shot at by you; it stays one until dead, gone, out of range, or calm for kForget seconds.
struct Foe {
    Handle ped;
    double seen = 0;
    bool ordered = false;  // Attack Aimed Target: everyone's priority until it's dead
};
std::vector<Foe> g_foes;
constexpr double kForget = 8.0;
int g_preset = 0, g_weapon = 1, g_health = 1, g_count = 2;  // weapon: a weapon-set index, or the last entry for none
bool g_defend = true, g_assist = true, g_rideAlong = true, g_keepUp = true, g_hold = false;
Handle g_leader;
double g_nextThink = 0, g_nextRegroup = 0, g_nextRegister = 0;
bool g_loaded = false, g_dirty = false;  // dirty: the guard list changed, refresh the open menu (UI fiber)
int g_pending = 0;  // hires queued on the worker fiber, not created yet
bool g_trace = false;     // lab bg trace on: what each guard does in a fight, in ViceHook.log every 2 s
double g_nextTrace = 0;

// The game's police relationship group (GTA V's name, the same hash in this game). A ped made in it is a police
// model, and a police model can't be a bodyguard (research/bodyguards/POLICE.md): the game won't let it fight
// police, and when the police come for you it goes after you, whatever group, law flags or combat profile it is
// given. Kerosene doesn't hire or recruit one.
uint32_t copSide() {
    static const uint32_t h = util::joaat("COP");
    return h;
}

std::string ref(const Handle& e) { return util::fmt("%016llX:%016llX", (unsigned long long)e.a, (unsigned long long)e.b); }

void save() {
    g_dirty = true;
    std::string v;
    for (const Guard& g : g_guards) v += (v.empty() ? "" : ",") + ref(g.ped);
    util::Ini ini;
    ini.load(util::dataDir() + L"state.ini");
    ini.set("bodyguards", v);
    ini.save(util::dataDir() + L"state.ini", "# Kerosene runtime state (used to recover after a hot reload)\n");
}

bool isGuard(const Handle& e) {
    for (const Guard& g : g_guards) if (g.ped == e) return true;
    return false;
}

int alive() {
    int n = 0;
    for (const Guard& g : g_guards) n += g.deadAt == 0 ? 1 : 0;
    return n;
}

Vec3 slotPos(const Handle& around, int slot) {
    const Vec3 o = slotOffset(slot);
    Vec3 p = ent::offset(around, o.x, o.y, 0.f);
    float z;
    if (wd::groundZ(p, &z) && std::fabs(z - p.z) < 2.5f) p.z = z;  // not a roof above you
    return p;
}

int maxHealth() { return g_health == 2 ? 800 : g_health == 1 ? 400 : 200; }

// No fear. They ignore the game's fear and shock events and run only our tasks: follow, or fight;
// the watchdog spots threats for them.
void harden(const Handle& p) {
    pd::ignoreEvents(p);
    pd::setAim(p, 100, 400);
    cb::apply(p, standAndFight());
    pd::resistKnockdown(p);
}

// Bullets must not knock an invincible guard around. Re-applied every tick: a burst of fire clears it.
void brace(const Handle& p) {
    pd::ignoreEvents(p);
    const bool god = g_health == 3;
    ent::setInvincible(p, god);
    pd::setRagdoll(p, !god);
}

// What makes a ped ours rather than the game's, re-applied every couple of seconds (game scripts reset peds):
//  * no law role. Police, SWAT, coast guard and security models carry law flags from their model, and with them
//    the game's law system runs the ped over our tasks: it won't fight for you, and it goes after you when you're
//    wanted or commit a crime near it. Cleared, it's a plain armed ped like a gang member;
//  * on your side, and kept there: the game puts a ped back in its model's own group (COP, SECURITY ...) now and
//    then, so that becomes your group too;
//  * nobody on your side can hurt it: you hitting it (a punch, a stray shot, your car) or a guard's crossfire used
//    to set it, and the rest of the squad with it, against you. Now there is nothing to answer.
// side 0: no player ped this frame, leave the sides alone.
void makeOurs(const Handle& p, uint32_t side) {
    pd::stripLaw(p);
    if (!side) return;
    pd::setSide(p, side);
    pd::setHomeSide(p, side);
    ent::shieldFrom(p, side);
}

// Everything that makes a ped one of yours. No waits: callable from either fiber.
void enlist(const Handle& p, bool arm) {
    ent::keep(p);
    const Handle m = wd::player();
    makeOurs(p, pd::side(m));
    // The player's ped group. The game takes it away during a wanted chase (and won't make the player the
    // leader of a new one); guards then follow on our own task until it's back.
    const Handle group = pd::groupOf(m);
    if (!g_hold && group.valid()) {
        pd::joinGroup(p, group);
        // The game's own "catch up to the leader" teleport is the pop that looks like a respawn.
        pd::setGroupTeleport(p, group, false);
    }
    harden(p);
    ent::setHealth(p, maxHealth());
    brace(p);
    // A ped created into gunfire is already fleeing by the time we get the handle. Drop that task
    // before the watchdog gives them a real one, or the first thing they do is run.
    pd::clearTasks(p, true);
    if (arm && g_weapon < pd::weaponSetCount()) pd::giveWeaponSet(p, g_weapon);
}

void applyHealth() {
    for (Guard& g : g_guards) {
        if (g.deadAt != 0 || !ent::exists(g.ped)) continue;
        ent::setHealth(g.ped, maxHealth());
        brace(g.ped);
    }
}

// The model to use for the n-th guard of a preset: its variants in turn, skipping ones the game rejects.
uint64_t presetModel(int preset, int n, std::string* name) {
    const Preset& pr = kPresets[preset];
    int count = 0;
    while (count < 3 && pr.models[count]) ++count;
    for (int k = 0; k < count; ++k) {
        const char* nm = pr.models[(n + k) % count];
        const uint64_t key = util::modelKey(nm);
        const models::Model* m = models::find(models::PEDS, key);
        if (m && m->state < 0) continue;
        *name = models::prettyName(nm);
        return key;
    }
    return 0;
}

int freeSeat(const Handle& v) {
    for (int s = 0; s < 8; ++s)
        if (engine::vehicle::seatFree(v, s)) return s;
    return -2;
}

bool seat(Guard& g, const Handle& v) {
    const int s = freeSeat(v);
    if (s < 0 || !pd::putInVehicle(g.ped, v, s)) return false;
    g.ride = v;
    return true;
}

void fight(Guard& g, const Handle& t, double now, bool clear) {
    // Clearing every tick, which a stuck flee flag used to do under heavy fire, snaps the ped to idle
    // and back: they stand in place and twitch. Clear only on a direct order.
    if (clear) pd::clearTasks(g.ped, true);
    g.target = t;
    g.followPace = 0;
    g.taskedAt = now;
    g.regrouping = false;
    pd::fight(g.ped, t);
    cb::apply(g.ped, standAndFight());  // the task loads the profile's own settings; put "stand here, never flee" back
}

// refresh: this ped is hostile right now, so the forget-timer starts over. A ped only "in combat" because
// our guards are shooting them is recorded once and then ages out, so a downed body doesn't pin the squad.
void markFoe(const Handle& p, double now, bool ordered = false, bool refresh = true) {
    for (Foe& f : g_foes)
        if (f.ped == p) {
            if (refresh) f.seen = now;
            f.ordered = f.ordered || ordered;
            return;
        }
    g_foes.push_back({p, now, ordered});
}

// Who is with you. Someone in your ped group (another script's bodyguards, a second copy of Kerosene's squad) is
// never a foe. Someone in your relationship group (your story partner) is not one for shooting or for fighting
// a guard, only for actually fighting or hurting you or a guard. Asked only of peds about to be marked.
struct YourSide {
    Handle me, group;
    uint32_t side = 0;
    YourSide() : me(wd::player()), group(pd::groupOf(me)), side(pd::side(me)) {}
    bool inGroup(const Handle& p) const { return group.valid() && pd::inGroup(p, group); }
    bool with(const Handle& p) const { return (side != 0 && pd::side(p) == side) || inGroup(p); }
};

// You stand in the shot from `from` to `to`: within kLineClear of the line, between the two.
bool inLineOfFire(const Vec3& from, const Vec3& to, const Vec3& you) {
    const float dx = to.x - from.x, dy = to.y - from.y, len2 = dx * dx + dy * dy;
    if (len2 < 1.f) return false;
    const float t = ((you.x - from.x) * dx + (you.y - from.y) * dy) / len2;
    if (t <= 0.f || t >= 1.f) return false;
    const float px = from.x + dx * t - you.x, py = from.y + dy * t - you.y, pz = from.z + (to.z - from.z) * t - you.z;
    return px * px + py * py < kLineClear * kLineClear && std::fabs(pz) < 2.f;
}

// Step the guard kStep sideways off its line to `to`, away from you, and fight again from there. Given as a
// follow to an offset in your frame: the move the regroup already uses mid-fight.
void stepAside(Guard& g, const Handle& m, const Vec3& at, const Vec3& to, const Vec3& here, double now) {
    float dx = to.x - at.x, dy = to.y - at.y;
    const float len = std::sqrt(dx * dx + dy * dy);
    if (len < 0.5f) return;
    dx /= len, dy /= len;
    float nx = -dy, ny = dx;
    if ((here.x - at.x) * nx + (here.y - at.y) * ny > 0.f) nx = -nx, ny = -ny;  // the side you're not on
    const float wx = at.x + nx * kStep - here.x, wy = at.y + ny * kStep - here.y;
    const Vec3 r = ent::offset(m, 1.f, 0.f, 0.f), f = ent::offset(m, 0.f, 1.f, 0.f);
    g.stepOff = Vec3{wx * (r.x - here.x) + wy * (r.y - here.y), wx * (f.x - here.x) + wy * (f.y - here.y), 0.f};
    pd::follow(g.ped, m, g.stepOff, 3.f);
    g.stepping = true;
    g.regrouping = false;
    g.stepAt = g.taskedAt = now;
    g.stepUntil = now + 2.0;
}

// The game turned this guard on you: drop that fight and put it back on your side. False once it has turned
// kTurnsToBanish times in 30 s (a police or guard model the game keeps sending after you): it goes.
bool reclaim(Guard& g, const Handle& m, double now, const char* why) {
    g.turns.erase(std::remove_if(g.turns.begin(), g.turns.end(), [now](double t) { return now - t > 30.0; }), g.turns.end());
    g.turns.push_back(now);
    util::log("bodyguards: %s turned on you (%s; our target %s, side %08X, yours %08X): %s", g.name.c_str(), why,
              g.target.valid() ? ref(g.target).c_str() : "-",
              pd::side(g.ped), pd::side(m), int(g.turns.size()) >= kTurnsToBanish ? "sent away" : "put back on your side");
    if (int(g.turns.size()) >= kTurnsToBanish) return false;
    pd::clearTasks(g.ped, !pd::vehicleUsing(g.ped).valid());  // immediately throws it out of a vehicle
    pd::forgetTarget(g.ped, m);
    makeOurs(g.ped, pd::side(m));
    ent::clearDamage(g.ped);  // forget who hurt it, or it picks you again
    harden(g.ped);
    brace(g.ped);
    g.target = Handle{};
    g.followPace = 0;
    g.regrouping = g.stepping = false;
    g.taskedAt = 0;
    g.fightingYou = 0;
    return true;
}

// Group membership is kept for the game's own help (seat entry); following itself is our task, so it holds
// whether or not the game lets them in the group.
void regroup() {
    const Handle m = wd::player();
    const uint32_t side = pd::side(m);
    if (g_guards.empty()) return;
    const Handle group = pd::groupOf(m);
    for (Guard& g : g_guards) {
        if (g.deadAt != 0 || !ent::exists(g.ped)) continue;
        // Resetting combat style in the middle of a firefight restarts the shooting animation.
        if (g_foes.empty()) harden(g.ped);
        makeOurs(g.ped, side);
        // In a fight the group follow task cancels combat, so they only rejoin the group once it's over.
        if (g_hold || !group.valid() || !g_foes.empty()) continue;
        if (!pd::inGroup(g.ped, group)) pd::joinGroup(g.ped, group);
        pd::setGroupTeleport(g.ped, group, false);
    }
}

void loadSaved() {
    g_loaded = true;
    util::Ini ini;
    ini.load(util::dataDir() + L"state.ini");
    for (const std::string& s : util::split(ini.get("bodyguards"), ',')) {
        if (s.size() < 33 || s[16] != ':') continue;  // 34 with a P: a police guard saved by a 0.9.1 test build
        Handle p;
        p.a = strtoull(s.substr(0, 16).c_str(), nullptr, 16);
        p.b = strtoull(s.substr(17, 16).c_str(), nullptr, 16);
        if (!ent::exists(p) || ent::isDead(p) || p == wd::player() || isGuard(p)) continue;
        if (s.size() == 34) {  // a police model from a test build: not a guard any more
            ent::remove(p);
            continue;
        }
        Guard g;
        g.ped = p;
        g.name = models::prettyName(peds::nameOf(ent::model(p)));
        harden(p);
        makeOurs(p, pd::side(wd::player()));
        g_guards.push_back(g);
    }
    if (!g_guards.empty()) {
        util::log("bodyguards: %zu taken back after a reload", g_guards.size());
        regroup();
    }
    save();
}

// Update the foe list: anyone in combat with you or a guard, anyone who hurt you or a guard, and the ped
// you're shooting at; never anyone on your side (YourSide). Damage is only looked up when the game says you or a
// guard took some; which guard hurt you is noted for the loyalty check in think().
void scanFoes(double now) {
    const Handle m = wd::player();
    const YourSide yours;
    if (g_assist && wd::playerShooting()) {
        const Handle t = wd::aimedEntity();
        if (ent::isPed(t) && t != m && !isGuard(t) && !pd::isDown(t) && !yours.inGroup(t)) markFoe(t, now);
    }
    std::vector<Handle> side{m}, hurt;
    for (const Guard& g : g_guards)
        if (g.deadAt == 0) side.push_back(g.ped);
    for (const Handle& e : side)
        if (ent::damagedByAnyPed(e)) hurt.push_back(e);
    if (!hurt.empty() && hurt[0] == m)
        for (Guard& g : g_guards)
            if (g.deadAt == 0 && ent::damagedBy(m, g.ped)) g.hurtYouAt = now;
    if (g_defend) {
        for (const Handle& p : wd::nearbyPeds(kThreatRadius, 64)) {
            if (p == m || isGuard(p) || pd::isDown(p)) continue;
            // Hostile: fighting you, or the one who just hurt you or a guard. Shooting counts too, unless it's
            // someone on your side shooting at someone else. That refreshes the timer. Fighting a guard only
            // counts once, so guards shooting a corpse don't keep it.
            bool attacks = pd::inCombatWith(p, m);
            for (size_t i = 0; i < hurt.size() && !attacks; ++i) attacks = ent::damagedBy(hurt[i], p);
            if (attacks) {
                if (!yours.inGroup(p)) markFoe(p, now);
                continue;
            }
            bool fights = pd::isShooting(p);
            for (size_t i = 1; i < side.size() && !fights; ++i) fights = pd::inCombatWith(p, side[i]);
            if (fights && !yours.with(p)) markFoe(p, now, false, pd::isShooting(p));
        }
    }
    for (const Handle& e : hurt) ent::clearDamage(e);  // the flags stay set otherwise
    const Vec3 here = ent::position(m);
    g_foes.erase(std::remove_if(g_foes.begin(), g_foes.end(), [&](const Foe& f) {
        if (!ent::exists(f.ped) || pd::isDown(f.ped) || isGuard(f.ped)) return true;  // a recruited foe is one of yours now
        if (f.ordered) return false;
        return now - f.seen > kForget || engine::dist(ent::position(f.ped), here) > kThreatRadius * 1.5f;
    }), g_foes.end());
}

// Pace to follow at: yours, one step up when they've fallen behind.
int followPace(const Handle& m, float behind) {
    const float v = ent::speed(m);
    int pace = v < 2.2f ? 1 : v < 5.f ? 2 : 3;
    if (behind > 7.f) pace = std::min(3, pace + 1);
    return pace;
}

void think(double now) {
    const Handle m = wd::player();
    if (!ent::exists(m)) return;
    // A model change, a story switch, or the game dropping the group during a chase:
    // put the guards back with the current player ped.
    if (m != g_leader || now >= g_nextRegroup) {
        g_leader = m;
        g_nextRegroup = now + 2.0;
        regroup();
    }
    bool changed = false;
    for (size_t i = 0; i < g_guards.size();) {
        Guard& g = g_guards[i];
        if (!ent::exists(g.ped)) {
            g_guards.erase(g_guards.begin() + long(i));
            changed = true;
            continue;
        }
        if (g.deadAt == 0 && ent::isDead(g.ped)) {
            g.deadAt = now;
            g_dirty = true;
            util::notify("Bodyguard down (%d left)", alive());
        }
        if (g.deadAt != 0 && now - g.deadAt > 10.0) {  // leave the body a moment, then clean up
            Handle p = g.ped;
            ent::remove(p);
            g_guards.erase(g_guards.begin() + long(i));
            changed = true;
            continue;
        }
        ++i;
    }
    if (changed) save();
    if (g_guards.empty()) return;

    const Handle veh = wd::playerVehicle();
    const Vec3 here = ent::position(m);
    const bool grounded = !ent::inAir(m) && !pd::isFalling(m);  // no catching up mid-air
    scanFoes(now);
    const bool tell = now >= g_nextRegister;
    // Ordered targets first, then whoever is closest to you. Stable enough that the squad does not
    // reshuffle every shot. Each guard keeps one until that ped is down, then takes the next free one.
    struct Cand { Handle ped; bool ordered; float d; };
    std::vector<Cand> cands;
    for (const Foe& f : g_foes) {
        if (!ent::exists(f.ped) || pd::isDown(f.ped)) continue;
        cands.push_back({f.ped, f.ordered, engine::dist(ent::position(f.ped), here)});
    }
    std::sort(cands.begin(), cands.end(), [](const Cand& a, const Cand& b) {
        if (a.ordered != b.ordered) return a.ordered;
        return a.d < b.d;
    });
    const auto isFoe = [&](const Handle& p) {
        for (const Cand& c : cands) if (c.ped == p) return true;
        return false;
    };
    std::vector<Handle> taken;
    int slot = 0;
    // lab bg trace on: what each guard does in a fight, as the game reports it, every 2 s.
    const bool trace = g_trace && !g_foes.empty() && now >= g_nextTrace;
    if (trace) {
        g_nextTrace = now + 2.0;
        std::string fs;
        for (const Foe& f : g_foes)
            fs += util::fmt(" %s(%08X%s)", ref(f.ped).c_str(), pd::side(f.ped), f.ordered ? ", ordered" : "");
        util::log("bg fight: you %s group %08X; foes:%s", ref(m).c_str(), pd::side(m), fs.c_str());
    }
    for (Guard& g : g_guards) {
        if (g.deadAt != 0) continue;
        if (trace && ent::exists(g.ped)) {
            const Handle cur = pd::currentTarget(g.ped);
            const char* whose = !cur.valid() ? "nobody" : cur == m ? "YOU" : cur == g.target ? "ours" : isGuard(cur) ? "a guard" : "another";
            util::log("bg fight:   %s %s: ours %s, game's %s (%s), firing %d, in that fight %d, sees it %d, group %08X home %08X%s%s",
                      g.name.c_str(), ref(g.ped).c_str(), g.target.valid() ? ref(g.target).c_str() : "-",
                      cur.valid() ? ref(cur).c_str() : "-", whose, pd::isShooting(g.ped) ? 1 : 0,
                      g.target.valid() && pd::inCombatWith(g.ped, g.target) ? 1 : 0,
                      g.target.valid() && pd::canSee(g.ped, g.target) ? 1 : 0, pd::side(g.ped), pd::homeSide(g.ped),
                      g.regrouping ? ", regrouping" : "", g.stepping ? ", stepping aside" : "");
        }
        const int mySlot = slot++;
        const Handle gv = pd::vehicleUsing(g.ped);
        const Vec3 at = ent::position(g.ped);
        brace(g.ped);

        // Loyal. It has turned on you if:
        //  * you are who it's after (its current target) and it's firing: what a police model's law response shows
        //    (in game its chase is not "combat" and its shots may miss, so nothing else fired). Firing, so a target
        //    reading that only means "the ped it follows" can never send a quiet guard away;
        //  * it's firing while facing you, and not at the foe we gave it;
        //  * with nobody of ours to shoot, the game says it's fighting you (twice running, so one odd reading does
        //    nothing) or it hurt you;
        //  * shooting one of our foes, it hurt you and the game says you're its fight.
        // A hit alone while it shoots one of our foes is a stray round: you're in its line of fire, and it steps
        // aside (below). A turned guard is put back on your side and forgets you.
        if (g.target.valid() && !isFoe(g.target)) g.target = Handle{};
        const bool fightingYou = pd::inCombatWith(g.ped, m);
        g.fightingYou = fightingYou ? g.fightingYou + 1 : 0;
        const bool hurtYou = g.hurtYouAt == now;
        const bool busy = g.target.valid();
        const bool firing = pd::isShooting(g.ped);
        const bool afterYou = firing && pd::currentTarget(g.ped) == m;
        // Firing with you in front of it and no foe there, twice running: a guard still firing at a foe that just went
        // down past you (seen in game) is not turning, the next tick it has a new foe or has stopped.
        bool youInFront = !afterYou && firing && engine::dist(at, here) < 60.f && pd::facing(g.ped, m, 15.f);
        for (size_t i = 0; i < cands.size() && youInFront; ++i) youInFront = !pd::facing(g.ped, cands[i].ped, 30.f);
        g.firingAtYou = youInFront ? g.firingAtYou + 1 : 0;
        const bool firingAtYou = g.firingAtYou >= 2;
        if (afterYou || firingAtYou || (busy ? (hurtYou && fightingYou) : (g.fightingYou >= 2 || hurtYou))) {
            const std::string why = util::fmt("after you %d, firing at you %d, fighting you %d, hurt you %d", afterYou ? 1 : 0,
                                              firingAtYou ? 1 : 0, fightingYou ? 1 : 0, hurtYou ? 1 : 0);
            if (!reclaim(g, m, now, why.c_str())) {
                g.banished = true;
                continue;
            }
            g.firingAtYou = 0;
        }

        // Ride with you: give the group AI a moment to walk in, then seat them.
        if (g_rideAlong && !g_hold && veh.valid()) {
            if (gv == veh) { g.seatSince = 0; g.ride = veh; }
            else if (!gv.valid()) {
                if (g.seatSince == 0) g.seatSince = now;
                if (now - g.seatSince > 2.5 && engine::dist(at, here) < 60.f && seat(g, veh)) g.seatSince = 0;
            }
        } else {
            g.seatSince = 0;
        }
        // Get out when you do.
        if (!veh.valid() && gv.valid() && gv == g.ride) {
            if (g.exitSince == 0) {
                g.exitSince = now;
                pd::leaveVehicle(g.ped);
            } else if (now - g.exitSince > 4.0 && grounded) {
                ent::teleport(g.ped, slotPos(m, mySlot));
                g.exitSince = 0;
                g.ride = Handle{};
            }
        } else if (!gv.valid()) {
            g.exitSince = 0;
            if (!veh.valid()) g.ride = Handle{};
        }

        // Tell them about new arrivals, but not every foe every tick: re-registering restarts their aim.
        if (tell)
            for (const Foe& f : g_foes) pd::registerTarget(g.ped, f.ped);

        // Fight. One combat task, kept until that target is down. Not while riding in your moving vehicle:
        // a combat task gets them out.
        const bool riding = veh.valid() && gv == veh && ent::speed(veh) > 3.f;
        if (!g_foes.empty()) {
            const Handle group = pd::groupOf(m);
            if (group.valid() && pd::inGroup(g.ped, group)) pd::leaveGroup(g.ped);
            // A defensive sphere makes them path around you. That path is the "running away".
            pd::clearDefensiveArea(g.ped);
        }
        // You moved off during a fight (they stand still while fighting). Run back to the slot, then fight
        // again from there. Not a teleport: that is what looked like respawning.
        const Vec3 off = slotOffset(mySlot);
        const float fromSlot = engine::dist2d(at, ent::offset(m, off.x, off.y, 0.f));
        const bool youMoving = ent::speed(m) > 1.5f;
        const bool onFootFight = !g_foes.empty() && !g_hold && !veh.valid() && !gv.valid();
        if (onFootFight && !g.regrouping && fromSlot > 7.f && now - g.taskedAt > 1.5) {
            pd::follow(g.ped, m, off, 3.f);
            g.regrouping = true;
            g.stepping = false;
            g.taskedAt = now;
        } else if (g.regrouping && (!onFootFight || (fromSlot < 3.f && !youMoving) || fromSlot < 1.5f)) {
            g.regrouping = false;
            g.target = Handle{};  // hand out a combat task below
            g.taskedAt = 0;
        }
        // You're in its line of fire (it stands still to shoot, and you may walk in front of it), or it just hit
        // you: a couple of steps aside, then it fights again from there.
        if (g.stepping && (!onFootFight || now >= g.stepUntil || engine::dist2d(at, ent::offset(m, g.stepOff.x, g.stepOff.y, 0.f)) < 0.8f)) {
            g.stepping = false;
            g.target = Handle{};
            g.taskedAt = 0;
        } else if (onFootFight && g.target.valid() && !g.regrouping && !g.stepping && now - g.stepAt > 2.5) {
            const Vec3 to = ent::position(g.target);
            if (hurtYou || inLineOfFire(at, to, here)) stepAside(g, m, at, to, here, now);
        }
        if (!riding && !cands.empty() && !g.regrouping && !g.stepping) {
            const auto takenAlready = [&](const Handle& p) {
                for (const Handle& u : taken) if (u == p) return true;
                return false;
            };
            Handle best;
            if (g.target.valid() && !takenAlready(g.target)) best = g.target;
            if (!best.valid()) {
                for (const Cand& c : cands)
                    if (!takenAlready(c.ped)) { best = c.ped; break; }
            }
            if (best.valid()) taken.push_back(best);
            // "In combat" reads 0 for guards that are shooting in this build, so this check is slow on purpose:
            // a fresh combat task restarts the aim.
            const bool cooled = now - g.taskedAt >= 6.0;
            const bool lost = !g.target.valid() || g.target != best;
            // Only nudge a guard who has gone quiet. Never clear: clearing under fire is the twitch.
            const bool quiet = cooled && best.valid() && best == g.target && !pd::isShooting(g.ped) &&
                               !pd::inCombatWith(g.ped, best);
            if (best.valid() && (lost || quiet)) fight(g, best, now, false);
        }

        if (g_foes.empty()) g.regrouping = g.stepping = false;
        // Keep Up: only once the fight is over (you teleported, or a guard got stuck far behind).
        if (g_keepUp && !g_hold && grounded && !gv.valid() && g_foes.empty()) {
            const float d = engine::dist(at, here);
            if (d > kCatchUp && now - g.leashAt > 4.0) {
                ent::teleport(g.ped, slotPos(m, mySlot));
                ent::setHeading(g.ped, ent::heading(m));
                g.leashAt = now;
                g.followPace = 0;
            }
        }

        // Follow when there is nobody to shoot. A guard keeping up with a sprint falls back, and
        // that must not reset the task every tick.
        if (gv.valid() || g.target.valid() || g.regrouping || g.stepping) g.followPace = 0;
        if (!g_hold && !g.target.valid() && !g.regrouping && !g.stepping && !veh.valid() && !gv.valid()) {
            const float d = engine::dist(at, here);
            const float gs = ent::speed(g.ped);
            const bool bolting = g.followPace == 0 && g.lastDist > 1.f && d > g.lastDist + 1.2f && gs > 3.f;
            const int pace = followPace(m, d);
            const bool stalled = d > 6.f && gs < 0.3f;
            if (!stalled) g.stuckSince = 0;
            else if (g.stuckSince == 0) g.stuckSince = now;
            const bool cooled = now - g.taskedAt > 1.0;
            const bool drifted = cooled && d > 4.5f && gs < 0.4f;
            const bool refresh = g.followPace == 0 || drifted || (bolting && cooled) ||
                                 (pace != g.followPace && cooled) || (g.stuckSince != 0 && now - g.stuckSince > 1.5);
            if (refresh) {
                if (bolting) pd::clearTasks(g.ped, true);
                pd::follow(g.ped, m, off, float(pace));
                g.followPace = pace;
                g.taskedAt = now;
                g.stuckSince = 0;
            }
        }
        g.lastDist = engine::dist(at, here);
    }
    if (tell) g_nextRegister = now + 2.0;
    // Sent away for turning on you again and again.
    bool sentAway = false;
    for (size_t i = 0; i < g_guards.size();) {
        if (!g_guards[i].banished) { ++i; continue; }
        Handle p = g_guards[i].ped;
        const std::string name = g_guards[i].name;
        if (ent::exists(p)) ent::remove(p);
        g_guards.erase(g_guards.begin() + long(i));
        util::notify("%s kept turning on you: sent away", name.c_str());
        sentAway = true;
    }
    if (sentAway) save();
}

void spawn(int n) {
    const int room = kMax - int(g_guards.size()) - g_pending;
    if (room <= 0) return util::notify(g_pending ? "Still hiring: wait a moment" : "You already have %d bodyguards (the most)", kMax);
    n = std::min(n, room);
    g_pending += n;
    const int preset = g_preset;
    jobs::post(n == 1 ? "Spawning a bodyguard" : "Spawning bodyguards", [n, preset] {
        int made = 0, police = 0;
        for (int i = 0; i < n; ++i) {
            --g_pending;
            if (int(g_guards.size()) >= kMax) continue;
            std::string name;
            const uint64_t key = presetModel(preset, int(g_guards.size()), &name);
            if (!key) {
                g_pending -= n - i - 1;
                return util::notify("This game build rejects the %s models", i18n::tr(kPresets[preset].label).c_str());
            }
            engine::assets::loadModel(key, 6000);
            const Handle m = wd::player();
            const Handle veh = wd::playerVehicle();
            const int slot = int(g_guards.size());
            const Vec3 pos = veh.valid() ? ent::offset(veh, (slot % 2 ? 3.f : -3.f), -1.f - float(slot), 0.f) : slotPos(m, slot);
            Handle p;
            const bool ok = engine::assets::createPed(key, pos, ent::heading(m), &p);
            engine::assets::releaseModel(key);
            if (!ok || !ent::exists(p)) {
                util::log("bodyguards: couldn't create %s", name.c_str());
                continue;
            }
            const uint32_t wasSide = pd::side(p), wasHome = pd::homeSide(p);
            if (wasSide == copSide() || wasHome == copSide()) {
                util::log("bodyguards: %s (%016llX) is a police model (group %08X): not hired", name.c_str(), (unsigned long long)key, wasSide);
                ent::remove(p);
                ++police;
                continue;
            }
            Guard g;
            g.ped = p;
            g.name = name;
            enlist(p, true);
            util::log("bodyguards: hired %s (%016llX): group %08X, home %08X -> group %08X, home %08X", name.c_str(),
                      (unsigned long long)key, wasSide, wasHome, pd::side(p), pd::homeSide(p));
            if (veh.valid() && g_rideAlong) seat(g, veh);
            g_guards.push_back(g);
            ++made;
        }
        save();
        if (made == 0 && police > 0) return util::notify("%s are police in this game: police can't be bodyguards", i18n::tr(kPresets[preset].label).c_str());
        if (made == 0) return util::notify("Couldn't spawn bodyguards (ViceHook.log)");
        util::notify(made == 1 ? "Bodyguard ready (%d with you)" : "%d bodyguards ready", made == 1 ? alive() : made);
    });
}
}  // namespace

bool isBodyguard(const engine::Handle& e) { return isGuard(e); }

void labTrace(bool on) {
    g_trace = on;
    g_nextTrace = 0;
    util::log("lab: bg trace %s", on ? "on: bg fight lines every 2 s in a fight" : "off");
}
void dismissAll() {
    for (Guard& g : g_guards) {
        Handle p = g.ped;
        if (ent::exists(p)) ent::remove(p);
    }
    g_guards.clear();
    g_foes.clear();
    save();
}

void spawnSquad(int n) { spawn(n); }

void logState() {
    const Handle m = wd::player();
    const Handle group = pd::groupOf(m);
    util::log("bg: me %s rel %08X group %s wanted %d foes %zu build %u%s", ref(m).c_str(), pd::side(m), ref(group).c_str(),
              wd::wantedLevel(), g_foes.size(), engine::build::id(), engine::build::known() ? "" : " (no table: using the newest)");
    for (const Foe& f : g_foes) {
        util::log("bg:   foe %s dist %.1f hp %d shoot %d ragdoll %d ordered %d seen %.1f s ago", ref(f.ped).c_str(),
                  engine::dist(ent::position(f.ped), ent::position(m)), ent::health(f.ped), pd::isShooting(f.ped) ? 1 : 0,
                  pd::isRagdoll(f.ped) ? 1 : 0, f.ordered ? 1 : 0, util::now() - f.seen);
    }
    for (const Guard& g : g_guards) {
        if (!ent::exists(g.ped)) continue;
        // The combat settings as the game holds them now: 1 1 0 0 0 and last-man 0 mean the stand-and-shoot style stuck.
        util::log("bg:   %s alwaysFight %d noFlee %d overwhelmed %d alwaysFlee %d cover %d lastMan %.2f move %d regroup %d",
                  ref(g.ped).c_str(), cb::flag(g.ped, cb::Flag::AlwaysFight), cb::flag(g.ped, cb::Flag::DisableFleeFromCombat),
                  cb::flag(g.ped, cb::Flag::CanBeOverwhelmed), cb::flag(g.ped, cb::Flag::AlwaysFlee), cb::flag(g.ped, cb::Flag::UseCover),
                  cb::value(g.ped, cb::Float::ChanceOfLastManFleeFromCombat), cb::movement(g.ped), g.regrouping ? 1 : 0);
        const double now = util::now();
        const int turned = int(std::count_if(g.turns.begin(), g.turns.end(), [now](double t) { return now - t <= 30.0; }));
        util::log("bg:   %s fighting you %d, turned on you %d times in 30 s, stepping aside %d, last hit you %.1f s ago",
                  ref(g.ped).c_str(), pd::inCombatWith(g.ped, m) ? 1 : 0, turned, g.stepping ? 1 : 0,
                  g.hurtYouAt > 0 ? now - g.hurtYouAt : -1.0);
        util::log("bg: %s %s pace %d flee %d dead %d member %d rel %08X relToMe %d dist %.1f hp %d veh %d combat %d target %s", g.name.c_str(),
                  ref(g.ped).c_str(), g.followPace, pd::isFleeing(g.ped) ? 1 : 0, ent::isDead(g.ped) ? 1 : 0,
                  pd::inGroup(g.ped, group) ? 1 : 0, pd::side(g.ped), pd::relationTo(g.ped, m),
                  engine::dist(ent::position(g.ped), ent::position(m)), ent::health(g.ped), pd::vehicleUsing(g.ped).valid() ? 1 : 0,
                  g.target.valid() && pd::inCombatWith(g.ped, g.target) ? 1 : 0, g.target.valid() ? ref(g.target).c_str() : "-");
    }
}

int buildMenu() {
    const int id = ui::create("Bodyguards", "bodyguards");
    const char* const* setNames = pd::weaponSetNames();
    std::vector<std::string> presets, weaponsL(setNames, setNames + pd::weaponSetCount()), health(kHealthNames, kHealthNames + 4);
    for (const Preset& p : kPresets) presets.push_back(p.label);
    weaponsL.push_back("Unarmed");

    ui::get(id).rebuild = [presets, weaponsL, health](ui::Menu& m) {
        m.list("Guard Type", &g_preset, presets, "Who you hire. Mixed outfits where the game has more than one. No police: in this game they turn on you when you're wanted.")
            .list("Weapons", &g_weapon, weaponsL, "The game's weapon loadout each new guard carries.")
            .list("Toughness", &g_health, health, "Health of every guard, applied to the ones you have too.", [] { applyHealth(); })
            .integer("Squad Size", &g_count, 1, kMax, 1, "%d", "How many Spawn Squad hires.")
            .action("Spawn Squad", "Hire the squad above. They spawn in formation around you, or in your vehicle's free seats.",
                    [] { spawn(g_count); })
            .val([] { return util::fmt("%d / %d", alive(), kMax); })
            .action("Spawn One Bodyguard", "Hire a single guard.", [] { spawn(1); })
            .action("Recruit Aimed Ped", "Aim at any ped (not police), open the menu and press this (within 20 s): it joins you as a bodyguard.", [] {
                if (int(g_guards.size()) + g_pending >= kMax) return util::notify("You already have %d bodyguards", kMax);
                const Handle t = wd::recentAimedPed(20.0);
                if (!ent::isPed(t) || pd::isPlayer(t)) return util::notify("Aim at a ped first, then press this");
                if (isGuard(t)) return util::notify("That's already one of your bodyguards");
                Guard g;
                g.ped = t;
                g.name = models::prettyName(peds::nameOf(ent::model(t)));
                if (pd::side(t) == copSide() || pd::homeSide(t) == copSide())
                    return util::notify("Police can't be bodyguards: the game turns them on you when you're wanted");
                pd::clearTasks(t, false);
                enlist(t, true);
                g_guards.push_back(g);
                // Someone you (or your guards) were fighting: the squad stops, it's one of you now.
                g_foes.erase(std::remove_if(g_foes.begin(), g_foes.end(), [&](const Foe& f) { return f.ped == t; }), g_foes.end());
                save();
                util::notify("%s works for you now", g.name.c_str());
            })
            // ---- orders ----
            .action("Attack Aimed Target", "Aim at a ped, open the menu and press this (within 20 s): every guard goes for it until it's dead.", [] {
                const Handle t = wd::recentAimedPed(20.0);
                if (!ent::isPed(t) || isGuard(t) || pd::isPlayer(t)) return util::notify("Aim at a ped first, then press this");
                const double now = util::now();
                markFoe(t, now, true);
                int n = 0;
                for (Guard& g : g_guards) if (g.deadAt == 0 && ent::exists(g.ped)) { fight(g, t, now, true); ++n; }
                util::notify(n ? "Guards attacking" : "You have no bodyguards");
            })
            .action("Follow Me", "Call off every fight and fall in behind you. They still defend you if attacked again.", [] {
                g_hold = false;
                g_foes.clear();
                for (Guard& g : g_guards) {
                    if (g.deadAt != 0 || !ent::exists(g.ped)) continue;
                    g.target = Handle{};
                    g.followPace = 0;
                    g.regrouping = false;
                    pd::clearTasks(g.ped, false);
                }
                regroup();
                ui::refresh();
            })
            .action("Hold Position", "They stay where they are and guard the spot until you say Follow Me.", [] {
                g_hold = true;
                for (Guard& g : g_guards) {
                    if (g.deadAt != 0 || !ent::exists(g.ped)) continue;
                    pd::leaveGroup(g.ped);
                    g.followPace = 0;
                    pd::standStill(g.ped);
                }
                ui::refresh();
            }).exp()
            .action("Bring Guards to Me", "Move every guard into formation around you.", [] {
                const Handle me = wd::player();
                int slot = 0;
                for (Guard& g : g_guards) {
                    if (g.deadAt != 0 || !ent::exists(g.ped)) continue;
                    if (pd::vehicleUsing(g.ped).valid()) { ++slot; continue; }
                    ent::teleport(g.ped, slotPos(me, slot++));
                    ent::setHeading(g.ped, ent::heading(me));
                }
            })
            .action("Dismiss All", "Send every bodyguard away (they're removed).", [] {
                const size_t n = g_guards.size();
                dismissAll();
                util::notify(n ? "Bodyguards dismissed" : "You have no bodyguards");
            })
            // ---- behaviour ----
            .toggle("Defend You", &g_defend, "The whole squad splits up and shoots anyone shooting you or a guard, from beside you. They don't run off.")
            .toggle("Back Up Your Shots", &g_assist, "Whoever you shoot at joins that same fight.")
            .toggle("Ride With You", &g_rideAlong, "Get in your vehicle's free seats, and out when you get out.")
            .toggle("Keep Up", &g_keepUp, "A guard left behind after you teleport is put back beside you once the shooting stops.")
            .info("Orders", "Hold Position or Follow Me.", [] { return i18n::tr(g_hold ? "Holding position" : "Following you"); });
        int n = 0;
        for (const Guard& g : g_guards) {
            if (!ent::exists(g.ped)) continue;
            const Handle p = g.ped;
            const bool dead = g.deadAt != 0;
            m.info(util::fmt("%d. %s", ++n, g.name.c_str()), "One of your bodyguards: health and distance.", [p, dead] {
                if (dead || !ent::exists(p) || ent::isDead(p)) return i18n::tr("Down");
                return util::fmt("HP %d  %.0f m", ent::health(p), engine::dist(ent::position(p), ent::position(wd::player())));
            });
        }
    };
    return id;
}

void tick(double now) {
    if (!g_loaded) {
        if (!wd::player().valid()) return;
        loadSaved();
    }
    if (g_dirty) {
        g_dirty = false;
        if (ui::isOpen()) ui::refresh();
    }
    if (g_guards.empty()) return;
    if (now < g_nextThink) return;
    g_nextThink = now + 0.25;
    think(now);
}

}  // namespace bodyguards
