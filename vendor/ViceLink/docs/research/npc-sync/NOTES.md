# Shared NPCs and zones ("bubble" sync), 0.8.0 design

Status: 🧪 built and unit/e2e-tested headless; **not yet played**. On by default since the release build (`npc_sync = true`); `false` turns it off.

## What already existed (traced before writing code)

* **Protocol** (`crates/gottwoapples-mp-proto/src/traffic.rs`): a server-authoritative entity registry from 1.0.0
  that nothing in the mod ever used: `EntityAdmitRequest` (owner proposes a car or ped: token, 64-bit model,
  compact state), `EntityAdmitted` (server assigns a net id), `EntityState` (batched `CompactPedState`, 19 bytes:
  pos 1/64 m, vel cm/s, heading, `tflag` bits, health 0..255), `EntityOwnerChange`, `EntityDespawn`,
  `EntityListDigest`. Cap bit `TRAFFIC_REGISTRY`.
* **Server** (`mp-server/src/registry.rs`, `server.rs`): admits, relays states from the owner to *everyone*, sends
  admits to *everyone*, and on leave hands the leaver's entities to the nearest player. Admits are sent once with no
  resend. Clients could not despawn anything (`EntityDespawn` from a client was ignored).
* **Mod**: `net/mod.rs` decodes all of these into `InboundMsg::Entity*` and can send admit requests and states, but
  no sync module consumed them. Player copies are spawned with `ped::spawn_player_copy` (it already has a
  `PedOrderTier::Traffic` budget), moved with `apply_copy_movement`, removed with `despawn_player_copy`
  (delete-record checked, the 2.7 crash guard of `docs/research/traffic/NOTES.md`).
* **Empty World** (`sync/empty_world.rs` + `gottwoapples_game::population`): full mode zeroes all ambient densities
  and deletes every ambient car and ped within 150 m; Light World keeps scenario peds (shopkeepers, gang hangouts,
  people sitting or working) and parked cars. Pop type `1..=5` only, never players, our copies, the local body or
  the hidden story ped (`SyncWorld::local_character_peds`).
* Research: `docs/research/traffic/NOTES.md` (pools, pop types, delete safety, owner/follower areas, bandwidth),
  `docs/research/popin/NOTES.md`.

## Words

* **Zone**: the area around one player (its **owner**) whose ambient people everybody in the zone sees.
* **Follower**: a player standing in someone else's zone. It hides its own ambient people and shows the owner's.
* **Zone state**: who owns which zone and how many followers it has. The server decides it; clients only obey.

## Who owns each NPC

The game makes ambient people only around its own player, so an NPC can only be read where it was made: **the zone
owner owns every NPC it shares**. There is no host-owns-all mode (the host's game has no people near a guest far
away) and ownership is never handed to another player (the other game has no such ped to drive): when an owner
leaves or stops being an owner its NPCs are despawned everywhere.

The server assigns zones once a second from the positions it already tracks from `PlayerState`
(`mp-server/src/server/npc.rs`, `assign_zones`, pure and unit-tested):

1. Only clients that negotiated `NPC_SYNC` take part; positions unknown → own zone.
2. Players are taken in ascending id. A player keeps its current owner while within **350 m** of it (hysteresis);
   otherwise it follows the nearest owner within **250 m**; otherwise it becomes an owner itself.
3. Owners are never followers, so there are no chains, and the lowest id near a group always owns it.

Each client gets `ZoneState { owner_id, followers }` (reliable event, tag 19) when its entry changes:
`owner_id == own id` means "you own your zone", `followers` tells an owner whether anybody looks (an owner with no
followers sends nothing at all).

## What goes on the wire

| Message | Direction | New? | Notes |
|---|---|---|---|
| `caps::NPC_SYNC` (bit 15) | Hello/Welcome | new | the mod always offers it; the server grants it only when `npc_sync = true` |
| `EventPayload::ZoneState { owner_id: u16, followers: u8 }` (tag 19, 3 bytes) | server → client | new | only to `NPC_SYNC` clients; dropped if a client sends it |
| `EntityAdmitRequest` (kind Ped) | owner → server | reused | accepted only from a current zone owner, at most 64 peds per owner |
| `EntityAdmitted` | server → owner + its followers | reused | was "to everyone"; re-sent to every follower every 2 s (covers a lost packet and a player who joins the zone later) |
| `EntityState` (Ped entries) | owner → server → followers | reused | Ped entries go only to the sender's followers; vehicle entries unchanged |
| `EntityDespawn` | owner → server → followers | reused, new direction | accepted only for the sender's own entities |
| `EntityDespawn` (`OwnerLeft` / `ServerRemoved`) | server → `NPC_SYNC` clients | reused | when an owner leaves or becomes a follower |

