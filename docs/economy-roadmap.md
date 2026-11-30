# Economy roadmap: the late game as an economy game

Goal: after the first few waves, the interesting decisions become economic: what to produce,
where to send it, how to keep supply lines safe. Defense stays, but it is paid for by an economy
the player designs.

## Where it stands (0.6.0)

| Keep level | Unlocks |
|---|---|
| 1 Founding | Workers, digging, walls, farms, pallets, houses, bolt turrets |
| 2 Electricity | Windmills, frost and sniper turrets, lamps, trading post, workshop (upgrades 1–3) |
| 3 Logistics | Cart depots, carts, docks, boats |
| 4 Industry | Blacksmith (metal bars), blast turrets, workshop upgrades 4–5, trade carts to neutral markets |

**Tier 4 loop:**
- **Smithing:** iron + wood → the blacksmith (1–3 assigned smiths) → metal bars.
- **Spending bars:**
  - blast turrets (3 bars);
  - workshop levels 4–5 (4 and 8 bars);
  - selling at the trading post (5 bars → 15 gold).
- **Trade carts:** carts from a trading post loop to neutral markets for gold. A trip pays distance²/6000 (so 11–41 gold on the default map), which makes far markets and the bridges to reach them worth building.

## Next additions, roughly in order of value

### 1. Make trade routes something to defend
- **Raiders:** some wave enemies peel off toward the nearest trade cart or route. A lost cart drops its gold where it fell.
- **Road blocks:** a cart whose path crosses an enemy slows to a stop; soldiers set to "guard route" escort a cart line.
- **Roads:** a cheap gravel path tool. Carts move 50% faster on it, which makes laying out routes a real choice.

### 2. Production chains (more goods, more choices)

| Building | In | Out | Used for |
|---|---|---|---|
| Charcoal kiln | wood | charcoal | blacksmith fuel at 2× the wood's worth (smiths faster) |
| Sawmill | logs | planks | cheaper houses and depots, plank walls |
| Mill + bakery | grain (farms) | bread | food that feeds 2× per unit; soldiers' upkeep |
| Mason | stone | cut stone | stronger walls (stone bricks), keep level 5 |
| Goldsmith | gold + bars | jewellery | the best trade good: markets pay a premium |

Every chain is "assign workers + supply inputs by demand", the same pattern as the blacksmith
(`forge.rs`), so each is mostly data: inputs, outputs, seconds per item, building layout.

### 3. Markets with personalities
- **What each market wants:** one or two goods it pays double for, and one it sells cheap (e.g. Copperbridge buys bars, Saltmarsh Fair sells food). Carts can carry cargo out and goods back, not just fetch gold.
- **Saturation:** the more carts trade with one market, the less each trip pays (like the trading post's price drift). This spreads trade across markets.
- **Market towns:** a few houses, a well and several stalls round each market instead of one stall, so they read as places on the map.

### 4. Economy upgrades (spend bars and gold on the economy itself)
- **Steel tools:** workers dig, chop and build 25% faster (bars).
- **Wheelwright:** carts carry 60 instead of 40, trade carts 25% faster.
- **Guild hall:** the trading post's prices drift back twice as fast.
- **Banking (keep level 5):** gold in the keep earns 1% a minute, capped. It rewards saving for big purchases.

### 5. Information the player needs to run an economy
- **Economy panel:** income and spending per minute per resource, over the last 5 minutes, and which buildings are starved of inputs.
- **Route overlay:** on the minimap, each trade route's path, carts on it, and gold per minute.
- **Bottleneck hints on cards:** e.g. "Blacksmith: idle 40% of the time: waiting for iron".

### 6. Keep level 5, "Commerce"
- **Unlocks:** the mason, the goldsmith, banking, and a caravanserai (trade carts travel in convoys of three, protected by a guard).
- **Cost:** in cut stone and bars, so it can only be reached through the tier 4 economy.

## Notes for building these
- **New resources** go at the end of `resources::ALL` (saves list amounts in that order). Trading goods arrays pad old saves (`trade::per_good`).
- **New buildings** are appended to `BuildingKind`, and new blocks to the end of the block registry.
- **World features** (market towns, roads in world generation) change generation 4 only until 0.6.0 is released. After that they need a generation 5 (`WorldSettings.terrain_features`).
- **Long cart routes** use `Navigation::find_path_within` with a bigger search budget. If many routes are added, cache paths per (post, market) and drop the cache when the walking graph changes near the route.
