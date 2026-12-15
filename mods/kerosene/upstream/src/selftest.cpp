// Kerosene - in-game self test. Runs once per load, ~8 s after it, while Kerosene\selftest.run exists.
// Spawns test entities near the player, checks them with the game's own getters, logs PASS / FAIL lines
// ("selftest:") to ViceHook.log, and deletes everything it made.
#include "kerosene.h"

namespace selftest {
namespace {
int g_pass = 0, g_fail = 0;
void check(const char* what, bool ok, const std::string& detail = "") {
    (ok ? g_pass : g_fail)++;
    util::log("selftest: %s  %s%s%s", ok ? "PASS" : "FAIL", what, detail.empty() ? "" : "  -- ", detail.c_str());
}

uint64_t pickPedModel() {
    // A model the game accepts, from Ambient Male first (ordinary people), else any accepted one.
    for (const char* cat : {"Ambient Male", "Ambient Female", "Service & Workers"})
        for (const models::Model& m : models::list(models::PEDS))
            if (m.category == cat && m.state > 0) return m.key;
    for (const models::Model& m : models::list(models::PEDS))
        if (m.state > 0 && m.key != 0x6B13B6B43F959856ull) return m.key;
    return 0;
}

void run() {
    g_pass = g_fail = 0;
    Ped me = game::me();
    util::log("selftest: start (v%s)", KEROSENE_VERSION_STRING);

    // ---- vehicle ----
    uint64_t vkey = util::modelKey("banshee");
    game::loadModel(vkey, 5000);
    Vehicle v;
    bool ok = game::createVehicle(vkey, game::offset(me, 0.f, 10.f, 0.5f), game::heading(me), &v);
    check("create vehicle (banshee)", ok && game::exists(v), util::fmt("TLS slot %d", vspawn::slot()));
    if (ok) {
        check("vehicle has the requested model", game::modelOf(v) == vkey, util::fmt("0x%016llX", (unsigned long long)game::modelOf(v)));
        check("vehicle is a vehicle", ENTITY::IS_ENTITY_A_VEHICLE(v) != FALSE);
        WAIT(500);
        Vehicle keep = v;
        bool gone = game::deleteEntity(v);
        if (!gone) { for (int i = 0; i < 10 && ENTITY::DOES_ENTITY_EXIST(keep); ++i) WAIT(0); gone = !ENTITY::DOES_ENTITY_EXIST(keep); }
        check("delete vehicle (mission entity + DELETE_VEHICLE)", gone);
        if (!gone) {
            // Other routes, logged one by one.
            Entity r = keep;
            ENTITY::SET_ENTITY_AS_MISSION_ENTITY(r, FALSE, TRUE);
            VEHICLE::DELETE_VEHICLE(reinterpret_cast<Any>(&r));
            WAIT(0);
            bool g2 = !ENTITY::DOES_ENTITY_EXIST(keep);
            check("delete vehicle (mission entity FALSE,TRUE)", g2);
            if (!g2) {
                r = keep;
                ENTITY::SET_ENTITY_AS_NO_LONGER_NEEDED(reinterpret_cast<Any>(&r));
                WAIT(0);
                check("vehicle no longer needed accepted", true, ENTITY::DOES_ENTITY_EXIST(keep) ? "still exists" : "gone");
            }
        }
    }
    game::releaseModel(vkey);

    // ---- peds ----
    uint64_t pkey = pickPedModel();
    check("an accepted ped model is known", pkey != 0, util::fmt("0x%016llX %s", (unsigned long long)pkey, peds::nameOf(pkey).c_str()));
    game::loadModel(pkey, 5000);
    Ped a, b;
    bool okA = pkey && game::createPed(pkey, game::offset(me, 3.f, 6.f, 0.f), game::heading(me), &a);
    bool okB = pkey && game::createPed(pkey, game::offset(me, -3.f, 6.f, 0.f), game::heading(me), &b);
    check("create ped A", okA && game::isPed(a));
    check("create ped B", okB && game::isPed(b));
    check("created peds are visible", okA && ENTITY::IS_ENTITY_VISIBLE(a), "the game's async create leaves them hidden");
    game::releaseModel(pkey);
    if (okA && okB) {
        WAIT(500);
        std::vector<Ped> crowd = game::nearbyPeds(40.f, 64);
        bool seen = false;
        for (const Ped& p : crowd) seen = seen || p == a || p == b;
        check("nearby scan finds the test peds", seen, util::fmt("%zu peds found", crowd.size()));
        float sx = 0, sy = 0;
        Vector3 h = game::coords(a);
        h.z += 1.2f;
        check("marker projection on screen", game::worldToScreen(h, &sx, &sy), util::fmt("%.3f, %.3f", sx, sy));

        ENTITY::FREEZE_ENTITY_POSITION(a, TRUE);
        Vector3 p0 = game::coords(a);
        WAIT(1000);
        check("freeze holds the ped in place", game::dist(p0, game::coords(a)) < 0.3f);
        ENTITY::FREEZE_ENTITY_POSITION(a, FALSE);

        game::giveWeaponSet(a, 0);
        check("weapon set call accepted", true);

        PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(a, TRUE);
        PED::SET_PED_KEEP_TASK(a, TRUE);
        TASK::TASK_COMBAT_PED(a, b, 0, 0, 0, 0);
        bool combat = false;
        for (int i = 0; i < 30 && !combat; ++i) { WAIT(100); combat = PED::IS_PED_IN_COMBAT(a, b) != FALSE; }
        check("TASK_COMBAT_PED: A fights B", combat);

        TASK::CLEAR_PED_TASKS_IMMEDIATELY(b, FALSE, FALSE);
        PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(b, TRUE);
        TASK::TASK_FLEE_PED(b, me, 0, 0);
        bool flee = false;
        for (int i = 0; i < 30 && !flee; ++i) { WAIT(100); flee = PED::IS_PED_FLEEING(b) != FALSE; }
        check("TASK_FLEE_PED: B flees", flee);

        TASK::CLEAR_PED_TASKS_IMMEDIATELY(a, FALSE, FALSE);
        TASK::TASK_HANDS_UP(a, 5000, me, -1, 0);
        WAIT(300);
        check("TASK_HANDS_UP accepted", game::isPed(a));

        Ped c;
        bool clone = game::createPed(game::modelOf(a), game::offset(a, 1.5f, 0.f, 0.f), game::heading(a), &c);
        check("clone ped A", clone && game::isPed(c));
        if (clone) check("delete clone", game::deleteEntity(c));

        uint64_t next = 0;
        std::string nm;
        bool variant = peds::outfitVariant(pkey, +1, &next, &nm);
        check("outfit variant exists for the test model", variant, nm);
    }
    {
        Vector3 h = game::coords(me);
        h.z += 0.9f;
        float sx = 0, sy = 0;
        bool on = game::worldToScreen(h, &sx, &sy);
        check("projection of your own head", on, util::fmt("%.3f, %.3f", sx, sy));
    }
    {
        std::vector<Ped> ps = game::nearbyPeds(60.f, 64);
        std::vector<Vehicle> vs = game::nearbyVehicles(60.f, 64);
        check("nearby scan reads the game's array (more than ring sampling's 9)", ps.size() > 9 || vs.size() > 9,
              util::fmt("%zu peds, %zu vehicles within 60 m", ps.size(), vs.size()));
    }
    // Candidate CHANGE_PLAYER_PED: the native right after SET_PLAYER_MODEL in the code layout
    // (sort keys CommandChangePlayerModel -> CommandChangePlayerPed), signature (int, entity, bool, bool, bool) -> bool.
    if (okA && game::isPed(a)) {
        constexpr uint64_t kChangePlayerPed = 0x0AB768C90340657Cull;
        Ped orig = game::me();
        uint64_t r1 = vh::invoke<uint64_t>(kChangePlayerPed, game::player(), a, TRUE, FALSE, FALSE);
        WAIT(300);
        bool switched = game::me() == a;
        check("CHANGE_PLAYER_PED candidate: you control ped A", switched, util::fmt("ret %llu, player ped model 0x%016llX", (unsigned long long)(r1 & 0xFF), (unsigned long long)game::modelOf(game::me())));
        if (switched || game::me() != orig) {
            uint64_t r2 = vh::invoke<uint64_t>(kChangePlayerPed, game::player(), orig, TRUE, FALSE, FALSE);
            WAIT(300);
            check("switched back to your character", game::me() == orig, util::fmt("ret %llu", (unsigned long long)(r2 & 0xFF)));
        }
    }
    // The model changer end to end: become the test model, then restore.
    if (pkey) {
        uint64_t before = game::modelOf(game::me());
        bool became = game::setPlayerModel(pkey);
        check("become another ped (model changer)", became && game::modelOf(game::me()) == pkey);
        WAIT(500);
        Vector3 cam = CAM::GET_GAMEPLAY_CAM_COORD();
        check("the new ped is visible", ENTITY::IS_ENTITY_VISIBLE(game::me()));
        check("the camera follows the new ped", game::dist(cam, game::coords(game::me())) < 8.f,
              util::fmt("%.1f m from the ped", game::dist(cam, game::coords(game::me()))));
        bool back = game::restoreOriginal();
        check("restore original character", back && game::modelOf(game::me()) == before,
              util::fmt("model 0x%016llX", (unsigned long long)game::modelOf(game::me())));
    }
    if (okA) check("delete ped A", game::deleteEntity(a));
    if (okB) check("delete ped B", game::deleteEntity(b));

    util::log("selftest: done, %d passed, %d failed", g_pass, g_fail);
    util::notify("Kerosene self test: %d passed, %d failed (ViceHook.log)", g_pass, g_fail);
    MoveFileExW((util::dataDir() + L"selftest.run").c_str(), (util::dataDir() + L"selftest.done").c_str(), MOVEFILE_REPLACE_EXISTING);
}
}  // namespace

void tick(double now) {
    static double start = now;
    static bool done = false;
    if (done || now - start < 8.0 || !models::validationDone() || !game::me().valid()) return;
    done = true;
    if (util::fileExists(util::dataDir() + L"selftest.run")) jobs::post("Self test", run);
}

}  // namespace selftest
