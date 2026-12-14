# Net Client Agent Constraints

Rules for `crates/net-client`. Root invariants: `AGENTS.md` 4.4 and 7.6.

## Scope

- Client networking: handshake, avatars, the cooperative protocol and the carry
  state machine.
- The server is a pure relay and does not understand map content.

## Protocol

```rust
pub enum Up {
    Hello { protocol_version: u32, name: String }, // handshake
    Avatar(AvatarState),                 // high frequency, unreliable
    SyncEvent(SyncEvent),                // low frequency, reliable
    CarryRequest { target: PlayerId, mode: CarryMode },
    CarryAccept { initiator: PlayerId },
    CarryEnd { initiator: PlayerId },
    Bye,                                 // active disconnect
}

pub enum Down {
    Welcome { player_id: PlayerId, protocol_version: u32 },
    PlayerJoined { id: PlayerId, name: String },
    PlayerLeft { id: PlayerId },
    Avatar(PlayerId, AvatarState),
    SyncEvent(PlayerId, SyncEvent),
    CarryRequest(PlayerId, CarryMode),
    CarryAccept(PlayerId),
    CarryEnd(PlayerId),
    Disconnect { reason: String },
}

pub enum CarryMode {
    Grab,    // hold and follow
    Tether,  // elastic rope
    Ride,    // ride on top
    Launch,  // throw
}
```

## Rules

- Client-authoritative, server relay. **World state is not synchronized by
  default** (AGENTS.md 4.4); synchronization is opt-in per entity through a map
  `sync_rule`.
- The server never parses maps and never simulates.
- A carried player disables its own collision locally - that is the technical key
  to "carry-through-wall" behavior, plus a short grace window after a launch
  (`crates/net-client/src/carry.rs`).
- A protocol version mismatch ends the connection with `Disconnect`, not with a
  silent desync.
- Reliable messages (`SyncEvent`, carry transitions) are not dropped; avatar
  updates are.

## Verification

- `cargo test -p releste-net-client`
- `cargo test -p releste-net-client --features udp` (laminar transport).