**Older builds keep working:** an old mod does not offer bit 15, so the server never assigns it a zone and never
sends it tag 19; it keeps its own ambient people. An old server never grants bit 15, so a new mod's NPC module stays
idle (`[npc] off: server did not grant NPC_SYNC`). Admits and states for peds only go to `NPC_SYNC` clients now;
nothing in any older mod consumed them.

## Bandwidth budget

* Owner shares at most **48** people within **200 m** (kept until 230 m so the edge does not flicker), nearest
  first, re-chosen twice a second; states 5 times a second. 200 m is about as far as the game makes people around
  its player, so a larger radius would find nobody more.
* State: 48 × (4 id + 1 kind + 19) = 1152 B → 2 packets (40 + 8 entries) ≈ **1.2 KB** × 5 Hz ≈ **6 KB/s** up per
  owner (only while it has followers), and the same down per follower.
* Admits: 48 × (18 + 23) ≈ 2 KB every 2 s ≈ **1 KB/s** per follower.
* Zone states: a few bytes when something changes.
* Total ≈ **7 KB/s per follower**, nothing at all when nobody is near anybody.
* Risk at these numbers: up to 48 extra peds in the follower's ped pool (pool budget is runtime config, not
  measured yet, research T6); spawns stay at 2 a tick.

## Spawn, drive, despawn, cleanup

Owner (`mp/src/sync/npcs.rs`, logic in `NpcSync`, game access behind `NpcBackend`):
* Reads the ped pool around itself: pop type `1..=5`, not a player, not in a vehicle, not the local body, not the
  hidden story ped, not one of our copies. Velocity is the position change between reads (no script handles made).
* New person → `EntityAdmitRequest` (at most 8 waiting at once; dropped after 5 s with no answer). Gone, dead and
  removed by the game, or beyond 230 m → `EntityDespawn`. Losing the owner role or the last follower → despawn all.

Follower:
* Holds its own ped population at 0 and deletes its own ambient people within 300 m (peds only, same delete-record
  checks and 8-a-tick limit as Empty World; its cars stay).
* Spawns at most 2 copies a tick (model streaming is asynchronous; `ModelLoading` just waits), invincible and
  AI-locked (`CopySpawnOptions { tier: Traffic, .. }`), drives them toward the latest state with the player-copy
  walker; a dead state kills the copy (health 0) and it stays until the owner despawns it.
* A copy whose owner sent nothing for **3 s**, or whose `EntityDespawn` / foreign `EntityOwnerChange` arrives, is
  removed with `despawn_player_copy`. Leaving the zone removes them all and gives the population back.
* Session end on the game thread removes every copy at once (off the game thread they are forgotten like player
  copies).

**Jason/Lucia are never deleted:** only entities this module spawned are ever despawned; the follower's ped sweep
excludes the local ped, every player ped, `local_character_peds` (the hidden story character) and every copy.

## Empty World and Light World

| Setting on a client | As owner | As follower |
|---|---|---|
| Empty World (full) | nothing to share: every ambient ped is already gone (`[npc] owner: Empty World clears all ambient people, nothing to share` once) | shows the owner's people; Empty World already holds the population at 0 |
| Light World | shares the people Light World keeps (scenario people: shopkeepers, gangs, people at work) | also clears its own scenario people within 300 m so they are not doubled |
| Off | shares walkers and scenario people | clears its own ambient people within 300 m |

Copies are POPTYPE_MISSION (AI lock) and in `SyncWorld::npc_copies`, so Empty World never deletes them.

## Logs (`[npc]` in ViceLink.log)

Every decision is one line: `zone: you own your zone (N followers)` / `zone: you follow player #N`,
`share #net model=… at …`, `admit timed out`, `unshare #net (reason)`, `copy #net spawned …`, `copy #net spawn
failed: <reason>`, `copy #net removed (<reason>)`, `follower: hiding own ambient people` / `giving them back`, and a
30 s summary. Server side: `[npc] zones: …` on every change, `[npc] admit refused: <reason>`.

## In-game tests still to do

1. N1: two players 50 m apart on a busy street, `npc_sync = true`, Empty World off. The follower's log says
   `zone: you follow player #1` and up to 48 `copy … spawned`; the same people walk the same way on both screens.
2. N2: walk 400 m apart: `zone: you own your zone`, copies removed, own people come back within ~10 s.
3. N3: Light World on both: shopkeepers/gang members appear once, not twice.
4. N4: the owner shoots a person: it falls on the follower's screen and stays until the owner's game removes it.
5. N5: the owner leaves the session: the follower's copies go (`removed (owner left)`), nothing left behind.
6. N6: an old client (0.7.0) in the same session sees its own people and nothing breaks.

Known limits: copies wear the model's default look (outfit/variation is not synced yet); a follower cannot hurt
copies (they are invincible, so both screens agree); peds in cars are not shared (traffic cars are not synced).
