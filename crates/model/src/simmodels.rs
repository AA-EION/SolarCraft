// SPDX-License-Identifier: GPL-3.0-or-later
//! User-selectable simulation models (feature-parity SIM-002, SIM-005, SIM-006).
//! Every default reproduces the behaviour from before the choice existed.
//! Publications are cited on the implementing functions in `solarcraft_pv`
//! (`decomposition`, `iam`, `temperature`).
use serde::{Deserialize, Serialize};
use solarcraft_pv::{decomposition::Method, iam};

/// GHI → DNI/DHI decomposition for weather that carries only global irradiance.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffuseModel {
    /// Use the weather file's components (importers derive missing ones with Erbs).
    #[default]
    Weather,
    /// Erbs et al. (1982).
    Erbs,
    /// Orgill & Hollands (1977).
    OrgillHollands,
    /// Reindl et al. (1990), clearness index and solar elevation only.
    Reindl,
    /// Reindl et al. (1990) with ambient temperature (relative humidity assumed 60 %).
    ReindlFull,
    /// Boland et al. logistic model (pvlib coefficients).
    Boland,
    /// Ridley, Boland & Lauret (2010) multi-predictor logistic model.
    Brl,
    /// Maxwell (1987) DISC.
    Disc,
    /// Perez et al. (1992) DIRINT: DISC with the neighbour-variability correction table.
    Dirint,
    /// Louche et al. (1991) beam transmittance polynomial.
    Louche,
    /// Driesse, Jensen & Perez (2024) continuous Erbs.
    ErbsDriesse,
}

impl DiffuseModel {
    pub fn is_default(&self) -> bool { *self == Self::Weather }
    pub fn method(self) -> Option<Method> {
        Some(match self {
            Self::Weather => return None, Self::Erbs => Method::Erbs, Self::OrgillHollands => Method::OrgillHollands, Self::Reindl => Method::Reindl,
            Self::ReindlFull => Method::ReindlFull, Self::Boland => Method::Boland, Self::Brl => Method::Brl, Self::Disc => Method::Disc,
            Self::Dirint => Method::Dirint, Self::Louche => Method::Louche, Self::ErbsDriesse => Method::ErbsDriesse,
        })
    }
}

fn d_b0() -> f64 { 0.05 }
fn d_ar() -> f64 { 0.16 }

/// Incidence angle modifier model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IamModel {
    /// Fresnel/Snell with glass absorption (De Soto 2006), n = 1.526, K = 4 /m, L = 2 mm.
    #[default]
    Physical,
    /// ASHRAE: 1 − b0 (1/cos θ − 1).
    Ashrae { #[serde(default = "d_b0")] b0: f64 },
    /// Martin & Ruiz (2001).
    MartinRuiz { #[serde(default = "d_ar")] ar: f64 },
    /// Measured modifiers at ascending angles of incidence, linear interpolation.
    Table { angles: Vec<f64>, values: Vec<f64> },
}

impl IamModel {
    pub fn is_default(&self) -> bool { *self == Self::Physical }
    /// ASHRAE model through a datasheet modifier at 50° incidence, the single value
    /// PV*SOL stores per module. `None` outside 0.73..=1, where b0 would exceed 0.5.
    pub fn ashrae_from_iam_at_50(at_50: f64) -> Option<Self> {
        (0.73..=1.0).contains(&at_50).then(|| Self::Ashrae { b0: (1.0 - at_50) / (50.0_f64.to_radians().cos().recip() - 1.0) })
    }
    /// Beam IAM at the angle of incidence `aoi` (degrees).
    pub fn beam(&self, aoi: f64) -> f64 {
        match self {
            Self::Physical => iam::physical(aoi, 1.526, 4.0, 0.002),
            Self::Ashrae { b0 } => iam::ashrae(aoi, *b0),
            Self::MartinRuiz { ar } => iam::martin_ruiz(aoi, *ar),
            Self::Table { angles, values } => iam::table(aoi, angles, values),
        }
    }
    /// Isotropic (sky, ground) diffuse IAM of a plane tilted `tilt` degrees.
    pub fn diffuse(&self, tilt: f64) -> (f64, f64) {
        if let Self::MartinRuiz { ar } = self {
            let (sky, ground) = iam::martin_ruiz_diffuse(tilt, *ar);
            return (sky, if tilt > 0.0 { ground } else { 0.0 });
        }
        (iam::diffuse_average(|a| self.beam(a), tilt, true), if tilt > 0.0 { iam::diffuse_average(|a| self.beam(a), tilt, false) } else { 0.0 })
    }
    /// `Err(message)` when the parameters are unusable.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Physical => Ok(()),
            Self::Ashrae { b0 } if b0.is_finite() && (0.0..=0.5).contains(b0) => Ok(()),
            Self::Ashrae { .. } => Err("The ASHRAE b0 must be between 0 and 0.5.".into()),
            Self::MartinRuiz { ar } if ar.is_finite() && *ar > 0.0 && *ar <= 1.0 => Ok(()),
            Self::MartinRuiz { .. } => Err("The Martin–Ruiz ar must be above 0 and at most 1.".into()),
            Self::Table { angles, values } => {
                if angles.len() != values.len() || angles.len() < 2 { return Err("The IAM table needs at least two angle/value pairs of equal count.".into()); }
                if angles[0] != 0.0 || angles.windows(2).any(|w| w[1] <= w[0]) || angles.iter().any(|a| !a.is_finite() || !(0.0..90.0).contains(a)) {
                    return Err("IAM table angles must start at 0° and increase strictly below 90°.".into());
                }
                if values.iter().any(|v| !v.is_finite() || !(0.0..=1.2).contains(v)) { return Err("IAM table values must be between 0 and 1.2.".into()); }
                if values.windows(2).any(|w| w[1] > w[0] + 1e-12) { return Err("IAM table values must not increase with the angle of incidence.".into()); }
                Ok(())
            }
        }
    }
}

