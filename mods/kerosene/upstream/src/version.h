// Kerosene - version information. Bump these for every build you hand out, and add a CHANGELOG.md entry.
// src/Kerosene.rc includes this file too (0.12.0): the version info Windows shows for Kerosene.asi comes from here.
#ifndef RC_INVOKED  // the resource compiler reads only the #defines
#pragma once
#endif

#define KEROSENE_NAME           "Kerosene"
#define KEROSENE_VERSION_MAJOR  0
#define KEROSENE_VERSION_MINOR  12
#define KEROSENE_VERSION_PATCH  0
#define KEROSENE_VERSION_TAG    "alpha"          // "alpha", "beta", "rc1", "" for a release
#define KEROSENE_VERSION_STRING "0.12.0-alpha"

// The one game build every address-free native id in this plugin was checked against.
#define KEROSENE_GAME_BUILD     1794606036u      // Xbox Series 1.0.2.1 (game_scarlett_master.exe PE timestamp)
#define KEROSENE_GAME_BUILD_STR "Xbox Series 1.0.2.1"
