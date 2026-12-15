// Kerosene - build 1794606036: Xbox Series 1.0.2.1 (game_scarlett_master.exe).
//
// Combat ids are the game's own enum values, read from its executable (tools/re/combat/README.md):
// BehaviourFlags table at 0x62E6B10, CombatFloats beside it. Verified in game 2026-12-03 (bg state).
#pragma once
#include "build_data.h"

namespace builds {

inline BuildData b1794606036() {
    using engine::combat::Flag;
    using engine::combat::Float;
    BuildData d;
    d.build = 1794606036u;
    d.name = "Xbox Series 1.0.2.1";

    d[Flag::AlwaysFight] = 7;
    d[Flag::AlwaysFlee] = 8;
    d[Flag::CanBeOverwhelmed] = 15;
    d[Flag::CanCharge] = 16;
    d[Flag::CanChaseTargetOnFoot] = 17;
    d[Flag::CanCommandeerVehicles] = 19;
    d[Flag::CanFightArmedPedsWhenNotArmed] = 23;
    d[Flag::CanInvestigate] = 25;
    d[Flag::DisableBulletReactions] = 38;
    d[Flag::DisableEntryReactions] = 42;
    d[Flag::DisableFleeFromCombat] = 43;
    d[Flag::DisablePinnedDown] = 48;
    d[Flag::DisableReactToBuddyShot] = 50;
    d[Flag::DisableSeekDueToLineOfSight] = 54;
    d[Flag::DoDrivebys] = 61;
    d[Flag::FleeIfVehicleDamaged] = 64;
    d[Flag::FleeWhilstInVehicle] = 65;
    d[Flag::LeaveVehicles] = 75;
    d[Flag::MaintainMinDistanceToTarget] = 76;
    d[Flag::OpenCombatWhenDefensiveAreaIsReached] = 78;
    d[Flag::PermitChargeBeyondDefensiveArea] = 80;
    d[Flag::QuitWhenTargetFleesInteractionFight] = 90;
    d[Flag::SwitchToAdvanceIfCantFindCover] = 96;
    d[Flag::UseCover] = 102;
    d[Flag::UseVehicle] = 115;
    d[Flag::FleeIfAnyPassengerDamagedByTarget] = 122;
    d[Flag::WaitToFleeUntilSiege] = 123;
    d[Flag::WaitToFleeUntilBreach] = 124;
    d[Flag::CanShootFromBoat] = 127;
    d[Flag::AllowFleeAsAmbientBoatOwner] = 144;
    d[Flag::FleeIfAmbientAndInDifferentInteriorThanTarget] = 145;
    d[Flag::IntimidatedWhenDisarmed] = 161;
    d[Flag::CanArrest] = 13;
    d[Flag::CanExecuteTarget] = 22;
    d[Flag::UseSweptSphereFriendlyBlockingDetection] = 113;  // hold fire while a friend is in the way

    d[Float::BulletReactionChance] = 7;
    d[Float::ChanceOfLastManFleeFromCombat] = 8;
    d[Float::DisarmWhenShotChance] = 12;
    d[Float::MaxShootingDistance] = 30;
    d[Float::MinimumDistanceToTarget] = 44;
    d[Float::PinnedDownHeavilySuppressedAmount] = 48;
    d[Float::PinnedDownModeratelySuppressedAmount] = 50;
    d[Float::StartStandAndFireDistance] = 55;
    d[Float::TriggerChargeTimeFar] = 61;
    d[Float::TriggerChargeTimeNear] = 62;
    d[Float::StumbleOnShotAtChance] = 69;

    // CombatMovement, CombatAbility, AttackRanges, TargetLossResponse: in enum order in this build.
    for (int i = 0; i < int(engine::combat::Movement::Count); ++i) d.movement[i] = i;
    for (int i = 0; i < int(engine::combat::Ability::Count); ++i) d.ability[i] = i;
    for (int i = 0; i < int(engine::combat::Range::Count); ++i) d.range[i] = i;
    for (int i = 0; i < int(engine::combat::TargetLoss::Count); ++i) d.targetLoss[i] = i;

    d.downHealth = 20;          // peds left at 6-10 health, not ragdolled, not flagged dead
    d.downRagdollHealth = 100;  // spawned peds have about 150
    d.vicehook.getPlayerWantedLevel = 0xF6740262543ACD06ull;  // the SDK wrapper's signature is wrong
    return d;
}

}  // namespace builds