fn d_noct() -> f64 { 45.0 }
fn d_tau_alpha() -> f64 { 0.9 }
fn d_uc() -> f64 { 29.0 }
fn d_sa() -> f64 { -3.47 }
fn d_sb() -> f64 { -0.0594 }
fn d_sdt() -> f64 { 3.0 }

/// Steady-state cell temperature model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CellTemperatureModel {
    /// Faiman (2008) with `faiman_u0`/`faiman_u1` from the mounting preset or user values.
    #[default]
    Faiman,
    /// Linear NOCT model, optional wind correction.
    Noct { #[serde(default = "d_noct")] noct_c: f64, #[serde(default = "d_tau_alpha")] tau_alpha: f64, #[serde(default)] wind_correction: bool },
    /// PVsyst-style thermal balance, Uc (W/m²K) and Uv (W·s/m³K).
    Pvsyst { #[serde(default = "d_uc")] uc: f64, #[serde(default)] uv: f64, #[serde(default = "d_tau_alpha")] absorptance: f64 },
    /// Sandia/King: Tm = G·exp(a + b·v) + Ta, Tc = Tm + G/1000·ΔT.
    Sandia { #[serde(default = "d_sa")] a: f64, #[serde(default = "d_sb")] b: f64, #[serde(default = "d_sdt")] delta_t: f64 },
}

impl CellTemperatureModel {
    pub fn is_default(&self) -> bool { *self == Self::Faiman }
    pub fn validate(&self) -> Result<(), String> {
        let ok = match self {
            Self::Faiman => true,
            Self::Noct { noct_c, tau_alpha, .. } => noct_c.is_finite() && (21.0..=80.0).contains(noct_c) && *tau_alpha > 0.0 && *tau_alpha <= 1.0,
            Self::Pvsyst { uc, uv, absorptance } => uc.is_finite() && *uc > 0.0 && uv.is_finite() && *uv >= 0.0 && *absorptance > 0.0 && *absorptance <= 1.0,
            Self::Sandia { a, b, delta_t } => [a, b, delta_t].iter().all(|v| v.is_finite()) && *a < 0.0 && *b <= 0.0 && (0.0..=10.0).contains(delta_t),
        };
        if ok { Ok(()) } else { Err(match self {
            Self::Noct { .. } => "NOCT must be between 21 and 80 °C and the transmittance-absorptance product above 0 and at most 1.",
            Self::Pvsyst { .. } => "PVsyst thermal model needs Uc above 0, Uv at least 0 and an absorptance above 0 and at most 1.",
            _ => "Sandia thermal model needs a below 0, b at most 0 and ΔT between 0 and 10 K.",
        }.into()) }
    }
}


fn d_step() -> u32 { 1 }
fn d_seed() -> u64 { 1 }
fn d_dwell() -> f64 { 6.0 }

/// Optional sub-hourly storage and self-consumption check (SIM-011, SITE-009).
/// The hourly simulation is unchanged; with this set, the PV output and the loads of
/// every hour are also run through a simplified self-consumption balance at `step_min`
/// minutes, using irradiance synthesised from the hourly values (`solarcraft_pv::minute`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubHourly {
    /// Step in minutes: a divisor of 60 from 1 to 30.
    #[serde(default = "d_step")]
    pub step_min: u32,
    /// Seed of the irradiance synthesis; the same seed gives the same minutes.
    #[serde(default = "d_seed")]
    pub seed: u64,
    /// Mean dwell time of a cloud or sun state in minutes.
    #[serde(default = "d_dwell")]
    pub dwell_min: f64,
    /// Interpolate the load linearly between hours (hourly energy preserved) instead of repeating it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interpolate_load: bool,
    /// Run the complete grid-connected energy ledger (storage strategies, DC-coupled stages,
    /// backup reserve, peak shaving, transformer and inverter models) at the sub-hourly step and
    /// compare it with the hourly run (SIM-011). Not available with optimised (price-driven) dispatch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_ledger: bool,
    /// Adaptive step for the full ledger: only hours whose irradiance or load varies within the
    /// hour by more than `adaptive_tolerance_pct` run at `step_min`; the others keep the hourly
    /// result. Plants without batteries or vehicles only (they carry no state between steps).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adaptive: bool,
    #[serde(default = "d_adaptive_tolerance")]
    pub adaptive_tolerance_pct: f64,
}

fn d_adaptive_tolerance() -> f64 { 2.0 }

impl Default for SubHourly { fn default() -> Self { Self { step_min: 1, seed: 1, dwell_min: 6.0, interpolate_load: false, full_ledger: false, adaptive: false, adaptive_tolerance_pct: 2.0 } } }

impl SubHourly {
    pub fn validate(&self) -> Result<(), String> {
        if self.step_min == 0 || self.step_min > 30 || 60 % self.step_min != 0 { return Err("The sub-hourly step must divide 60 minutes and be at most 30 minutes (1, 2, 3, 5, 6, 10, 12, 15, 20 or 30).".into()); }
        if !self.dwell_min.is_finite() || !(1.0..=60.0).contains(&self.dwell_min) { return Err("The cloud dwell time must be between 1 and 60 minutes.".into()); }
        if !self.adaptive_tolerance_pct.is_finite() || !(0.0..=100.0).contains(&self.adaptive_tolerance_pct) { return Err("The adaptive step tolerance must be between 0 and 100 %.".into()); }
        Ok(())
    }
}

fn d_calendar_fade() -> f64 { 1.0 }
fn d_eol() -> f64 { 60.0 }

/// Lifetime yield table (SIM-013): per-year degradation of the PV output and battery capacity fade.
/// With this set, the grid-connected energy balance is repeated for every year of the economic
/// horizon and the cash flow uses the resulting per-year savings and feed-in instead of the
/// single degradation factor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lifetime {
    /// Yearly PV degradation, %; `None` takes `economics.degradation_pct_per_year`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degradation_pct_per_year: Option<f64>,
    /// First-year loss (light-induced degradation beyond the `losses.lid_pct` already in the
    /// simulated year), %. Applies from year 1.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first_year_loss_pct: f64,
    /// Linear (`1 - d (y - 1)`) instead of compound (`(1 - d)^(y - 1)`) degradation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linear: bool,
    /// Battery calendar fade, % of nominal capacity per year, on top of the cycle fade
    /// (20 % over `cycle_life` equivalent full cycles).
    #[serde(default = "d_calendar_fade")]
    pub battery_calendar_fade_pct_per_year: f64,
    /// The remaining capacity never falls below this share of nominal, %.
    #[serde(default = "d_eol")]
    pub battery_floor_pct: f64,
    /// Yearly degradation per array, % (array id to rate). Arrays not listed use `degradation_pct_per_year`
    /// (or the economics value). The DC power of every MPP tracker is scaled by the power-weighted mean of
    /// its arrays' factors, so arrays that age differently feed the same inverter correctly.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub array_degradation_pct_per_year: std::collections::BTreeMap<String, f64>,
}

