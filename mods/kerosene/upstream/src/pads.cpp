// On Linux PengVIn supplies physical controllers and filters its own GameInput packets.
#include "kerosene.h"
namespace pads {
bool readHid(util::Pad*,int*) {return false;} // no second read of the same evdev devices
int connectedFamily(){return std::max(0,pv_pad_family());}
void padSeen(){}
void keepFromGame(){blockGameInput(VH_BLOCK_PAD_NAV);}
void keepCameraPad(bool rightStick) {
    blockGameInput(PV_BLOCK_PAD_MOVEMENT | (rightStick ? PV_BLOCK_PAD_LOOK : 0));
}
bool cameraPadKept() { return true; }
void tick(){
    // The base game's bindings include F9. A function key assigned to a
    // Kerosene action belongs to the plugin while that action is bound.
    for(int i=0;i<int(ui::Hotkey::Count);++i){
        int key=ui::hotkey(ui::Hotkey(i));
        if(key>=VK_F1 && key<=VK_F12)pv_capture_key(key);
    }
}
void block(uint32_t what){
    if(what&kBlockMenuKeys){
        for(int k:{VK_BACK,VK_RETURN,VK_UP,VK_DOWN,VK_LEFT,VK_RIGHT,VK_NUMPAD0,VK_NUMPAD2,VK_NUMPAD4,VK_NUMPAD5,VK_NUMPAD6,VK_NUMPAD8,VK_OEM_MINUS,ui::hotkey(ui::Hotkey::Menu)})pv_capture_key(k);
    }
    blockGameInput(what & (VH_BLOCK_KEYBOARD|VH_BLOCK_PAD_NAV));
}
bool blockKey(int vk){if(vk<=0||vk>=256)return false;pv_capture_key(vk);return true;}
void shutdown(){}
}
