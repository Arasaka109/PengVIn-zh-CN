// Kerosene - every game build Kerosene has numbers for. A new build: copy the newest bNNN.h, fix the
// numbers that changed, and add one line to all() below.
#pragma once
#include <vector>

#include "b1794606036.h"

namespace builds {

inline const std::vector<BuildData>& all() {
    static const std::vector<BuildData> list = {
        b1794606036(),
    };
    return list;
}

// The table for a build stamp. Unknown builds get the newest table (the last one in all()).
inline const BuildData& find(uint32_t build, bool* known) {
    const std::vector<BuildData>& l = all();
    for (const BuildData& d : l)
        if (d.build == build) {
            if (known) *known = true;
            return d;
        }
    if (known) *known = false;
    return l.back();
}

}  // namespace builds