fn is_zero(v: &f64) -> bool { *v == 0.0 }

impl Default for Lifetime {
    fn default() -> Self { Self { degradation_pct_per_year: None, first_year_loss_pct: 0.0, linear: false, battery_calendar_fade_pct_per_year: 1.0, battery_floor_pct: 60.0, array_degradation_pct_per_year: Default::default() } }
}

impl Lifetime {
    /// Fraction of the first year's PV output remaining in `year` (1-based).
    pub fn pv_factor(&self, year: u32, economics_degradation_pct: f64) -> f64 {
        self.factor_at(self.degradation_pct_per_year.unwrap_or(economics_degradation_pct), year)
    }

    /// Factor of an array: its own rate when listed, else the project rate.
    pub fn array_factor(&self, array_id: &str, year: u32, economics_degradation_pct: f64) -> f64 {
        self.factor_at(self.array_degradation_pct_per_year.get(array_id).copied()
            .unwrap_or_else(|| self.degradation_pct_per_year.unwrap_or(economics_degradation_pct)), year)
    }

    fn factor_at(&self, rate_pct: f64, year: u32) -> f64 {
        let d = rate_pct / 100.0;
        let age = f64::from(year.saturating_sub(1));
        let aging = if self.linear { (1.0 - d * age).max(0.0) } else { (1.0 - d).powf(age) };
        (1.0 - self.first_year_loss_pct / 100.0) * aging
    }
    pub fn validate(&self) -> Result<(), String> {
        let d = self.degradation_pct_per_year.unwrap_or(0.0);
        if !d.is_finite() || !(0.0..=5.0).contains(&d) { return Err("Yearly degradation must be between 0 and 5 %.".into()); }
        if !self.first_year_loss_pct.is_finite() || !(0.0..=10.0).contains(&self.first_year_loss_pct) { return Err("The first-year loss must be between 0 and 10 %.".into()); }
        if !self.battery_calendar_fade_pct_per_year.is_finite() || !(0.0..=10.0).contains(&self.battery_calendar_fade_pct_per_year) { return Err("Battery calendar fade must be between 0 and 10 % per year.".into()); }
        if !self.battery_floor_pct.is_finite() || !(0.0..=100.0).contains(&self.battery_floor_pct) { return Err("The battery capacity floor must be between 0 and 100 %.".into()); }
        if self.array_degradation_pct_per_year.values().any(|d| !d.is_finite() || !(0.0..=5.0).contains(d)) { return Err("Yearly degradation per array must be between 0 and 5 %.".into()); }
        Ok(())
    }
}

