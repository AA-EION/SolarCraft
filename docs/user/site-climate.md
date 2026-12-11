# Weather files, horizon, albedo, multi-year yield and P50/P90

All methods below are JSON API methods (`app::api::dispatch`, also the C ABI). `import_weather` is also
used unchanged by the CLI (`weather import`) and the MCP tool, which auto-detect the format.

## Weather import (`import_weather`)

`{file, source, format?, utc_offset_h?, timestamp?, year?}`. `format` is `auto` (default, from content),
`epw`, `pvgis`, `tmy3`, `csv` or `wbv`. Every import runs the quality checks (`qc` in the result).

* **TMY3**: classic NREL layout (one values line, then column names; hour-ending, local standard time) and
  NSRDB CSV (two header lines: names, values; then columns). NSRDB rows stamped `:30` are interval midpoints, `:00` interval starts.
* **Generic hourly CSV**: header-mapped, case-insensitive columns: `timestamp`/`time`/`datetime` or `month`+`day`+`hour`
  (optional `year`, `minute`); `ghi`; optional `dhi`, `dni` (missing components are derived from GHI with Erbs and noted);
  `temperature`/`temp_air`/`tamb`; `wind_speed`/`ws` (if absent 1 m/s is assumed and noted). Units: W/m², °C, m/s.
  Timestamps are local standard time at `utc_offset_h` (default: the site offset) and mean the start of the hour
  unless `timestamp` is `mid` or `end` (hour 1–24). Exactly 8760 rows per year; a 29 February is dropped with a warning
  in `notes`. Delimiter: comma, semicolon or tab.
* **PV*SOL `.wbv`**: read with the same reader as the PV*SOL project importer (GHI, temperature, wind; DHI/DNI by Erbs).

## Monthly albedo

`set_albedo_monthly {file, values: [12 numbers 0–1, January first] | null}` (or `/site/albedo_monthly`). The fixed
`/site/albedo` stays the default and is used when no monthly values are set. The engine uses the month's value hour by hour
for ground-reflected and bifacial rear irradiance. Saved PV*SOL rear-irradiance series do not apply when monthly values are set.
The PDF/DOCX report still prints the fixed value.

## Horizon

* `import_horizon {file, source, format?: auto|csv|pvsyst_hor|two_column, azimuth_convention?: auto|north|south, label?}`
* `set_horizon {file, points: [[azimuth_deg, elevation_deg], ...] | null, source?}` (null clears it)
* `horizon_from_photo {file, trace: [[x_px, y_px], ...], calibration: {x: [[x_px, azimuth], [x_px, azimuth]], y: [[y_px, elevation], [y_px, elevation]]}, label?}`:
  a line traced along the skyline of a panorama photo (cylindrical projection). Two reference columns
  with known compass azimuths and two reference rows with known elevations (for example the
  horizontal line at 0° and a mark at a known angle) calibrate the photo; azimuths may run past
  360° when the panorama crosses north. Points below the horizontal become 0°.

Stored as `/site/horizon` `{source, points}` (compass azimuth, 0° = north, clockwise; strictly increasing; elevation 0–90°).
The engine interpolates linearly, wrapping through north, and applies it to every array without its own horizon.
Formats: CSV `azimuth,elevation` (one header line allowed); PVsyst `.hor` text (header text then azimuth/height pairs,
0° = south, east negative); Meteonorm/Horicatcher-style two-column text (non-numeric lines ignored).
`auto` reads negative azimuths as 0° = south. If the weather file already includes horizon shading, no extra horizon is applied (warning).

## Row-to-row shading (`/arrays/N/row_shading`)

Fixed racks that stand in parallel rows shade each other at low sun. Set `{slant_width_m, row_pitch_m, electrical?}` on an array
(for example with `set_fields` on `/arrays/0/row_shading`; `null` clears it). The pitch is the distance between corresponding edges of
neighbouring rows and must cover the projected row width `slant_width_m * cos(tilt)`. The model assumes infinite, identical rows on horizontal ground.
Each hour it computes the part of the slant in the shadow of the row in front (profile-angle geometry) and removes that share of the beam.
The isotropic sky-diffuse share is reduced by the view factor averaged over the slant; ground-reflected light is not reduced.
`electrical` is `"linear"` (default: loss proportional to the shaded share) or `{"substrings": {"rows_per_module": n}}`
for portrait modules with bypass diodes along the long side: the shadow removes the beam for every cell row it touches, so the loss rounds up to whole
multiples of `1/n` (booked in the "bypass" irradiance step; the geometric part is in "shading"). Rows are ignored, with a `ROW_SHADING` note, for tracked arrays
and arrays that already use roof/3D-scene shading or saved 3D shading. Projects without `row_shading` are unaffected.

## Multi-year weather

* `import_weather_years {file, sources: [paths], replace?, years?: [labels], + import_weather options}`: attaches each file
  (or each year of a multi-year CSV) as `/weather_years`. Years are labelled from the data; pass `years` when files share a year.
* `simulate_years {file, include_primary?}`: simulates every year with the current design and returns per-year annual energy,
  specific yield, GHI and POA plus mean, sample standard deviation, min and max. The default `simulate` is unchanged.

## P50 / P90 / P99 (`yield_uncertainty`)

`{file, exceedance_pct?: [50, 90, 99], basis?: auto|primary|multi_year, iav_sigma_pct?, years_averaged?, weather_data_pct?,
transposition_pct?, pv_model_pct?, soiling_pct?, other_pct?}`. Defaults come from the project's `/uncertainty` section, then these values:
weather data 3.0 %, transposition 1.5 %, PV model 1.5 %, soiling 1.0 %, other 1.0 %, inter-annual σ 2.5 % (only when no multi-year data
and none entered), years averaged 1. These are generic planning values; replace them.

