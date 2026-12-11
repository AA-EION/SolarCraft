# Electrical protection, phases and microinverters

Design suggestions for the PV plant, implemented in `crates/model/src/devices.rs`, `phases.rs` and `bom.rs`. They are deterministic rules from public standards practice; ratings must be confirmed against local rules and the manufacturers' documents. API: `protection_devices`, `bill_of_materials`, `phase_report` (CLI `protection`, `bom`; MCP `get_protection_devices`, `get_bill_of_materials`, `get_phase_balance`).

## Protection devices (ELEC-010)

| Device | Rule | Source |
|---|---|---|
| String fuse (gPV) | Required with 3 or more strings in parallel on one tracker (interconnected inputs count as one). Rating In is the smallest of 10, 12, 15, 16, 20, 25, 32 A with 1.5 x Isc <= In <= 2.4 x Isc and In <= the module's maximum series fuse (`max_series_fuse_a`, when known). Voltage class >= cold string Voc. Two fuses per string (both poles). With no fitting rating the device is flagged `ok: false`. | IEC 62548 string overcurrent protection |
| DC switch-disconnector | One per string inverter: In >= 1.25 x Isc of the busiest tracker (next of 16..630 A), Un >= largest string Voc at the cold temperature used by the voltage check (600, 800, 1000, 1100, 1500 V). Poles = 2 per used input. Omit if the inverter integrates it. | IEC 60364-7-712, IEC 62548 |
| AC breaker | Next of 10, 13, 16, 20, 25, 32, 40, 50, 63, 80, 100, 125 A (then 160..1000 A) at least 1.25 x the inverter's maximum AC current. Current from Pac, the inverter's phases (assigned phase, else its `phases`, else the grid) and line-to-neutral voltage (a three-phase `v_ac` of 300 V or more is line-to-line). | IEC 60364-7-712, IEC 60364-4-43 |
| RCD | Type A by default; type B when the inverter's `rcd_type` is `type_b` (set it when the inverter has no simple separation or cannot exclude DC fault currents above 6 mA). A transformerless inverter left at type A gets a note to confirm this. 30 mA, rated current of the AC breaker. | IEC 60364-7-712 (712.531.3.101), IEC 62109-2 |
| SPD type 2, DC | One per used tracker, Ucpv >= 1.2 x cold string Voc. Recommendation: confirm with a lightning-risk assessment. | CLC/TS 50539-12 |
| SPD type 2, AC | One per inverter, Uc >= 1.1 x U0 (275 V for 230 V). Recommendation as above. | IEC 60364-5-53 |

Microinverter units get AC devices only (the DC side is extra-low-voltage module wiring); the breaker is sized for the whole group, to be split into branch circuits within the manufacturer's unit limit. AC battery inverters get a breaker, an RCD (type A) and no SPD.

Boundary behaviour is covered by the tests in `devices.rs` (a rating exactly at a bound is accepted; Isc 10 A gives 15 A, 10.01 A gives 16 A; 8 A AC current gives 10 A, 8.01 A gives 13 A).

## AC phases and unbalance (ELEC-014)

`ac_phases` (project section, absent by default) holds `assignments` (unit id or `storage:<n>` for the n-th AC battery inverter to `l1`, `l2`, `l3`, `three_phase` or `auto`) and an optional `unbalance_limit_va` (default 4600 VA, the VDE-AR-N 4105 limit between phases). Apparent power is the inverter's Pac (unity power factor; microinverters Pac times unit count). A single-phase inverter counts fully on its phase, a three-phase one a third on each. Unassigned single-phase inverters are not counted, so existing projects behave as before. Only a three-phase grid is checked. `AC_PHASE_UNBALANCE` (warning) appears when max minus min phase power is strictly above the limit: 4600 VA passes, 4601 VA warns. `AC_PHASE_INVERTER` (error) flags a single-phase assignment of a three-phase inverter or vice versa. Other countries' limits are entered through the override.

## Microinverters (ELEC-004)

An inverter with `modules_per_unit` 1, 2 or 4 is module-level. Units per string = ceil(modules / modules_per_unit); `validate` skips string-length and string-window checks and instead checks each module against the unit input (Voc, Vmp window, Isc/current limit, DC/AC ratio per unit). In the simulation every module has its own tracker (window, current and power limits of one input); shaded modules use their own curves, so there is no string mismatch. Inverter limits and the efficiency curve are evaluated on the aggregate of identical units (scaled Pac, DC limit, night and standby), which is exact for equal loading and slightly optimistic on clipping and part-load efficiency when units are loaded very unevenly. Saved (archived) string shading cannot be split into modules and keeps its in-string mismatch (`MICRO_ARCHIVED_SHADE`).

## Bill of materials (ELEC-011)

Lines: module per type (assigned modules), inverter or microinverter units, power optimizers (one per module), batteries, battery inverters, generators, DC/AC cable length per cross-section from the cable plan (DC string loop 2 x length + extra; AC single-phase 2 x length; three-phase 3 x length; times circuits) or, when the plan has no DC circuits, scene string routes (jumpers plus home run) without cross-section; string connectors (2 per string, string inverters only); mounting per module placed in the scene; and the protection devices above.

## Single-line diagram and schematic pages

`single_line_get`, `single_line_update` and `single_line_render` work on an editable single-line diagram. The diagram is generated from the plant (inverter units with their tracker inputs, string combiners, string fuses, DC isolators and surge protection, AC breaker, residual-current device and surge protection, the meter, the plant transformer when set, the grid point and the battery banks). Cable-plan circuits bound to a tracker or inverter label the connection that leaves it with cross-section, length, voltage drop and device rating. Node ids are stable, so `single_line_update {mode: "regenerate"}` keeps the positions and labels you edited and every node or connection you added (`add_nodes`, `add_edges`); `mode: "reset"` returns to the generated diagram. The saved diagram lives in the project (`single_line`). Symbols are simple geometric shapes drawn by SolarCraft (they do not reproduce a standard's drawings); `single_line_render` writes SVG or one landscape PDF page.

The Planner report adds three pages when the data exists: the single-line diagram (saved diagram or a cable plan), the protection and conductor schematic with a per-circuit table (cable plan), and the dimensioned DXF sheet as a figure (scene with a building or placed modules).
