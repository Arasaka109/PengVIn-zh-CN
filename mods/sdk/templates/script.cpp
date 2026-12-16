// @NAME@: a script on the title's script thread.
#include <pengvin_mod.hpp>

// The host starts this once the title runs. Porting a mod that has its own loop? Declare that
// function here instead (void ScriptMain();) and keep PENGVIN_SCRIPT below.
void ScriptMain() {
    pengvin::notify("@NAME@ loaded");
    do {
        // Your work for this frame. Natives are called from here, for example:
        //   uint64_t out[4];
        //   if (pengvin::invoke(pengvin::native("PLAYER::PLAYER_PED_ID"), {}, out)) { ... }
    } while (pengvin::wait(0));
}

PENGVIN_SCRIPT(ScriptMain)