fn d_event_cm() -> f64 { 2.0 }
fn d_threshold() -> f64 { 1.0 }
fn d_slide_t() -> f64 { -80.0 }
fn d_slide_a() -> f64 { 0.197 }
fn d_strings() -> u32 { 3 }

/// Snow cover loss (SIM-014). An approximation: coverage builds when the hourly snowfall reaches the
/// threshold and slides off at a rate that grows with the tilt once the air temperature exceeds a
/// limit that falls with the plane-of-array irradiance (Marion et al. 2013; coefficients of the
/// hourly form of Ryberg and Freeman 2017). Weather files carry no snowfall, so it is an input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snow {
    /// Hourly snowfall in cm, in weather-row order (8760 values). Takes precedence over the monthly totals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snowfall_cm: Vec<f32>,
    /// Monthly snowfall totals in cm used when no hourly series is given; placed deterministically
    /// on cold, overcast hours in events of `event_cm`.
    #[serde(default)]
    pub monthly_snowfall_cm: [f64; 12],
    #[serde(default = "d_event_cm")]
    pub event_cm: f64,
    /// Hourly snowfall in cm that fully covers the modules.
    #[serde(default = "d_threshold")]
    pub threshold_cm_per_h: f64,
    #[serde(default = "d_slide_t")]
    pub can_slide_coefficient: f64,
    #[serde(default = "d_slide_a")]
    pub slide_amount_coefficient: f64,
    /// Cell strings (bypass substrings) per module that snow blocks one after the other from the lower edge.
    #[serde(default = "d_strings")]
    pub strings_per_module: u32,
    /// Hourly snow depth on the ground in cm at the start of each hour, in weather-row order (8760
    /// values). Below `threshold_depth_cm` the plane is clear and snowfall does not cover it
    /// (Ryberg and Freeman 2017, as in pvlib-python's `coverage_nrel`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snow_depth_cm: Vec<f32>,
    #[serde(default = "d_threshold")]
    pub threshold_depth_cm: f64,
    /// Use the monthly model of Townsend and Powers (2011) instead of the hourly coverage model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub townsend: Option<TownsendSnow>,
}