`σ_total = sqrt((σ_iav/√N)² + Σ components²)`, `Pxx = P50 · (1 − z · σ_total)` with z90 = 1.2816, z99 = 2.3263 (normal quantile, 4 decimals).
With two or more weather years, σ_iav is the measured sample deviation of the yearly energy and P50 is their mean; otherwise P50 is the primary run
(simulate first). Results are deterministic.

## Daylight saving

The simulation runs in standard time. Set `/site/dst` to `eu` or `us` when load profiles and time-of-use tariff hours are written in civil (wall-clock)
time: during the DST period they are read one hour later (EU: last Sunday of March to last Sunday of October; US: second Sunday of March
to first Sunday of November). Default `none`. Applies to base and consumer load profiles and tariff pricing; EV, heating and battery-window schedules stay in standard time.

Imported load files with timestamps but no time zone are checked for a daylight-saving year: one hour
skipped in spring and one hour repeated in autumn (either order, so southern-hemisphere files work too).
Such files are moved to standard time on import (one hour back in the daylight period; an hour that
falls before 1 January wraps to the end of the year), and the import result reports it under
`daylight_saving`. Keep `/site/dst` at `none` for these files, or the shift is applied twice.

## Soiling from rainfall (`/simulation/soiling_rain`)

Weather files carry no rainfall, so the model takes an hourly series of 8760 values in mm, in
weather-row order. When this section is set, it replaces `/losses/soiling_pct` and
`/losses/soiling_monthly_pct`. If the series length does not match the weather, the run uses the
percentages and warns `SOILING_RAIN_LENGTH`.

- `{"type": "kimber", "rainfall_mm": [...]}`: Kimber et al. (2006). Soiling builds up by
  `loss_rate_pct_per_day` (default 0.15), up to `max_loss_pct` (30), from `initial_loss_pct` (0).
  Rain of more than `cleaning_threshold_mm` (6) within `rain_accum_hours` (24) cleans the modules.
  Soiling then stays at zero for `grace_days` (14). `manual_wash_days` lists cleanings by day of
  year (1 = 1 January); each one applies at the first hour of that day.
- `{"type": "hsu", "rainfall_mm": [...], "pm2_5_ug_m3": 20, "pm10_ug_m3": 45}`: Hsu dust deposition
  (Coello & Boyle 2019). Dust deposits from PM2.5 and coarse PM10 at `velocity_2_5_m_s` (0.0009)
  and `velocity_10_m_s` (0.004), scaled by the cosine of the module tilt; trackers use the hourly
  tilt. Rain of at least `cleaning_threshold_mm` (1) within `rain_accum_hours` (1) cleans the
  modules.

Both models reproduce pvlib-python's `soiling.kimber` and `soiling.hsu` on hourly data. The soiling
step in the irradiance loss diagram shows the result.

## Snow (`/simulation/snow`)

Weather files carry no snow, so snowfall is an input: an hourly series `snowfall_cm` (8760
values) or monthly totals `monthly_snowfall_cm`, which are placed on cold, overcast hours.

- **Hourly coverage model** (default). An hour with at least `threshold_cm_per_h` of snowfall
  covers the plane; the snow slides off once the air is warm enough for the irradiance, faster
  on steeper planes (Marion et al. 2013, hourly form of Ryberg and Freeman 2017). Covered cell
  strings stop producing from the lower edge up (`strings_per_module`).
- **Ground snow depth** (`snow_depth_cm`, 8760 values, cm at the start of each hour). Below
  `threshold_depth_cm` (default 1 cm) the plane is clear and snowfall does not cover it. This is
  the low-tilt correction of Ryberg and Freeman (2017) and matches pvlib-python's `coverage_nrel`.
- **Townsend monthly model** (`townsend`). Monthly loss from the month's and the previous month's
  snowfall, the number of snowfall days (`events`, more than 2.54 cm), monthly relative humidity
  (`relative_humidity_pct`), the row length along the slope (`slant_height_m`) and the height of
  the lower edge (`lower_edge_height_m`), with `string_factor` (1.0 with one string along the
  slope, 0.75 with more) and `angle_of_repose_deg` (40°). Temperature and plane-of-array insolation
  come from the run. It replaces the hourly model; the result reports `source: townsend_monthly`.

```json
{"monthly_snowfall_cm": [40, 30, 10, 0, 0, 0, 0, 0, 0, 0, 15, 35],
 "townsend": {"events": [5, 4, 2, 0, 0, 0, 0, 0, 0, 0, 2, 4],
              "relative_humidity_pct": [82, 80, 76, 72, 70, 70, 70, 72, 76, 80, 82, 84],
              "slant_height_m": 2.0, "lower_edge_height_m": 0.5}}
```

## Bifacial rows on single-axis trackers (SIM-009)

`bifacial_rows` now also applies to arrays on a single-axis tracker. The rows turn about an axis at a fixed
height: half the slant width above `lower_edge_m` at the array's nominal tilt (for the usual nominal tilt of 0°,
`lower_edge_m` is the axis height). Each hour uses the periodic-row model at that hour's rotation, so the lower
edge moves up and down with it. The pitch must hold the full slant width, because the rows lie flat at noon.
Dual-axis trackers still get no modelled rear irradiance (warning `BIFACIAL_ROWS_TRACKING`).
