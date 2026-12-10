# Options, autosave, shared libraries and diagnostics

## Options (PRJ-018)

One per-user document, `ui_settings.json` in the configuration folder, read with `ui_settings` and
changed with `set_ui_settings` (every key optional, `null` clears it; unknown keys and invalid values
are refused). Both desktop shells show it as the Options page or dialog.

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

## Catalog categories (CAT-013)

Trackers, mounting systems, fuses, circuit breakers, SPDs, cables, heat pumps, boilers and hot water
tanks are library kinds with schemas (`category_schemas`), validation on save, filtered search
(`category_search`) and the normal JSON/CSV library exchange. They are reference data for now: the
project model has no slot for them, so they cannot be pinned (`NOT_PINNABLE`).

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