impl Default for Snow {
    fn default() -> Self {
        Self { snowfall_cm: vec![], monthly_snowfall_cm: [0.0; 12], event_cm: 2.0, threshold_cm_per_h: 1.0, can_slide_coefficient: -80.0, slide_amount_coefficient: 0.197, strings_per_module: 3,
            snow_depth_cm: vec![], threshold_depth_cm: 1.0, townsend: None }
    }
}

fn d_one() -> f64 { 1.0 }
fn d_repose() -> f64 { 40.0 }

/// Townsend monthly snow loss (SIM-014): monthly loss from the month's and the previous month's
/// snowfall, the number of snowfall events, humidity, temperature and insolation, with a ground
/// interference term for low lower edges. Snowfall totals come from the hourly series or the monthly
/// totals of [`Snow`]; air temperature and plane-of-array insolation come from the run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TownsendSnow {
    /// Days per month with more than 2.54 cm (1 inch) of snowfall.
    pub events: [f64; 12],
    /// Monthly mean relative humidity, %.
    pub relative_humidity_pct: [f64; 12],
    /// Row length along the slope, m (for trackers, half the table width).
    pub slant_height_m: f64,
    /// Height of the lower edge above ground, m.
    pub lower_edge_height_m: f64,
    /// 1.0 with one string along the slope, 0.75 with more.
    #[serde(default = "d_one")]
    pub string_factor: f64,
    #[serde(default = "d_repose")]
    pub angle_of_repose_deg: f64,
}

impl TownsendSnow {
    pub fn validate(&self) -> Result<(), String> {
        if self.events.iter().any(|v| !v.is_finite() || !(0.0..=31.0).contains(v)) { return Err("Snowfall events must be between 0 and 31 per month.".into()); }
        if self.relative_humidity_pct.iter().any(|v| !v.is_finite() || !(0.0..=100.0).contains(v)) { return Err("Relative humidity must be between 0 and 100 %.".into()); }
        if !self.slant_height_m.is_finite() || !(0.1..=50.0).contains(&self.slant_height_m) { return Err("The slant height must be between 0.1 and 50 m.".into()); }
        if !self.lower_edge_height_m.is_finite() || !(0.0..=20.0).contains(&self.lower_edge_height_m) { return Err("The lower edge height must be between 0 and 20 m.".into()); }
        if !self.string_factor.is_finite() || !(0.0..=1.0).contains(&self.string_factor) { return Err("The string factor must be between 0 and 1.".into()); }
        if !self.angle_of_repose_deg.is_finite() || !(1.0..=89.0).contains(&self.angle_of_repose_deg) { return Err("The angle of repose must be between 1 and 89 degrees.".into()); }
        Ok(())
    }
}

impl Snow {
    pub fn has_snowfall(&self) -> bool { self.snowfall_cm.iter().any(|v| *v > 0.0) || self.monthly_snowfall_cm.iter().any(|v| *v > 0.0) }
    pub fn validate(&self) -> Result<(), String> {
        if !self.snowfall_cm.is_empty() && self.snowfall_cm.len() != 8760 { return Err("The hourly snowfall series needs 8760 values.".into()); }
        if self.snowfall_cm.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 100.0) { return Err("Hourly snowfall values must be between 0 and 100 cm.".into()); }
        if self.monthly_snowfall_cm.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 3000.0) { return Err("Monthly snowfall must be between 0 and 3000 cm.".into()); }
        if !self.event_cm.is_finite() || !(0.1..=50.0).contains(&self.event_cm) { return Err("The snowfall event size must be between 0.1 and 50 cm.".into()); }
        if !self.threshold_cm_per_h.is_finite() || !(0.05..=50.0).contains(&self.threshold_cm_per_h) { return Err("The snow coverage threshold must be between 0.05 and 50 cm per hour.".into()); }
        if !self.can_slide_coefficient.is_finite() || self.can_slide_coefficient >= 0.0 { return Err("The sliding coefficient must be negative.".into()); }
        if !self.slide_amount_coefficient.is_finite() || !(0.0..=2.0).contains(&self.slide_amount_coefficient) { return Err("The slide amount coefficient must be between 0 and 2 per hour.".into()); }
        if self.strings_per_module == 0 || self.strings_per_module > 20 { return Err("Strings per module must be between 1 and 20.".into()); }
        if !self.snow_depth_cm.is_empty() && self.snow_depth_cm.len() != 8760 { return Err("The hourly snow depth series needs 8760 values.".into()); }
        if self.snow_depth_cm.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 2000.0) { return Err("Snow depth values must be between 0 and 2000 cm.".into()); }
        if !self.threshold_depth_cm.is_finite() || !(0.0..=100.0).contains(&self.threshold_depth_cm) { return Err("The snow depth threshold must be between 0 and 100 cm.".into()); }
        if let Some(t) = &self.townsend { t.validate()?; }
        Ok(())
    }
}

