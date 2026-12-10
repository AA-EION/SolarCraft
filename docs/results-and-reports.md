# Results export, environmental outputs, curves, carpet plots and report pictures

## Results export (`export_results`, CLI `export-results`, MCP `export_results`)
Writes CSV or JSON at `hourly`, `daily`, `monthly` or `annual` resolution. `channels` selects data points
(`results_channels` / `solarcraft export-results --list` lists them with unit and aggregation; `"all"` takes every one).
Energy channels are summed (kWh by default, `energy_unit: "wh"`), irradiance, temperature and state of charge are averaged.
Timestamps are local standard time of the site (no daylight saving) in a 365-day reference year labelled 2025 and mark the
start of the interval. CSV numbers never depend on a locale: `.` decimal by default, `decimal: ","` switches to a decimal comma
(separator then defaults to `;`). Header cells read `pv_ac [kWh]` (`header: "names"|"none"` changes that).
Example: `{"file":"p.solarcraft","output":"m.csv","aggregation":"monthly","channels":["pv_ac","import"],"decimal":","}`.

## Environmental outputs (`results_environment`, also in `simulate`/`results_summary`/`explain` as `environment`)
Counted energy = PV generation reaching the site (AC energy to the bus plus PV charged into a DC-coupled battery) less
curtailment, i.e. PV used on site plus PV exported. CO2 avoided = counted energy x `/report/grid_co2_g_per_kwh`
(default 480 g/kWh, about the global average carbon intensity of electricity; set the local grid value). Lifetime repeats the
simulated year over `/economics/horizon_years` with `/economics/degradation_pct_per_year`. Manufacturing emissions are not deducted.
Equivalents (`/report/show_co2_equivalents`): car km at `/report/car_g_co2_per_km` (default 120) and trees at
`/report/tree_kg_co2_per_year` (default 21): rule-of-thumb values, editable. Printed in all three report profiles.

## I-V / P-V curves (`iv_curves`)
Module, array strings and every inverter MPPT input, with the project's PV model, at STC, given `g_w_m2`/`t_cell_c`, or an hour
of the run (`hour`, or `day_of_year` + `hour_of_day`). The run stores plane irradiance averaged over arrays, so an array's effective
irradiance is that hourly value scaled by the array's monthly effective/plane ratio (exact for one array, approximate for several).
Curves are unshaded and uniform.

## Carpet plots (`results_heatmap`)
`grid[day][hour]` (365 x 24) of one channel. Extended and planner reports draw the channels listed in `/report/heatmap_channels`
(default `["pv_ac"]`, `[]` disables) plus a daily energy balance chart.

## Report pictures (`report_picture_add|update|remove|list`)
PNG/JPEG (EXIF orientation applied, longest side 2400 px) stored in the project file with a caption, up to 24; printed in the
"Pictures" section of the extended and planner reports.
