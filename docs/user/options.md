# Options, autosave, shared libraries and diagnostics

## Options (PRJ-018)

One per-user document, `ui_settings.json` in the configuration folder, read with `ui_settings` and
changed with `set_ui_settings` (every key optional, `null` clears it; unknown keys and invalid values
are refused). Both desktop shells show it as the Options page or dialog.

From the command line: `solarcraft options get [key]` prints the document (with `--json`, or one key of its `settings`) and
`solarcraft options set language=de autosave_interval_s=120 currency=null` saves keys (values are JSON,
bare words are text, `null` clears a key). It is the same API call as the dialog, so the same
validation applies.

| Key | Values |
|---|---|
| `language` | `en`, `es`, `de`, `pt-BR`, `fr`, `it`, `pl`, `cs`, `tr` (also used when the shell starts) |
| `unit_system` | `metric` or `imperial` (display only; the engine stays SI) |
| `currency` | three capital letters, applied to the tariff of **new** projects |
| `default_template` | name of a saved report template |
| `autosave_interval_s` | `0` (off) or 5 to 3600, default 60 |
| `default_models` | `diffuse_model`, `transposition`, `iam`, `cell_temperature` for **new** projects, checked against the project model |
| `library_folders` | extra folders of library files searched with your library (up to 16) |
| `shared_library_path`, `shared_library_writable` | company-shared library, read-only unless the second flag is set |
| `diagnostics_level` | `off`, `errors` (default) or `verbose` |

Options only seed new projects or change what the shell shows; they never change an existing project,
its results or its `inputs_hash`.

## Autosave and recovery (PRJ-007)

Every edit is already a durable transaction, so a project file always opens at its last committed
state. On top of that the shell opens a session per project (`autosave_session_open`), calls
`autosave_tick` every `autosave_interval_s` (a consistent copy of the project is kept when it changed;
the newest five are retained) and closes the session on exit. After a crash or kill the next start
finds the unclosed sessions (`recovery_list`): the user keeps the last saved state, restores an
autosave snapshot to a new file (`recovery_restore`) or dismisses the entry (`recovery_discard`).

## Shared libraries (CAT-003)

Library folders and the shared library hold library files (`*.sqlite`, the format of your own
library). They are opened read-only; `shared_library_publish` is the only write and needs
`shared_library_writable`. `library_search_merged` (and `catalog_search` with `include_libraries`)
lists your library (`local`), the shared one (`shared`) and the folders (`folder:<name>`) with a
`source_tag`. **Conflict rule:** the same kind and id with different content in several libraries
shows the newest revision (ties: local, shared, folders), marks it `conflict` and lists the others as
`alternatives`; identical copies are one entry. Publishing refuses to replace a newer, different
shared record (`CONFLICT`) unless `force`; `shared_library_pull` copies the shared version into your
library as a new revision. Nothing is deleted by merging.