/// Rainfall-driven soiling on an hourly rain series in weather-row order (8760 values, mm per hour).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RainSoiling {
    /// Kimber et al. (2006): linear build-up, cleaned by rain above a threshold with a damp grace period.
    Kimber {
        rainfall_mm: Vec<f32>,
        #[serde(default = "d_kimber_threshold")]
        cleaning_threshold_mm: f64,
        #[serde(default = "d_kimber_rate")]
        loss_rate_pct_per_day: f64,
        #[serde(default = "d_grace")]
        grace_days: f64,
        #[serde(default = "d_max_loss")]
        max_loss_pct: f64,
        #[serde(default)]
        initial_loss_pct: f64,
        #[serde(default = "d_day")]
        rain_accum_hours: f64,
        /// Manual cleanings, day of year (1 = 1 January), applied at the first hour of the day.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        manual_wash_days: Vec<u32>,
    },
    /// Hsu dust deposition from particulate concentrations (Coello & Boyle 2019), tilt-dependent.
    Hsu {
        rainfall_mm: Vec<f32>,
        #[serde(default = "d_hsu_threshold")]
        cleaning_threshold_mm: f64,
        pm2_5_ug_m3: f64,
        pm10_ug_m3: f64,
        #[serde(default = "d_v25")]
        velocity_2_5_m_s: f64,
        #[serde(default = "d_v10")]
        velocity_10_m_s: f64,
        #[serde(default = "d_hour")]
        rain_accum_hours: f64,
    },
}

fn d_kimber_threshold() -> f64 { 6.0 }
fn d_kimber_rate() -> f64 { 0.15 }
fn d_grace() -> f64 { 14.0 }
fn d_max_loss() -> f64 { 30.0 }
fn d_day() -> f64 { 24.0 }
fn d_hsu_threshold() -> f64 { 1.0 }
fn d_v25() -> f64 { 0.0009 }
fn d_v10() -> f64 { 0.004 }
fn d_hour() -> f64 { 1.0 }

impl RainSoiling {
    pub fn rainfall_mm(&self) -> &[f32] {
        match self { Self::Kimber { rainfall_mm, .. } | Self::Hsu { rainfall_mm, .. } => rainfall_mm }
    }
    pub fn validate(&self) -> Result<(), String> {
        let rain = self.rainfall_mm();
        if rain.len() != 8760 { return Err("The hourly rainfall series needs 8760 values.".into()); }
        if rain.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > 500.0) { return Err("Hourly rainfall values must be between 0 and 500 mm.".into()); }
        let ok = |v: f64, lo: f64, hi: f64| v.is_finite() && (lo..=hi).contains(&v);
        match self {
            Self::Kimber { cleaning_threshold_mm, loss_rate_pct_per_day, grace_days, max_loss_pct, initial_loss_pct, rain_accum_hours, manual_wash_days, .. } => {
                if !ok(*cleaning_threshold_mm, 0.0, 500.0) { return Err("The cleaning threshold must be between 0 and 500 mm.".into()); }
                if !ok(*loss_rate_pct_per_day, 0.0, 5.0) { return Err("The soiling rate must be between 0 and 5 % per day.".into()); }
                if !ok(*grace_days, 0.0, 60.0) { return Err("The grace period must be between 0 and 60 days.".into()); }
                if !ok(*max_loss_pct, 0.0, 99.0) || !ok(*initial_loss_pct, 0.0, 99.0) { return Err("Soiling losses must be between 0 and 99 %.".into()); }
                if !ok(*rain_accum_hours, 1.0, 720.0) { return Err("The rain accumulation window must be between 1 and 720 hours.".into()); }
                if manual_wash_days.iter().any(|d| !(1..=365).contains(d)) { return Err("Manual cleaning days must be between 1 and 365.".into()); }
            }
            Self::Hsu { cleaning_threshold_mm, pm2_5_ug_m3, pm10_ug_m3, velocity_2_5_m_s, velocity_10_m_s, rain_accum_hours, .. } => {
                if !ok(*cleaning_threshold_mm, 0.0, 500.0) { return Err("The cleaning threshold must be between 0 and 500 mm.".into()); }
                if !ok(*pm2_5_ug_m3, 0.0, 5000.0) || !ok(*pm10_ug_m3, 0.0, 5000.0) { return Err("Particulate concentrations must be between 0 and 5000 µg/m³.".into()); }
                if !ok(*velocity_2_5_m_s, 0.0, 1.0) || !ok(*velocity_10_m_s, 0.0, 1.0) { return Err("Deposition velocities must be between 0 and 1 m/s.".into()); }
                if !ok(*rain_accum_hours, 1.0, 720.0) { return Err("The rain accumulation window must be between 1 and 720 hours.".into()); }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ashrae_from_iam_at_50_reproduces_the_saved_modifier() {
        let model = IamModel::ashrae_from_iam_at_50(0.972).unwrap();
        assert!((model.beam(50.0) - 0.972).abs() < 1e-12 && (model.beam(0.0) - 1.0).abs() < 1e-12);
        assert!(model.validate().is_ok());
        assert_eq!(IamModel::ashrae_from_iam_at_50(1.0), Some(IamModel::Ashrae { b0: 0.0 }));
        assert_eq!(IamModel::ashrae_from_iam_at_50(0.5), None);
        assert_eq!(IamModel::ashrae_from_iam_at_50(f64::NAN), None);
    }

    #[test]
    fn defaults_are_omitted_and_models_round_trip() {
        assert!(IamModel::default().is_default() && CellTemperatureModel::default().is_default() && DiffuseModel::default().is_default());
        let m: IamModel = serde_json::from_str(r#"{"type":"ashrae"}"#).unwrap();
        assert_eq!(m, IamModel::Ashrae { b0: 0.05 });
        let m: IamModel = serde_json::from_str(r#"{"type":"martin_ruiz"}"#).unwrap();
        assert_eq!(m, IamModel::MartinRuiz { ar: 0.16 });
        let t: CellTemperatureModel = serde_json::from_str(r#"{"type":"noct"}"#).unwrap();
        assert_eq!(t, CellTemperatureModel::Noct { noct_c: 45.0, tau_alpha: 0.9, wind_correction: false });
        assert_eq!(serde_json::to_string(&DiffuseModel::OrgillHollands).unwrap(), "\"orgill_hollands\"");
    }

    #[test]
    fn iam_table_validation_requires_monotonic_ascending_input() {
        let t = |a: &[f64], v: &[f64]| IamModel::Table { angles: a.to_vec(), values: v.to_vec() }.validate();
        assert!(t(&[0.0, 50.0, 80.0], &[1.0, 0.97, 0.7]).is_ok());
        assert!(t(&[0.0, 50.0, 80.0], &[1.0, 0.97, 0.99]).is_err());
        assert!(t(&[0.0, 80.0, 50.0], &[1.0, 0.9, 0.97]).is_err());
        assert!(t(&[10.0, 50.0], &[1.0, 0.9]).is_err());
        assert!(t(&[0.0], &[1.0]).is_err());
        assert!(IamModel::Ashrae { b0: -0.1 }.validate().is_err() && IamModel::MartinRuiz { ar: 0.0 }.validate().is_err());
        assert!(CellTemperatureModel::Noct { noct_c: 10.0, tau_alpha: 0.9, wind_correction: false }.validate().is_err());
    }

    #[test]
    fn physical_iam_diffuse_matches_the_direct_integral() {
        let (sky, ground) = IamModel::Physical.diffuse(30.0);
        assert_eq!(sky, iam::diffuse_average(|a| iam::physical(a, 1.526, 4.0, 0.002), 30.0, true));
        assert_eq!(ground, iam::diffuse_average(|a| iam::physical(a, 1.526, 4.0, 0.002), 30.0, false));
        assert_eq!(IamModel::Physical.diffuse(0.0).1, 0.0);
    }
}