**Three-way merge.** A pull or a publish stores the shared version as the record's *base*. If you
edited your copy and a colleague edited the shared one, `shared_library_merge {kind, id}` compares
base, yours and theirs field by field: a field changed on one side only (or to the same value on
both) merges by itself; a field changed differently on both sides is listed under `conflicts` with
the base, your and their value. `shared_library_resolve {kind, id, choices}` saves the merged record
as a new revision once every conflict has a choice (`"mine"`, `"theirs"` or `{"value": ...}`, keyed
by the field's JSON pointer such as `/i_mp`). A record that was never pulled has no base, so every
difference is a conflict. Fitted module parameters are recomputed from the merged datasheet fields.

## Catalog categories (CAT-013)

Trackers, mounting systems, fuses, circuit breakers, SPDs, cables, heat pumps, boilers and hot water
tanks, and electric vehicles (`ev_vehicle`: battery kWh, AC and DC charge power, consumption per
100 km, V2G capability) are library kinds with schemas (`category_schemas`), validation on save,
filtered search (`category_search`) and the normal JSON/CSV library exchange.

`category_pin {file, kind, id}` embeds a copy of a record in the project with its provenance
(library, revision, time) in `library.pinned_categories`; `category_unpin` and `category_pinned`
remove and list them. Pinned records do not change the simulation or its results. Pinned mounting
systems (matched to the scene's mount type), cables (same use, conductor and cross-section as a cable
plan row) and fuses, circuit breakers and SPDs (when their rating meets the computed duty) name the
parts in the bill of materials. `validate` warns (`PINNED_FUSE_RATING`, `PINNED_BREAKER_RATING`,
`PINNED_SPD_RATING`) when a pinned protection device does not meet the duty of a device in the design.
`category_apply_tracker {file, array, tracker_id, axis_azimuth_deg?, gcr?, set_motor_power?}` copies a
pinned tracker into an array's tracker settings. `ev_vehicle_generics {save: true}` adds four generic,
illustrative vehicles to your library; `fleet_apply_vehicle {file, group, vehicle_id, daily_km?}` fills
a fleet group from a vehicle (battery, AC charge power, V2G discharge power, energy per trip).
`ev_vehicle_from_catalog {id, version?, save?}` turns a vehicle from the imported reference catalog
into an `ev_vehicle` record: charge power up to 22 kW counts as AC charging, a higher value as DC
fast charging with an assumed 11 kW AC charger (reported as a warning). The discharge power of a
vehicle that can discharge becomes its V2G power. `fleet_apply_vehicle` also takes `catalog_id`
instead of `vehicle_id`.
The fleet result reports `pv_kwh` and `pv_share_pct`: the charging covered by PV that the ledger
delivers straight to the loads after the other loads of the hour (PV first serves the base load).
`catalog_compare {family, ids, source?}` compares 2 to 6 records side by side with derived values.

## Help and updates (CAT-012)

The user documentation is part of the application: `help_topics`, `help_search {query}` and
`help_topic {id, section?}` work offline. The update check is off. It has no address until you set
`update_manifest_url` (an `https://`, `http://` or `file://` address of a small JSON file such as
`{"latest": "1.2.0", "notes": "..."}`) and it only runs when you call `update_check` with
`confirm_network: true` (a `file://` manifest needs no network). It compares versions and reports;
it never downloads or installs anything and sends no project data.

## Diagnostics and app data (CAT-012)

`diagnostics {output: "x.zip", file?}` writes a support bundle: versions, platform, your options
without secrets (home folder shown as `~`), an integrity check of one project, library and catalog
statistics, the app-data listing (names and sizes) and the last logged errors. By default it contains
no project names, paths, file contents or error messages; `include_customer_data: true` adds the
project name and path and the full messages. The error log (`logs/errors.log`, rotated at 256 KiB) is
written according to `diagnostics_level`.

The configuration folder has a layout version (`layout.json`). `app_data_status` reports it and
`app_data_migrate` brings an older folder up to date after backing up its files under `migrations/`;
a folder written by a newer SolarCraft is refused untouched.

## Consumption profiles (STO-015)

`consumption_list` shows the built-in synthetic shapes (`builtin:residential`, `office`, `retail`,
`flat`) and the profiles in `consumption.sqlite` next to your library. `consumption_import` reads a
CSV (a full year, kWh or kW) with name, description, category, country and tags (or `# key: value`
header lines), `consumption_export` writes it back with the same header so a profile round-trips
with identical values, and `consumption_apply` puts one into a project as its base, island or
consumer load.

## Inverter temperature derating (SIM-008)

An inverter in the library can carry `temperature_derating`: points of ambient temperature (°C)
and the AC power the inverter can deliver there (W), in ascending temperature. The simulation
limits each hour's AC output to the value at that hour's air temperature, linear between the
points; below the first point the first power applies, above the last point the inverter does
not operate. A point above `pac_max_w` lets the inverter deliver more than its rating when cold.
Energy above the limit is booked as clipping.

Importing a PVsyst `.OND` file fills the curve from `TPMax`/`PMaxOUT`, `TPNom`/`PNomConv`,
`TPLim1`/`PLim1` and `TPLimAbs`/`PLimAbs` when at least two of these temperatures are present.

```json
"temperature_derating": [[25, 5500], [40, 5000], [50, 4000], [60, 2000]]
```

## Thermal store and battery priority (STO-011)

With a heat pump, a heat store and an electrical battery in the same grid-connected plant, `heat_store.battery_first`
chooses who gets the PV surplus first.

- `false` (default): the heat store takes surplus after the base load, before the battery.
- `true`: the hourly ledger first runs without the heat store to find the battery's PV charge in each hour. The heat
  store then sees only the surplus left after the base load and that charge, and the final ledger runs with the
  resulting heat pump load. Because the battery's state of charge in the final run can differ slightly from the
  first pass, a few hours can still have both charging at once.

Islanded systems and plants without a battery ignore the setting.

## Charge controllers on battery groups (STO-001)

A charge controller (`strategy.charge_controller`: inverter unit, efficiency, maximum charge current and optional
battery voltage) feeds a battery straight from that unit's PV input; the unit then delivers no AC. With one
battery group the group can also have further controllers (`extra_charge_controllers`) behind an optional shared
DC bus converter (`dc_bus`). With several groups (`additional_storage`), each AC-coupled or integrated group can
have one controller of its own. Every controller needs its own inverter unit: two controllers, or a controller and
a DC-coupled hybrid battery, cannot share one (validation code `CHARGE_CONTROLLER`). The controller charge happens
before the AC bus is balanced, so the group's AC converter can still take a share of the AC surplus in the same
hour, up to the battery's charge limits.
